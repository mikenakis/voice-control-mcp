// [Claude] Plays Claude Code in a pseudo-terminal for session.test.ts: it reads the hooks from --settings (JSON or a
// [Claude] file), runs them the way Claude Code does (a command line through sh, the exec form directly), and answers
// [Claude] every typed message with a Stop hook whose last_assistant_message is "echo: <message>".
// [Claude] Typing "/exit" and Enter ends it, like Claude Code.

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';

type Hook = { type: 'command'; command: string; args?: string[] };
type Matcher = { matcher?: string; hooks: Hook[] };

const args = process.argv.slice(2);
const raw = args[args.indexOf('--settings') + 1];
const settings = JSON.parse(raw.trim().startsWith('{') ? raw : fs.readFileSync(raw, 'utf8')) as { hooks: Record<string, Matcher[]> };
const sessionId = args[args.indexOf('--session-id') + 1];

function fire(event: string, fields: Record<string, unknown> = {}, tool?: string) {
  const input = JSON.stringify({ hook_event_name: event, session_id: sessionId, ...fields });
  for (const m of settings.hooks[event] ?? []) {
    if (tool && m.matcher && m.matcher !== '*' && !m.matcher.split('|').includes(tool)) continue;
    for (const h of m.hooks) {
      const r = h.args ? spawnSync(h.command, h.args, { input }) : spawnSync('sh', ['-c', h.command], { input });
      if (r.status !== 0) process.stdout.write(`hook ${event} failed: ${r.stderr}\r\n`);
    }
  }
}

function turn(prompt: string) {
  fire('UserPromptSubmit', { prompt });
  fire('PreToolUse', { tool_name: 'Read', tool_input: { file_path: 'notes.txt' } }, 'Read');
  fire('Stop', { last_assistant_message: `echo: ${prompt}` });
}

const given = args.indexOf('--');
// [Claude] Given the prompt "ask whether to trust", ask that question and start no session, as Claude Code does in a
// [Claude] folder that is not trusted.
if (given >= 0 && args[given + 1] === 'ask whether to trust') {
  process.stdout.write('Do you trust this folder?\r\n');
} else {
  fire('SessionStart', { source: 'startup' });
  // [Claude] Show the words "trust this folder" right after SessionStart, as Claude Code does when it shows again a
  // [Claude] resumed conversation that contains them.
  process.stdout.write('Yes, I trust this folder.\r\nfake claude ready\r\n');
  if (given >= 0) turn(args[given + 1]);
}

if (process.stdin.isTTY) process.stdin.setRawMode(true);
let line = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk: string) => {
  for (const ch of chunk) {
    if (ch === '\r' || ch === '\n') {
      const text = line.trim();
      line = '';
      if (text === '/exit') process.exit(0);
      if (text) turn(text);
    } else if (ch === '\x03') {
      line = ''; // [Claude] Ctrl+C empties the input box, as in Claude Code.
    } else if (ch !== '\x1b') {
      line += ch;
      process.stdout.write(ch);
    }
  }
});
