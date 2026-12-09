// Minimal custom channel (stdio MCP server, no SDK) for the spike.
// - Any file dropped in $SPIKE_DIR/inbox/ is pushed into the session as a channel event, then deleted.
// - Permission prompts relayed by Claude Code are written to $SPIKE_DIR/pending.json; the first line of
//   $SPIKE_DIR/answer (yes|no) is sent back as the verdict.
// - A "reply" tool appends Claude's replies to $SPIKE_DIR/outbox.log.
import fs from 'node:fs';
import readline from 'node:readline';

const dir = process.env.SPIKE_DIR;
fs.mkdirSync(`${dir}/inbox`, { recursive: true });
const log = (m) => fs.appendFileSync(`${dir}/channel.log`, `${new Date().toISOString()} ${m}\n`);
const send = (o) => { log('-> ' + JSON.stringify(o).slice(0, 300)); process.stdout.write(JSON.stringify(o) + '\n'); };
const notify = (method, params) => send({ jsonrpc: '2.0', method, params });

let ready = false;
setInterval(() => {
  if (!ready) return;
  for (const f of fs.readdirSync(`${dir}/inbox`).sort()) {
    const p = `${dir}/inbox/${f}`;
    const content = fs.readFileSync(p, 'utf8').trim();
    fs.unlinkSync(p);
    notify('notifications/claude/channel', { content, meta: { chat_id: 'alex', file: f.replace(/\W/g, '_') } });
  }
}, 500);

async function relay(params) {
  fs.writeFileSync(`${dir}/pending.json`, JSON.stringify(params, null, 2));
  const t0 = Date.now();
  while (!fs.existsSync(`${dir}/answer`)) {
    if (!fs.existsSync(`${dir}/pending.json`)) return; // cleared by the test: no verdict
    await new Promise((r) => setTimeout(r, 500));
  }
  const ans = fs.readFileSync(`${dir}/answer`, 'utf8').trim();
  fs.unlinkSync(`${dir}/answer`);
  fs.rmSync(`${dir}/pending.json`, { force: true });
  log(`verdict ${ans} for ${params.request_id} after ${Date.now() - t0} ms`);
  notify('notifications/claude/channel/permission', { request_id: params.request_id, behavior: ans === 'yes' ? 'allow' : 'deny' });
}

readline.createInterface({ input: process.stdin }).on('line', (line) => {
  log('<- ' + line.slice(0, 400));
  let msg; try { msg = JSON.parse(line); } catch { return; }
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: {
      protocolVersion: '2025-06-18',
      capabilities: { experimental: { 'claude/channel': {}, 'claude/channel/permission': {} }, tools: {} },
      serverInfo: { name: 'voice-control', version: '0.0.1' },
      instructions: 'Messages from Alex arrive as <channel source="voice-control" chat_id="..."> events. Do what they ask. When you finish, send a one-sentence summary with the reply tool, passing the chat_id from the tag.',
    } });
  } else if (msg.method === 'notifications/initialized') {
    ready = true;
  } else if (msg.method === 'tools/list') {
    send({ jsonrpc: '2.0', id: msg.id, result: { tools: [{ name: 'reply', description: 'Send a message back over this channel',
      inputSchema: { type: 'object', properties: { chat_id: { type: 'string' }, text: { type: 'string' } }, required: ['chat_id', 'text'] } }] } });
  } else if (msg.method === 'tools/call' && msg.params?.name === 'reply') {
    fs.appendFileSync(`${dir}/outbox.log`, `${new Date().toISOString()} ${JSON.stringify(msg.params.arguments)}\n`);
    send({ jsonrpc: '2.0', id: msg.id, result: { content: [{ type: 'text', text: 'sent' }] } });
  } else if (msg.method === 'notifications/claude/channel/permission_request') {
    relay(msg.params);
  } else if (msg.id !== undefined && msg.method) {
    send({ jsonrpc: '2.0', id: msg.id, result: {} });
  }
});
