// [Claude] The session of a job: the settings and command line it gets on Linux and on Windows, and a real
// [Claude] pseudo-terminal (pty.py on Linux, ConPTY on Windows) driving a fake Claude Code end to end.

import assert from 'node:assert/strict';
import path from 'node:path';
import { test } from 'node:test';
import { claudeArgs, claudeSettings, eventHook, type HookEvent, platformTerminal, PtySession, pythonTerminal, type SessionOptions, withPathFirst } from '../daemon/session.ts';
import { tempDir } from './helpers.ts';

const FAKE = path.join(import.meta.dirname, 'fake-claude.ts');

const options = (dir: string, more: Partial<SessionOptions> = {}): SessionOptions => ({
  jobId: 'm1',
  name: 'm1: test',
  cwd: dir,
  sessionId: '00000000-0000-4000-8000-000000000001',
  resume: false,
  prompt: '',
  eventsFile: path.join(dir, 'm1.jsonl'),
  screenFile: path.join(dir, 'm1.log'),
  permissionHook: { command: 'node', args: ['permission-hook.ts', 'pipe', 'm1'] },
  homeGuard: { command: 'node', args: ['home-guard.ts', 'C:\\Users\\m', 'm1'] },
  appendSystemPrompt: 'x',
  ...more,
});

test('on Windows every hook runs in exec form, and the PowerShell tool is guarded too', () => {
  const s = claudeSettings(options('/d'), 'win32') as { hooks: Record<string, { matcher?: string; hooks: Record<string, unknown>[] }[]> };
  assert.deepEqual(s.hooks.Stop[0].hooks[0], { type: 'command', command: process.execPath, args: [path.join(import.meta.dirname, '../daemon/append-event.ts'), path.join('/d', 'm1.jsonl')] });
  assert.deepEqual(s.hooks.PermissionRequest[0].hooks[0], { type: 'command', command: 'node', args: ['permission-hook.ts', 'pipe', 'm1'], timeout: 86400 });
  assert.equal(s.hooks.PreToolUse[1].matcher, 'Write|Edit|MultiEdit|NotebookEdit|Bash|PowerShell');
  assert.deepEqual(s.hooks.PreToolUse[1].hooks[0].args, ['home-guard.ts', 'C:\\Users\\m', 'm1']);
});

test('on Linux the event hook stays a shell command', () => {
  assert.equal(eventHook("/s/j1's.jsonl", 'linux'), `cat >> '/s/j1'\\''s.jsonl'; echo >> '/s/j1'\\''s.jsonl'`);
  const s = claudeSettings(options('/d', { permissionHook: 'ph', homeGuard: 'guard' }), 'linux') as { hooks: Record<string, { matcher?: string; hooks: unknown[] }[]> };
  assert.equal(s.hooks.PreToolUse[1].matcher, 'Write|Edit|MultiEdit|NotebookEdit|Bash');
});

test('with a settings file, --settings names the file', () => {
  const a = claudeArgs(options('/d'), 'win32', 'C:\\state\\m1.settings.json');
  assert.equal(a[a.indexOf('--settings') + 1], 'C:\\state\\m1.settings.json');
});

test('on Linux a missing working folder fails the terminal instead of throwing', { skip: process.platform === 'win32' }, async () => {
  const missing = path.join(tempDir(), 'missing');
  const terminal = pythonTerminal('claude', [], missing, process.env);
  let output = '';
  terminal.onData((d) => void (output += d.toString()));
  const code = await new Promise<number | null>((resolve) => terminal.onExit(resolve));
  assert.equal(code, null);
  assert.match(output, new RegExp(`the working folder ${missing} does not exist`));
});

test('withPathFirst keeps the name the PATH variable has', () => {
  assert.deepEqual(withPathFirst({ Path: 'C:\\Windows', X: '1' }, 'C:\\voice-control-mcp\\bin', ';'), { Path: 'C:\\voice-control-mcp\\bin;C:\\Windows', X: '1' });
  assert.deepEqual(withPathFirst({ PATH: '/usr/bin' }, '/b', ':'), { PATH: '/b:/usr/bin' });
  assert.deepEqual(withPathFirst({}, '/b', ':'), { PATH: '/b:' });
});

// [Claude] Run the Windows way (exec-form hooks through append-event.ts, settings in a file) on every platform, and the
// [Claude] Linux way (shell hooks, settings on the command line) where there is a shell.
const ways = process.platform === 'win32' ? (['win32'] as const) : (['linux', 'win32'] as const);
for (const way of ways) test(`a real pseudo-terminal, hooks the ${way} way: the session starts, a typed message is taken, the reply arrives, /exit ends it`, async () => {
  const dir = tempDir();
  const events: HookEvent[] = [];
  let exited: (code: number | null) => void;
  const exit = new Promise<number | null>((r) => (exited = r));
  const unexpected: string[] = [];
  // [Claude] Run the fake through Node in the terminal of this platform, with the arguments the real claude would get.
  const terminal = (_file: string, args: string[], cwd: string, env: NodeJS.ProcessEnv) => platformTerminal(process.execPath, [FAKE, ...args], cwd, env);
  const session = new PtySession(
    options(dir),
    {
      onEvent: (e) => events.push(e),
      onUnreadable: (line) => unexpected.push(`unreadable: ${line}`),
      onTrustPrompt: () => unexpected.push('trust prompt'),
      onUndelivered: (why) => unexpected.push(`undelivered: ${why}`),
      onNoStart: () => unexpected.push('no start'),
      onExit: (code) => exited(code),
    },
    terminal,
    'claude',
    way,
  );
  const waitFor = async (what: string, pred: () => boolean) => {
    for (let i = 0; i < 300 && !pred(); i++) await new Promise((r) => setTimeout(r, 100));
    assert.ok(pred(), `timed out waiting for ${what}; screen: ${session.screenTail()}`);
  };
  await waitFor('SessionStart', () => events.some((e) => e.hook_event_name === 'SessionStart'));
  session.type('hello there');
  await waitFor('Stop', () => events.some((e) => e.hook_event_name === 'Stop'));
  assert.equal(events.find((e) => e.hook_event_name === 'UserPromptSubmit')?.prompt, 'hello there');
  assert.equal(events.find((e) => e.hook_event_name === 'Stop')?.last_assistant_message, 'echo: hello there');
  assert.equal(events.find((e) => e.hook_event_name === 'PreToolUse')?.tool_name, 'Read');
  session.close();
  assert.equal(await exit, 0);
  assert.deepEqual(unexpected, []);
});

test('a real pseudo-terminal: the question whether to trust the folder is reported', async () => {
  const dir = tempDir();
  const terminal = (_file: string, args: string[], cwd: string, env: NodeJS.ProcessEnv) => platformTerminal(process.execPath, [FAKE, ...args], cwd, env);
  let trusted: () => void;
  const asked = new Promise<void>((r) => (trusted = r));
  let exited: () => void;
  const exit = new Promise<void>((r) => (exited = r));
  const session = new PtySession(
    options(dir, { prompt: 'ask whether to trust' }),
    { onEvent: () => {}, onUnreadable: () => {}, onTrustPrompt: () => trusted(), onUndelivered: () => {}, onNoStart: () => {}, onExit: () => exited() },
    terminal,
  );
  await asked;
  session.close();
  await exit;
});
