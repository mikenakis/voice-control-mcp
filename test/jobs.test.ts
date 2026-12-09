import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { autoStepFrom, COMMAND_STEP_MAX_LENGTH, JobRunner, PROGRESS_NOTE_MAX_LENGTH, latestStep, NOTES_KEPT, questionIn, STUCK_AFTER_MS, summarize, unansweredQueued } from '../daemon/jobs.ts';
import type { Notice } from '../daemon/notify.ts';
import { claudeArgs } from '../daemon/session.ts';
import { Store } from '../daemon/store.ts';
import { fakeFactory, gitRepo, tempDir } from './helpers.ts';

function setup(transcripts = true) {
  const home = tempDir();
  const state = tempDir();
  const { factory, sessions } = fakeFactory();
  const store = new Store(path.join(state, 'jobs.json'));
  const runner = new JobRunner({
    store,
    factory,
    home,
    eventsDir: path.join(state, 'events'),
    screensDir: path.join(state, 'screens'),
    permissionHook: (id) => `hook ${id}`,
    hasTranscript: () => transcripts,
  });
  return { home, state, runner, sessions, store };
}

test('start: a job runs in home by default, gets an id, and finishes on Stop', () => {
  const { runner, sessions, home } = setup();
  const job = runner.start({ message: 'list my files please' });
  assert.equal(job.id, 'j1');
  assert.equal(job.status, 'working');
  assert.equal(job.cwd, path.join(home, 'jobs'));
  assert.equal(job.addDir, home);
  assert.equal(sessions[0].opts.addDir, home);
  assert.equal(sessions[0].opts.prompt, 'list my files please');
  assert.equal(sessions[0].opts.resume, false);
  // [Claude] Escape the folders, because on Windows their backslashes would be read as escapes.
  const re = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  assert.match(sessions[0].opts.appendSystemPrompt, new RegExp(`working folder is ${re(home)} \\(you start in ${re(path.join(home, 'jobs'))}`));
  sessions[0].stop('Here they are.');
  assert.equal(runner.get('j1').status, 'done');
  assert.equal(runner.get('j1').lastReply, 'Here they are.');
});

test('one job at a time: a second start is refused while one works', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'first' });
  assert.throws(() => runner.start({ message: 'second' }), /^VoiceControlError: Orion is still busy with: first\. It does one thing at a time/);
  sessions[0].stop('ok');
  assert.equal(runner.start({ message: 'second' }).id, 'j2');
});

/** [Claude] Writes a transcript of Claude Code, one JSON object per line, and returns its path. */
function transcript(...entries: object[]): string {
  const file = path.join(tempDir(), 'transcript.jsonl');
  fs.writeFileSync(file, entries.map((e) => JSON.stringify(e)).join('\n') + '\n');
  return file;
}
const userEntry = (content: unknown) => ({ type: 'user', message: { role: 'user', content } });
const replyEntry = (text: string) => ({ type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text }] } });
const toolEntry = () => ({ type: 'assistant', message: { role: 'assistant', content: [{ type: 'tool_use', name: 'Bash', input: {} }] } });
const enqueue = (content: string) => ({ type: 'queue-operation', operation: 'enqueue', content });
const absorbed = (prompt: string) => ({ type: 'attachment', attachment: { type: 'queued_command', prompt } });

test('a message sent while a turn runs is queued in the live session, and the turn that takes it in ends the job', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'first' });
  const sent = runner.send('j1', 'also this\nplease');
  assert.equal(sent.queued, true);
  assert.deepEqual(sessions[0].typed, ['also this please']);
  assert.deepEqual(runner.get('j1').queued, ['also this please']);
  assert.equal(runner.get('j1').turns, 1);
  const file = transcript(userEntry('first'), toolEntry(), enqueue('also this please'), userEntry([{ type: 'tool_result' }]), absorbed('also this please'), replyEntry('FIRST and THIS'));
  sessions[0].stop('FIRST and THIS', file);
  assert.equal(runner.get('j1').status, 'done');
  assert.equal(runner.get('j1').lastReply, 'FIRST and THIS');
  assert.equal(runner.get('j1').queued, undefined);
});

test('a queued message that runs as a turn of its own holds the job working until that turn ends', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'first' });
  runner.send('j1', 'second');
  const entries = [userEntry('first'), enqueue('second'), replyEntry('FIRST')];
  sessions[0].stop('FIRST', transcript(...entries));
  assert.equal(runner.get('j1').status, 'working');
  assert.deepEqual(runner.get('j1').replies, ['FIRST']);
  assert.equal(runner.get('j1').autoStep?.note, 'going on with the message sent while it worked');
  sessions[0].stop('SECOND', transcript(...entries, { type: 'queue-operation', operation: 'dequeue' }, userEntry('second'), replyEntry('SECOND')));
  assert.equal(runner.get('j1').status, 'done');
  assert.equal(runner.get('j1').lastReply, 'FIRST\n\nSECOND');
});

test('a queued message counts as answered when the transcript cannot be read', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'first' });
  runner.send('j1', 'second');
  sessions[0].stop('FIRST', path.join(tempDir(), 'missing.jsonl'));
  assert.equal(runner.get('j1').status, 'done');
});

test('a message is refused while the job waits for a yes or no, and stopping a job drops its queued messages', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'first' });
  runner.requestPermission('j1', { tool_name: 'Bash', tool_input: { command: 'ls' } });
  assert.throws(() => runner.send('j1', 'more'), /waiting for a yes or no/);
  runner.answer('yes', 'j1');
  runner.send('j1', 'more');
  runner.stop('j1');
  assert.equal(sessions[0].droppedQueue, 1);
  assert.equal(runner.get('j1').queued, undefined);
  runner.send('j1', 'carry on');
  runner.stop('j1');
  assert.equal(sessions[0].interrupted, 2);
  assert.equal(sessions[0].droppedQueue, 1);
});

test('unansweredQueued: only a message taken in before the last reply, after its enqueue, counts as answered', () => {
  const t = (...entries: object[]) => entries.map((e) => JSON.stringify(e)).join('\n') + '\n{"type":"cut off';
  // [Claude] An earlier prompt with the same words does not count, because it comes before the enqueue.
  assert.deepEqual(unansweredQueued(t(userEntry('yes'), replyEntry('ok?'), enqueue('yes'), replyEntry('done')), 'done', ['yes']), ['yes']);
  assert.deepEqual(unansweredQueued(t(enqueue('a'), absorbed('a'), replyEntry('done')), 'done', ['a']), []);
  // [Claude] A reply of the next turn already in the transcript does not move the end of the turn that stopped.
  assert.deepEqual(unansweredQueued(t(enqueue('a'), replyEntry('done'), userEntry('a'), replyEntry('next')), 'done', ['a']), ['a']);
  assert.deepEqual(unansweredQueued(t(enqueue('a'), enqueue('b'), absorbed('a'), replyEntry('done')), 'done', ['a', 'b']), ['b']);
  // [Claude] A message typed just after the turn ended is a plain prompt, without an enqueue.
  assert.deepEqual(unansweredQueued(t(userEntry('first'), replyEntry('one'), userEntry('b'), replyEntry('two')), 'two', ['b']), []);
});

test('continue: types into the live session; resumes when its process is gone', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'first' });
  sessions[0].stop('ok');
  runner.send('j1', 'and then this');
  assert.deepEqual(sessions[0].typed, ['and then this']);
  assert.equal(runner.get('j1').turns, 2);
  sessions[0].stop('ok again');
  sessions[0].exit(0);
  runner.send('j1', 'later');
  assert.equal(sessions.length, 2);
  assert.equal(sessions[1].opts.resume, true);
  assert.equal(sessions[1].opts.sessionId, runner.get('j1').sessionId);
});

test('continue without a saved transcript starts the same session id fresh', () => {
  const { runner, sessions } = setup(false);
  runner.start({ message: 'first' });
  sessions[0].exit(1); // failed early
  assert.equal(runner.get('j1').status, 'failed');
  runner.send('j1', 'again');
  assert.equal(sessions[1].opts.resume, false);
});

test('starting a new job closes the previous live session and deletes the previous job with its files', () => {
  const { runner, sessions, state } = setup();
  runner.start({ message: 'first' });
  sessions[0].stop('ok');
  // [Claude] Make the files of the job by hand, because a fake session makes none.
  const files = [path.join(state, 'events', 'j1.jsonl'), path.join(state, 'events', 'j1.settings.json'), path.join(state, 'screens', 'j1.log')];
  for (const file of files) {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, '');
  }
  runner.start({ message: 'second' });
  assert.equal(sessions[0].closed, true);
  assert.deepEqual(runner.list().map((j) => j.id), ['j2']);
  assert.equal(runner.current()?.id, 'j2');
  for (const file of files) assert.ok(!fs.existsSync(file), file);
});

test('on startup only the latest job is kept', () => {
  const state = tempDir();
  const store = new Store(path.join(state, 'jobs.json'));
  ['a', 'b', 'c'].forEach((message, i) => {
    store.add({ id: store.nextId(), title: message, folder: '/', cwd: '/', sessionId: message, status: 'done', turns: 1, createdAt: 1000 + i, updatedAt: 1000 + i });
  });
  const { factory } = fakeFactory();
  const runner = new JobRunner({ store, factory, home: tempDir(), eventsDir: state, screensDir: state, permissionHook: () => 'hook' });
  assert.deepEqual(runner.list().map((j) => j.title), ['c']);
  assert.deepEqual(new Store(path.join(state, 'jobs.json')).all().map((j) => j.title), ['c']);
});

test('a reply ending in QUESTION: marks the job as asking', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'rename it' });
  sessions[0].stop('Two functions are called main.\nQUESTION: Which one, the one in app.ts or cli.ts?');
  assert.equal(runner.get('j1').status, 'question');
  assert.equal(questionIn('All done.'), undefined);
  assert.equal(questionIn('Hmm.\n**QUESTION:** Which?'), 'Which?');
});

test('permission: answered through Voice Control MCP', async () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'make a file' });
  const wait = runner.requestPermission('j1', { tool_name: 'Write', tool_input: { file_path: '/home/m/x.txt', content: 'x' } });
  const job = runner.get('j1');
  assert.equal(job.status, 'permission');
  assert.equal(job.permission?.summary, 'create or overwrite /home/m/x.txt');
  assert.throws(() => runner.start({ message: 'other' }), /waiting for a yes or no \(it wants to create or overwrite \/home\/m\/x.txt\)/);
  runner.answer('no');
  assert.deepEqual(await wait.decision, { behavior: 'deny', message: 'Alex said no.' });
  assert.equal(runner.get('j1').status, 'working');
  assert.throws(() => runner.answer('yes'), /No job is waiting/);
  sessions[0].stop('ok');
});

test('permission: answered elsewhere (hook cancelled) drops the question', () => {
  const { runner } = setup();
  runner.start({ message: 'make a file' });
  const wait = runner.requestPermission('j1', { tool_name: 'Bash', tool_input: { command: 'rm -r build' } });
  assert.equal(runner.get('j1').permission?.summary, 'run the command: rm -r build');
  wait.cancel();
  assert.equal(runner.get('j1').status, 'working');
  assert.equal(runner.get('j1').permission, undefined);
  assert.throws(() => runner.answer('yes'), /No job is waiting/);
});

test('stop: interrupts the live session; a later Stop event does not overwrite it', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'long task' });
  runner.stop();
  assert.equal(sessions[0].interrupted, 1);
  sessions[0].stop('Interrupted');
  assert.equal(runner.get('j1').status, 'stopped');
  assert.throws(() => runner.stop(), /No job is running/);
});

test('a refused start does not use up a job id', () => {
  const { runner, sessions } = setup();
  assert.throws(() => runner.start({ message: 'x', folder: 'missing' }), /There is no folder/);
  assert.equal(runner.start({ message: 'x' }).id, 'j1');
  sessions[0].stop('ok');
});

test('a job in a project repository works in the folder itself, on its branch', () => {
  const { runner, sessions, home } = setup();
  const repo = gitRepo(path.join(home, 'projects/app'));
  const job = runner.start({ message: 'fix it', folder: '~/projects/app' });
  assert.equal(job.repo, repo);
  assert.equal(job.branch, 'main');
  assert.match(job.startCommit!, /^[0-9a-f]{40}$/);
  assert.equal(sessions[0].opts.cwd, repo);
  assert.equal(sessions[0].opts.addDir, undefined);
  assert.match(sessions[0].opts.appendSystemPrompt, /in the git repository .*, on branch main\. You work directly there/);
  assert.match(sessions[0].opts.appendSystemPrompt, /Don't rewrite history/);
  assert.match(sessions[0].opts.appendSystemPrompt, /uncommitted changes that you did not make, report them/);
});

test('a job outside any repository is warned there is no undo', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  assert.match(sessions[0].opts.appendSystemPrompt, /not in a git repository, so your changes there can't be undone/);
});

test('trust prompt fails the job with instructions', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  sessions[0].cb.onTrustPrompt();
  assert.equal(runner.get('j1').status, 'failed');
  assert.match(runner.get('j1').error!, /trust/);
});

test('progress: a running job records its numbered notes; a new turn clears them and numbering goes on', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  const started = runner.get('j1').activityAt!;
  assert.ok(started > 0);
  runner.progress('j1', '  Read   the spec\n');
  assert.deepEqual(runner.get('j1').notes?.map((s) => [s.n, s.note]), [[1, 'Read the spec']]);
  assert.ok(runner.get('j1').activityAt! >= started);
  assert.throws(() => runner.progress('j1', ' '), /empty/);
  runner.progress('j1', 'x'.repeat(500));
  assert.equal(runner.get('j1').notes?.at(-1)?.note.length, 200);
  for (let i = 0; i < NOTES_KEPT; i++) runner.progress('j1', `step ${i}`);
  assert.equal(runner.get('j1').notes?.length, NOTES_KEPT);
  assert.equal(runner.get('j1').notes?.at(-1)?.n, NOTES_KEPT + 2);
  sessions[0].stop('ok');
  assert.throws(() => runner.progress('j1', 'late'), /isn't running/);
  runner.send('j1', 'more');
  assert.equal(runner.get('j1').notes, undefined);
  runner.progress('j1', 'Again');
  assert.equal(runner.get('j1').notes?.[0].n, NOTES_KEPT + 3);
});

test('progress: a note that asks Alex for something is refused with how to ask instead', () => {
  const { runner } = setup();
  runner.start({ message: 'x' });
  for (const note of [
    'Alex, the password manager is showing the database in its new place. Please unlock it once.',
    'Shall I delete the old folder?',
    'Waiting for you, please plug in the drive',
    'alex: the phone needs unlocking',
  ]) {
    assert.throws(() => runner.progress('j1', note), /QUESTION:/, note);
  }
  assert.equal(runner.get('j1').notes, undefined);
  runner.progress('j1', 'Checking what Alex changed in the spec');
  runner.progress('j1', 'Estimate: about an hour.');
  assert.equal(runner.get('j1').notes?.length, 2);
});

test('automatic steps: tool calls of a running job become steps, repeats and unknown tools are skipped', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  sessions[0].tool('Read', { file_path: '/home/m/projects/app/jobs.ts' });
  assert.deepEqual(runner.get('j1').autoStep, { n: 1, note: 'reading jobs.ts', at: runner.get('j1').autoStep!.at, auto: true });
  sessions[0].tool('Read', { file_path: '/home/m/projects/app/jobs.ts' });
  sessions[0].tool('ToolSearch', { query: 'x' });
  assert.equal(runner.get('j1').lastStep, 1);
  runner.progress('j1', 'Read the code');
  sessions[0].tool('Bash', { command: 'npm test', description: 'Run the tests' });
  assert.deepEqual([runner.get('j1').autoStep?.n, runner.get('j1').autoStep?.note], [3, 'Run the tests']);
  assert.equal(latestStep(runner.get('j1'))?.note, 'Run the tests');
  runner.progress('j1', 'Tests pass');
  assert.equal(latestStep(runner.get('j1'))?.note, 'Tests pass');
  sessions[0].stop('ok');
  sessions[0].tool('Read', { file_path: '/a/b.ts' }); // [Claude] after the turn: not a step
  assert.equal(runner.get('j1').lastStep, 4);
});

test('autoStepFrom: what each tool call is called aloud', () => {
  assert.equal(autoStepFrom('Bash', { command: 'rm -rf x', description: 'Remove the build folder' }), 'Remove the build folder');
  const step = autoStepFrom('Bash', { command: 'git push\n  origin main' })!;
  assert.match(step, /^a command with no description \(do not read the command aloud;.*"running git"\): git push origin main$/);
  assert.ok(autoStepFrom('Bash', { command: 'x'.repeat(5000) })!.endsWith(`: ${'x'.repeat(COMMAND_STEP_MAX_LENGTH)}`));
  assert.equal(autoStepFrom('Bash', {}), 'running a command');
  assert.equal(autoStepFrom('Read', { file_path: `/a/${'y'.repeat(500)}` })!.length, PROGRESS_NOTE_MAX_LENGTH);
  assert.equal(autoStepFrom('Edit', { file_path: '/a/b/c.ts' }), 'editing c.ts');
  assert.equal(autoStepFrom('Write', { file_path: '/a/new.md' }), 'writing new.md');
  assert.equal(autoStepFrom('Grep', { pattern: 'x' }), 'searching the files');
  assert.equal(autoStepFrom('WebSearch', { query: 'x' }), 'searching the web');
  assert.equal(autoStepFrom('Task', { description: 'Find the tests', prompt: '...' }), 'a subagent: Find the tests');
  const todos = [{ content: 'Write tests', status: 'completed', activeForm: 'Writing tests' }, { content: 'Run tests', status: 'in_progress', activeForm: 'Running tests' }];
  assert.equal(autoStepFrom('TodoWrite', { todos }), 'Running tests');
  assert.equal(autoStepFrom('TodoWrite', { todos: [todos[0]] }), undefined);
  assert.equal(autoStepFrom('mcp__x__y', {}), undefined);
});

function notifying() {
  const home = tempDir();
  const state = tempDir();
  const { factory, sessions } = fakeFactory();
  const sent: Notice[] = [];
  const runner = new JobRunner({ store: new Store(path.join(state, 'jobs.json')), factory, home, eventsDir: state, screensDir: state, permissionHook: () => 'hook', hasTranscript: () => true, notify: (n) => sent.push(n), stuckCheckMs: 3_600_000 });
  return { runner, sessions, sent };
}

test('notifications: finished, a question, a yes or no, and a failure; a stop sends none', () => {
  const { runner, sessions, sent } = notifying();
  runner.start({ message: 'tidy up' });
  assert.equal(sent.length, 0);
  sessions[0].stop('Tidied.');
  assert.deepEqual(sent.pop(), { title: 'Orion finished', message: 'Tidied.', priority: 3 });
  runner.send('j1', 'more');
  sessions[0].stop('Hmm.\nQUESTION: Which folder?');
  assert.deepEqual(sent.pop(), { title: 'Orion asks you something', message: 'Which folder?', priority: 4 });
  runner.send('j1', 'Downloads');
  runner.requestPermission('j1', { tool_name: 'Bash', tool_input: { command: 'rm x' } });
  assert.deepEqual(sent.pop(), { title: 'Orion needs a yes or no', message: 'It wants to run the command: rm x.', priority: 4 });
  runner.stop('j1');
  assert.equal(sent.length, 0);
  runner.send('j1', 'again');
  sessions[0].cb.onUndelivered('Lost.');
  assert.equal(sent.pop()?.title, 'Orion failed');
  runner.shutdown();
});

test('stuck: a quiet working job is reported once per quiet spell, and never stopped', (t) => {
  // [Claude] Control the clock, because on a fast machine "Linked" below can land in the same millisecond as "Started
  // [Claude] the build", and then it counts as the same quiet spell.
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const { runner, sessions, sent } = notifying();
  runner.start({ message: 'long build' });
  runner.progress('j1', 'Started the build');
  const at = runner.get('j1').activityAt!;
  runner.checkStuck(at + STUCK_AFTER_MS - 1);
  assert.equal(sent.length, 0);
  runner.checkStuck(at + STUCK_AFTER_MS);
  assert.deepEqual(sent.pop(), { title: 'Orion looks stuck', message: 'No activity for 10 minutes on: long build. Latest step: Started the build', priority: 4 });
  runner.checkStuck(at + 2 * STUCK_AFTER_MS);
  assert.equal(sent.length, 0); // [Claude] once per quiet spell
  assert.equal(runner.get('j1').status, 'working');
  assert.equal(sessions[0].interrupted, 0);
  t.mock.timers.tick(1);
  runner.progress('j1', 'Linked');
  runner.checkStuck(runner.get('j1').activityAt! + STUCK_AFTER_MS);
  assert.equal(sent.pop()?.title, 'Orion looks stuck');
  runner.shutdown();
});

test('a session that never starts fails the job with its screen, and is closed', () => {
  const { runner, sessions, state } = setup();
  runner.start({ message: 'x' });
  assert.equal(sessions[0].opts.screenFile, path.join(state, 'screens', 'j1.log'));
  sessions[0].cb.onNoStart('Adding a new directory: /home/alex');
  const job = runner.get('j1');
  assert.equal(job.status, 'failed');
  assert.match(job.error!, /didn't start within 60 s/);
  assert.match(job.error!, /screens[\\/]j1\.log/);
  assert.match(job.error!, /Adding a new directory/);
  assert.equal(sessions[0].closed, true);
});

test('a warm session that never starts is closed and not restarted soon', async () => {
  const home = tempDir();
  const state = tempDir();
  const { factory, sessions } = fakeFactory();
  const runner = new JobRunner({ store: new Store(path.join(state, 'jobs.json')), factory, home, eventsDir: state, screensDir: state, permissionHook: () => 'hook', warm: true, warmDelayMs: 0 });
  await new Promise((r) => setTimeout(r, 20));
  sessions[0].cb.onNoStart('a question');
  assert.equal(sessions[0].closed, true);
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(sessions.length, 1);
  assert.equal(runner.list().length, 0);
  runner.shutdown();
});

test('an undelivered message fails the job and closes its session; the next message resumes it', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'first' });
  sessions[0].stop('ok');
  runner.send('j1', 'more');
  sessions[0].cb.onUndelivered("Claude Code didn't take the message within 30 s.");
  assert.equal(runner.get('j1').status, 'failed');
  assert.equal(runner.get('j1').error, "Claude Code didn't take the message within 30 s. Send the message again.");
  assert.equal(sessions[0].closed, true);
  runner.send('j1', 'more');
  assert.equal(sessions[1].opts.resume, true);
  assert.equal(sessions[1].opts.prompt, 'more');
});

test('a message sent while the session is still exiting goes to a new session, which the old exit does not fail (m6)', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'first' });
  sessions[0].slowExit = true;
  sessions[0].stop('ok');
  runner.send('j1', 'more');
  sessions[0].cb.onUndelivered('Claude Code received a different message than the one typed: "firstmore".');
  assert.equal(sessions[0].closed, true);
  runner.send('j1', 'more');
  assert.deepEqual(sessions[0].typed, ['more']);
  assert.equal(sessions.length, 2);
  assert.equal(sessions[1].opts.resume, true);
  sessions[0].exit(0);
  assert.equal(runner.get('j1').status, 'working');
  sessions[1].stop('done');
  assert.equal(runner.get('j1').status, 'done');
});

test('a restart fails turns that were running', () => {
  const { runner, state } = setup();
  runner.start({ message: 'x' });
  const again = new JobRunner({ store: new Store(path.join(state, 'jobs.json')), factory: fakeFactory().factory, home: '/', eventsDir: state, screensDir: state, permissionHook: () => '' });
  assert.equal(again.get('j1').status, 'failed');
  assert.match(again.get('j1').error!, /restarted/);
});

test('claudeArgs: explicit permission mode, remote control, hooks, new vs resume', () => {
  const base = { jobId: 'j1', name: 'j1: x', cwd: '/', sessionId: 'abc', prompt: 'do\nit', eventsFile: "/s/it's.jsonl", screenFile: '/s/j1.log', permissionHook: 'hook', appendSystemPrompt: 'sys' };
  const a = claudeArgs({ ...base, resume: false }, 'linux');
  assert.deepEqual(a.slice(0, 4), ['--name', 'j1: x', '--permission-mode', 'auto']);
  assert.deepEqual(claudeArgs({ ...base, resume: false, remoteControl: true }, 'linux').slice(0, 2), ['--remote-control', 'j1: x']);
  const skipping = claudeArgs({ ...base, resume: false, skipPermissions: true }, 'linux');
  assert.deepEqual(skipping.slice(0, 3), ['--name', 'j1: x', '--dangerously-skip-permissions']);
  assert.ok(!skipping.includes('--permission-mode'));
  // [Claude] The warning of --dangerously-skip-permissions would wait for an answer in the terminal.
  assert.equal(JSON.parse(skipping[skipping.indexOf('--settings') + 1]).skipDangerousModePermissionPrompt, true);
  assert.equal(JSON.parse(a[a.indexOf('--settings') + 1]).skipDangerousModePermissionPrompt, undefined);
  assert.deepEqual(a.slice(-4), ['--session-id', 'abc', '--', 'do it']);
  const settings = JSON.parse(a[a.indexOf('--settings') + 1]);
  assert.equal(settings.hooks.PermissionRequest[0].hooks[0].command, 'hook');
  assert.deepEqual(settings.hooks.SessionStart, settings.hooks.Stop);
  assert.deepEqual(settings.hooks.StopFailure, settings.hooks.Stop); // [Claude] failed turns are logged
  assert.equal(settings.hooks.Stop[0].hooks[0].command, `cat >> '/s/it'\\''s.jsonl'; echo >> '/s/it'\\''s.jsonl'`);
  assert.equal(settings.permissions, undefined);
  assert.deepEqual(settings.hooks.PreToolUse, [{ matcher: '*', ...settings.hooks.Stop[0] }]); // [Claude] every tool call is logged
  const rules = { allow: ['Read'], ask: [], deny: [] };
  const d = claudeArgs({ ...base, resume: false, addDir: '/home/m', permissions: rules }, 'linux');
  assert.ok(!d.includes('--add-dir')); // [Claude] since Claude Code 2.1.326, --add-dir asks in the terminal
  assert.deepEqual(d.slice(-4), ['--session-id', 'abc', '--', 'do it']);
  assert.deepEqual(JSON.parse(d[d.indexOf('--settings') + 1]).permissions, { ...rules, additionalDirectories: ['/home/m'] });
  const r = claudeArgs({ ...base, resume: true }, 'linux');
  assert.deepEqual(r.slice(-4), ['--resume', 'abc', '--', 'do it']);
});

test('summarize names the full target', () => {
  assert.equal(summarize('Edit', { file_path: '/a/b.ts' }), 'edit /a/b.ts');
  assert.equal(summarize('WebFetch', { url: 'https://x.y' }), 'fetch https://x.y');
  assert.equal(summarize('mcp__x__y', { a: 1 }), 'use mcp__x__y: {"a":1}');
});

test('warm session: prepared when idle, adopted by the next home-folder job, then prepared again', async () => {
  const home = tempDir();
  const state = tempDir();
  const { factory, sessions } = fakeFactory();
  const runner = new JobRunner({ store: new Store(path.join(state, 'jobs.json')), factory, home, eventsDir: state, screensDir: state, permissionHook: (id) => `hook ${id}`, hasTranscript: () => true, warm: true, warmDelayMs: 0 });
  const tick = () => new Promise((r) => setTimeout(r, 20));
  await tick();
  assert.equal(runner.warmFor, 'j1');
  assert.equal(sessions.length, 1);
  assert.equal(sessions[0].opts.prompt, ''); // started with no task
  assert.equal(sessions[0].opts.cwd, path.join(home, 'jobs'));
  assert.equal(sessions[0].opts.addDir, home);
  assert.match(sessions[0].opts.appendSystemPrompt, /never mention jobs, job names or job numbers/);
  assert.doesNotMatch(sessions[0].opts.appendSystemPrompt, /\bj1\b/);

  const job = runner.start({ message: 'which folders are in my home folder?' });
  assert.equal(sessions.length, 1); // no new process
  assert.deepEqual(sessions[0].typed, ['which folders are in my home folder?']);
  assert.equal(job.id, 'j1');
  assert.equal(job.sessionId, sessions[0].opts.sessionId);
  assert.equal(job.title, 'which folders are in my home folder?');
  assert.equal(runner.get('j1').status, 'working');
  assert.equal(runner.warmFor, undefined);
  await tick();
  assert.equal(sessions.length, 1); // never warms while a job is busy

  sessions[0].stop('Ten folders.');
  assert.equal(runner.get('j1').status, 'done');
  await tick();
  assert.equal(runner.warmFor, 'j2');
  assert.equal(sessions.length, 2);
  assert.equal(sessions[0].closed, false); // j1's session stays for follow-ups

  // a job somewhere else starts cold; the warm session for j2 is now stale and gets replaced later
  const repo = gitRepo(path.join(home, 'projects/app'));
  const cold = runner.start({ message: 'fix it', folder: repo });
  assert.equal(cold.id, 'j2');
  assert.equal(sessions.length, 3);
  assert.equal(sessions[2].opts.prompt, 'fix it');
  sessions[2].stop('Fixed.');
  await tick();
  assert.equal(runner.warmFor, 'j3');
  assert.equal(sessions[1].closed, true); // the stale warm session for j2 was closed
  runner.shutdown();
});

test('warm session: events before adoption are ignored, and an unused exit backs off', async () => {
  const home = tempDir();
  const state = tempDir();
  const { factory, sessions } = fakeFactory();
  const store = new Store(path.join(state, 'jobs.json'));
  const runner = new JobRunner({ store, factory, home, eventsDir: state, screensDir: state, permissionHook: () => 'hook', warm: true, warmDelayMs: 0 });
  await new Promise((r) => setTimeout(r, 20));
  sessions[0].stop('stray');
  assert.equal(runner.list().length, 0);
  sessions[0].exit(1);
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(runner.warmFor, undefined); // backed off, not restarted in a loop
  assert.equal(sessions.length, 1);
  assert.equal(runner.start({ message: 'cold then' }).id, 'j1');
  assert.equal(sessions[1].opts.prompt, 'cold then');
  runner.shutdown();
});

test('every job gets the permission rules in its settings, read fresh at each start', async () => {
  const home = tempDir();
  const state = tempDir();
  const { factory, sessions } = fakeFactory();
  let rules = { allow: ['Bash(npm test:*)'], ask: ['Bash(git push:*)'], deny: ['Bash(rm -rf:*)'] };
  const runner = new JobRunner({ store: new Store(path.join(state, 'jobs.json')), factory, home, eventsDir: state, screensDir: state, permissionHook: () => 'hook', permissions: () => rules });
  runner.start({ message: 'one' });
  const s1 = JSON.parse(claudeArgs(sessions[0].opts)[claudeArgs(sessions[0].opts).indexOf('--settings') + 1]);
  assert.deepEqual(s1.permissions, { ...rules, additionalDirectories: [home] });
  sessions[0].stop('ok');
  rules = { ...rules, deny: [...rules.deny, 'Bash(git merge:*)'] };
  runner.start({ message: 'two' });
  assert.deepEqual(sessions[1].opts.permissions?.deny, ['Bash(rm -rf:*)', 'Bash(git merge:*)']);
});

test('no job starts without readable permission rules', async () => {
  const { loadPermissions } = await import('../daemon/daemon.ts');
  const dir = tempDir();
  assert.throws(() => loadPermissions(path.join(dir, 'missing.json')), /can't be read/);
  fs.writeFileSync(path.join(dir, 'bad.json'), JSON.stringify({ deny: ['x'], ask: 'oops', allow: [] }));
  assert.throws(() => loadPermissions(path.join(dir, 'bad.json')), /"ask" as a list/);
  const { factory } = fakeFactory();
  const runner = new JobRunner({ store: new Store(path.join(dir, 'jobs.json')), factory, home: tempDir(), eventsDir: dir, screensDir: dir, permissionHook: () => '', permissions: () => loadPermissions(path.join(dir, 'missing.json')) });
  assert.throws(() => runner.start({ message: 'x' }), /no job starts/);
});

test('the real rules file: valid, nothing prohibited, and nothing asks', async () => {
  const { loadPermissions } = await import('../daemon/daemon.ts');
  const r = loadPermissions();
  assert.equal(r.deny.length, 0); // Alex: nothing outright prohibited
  assert.equal(r.ask.length, 0); // [Claude] Alex, 2026-11-27: nothing asks
  for (const rule of ['Read', 'Edit', 'Bash', 'mcp__claude_ai_Claude_Docs']) assert.ok(r.allow.includes(rule), rule); // Alex: fewer questions
  assert.ok(r.allow.includes('mcp__github'), 'the extraAllow of the configuration');
  for (const rule of r.allow) assert.ok(!r.deny.includes(rule) && !r.ask.includes(rule), `${rule} is in two lists`);
});

test('a turn that fails with an API error fails the job with the reason, tells Alex, and closes the session', () => {
  const home = tempDir();
  const state = tempDir();
  const { factory, sessions } = fakeFactory();
  const sent: Notice[] = [];
  const runner = new JobRunner({ store: new Store(path.join(state, 'jobs.json')), factory, home, eventsDir: state, screensDir: state, permissionHook: () => 'hook', hasTranscript: () => true, notify: (n) => void sent.push(n) });
  runner.start({ message: 'add a rule' });
  sessions[0].cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: 'add a rule' });
  sessions[0].cb.onEvent({ hook_event_name: 'StopFailure', error: 'authentication_failed', last_assistant_message: 'Login expired · Please run /login' });
  const job = runner.get('j1');
  assert.equal(job.status, 'failed');
  assert.match(job.error!, /not logged in.*\/login.*Login expired/);
  assert.equal(sessions[0].closed, true);
  assert.equal(sent.pop()?.title, 'Orion failed');
  // [Claude] The next message starts a new process.
  runner.send('j1', 'again');
  assert.equal(sessions.length, 2);
  assert.equal(sessions[1].opts.resume, true);
  assert.equal(runner.get('j1').status, 'working');
  runner.shutdown();
});

test('a taken turn that goes idle without Stop fails the job; an idle prompt before the turn is taken does not', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  sessions[0].cb.onEvent({ hook_event_name: 'Notification', notification_type: 'idle_prompt' });
  assert.equal(runner.get('j1').status, 'working');
  sessions[0].cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: 'x' });
  sessions[0].cb.onEvent({ hook_event_name: 'Notification', notification_type: 'permission_prompt' });
  assert.equal(runner.get('j1').status, 'working');
  sessions[0].cb.onEvent({ hook_event_name: 'Notification', notification_type: 'idle_prompt' });
  assert.equal(runner.get('j1').status, 'failed');
  assert.match(runner.get('j1').error!, /without finishing it/);
  assert.equal(sessions[0].closed, true);
});

test('an idle prompt after a finished turn changes nothing', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  sessions[0].cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: 'x' });
  sessions[0].stop('ok');
  sessions[0].cb.onEvent({ hook_event_name: 'Notification', notification_type: 'idle_prompt' });
  assert.equal(runner.get('j1').status, 'done');
  assert.equal(sessions[0].closed, false);
});

const bash = (id: string) => ({ hook_event_name: 'PostToolUse', tool_name: 'Bash', tool_input: { command: 'hugo server', run_in_background: true }, tool_response: { stdout: '', backgroundTaskId: id } });
const agent = (id: string) => ({ hook_event_name: 'PostToolUse', tool_name: 'Agent', tool_input: { prompt: 'p', run_in_background: true }, tool_response: { isAsync: true, status: 'async_launched', agentId: id } });
const ended = (id: string) => ({ hook_event_name: 'UserPromptSubmit', prompt: `<task-notification>\n<task-id>${id}</task-id>\n<status>completed</status>\n</task-notification>` });

test('a job with background tasks finishes once, after the last task ends, with all its replies (j55)', () => {
  const { runner, sessions, sent } = withNotices();
  runner.start({ message: 'x' });
  const s = sessions[0];
  s.cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: 'x' });
  s.cb.onEvent(bash('b1'));
  s.cb.onEvent(agent('a1'));
  s.cb.onEvent(ended('a1')); // [Claude] during the turn
  s.cb.onEvent({ hook_event_name: 'Stop', last_assistant_message: 'the real report' });
  assert.equal(runner.get('j1').status, 'working');
  assert.equal(runner.get('j1').autoStep?.note, 'waiting for its background tasks to end');
  // [Claude] Waiting at the prompt for the background task is not a turn that ended unreported.
  s.cb.onEvent({ hook_event_name: 'Notification', notification_type: 'idle_prompt' });
  assert.equal(runner.get('j1').status, 'working');
  s.cb.onEvent(ended('b1'));
  s.cb.onEvent({ hook_event_name: 'Stop', last_assistant_message: 'the server stopped' });
  const job = runner.get('j1');
  assert.equal(job.status, 'done');
  assert.equal(job.lastReply, 'the real report\n\nthe server stopped');
  assert.equal(job.turns, 1);
  assert.equal(job.background, undefined);
  assert.deepEqual(sent.filter((n) => n.title.endsWith(' finished')).map((n) => n.title), ['Orion finished']);
  runner.shutdown();
});

test('a background task stopped with TaskStop counts as ended, and a question is read from the reply that asks it', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  const s = sessions[0];
  s.cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: 'x' });
  s.cb.onEvent(bash('b1'));
  s.cb.onEvent({ hook_event_name: 'Stop', last_assistant_message: 'Done.\nQUESTION: Push it?' });
  assert.equal(runner.get('j1').status, 'working');
  s.cb.onEvent(ended('unknown')); // [Claude] the late report of a task Voice Control MCP does not know
  s.cb.onEvent({ hook_event_name: 'PostToolUse', tool_name: 'TaskStop', tool_input: { task_id: 'b1' }, tool_response: { message: 'stopped' } });
  s.cb.onEvent({ hook_event_name: 'Stop', last_assistant_message: 'Stopped the server.' });
  const job = runner.get('j1');
  assert.equal(job.status, 'question');
  assert.equal(questionIn(job.lastReply!), 'Push it?');
  runner.shutdown();
});

test('the report of a background task that ends after the job stopped starts no turn', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  const s = sessions[0];
  s.cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: 'x' });
  s.cb.onEvent(bash('b1'));
  runner.stop('j1');
  s.cb.onEvent(ended('b1'));
  s.cb.onEvent({ hook_event_name: 'Stop', last_assistant_message: 'the server stopped' });
  assert.equal(runner.get('j1').status, 'stopped');
  assert.equal(runner.get('j1').lastReply, 'Stopped on request.');
  assert.equal(runner.get('j1').background, undefined);
  // [Claude] A prompt typed at claude.ai/code still starts a new turn.
  s.cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: 'more' });
  assert.equal(runner.get('j1').status, 'working');
  runner.shutdown();
});

test('the hand-back of a subagent run in the background counts as its end (j128)', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  const s = sessions[0];
  s.cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: 'x' });
  s.cb.onEvent(agent('a1'));
  s.cb.onEvent({ hook_event_name: 'Stop', last_assistant_message: 'Waiting for the agent.' });
  assert.equal(runner.get('j1').status, 'working');
  s.cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: '<agent-message from="a1">\n[Subagent hand-back] report\n</agent-message>' });
  s.cb.onEvent({ hook_event_name: 'Stop', last_assistant_message: 'Done.' });
  const job = runner.get('j1');
  assert.equal(job.status, 'done');
  assert.equal(job.lastReply, 'Waiting for the agent.\n\nDone.');
  assert.equal(job.background, undefined);
  runner.shutdown();
});

test('stopping a job forgets its background tasks, so the next turn in the same session does not wait for them (j128)', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  const s = sessions[0];
  s.cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: 'x' });
  s.cb.onEvent(agent('a1'));
  s.cb.onEvent({ hook_event_name: 'Stop', last_assistant_message: 'Waiting for the agent.' });
  runner.stop('j1');
  assert.equal(runner.get('j1').background, undefined);
  s.cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: 'more' });
  s.cb.onEvent({ hook_event_name: 'Stop', last_assistant_message: 'Here is more.' });
  assert.equal(runner.get('j1').status, 'done');
  assert.equal(runner.get('j1').lastReply, 'Here is more.');
  runner.shutdown();
});

test('the background tasks of a session are forgotten when it exits', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  sessions[0].cb.onEvent({ hook_event_name: 'UserPromptSubmit', prompt: 'x' });
  sessions[0].cb.onEvent(bash('b1'));
  sessions[0].cb.onExit(0, 'screen');
  assert.equal(runner.get('j1').background, undefined);
  assert.equal(runner.get('j1').status, 'failed');
});

function withNotices() {
  const home = tempDir();
  const state = tempDir();
  const { factory, sessions } = fakeFactory();
  const sent: Notice[] = [];
  const file = path.join(state, 'jobs.json');
  const store = new Store(file);
  const make = (s = store) => new JobRunner({ store: s, factory, home, eventsDir: state, screensDir: state, permissionHook: () => 'hook', hasTranscript: () => true, notify: (n) => void sent.push(n) });
  return { runner: make(), make, sessions, sent, file };
}

test('a turn cut off by a restart of Voice Control MCP fails the job and tells Alex', () => {
  const { runner, make, sent, file } = withNotices();
  runner.start({ message: 'long work' });
  // [Claude] Start a second runner on the same jobs file without closing the first, like a daemon that was killed.
  const again = make(new Store(file));
  assert.equal(again.get('j1').status, 'failed');
  assert.deepEqual(sent.pop(), { title: 'Orion failed', message: 'Voice Control MCP restarted during this turn. Send the message again to carry on.', priority: 4 });
  again.shutdown();
  runner.shutdown();
});

test('a signal Voice Control MCP does not understand fails a busy job with the reason, and is reported for an idle one', () => {
  const { runner, sessions, sent } = withNotices();
  runner.start({ message: 'x' });
  sessions[0].cb.onEvent({ hook_event_name: 'Notification', notification_type: 'auth_success' });
  sessions[0].cb.onEvent({ hook_event_name: 'SessionStart' });
  assert.equal(runner.get('j1').status, 'working');
  sessions[0].cb.onEvent({ hook_event_name: 'Notification', notification_type: 'elicitation_dialog', message: 'Server wants input' });
  assert.equal(runner.get('j1').status, 'failed');
  assert.match(runner.get('j1').error!, /doesn't understand: a notification of type elicitation_dialog: Server wants input/);
  assert.equal(sent.pop()?.title, 'Orion failed');
  assert.equal(sessions[0].closed, true);

  runner.send('j1', 'again');
  sessions[1].cb.onEvent({ hook_event_name: 'BrandNewHook' });
  assert.match(runner.get('j1').error!, /a hook event named BrandNewHook/);

  runner.send('j1', 'once more');
  sessions[2].cb.onUnreadable('garbage');
  assert.match(runner.get('j1').error!, /an unreadable event: garbage/);

  runner.send('j1', 'last');
  sessions[3].stop('ok');
  sent.length = 0;
  runner.takeNotices();
  sessions[3].cb.onEvent({ hook_event_name: 'BrandNewHook' });
  assert.equal(runner.get('j1').status, 'done');
  assert.equal(sent.pop()?.title, 'Orion: Claude Code sent something unknown');
  assert.match(runner.takeNotices().join(' '), /doesn't understand: a hook event named BrandNewHook/);
  runner.shutdown();
});

test('a requested restart waits until no job is busy', () => {
  const { runner, sessions } = setup();
  runner.start({ message: 'x' });
  let restarts = 0;
  runner.restartWhenIdle(() => restarts++);
  assert.equal(restarts, 0);
  assert.throws(() => runner.start({ message: 'y' }), /still busy/);
  sessions[0].stop('ok');
  assert.equal(restarts, 1);
  runner.shutdown();
});

test('a new job during a pending restart is held, and the next daemon runs it', () => {
  const { runner, sessions, state, home } = setup();
  runner.restartWhenIdle(() => {});
  const job = runner.start({ message: 'held work' });
  assert.equal(job.status, 'held');
  assert.equal(sessions.length, 0);
  assert.throws(() => runner.start({ message: 'another' }), /holding "held work" until Voice Control MCP has restarted/);
  runner.shutdown();
  const next = fakeFactory();
  const again = new JobRunner({ store: new Store(path.join(state, 'jobs.json')), factory: next.factory, home, eventsDir: state, screensDir: state, permissionHook: () => '', hasTranscript: () => false });
  assert.equal(again.get('j1').status, 'working');
  assert.equal(again.get('j1').heldMessage, undefined);
  assert.equal(next.sessions[0].opts.prompt, 'held work');
  assert.equal(next.sessions[0].opts.resume, false);
  again.shutdown();
});

test('a message to a job during a pending restart is held, and the next daemon resumes the job with it', () => {
  const { runner, sessions, state, home } = setup();
  runner.start({ message: 'x' });
  sessions[0].stop('ok');
  runner.restartWhenIdle(() => {});
  assert.equal(runner.send('j1', 'more').job.status, 'held');
  runner.shutdown();
  const next = fakeFactory();
  const again = new JobRunner({ store: new Store(path.join(state, 'jobs.json')), factory: next.factory, home, eventsDir: state, screensDir: state, permissionHook: () => '', hasTranscript: () => true });
  assert.equal(again.get('j1').status, 'working');
  assert.equal(next.sessions[0].opts.prompt, 'more');
  assert.equal(next.sessions[0].opts.resume, true);
  again.shutdown();
});

test('a held job can be stopped', () => {
  const { runner } = setup();
  runner.restartWhenIdle(() => {});
  runner.start({ message: 'held work' });
  assert.equal(runner.stop().status, 'stopped');
  assert.equal(runner.get('j1').heldMessage, undefined);
});

test('a requested restart with no busy job happens at once', () => {
  const { runner } = setup();
  let restarts = 0;
  runner.restartWhenIdle(() => restarts++);
  assert.equal(restarts, 1);
});
