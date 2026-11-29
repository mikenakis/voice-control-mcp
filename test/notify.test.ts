import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ntfyNotifier, truncateUtf8 } from '../console/notify.ts';

test('truncateUtf8: a string that fits is unchanged', () => {
  assert.equal(truncateUtf8('héllo', 6), 'héllo');
});

test('truncateUtf8: cuts by bytes and never splits a character', () => {
  assert.equal(truncateUtf8('abc', 2), 'ab');
  // [Claude] "é" is 2 bytes and "€" is 3 bytes in UTF-8.
  assert.equal(truncateUtf8('aé', 2), 'a');
  assert.equal(truncateUtf8('a€b', 3), 'a');
  assert.equal(truncateUtf8('a€b', 4), 'a€');
});

test('ntfyNotifier: sends up to 4096 bytes of the message', async () => {
  const bodies: string[] = [];
  const post = (async (_url: string, init: RequestInit) => {
    bodies.push(init.body as string);
    return new Response('');
  }) as typeof fetch;
  const notify = ntfyNotifier('topic', () => {}, post);
  notify({ title: 't', message: 'x'.repeat(2000), priority: 4 });
  notify({ title: 't', message: '€'.repeat(2000), priority: 4 });
  assert.equal(bodies[0].length, 2000);
  assert.equal(Buffer.byteLength(bodies[1], 'utf8'), 4095);
});
