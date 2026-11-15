// Minimal stdio MCP server exposing one tool, "approve", for --permission-prompt-tool.
// It writes each request to $SPIKE_DIR/pending.json and waits for $SPIKE_DIR/answer (yes|no).
import fs from 'node:fs';
import readline from 'node:readline';
const dir = process.env.SPIKE_DIR;
const log = (m) => fs.appendFileSync(`${dir}/mcp.log`, `${new Date().toISOString()} ${m}\n`);
const send = (o) => process.stdout.write(JSON.stringify(o) + '\n');
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', async (line) => {
  const msg = JSON.parse(line);
  log('<- ' + line.slice(0, 300));
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: msg.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'approver', version: '0.0.1' } } });
  } else if (msg.method === 'tools/list') {
    send({ jsonrpc: '2.0', id: msg.id, result: { tools: [{ name: 'approve', description: 'Permission prompt handler', inputSchema: { type: 'object', properties: { tool_name: { type: 'string' }, input: { type: 'object' }, tool_use_id: { type: 'string' } }, required: ['tool_name', 'input'] } }] } });
  } else if (msg.method === 'tools/call') {
    const args = msg.params.arguments;
    fs.writeFileSync(`${dir}/pending.json`, JSON.stringify(args, null, 2));
    const t0 = Date.now();
    while (!fs.existsSync(`${dir}/answer`)) await new Promise(r => setTimeout(r, 500));
    const ans = fs.readFileSync(`${dir}/answer`, 'utf8').trim(); fs.unlinkSync(`${dir}/answer`); fs.unlinkSync(`${dir}/pending.json`);
    log(`answered ${ans} after ${Date.now() - t0} ms`);
    const decision = ans === 'yes' ? { behavior: 'allow', updatedInput: args.input } : { behavior: 'deny', message: 'Alex said no.' };
    send({ jsonrpc: '2.0', id: msg.id, result: { content: [{ type: 'text', text: JSON.stringify(decision) }] } });
  } else if (msg.id !== undefined) {
    send({ jsonrpc: '2.0', id: msg.id, result: {} });
  }
});
