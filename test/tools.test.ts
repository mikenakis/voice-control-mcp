import assert from 'node:assert/strict';
import path from 'node:path';
import { test } from 'node:test';
import { dispatch, handleMcpHttp, handleRpc, sameSecret } from '../mcp-server/mcp.ts';
import { JobRunner } from '../daemon/jobs.ts';
import { Store } from '../daemon/store.ts';
import { describe, newSteps, questionRef, runTool, spokenDuration, stepNumber } from '../daemon/tools.ts';
import { actions, TOOLS } from '../shared/protocol.ts';
import { fakeFactory, tempDir } from './helpers.ts';

function setup(waits?: (name: string, args: Record<string, unknown>) => number) {
  const home = tempDir();
  const state = tempDir();
  const { factory, sessions } = fakeFactory();
  const runner = new JobRunner({ store: new Store(path.join(state, 'jobs.json')), factory, home, eventsDir: state, screensDir: state, permissionHook: () => 'hook', hasTranscript: () => true });
  const call = (name: string, args: Record<string, unknown> = {}) => runTool(runner, name, args, waits);
  return { runner, sessions, call, home };
}

/** [Claude] Returns the reference that a reply gives, like "orion.kqfa". */
const refIn = (text: string) => text.match(/\(Ref ([a-z]+\.[a-z]+)\.\)/)![1];

test('send_to_claude_code says whether a message for the current work was queued or sent', async () => {
  const { sessions, call } = setup(() => 0);
  await call('send_to_claude_code', { message: 'tidy my downloads' });
  const queued = await call('send_to_claude_code', { message: 'and the desktop' });
  assert.equal(queued.text, "Queued for Orion, which was busy: it takes the message in after its current step, or once its current work is done. It's working on it.");
  assert.deepEqual(sessions[0].typed, ['and the desktop']);
  sessions[0].stop('Tidied.');
  assert.equal((await call('send_to_claude_code', { message: 'thanks, now empty the bin' })).text, "Sent to Orion. It's working on it.");
});

test('a whole voice flow:new work, waiting, yes, done, follow-up, question, answer; never a job name', async () => {
  const { runner, sessions, call } = setup(() => 0);
  const said: string[] = [];
  const say = async (name: string, args: Record<string, unknown> = {}) => {
    const r = await call(name, args);
    said.push(r.text);
    return r;
  };
  assert.equal((await say('anything_waiting')).text, 'Nothing needs you. Nothing has been sent to Orion yet.');

  const started = await say('send_to_claude_code', { message: 'tidy my downloads' });
  assert.equal(started.text, "Sent to Orion as new work, in your home folder. It's working on it.");
  assert.equal((await say('send_to_claude_code', { message: 'another', new_work: true })).text, 'Orion is still busy with: tidy my downloads. It does one thing at a time: wait for it, or stop it first.');

  const job = runner.current()!;
  const wait = runner.requestPermission(job.id, { tool_name: 'Bash', tool_input: { command: 'rm ~/Downloads/old.zip' } });
  const first = questionRef(job)!;
  assert.match(first, /^orion\.[a-z]{4}$/);
  assert.equal((await say('anything_waiting')).text, `Orion is waiting for a yes or no. It wants to run the command: rm ~/Downloads/old.zip. (Ref ${first}.)`);
  assert.equal((await say('answer', { ref: first, answer: 'hmm, maybe' })).isError, true);
  assert.equal((await say('answer', { answer: 'yes' })).isError, true); // no question named
  assert.equal((await say('answer', { ref: first, answer: 'Yes, go ahead' })).text, "Told Orion yes. It's carrying on.");
  assert.deepEqual(await wait.decision, { behavior: 'allow' });
  // The app sends the same call again: ignored.
  assert.equal((await say('answer', { ref: first, answer: 'Yes, go ahead' })).text, 'Ignored: that question is already answered or no longer asked. Orion is working on: tidy my downloads. Last activity less than a minute ago.');

  // A yes meant for an earlier question doesn't answer the next one.
  const second = runner.requestPermission(job.id, { tool_name: 'Bash', tool_input: { command: 'rm -r ~/Downloads/tmp' } });
  const secondRef = refIn((await say('get_status')).text);
  assert.notEqual(secondRef, first);
  assert.match((await say('answer', { ref: first, answer: 'yes' })).text, /^Ignored: /);
  assert.equal((await say('answer', { ref: ` ${secondRef.toUpperCase()} `, answer: 'no' })).text, "Told Orion no. It won't do that.");
  assert.equal((await second.decision).behavior, 'deny');

  sessions[0].stop('Removed one old file.');
  assert.equal((await say('get_status')).text, 'Orion finished. Removed one old file.');

  assert.equal((await say('send_to_claude_code', { message: 'and the desktop' })).text, "Sent to Orion. It's working on it.");
  sessions[0].stop('Which folder on the desktop?\nQUESTION: The screenshots folder or all of it?');
  const asked = (await say('anything_waiting')).text;
  assert.equal(asked, `Orion wrote: Which folder on the desktop?\n\nThen it asked: The screenshots folder or all of it? (Ref ${refIn(asked)}.)`);
  assert.equal((await say('answer', { ref: refIn(asked), answer: 'just the screenshots' })).text, "Sent your answer to Orion. It's working on it.");
  assert.match((await say('answer', { ref: refIn(asked), answer: 'just the screenshots' })).text, /^Ignored/);
  assert.deepEqual(sessions[0].typed, ['and the desktop', 'just the screenshots']);
  for (const text of said) assert.doesNotMatch(text, /\bjobs?\b|\bj\d/i, text);
});

test('new work replaces the current work: the older job is deleted, with its files', async () => {
  const { runner, sessions, call } = setup(() => 0);
  await call('send_to_claude_code', { message: 'first thing' });
  const old = runner.current()!;
  sessions[0].stop('Done.');
  assert.equal((await call('send_to_claude_code', { message: 'second thing', new_work: true })).text, "Sent to Orion as new work, in your home folder. It's working on it.");
  assert.deepEqual(runner.list().map((j) => j.title), ['second thing']);
  assert.throws(() => runner.get(old.id));
  assert.equal(sessions[0].closed, true);
  assert.deepEqual(sessions[1].typed.length === 0 ? sessions[1].opts.prompt : sessions[1].typed[0], 'second thing');
  // [Claude] A late event of the old session changes nothing.
  sessions[0].stop('Late.');
  assert.match((await call('get_status')).text, /^Orion is working on: second thing\./);
});

test('a message for another folder than that of the current work starts new work there', async () => {
  const { runner, sessions, call, home } = setup(() => 0);
  const fs = await import('node:fs');
  fs.mkdirSync(path.join(home, 'notes'));
  await call('send_to_claude_code', { message: 'first' });
  sessions[0].stop('Done.');
  assert.equal((await call('send_to_claude_code', { message: 'in notes', folder: '~/notes' })).text, "Sent to Orion as new work, in ~/notes. It's working on it.");
  sessions.at(-1)!.stop('Done.');
  assert.equal((await call('send_to_claude_code', { message: 'more in notes', folder: '~/notes' })).text, "Sent to Orion. It's working on it.");
  assert.equal(runner.list().length, 1);
});

test('the tools are marked read-only, so voice mode does not ask on each call', () => {
  for (const tool of TOOLS) assert.equal(tool.annotations.readOnlyHint, true, tool.name);
});

test('send_to_claude_code answers at once with the default waits, without waiting for the machine', async () => {
  const { sessions, call } = setup();
  const t0 = Date.now();
  assert.equal((await call('send_to_claude_code', { message: 'which folders?' })).text, "Sent to Orion as new work, in your home folder. It's working on it.");
  sessions[0].stop('Ten folders.');
  assert.equal((await call('send_to_claude_code', { message: 'again?' })).text, "Sent to Orion. It's working on it.");
  assert.ok(Date.now() - t0 < 1000);
});

test('only wait_for_machine waits; get_status answers at once', async () => {
  const { toolWaitSeconds } = await import('../shared/protocol.ts');
  assert.equal(toolWaitSeconds('wait_for_machine', {}), 210);
  for (const a of actions().filter((a) => a.name !== 'wait_for_machine')) assert.equal(toolWaitSeconds(a.name, {}), 0, a.name);
  const { sessions, call } = setup((name) => (name === 'wait_for_machine' ? 5 : 0));
  await call('send_to_claude_code', { message: 'slow one' });
  assert.equal((await call('get_status')).text, 'Orion is working on: slow one. Last activity less than a minute ago.');
  setTimeout(() => sessions[0].stop('Done.'), 300);
  const t0 = Date.now();
  assert.equal((await call('wait_for_machine')).text, 'Orion finished. Done.');
  assert.ok(Date.now() - t0 < 2000);
});

test('get_status answers while a wait_for_machine is going', async () => {
  const { sessions, call } = setup((name) => (name === 'wait_for_machine' ? 5 : 0));
  await call('send_to_claude_code', { message: 'slow one' });
  const waiting = call('wait_for_machine');
  const t0 = Date.now();
  assert.match((await call('get_status')).text, /^Orion is working on: slow one\./);
  assert.ok(Date.now() - t0 < 200);
  sessions[0].stop('Done.');
  assert.equal((await waiting).text, 'Orion finished. Done.');
});

test('a working machine is described with its latest progress note and the time since its last activity', () => {
  const { runner } = setup();
  const job = runner.start({ message: 'build it' });
  runner.progress(job.id, 'Built the parser.');
  const at = job.activityAt!;
  assert.equal(describe(job, at + 30_000), 'Orion is working on: build it. Latest step: Built the parser. Last activity less than a minute ago. (Heard up to step 1.)');
  assert.equal(describe(job, at + 60_000), 'Orion is working on: build it. Latest step: Built the parser. Last activity 1 minute ago. (Heard up to step 1.)');
  assert.equal(spokenDuration(125 * 60_000), '2 hours and 5 minutes');
  assert.equal(spokenDuration(60 * 60_000), '1 hour');
});

test('steps: only those not heard yet, notes in full, an automatic step only when newer than the notes', () => {
  const { runner, sessions } = setup();
  const job = runner.start({ message: 'build it' });
  sessions[0].tool('Read', { file_path: '/p/spec.md' }); // 1
  runner.progress(job.id, 'Read the spec'); // 2
  runner.progress(job.id, 'Planned the work'); // 3
  const notes = (after?: number) => newSteps(job, after).map((s) => s.note);
  assert.deepEqual(notes(), ['Planned the work']);
  assert.deepEqual(notes(0), ['Read the spec', 'Planned the work']); // [Claude] the older automatic step is left out
  assert.deepEqual(notes(2), ['Planned the work']);
  sessions[0].tool('Edit', { file_path: '/p/parser.ts' }); // 4
  assert.deepEqual(notes(2), ['Planned the work', 'editing parser.ts']);
  assert.deepEqual(notes(4), []);
  assert.equal(describe(job, job.activityAt!, 2), 'Orion is working on: build it. New steps: Planned the work. Editing parser.ts. Last activity less than a minute ago. (Heard up to step 4.)');
  assert.equal(describe(job, job.activityAt!, 4), 'Orion is working on: build it. Last activity less than a minute ago. (Heard up to step 4.)');
  assert.equal(stepNumber('step 7'), 7);
  assert.equal(stepNumber(7), 7);
  assert.equal(stepNumber(undefined), undefined);
});

test('steps do not end a wait_for_machine, a wait that runs out tells no steps, and get_status tells them all', async () => {
  const { runner, sessions, call } = setup((name) => (name === 'wait_for_machine' ? 1 : 0));
  await call('send_to_claude_code', { message: 'slow one' });
  const id = runner.current()!.id;
  runner.progress(id, 'Read the spec'); // 1
  setTimeout(() => runner.progress(id, 'Wrote the parser'), 300); // 2
  setTimeout(() => sessions[0].tool('Bash', { command: 'npm test', description: 'Run the tests' }), 400); // 3
  const t0 = Date.now();
  assert.equal((await call('wait_for_machine')).text, 'Nothing yet: Orion is still working. Call wait_for_machine again to keep waiting.');
  assert.ok(Date.now() - t0 >= 1000);
  assert.equal((await call('get_status', { after: 1 })).text, 'Orion is working on: slow one. New steps: Wrote the parser. Run the tests. Last activity less than a minute ago. (Heard up to step 3.)');
  assert.equal((await call('get_status', { after: 3 })).text, 'Orion is working on: slow one. Last activity less than a minute ago. (Heard up to step 3.)');
});

test('a follow-up that is still working reports its new steps', async () => {
  const { runner, sessions, call } = setup(() => 0);
  await call('send_to_claude_code', { message: 'first' });
  const id = runner.current()!.id;
  runner.progress(id, 'Old step');
  sessions[0].stop('Done.');
  assert.equal((await call('send_to_claude_code', { message: 'more' })).text, "Sent to Orion. It's working on it. (Heard up to step 1.)");
  runner.progress(id, 'New step');
  assert.equal((await call('get_status', { after: 1 })).text, 'Orion is working on: first. Latest step: New step. Last activity less than a minute ago. (Heard up to step 2.)');
});

test('errors are spoken, not thrown', async () => {
  const { call } = setup();
  assert.deepEqual(await call('get_status'), { text: 'Nothing has been sent to Orion yet.', isError: true });
  assert.equal((await call('send_to_claude_code', { message: 'x', folder: '/etc' })).isError, true);
});

test('MCP: initialize, tools/list, tools/call, notifications, unknown tool', async () => {
  const run = async (name: string, args: Record<string, unknown>) => ({ text: `ran ${name} ${JSON.stringify(args)}` });
  const init = (await handleRpc({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18' } }, run)) as any;
  assert.equal(init.result.protocolVersion, '2025-06-18');
  assert.match(init.result.instructions, /call `all_in_one` with action "list_actions"/);
  assert.doesNotMatch(init.result.instructions, /\bjobs?\b/);
  const list = (await handleRpc({ jsonrpc: '2.0', id: 2, method: 'tools/list' }, run)) as any;
  assert.deepEqual(list.result.tools.map((t: { name: string }) => t.name), ['all_in_one', 'wait']);
  const call = async (args: Record<string, unknown>, tool = 'all_in_one') =>
    ((await handleRpc({ jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name: tool, arguments: args } }, run)) as any).result;
  assert.deepEqual((await call({ action: 'anything_waiting' })).content, [{ type: 'text', text: 'ran anything_waiting {}' }]);
  assert.equal((await call({ action: 'get_status', parameters: { machine: 'orion', after: 0 } })).content[0].text, 'ran get_status {"machine":"orion","after":0}');
  assert.equal((await call({ action: 'stop', parameters: '{"machine":"orion"}' })).content[0].text, 'ran stop {"machine":"orion"}');
  assert.equal((await call({ action: 'wait_for_machine', parameters: {} }, 'wait')).content[0].text, 'ran wait_for_machine {}');
  assert.match((await call({ action: 'list_actions' }, 'wait')).content[0].text, /## wait_for_machine \(tool wait\)/);
  const wrongTool = await call({ action: 'wait_for_machine' });
  assert.equal(wrongTool.isError, true);
  assert.equal(wrongTool.content[0].text, '"wait_for_machine" is an action of wait, not of all_in_one: call wait.');
  assert.equal((await call({ action: 'get_status' }, 'wait')).isError, true);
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
  const listing = (await dispatch('all_in_one', { action: 'list_actions' }, run)).text;
  assert.match(listing, /Only answer what Alex decided/);
  assert.match(listing, /as\s+few words as possible, at most eight, naming what it affects, then "please confirm"/);
  assert.match(listing, /If Alex agrees \("yes", "okay", "go ahead"\), send yes/);
  assert.match(listing, /Is this about the same thing, or\s+something new\?/);
  for (const a of actions()) assert.ok(listing.includes(`## ${a.name} (tool ${a.tool})\n\n${a.description}\n\nParameters: {`), a.name);
  assert.deepEqual(actions().filter((a) => a.tool === 'wait').map((a) => a.name), ['wait_for_machine']);
  // [Claude] Allow the word only where the guidance forbids speaking of jobs.
  assert.deepEqual(listing.match(/\bjobs?\b/gi), ['jobs']);
});

test('the two tools have the same fixed definition except for the name, which is also the title', () => {
  assert.deepEqual(TOOLS.map((t) => t.name), ['all_in_one', 'wait']);
  for (const tool of TOOLS) assert.equal(tool.title, tool.name);
  const { name: _1, title: _2, ...first } = TOOLS[0];
  const { name: _3, title: _4, ...second } = TOOLS[1];
  assert.deepEqual(first, second);
  assert.equal(TOOLS[0].description, 'Provides access to Claude Code, through a number of actions. Call all_in_one with action list_actions first in every conversation, to get the list of actions.');
});

test('parameters are checked against the schema of the action', async () => {
  const run = async () => assert.fail('a refused call must not reach Orion');
  const refused = async (args: Record<string, unknown>) => {
    const r = await dispatch('all_in_one', args, run);
    assert.equal(r.isError, true);
    return r.text;
  };
  assert.match(await refused({ action: 'send_to_claude_code' }), /"message" is missing/);
  assert.match(await refused({ action: 'send_to_claude_code', parameters: {} }), /^Wrong parameters for "send_to_claude_code": "message" is missing\.\n\nIts parameters: \{/);
  assert.match(await refused({ action: 'send_to_claude_code', parameters: { message: 'x', job: 'j3' } }), /There is no parameter "job"/);
  assert.match(await refused({ action: 'send_to_claude_code', parameters: { message: 'x', new_work: 'maybe' } }), /"new_work" must be true or false/);
  assert.match(await refused({ action: 'get_status', parameters: { verbose: true } }), /There is no parameter "verbose"/);
  assert.match(await refused({ action: 'get_status', parameters: { after: 'soon' } }), /"after" must be a whole number/);
  assert.match(await refused({ action: 'get_status', parameters: { after: -1 } }), /"after" must be at least 0/);
  assert.match(await refused({ action: 'stop', parameters: { machine: 3 } }), /"machine" must be a string/);
  assert.match(await refused({ action: 'stop', parameters: '{machine' }), /not a string that is not JSON/);
  assert.match(await refused({ action: 'get_job_status' }), /^There is no action "get_job_status"\. The actions of all_in_one are: list_actions, send_to_claude_code, get_status, /);
  let passed: Record<string, unknown> = {};
  await dispatch('all_in_one', { action: 'send_to_claude_code', parameters: { message: 'x', new_work: 'true' } }, async (_n, a) => ((passed = a), { text: '' }));
  assert.equal(passed.new_work, true);
});

test('a notice (e.g. Claude Code was updated) is told once, at the next anything_waiting', async () => {
  const { runner, call } = setup(() => 0);
  runner.addNotice('Claude Code was updated from 1 to 2.');
  assert.equal((await call('anything_waiting')).text, 'Claude Code was updated from 1 to 2. Nothing needs you. Nothing has been sent to Orion yet.');
  assert.equal((await call('anything_waiting')).text, 'Nothing needs you. Nothing has been sent to Orion yet.');
});

test('checkVersion: first run records, a change gives a notice, the same version gives none', async () => {
  const { checkVersion } = await import('../daemon/version.ts');
  const file = path.join(tempDir(), 'claude-version');
  assert.equal(checkVersion(file, '2.1.325'), undefined);
  assert.equal(checkVersion(file, '2.1.325'), undefined);
  assert.match(checkVersion(file, '2.1.330')!, /updated from 2.1.325 to 2.1.330/);
  assert.equal(checkVersion(file, '2.1.330'), undefined);
  assert.equal(checkVersion(file, undefined), undefined);
});

test('stop: stops the machine (answering no to its question), frees it, and is safe to repeat', async () => {
  const { runner, sessions, call } = setup(() => 0);
  assert.equal((await call('stop')).text, "Orion isn't working on anything, so there is nothing to stop.");
  await call('send_to_claude_code', { message: 'something slow' });
  const wait = runner.requestPermission(runner.current()!.id, { tool_name: 'Bash', tool_input: { command: 'sudo reboot' } });
  assert.equal((await call('stop')).text, 'Stopped Orion. It can take new work now, or carry on with this work when you send it more.');
  assert.deepEqual(await wait.decision, { behavior: 'deny', message: 'Alex stopped this job.' });
  assert.equal(sessions[0].interrupted, 1);
  assert.equal((await call('stop')).text, 'Orion is already stopped.');
  assert.equal(sessions[0].interrupted, 1);
  sessions[0].stop('Interrupted.'); // the Stop hook after Esc doesn't undo "stopped"
  assert.equal((await call('get_status')).text, 'Orion was stopped.');
  assert.match((await call('send_to_claude_code', { message: 'something else', new_work: true })).text, /^Sent to Orion as new work/);
  sessions.at(-1)!.stop('Done.');
  assert.equal((await call('stop')).text, "Orion isn't working on anything, so there is nothing to stop.");
});
