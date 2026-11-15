// One interactive `claude --remote-control` process per live job, in a pseudo-terminal (pty.py), so the
// job also shows in the Claude app and on claude.ai/code. Spike findings this relies on (2026-11-15):
// - Remote Control needs an interactive session; messages are typed in as keystrokes.
// - Hooks report progress: UserPromptSubmit (a turn starts, also when typed on the phone) and Stop
//   (a turn ends; carries last_assistant_message). They append JSON lines to an events file we tail.
// - A PermissionRequest hook asks the daemon. The normal dialog stays open meanwhile (phone, terminal);
//   if it is answered there first, Claude Code cancels the hook.
// - --permission-mode is explicit, so jobs don't depend on the user's default. Jobs run in auto mode,
//   as Alex does; ask rules still reach the PermissionRequest hook there (checked 2026-11-15).

import { type ChildProcess, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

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
  private ready = false; // the input prompt has been shown: typing works
  private queued: string[] = [];

  constructor(o: SessionOptions, cb: SessionCallbacks) {
    fs.mkdirSync(path.dirname(o.eventsFile), { recursive: true });
    if (!fs.existsSync(o.eventsFile)) fs.writeFileSync(o.eventsFile, '');
    this.offset = fs.statSync(o.eventsFile).size;

    this.proc = spawn('python3', ['-I', PTY, CLAUDE, ...claudeArgs(o)], { cwd: o.cwd, env: jobEnv(process.env), stdio: ['pipe', 'pipe', 'pipe'] });
    const keep = (d: Buffer) => {
      this.screen = (this.screen + d.toString()).slice(-20000);
      const flat = flatText(this.screen);
      if (!this.trustSeen && /trustthisfolder/i.test(flat)) {
        this.trustSeen = true;
        cb.onTrustPrompt();
      }
      if (!this.ready && /\?forshortcuts/.test(flat)) {
        this.ready = true;
        // Messages typed before the prompt was ready (a warm session adopted early), one at a time.
        this.queued.forEach((t, i) => setTimeout(() => this.typeNow(t), 200 + i * 1000));
        this.queued = [];
      }
    };
    this.proc.stdout!.on('data', keep);
    this.proc.stderr!.on('data', keep);
    this.timer = setInterval(() => this.poll(o.eventsFile, cb), 300);
    this.proc.on('exit', (code) => {
      this.exited = true;
      clearInterval(this.timer);
      this.poll(o.eventsFile, cb);
      cb.onExit(code, this.screenText().slice(-600));
    });
  }

  get alive() {
    return !this.exited;
  }

  private poll(file: string, cb: SessionCallbacks) {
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
      try {
        cb.onEvent(JSON.parse(line) as HookEvent);
      } catch {
        // not one JSON line: skip it
      }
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

  /** Type a message and press Enter; held until the input prompt is ready. */
  type(text: string) {
    if (this.ready) this.typeNow(text);
    else this.queued.push(text);
  }

  /** Enter goes separately, or the TUI takes it as a pasted newline. */
  private typeNow(text: string) {
    this.key(text.replace(/\r?\n/g, ' '));
    setTimeout(() => this.key('\r'), 300);
  }

  /** Esc, like in the terminal: interrupts the turn; the session stays open. */
  interrupt() {
    this.key('\x1b');
  }

  /** End the session: /exit, then SIGTERM if it is still there after 5 s. */
  close() {
    if (this.exited) return;
    this.typeNow('/exit');
    setTimeout(() => {
      if (!this.exited) this.proc.kill('SIGTERM');
    }, 5000).unref();
  }
}

export const ptySessionFactory: SessionFactory = (o, cb) => new PtySession(o, cb);
