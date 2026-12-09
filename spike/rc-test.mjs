// Interactive `claude --remote-control` in a pty (GoldenGuts' approach), with hooks for progress
// and a PermissionRequest hook (hook-approver.sh) for approvals. Usage: node rc-test.mjs <dir>
// [Claude] The events hook and the filter of the environment variables are from
// [Claude] GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts (see THIRD-PARTY-NOTICES.md).
// Turn 1 asks for rc1.txt, turn 2 (typed after the first Stop) asks for rc2.txt, then /exit.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import { randomUUID } from 'node:crypto';

const dir = process.argv[2];
fs.mkdirSync(`${dir}/sb`, { recursive: true });
const events = `${dir}/events.jsonl`;
fs.writeFileSync(events, '');
const logHook = [{ hooks: [{ type: 'command', command: `cat >> '${events}'; echo >> '${events}'` }] }];
const settings = {
  hooks: {
    UserPromptSubmit: logHook, Notification: logHook, Stop: logHook,
    PermissionRequest: [{ matcher: '*', hooks: [{ type: 'command', command: `${process.cwd()}/hook-approver.sh`, timeout: 900 }] }],
  },
};
// A session started from inside another Claude Code session would inherit its markers.
const env = { ...process.env, SPIKE_DIR: dir, TERM: 'xterm-256color' };
for (const k of Object.keys(env)) if (/^CLAUDE(CODE$|_CODE_|_AGENT_SDK|_PID$|_EFFORT$|_PREVIEW)/.test(k)) delete env[k];

const sid = randomUUID();
const args = ['-I', `${process.cwd()}/pty.py`, 'claude', '--remote-control', process.env.RC_NAME ?? 'voice-control-spike', '--session-id', sid, '--permission-mode', process.env.MODE ?? 'default',
  '--settings', JSON.stringify(settings), '--', 'Create rc1.txt containing 1, with one Write call.'];
const p = spawn('python3', args, { cwd: `${dir}/sb`, env, stdio: ['pipe', 'pipe', 'pipe'] });

let screen = '';
const keep = (d) => { screen = (screen + d).slice(-20000); fs.appendFileSync(`${dir}/screen.raw`, d); };
p.stdout.on('data', keep);
p.stderr.on('data', keep);
const key = (k) => p.stdin.write(k);
const type = (t) => { key(t); setTimeout(() => key('\r'), 300); };
const text = () => screen.replace(/\x1b\][^\x07]*\x07/g, '').replace(/\x1b\[[0-9;?<>=]*[ -\/]*[@-~]/g, '');

let trusted = false, stops = 0, off = 0;
const t0 = Date.now();
const log = (m) => console.log(`${((Date.now() - t0) / 1000).toFixed(1)}s ${m}`);
log(`session ${sid}`);

const tick = setInterval(() => {
  // The sandbox folder is new to Claude Code: pick "Yes, I trust this folder".
  if (!trusted && /trust\s*this\s*folder/i.test(text())) {
    trusted = true; log('trust dialog');
    setTimeout(() => key('\x1b[B'), 1500);
    setTimeout(() => key('\r'), 2300);
  }
  const fresh = fs.readFileSync(events, 'utf8').slice(off);
  const end = fresh.lastIndexOf('\n');
  if (end < 0) return;
  off += end + 1;
  for (const line of fresh.slice(0, end).split('\n').filter((l) => l.trim())) {
    let e; try { e = JSON.parse(line); } catch { continue; }
    // Race test: PRESS=<key> answers the on-screen dialog PRESS_AFTER seconds after it appears.
    if (process.env.PRESS && e.notification_type === 'permission_prompt') {
      setTimeout(() => { log(`pressing ${JSON.stringify(process.env.PRESS)} in the dialog`); key(process.env.PRESS); }, Number(process.env.PRESS_AFTER ?? 5) * 1000);
    }
    log(`hook ${e.hook_event_name} ${e.notification_type ?? ''} ${(e.message ?? e.prompt ?? e.last_assistant_message ?? '').slice(0, 120).replace(/\n/g, ' ')}`);
    if (e.hook_event_name === 'Stop') {
      stops++;
      if (stops === 1 && process.env.ONE_TURN) setTimeout(() => type('/exit'), 1500);
      else if (stops === 1) setTimeout(() => type('Now create rc2.txt containing 2, with one Write call.'), 1500);
      else setTimeout(() => {
        const m = text().match(/remote[- ]control[^\n]{0,160}/ig);
        log('RC lines on screen: ' + JSON.stringify((m || []).slice(-3)));
        type('/exit');
      }, 1500);
    }
  }
}, 400);
setTimeout(() => { log('TIMEOUT'); p.kill('SIGTERM'); }, Number(process.env.TIMEOUT_S ?? 300) * 1000);
p.on('exit', (c) => { clearInterval(tick); log(`exit ${c}`); process.exit(0); });
