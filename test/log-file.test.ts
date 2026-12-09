import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { logFile } from '../console/log-file.ts';

test('logFile: appends lines, and rotates the file once it is over the limit', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'voice-control-log-'));
  const file = path.join(dir, 'daemon.log');
  const log = logFile(file, 15);
  log('first line');
  log('second');
  assert.equal(fs.readFileSync(file, 'utf8'), 'first line\nsecond\n');
  log('third');
  assert.equal(fs.readFileSync(`${file}.1`, 'utf8'), 'first line\nsecond\n');
  assert.equal(fs.readFileSync(file, 'utf8'), 'third\n');
  fs.rmSync(dir, { recursive: true });
});

test('logFile: counts the lines already in the file', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'voice-control-log-'));
  const file = path.join(dir, 'daemon.log');
  fs.writeFileSync(file, 'an old line that is long\n');
  logFile(file, 10)('new');
  assert.equal(fs.readFileSync(file, 'utf8'), 'new\n');
  fs.rmSync(dir, { recursive: true });
});
