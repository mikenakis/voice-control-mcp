// The bridge daemon: owns the jobs and serves a small JSON API on a Unix socket (owner-only).
// [Claude] On Windows the socket is a named pipe, because Node on Windows takes the path of a socket as the name of a
// [Claude] named pipe.
// The command-line client uses it now; the connection to the cloud part (build step 3) will too.
//
//   GET  /jobs                      list           POST /jobs {message, folder?, outsideHome?}  start
//   GET  /jobs/:id                  one job        POST /jobs/:id/messages {message}            continue
//   POST /answer {decision, job?}   yes or no      POST /jobs/:id/stop                          interrupt
//   POST /permission/:id            a job's PermissionRequest hook; the response waits for the answer
//   POST /jobs/:id/progress {note}  [Claude] a progress note from a running job (bridge-progress)

import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { BridgeError } from './errors.ts';
import { createHash, randomBytes } from 'node:crypto';
import { CONFIG, configFile, defaultStateDir } from './config.ts';
import { JobRunner } from './jobs.ts';
import { JOB_PREFIX, MACHINE, MACHINE_NAME } from './machine.ts';
import { defaultMachineName } from '../shared/config.ts';
import { type Notifier, ntfyNotifier, readTopic } from './notify.ts';
import { Relay } from './relay.ts';
import { RESTART_CLOSE_CODE } from '../shared/protocol.ts';
import { runTool } from './tools.ts';
import { checkVersion, claudeVersion } from './version.ts';
import { type HookCommand, ptySessionFactory, type SessionFactory } from './session.ts';
import { Store } from './store.ts';

export interface DaemonPaths {
  stateDir: string;
  socket: string;
}

export function paths(stateDir = defaultStateDir(), platform = process.platform): DaemonPaths {
  return { stateDir, socket: socketPath(stateDir, platform) };
}

/**
 * [Claude] Returns where the daemon listens: `daemon.sock` in the state folder, or on Windows a named pipe whose name is
 * [Claude] made from the state folder, because named pipes live in a namespace of their own, not in a folder.
 * [Claude] A named pipe that Node creates can be opened for writing only by its owner, the administrators and the
 * [Claude] system, like the owner-only socket on Linux.
 */
export function socketPath(stateDir: string, platform = process.platform): string {
  if (platform !== 'win32') return path.join(stateDir, 'daemon.sock');
  const id = createHash('sha256').update(path.win32.resolve(stateDir).toLowerCase()).digest('hex').slice(0, 16);
  return `\\\\.\\pipe\\claude-bridge-${id}`;
}

/**
 * [Claude] Returns the secret the daemon shows the cloud relay (AGENT_TOKEN there), which is the same on every machine.
 * [Claude] With `create`, a missing one is made, owner-only; that is done on one machine, and the others get the token
 * [Claude] with `setAgentToken`.
 */
export function agentToken(p: DaemonPaths, create = false): string | undefined {
  const file = path.join(p.stateDir, 'agent-token');
  if (fs.existsSync(file)) return fs.readFileSync(file, 'utf8').trim();
  if (!create) return undefined;
  const token = randomBytes(32).toString('base64url');
  setAgentToken(p, token);
  return token;
}

/** [Claude] Stores the agent token that another machine made, owner-only, in place of any token stored before. */
export function setAgentToken(p: DaemonPaths, token: string): void {
  if (!/^\S{20,}$/.test(token)) throw new BridgeError('That is not an agent token: it is a single word of at least 20 characters.');
  fs.mkdirSync(p.stateDir, { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(p.stateDir, 'agent-token'), token + '\n', { mode: 0o600 });
}

/**
 * [Claude] Returns the domain of the cloud relay, such as `claude-bridge.example.com`, from the file `domain` in the
 * [Claude] state folder, or undefined when there is no such file.
 * [Claude] The domain is kept there, and not in the repository, so that each deployer configures their own.
 */
export function relayDomain(p: DaemonPaths): string | undefined {
  const file = path.join(p.stateDir, 'domain');
  if (!fs.existsSync(file)) return undefined;
  const domain = fs.readFileSync(file, 'utf8').trim();
  if (!/^[a-z0-9.-]+(:\d+)?$/i.test(domain)) throw new BridgeError(`${file} holds no domain (such as claude-bridge.example.com): "${domain}".`);
  return domain;
}

/** [Claude] How long a requested restart waits, once no job is busy, before the daemon exits. */
export const RESTART_DELAY_MS = 3000;
/**
 * [Claude] The exit code of the daemon when it ends for a restart.
 * [Claude] systemd starts the daemon again after any exit; the tray application on Windows does so after any exit but
 * [Claude] 0, which its menu item "Quit" gives, and after this code it first updates the code of the bridge.
 */
export const RESTART_EXIT_CODE = 75;
const shq = (s: string) => `'${s.replace(/'/g, `'\\''`)}'`;
const HOOK = path.join(import.meta.dirname, 'permission-hook.ts');
const HOME_GUARD = path.join(import.meta.dirname, 'home-guard.ts');
/**
 * The home guard's hook command. Starting Node costs about 0.45 s on a slow machine, so a shell check first lets
 * Bash commands through at once unless they both name a home path and look like they write.
 */
export function homeGuardCommand(node: string, guard: string, home: string, jobId: string): string {
  const verbs = ['mv', 'cp', 'rm', 'tee', 'truncate', 'ln', 'install', 'unlink', 'chmod', 'shred'].join('|');
  const write = String.raw`\bsed\b[^|;&]*\s-[a-zA-Z]*i|\bperl\b[^|;&]*\s-[a-zA-Z]*i|\b(` + verbs + String.raw`)\b|\bdd\b[^|;&]*\bof=|>`;
  const literalHome = home.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const homePath = String.raw`~/|\$HOME|\$\{HOME\}|/home/|` + literalHome;
  return [
    'input=$(cat)',
    `case "$input" in *'"tool_name":"Bash"'*) printf '%s' "$input" | grep -qE ${shq(homePath)} && printf '%s' "$input" | grep -qE ${shq(write)} || exit 0;; esac`,
    `printf '%s' "$input" | exec ${shq(node)} ${shq(guard)} ${shq(home)} ${shq(jobId)}`,
  ].join('; ');
}

/**
 * [Claude] Returns the command of the PermissionRequest hook of a job.
 * [Claude] On Linux it is a shell command whose exec makes the hook itself the process that Claude Code cancels; on
 * [Claude] Windows the hook is that process already, because it runs in exec form, without a shell.
 */
export function permissionHookCommand(node: string, hook: string, socket: string, jobId: string, platform = process.platform): HookCommand {
  if (platform === 'win32') return { command: node, args: [hook, socket, jobId] };
  return `exec ${shq(node)} ${shq(hook)} ${shq(socket)} ${shq(jobId)}`;
}

export const PERMISSIONS_FILE = path.join(import.meta.dirname, '..', 'deploy', 'job-permissions.json');

/**
 * The job permission rules (build step 6). A missing or broken file stops jobs from starting.
 * [Claude] The allow rules of the file are followed by `extraAllow`, the allow rules of the configuration of the owner.
 */
export function loadPermissions(file = PERMISSIONS_FILE, extraAllow = CONFIG.extraAllow): { allow: string[]; ask: string[]; deny: string[] } {
  let raw: Record<string, unknown>;
  try {
    raw = JSON.parse(fs.readFileSync(file, 'utf8')) as Record<string, unknown>;
  } catch (e) {
    throw new BridgeError(`The job permission rules in ${file} can't be read (${(e as Error).message}), so no job starts until they're fixed.`, 500);
  }
  const list = (k: string) => {
    const v = raw[k];
    if (!Array.isArray(v) || !v.every((x) => typeof x === 'string' && x.trim())) {
      throw new BridgeError(`The job permission rules in ${file} need "${k}" as a list of rules, so no job starts until that's fixed.`, 500);
    }
    return v as string[];
  };
  const allow = list('allow');
  return { deny: list('deny'), ask: list('ask'), allow: [...allow, ...extraAllow.filter((rule) => !allow.includes(rule))] };
}

function readBody(req: http.IncomingMessage): Promise<Record<string, unknown>> {
  return new Promise((resolve, reject) => {
    let data = '';
    req.setEncoding('utf8');
    req.on('data', (c) => {
      data += c;
      if (data.length > 1_000_000) reject(new BridgeError('Request too large.', 413));
    });
    req.on('end', () => {
      try {
        resolve(data ? (JSON.parse(data) as Record<string, unknown>) : {});
      } catch {
        reject(new BridgeError('The request is not JSON.'));
      }
    });
    req.on('error', reject);
  });
}

// [Claude] The text of each reply is kept here, so that the request handler can log the reply in full when it finishes.
const replies = new WeakMap<http.ServerResponse, string>();

function send(res: http.ServerResponse, status: number, body: unknown) {
  if (res.writableEnded || res.destroyed) return;
  const text = JSON.stringify(body);
  replies.set(res, text);
  res.writeHead(status, { 'content-type': 'application/json' });
  res.end(text);
}

async function socketInUse(socket: string): Promise<boolean> {
  if (process.platform !== 'win32' && !fs.existsSync(socket)) return false;
  return new Promise((resolve) => {
    const c = net.connect(socket);
    c.on('connect', () => {
      c.end();
      resolve(true);
    });
    c.on('error', () => resolve(false));
  });
}

export async function startDaemon(
  opts: {
    paths?: DaemonPaths;
    factory?: SessionFactory;
    home?: string;
    log?: (m: string) => void;
    relayUrl?: string;
    warm?: boolean;
    claudeVersion?: () => string | undefined;
    permissions?: () => { allow: string[]; ask: string[]; deny: string[] };
    notify?: Notifier;
    /** [Claude] Ends the daemon for a restart (systemd starts it again); called by POST /restart once no job is busy. */
    exit?: () => void;
  } = {},
) {
  const p = opts.paths ?? paths();
  const log = opts.log ?? ((m: string) => console.log(`${new Date().toISOString()} ${m}`));
  fs.mkdirSync(p.stateDir, { recursive: true, mode: 0o700 });
  if (await socketInUse(p.socket)) throw new BridgeError(`A bridge daemon is already running (${p.socket}).`);
  // [Claude] Remove a socket left behind by a crash; a named pipe goes away with the process that made it.
  if (process.platform !== 'win32') fs.rmSync(p.socket, { force: true });

  // [Claude] Turn on push notifications when `claude-bridge ntfy` has created a topic.
  const topic = readTopic(path.join(p.stateDir, 'ntfy-topic'));
  const notify = opts.notify ?? (topic ? ntfyNotifier(topic, log) : undefined);

  const runner = new JobRunner({
    notify,
    store: new Store(path.join(p.stateDir, 'jobs.json'), JOB_PREFIX),
    factory: opts.factory ?? ptySessionFactory,
    home: opts.home ?? os.homedir(),
    eventsDir: path.join(p.stateDir, 'events'),
    screensDir: path.join(p.stateDir, 'screens'),
    // exec: when Claude Code cancels the hook, the signal reaches the hook itself, not just a shell around it.
    // Safeguards (build step 6): read at each job start, so an edit applies to the next job.
    permissions: () => (opts.permissions ?? loadPermissions)(),
    // A warm session for the next home-folder job (BRIDGE_WARM=0 turns it off).
    warm: opts.warm ?? process.env.BRIDGE_WARM !== '0',
    permissionHook: (jobId) => permissionHookCommand(process.execPath, HOOK, p.socket, jobId),
    // [Claude] Save an untracked home file in the home repository before a job changes it, so that its original can be
    // [Claude] restored.
    homeGuard: (jobId) =>
      process.platform === 'win32'
        ? { command: process.execPath, args: [HOME_GUARD, opts.home ?? os.homedir(), jobId] }
        : homeGuardCommand(process.execPath, HOME_GUARD, opts.home ?? os.homedir(), jobId),
  });

  let calls = 0;
  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url ?? '/', 'http://bridge');
    const parts = url.pathname.split('/').filter(Boolean);
    // [Claude] Log every call in full when it arrives and when it finishes.
    // The arrival is logged after the body is read, because the body holds the arguments of the call.
    const call = `call ${++calls} (${req.method} ${url.pathname})`;
    const t0 = Date.now();
    res.on('close', () => {
      const took = `in ${Date.now() - t0} ms`;
      if (!res.writableEnded) log(`${call} closed by the caller ${took}, without a reply`);
      else log(`${call} finished ${took}: ${res.statusCode} ${replies.get(res) ?? ''}`);
    });
    try {
      const body = req.method === 'POST' ? await readBody(req) : {};
      log(`${call} arrived${req.method === 'POST' ? `: ${JSON.stringify(body)}` : ''}`);
      if (req.method === 'GET' && url.pathname === '/jobs') return send(res, 200, runner.list());
      if (req.method === 'GET' && parts[0] === 'jobs' && parts.length === 2) return send(res, 200, runner.get(parts[1]));
      if (req.method !== 'POST') throw new BridgeError('Not found.', 404);
      if (url.pathname === '/jobs') {
        const job = runner.start({ message: String(body.message ?? ''), folder: body.folder as string | undefined, outsideHome: body.outsideHome === true });
        log(`${job.id} started in ${job.cwd}: ${job.title}`);
        return send(res, 201, job);
      }
      if (parts[0] === 'jobs' && parts[2] === 'messages') {
        const { job, queued } = runner.send(parts[1], String(body.message ?? ''));
        log(`${job.id} ${queued ? 'got a queued message' : 'continued'}`);
        return send(res, 200, { ...job, queued });
      }
      if (parts[0] === 'jobs' && parts[2] === 'stop') return send(res, 200, runner.stop(parts[1]));
      if (parts[0] === 'jobs' && parts[2] === 'progress') return send(res, 200, runner.progress(parts[1], String(body.note ?? '')));
      if (url.pathname === '/restart') {
        const busy = runner.busy();
        log(busy ? `restart requested: waiting for ${busy.id} to finish its turn` : 'restart requested');
        runner.restartWhenIdle(() => {
          log('restarting: no job is busy');
          // [Claude] Wait before exiting, because the notification that the last job finished is still being sent.
          setTimeout(() => opts.exit?.(), RESTART_DELAY_MS);
        });
        return send(res, 202, { waitingFor: busy?.id });
      }
      if (url.pathname === '/answer') {
        const d = body.decision;
        if (d !== 'yes' && d !== 'no') throw new BridgeError('The answer must be yes or no.');
        const job = runner.answer(d, body.job as string | undefined);
        log(`${job.id} answered ${d}`);
        return send(res, 200, job);
      }
      if (parts[0] === 'permission' && parts.length === 2) {
        const wait = runner.requestPermission(parts[1], body as { tool_name?: string; tool_input?: unknown });
        log(`${parts[1]} asks: ${runner.get(parts[1]).permission?.summary}`);
        // The hook is cancelled when the dialog is answered elsewhere: the connection closes first.
        res.on('close', () => {
          if (!res.writableEnded) {
            wait.cancel();
            log(`${parts[1]} question answered elsewhere`);
          }
        });
        return send(res, 200, await wait.decision);
      }
      throw new BridgeError('Not found.', 404);
    } catch (e) {
      if (e instanceof BridgeError) return send(res, e.status, { error: e.message });
      log(`error: ${(e as Error).stack ?? e}`);
      return send(res, 500, { error: String((e as Error).message ?? e) });
    }
  });
  // [Claude] Permission requests wait for the user: no request or idle timeouts.
  server.requestTimeout = 0;
  server.headersTimeout = 60_000;
  server.keepAliveTimeout = 5_000;
  server.timeout = 0;

  if (process.platform !== 'win32' && Buffer.byteLength(p.socket) > 107) {
    throw new BridgeError(`The socket path is too long for Linux (over 107 bytes): ${p.socket}. Set BRIDGE_STATE_DIR to a shorter folder.`);
  }
  const oldMask = process.umask(0o177); // socket readable and writable by the owner only
  try {
    await new Promise<void>((resolve, reject) => {
      server.once('error', reject);
      server.listen(p.socket, () => {
        server.off('error', reject);
        resolve();
      });
    });
  } finally {
    process.umask(oldMask);
  }

  // [Claude] Claude Code's version: a change is told to the user once (build step 7). Checked now and hourly.
  const versionFile = path.join(p.stateDir, 'claude-version');
  const checkClaude = () => {
    const notice = checkVersion(versionFile, (opts.claudeVersion ?? claudeVersion)());
    if (notice) {
      log(notice);
      runner.addNotice(notice);
    }
  };
  checkClaude();
  const versionTimer = setInterval(checkClaude, 3600_000);
  versionTimer.unref();

  // The link to the cloud relay (build step 3), when a relay URL is given.
  let relay: Relay | undefined;
  if (opts.relayUrl) {
    const token = agentToken(p);
    if (!token) throw new BridgeError('No agent token yet: run claude-bridge token set, and paste the agent token from where you keep it.');
    relay = new Relay({ url: opts.relayUrl, token, runTool: (name, args) => runTool(runner, name, args), log });
    relay.start();
  }

  // [Claude] Log the configuration only once the start has succeeded, so that a daemon that the tray application on
  // [Claude] Windows tries again and again to start, such as while another daemon runs, does not fill the log file.
  // [Claude] The reason for a failed start is in the error that the daemon prints.
  const file = configFile();
  log(`configuration: ${fs.existsSync(file) ? file : `none (no ${file}), so the defaults`}`);
  log(`this machine: ${MACHINE} (${MACHINE_NAME})`);
  log(`default machine: ${CONFIG.defaultMachine} (${defaultMachineName()})`);
  log(`relay: ${opts.relayUrl ?? 'none, so the daemon serves only this terminal'}`);
  log(notify ? 'push notifications on (ntfy)' : 'push notifications off: no ntfy topic (claude-bridge ntfy creates one)');
  log(`bridge daemon listening on ${p.socket}`);

  return {
    runner,
    relay,
    /** [Claude] Ends the daemon; `restarting` tells the relay to hold the calls for this machine until it is back. */
    close: async (restarting = false) => {
      clearInterval(versionTimer);
      await (restarting ? relay?.stop(RESTART_CLOSE_CODE, 'restarting') : relay?.stop());
      runner.shutdown();
      await new Promise<void>((resolve) => {
        server.close(() => resolve());
        server.closeAllConnections();
      });
    },
  };
}
