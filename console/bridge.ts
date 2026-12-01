#!/usr/bin/env node
// claude-bridge: the console part of Claude Bridge.
//
//   claude-bridge daemon [--relay ws://.../agent]          run the bridge (keeps jobs' sessions alive)
//   claude-bridge token                                     print the agent token for the cloud hub
//   claude-bridge token set                                 [Claude] store the agent token made on another machine
//   claude-bridge send [-f folder] [--outside-home] [-w] message...   start a job
//   claude-bridge send -j <job> [-w] message...             continue a job
//   claude-bridge status [job] [-w]                         show a job (default: the latest)
//   claude-bridge list                                      all jobs, newest first
//   claude-bridge answer yes|no [job]                       answer a permission question
//   claude-bridge stop [job]                                interrupt the running job
//   claude-bridge progress [-j job] note...                 [Claude] a progress note from a running job
//   claude-bridge restart                                   [Claude] restart the daemon once no job is busy
//
// -w / --wait follows the job until its turn ends, asking permission questions here in the terminal.
// --json prints raw JSON instead.

import http from 'node:http';
import os from 'node:os';
import readline from 'node:readline/promises';
import { parseArgs } from 'node:util';
import { agentToken, paths, RESTART_EXIT_CODE, setAgentToken, startDaemon } from './daemon.ts';
import path from 'node:path';
import { NTFY_SERVER, ensureTopic, ntfyNotifier } from './notify.ts';
import type { Job } from './store.ts';
import { activity } from './tools.ts';

const USAGE = `usage:
  claude-bridge daemon [--relay <hub agent URL>]   (or BRIDGE_RELAY_URL)
  claude-bridge token                       (prints the agent token, making it if there is none)
  claude-bridge token set                   (stores the agent token made on another machine)
  claude-bridge ntfy                        (the push notification topic, and a test notification)
  claude-bridge send [-f folder] [--outside-home] [-j job] [-w] message...
  claude-bridge status [job] [-w]
  claude-bridge list
  claude-bridge answer yes|no [job]
  claude-bridge stop [job]
  claude-bridge progress [-j job] note...   (also: bridge-progress note...)
  claude-bridge restart                     (once no job is busy; systemd, or the start script on Windows, starts the daemon again)
options: --json for raw output`;

const { values: opt, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    folder: { type: 'string', short: 'f' },
    job: { type: 'string', short: 'j' },
    wait: { type: 'boolean', short: 'w' },
    'outside-home': { type: 'boolean' },
    relay: { type: 'string' },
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
      reject(e.code === 'ENOENT' || e.code === 'ECONNREFUSED' ? new Error('The bridge daemon is not running. Start it with: claude-bridge daemon') : e),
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
        console.log(`${job.id} waits for a yes or no: ${job.permission.summary}  (claude-bridge answer yes|no)`);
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
  if (opt.help || !command) return console.log(USAGE);
  switch (command) {
    case 'daemon': {
      const d = await startDaemon({ relayUrl: opt.relay ?? process.env.BRIDGE_RELAY_URL, exit: () => void stop(RESTART_EXIT_CODE) });
      const stop = async (code = 0) => {
        await d.close(code === RESTART_EXIT_CODE);
        process.exit(code);
      };
      process.on('SIGINT', () => void stop());
      process.on('SIGTERM', () => void stop());
      return;
    }
    case 'token': {
      if (rest[0] !== 'set') return console.log(agentToken(paths(), true));
      // [Claude] Read the token from the terminal rather than from the command line, which shells keep in their history.
      const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
      const token = (await rl.question('Paste the agent token from a password manager: ')).trim();
      rl.close();
      setAgentToken(paths(), token);
      return console.log('Saved. Restart the daemon (claude-bridge restart) to connect with it.');
    }
    case 'ntfy': {
      // [Claude] Create the topic if needed and send a test notification straight to ntfy, not through the daemon.
      const topic = ensureTopic(path.join(paths().stateDir, 'ntfy-topic'));
      console.log(`Subscribe to this in the ntfy app: ${NTFY_SERVER}/${topic}`);
      let failure = '';
      ntfyNotifier(topic, (m) => (failure = m))({ title: 'Claude Bridge test', message: 'Notifications from Claude Bridge arrive here.', priority: 3 });
      await new Promise((r) => setTimeout(r, 5000));
      console.log(failure || 'Test notification sent. Restart the daemon (claude-bridge restart) if it ran without a topic.');
      return;
    }
    case 'send': {
      const message = rest.join(' ').trim();
      if (!message) throw new Error('What should the job do? claude-bridge send <message>');
      const job = opt.job
        ? await call<Job>('POST', `/jobs/${encodeURIComponent(opt.job)}/messages`, { message })
        : await call<Job>('POST', '/jobs', { message, folder: opt.folder, outsideHome: opt['outside-home'] === true });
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
      if (decision !== 'yes' && decision !== 'no') throw new Error('claude-bridge answer yes|no [job]');
      return show(await call<Job>('POST', '/answer', { decision, job: rest[1] }), false);
    }
    case 'stop':
      return show(await call<Job>('POST', `/jobs/${encodeURIComponent(rest[0] ?? (await latestId()))}/stop`), false);
    case 'progress': {
      // [Claude] Take the job from BRIDGE_JOB, because the daemon puts it in the environment of every job.
      const id = opt.job ?? process.env.BRIDGE_JOB;
      if (!id) throw new Error('Which job? BRIDGE_JOB is not set, so this is not run by a bridge job; use -j <job>.');
      const note = rest.join(' ').trim();
      if (!note) throw new Error('What was done? claude-bridge progress <short note>');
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
