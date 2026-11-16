// One interactive `claude --remote-control` process per live job, in a pseudo-terminal (pty.py), so the
// job also shows in the Claude app and on claude.ai/code. Spike findings this relies on (2026-11-15):
// - Remote Control needs an interactive session; messages are typed in as keystrokes.
// - Hooks report progress: UserPromptSubmit (a turn starts, also when typed on the phone) and Stop
//   (a turn ends; carries last_assistant_message). They append JSON lines to an events file we tail.
// - A PermissionRequest hook asks the daemon. The normal dialog stays open meanwhile (phone, terminal);
//   if it is answered there first, Claude Code cancels the hook.
// [Claude] - Typed messages wait for the SessionStart hook and are confirmed by UserPromptSubmit (typist.ts).
// - --permission-mode is explicit, so jobs don't depend on the user's default. Jobs run in auto mode,
//   as Alex does; ask rules still reach the PermissionRequest hook there (checked 2026-11-15).

import { type ChildProcess, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { ENTER_INTERVAL_MS, Typist } from './typist.ts';

const PTY = path.join(import.meta.dirname, 'pty.py');
const CLAUDE = [path.join(os.homedir(), '.local/bin/claude')].find((p) => fs.existsSync(p)) ?? 'claude';
/** A PermissionRequest hook waits for Alex; this is only an upper bound (24 h). */
export const PERMISSION_HOOK_TIMEOUT_S = 86400;

export interface HookEvent {
  hook_event_name: string;
  session_id?: string;
  prompt?: string;
  last_assistant_message?: string;
  message?: string;
  notification_type?: string;
}

export interface SessionOptions {
  jobId: string;
  name: string; // Remote Control name, e.g. "j3: fix the login bug"
  cwd: string;
  addDir?: string; // passed as --add-dir
  sessionId: string;
  resume: boolean; // continue an existing Claude Code session
  prompt: string;
  eventsFile: string;
  permissionHook: string; // shell command for the PermissionRequest hook
  homeGuard?: string; // shell command for the PreToolUse hook that saves home files before edits
  permissions?: PermissionRules; // allow / ask / deny rules for the job (deploy/job-permissions.json)
  appendSystemPrompt: string;
  permissionMode?: string;
}

export interface SessionCallbacks {
  onEvent(e: HookEvent): void;
  onTrustPrompt(): void; // Claude Code asks whether to trust the folder: the bridge doesn't answer that
  onUndelivered(why: string): void; // [Claude] a typed message wasn't taken, or arrived different
  onExit(code: number | null, screenTail: string): void;
}

/** What the job runner needs from a live session (a fake in tests). */
export interface SessionHandle {
  readonly alive: boolean;
  type(text: string): void;
  interrupt(): void;
  close(): void;
}

export type SessionFactory = (opts: SessionOptions, cb: SessionCallbacks) => SessionHandle;

export interface PermissionRules {
  allow: string[];
  ask: string[];
  deny: string[];
}

const shq = (s: string) => `'${s.replace(/'/g, `'\\''`)}'`;

/** The claude command line for a session. Pure, so tests can check it. */
export function claudeArgs(o: SessionOptions): string[] {
  const append = `cat >> ${shq(o.eventsFile)}; echo >> ${shq(o.eventsFile)}`;
  const log = [{ hooks: [{ type: 'command', command: append }] }];
  const settings = {
    hooks: {
      SessionStart: log,
      UserPromptSubmit: log,
      Notification: log,
      Stop: log,
      PermissionRequest: [{ matcher: '*', hooks: [{ type: 'command', command: o.permissionHook, timeout: PERMISSION_HOOK_TIMEOUT_S }] }],
      ...(o.homeGuard ? { PreToolUse: [{ matcher: 'Write|Edit|MultiEdit|NotebookEdit|Bash', hooks: [{ type: 'command', command: o.homeGuard, timeout: 60 }] }] } : {}),
    },
    ...(o.permissions ? { permissions: o.permissions } : {}),
  };
  const args = [
    '--remote-control', o.name,
    '--permission-mode', o.permissionMode ?? 'auto',
    '--settings', JSON.stringify(settings),
    '--append-system-prompt', o.appendSystemPrompt,
  ];
  if (o.addDir) args.push('--add-dir', o.addDir);
  args.push(o.resume ? '--resume' : '--session-id', o.sessionId);
  if (o.prompt) args.push('--', o.prompt.replace(/\r?\n/g, ' '));
  return args;
}

/** The environment for a job: without the markers of a Claude Code session the daemon may run under. */
export function jobEnv(base: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { ...base, TERM: 'xterm-256color' };
  for (const k of Object.keys(env)) if (/^CLAUDE(CODE$|_CODE_|_AGENT_SDK|_PID$|_EFFORT$|_PREVIEW)/.test(k)) delete env[k];
  return env;
}

/** Terminal output as plain text: escape codes and whitespace removed (the TUI positions words with escapes). */
export function flatText(screen: string): string {
  return screen
    .replace(/\x1b\][^\x07]*\x07/g, '')
    .replace(/\x1b\[[0-9;?<>=]*[ -\/]*[@-~]/g, '')
    .replace(/\s/g, '');
}

export class PtySession implements SessionHandle {
  private proc: ChildProcess;
  private screen = '';
  private offset = 0;
  private timer: NodeJS.Timeout;
  private trustSeen = false;
  private exited = false;
  private typist: Typist;
  private typing?: NodeJS.Timeout;
  private eventsFile: string;
  private cb: SessionCallbacks;

  constructor(o: SessionOptions, cb: SessionCallbacks) {
    fs.mkdirSync(path.dirname(o.eventsFile), { recursive: true });
    if (!fs.existsSync(o.eventsFile)) fs.writeFileSync(o.eventsFile, '');
    this.offset = fs.statSync(o.eventsFile).size;
    this.eventsFile = o.eventsFile;
    this.cb = cb;
    this.typist = new Typist((k) => this.key(k), (why) => cb.onUndelivered(why));

    this.proc = spawn('python3', ['-I', PTY, CLAUDE, ...claudeArgs(o)], { cwd: o.cwd, env: jobEnv(process.env), stdio: ['pipe', 'pipe', 'pipe'] });
    const keep = (d: Buffer) => {
      this.screen = (this.screen + d.toString()).slice(-20000);
      const flat = flatText(this.screen);
      if (!this.trustSeen && /trustthisfolder/i.test(flat)) {
        this.trustSeen = true;
        cb.onTrustPrompt();
      }
    };
    this.proc.stdout!.on('data', keep);
    this.proc.stderr!.on('data', keep);
    this.timer = setInterval(() => this.poll(), 300);
    this.proc.on('exit', (code) => {
      this.exited = true;
      clearInterval(this.timer);
      this.stopTyping();
      this.poll();
      cb.onExit(code, this.screenText().slice(-600));
    });
  }

  get alive() {
    return !this.exited;
  }

  private poll() {
    const file = this.eventsFile;
    let size: number;
    try {
      size = fs.statSync(file).size;
    } catch {
      return;
    }
    if (size <= this.offset) return;
    const fd = fs.openSync(file, 'r');
    const buf = Buffer.alloc(size - this.offset);
    fs.readSync(fd, buf, 0, buf.length, this.offset);
    fs.closeSync(fd);
    const text = buf.toString('utf8');
    const end = text.lastIndexOf('\n');
    if (end < 0) return; // wait for a whole line
    this.offset += Buffer.byteLength(text.slice(0, end + 1));
    for (const line of text.slice(0, end).split('\n')) {
      if (!line.trim()) continue;
      let e: HookEvent;
      try {
        e = JSON.parse(line) as HookEvent;
      } catch {
        continue; // not one JSON line: skip it
      }
      if (e.hook_event_name === 'SessionStart') this.typist.sessionStarted();
      this.cb.onEvent(e);
      if (e.hook_event_name === 'UserPromptSubmit') this.typist.submitted(e.prompt);
    }
  }

  /** The terminal's text, escape codes removed, lines kept (for error messages). */
  screenText(): string {
    return this.screen
      .replace(/\x1b\][^\x07]*\x07/g, '')
      .replace(/\x1b\[[0-9;?<>=]*[ -\/]*[@-~]/g, '')
      .replace(/\r/g, '\n')
      .replace(/\n{2,}/g, '\n');
  }

  private key(k: string) {
    if (!this.exited) this.proc.stdin!.write(k);
  }

  /** [Claude] Types a message and presses Enter until Claude Code takes it (typist.ts). */
  type(text: string) {
    if (this.exited) return;
    this.typist.type(text);
    // [Claude] Read the events file before each keystroke, so that Enter stops as soon as UserPromptSubmit is written.
    this.typing ??= setInterval(() => {
      this.poll();
      this.typist.tick();
      if (!this.typist.busy) this.stopTyping();
    }, ENTER_INTERVAL_MS);
  }

  private stopTyping() {
    clearInterval(this.typing);
    this.typing = undefined;
    this.typist.cancel();
  }

  /** Esc, like in the terminal: interrupts the turn; the session stays open. */
  interrupt() {
    this.stopTyping();
    this.key('\x1b');
  }

  /** End the session: /exit, then SIGTERM if it is still there after 5 s. */
  close() {
    if (this.exited) return;
    this.stopTyping();
    // [Claude] Press Enter separately, because the TUI takes an Enter that arrives with the text as a pasted newline.
    this.key('/exit');
    setTimeout(() => this.key('\r'), 300);
    setTimeout(() => {
      if (!this.exited) this.proc.kill('SIGTERM');
    }, 5000).unref();
  }
}

export const ptySessionFactory: SessionFactory = (o, cb) => new PtySession(o, cb);
