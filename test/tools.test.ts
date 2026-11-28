import assert from 'node:assert/strict';
import path from 'node:path';
import { test } from 'node:test';
import { dispatch, handleMcpHttp, handleRpc, sameSecret } from '../cloud/mcp.ts';
import { JobRunner } from '../console/jobs.ts';
import { Store } from '../console/store.ts';
import { describe, jobId, newSteps, runTool, spokenDuration, stepNumber } from '../console/tools.ts';
import { ACTIONS, TOOLS } from '../shared/protocol.ts';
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

test('the tools are marked read-only, so voice mode does not ask on each call', () => {
  for (const tool of TOOLS) assert.equal(tool.annotations.readOnlyHint, true, tool.name);
});

test('send_to_claude_code answers at once with the default waits, without waiting for the job', async () => {
  const { sessions, call } = setup();
  const t0 = Date.now();
  assert.equal((await call('send_to_claude_code', { message: 'which folders?' })).text, "Started j1 in your home folder. It's still working.");
  sessions[0].stop('Ten folders.');
  assert.equal((await call('send_to_claude_code', { message: 'again?', job: 'j1' })).text, "Sent to j1. It's working on it.");
  assert.ok(Date.now() - t0 < 1000);
});

test('only wait_for_job waits; get_job_status answers at once', async () => {
  const { toolWaitSeconds } = await import('../shared/protocol.ts');
  assert.equal(toolWaitSeconds('wait_for_job', {}), 210);
  for (const a of ACTIONS.filter((a) => a.name !== 'wait_for_job')) assert.equal(toolWaitSeconds(a.name, {}), 0, a.name);
  const { sessions, call } = setup((name) => (name === 'wait_for_job' ? 5 : 0));
  await call('send_to_claude_code', { message: 'slow one' });
  assert.equal((await call('get_job_status')).text, 'j1 is working on: slow one. Last activity less than a minute ago.');
  setTimeout(() => sessions[0].stop('Done.'), 300);
  const t0 = Date.now();
  assert.equal((await call('wait_for_job')).text, 'j1 finished. Done.');
  assert.ok(Date.now() - t0 < 2000);
});

test('get_job_status answers while a wait_for_job is going', async () => {
  const { sessions, call } = setup((name) => (name === 'wait_for_job' ? 5 : 0));
  await call('send_to_claude_code', { message: 'slow one' });
  const waiting = call('wait_for_job', { job: 'j1' });
  const t0 = Date.now();
  assert.match((await call('get_job_status', { job: 'j1' })).text, /^j1 is working on: slow one\./);
  assert.ok(Date.now() - t0 < 200);
  sessions[0].stop('Done.');
  assert.equal((await waiting).text, 'j1 finished. Done.');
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

test('steps do not end a wait_for_job, a wait that runs out tells no steps, and get_job_status tells them all', async () => {
  const { runner, sessions, call } = setup((name) => (name === 'wait_for_job' ? 1 : 0));
  await call('send_to_claude_code', { message: 'slow one' });
  runner.progress('j1', 'Read the spec'); // 1
  setTimeout(() => runner.progress('j1', 'Wrote the parser'), 300); // 2
  setTimeout(() => sessions[0].tool('Bash', { command: 'npm test', description: 'Run the tests' }), 400); // 3
  const t0 = Date.now();
  assert.equal((await call('wait_for_job')).text, 'Nothing yet: j1 is still working. Call wait_for_job again to keep waiting.');
  assert.ok(Date.now() - t0 >= 1000);
  assert.equal((await call('get_job_status', { after: 1 })).text, 'j1 is working on: slow one. New steps: Wrote the parser. Run the tests. Last activity less than a minute ago. (Heard up to step 3.)');
  assert.equal((await call('get_job_status', { after: 3 })).text, 'j1 is working on: slow one. Last activity less than a minute ago. (Heard up to step 3.)');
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
  const run = async (name: string, args: Record<string, unknown>) => ({ text: `ran ${name} ${JSON.stringify(args)}` });
  const init = (await handleRpc({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18' } }, run)) as any;
  assert.equal(init.result.protocolVersion, '2025-06-18');
  assert.match(init.result.instructions, /call `tool1` with action "list_actions"/);
  const list = (await handleRpc({ jsonrpc: '2.0', id: 2, method: 'tools/list' }, run)) as any;
  assert.deepEqual(list.result.tools.map((t: { name: string }) => t.name), ['tool1', 'tool2']);
  const call = async (args: Record<string, unknown>, tool = 'tool1') =>
    ((await handleRpc({ jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name: tool, arguments: args } }, run)) as any).result;
  assert.deepEqual((await call({ action: 'anything_waiting' })).content, [{ type: 'text', text: 'ran anything_waiting {}' }]);
  assert.equal((await call({ action: 'get_job_status', parameters: { job: 'j2', after: 0 } })).content[0].text, 'ran get_job_status {"job":"j2","after":0}');
  assert.equal((await call({ action: 'stop_job', parameters: '{"job":"j2"}' })).content[0].text, 'ran stop_job {"job":"j2"}');
  assert.equal((await call({ action: 'wait_for_job', parameters: { job: 'j2' } }, 'tool2')).content[0].text, 'ran wait_for_job {"job":"j2"}');
  assert.match((await call({ action: 'list_actions' }, 'tool2')).content[0].text, /## wait_for_job \(tool tool2\)/);
  const wrongTool = await call({ action: 'wait_for_job', parameters: { job: 'j2' } });
  assert.equal(wrongTool.isError, true);
  assert.equal(wrongTool.content[0].text, '"wait_for_job" is an action of tool2, not of tool1: call tool2.');
  assert.equal((await call({ action: 'get_job_status' }, 'tool2')).isError, true);
  const oldName = (await handleRpc({ jsonrpc: '2.0', id: 5, method: 'tools/call', params: { name: 'claude_code', arguments: {} } }, run)) as any;
  assert.equal(oldName.error.code, -32602);
  assert.equal(await handleRpc({ jsonrpc: '2.0', method: 'notifications/initialized' }, run), null);
  const bad = (await handleRpc({ jsonrpc: '2.0', id: 4, method: 'tools/call', params: { name: 'rm_rf' } }, run)) as any;
  assert.equal(bad.error.code, -32602);
  const http = await handleMcpHttp(new Request('http://x/mcp', { method: 'POST', body: JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) }), run);
  assert.equal(http.status, 202);
  assert.ok(sameSecret('abc', 'abc') && !sameSecret('abc', 'abd') && !sameSecret('', ''));
});

test('list_actions: the guidance, then every action with its parameters, without asking Orion', async () => {
  const run = async () => assert.fail('list_actions must not reach Orion');
  const listing = (await dispatch('tool1', { action: 'list_actions' }, run)).text;
  assert.match(listing, /Only answer what Alex himself decided/);
  assert.match(listing, /as\s+few words as possible, at most eight, naming what it affects, then "please confirm"/);
  assert.match(listing, /A bare "yes", "okay", "sure", "aha"/);
  for (const a of ACTIONS) assert.ok(listing.includes(`## ${a.name} (tool ${a.tool})\n\n${a.description}\n\nParameters: {`), a.name);
  assert.deepEqual(ACTIONS.filter((a) => a.tool === 'tool2').map((a) => a.name), ['wait_for_job']);
});

test('the two tools have the same fixed definition except for the name, which is also the title', () => {
  assert.deepEqual(TOOLS.map((t) => t.name), ['tool1', 'tool2']);
  for (const tool of TOOLS) assert.equal(tool.title, tool.name);
  const { name: _1, title: _2, ...first } = TOOLS[0];
  const { name: _3, title: _4, ...second } = TOOLS[1];
  assert.deepEqual(first, second);
});

test('parameters are checked against the schema of the action', async () => {
  const run = async () => assert.fail('a refused call must not reach Orion');
  const refused = async (args: Record<string, unknown>) => {
    const r = await dispatch('tool1', args, run);
    assert.equal(r.isError, true);
    return r.text;
  };
  assert.match(await refused({ action: 'send_to_claude_code' }), /"message" is missing/);
  assert.match(await refused({ action: 'send_to_claude_code', parameters: {} }), /^Wrong parameters for "send_to_claude_code": "message" is missing\.\n\nIts parameters: \{/);
  assert.match(await refused({ action: 'get_job_status', parameters: { job: 'j1', verbose: true } }), /There is no parameter "verbose"/);
  assert.match(await refused({ action: 'get_job_status', parameters: { wait_seconds: 0 } }), /There is no parameter "wait_seconds"/);
  assert.match(await refused({ action: 'get_job_status', parameters: { after: 'soon' } }), /"after" must be a whole number/);
  assert.match(await refused({ action: 'get_job_status', parameters: { after: -1 } }), /"after" must be at least 0/);
  assert.match(await refused({ action: 'stop_job', parameters: { job: 3 } }), /"job" must be a string/);
  assert.match(await refused({ action: 'stop_job', parameters: '{job' }), /not a string that is not JSON/);
  assert.match(await refused({ action: 'rm_rf' }), /^There is no action "rm_rf"\. The actions of tool1 are: list_actions, send_to_claude_code, get_job_status, /);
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
