import assert from 'node:assert/strict';
import { test } from 'node:test';
import { consentPage, isAllowed, parseIds, redirectHostAllowed, refusedPage } from '../mcp-server/auth.ts';

test('allowlist: numeric GitHub ids only', () => {
  assert.deepEqual([...parseIds(' 123, 456 789,abc,-5,0 ')], [123, 456, 789]);
  assert.equal(isAllowed(123, '123,456'), true);
  assert.equal(isAllowed(124, '123,456'), false);
  assert.equal(isAllowed('123', '123'), false); // ids from tokens are numbers; a string never matches
  assert.equal(isAllowed(123, ''), false);
  assert.equal(isAllowed(123, undefined), false);
});

test('redirect hosts: claude.ai and claude.com by default, exact host match', () => {
  assert.equal(redirectHostAllowed('https://claude.ai/api/mcp/auth_callback', undefined), true);
  assert.equal(redirectHostAllowed('https://claude.com/api/mcp/auth_callback', ''), true);
  assert.equal(redirectHostAllowed('https://evil.example/cb', undefined), false);
  assert.equal(redirectHostAllowed('https://claude.ai.evil.example/cb', undefined), false);
  assert.equal(redirectHostAllowed('http://localhost:8976/callback', undefined), false);
  assert.equal(redirectHostAllowed('http://localhost:8976/callback', 'claude.ai, localhost'), true);
  assert.equal(redirectHostAllowed('not a url', undefined), false);
});

test('pages escape what the client chose', () => {
  const html = consentPage({ clientName: '<script>x</script>', redirectHost: 'claude.ai', redirectIsLoopback: false }, 'h"1');
  assert.ok(!html.includes('<script>x'));
  assert.ok(html.includes('&#60;script&#62;'));
  assert.ok(html.includes('value="h&#34;1"'));
  assert.match(refusedPage('<b>', 42), /id 42/);
  assert.ok(!refusedPage('<b>', 42).includes('<b>'));
});
