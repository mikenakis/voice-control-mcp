#!/usr/bin/env node
// voice-control-mcp: the Voice Control MCP daemon of Voice Control MCP.
//
//   voice-control-mcp daemon [--server wss://.../agent]        run Voice Control MCP (keeps jobs' sessions alive)
//   voice-control-mcp token                                     print the agent token for the MCP server
//   voice-control-mcp token set                                 [Claude] store the agent token made on another machine
//   voice-control-mcp send [-f folder] [--outside-home] [-w] message...   start a job
//   voice-control-mcp send -j <job> [-w] message...             continue a job
//   voice-control-mcp status [job] [-w]                         show a job (default: the latest)
//   voice-control-mcp list                                      all jobs, newest first
//   voice-control-mcp answer yes|no [job]                       answer a permission question
//   voice-control-mcp stop [job]                                interrupt the running job
//   voice-control-mcp progress [-j job] note...                 [Claude] a progress note from a running job
//   voice-control-mcp restart                                   [Claude] restart the daemon once no job is busy
//
// -w / --wait follows the job until its turn ends, asking permission questions here in the terminal.
// --json prints raw JSON instead.

import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import readline from 'node:readline/promises';
import { parseArgs } from 'node:util';
import { CONFIG } from './config.ts';
import { agentToken, paths, RESTART_EXIT_CODE, setAgentToken, startDaemon } from './daemon.ts';
import path from 'node:path';
import { logFile } from './log-file.ts';
import { NTFY_SERVER, ensureTopic, ntfyNotifier } from './notify.ts';
import type { Job } from './store.ts';
import { activity } from './tools.ts';

/** [Claude] The help of each command, shown by `voice-control-mcp help <command>` and `voice-control-mcp <command>
/** [Claude] --help`. */
const HELP: Record<string, string> = {
  daemon: `voice-control-mcp daemon [--server <URL>] [--stop-on-stdin-close]

Runs Voice Control MCP on this machine and keeps running until stopped. The daemon owns the jobs: it starts the
Claude Code session of each job, follows it through hooks, and answers the other commands through an
owner-only socket in the state folder. Normally systemd runs it (deploy/voice-control-mcp.service); on Windows
the tray application does (tray/). It writes its log to the console and to daemon.log in the state folder.

  --server <URL>  The agent address of the MCP server, like wss://voice-control-mcp.example.com/agent, so that
                  voice Claude can reach this machine. Default: the environment variable VOICE_CONTROL_SERVER_URL, else
                  wss://<domain>/agent, where <domain> is "domain" in the configuration.
                  Without any of these, the daemon serves only this terminal.
  --stop-on-stdin-close
                  Stops the daemon when its standard input closes, as Ctrl+C does.

Environment:
  VOICE_CONTROL_MACHINE    The name of this machine, one of the machines of the configuration (default: its default
                    machine). It decides the letter of the job names.
  VOICE_CONTROL_CONFIG_FILE  The configuration file (default: config.json in the state folder).
  VOICE_CONTROL_STATE_DIR  The state folder (default: ~/.voice-control-mcp).
  VOICE_CONTROL_WARM=0     Turns off the warm session kept ready for the next job in the home folder.`,

  token: `voice-control-mcp token
voice-control-mcp token set

Without "set": prints the agent token, with which the daemon signs in to the MCP server, making the token
first if there is none. The MCP server needs the same token as its secret AGENT_TOKEN.

With "set": asks for a token made on another machine (all machines share one) and stores it in place of
the old one. Restart the daemon afterwards (voice-control-mcp restart).`,

  ntfy: `voice-control-mcp ntfy

Prints the ntfy topic to which the daemon sends push notifications (a failed job, a job that looks stuck),
making the topic first if there is none, and sends a test notification to it. Subscribe to the printed
address in the ntfy app.`,

  send: `voice-control-mcp send [-f <folder>] [--outside-home] [-w] <message>
voice-control-mcp send -j <job> [-w] <message>

Starts a new job with the message as its task, or, with -j, sends the message to an existing job, which
continues in its own session and folder. All words after the options form the message. Only one job works
at a time; a message sent while another job works is refused.

  -f, --folder <folder>   The folder the new job works in (default: the home folder). A job in a project
                          repository runs in that folder; a job anywhere else starts in ~/jobs with the
                          folder added.
  --outside-home          Allows a folder outside the home folder.
  -j, --job <job>         Continue this job (like j3) instead of starting a new one.
  -w, --wait              Follow the job until its turn ends, asking its permission questions here.
  --json                  Print the job as raw JSON.`,

  status: `voice-control-mcp status [<job>] [-w]

Shows a job (default: the latest): its status, folder and branch, what it is doing if it works, the
permission question it waits on, its error if it failed, and its last reply.

  -w, --wait   Follow the job until its turn ends, asking its permission questions here.
  --json       Print the job as raw JSON.`,

  list: `voice-control-mcp list

Lists all jobs, newest first, one line each: name, status, title and folder.

  --json   Print the jobs as raw JSON.`,

  answer: `voice-control-mcp answer yes|no [<job>]

Answers the permission question that a job waits on (default: the job that waits). When jobs run with
Remote Control, an answer given in the Claude app first wins.`,

  stop: `voice-control-mcp stop [<job>]

Interrupts the turn of a job (default: the latest). The job keeps its session, so a later send -j
continues it.`,

  progress: `voice-control-mcp progress [-j <job>] <note>
voice-control-progress <note>

Records a short progress note of a running job, which voice Claude reads out to the user. Jobs run it at
the start of each step of their work. A note says what the job is doing; it must not ask the user for
anything, because nobody is told about notes: one that looks like a request (it ends with a question mark,
says "please", or starts with the name of the user and a comma) is refused. To ask, a job ends its turn with a last line that
starts with "QUESTION:".

  -j, --job <job>   The job (default: the environment variable VOICE_CONTROL_JOB, which the daemon gives every
                    job).`,

  restart: `voice-control-mcp restart

Restarts the daemon as soon as no job is busy, including the turn of the job that runs the command, and
holds new jobs until the restart is done. systemd (or the tray application on Windows) starts the daemon again.
Use this rather than systemctl, which cuts off the running job.`,
};

const USAGE = `usage: voice-control-mcp <command> [options]

Commands:
  daemon     Runs Voice Control MCP on this machine.
  send       Starts a job, or sends a message to a job.
  status     Shows a job.
  list       Lists all jobs.
  answer     Answers the permission question of a job.
  stop       Interrupts a job.
  progress   Records a progress note of a running job (also: voice-control-progress).
  restart    Restarts the daemon once no job is busy.
  token      Prints or stores the agent token.
  ntfy       Shows the push notification topic and sends a test notification.
  help       Shows this list, or the help of a command.

Run "voice-control-mcp help <command>" or "voice-control-mcp <command> --help" for the options of a command.`;

const { values: opt, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    folder: { type: 'string', short: 'f' },
    job: { type: 'string', short: 'j' },
    wait: { type: 'boolean', short: 'w' },
    'outside-home': { type: 'boolean' },
    server: { type: 'string' },
    'stop-on-stdin-close': { type: 'boolean' },
    json: { type: 'boolean' },
    help: { type: 'boolean', short: 'h' },
  },
});
const [command, ...rest] = positionals;
const { socket } = paths();

function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  return new Promise((resolve, reject) => {
    const req = http.request({ socketPath: socket, path, method, headers: { 'content-type': 'application/json' } }, (res) => {
      let data = '';
      res.setEncoding('utf8');
      res.on('data', (c) => (data += c));
      res.on('end', () => {
        const parsed = data ? JSON.parse(data) : {};
        if ((res.statusCode ?? 500) >= 400) reject(new Error(parsed.error ?? `HTTP ${res.statusCode}`));
        else resolve(parsed as T);
      });
    });
    req.on('error', (e: NodeJS.ErrnoException) =>
      reject(e.code === 'ENOENT' || e.code === 'ECONNREFUSED' ? new Error('The Voice Control MCP daemon is not running. Start it with: voice-control-mcp daemon') : e),
    );
    req.end(body === undefined ? undefined : JSON.stringify(body));
  });
}

const home = os.homedir();
const tilde = (p: string) => {
  const rel = path.relative(home, p);
  if (p === home) return '~';
  return rel && !rel.startsWith('..') && !path.isAbsolute(rel) ? `~/${rel.split(path.sep).join('/')}` : p;
};

function show(job: Job, full = true) {
  if (opt.json) return console.log(JSON.stringify(job, null, 2));
  const where = tilde(job.addDir ?? job.cwd) + (job.branch && job.repo !== home ? ` (branch ${job.branch})` : '');
  console.log(`${job.id}  ${job.status.padEnd(10)} ${job.title}  [${where}]`);
  if (!full) return;
  if (job.status === 'working') console.log(` ${activity(job, Date.now())}`);
  if (job.permission) console.log(`  waiting for a yes or no: ${job.permission.summary}`);
  if (job.error) console.log(`  ${job.error}`);
  if (job.lastReply && job.status !== 'working') console.log(job.lastReply.replace(/^/gm, '  '));
}

/** Follow a job until its turn ends; permission questions are asked here. */
async function follow(id: string) {
  let last = '';
  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
  for (;;) {
    const job = await call<Job>('GET', `/jobs/${id}`);
    const key = `${job.status}|${job.permission?.askedAt ?? ''}`;
    if (key !== last) {
      last = key;
      if (job.status === 'working') console.log(`${job.id} working...`);
    }
    if (['done', 'question', 'failed', 'stopped', 'held'].includes(job.status)) return show(job);
    if (job.status === 'permission' && job.permission) {
      if (!process.stdin.isTTY) {
        console.log(`${job.id} waits for a yes or no: ${job.permission.summary}  (voice-control-mcp answer yes|no)`);
        await sleep(1000);
        continue;
      }
      // Ask here, but give up the question if it is answered elsewhere (phone, other terminal).
      const askedAt = job.permission.askedAt;
      const ac = new AbortController();
      const watcher = (async () => {
        while (!ac.signal.aborted) {
          await sleep(1000);
          const j = await call<Job>('GET', `/jobs/${id}`).catch(() => undefined);
          if (j && (j.status !== 'permission' || j.permission?.askedAt !== askedAt)) ac.abort();
        }
      })();
      const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
      try {
        const a = await rl.question(`${job.id} wants to ${job.permission.summary}\n  Allow? [y/n] `, { signal: ac.signal });
        const decision = /^y(es)?$/i.test(a.trim()) ? 'yes' : 'no';
        await call('POST', '/answer', { decision, job: id }).catch((e) => console.log(`  ${e.message}`));
      } catch {
        console.log('\n  answered elsewhere');
      } finally {
        ac.abort();
        rl.close();
        await watcher;
      }
      continue;
    }
    await sleep(1000);
  }
}

async function latestId(): Promise<string> {
  const jobs = await call<Job[]>('GET', '/jobs');
  if (!jobs.length) throw new Error('There are no jobs yet.');
  return jobs[0].id;
}

async function main() {
  if (!command || (command === 'help' && !rest[0])) return console.log(USAGE);
  if (command === 'help' || opt.help) {
    const topic = command === 'help' ? rest[0] : command;
    if (!HELP[topic]) throw new Error(`Unknown command ${topic}.\n${USAGE}`);
    return console.log(HELP[topic]);
  }
  switch (command) {
    case 'daemon': {
      const domain = CONFIG.domain;
      const serverUrl = opt.server ?? process.env.VOICE_CONTROL_SERVER_URL ?? (domain && `wss://${domain}/agent`);
      const { stateDir } = paths();
      fs.mkdirSync(stateDir, { recursive: true, mode: 0o700 });
      const toFile = logFile(path.join(stateDir, 'daemon.log'));
      const log = (m: string) => {
        const line = `${new Date().toISOString()} ${m}`;
        console.log(line);
        toFile(line);
      };
      // [Claude] A failed start is reported on the standard error only, where systemd and the tray application on
      // [Claude] Windows log it.
      const d = await startDaemon({ serverUrl, log, exit: () => void stop(RESTART_EXIT_CODE) });
      const stop = async (code = 0) => {
        await d.close(code === RESTART_EXIT_CODE);
        process.exit(code);
      };
      process.on('SIGINT', () => void stop());
      process.on('SIGTERM', () => void stop());
      // [Claude] Stop when the standard input closes, because the tray application on Windows runs the daemon without a
      // [Claude] console, to which it could send Ctrl+C, and closes the standard input of the daemon instead.
      // [Claude] This also stops the daemon when the tray application dies.
      if (opt['stop-on-stdin-close']) {
        process.stdin.on('end', () => {
          log('the standard input closed: stopping');
          void stop();
        });
        process.stdin.resume();
      }
      return;
    }
    case 'token': {
      if (rest[0] !== 'set') return console.log(agentToken(paths(), true));
      // [Claude] Read the token from the terminal rather than from the command line, which shells keep in their
      // [Claude] history.
      const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
      const token = (await rl.question('Paste the agent token: ')).trim();
      rl.close();
      setAgentToken(paths(), token);
      return console.log('Saved. Restart the daemon (voice-control-mcp restart) to connect with it.');
    }
    case 'ntfy': {
      // [Claude] Create the topic if needed and send a test notification straight to ntfy, not through the daemon.
      const topic = ensureTopic(path.join(paths().stateDir, 'ntfy-topic'));
      console.log(`Subscribe to this in the ntfy app: ${NTFY_SERVER}/${topic}`);
      let failure = '';
      ntfyNotifier(topic, (m) => (failure = m))({ title: 'Voice Control MCP test', message: 'Notifications from Voice Control MCP arrive here.', priority: 3 });
      await new Promise((r) => setTimeout(r, 5000));
      console.log(failure || 'Test notification sent. Restart the daemon (voice-control-mcp restart) if it ran without a topic.');
      return;
    }
    case 'send': {
      const message = rest.join(' ').trim();
      if (!message) throw new Error('What should the job do? voice-control-mcp send <message>');
      const job = opt.job
        ? await call<Job & { queued?: boolean }>('POST', `/jobs/${encodeURIComponent(opt.job)}/messages`, { message })
        : await call<Job>('POST', '/jobs', { message, folder: opt.folder, outsideHome: opt['outside-home'] === true });
      if ('queued' in job && job.queued && !opt.json) console.log(`${job.id} is busy: the message is queued in its session.`);
      if (opt.wait) return follow(job.id);
      return show(job, false);
    }
    case 'status': {
      const id = rest[0] ?? (await latestId());
      if (opt.wait) return follow(id);
      return show(await call<Job>('GET', `/jobs/${encodeURIComponent(id)}`));
    }
    case 'list': {
      const jobs = await call<Job[]>('GET', '/jobs');
      if (opt.json) return console.log(JSON.stringify(jobs, null, 2));
      if (!jobs.length) return console.log('No jobs yet.');
      for (const j of jobs) show(j, false);
      return;
    }
    case 'answer': {
      const decision = rest[0]?.toLowerCase();
      if (decision !== 'yes' && decision !== 'no') throw new Error('voice-control-mcp answer yes|no [job]');
      return show(await call<Job>('POST', '/answer', { decision, job: rest[1] }), false);
    }
    case 'stop':
      return show(await call<Job>('POST', `/jobs/${encodeURIComponent(rest[0] ?? (await latestId()))}/stop`), false);
    case 'progress': {
      // [Claude] Take the job from VOICE_CONTROL_JOB, because the daemon puts it in the environment of every job.
      const id = opt.job ?? process.env.VOICE_CONTROL_JOB;
      if (!id) throw new Error('Which job? VOICE_CONTROL_JOB is not set, so this is not run by a Voice Control MCP job; use -j <job>.');
      const note = rest.join(' ').trim();
      if (!note) throw new Error('What was done? voice-control-mcp progress <short note>');
      await call<Job>('POST', `/jobs/${encodeURIComponent(id)}/progress`, { note });
      return;
    }
    case 'restart': {
      const r = await call<{ waitingFor?: string }>('POST', '/restart', {});
      console.log(r.waitingFor ? `The daemon restarts as soon as ${r.waitingFor} finishes its turn.` : 'The daemon restarts now.');
      return;
    }
    default:
      throw new Error(`Unknown command ${command}.\n${USAGE}`);
  }
}

main().catch((e) => {
  console.error((e as Error).message);
  process.exit(1);
});
