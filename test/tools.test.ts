import assert from 'node:assert/strict';
import path from 'node:path';
import { test } from 'node:test';
import { handleMcpHttp, handleRpc, sameSecret } from '../cloud/mcp.ts';
import { JobRunner } from '../console/jobs.ts';
import { Store } from '../console/store.ts';
import { describe, jobId, newSteps, runTool, spokenDuration, stepNumber } from '../console/tools.ts';
import { TOOLS } from '../shared/protocol.ts';
import { fakeFactory, tempDir } from './helpers.ts';

function setup(waits?: (name: string, args: Record<string, unknown>) => number) {
  const home = tempDir();
  const state = tempDir();
  const { factory, sessions } = fakeFactory();
  const runner = new JobRunner({ store: new Store(path.join(state, 'jobs.json')), factory, home, eventsDir: state, screensDir: state, permissionHook: () => 'hook', hasTranscript: () => true });
  const call = (name: string, args: Record<string, unknown> = {}) => runTool(runner, name, args, waits);
  return { runner, sessions, call };
}

test('jobId understands spoken forms', () => {
  assert.equal(jobId('3'), 'j3');
  assert.equal(jobId('J3'), 'j3');
  assert.equal(jobId('job 12'), 'j12');
  assert.equal(jobId(undefined), undefined);
});

test('a whole voice flow: start, waiting, yes, done, follow-up, question, answer', async () => {
  const { runner, sessions, call } = setup(() => 0);
  assert.equal((await call('anything_waiting')).text, 'Nothing needs you. There are no jobs yet.');

  const started = await call('send_to_claude_code', { message: 'tidy my downloads' });
  assert.equal(started.text, "Started j1 in your home folder. It's still working.");
  assert.match((await call('send_to_claude_code', { message: 'another' })).text, /j1 is still working/);

  const wait = runner.requestPermission('j1', { tool_name: 'Bash', tool_input: { command: 'rm ~/Downloads/old.zip' } });
  const waiting = await call('anything_waiting');
  assert.equal(waiting.text, 'j1 is waiting for a yes or no. It wants to run the command: rm ~/Downloads/old.zip. (Question j1.1.)');
  const unclear = await call('answer', { question: 'j1.1', answer: 'hmm, maybe' });
  assert.equal(unclear.isError, true);
  assert.equal((await call('answer', { answer: 'yes' })).isError, true); // no question named
  assert.equal((await call('answer', { question: 'j1.1', answer: 'Yes, go ahead' })).text, "Told j1 yes. It's carrying on.");
  assert.deepEqual(await wait.decision, { behavior: 'allow' });
  // The app sends the same call again: ignored.
  assert.equal((await call('answer', { question: 'j1.1', answer: 'Yes, go ahead' })).text, 'Ignored: question j1.1 is already answered or no longer asked. j1 is working on: tidy my downloads. Last activity less than a minute ago.');

  // A yes meant for an earlier question doesn't answer the next one.
  const second = runner.requestPermission('j1', { tool_name: 'Bash', tool_input: { command: 'rm -r ~/Downloads/tmp' } });
  assert.match((await call('answer', { question: '1.1', answer: 'yes' })).text, /^Ignored: question j1.1 .* \(Question j1.2.\)$/);
  assert.equal((await call('answer', { question: 'J1.2', answer: 'no' })).text, "Told j1 no. It won't do that.");
  assert.equal((await second.decision).behavior, 'deny');

  sessions[0].stop('Removed one old file.');
  assert.equal((await call('get_job_status')).text, 'j1 finished. Removed one old file.');

  assert.equal((await call('send_to_claude_code', { message: 'and the desktop', job: '1' })).text, "Sent to j1. It's working on it.");
  sessions[0].stop('Which folder on the desktop?\nQUESTION: The screenshots folder or all of it?');
  assert.equal((await call('anything_waiting')).text, 'j1 wrote: Which folder on the desktop?\n\nThen it asked: The screenshots folder or all of it? (Question j1.3.)');
  assert.equal((await call('answer', { question: 'j1.3', answer: 'just the screenshots' })).text, "Sent your answer to j1. It's working on it.");
  assert.match((await call('answer', { question: 'j1.3', answer: 'just the screenshots' })).text, /^Ignored/);
  assert.deepEqual(sessions[0].typed, ['and the desktop', 'just the screenshots']);
});

test('every tool is marked read-only, so voice mode does not ask on each call', () => {
  for (const t of TOOLS) assert.equal(t.annotations.readOnlyHint, true, t.name);
});

test('send_to_claude_code answers at once with the default waits, without waiting for the job', async () => {
  const { sessions, call } = setup();
  const t0 = Date.now();
  assert.equal((await call('send_to_claude_code', { message: 'which folders?' })).text, "Started j1 in your home folder. It's still working.");
  sessions[0].stop('Ten folders.');
  assert.equal((await call('send_to_claude_code', { message: 'again?', job: 'j1' })).text, "Sent to j1. It's working on it.");
  assert.ok(Date.now() - t0 < 1000);
});

test('get_job_status waits by default, and wait_seconds 0 answers at once', async () => {
  const { sessions, call } = setup((name, args) => (name === 'get_job_status' && args.wait_seconds === undefined ? 5 : 0));
  await call('send_to_claude_code', { message: 'slow one' });
  assert.equal((await call('get_job_status', { wait_seconds: 0 })).text, 'j1 is working on: slow one. Last activity less than a minute ago.');
  setTimeout(() => sessions[0].stop('Done.'), 300);
  assert.equal((await call('get_job_status')).text, 'j1 finished. Done.');
});

test('get_job_status waits for the job to finish', async () => {
  const { sessions, call } = setup((name, args) => (name === 'get_job_status' ? Number(args.wait_seconds) || 0 : 0));
  await call('send_to_claude_code', { message: 'quick one' });
  setTimeout(() => sessions[0].stop('Done quickly.'), 300);
  const t0 = Date.now();
  assert.equal((await call('get_job_status', { wait_seconds: 5 })).text, 'j1 finished. Done quickly.');
  assert.ok(Date.now() - t0 < 2000);
});

test('a working job is described with its latest progress note and the time since its last activity', () => {
  const { runner } = setup();
  const job = runner.start({ message: 'build it' });
  runner.progress('j1', 'Built the parser.');
  const at = job.activityAt!;
  assert.equal(describe(job, at + 30_000), 'j1 is working on: build it. Latest step: Built the parser. Last activity less than a minute ago. (Heard up to step 1.)');
  assert.equal(describe(job, at + 60_000), 'j1 is working on: build it. Latest step: Built the parser. Last activity 1 minute ago. (Heard up to step 1.)');
  assert.equal(spokenDuration(125 * 60_000), '2 hours and 5 minutes');
  assert.equal(spokenDuration(60 * 60_000), '1 hour');
});

test('steps: only those not heard yet, notes in full, an automatic step only when newer than the notes', () => {
  const { runner, sessions } = setup();
  const job = runner.start({ message: 'build it' });
  sessions[0].tool('Read', { file_path: '/p/spec.md' }); // 1
  runner.progress('j1', 'Read the spec'); // 2
  runner.progress('j1', 'Planned the work'); // 3
  const notes = (after?: number) => newSteps(job, after).map((s) => s.note);
  assert.deepEqual(notes(), ['Planned the work']);
  assert.deepEqual(notes(0), ['Read the spec', 'Planned the work']); // [Claude] the older automatic step is left out
  assert.deepEqual(notes(2), ['Planned the work']);
  sessions[0].tool('Edit', { file_path: '/p/parser.ts' }); // 4
  assert.deepEqual(notes(2), ['Planned the work', 'editing parser.ts']);
  assert.deepEqual(notes(4), []);
  assert.equal(describe(job, job.activityAt!, 2), 'j1 is working on: build it. New steps: Planned the work. Editing parser.ts. Last activity less than a minute ago. (Heard up to step 4.)');
  assert.equal(describe(job, job.activityAt!, 4), 'j1 is working on: build it. Last activity less than a minute ago. (Heard up to step 4.)');
  assert.equal(stepNumber('step 7'), 7);
  assert.equal(stepNumber(7), 7);
  assert.equal(stepNumber(undefined), undefined);
});

test('get_job_status with after: a new note ends the wait at once, an automatic step does not', async () => {
  const { runner, sessions, call } = setup((name, args) => (name === 'get_job_status' ? Number(args.wait_seconds) || 0 : 0));
  await call('send_to_claude_code', { message: 'slow one' });
  runner.progress('j1', 'Read the spec'); // 1
  setTimeout(() => runner.progress('j1', 'Wrote the parser'), 300); // 2
  let t0 = Date.now();
  assert.equal((await call('get_job_status', { wait_seconds: 5, after: 1 })).text, 'j1 is working on: slow one. Latest step: Wrote the parser. Last activity less than a minute ago. (Heard up to step 2.)');
  assert.ok(Date.now() - t0 < 2000);
  setTimeout(() => sessions[0].tool('Bash', { command: 'npm test', description: 'Run the tests' }), 300); // 3
  t0 = Date.now();
  assert.equal((await call('get_job_status', { wait_seconds: 1, after: 2 })).text, 'j1 is working on: slow one. Latest step: Run the tests. Last activity less than a minute ago. (Heard up to step 3.)');
  assert.ok(Date.now() - t0 >= 1000);
  assert.equal((await call('get_job_status', { wait_seconds: 0, after: 3 })).text, 'j1 is working on: slow one. Last activity less than a minute ago. (Heard up to step 3.)');
});

test('a follow-up that is still working reports its new steps', async () => {
  const { runner, sessions, call } = setup(() => 0);
  await call('send_to_claude_code', { message: 'first' });
  runner.progress('j1', 'Old step');
  sessions[0].stop('Done.');
  const reply = call('send_to_claude_code', { message: 'more', job: 'j1' });
  assert.equal((await reply).text, "Sent to j1. It's working on it. (Heard up to step 1.)");
  runner.progress('j1', 'New step');
  assert.equal((await call('get_job_status', { after: 1 })).text, 'j1 is working on: first. Latest step: New step. Last activity less than a minute ago. (Heard up to step 2.)');
});

test('errors are spoken, not thrown', async () => {
  const { call } = setup();
  assert.deepEqual(await call('get_job_status', { job: 'j9' }), { text: 'There is no job j9.', isError: true });
  assert.equal((await call('send_to_claude_code', { message: 'x', folder: '/etc' })).isError, true);
});

test('MCP: initialize, tools/list, tools/call, notifications, unknown tool', async () => {
  const run = async (name: string) => ({ text: `ran ${name}` });
  const init = (await handleRpc({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18' } }, run)) as any;
  assert.equal(init.result.protocolVersion, '2025-06-18');
  assert.match(init.result.instructions, /Only answer what Alex himself decided/);
  assert.match(init.result.instructions, /as\s+few words as possible, at most eight, naming what it affects, then "please confirm"/);
  assert.match(init.result.instructions, /A bare "yes", "okay", "sure", "aha"/);
  const list = (await handleRpc({ jsonrpc: '2.0', id: 2, method: 'tools/list' }, run)) as any;
  assert.deepEqual(list.result.tools.map((t: { name: string }) => t.name), TOOLS.map((t) => t.name));
  const callRes = (await handleRpc({ jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name: 'anything_waiting' } }, run)) as any;
  assert.deepEqual(callRes.result.content, [{ type: 'text', text: 'ran anything_waiting' }]);
  assert.equal(await handleRpc({ jsonrpc: '2.0', method: 'notifications/initialized' }, run), null);
  const bad = (await handleRpc({ jsonrpc: '2.0', id: 4, method: 'tools/call', params: { name: 'rm_rf' } }, run)) as any;
  assert.equal(bad.error.code, -32602);
  const http = await handleMcpHttp(new Request('http://x/mcp', { method: 'POST', body: JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) }), run);
  assert.equal(http.status, 202);
  assert.ok(sameSecret('abc', 'abc') && !sameSecret('abc', 'abd') && !sameSecret('', ''));
});

test('a notice (e.g. Claude Code was updated) is told once, at the next anything_waiting', async () => {
  const { runner, call } = setup(() => 0);
  runner.addNotice('Claude Code was updated from 1 to 2.');
  assert.equal((await call('anything_waiting')).text, 'Claude Code was updated from 1 to 2. Nothing needs you. There are no jobs yet.');
  assert.equal((await call('anything_waiting')).text, 'Nothing needs you. There are no jobs yet.');
});

test('checkVersion: first run records, a change gives a notice, the same version gives none', async () => {
  const { checkVersion } = await import('../console/version.ts');
  const file = path.join(tempDir(), 'claude-version');
  assert.equal(checkVersion(file, '2.1.325'), undefined);
  assert.equal(checkVersion(file, '2.1.325'), undefined);
  assert.match(checkVersion(file, '2.1.330')!, /updated from 2.1.325 to 2.1.330/);
  assert.equal(checkVersion(file, '2.1.330'), undefined);
  assert.equal(checkVersion(file, undefined), undefined);
});

test('stop_job: stops the running job (answering no to its question), frees the bridge, and is safe to repeat', async () => {
  const { runner, sessions, call } = setup(() => 0);
  assert.equal((await call('stop_job')).text, 'No job is running, so there is nothing to stop.');
  await call('send_to_claude_code', { message: 'something slow' });
  const wait = runner.requestPermission('j1', { tool_name: 'Bash', tool_input: { command: 'sudo reboot' } });
  assert.equal((await call('stop_job')).text, 'Stopped j1. New jobs can start now, and j1 can be continued with a new message.');
  assert.deepEqual(await wait.decision, { behavior: 'deny', message: 'Alex stopped this job.' });
  assert.equal(sessions[0].interrupted, 1);
  assert.equal((await call('stop_job', { job: 'j1' })).text, 'j1 is already stopped.');
  assert.equal(sessions[0].interrupted, 1);
  sessions[0].stop('Interrupted.'); // the Stop hook after Esc doesn't undo "stopped"
  assert.equal((await call('get_job_status', { job: 'j1' })).text, 'j1 was stopped.');
  assert.match((await call('send_to_claude_code', { message: 'something else' })).text, /^Started j2/);
  sessions.at(-1)!.stop('Done.');
  assert.match((await call('stop_job', { job: '2' })).text, /^j2 isn't running/);
});
