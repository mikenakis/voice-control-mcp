// [Claude] Two machines (Orion and Vega): which machine a call goes to, the job names of each, and the
// [Claude] Windows forms of paths, pipes and executables that the daemon on Vega uses.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { agentOf, joinWaiting, routeOf } from '../cloud/routing.ts';
import { findClaude } from '../console/claude-path.ts';
import { agentToken, setAgentToken, socketPath } from '../console/daemon.ts';
import { homePathsIn, writes } from '../console/home-guard.ts';
import { Store } from '../console/store.ts';
import { jobId } from '../console/tools.ts';
import { ACTIONS, checkParameters, JOB_PREFIX_HEADER, MACHINE_HEADER, MACHINE_NAME_HEADER, machineNamed, prefixOfJob } from '../shared/protocol.ts';
import path from 'node:path';
import { tempDir } from './helpers.ts';

test('a job or question name tells its letter; a bare number does not', () => {
  assert.equal(prefixOfJob('m3'), 'm');
  assert.equal(prefixOfJob('M 3'), 'm');
  assert.equal(prefixOfJob('m1.2'), 'm');
  assert.equal(prefixOfJob('j3'), 'j');
  assert.equal(prefixOfJob('job 3'), undefined);
  assert.equal(prefixOfJob('3'), undefined);
  assert.equal(prefixOfJob(undefined), undefined);
  assert.equal(machineNamed(' Vega '), 'vega');
  assert.equal(machineNamed('lyra'), 'lyra');
  assert.equal(machineNamed('two words'), undefined);
  assert.equal(machineNamed(''), undefined);
});

test('routing: by the letter of the job or question named, else the machine of a new job, else the one that got the latest new job', () => {
  const withPrefix = (p: string) => ({ j: 'orion', m: 'vega' })[p];
  assert.equal(routeOf('send_to_claude_code', { message: 'x' }, 'vega', withPrefix), 'orion');
  assert.equal(routeOf('send_to_claude_code', { message: 'x', machine: 'Vega' }, undefined, withPrefix), 'vega');
  assert.equal(routeOf('send_to_claude_code', { message: 'x', machine: 'lyra' }, undefined, withPrefix), 'lyra');
  assert.equal(routeOf('send_to_claude_code', { message: 'x', job: 'm2' }, 'orion', withPrefix), 'vega');
  assert.equal(routeOf('send_to_claude_code', { message: 'x', job: '2' }, 'vega', withPrefix), 'vega');
  assert.equal(routeOf('get_job_status', { job: 'j4' }, 'vega', withPrefix), 'orion');
  assert.equal(routeOf('get_job_status', { job: 'x4' }, 'vega', withPrefix), 'vega');
  assert.equal(routeOf('get_job_status', {}, 'vega', withPrefix), 'vega');
  assert.equal(routeOf('get_job_status', {}, undefined, withPrefix), 'orion');
  assert.equal(routeOf('answer', { question: 'm1.3', answer: 'yes' }, 'orion', withPrefix), 'vega');
  assert.equal(routeOf('stop_job', {}, 'vega', withPrefix), 'vega');
});

test('the machine parameter takes any machine name, which the hub routes', () => {
  const send = ACTIONS.find((a) => a.name === 'send_to_claude_code')!;
  assert.deepEqual(checkParameters(send, { message: 'x', machine: 'Lyra' }), { parameters: { message: 'x', machine: 'Lyra' } });
});

test('a connecting daemon names its machine, its job letter and its spoken name in headers', () => {
  const headers = (h: Record<string, string>) => (name: string) => h[name] ?? null;
  const good = { [MACHINE_HEADER]: 'Vega', [JOB_PREFIX_HEADER]: 'm', [MACHINE_NAME_HEADER]: encodeURIComponent('Vega') };
  assert.deepEqual(agentOf(headers(good)), { machine: 'vega', prefix: 'm', name: 'Vega' });
  assert.deepEqual(agentOf(headers({ ...good, [MACHINE_NAME_HEADER]: 'the%20Orion' })), { machine: 'vega', prefix: 'm', name: 'Orion' });
  assert.ok('error' in agentOf(headers({ ...good, [MACHINE_HEADER]: '' })));
  assert.ok('error' in agentOf(headers({ ...good, [JOB_PREFIX_HEADER]: 'mm' })));
  assert.ok('error' in agentOf(headers({ ...good, [JOB_PREFIX_HEADER]: '1' })));
  assert.ok('error' in agentOf(headers({ ...good, [MACHINE_NAME_HEADER]: '%E0%A4%A' })));
  assert.ok('error' in agentOf(headers({ [MACHINE_HEADER]: 'orion' })));
});

test('the agent token made on one machine is stored as it is on another', () => {
  const p = { stateDir: path.join(tempDir(), 'state') } as Parameters<typeof agentToken>[0];
  assert.equal(agentToken(p), undefined);
  setAgentToken(p, 'abcdefghijklmnopqrstuvwxyz');
  assert.equal(agentToken(p, true), 'abcdefghijklmnopqrstuvwxyz');
  assert.throws(() => setAgentToken(p, 'short'));
  assert.throws(() => setAgentToken(p, 'two words two words two words'));
});

test('anything_waiting: Orion alone as before; another machine named when connected', () => {
  const orion = { machine: 'orion', name: 'Orion', result: { text: 'Nothing needs you.' } };
  const vega = { machine: 'vega', name: 'Vega', result: { text: 'm2 asked: which folder?' } };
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
