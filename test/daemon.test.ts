// The daemon end to end with a fake Claude Code: HTTP over the socket, and the real permission hook
// script talking to it, including the "answered elsewhere" case where Claude Code kills the hook.

import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { after, test } from 'node:test';
import { socketPath, startDaemon } from '../console/daemon.ts';
import type { HookCommand } from '../console/session.ts';
import type { Job } from '../console/store.ts';
import { fakeFactory, tempDir } from './helpers.ts';

const state = tempDir();
const home = tempDir();
const socket = socketPath(state);
const { factory, sessions } = fakeFactory();
const daemon = await startDaemon({ paths: { stateDir: state, socket }, factory, home, log: () => {}, warm: false, claudeVersion: () => '1.0.0' });
after(() => daemon.close());

function call(method: string, p: string, body?: unknown): Promise<{ status: number; body: any }> {
  return new Promise((resolve, reject) => {
    const req = http.request({ socketPath: socket, path: p, method }, (res) => {
      let d = '';
      res.on('data', (c) => (d += c));
      res.on('end', () => resolve({ status: res.statusCode!, body: d ? JSON.parse(d) : null }));
    });
    req.on('error', reject);
    req.end(body === undefined ? undefined : JSON.stringify(body));
  });
}

/** Run the real hook script the way Claude Code would, from the command the daemon gave the job. */
function runHook(command: HookCommand, input: unknown) {
  // [Claude] Run a command line through sh and an exec-form hook (Windows) directly, as Claude Code does.
  const child = typeof command === 'string' ? spawn('sh', ['-c', command], { stdio: ['pipe', 'pipe', 'inherit'] }) : spawn(command.command, command.args, { stdio: ['pipe', 'pipe', 'inherit'] });
  let out = '';
  child.stdout.on('data', (c) => (out += c));
  child.stdin.end(JSON.stringify(input));
  const done = new Promise<string>((resolve) => child.on('exit', () => resolve(out)));
  return { child, done };
}

const waitFor = async (pred: () => Promise<boolean>) => {
  for (let i = 0; i < 100; i++) {
    if (await pred()) return;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error('timed out');
};

test('socket is owner-only', { skip: process.platform === 'win32' && 'a named pipe has no file mode' }, () => {
  assert.equal(fs.statSync(socket).mode & 0o777, 0o600);
});

test('a second daemon on the same socket is refused', async () => {
  await assert.rejects(startDaemon({ paths: { stateDir: state, socket }, factory, home, log: () => {} }), /already running/);
});

test('start, permission answered through Voice Control MCP, finish, continue', async () => {
  const start = await call('POST', '/jobs', { message: 'make notes.txt' });
  assert.equal(start.status, 201);
  const id = (start.body as Job).id;
  const s = sessions.at(-1)!;

  const hook = runHook(s.opts.permissionHook, { hook_event_name: 'PermissionRequest', tool_name: 'Write', tool_input: { file_path: `${home}/notes.txt` } });
  await waitFor(async () => (await call('GET', `/jobs/${id}`)).body.status === 'permission');
  assert.equal((await call('GET', `/jobs/${id}`)).body.permission.summary, `create or overwrite ${home}/notes.txt`);
  assert.equal((await call('POST', '/answer', { decision: 'yes' })).status, 200);
  const out = JSON.parse(await hook.done);
  assert.deepEqual(out, { hookSpecificOutput: { hookEventName: 'PermissionRequest', decision: { behavior: 'allow' } } });

  s.stop('Made it.');
  assert.equal((await call('GET', `/jobs/${id}`)).body.status, 'done');
  assert.equal((await call('POST', `/jobs/${id}/messages`, { message: 'thanks' })).status, 200);
  assert.deepEqual(s.typed, ['thanks']);
  s.stop('You are welcome.');
});

test('permission answered elsewhere: the killed hook drops the question', async () => {
  const id = (await call('POST', '/jobs', { message: 'delete build' })).body.id;
  const s = sessions.at(-1)!;
  const hook = runHook(s.opts.permissionHook, { tool_name: 'Bash', tool_input: { command: 'rm -r build' } });
  await waitFor(async () => (await call('GET', `/jobs/${id}`)).body.status === 'permission');
  // Claude Code cancels the hook when the phone answers: kill the whole hook process group.
  hook.child.kill('SIGTERM');
  await waitFor(async () => (await call('GET', `/jobs/${id}`)).body.status === 'working');
  assert.equal((await call('POST', '/answer', { decision: 'no' })).status, 409);
  s.stop('Deleted.');
});

test('errors come back as JSON with a status', async () => {
  assert.equal((await call('GET', '/jobs/j99')).status, 404);
  assert.equal((await call('POST', '/answer', { decision: 'maybe' })).status, 400);
  const busy = await call('POST', '/jobs', { message: 'x', folder: '/' });
  assert.equal(busy.status, 400);
  assert.match(busy.body.error, /outside the home folder/);
});

test('the hook prints nothing when the daemon is unreachable, so the dialog decides', async () => {
  const hook = sessions[0].opts.permissionHook;
  const elsewhere = socketPath(path.join(state, 'nope'));
  const cmd = typeof hook === 'string' ? hook.replace(socket, elsewhere) : { ...hook, args: hook.args.map((a) => (a === socket ? elsewhere : a)) };
  assert.equal(await runHook(cmd, { tool_name: 'Write' }).done, '');
});
