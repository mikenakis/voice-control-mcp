// [Claude] Two machines (Orion and Vega): which machine a call goes to, the job names of each, and the
// [Claude] Windows forms of paths, pipes and executables that the daemon on Vega uses.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { agentMachine, joinWaiting, routeOf } from '../cloud/routing.ts';
import { findClaude } from '../console/claude-path.ts';
import { socketPath } from '../console/daemon.ts';
import { homePathsIn, writes } from '../console/home-guard.ts';
import { Store } from '../console/store.ts';
import { jobId } from '../console/tools.ts';
import { ACTIONS, checkParameters, machineNamed, machineOfJob } from '../shared/protocol.ts';
import path from 'node:path';
import { tempDir } from './helpers.ts';

test('a job or question name tells its machine; a bare number does not', () => {
  assert.equal(machineOfJob('m3'), 'vega');
  assert.equal(machineOfJob('M 3'), 'vega');
  assert.equal(machineOfJob('m1.2'), 'vega');
  assert.equal(machineOfJob('j3'), 'orion');
  assert.equal(machineOfJob('job 3'), undefined);
  assert.equal(machineOfJob('3'), undefined);
  assert.equal(machineOfJob('x3'), undefined);
  assert.equal(machineOfJob(undefined), undefined);
  assert.equal(machineNamed(' Vega '), 'vega');
  assert.equal(machineNamed('lyra'), undefined);
});

test('routing: by the job or question named, else the machine of a new job, else the one that got the latest new job', () => {
  assert.equal(routeOf('send_to_claude_code', { message: 'x' }, 'vega'), 'orion');
  assert.equal(routeOf('send_to_claude_code', { message: 'x', machine: 'vega' }, undefined), 'vega');
  assert.equal(routeOf('send_to_claude_code', { message: 'x', job: 'm2' }, 'orion'), 'vega');
  assert.equal(routeOf('send_to_claude_code', { message: 'x', job: '2' }, 'vega'), 'vega');
  assert.equal(routeOf('get_job_status', { job: 'j4' }, 'vega'), 'orion');
  assert.equal(routeOf('get_job_status', {}, 'vega'), 'vega');
  assert.equal(routeOf('get_job_status', {}, undefined), 'orion');
  assert.equal(routeOf('answer', { question: 'm1.3', answer: 'yes' }, 'orion'), 'vega');
  assert.equal(routeOf('stop_job', {}, 'vega'), 'vega');
});

test('the machine parameter takes either case and refuses unknown machines', () => {
  const send = ACTIONS.find((a) => a.name === 'send_to_claude_code')!;
  assert.deepEqual(checkParameters(send, { message: 'x', machine: 'Vega' }), { parameters: { message: 'x', machine: 'vega' } });
  const r = checkParameters(send, { message: 'x', machine: 'lyra' });
  assert.ok('error' in r && /"machine" must be one of: orion, vega/.test(r.error));
});

test('agent tokens: each machine has its own; none set for Vega lets only Orion in', () => {
  const env = { AGENT_TOKEN: 'orion-token', AGENT_TOKEN_VEGA: 'vega-token' };
  assert.equal(agentMachine(env, 'orion-token'), 'orion');
  assert.equal(agentMachine(env, 'vega-token'), 'vega');
  assert.equal(agentMachine(env, 'other'), undefined);
  assert.equal(agentMachine({ AGENT_TOKEN: 'orion-token' }, ''), undefined);
});

test('anything_waiting: Orion alone as before; Vega named when connected', () => {
  const orion = { machine: 'orion' as const, result: { text: 'Nothing needs you.' } };
  const vega = { machine: 'vega' as const, result: { text: 'm2 asked: which folder?' } };
  assert.deepEqual(joinWaiting([orion]), { text: 'Nothing needs you.' });
  assert.deepEqual(joinWaiting([orion, vega]), { text: 'On Orion: Nothing needs you.\n\nOn Vega: m2 asked: which folder?', isError: undefined });
  assert.equal(joinWaiting([vega], { text: "Orion isn't connected.", isError: true }).text, "Orion isn't connected.\n\nOn Vega: m2 asked: which folder?");
});

test('job names on Vega start with m', () => {
  assert.equal(jobId('3', 'm'), 'm3');
  assert.equal(jobId('job 3', 'm'), 'm3');
  assert.equal(jobId('M3', 'm'), 'm3');
  assert.equal(jobId('j3', 'm'), 'j3');
  const store = new Store(path.join(tempDir(), 'jobs.json'), 'm');
  assert.equal(store.nextId(), 'm1');
});

test('on Windows the daemon listens on a named pipe made from the state folder', () => {
  const a = socketPath('C:\\Users\\m\\.claude-bridge', 'win32');
  assert.match(a, /^\\\\\.\\pipe\\claude-bridge-[0-9a-f]{16}$/);
  assert.equal(socketPath('c:\\users\\M\\.claude-bridge', 'win32'), a);
  assert.notEqual(socketPath('C:\\Temp\\state', 'win32'), a);
  assert.equal(socketPath('/s', 'linux'), path.join('/s', 'daemon.sock'));
});

test('on Windows the home guard finds the home folder in all its forms', () => {
  const home = 'C:\\Users\\m';
  const found = homePathsIn(
    'cp C:\\Users\\m\\a.txt C:/Users/m/b.txt /c/Users/m/c.txt ~/d.txt $env:USERPROFILE\\e.txt %USERPROFILE%\\f.txt $HOME/g.txt c:\\users\\m\\h.txt D:\\x.txt',
    home,
    'win32',
  ).sort();
  assert.deepEqual(found, ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'].map((n) => `C:\\Users\\m\\${n}.txt`));
});

test('on Windows PowerShell and cmd commands that write count as writing; on Linux they do not', () => {
  assert.equal(writes('Set-Content -Path ~/x.txt -Value 1', 'win32'), true);
  assert.equal(writes('Remove-Item C:\\Users\\m\\x', 'win32'), true);
  assert.equal(writes('Get-Content ~/x.txt', 'win32'), false);
  assert.equal(writes('git commit -m "move on"', 'linux'), false);
  assert.equal(writes('rm ~/x', 'linux'), true);
});

test('on Windows claude is claude.exe, looked for in ~/.local/bin, then on the PATH', () => {
  assert.equal(findClaude('C:\\nowhere', 'win32', 'C:\\also-nowhere'), 'claude.exe');
});
