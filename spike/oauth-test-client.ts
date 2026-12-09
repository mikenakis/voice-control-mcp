// Plays the Claude connector's part of the OAuth flow against the local Worker, for the step 4 test.
// Registers itself, prints a sign-in URL, waits for the redirect on http://localhost:8976/callback,
// exchanges the code for a token, and calls the MCP endpoint with it.
// Usage: node spike/oauth-test-client.ts [base URL, default http://localhost:8787]

import crypto from 'node:crypto';
import http from 'node:http';

const base = process.argv[2] ?? 'http://localhost:8787';
const redirectUri = 'http://localhost:8976/callback';
const b64url = (b: Buffer) => b.toString('base64url');

async function post(path: string, body: Record<string, string> | object, form = false) {
  const res = await fetch(base + path, {
    method: 'POST',
    headers: { 'Content-Type': form ? 'application/x-www-form-urlencoded' : 'application/json' },
    body: form ? new URLSearchParams(body as Record<string, string>) : JSON.stringify(body),
  });
  return { status: res.status, body: (await res.json().catch(() => null)) as any };
}

const reg = await post('/register', { client_name: 'Voice Control MCP test client', redirect_uris: [redirectUri], token_endpoint_auth_method: 'none' });
if (reg.status !== 201) throw new Error(`registration failed: ${reg.status} ${JSON.stringify(reg.body)}`);
const clientId = reg.body.client_id as string;
const verifier = b64url(crypto.randomBytes(32));
const challenge = b64url(crypto.createHash('sha256').update(verifier).digest());
const state = b64url(crypto.randomBytes(12));
const url = new URL(base + '/authorize');
for (const [k, v] of Object.entries({ response_type: 'code', client_id: clientId, redirect_uri: redirectUri, code_challenge: challenge, code_challenge_method: 'S256', state, scope: 'voice-control-mcp', resource: `${base}/mcp` })) {
  url.searchParams.set(k, v);
}
console.log(`\nOpen this in your browser (through the SSH tunnel):\n\n${url}\n`);

const code = await new Promise<string>((resolve, reject) => {
  const server = http.createServer((req, res) => {
    const u = new URL(req.url ?? '/', redirectUri);
    if (u.pathname !== '/callback') return void res.writeHead(404).end();
    res.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8' }).end('Done. You can close this tab and go back to the terminal.');
    server.close();
    if (u.searchParams.get('state') !== state) return reject(new Error('state mismatch'));
    const c = u.searchParams.get('code');
    c ? resolve(c) : reject(new Error(`sign-in ended without a code: ${u.searchParams.get('error')} ${u.searchParams.get('error_description') ?? ''}`));
  });
  server.listen(8976, '127.0.0.1');
});
console.log('Got an authorization code.');

const tok = await post('/token', { grant_type: 'authorization_code', code, redirect_uri: redirectUri, client_id: clientId, code_verifier: verifier, resource: `${base}/mcp` }, true);
if (tok.status !== 200) throw new Error(`token exchange failed: ${tok.status} ${JSON.stringify(tok.body)}`);
console.log(`Token: scope ${tok.body.scope}, expires in ${tok.body.expires_in} s, refresh token ${tok.body.refresh_token ? 'yes' : 'no'}.`);

async function mcp(method: string, params?: object) {
  const res = await fetch(base + '/mcp', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream', Authorization: `Bearer ${tok.body.access_token}` },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }),
  });
  return { status: res.status, body: (await res.json().catch(() => null)) as any };
}
const list = await mcp('tools/list');
console.log(`tools/list: HTTP ${list.status}, tools ${list.body?.result?.tools?.map((t: { name: string }) => t.name).join(', ')}`);
const waiting = await mcp('tools/call', { name: 'anything_waiting', arguments: {} });
console.log(`anything_waiting: HTTP ${waiting.status}: ${waiting.body?.result?.content?.[0]?.text ?? JSON.stringify(waiting.body)}`);

const refreshed = await post('/token', { grant_type: 'refresh_token', refresh_token: tok.body.refresh_token, client_id: clientId, resource: `${base}/mcp` }, true);
console.log(`refresh: HTTP ${refreshed.status}, new access token ${refreshed.body?.access_token ? 'yes' : 'no'}`);
