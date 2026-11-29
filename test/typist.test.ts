import assert from 'node:assert/strict';
import { test } from 'node:test';
import { CLEAR_INPUT, DELIVERY_TIMEOUT_MS, Typist } from '../console/typist.ts';

function setup() {
  let clock = 0;
  const keys: string[] = [];
  const failures: string[] = [];
  const t = new Typist((k) => keys.push(k), (why) => failures.push(why), () => clock);
  return { t, keys, failures, advance: (ms: number) => (clock += ms) };
}

test('typist: waits for SessionStart, types once, presses Enter until UserPromptSubmit', () => {
  const { t, keys, failures } = setup();
  t.type('list my\nfiles');
  t.tick();
  t.tick();
  assert.deepEqual(keys, []); // [Claude] Claude Code hasn't started yet
  t.sessionStarted();
  t.tick();
  t.tick();
  t.tick();
  t.tick();
  assert.deepEqual(keys, ['list my files', '\r', '\r', '\r']);
  t.submitted('list my files');
  assert.equal(t.busy, false);
  t.tick();
  assert.equal(keys.length, 4);
  assert.deepEqual(failures, []);
});

test('typist: after an interrupt, the input box is emptied once before the next message is typed (m6)', () => {
  const { t, keys, failures } = setup();
  t.sessionStarted();
  t.interrupted();
  t.type('more');
  t.tick();
  t.tick();
  t.tick();
  assert.deepEqual(keys, [CLEAR_INPUT, 'more', '\r']);
  t.submitted('more');
  t.type('and more');
  t.tick();
  assert.deepEqual(keys, [CLEAR_INPUT, 'more', '\r', 'and more']);
  assert.deepEqual(failures, []);
});

test('typist: a prompt that is not the typed message fails the delivery', () => {
  const { t, failures } = setup();
  t.sessionStarted();
  t.type('delete the build folder');
  t.tick();
  t.submitted('delete the');
  assert.equal(t.busy, false);
  assert.match(failures[0], /received a different message than the one typed: "delete the"/);
});

test('typist: a long message that Claude Code wrapped as a paste counts as the typed message', () => {
  const { t, failures } = setup();
  t.sessionStarted();
  t.type('Test whether typing `/rename` works.\nDon\'t commit anything.');
  t.tick();
  // [Claude] The wrapped form as j30 received it.
  t.submitted('\n\n<pasted_content id="c2b3">\nTest whether typing `/rename` works. Don\'t commit anything.\n</pasted_content id="c2b3">\n');
  assert.equal(t.busy, false);
  assert.deepEqual(failures, []);
});

test('typist: a garbled message inside a paste wrapper, or a wrapper with mismatched ids, fails the delivery', () => {
  const garbled = setup();
  garbled.t.sessionStarted();
  garbled.t.type('delete the build folder');
  garbled.t.tick();
  garbled.t.submitted('<pasted_content id="a1">\ndelete the\n</pasted_content id="a1">');
  assert.match(garbled.failures[0], /received a different message/);

  const mismatched = setup();
  mismatched.t.sessionStarted();
  mismatched.t.type('hello');
  mismatched.t.tick();
  mismatched.t.submitted('<pasted_content id="a1">\nhello\n</pasted_content id="b2">');
  assert.match(mismatched.failures[0], /received a different message/);
});

test('typist: a prompt before the message is typed (phone, command line) is not taken as the message', () => {
  const { t, failures } = setup();
  t.type('hello');
  t.submitted('from the phone');
  assert.equal(t.busy, true);
  assert.deepEqual(failures, []);
});

test('typist: gives up after the time limit, whether or not Claude Code started', () => {
  const late = setup();
  late.t.sessionStarted();
  late.t.type('hello');
  late.t.tick();
  late.advance(DELIVERY_TIMEOUT_MS + 1);
  late.t.tick();
  assert.equal(late.t.busy, false);
  assert.match(late.failures[0], /didn't take the message within 30 s/);

  const never = setup();
  never.t.type('hello');
  never.advance(DELIVERY_TIMEOUT_MS + 1);
  never.t.tick();
  assert.match(never.failures[0], /didn't finish starting within 30 s/);
  assert.deepEqual(never.keys, []);
});

test('typist: cancel drops the message', () => {
  const { t, keys } = setup();
  t.sessionStarted();
  t.type('hello');
  t.cancel();
  t.tick();
  assert.deepEqual(keys, []);
  assert.equal(t.busy, false);
});
