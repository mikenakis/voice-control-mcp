// [Claude] Two machines (Orion and Vega): which machine a call goes to, the job names of each inside it, and the
// [Claude] Windows forms of paths, pipes and executables that the daemon on Vega uses.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { agentOf, joinWaiting, routeOf } from '../cloud/routing.ts';
import { findClaude } from '../console/claude-path.ts';
import { agentToken, relayDomain, setAgentToken, socketPath } from '../console/daemon.ts';
import { homePathsIn, writes } from '../console/home-guard.ts';
import { Store } from '../console/store.ts';
import { actions, checkParameters, JOB_PREFIX_HEADER, MACHINE_HEADER, MACHINE_NAME_HEADER, machineNamed, machineOfRef } from '../shared/protocol.ts';
import fs from 'node:fs';
import path from 'node:path';
import { tempDir } from './helpers.ts';

test('a machine name and the machine in the reference of a question', () => {
  assert.equal(machineNamed(' Vega '), 'vega');
  assert.equal(machineNamed('lyra'), 'lyra');
  assert.equal(machineNamed('two words'), undefined);
  assert.equal(machineNamed(''), undefined);
  assert.equal(machineOfRef('vega.kqfa'), 'vega');
  assert.equal(machineOfRef(' Orion . kqfa '), 'orion');
  assert.equal(machineOfRef('j1.3'), undefined);
  assert.equal(machineOfRef('kqfa'), undefined);
  assert.equal(machineOfRef(undefined), undefined);
});

test('routing: by the reference of a question, else the machine named, else Orion for new work, else the machine of the latest message', () => {
  assert.equal(routeOf('send_to_claude_code', { message: 'x', new_work: true }, 'vega'), 'orion');
  assert.equal(routeOf('send_to_claude_code', { message: 'x' }, 'vega'), 'vega');
  assert.equal(routeOf('send_to_claude_code', { message: 'x' }, undefined), 'orion');
  assert.equal(routeOf('send_to_claude_code', { message: 'x', new_work: true, machine: 'Vega' }, undefined), 'vega');
  assert.equal(routeOf('send_to_claude_code', { message: 'x', machine: 'lyra' }, 'orion'), 'lyra');
  assert.equal(routeOf('get_status', { machine: 'orion' }, 'vega'), 'orion');
  assert.equal(routeOf('get_status', {}, 'vega'), 'vega');
  assert.equal(routeOf('get_status', {}, undefined), 'orion');
  assert.equal(routeOf('answer', { ref: 'vega.kqfa', answer: 'yes' }, 'orion'), 'vega');
  assert.equal(routeOf('answer', { ref: 'kqfa', answer: 'yes' }, 'lyra'), 'lyra');
  assert.equal(routeOf('stop', {}, 'vega'), 'vega');
});

test('the machine parameter takes any machine name, which the relay routes', () => {
  const send = actions().find((a) => a.name === 'send_to_claude_code')!;
  assert.deepEqual(checkParameters(send, { message: 'x', machine: 'Lyra' }), { parameters: { message: 'x', machine: 'Lyra' } });
});

test('a connecting daemon names its machine, its job letter and its spoken name in headers', () => {
  const headers = (h: Record<string, string>) => (name: string) => h[name] ?? null;
  const good = { [MACHINE_HEADER]: 'Vega', [JOB_PREFIX_HEADER]: 'm', [MACHINE_NAME_HEADER]: encodeURIComponent('Vega') };
  assert.deepEqual(agentOf(headers(good)), { machine: 'vega', prefix: 'm', name: 'Vega' });
  assert.deepEqual(agentOf(headers({ ...good, [MACHINE_NAME_HEADER]: 'Orion' })), { machine: 'vega', prefix: 'm', name: 'Orion' });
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

test('the domain of the relay comes from the file "domain" in the state folder', () => {
  const p = { stateDir: path.join(tempDir(), 'state') } as Parameters<typeof relayDomain>[0];
  assert.equal(relayDomain(p), undefined);
  fs.mkdirSync(p.stateDir, { recursive: true });
  fs.writeFileSync(path.join(p.stateDir, 'domain'), 'voice-control-mcp.example.com\n');
  assert.equal(relayDomain(p), 'voice-control-mcp.example.com');
  fs.writeFileSync(path.join(p.stateDir, 'domain'), 'https://voice-control-mcp.example.com/agent');
  assert.throws(() => relayDomain(p));
});

test('anything_waiting: Orion alone as before; another machine named when connected', () => {
  const orion = { machine: 'orion', name: 'Orion', result: { text: 'Nothing needs you.' } };
  const vega = { machine: 'vega', name: 'Vega', result: { text: 'Vega asked: which folder?' } };
  assert.deepEqual(joinWaiting([orion]), { text: 'Nothing needs you.' });
  assert.deepEqual(joinWaiting([orion, vega]), { text: 'On Orion: Nothing needs you.\n\nOn Vega: Vega asked: which folder?', isError: undefined });
  assert.equal(joinWaiting([vega], { text: "Orion isn't connected.", isError: true }).text, "Orion isn't connected.\n\nOn Vega: Vega asked: which folder?");
});

test('job names on Vega, used only inside the machine, start with m', () => {
  const store = new Store(path.join(tempDir(), 'jobs.json'), 'm');
  assert.equal(store.nextId(), 'm1');
});

test('on Windows the daemon listens on a named pipe made from the state folder', () => {
  const a = socketPath('C:\\Users\\m\\.voice-control-mcp', 'win32');
  assert.match(a, /^\\\\\.\\pipe\\voice-control-mcp-[0-9a-f]{16}$/);
  assert.equal(socketPath('c:\\users\\M\\.voice-control-mcp', 'win32'), a);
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
