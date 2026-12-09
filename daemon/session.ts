// [Claude] One interactive `claude` process per live job, in a pseudo-terminal (pty.py).
// [Claude] With `remoteControl` in the configuration, it runs with --remote-control, so the job also shows in the
// [Claude] Claude app and on claude.ai/code. Spike findings this relies on (2026-11-15):
// - Remote Control needs an interactive session; messages are typed in as keystrokes.
// - Hooks report progress: UserPromptSubmit (a turn starts, also when typed on the phone) and Stop
//   (a turn ends; carries last_assistant_message). They append JSON lines to an events file we tail.
// [Claude] - PreToolUse is logged the same way for every tool, so that the job runner can tell what the job is doing.
// - A PermissionRequest hook asks the daemon. The normal dialog stays open meanwhile (phone, terminal);
//   if it is answered there first, Claude Code cancels the hook.
// [Claude] - Typed messages wait for the SessionStart hook and are confirmed by UserPromptSubmit (typist.ts).
// [Claude] - A session whose SessionStart hook doesn't fire within START_TIMEOUT_MS is reported (onNoStart), because
// [Claude]   it is waiting on a question in its terminal; the terminal output of each job goes to its screen file.
// - --permission-mode is explicit, so jobs don't depend on the user's default.
// [Claude]   Jobs run in auto mode; ask rules still reach the PermissionRequest hook there (checked 2026-11-15).
// [Claude]   deploy/job-permissions.json has no ask rules, so the hook sees only questions that
// [Claude]   Claude Code raises on its own.
// [Claude]   On a machine with `skipPermissions` in the configuration, jobs run with --dangerously-skip-permissions
// [Claude]   instead of --permission-mode.
// [Claude] - On Windows, the pseudo-terminal is ConPTY through node-pty, because pty.py uses Python modules
// [Claude]   that exist only on Unix; the hooks run as programs with arguments (exec form), without a shell.
// [Claude] Running `claude --remote-control` in a pseudo-terminal with hooks that append to an events file is the
// [Claude] approach of GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts; the pieces of code taken
// [Claude] from that file are marked where they appear (see THIRD-PARTY-NOTICES.md).

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { findClaude } from './claude-path.ts';
import { CLEAR_INPUT, ENTER_INTERVAL_MS, Typist } from './typist.ts';

const PTY = path.join(import.meta.dirname, 'pty.py');
const APPEND_EVENT = path.join(import.meta.dirname, 'append-event.ts');
const BIN = path.join(import.meta.dirname, '..', 'bin');
const CLAUDE = findClaude();
/** [Claude] A PermissionRequest hook waits for the user; this is only an upper bound (24 h). */
export const PERMISSION_HOOK_TIMEOUT_S = 86400;
/**
 * [Claude] How long Claude Code may take to reach the SessionStart hook.
 * [Claude] It takes about 5 s on a slow machine; a session that takes longer is almost always waiting on a question in
 * [Claude] its terminal, which nobody sees (j31 on 2026-11-17: the "Adding a new directory" question of Claude Code
 * [Claude] 2.1.326).
 */
export const START_TIMEOUT_MS = 60_000;
/**
 * [Claude] The size at which a screen file stops growing.
 * [Claude] The TUI repaints its spinner many times a second, so a job that runs for hours would otherwise fill the
 * [Claude] disk.
 */
export const SCREEN_FILE_MAX_BYTES = 20_000_000;
/** [Claude] The size of the terminal: roomy, so that the TUI does not wrap everything. */
const COLUMNS = 160;
const ROWS = 50;
/** [Claude] The Up arrow key, which moves the queued messages of Claude Code into its input box. */
const UP = '\x1b[A';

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
  transcript_path?: string; // [Claude] every hook event: the transcript of the session (a JSON Lines file)
}

/**
 * [Claude] Represents the command of a hook: a shell command line, or a program with its arguments, which Claude Code
 * [Claude] starts without a shell (the exec form of a hook).
 */
export type HookCommand = string | { command: string; args: string[] };

export interface SessionOptions {
  jobId: string;
  name: string; // [Claude] the name of the session (and its Remote Control name), e.g. "j3: fix the login bug"
  remoteControl?: boolean; // [Claude] run with --remote-control, so that the job shows in the Claude app
  cwd: string;
  addDir?: string; // [Claude] passed as permissions.additionalDirectories in --settings (see claudeArgs)
  sessionId: string;
  resume: boolean; // continue an existing Claude Code session
  prompt: string;
  eventsFile: string;
  screenFile: string; // [Claude] everything the terminal shows is appended here, escape codes included
  startTimeoutMs?: number; // [Claude] how long to wait for the SessionStart hook (default START_TIMEOUT_MS)
  permissionHook: HookCommand; // [Claude] the PermissionRequest hook
  homeGuard?: HookCommand; // [Claude] the PreToolUse hook that saves home files before edits
  permissions?: PermissionRules; // allow / ask / deny rules for the job (deploy/job-permissions.json)
  appendSystemPrompt: string;
  permissionMode?: string;
  skipPermissions?: boolean; // [Claude] run with --dangerously-skip-permissions instead of --permission-mode
}

export interface SessionCallbacks {
  onEvent(e: HookEvent): void;
  onUnreadable(line: string): void; // [Claude] a line of the events file that isn't one JSON object
  onTrustPrompt(): void; // Claude Code asks whether to trust the folder: Voice Control MCP doesn't answer that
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
  /** [Claude] Interrupts the turn; with `dropQueued`, the messages queued in Claude Code are dropped instead of run. */
  interrupt(dropQueued?: boolean): void;
  close(): void;
}

export type SessionFactory = (opts: SessionOptions, cb: SessionCallbacks) => SessionHandle;

export interface PermissionRules {
  allow: string[];
  ask: string[];
  deny: string[];
}

const shq = (s: string) => `'${s.replace(/'/g, `'\\''`)}'`;

/** [Claude] Returns the hook entry that runs `h`, with the extra fields (such as a timeout). */
function hook(h: HookCommand, extra: Record<string, unknown> = {}): Record<string, unknown> {
  return typeof h === 'string' ? { type: 'command', command: h, ...extra } : { type: 'command', command: h.command, args: h.args, ...extra };
}

/**
 * [Claude] Returns the hook that appends the hook input to the events file of the job: a shell command on Linux, and
 * [Claude] append-event.ts on Windows, where the shell that Claude Code picks is not known.
 */
// [Claude] The shell command is from GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts, `cliArgs`.
export function eventHook(eventsFile: string, platform = process.platform): HookCommand {
  if (platform === 'win32') return { command: process.execPath, args: [APPEND_EVENT, eventsFile] };
  return `cat >> ${shq(eventsFile)}; echo >> ${shq(eventsFile)}`;
}

/** [Claude] Returns the settings that a session gets through --settings: the hooks, the permission rules, the extra
/** [Claude] folder. */
export function claudeSettings(o: SessionOptions, platform = process.platform): Record<string, unknown> {
  const log = [{ hooks: [hook(eventHook(o.eventsFile, platform))] }];
  return {
    hooks: {
      SessionStart: log,
      UserPromptSubmit: log,
      Notification: log,
      Stop: log,
      // [Claude] Log failed turns, because a turn that ends with an API error (e.g. an expired login) fires
      // [Claude] StopFailure instead of Stop, and the job would otherwise look busy forever (j47 and j48 on
      // [Claude] 2026-11-19).
      StopFailure: log,
      PermissionRequest: [{ matcher: '*', hooks: [hook(o.permissionHook, { timeout: PERMISSION_HOOK_TIMEOUT_S })] }],
      // [Claude] Log every tool call, because the job runner turns tool calls into steps that voice Claude reads out.
      PreToolUse: [
        { matcher: '*', hooks: log[0].hooks },
        // [Claude] Guard the PowerShell tool too on Windows, because jobs there can change files with it as well.
        ...(o.homeGuard ? [{ matcher: `Write|Edit|MultiEdit|NotebookEdit|Bash${platform === 'win32' ? '|PowerShell' : ''}`, hooks: [hook(o.homeGuard, { timeout: 60 })] }] : []),
      ],
      // [Claude] Log the tool calls that start or stop background tasks, because a job finishes only once its
      // [Claude] background tasks have ended, and only the result of the call carries the id of the task it started.
      PostToolUse: [{ matcher: 'Bash|Agent|Task|TaskStop|KillShell', hooks: log[0].hooks }],
    },
    // [Claude] Give the extra folder through the settings, because since Claude Code 2.1.326 --add-dir asks in the
    // [Claude] terminal whether to trust the folder, and for the home folder the answer holds for one session only.
    ...(o.permissions || o.addDir ? { permissions: { ...o.permissions, ...(o.addDir ? { additionalDirectories: [o.addDir] } : {}) } } : {}),
    // [Claude] Skip the warning that --dangerously-skip-permissions shows at start, because the warning waits for an
    // [Claude] answer in the terminal, which nobody gives, so the job would never start (checked with 2.1.340).
    ...(o.skipPermissions ? { skipDangerousModePermissionPrompt: true } : {}),
  };
}

/**
 * The claude command line for a session. Pure, so tests can check it.
 * [Claude] With `settingsFile`, --settings names that file, which the caller writes, instead of carrying the settings.
 */
export function claudeArgs(o: SessionOptions, platform = process.platform, settingsFile?: string): string[] {
  const args = [
    o.remoteControl ? '--remote-control' : '--name', o.name,
    ...(o.skipPermissions ? ['--dangerously-skip-permissions'] : ['--permission-mode', o.permissionMode ?? 'auto']),
    '--settings', settingsFile ?? JSON.stringify(claudeSettings(o, platform)),
    '--append-system-prompt', o.appendSystemPrompt,
  ];
  args.push(o.resume ? '--resume' : '--session-id', o.sessionId);
  if (o.prompt) args.push('--', o.prompt.replace(/\r?\n/g, ' '));
  return args;
}

/** The environment for a job: without the markers of a Claude Code session the daemon may run under. */
// [Claude] The filter of the variables is from GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts,
// [Claude] `CliProcess` constructor.
export function jobEnv(base: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { ...base, TERM: 'xterm-256color' };
  for (const k of Object.keys(env)) if (/^CLAUDE(CODE$|_CODE_|_AGENT_SDK|_PID$|_EFFORT$|_PREVIEW)/.test(k)) delete env[k];
  return env;
}

/**
 * [Claude] Returns `env` with `dir` first on its PATH.
 * [Claude] The variable keeps the name it has, because on Windows it is usually "Path", and a second variable named
 * [Claude] "PATH" next to it would leave it to chance which of the two the job sees.
 */
export function withPathFirst(env: NodeJS.ProcessEnv, dir: string, delimiter = path.delimiter): NodeJS.ProcessEnv {
  const key = Object.keys(env).find((k) => k.toUpperCase() === 'PATH') ?? 'PATH';
  return { ...env, [key]: `${dir}${delimiter}${env[key] ?? ''}` };
}

/** Terminal output as plain text: escape codes and whitespace removed (the TUI positions words with escapes). */
// [Claude] The patterns of the escape codes are from GoldenGuts/voice-bridge-claude-code-oss (MIT),
// [Claude] bridge/agent/cli.ts, `CliProcess.screenText`.
export function flatText(screen: string): string {
  return screen
    .replace(/\x1b\][^\x07]*\x07/g, '')
    .replace(/\x1b\[[0-9;?<>=]*[ -\/]*[@-~]/g, '')
    .replace(/\s/g, '');
}

/** [Claude] Represents a program running in a pseudo-terminal: what goes in as keystrokes and what comes out. */
export interface Terminal {
  write(data: string): void;
  onData(cb: (data: Buffer | string) => void): void;
  onExit(cb: (code: number | null) => void): void;
  kill(): void;
}

/** [Claude] Starts a program in a pseudo-terminal through pty.py (Linux). */
export function pythonTerminal(file: string, args: string[], cwd: string, env: NodeJS.ProcessEnv): Terminal {
  const proc = spawn('python3', ['-I', PTY, file, ...args], { cwd, env, stdio: ['pipe', 'pipe', 'pipe'] });
  const dataCallbacks: ((data: Buffer | string) => void)[] = [];
  const exitCallbacks: ((code: number | null) => void)[] = [];
  let exited = false;
  const exit = (code: number | null) => {
    if (exited) return;
    exited = true;
    for (const cb of exitCallbacks) cb(code);
  };
  // [Claude] Report a failed start as output followed by an exit, so that only the job of this terminal fails.
  // [Claude] Without an 'error' listener, Node throws the error and the whole daemon exits.
  // [Claude] Node may or may not emit 'exit' after 'error', so `exit` reports the exit only once.
  // [Claude] PEARL: When the working folder does not exist, Node reports `spawn python3 ENOENT`, as if python3 were
  // [Claude] missing, so the message names the folder instead.
  proc.on('error', (e) => {
    const reason = fs.existsSync(cwd) ? e.message : `the working folder ${cwd} does not exist`;
    for (const cb of dataCallbacks) cb(`\r\nCould not start ${file}: ${reason}\r\n`);
    exit(null);
  });
  proc.on('exit', (code) => exit(code));
  return {
    write: (data) => {
      if (!exited) proc.stdin.write(data);
    },
    onData: (cb) => {
      dataCallbacks.push(cb);
      proc.stdout.on('data', cb);
      proc.stderr.on('data', cb);
    },
    onExit: (cb) => void exitCallbacks.push(cb),
    kill: () => void proc.kill('SIGTERM'),
  };
}

/** [Claude] Is the part of node-pty that Voice Control MCP uses; node-pty is installed only where it is needed
/** [Claude] (Windows). */
interface NodePty {
  spawn(file: string, args: string[], o: { name: string; cols: number; rows: number; cwd: string; env: NodeJS.ProcessEnv }): {
    write(data: string): void;
    onData(cb: (data: string) => void): void;
    onExit(cb: (e: { exitCode: number; signal?: number }) => void): void;
    kill(): void;
  };
}

/** [Claude] Starts a program in a pseudo-terminal through node-pty, which uses ConPTY (Windows). */
export function conptyTerminal(file: string, args: string[], cwd: string, env: NodeJS.ProcessEnv): Terminal {
  let pty: NodePty;
  try {
    pty = createRequire(import.meta.url)('node-pty') as NodePty;
  } catch (e) {
    throw new Error(`node-pty can't be loaded, so no job can start (${(e as Error).message}). Run npm install in the folder of Voice Control MCP.`);
  }
  const p = pty.spawn(file, args, { name: 'xterm-256color', cols: COLUMNS, rows: ROWS, cwd, env });
  // [Claude] Kill the terminal once its program has exited.
  // PEARL: [Claude] node-pty 1.1.0 reads the output of ConPTY on a worker thread, and stops that thread only in kill(),
  // [Claude] not when the program exits by itself, so every session that ends with /exit would leave a thread behind,
  // [Claude] and a test process would never end.
  p.onExit(() => {
    try {
      p.kill();
    } catch {
      // [Claude] already gone
    }
  });
  return {
    write: (data) => p.write(data),
    onData: (cb) => void p.onData(cb),
    onExit: (cb) => void p.onExit((e) => cb(e.exitCode)),
    // [Claude] Call kill without a signal, because node-pty refuses signals on Windows.
    kill: () => p.kill(),
  };
}

export type TerminalFactory = (file: string, args: string[], cwd: string, env: NodeJS.ProcessEnv) => Terminal;

export const platformTerminal: TerminalFactory = process.platform === 'win32' ? conptyTerminal : pythonTerminal;

export class PtySession implements SessionHandle {
  private term: Terminal;
  private screen = '';
  private offset = 0;
  private timer: NodeJS.Timeout;
  private trustSeen = false;
  private started = false; // [Claude] whether the SessionStart hook has fired
  private exited = false;
  private closing = false;
  private typist: Typist;
  private typing?: NodeJS.Timeout;
  private eventsFile: string;
  private cb: SessionCallbacks;
  private screenFd?: number;
  private screenBytes: number;
  private startTimer?: NodeJS.Timeout;

  constructor(o: SessionOptions, cb: SessionCallbacks, terminal: TerminalFactory = platformTerminal, claude = CLAUDE, platform = process.platform) {
    // [Claude] Start reading the events file at its end: from GoldenGuts/voice-bridge-claude-code-oss (MIT),
    // [Claude] bridge/agent/cli.ts, `CliProcess` constructor.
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

    // [Claude] Hand the settings over in a file on Windows, because the permission rules make them about 10 kB of JSON,
    // [Claude] whose quotes the Windows command line doubles in length, and a Windows command line holds at most
    // [Claude] 32,767 characters.
    let settingsFile: string | undefined;
    if (platform === 'win32') {
      settingsFile = o.eventsFile.replace(/\.jsonl$/, '') + '.settings.json';
      fs.writeFileSync(settingsFile, JSON.stringify(claudeSettings(o, platform), null, 2), { mode: 0o600 });
    }

    // [Claude] Tell the job its id and put bin/ first on its PATH, so that the voice-control-progress command in its
    // [Claude] shell reaches the daemon and names the job.
    const env = withPathFirst({ ...jobEnv(process.env), VOICE_CONTROL_JOB: o.jobId }, BIN);
    this.term = terminal(claude, claudeArgs(o, platform, settingsFile), o.cwd, env);
    this.startTimer = setTimeout(() => {
      this.startTimer = undefined;
      if (!this.exited) cb.onNoStart(this.screenText().slice(-1500));
    }, o.startTimeoutMs ?? START_TIMEOUT_MS);
    this.term.onData((d) => {
      this.writeScreenFile(d);
      this.screen = (this.screen + d.toString()).slice(-20000);
      // [Claude] Take the words "trust this folder" for the question whether to trust the folder only until the
      // [Claude] SessionStart hook fires.
      // [Claude] Claude Code asks that question before it runs any hook, so the words seen later come from the work of
      // [Claude] the job, such as code shown in a tool result, or a resumed conversation that Claude Code shows again
      // [Claude] (j268 and j269 on 2026-12-09).
      // [Claude] Read the events file before deciding, because Claude Code shows a resumed conversation about 0.3 s
      // [Claude] after the hook fires, sooner than the next poll.
      if (!this.trustSeen && !this.started && /trustthisfolder/i.test(flatText(this.screen))) {
        this.poll();
        if (!this.started) {
          this.trustSeen = true;
          cb.onTrustPrompt();
        }
      }
    });
    this.timer = setInterval(() => this.poll(), 300);
    this.term.onExit((code) => {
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

  /**
   * [Claude] Whether the session still takes messages: false as soon as close() is called, because a message typed
   * [Claude] into a session that is exiting is lost, and the turn fails when /exit takes effect (m6 on 2026-11-29).
   */
  get alive() {
    return !this.exited && !this.closing;
  }

  private writeScreenFile(data: Buffer | string) {
    if (this.screenFd === undefined || this.screenBytes >= SCREEN_FILE_MAX_BYTES) return;
    const bytes = typeof data === 'string' ? Buffer.from(data) : data;
    fs.writeSync(this.screenFd, bytes);
    this.screenBytes += bytes.length;
    if (this.screenBytes >= SCREEN_FILE_MAX_BYTES) fs.writeSync(this.screenFd, `\r\n=== screen file full (${SCREEN_FILE_MAX_BYTES} bytes): nothing more is written ===\r\n`);
  }

  // [Claude] Adapted from GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts, `CliProcess.poll`.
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
        this.started = true;
        clearTimeout(this.startTimer);
        this.startTimer = undefined;
        this.typist.sessionStarted();
      }
      this.cb.onEvent(e);
      if (e.hook_event_name === 'UserPromptSubmit') this.typist.submitted(e.prompt);
    }
  }

  /** The terminal's text, escape codes removed, lines kept (for error messages). */
  // [Claude] From GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts, `CliProcess.screenText`.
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
    if (!this.exited) this.term.write(k);
  }

  /** [Claude] Types a message and presses Enter until Claude Code takes it (typist.ts). */
  type(text: string) {
    if (!this.alive) return;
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

  /**
   * Esc, like in the terminal: interrupts the turn; the session stays open.
   * [Claude] With `dropQueued`, Up and then Ctrl+C instead, because Esc makes Claude Code run its queued messages as
   * [Claude] the next turn right away, while Up moves them into the input box and Ctrl+C then interrupts the turn and
   * [Claude] leaves them there (Claude Code 2.1.339 on 2026-12-08).
   * [Claude] The typist empties the input box before the next message.
   */
  interrupt(dropQueued = false) {
    this.stopTyping();
    if (dropQueued) {
      this.key(UP);
      // [Claude] Press Ctrl+C separately, because the TUI takes keys that arrive together as part of a paste.
      setTimeout(() => this.key(CLEAR_INPUT), ENTER_INTERVAL_MS);
    } else this.key('\x1b');
    this.typist.interrupted();
  }

  /** [Claude] Ends the session: /exit, then kills it if it is still there after 5 s (SIGTERM on Linux). */
  close() {
    if (!this.alive) return;
    this.closing = true;
    this.stopTyping();
    // [Claude] Press Enter separately, because the TUI takes an Enter that arrives with the text as a pasted newline.
    this.key('/exit');
    setTimeout(() => this.key('\r'), 300);
    setTimeout(() => {
      if (!this.exited) this.term.kill();
    }, 5000).unref();
  }
}

export const ptySessionFactory: SessionFactory = (o, cb) => new PtySession(o, cb);
