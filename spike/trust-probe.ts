// Starts interactive claude in a folder for 10 s and reports whether the trust dialog shows. Presses nothing.
import { spawn } from 'node:child_process';
import { flatText, jobEnv } from '../console/session.ts';
const dir = process.argv[2];
const p = spawn('python3', ['-I', new URL('../console/pty.py', import.meta.url).pathname, 'claude', ...process.argv.slice(3)], { cwd: dir, env: jobEnv(process.env), stdio: ['pipe', 'pipe', 'pipe'] });
let s = ''; p.stdout.on('data', (d) => (s += d));
setTimeout(() => { const t = flatText(s); console.log(dir, /trustthisfolder/i.test(t) ? 'TRUST DIALOG' : /\?forshortcuts|❯/.test(t) ? 'no dialog (prompt ready)' : 'unclear: ' + t.slice(-200)); p.kill('SIGTERM'); setTimeout(() => process.exit(0), 500); }, 10000);
