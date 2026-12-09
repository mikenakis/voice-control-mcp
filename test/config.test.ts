// [Claude] The configuration of the owner (shared/config.ts): its defaults, its checks, and the texts made from it.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { config, DEFAULT_CONFIG, parseConfig, useConfig } from '../shared/config.ts';
import { serverInstructions, serverTitle } from '../shared/protocol.ts';

test('no configuration gives one machine and names nobody', () => {
  assert.deepEqual(parseConfig(undefined, 'x'), DEFAULT_CONFIG);
  assert.deepEqual(parseConfig('  ', 'x'), DEFAULT_CONFIG);
  const c = parseConfig('{"user": "Sam", "machines": {"box": {"name": "the box", "prefix": "b"}}}', 'x');
  assert.equal(c.defaultMachine, 'box');
  assert.equal(c.serverSubject, 'Claude Code on the machines of Sam');
  assert.deepEqual(c.extraAllow, []);
  assert.equal(c.remoteControl, false);
  assert.equal(c.domain, undefined);
  assert.equal(parseConfig('{"domain": " voice-control-mcp.example.com "}', 'x').domain, 'voice-control-mcp.example.com');
  assert.equal(parseConfig('{"remoteControl": true}', 'x').remoteControl, true);
  assert.equal(c.machines.box.skipPermissions, undefined);
  const skipping = parseConfig('{"machines": {"a": {"name": "a", "prefix": "a", "skipPermissions": true}, "b": {"name": "b", "prefix": "b", "skipPermissions": false}}}', 'x');
  assert.equal(skipping.machines.a.skipPermissions, true);
  assert.equal(skipping.machines.b.skipPermissions, undefined);
});

test('a wrong configuration is refused, naming its file and what is wrong', () => {
  const refused = (text: string, why: RegExp) => assert.throws(() => parseConfig(text, 'the file f'), (e: Error) => /the file f/.test(e.message) && why.test(e.message));
  refused('{', /not JSON/);
  refused('[]', /JSON object/);
  refused('{"machines": {}}', /no machine/);
  refused('{"machines": {"Box": {"name": "b", "prefix": "b"}}}', /lowercase word/);
  refused('{"machines": {"a": {"name": "a", "prefix": "x"}, "b": {"name": "b", "prefix": "x"}}}', /same "prefix"/);
  refused('{"machines": {"a": {"name": "a", "prefix": "ab"}}}', /"prefix"/);
  refused('{"defaultMachine": "b", "machines": {"a": {"name": "a", "prefix": "a"}}}', /"defaultMachine"/);
  refused('{"extraAllow": [1]}', /"extraAllow"/);
  refused('{"remoteControl": "yes"}', /"remoteControl"/);
  refused('{"domain": "https://voice-control-mcp.example.com/agent"}', /"domain"/);
  refused('{"domain": 1}', /"domain"/);
  refused('{"machines": {"a": {"name": "a", "prefix": "a", "skipPermissions": "yes"}}}', /"skipPermissions"/);
});

test('the instructions and the title of the server come from the configuration', () => {
  const sample = config();
  try {
    assert.match(serverInstructions(), /^Gives access to Alex's Claude Code on their always-on Linux machine \(Orion\) through two tools/);
    assert.match(serverInstructions(), /tells how to work with Alex and/);
    assert.equal(serverTitle(), 'Claude Code on Orion');
    useConfig(DEFAULT_CONFIG);
    assert.match(serverInstructions(), /^Gives access to Claude Code on the machines of the user through two tools/);
    assert.equal(serverTitle(), 'Claude Code on the main machine');
  } finally {
    useConfig(sample);
  }
});
