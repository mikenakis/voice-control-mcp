// One interactive `claude --remote-control` process per live job, in a pseudo-terminal (pty.py), so the
// job also shows in the Claude app and on claude.ai/code. Spike findings this relies on (2026-11-15):
// - Remote Control needs an interactive session; messages are typed in as keystrokes.
// - Hooks report progress: UserPromptSubmit (a turn starts, also when typed on the phone) and Stop
//   (a turn ends; carries last_assistant_message). They append JSON lines to an events file we tail.
// [Claude] - PreToolUse is logged the same way for every tool, so that the job runner can tell what the job is doing.
// - A PermissionRequest hook asks the daemon. The normal dialog stays open meanwhile (phone, terminal);
//   if it is answered there first, Claude Code cancels the hook.
// [Claude] - Typed messages wait for the SessionStart hook and are confirmed by UserPromptSubmit (typist.ts).
// [Claude] - A session whose SessionStart hook doesn't fire within START_TIMEOUT_MS is reported (onNoStart), because
// [Claude]   it is waiting on a question in its terminal; the terminal output of each job goes to its screen file.
// - --permission-mode is explicit, so jobs don't depend on the user's default. Jobs run in auto mode,
//   as Alex does; ask rules still reach the PermissionRequest hook there (checked 2026-11-15).

import { type ChildProcess, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { ENTER_INTERVAL_MS, Typist } from './typist.ts';

const PTY = path.join(import.meta.dirname, 'pty.py');
const BIN = path.join(import.meta.dirname, '..', 'bin');
const CLAUDE = [path.join(os.homedir(), '.local/bin/claude')].find((p) => fs.existsSync(p)) ?? 'claude';
/** A PermissionRequest hook waits for Alex; this is only an upper bound (24 h). */
export const PERMISSION_HOOK_TIMEOUT_S = 86400;
/**
 * [Claude] How long Claude Code may take to reach the SessionStart hook.
 * [Claude] It takes about 5 s on Orion; a session that takes longer is almost always waiting on a question in its
 * [Claude] terminal, which nobody sees (j31 on 2026-11-17: the "Adding a new directory" question of Claude Code 2.1.326).
 */
export const START_TIMEOUT_MS = 60_000;
/**
 * [Claude] The size at which a screen file stops growing.
 * [Claude] The TUI repaints its spinner many times a second, so a job that runs for hours would otherwise fill the disk.
 */
export const SCREEN_FILE_MAX_BYTES = 20_000_000;

export interface HookEvent {
  hook_event_name: string;
  session_id?: string;
  prompt?: string;
  last_assistant_message?: string;
  message?: string;
  notification_type?: string;
  tool_name?: string; // [Claude] PreToolUse, PostToolUse
  tool_input?: unknown; // [Claude] PreToolUse, PostToolUse
  tool_response?: unknown; // [Claude] PostToolUse
  error?: string; // [Claude] StopFailure: authentication_failed, rate_limit, server_error and the like
  error_details?: string; // [Claude] StopFailure
}

export interface SessionOptions {
  jobId: string;
  name: string; // Remote Control name, e.g. "j3: fix the login bug"
  cwd: string;
  addDir?: string; // [Claude] passed as permissions.additionalDirectories in --settings (see claudeArgs)
  sessionId: string;
  resume: boolean; // continue an existing Claude Code session
  prompt: string;
  eventsFile: string;
  screenFile: string; // [Claude] everything the terminal shows is appended here, escape codes included
  startTimeoutMs?: number; // [Claude] how long to wait for the SessionStart hook (default START_TIMEOUT_MS)
  permissionHook: string; // shell command for the PermissionRequest hook
  homeGuard?: string; // shell command for the PreToolUse hook that saves home files before edits
  permissions?: PermissionRules; // allow / ask / deny rules for the job (deploy/job-permissions.json)
  appendSystemPrompt: string;
  permissionMode?: string;
}

export interface SessionCallbacks {
  onEvent(e: HookEvent): void;
  onUnreadable(line: string): void; // [Claude] a line of the events file that isn't one JSON object
  onTrustPrompt(): void; // Claude Code asks whether to trust the folder: the bridge doesn't answer that
  onUndelivered(why: string): void; // [Claude] a typed message wasn't taken, or arrived different
  onNoStart(screenTail: string): void; // [Claude] no SessionStart hook within the start timeout
  onExit(code: number | null, screenTail: string): void;
}

/** What the job runner needs from a live session (a fake in tests). */
export interface SessionHandle {
  readonly alive: boolean;
  /** [Claude] The end of the text in the terminal, for error messages. */
  screenTail?(): string;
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
      // [Claude] Log failed turns, because a turn that ends with an API error (e.g. an expired login) fires
      // [Claude] StopFailure instead of Stop, and the job would otherwise look busy forever (j47 and j48 on 2026-11-19).
      StopFailure: log,
      PermissionRequest: [{ matcher: '*', hooks: [{ type: 'command', command: o.permissionHook, timeout: PERMISSION_HOOK_TIMEOUT_S }] }],
      // [Claude] Log every tool call, because the job runner turns tool calls into steps that voice Claude reads out.
      PreToolUse: [
        { matcher: '*', hooks: [{ type: 'command', command: append }] },
        ...(o.homeGuard ? [{ matcher: 'Write|Edit|MultiEdit|NotebookEdit|Bash', hooks: [{ type: 'command', command: o.homeGuard, timeout: 60 }] }] : []),
      ],
      // [Claude] Log the tool calls that start or stop background tasks, because a job finishes only once its
      // [Claude] background tasks have ended, and only the result of the call carries the id of the task it started.
      PostToolUse: [{ matcher: 'Bash|Agent|Task|TaskStop|KillShell', hooks: [{ type: 'command', command: append }] }],
    },
    // [Claude] Give the extra folder through the settings, because since Claude Code 2.1.326 --add-dir asks in the
    // [Claude] terminal whether to trust the folder, and for the home folder the answer holds for one session only.
    // [Claude] Alex chose this on 2026-11-18.
    ...(o.permissions || o.addDir ? { permissions: { ...o.permissions, ...(o.addDir ? { additionalDirectories: [o.addDir] } : {}) } } : {}),
  };
  const args = [
    '--remote-control', o.name,
    '--permission-mode', o.permissionMode ?? 'auto',
    '--settings', JSON.stringify(settings),
    '--append-system-prompt', o.appendSystemPrompt,
  ];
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
  private screenFd?: number;
  private screenBytes: number;
  private startTimer?: NodeJS.Timeout;

  constructor(o: SessionOptions, cb: SessionCallbacks) {
    fs.mkdirSync(path.dirname(o.eventsFile), { recursive: true });
    if (!fs.existsSync(o.eventsFile)) fs.writeFileSync(o.eventsFile, '');
    this.offset = fs.statSync(o.eventsFile).size;
    this.eventsFile = o.eventsFile;
    this.cb = cb;
    this.typist = new Typist((k) => this.key(k), (why) => cb.onUndelivered(why));

    // [Claude] Append to the screen file, because a job that is continued later (--resume) starts a new process.
    fs.mkdirSync(path.dirname(o.screenFile), { recursive: true });
    this.screenFd = fs.openSync(o.screenFile, 'a', 0o600);
    this.screenBytes = fs.fstatSync(this.screenFd).size;
    this.writeScreenFile(`\r\n=== ${new Date().toISOString()} ${o.resume ? 'resumed' : 'started'} ${o.name} ===\r\n`);

    // [Claude] Tell the job its id and put bin/ first on its PATH, so that the bridge-progress command in its shell
    // [Claude] reaches the daemon and names the job.
    const env = { ...jobEnv(process.env), BRIDGE_JOB: o.jobId, PATH: `${BIN}:${process.env.PATH ?? ''}` };
    this.proc = spawn('python3', ['-I', PTY, CLAUDE, ...claudeArgs(o)], { cwd: o.cwd, env, stdio: ['pipe', 'pipe', 'pipe'] });
    this.startTimer = setTimeout(() => {
      this.startTimer = undefined;
      if (!this.exited) cb.onNoStart(this.screenText().slice(-1500));
    }, o.startTimeoutMs ?? START_TIMEOUT_MS);
    const keep = (d: Buffer) => {
      this.writeScreenFile(d);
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
      clearTimeout(this.startTimer);
      this.stopTyping();
      this.poll();
      this.writeScreenFile(`\r\n=== ${new Date().toISOString()} exited (code ${code}) ===\r\n`);
      fs.closeSync(this.screenFd!);
      // [Claude] Forget the closed file, because output still buffered in the pipe can arrive after 'exit'.
      this.screenFd = undefined;
      cb.onExit(code, this.screenText().slice(-600));
    });
  }

  get alive() {
    return !this.exited;
  }

  private writeScreenFile(data: Buffer | string) {
    if (this.screenFd === undefined || this.screenBytes >= SCREEN_FILE_MAX_BYTES) return;
    const bytes = typeof data === 'string' ? Buffer.from(data) : data;
    fs.writeSync(this.screenFd, bytes);
    this.screenBytes += bytes.length;
    if (this.screenBytes >= SCREEN_FILE_MAX_BYTES) fs.writeSync(this.screenFd, `\r\n=== screen file full (${SCREEN_FILE_MAX_BYTES} bytes): nothing more is written ===\r\n`);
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
        if (typeof e?.hook_event_name !== 'string') throw new Error('no hook_event_name');
      } catch {
        this.cb.onUnreadable(line);
        continue;
      }
      if (e.hook_event_name === 'SessionStart') {
        clearTimeout(this.startTimer);
        this.startTimer = undefined;
        this.typist.sessionStarted();
      }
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

  screenTail(): string {
    return this.screenText().slice(-600);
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
