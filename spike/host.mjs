// Drives `claude -p --input-format stream-json --output-format stream-json` as the permission host.
// Usage: node host.mjs <log.jsonl> <delaySec> <answers comma-sep> <prompt> [followup]
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import readline from 'node:readline';
const [log, delay, answersCsv, prompt, followup] = process.argv.slice(2);
const answers = answersCsv.split(',');
const out = fs.createWriteStream(log);
const child = spawn('claude', ['-p', '--input-format', 'stream-json', '--output-format', 'stream-json', '--verbose', '--permission-prompts', 'host', ...(process.env.STDIO ? ['--permission-prompt-tool', 'stdio'] : [])], { stdio: ['pipe', 'pipe', 'inherit'] });
const send = (o) => { out.write('>> ' + JSON.stringify(o) + '\n'); child.stdin.write(JSON.stringify(o) + '\n'); };
const userMsg = (text) => ({ type: 'user', message: { role: 'user', content: text } });
if (process.env.INIT) send({ type: 'control_request', request_id: 'init-1', request: { subtype: 'initialize', hooks: {} } });
send(userMsg(prompt));
let followed = false;
readline.createInterface({ input: child.stdout }).on('line', (line) => {
  out.write(line + '\n');
  const m = JSON.parse(line);
  if (m.type === 'control_request') {
    console.log(new Date().toISOString(), 'control_request', JSON.stringify(m.request).slice(0, 250));
    if (m.request.subtype !== 'can_use_tool') return;
    const a = answers.shift() ?? 'no';
    setTimeout(() => {
      const response = a === 'yes' ? { behavior: 'allow', updatedInput: m.request.input } : { behavior: 'deny', message: 'Alex said no.' };
      console.log(new Date().toISOString(), 'answering', a);
      send({ type: 'control_response', response: { subtype: 'success', request_id: m.request_id, response } });
    }, Number(delay) * 1000);
  } else if (m.type === 'result') {
    console.log(new Date().toISOString(), 'result:', m.subtype, JSON.stringify(m.result).slice(0, 200));
    if (followup && !followed) { followed = true; send(userMsg(followup)); }
    else child.stdin.end();
  }
});
child.on('exit', (c) => console.log('claude exited', c));
