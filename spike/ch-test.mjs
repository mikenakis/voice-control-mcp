// Channels test: interactive `claude --remote-control` in a pty with the custom channel voice-control-channel.mjs
// loaded via --dangerously-load-development-channels. No PermissionRequest hook: approvals must come
// through the channel. Usage: node ch-test.mjs <dir>
// Env: DISCOVER=1 dumps the start-up screen and exits; DEV_KEY = keys that accept the dev-channels warning.
// [Claude] The events hook and the filter of the environment variables are from
// [Claude] GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts (see THIRD-PARTY-NOTICES.md).
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import { randomUUID } from 'node:crypto';

const dir = process.argv[2];
const sb = `${dir}/sb`;
fs.mkdirSync(`${dir}/inbox`, { recursive: true });
fs.mkdirSync(sb, { recursive: true });
fs.writeFileSync(`${sb}/.mcp.json`, JSON.stringify({ mcpServers: { 'voice-control': { command: 'node', args: [`${process.cwd()}/voice-control-channel.mjs`], env: { SPIKE_DIR: dir } } } }));
const events = `${dir}/events.jsonl`;
fs.writeFileSync(events, '');
const logHook = [{ hooks: [{ type: 'command', command: `cat >> '${events}'; echo >> '${events}'` }] }];
const settings = { enabledMcpjsonServers: ['voice-control'], permissions: { allow: ['mcp__voice-control__reply'] }, hooks: { UserPromptSubmit: logHook, Notification: logHook, Stop: logHook } };
const env = { ...process.env, TERM: 'xterm-256color' };
for (const k of Object.keys(env)) if (/^CLAUDE(CODE$|_CODE_|_AGENT_SDK|_PID$|_EFFORT$|_PREVIEW)/.test(k)) delete env[k];

const args = ['-I', `${process.cwd()}/pty.py`, 'claude', '--remote-control', 'voice-control-spike-channel', '--session-id', randomUUID(),
  '--permission-mode', 'default', '--settings', JSON.stringify(settings), '--dangerously-load-development-channels', 'server:voice-control'];
const p = spawn('python3', args, { cwd: sb, env, stdio: ['pipe', 'pipe', 'pipe'] });
let screen = '';
const keep = (d) => { screen = (screen + d).slice(-30000); fs.appendFileSync(`${dir}/screen.raw`, d); };
p.stdout.on('data', keep);
p.stderr.on('data', keep);
const key = (k) => p.stdin.write(k);
const type = (t) => { key(t); setTimeout(() => key('\r'), 300); };
const flat = () => screen.replace(/\x1b\][^\x07]*\x07/g, '').replace(/\x1b\[[0-9;?<>=]*[ -\/]*[@-~]/g, '').replace(/\s/g, '').replace(/[─╌]+/g, '|');
const t0 = Date.now();
const log = (m) => console.log(`${((Date.now() - t0) / 1000).toFixed(1)}s ${m}`);
const push = (name, text) => { log(`push ${name}: ${text}`); fs.writeFileSync(`${dir}/inbox/${name}`, text); };

if (process.env.DISCOVER) {
  setTimeout(() => { console.log(flat().slice(-3000)); p.kill('SIGTERM'); }, 15000);
  p.on('exit', () => process.exit(0));
} else {
  let accepted = false, started = false, stops = 0, off = 0;
  const tick = setInterval(() => {
    const f = flat();
    if (!accepted && /Iamusingthisforlocaldevelopment/i.test(f)) {
      accepted = true; log('dev-channels warning: accepting');
      setTimeout(() => key(process.env.DEV_KEY ?? '\r'), 1500);
    }
    if (!started && /remote-controlisactive/i.test(f)) {
      started = true; log('session idle with remote control');
      setTimeout(() => push('01-first.txt', 'Create ch1.txt containing 1, with one Write call.'), 3000);
    }
    const fresh = fs.readFileSync(events, 'utf8').slice(off);
    const end = fresh.lastIndexOf('\n');
    if (end < 0) return;
    off += end + 1;
    for (const line of fresh.slice(0, end).split('\n').filter((l) => l.trim())) {
      let e; try { e = JSON.parse(line); } catch { continue; }
      log(`hook ${e.hook_event_name} ${e.notification_type ?? ''} ${(e.message ?? e.prompt ?? e.last_assistant_message ?? '').slice(0, 140).replace(/\n/g, ' ')}`);
      if (e.hook_event_name === 'Stop') {
        stops++;
        if (stops === 1) setTimeout(() => push('02-second.txt', 'Create ch2.txt containing 2, with one Write call.'), 1500);
        else setTimeout(() => type('/exit'), 1500);
      }
    }
  }, 400);
  setTimeout(() => { log('TIMEOUT'); console.log(flat().slice(-1500)); p.kill('SIGTERM'); }, Number(process.env.TIMEOUT_S ?? 300) * 1000);
  p.on('exit', (c) => { clearInterval(tick); log(`exit ${c}`); process.exit(0); });
}
