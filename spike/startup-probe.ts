// Measures how long an interactive claude takes from spawn until its prompt is ready, in a pty
// (the way Voice Control MCP runs jobs). Presses nothing but /exit. Prints CPU time used as well.
// Usage: node spike/startup-probe.ts <cwd> <label> [claude args...]

import { spawn } from 'node:child_process';
import { flatText, jobEnv } from '../console/session.ts';

const [cwd, label, ...args] = process.argv.slice(2);
const t0 = performance.now();
const p = spawn('/usr/bin/time', ['-f', '%U %S', 'python3', '-I', new URL('../console/pty.py', import.meta.url).pathname, 'claude', ...args], {
  cwd,
  env: jobEnv(process.env),
  stdio: ['pipe', 'pipe', 'pipe'],
});
let screen = '';
let ready = 0;
let rc = 0;
let err = '';
p.stdout.on('data', (d) => (screen += d));
p.stderr.on('data', (d) => (err += d));
const tick = setInterval(() => {
  const t = flatText(screen);
  if (!ready && /\?forshortcuts/.test(t)) {
    ready = performance.now() - t0;
    setTimeout(() => {
      p.stdin.write('/exit');
      setTimeout(() => p.stdin.write('\r'), 300);
    }, 4000); // let background start-up (remote control, MCP) finish so CPU time includes it
  }
  if (!rc && /remote-controlisactive/.test(t)) rc = performance.now() - t0;
}, 50);
setTimeout(() => p.kill('SIGTERM'), 60000);
p.on('exit', () => {
  clearInterval(tick);
  const [user, sys] = err.trim().split('\n').pop()!.split(' ').map(Number);
  console.log(`${label.padEnd(28)} prompt ready ${(ready / 1000).toFixed(2)} s${rc ? ` | remote control active ${(rc / 1000).toFixed(2)} s` : ''} | CPU ${(user + sys).toFixed(1)} s`);
});
