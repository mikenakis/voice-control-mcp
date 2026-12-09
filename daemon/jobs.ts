// Jobs: one Claude Code session each, one working at a time. Starting a job closes the previous
// job's live session; continuing a job types into its live session, or resumes it (--resume) when its
// process is gone.
// [Claude] Only the latest job is kept: starting a job deletes every other job, because voice Claude speaks only of
// [Claude] the current work of a machine, never of jobs.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { VoiceControlError } from './errors.ts';
import { prepareWorkplace, realPath, resolveFolder } from './folders.ts';
import { START_TIMEOUT_MS, type HookCommand, type HookEvent, type PermissionRules, type SessionFactory, type SessionHandle } from './session.ts';
import { MACHINE, MACHINE_NAME, MACHINE_SUBJECT } from './machine.ts';
import { capital, config, user } from '../shared/config.ts';
import type { Notifier } from './notify.ts';
import type { Job, ProgressStep, Store } from './store.ts';

export type Decision = { behavior: 'allow' } | { behavior: 'deny'; message: string };

export interface PermissionWait {
  decision: Promise<Decision>;
  /** The hook went away (answered on the phone or at the terminal, or the turn was interrupted). */
  cancel(): void;
}

export interface RunnerOptions {
  store: Store;
  factory: SessionFactory;
  home: string;
  eventsDir: string;
  /** [Claude] Where each job's terminal output is kept, one file per job (`<id>.log`). */
  screensDir: string;
  /** Where jobs outside repositories start (default ~/jobs; trusted once in Claude Code). */
  jobsDir?: string;
  /** [Claude] The command a job's PermissionRequest hook runs. */
  permissionHook(jobId: string): HookCommand;
  /** [Claude] The command a job's PreToolUse hook runs to save untracked home files before edits. */
  homeGuard?(jobId: string): HookCommand;
  /** The job's allow / ask / deny rules, read at each start (throws if they can't be read: no job without them). */
  permissions?(): PermissionRules;
  /** Whether Claude Code saved a transcript for a session id (only then can it be resumed). */
  hasTranscript?(sessionId: string): boolean;
  /**
   * Keep a warm session: while no job is busy, one Claude Code session is started in advance for the
   * next home-folder job (the voice default), so that job skips Claude Code's start-up (about 5 s on
   * a slow machine). Started only when idle, after warmDelayMs, so it never competes with a running job.
   */
  warm?: boolean;
  warmDelayMs?: number;
  /** [Claude] Sends a push notification to the user: a job finished, failed, needs the user, or looks stuck. */
  notify?: Notifier;
  /** [Claude] How long a working job may go without activity before it looks stuck (default STUCK_AFTER_MS). */
  stuckAfterMs?: number;
  /** [Claude] How often working jobs are checked for being stuck (default STUCK_CHECK_MS). */
  stuckCheckMs?: number;
}

/** [Claude] How long a working job may go without activity before the user is told that it looks stuck. */
export const STUCK_AFTER_MS = 10 * 60_000;
export const STUCK_CHECK_MS = 60_000;

const BUSY = new Set(['working', 'permission']);
/** [Claude] The longest progress note kept, because voice Claude reads it aloud. */
export const PROGRESS_NOTE_MAX_LENGTH = 200;
/** [Claude] How many voice-control-progress notes of a turn are kept; older ones are dropped, so the job file stays
/** [Claude] small. */
export const NOTES_KEPT = 20;
/** [Claude] Returns what Claude Code hears when the user answers no. */
const no = () => `${capital(user())} said no.`;
/**
 * [Claude] The types of Notification hook events that Voice Control MCP understands; any other type fails the turn.
 * [Claude] Prompts for permission reach Voice Control MCP through the PermissionRequest hook, and idle_prompt is
 * [Claude] handled in onEvent; the rest report things that need nothing from Voice Control MCP.
 */
const KNOWN_NOTIFICATIONS = new Set(['permission_prompt', 'idle_prompt', 'auth_success', 'agent_completed', 'push_notification']);

/** [Claude] The longest command passed to voice Claude in a step, so that a long script does not swamp the status. */
export const COMMAND_STEP_MAX_LENGTH = 1000;

const oneLine = (v: unknown) => (typeof v === 'string' ? v.replace(/\s+/g, ' ').trim() : '');

/**
 * [Claude] A step for voice Claude derived from a tool call (a PreToolUse hook event), or undefined for a tool not
 * [Claude] worth mentioning.
 * [Claude] The command line of Bash is replaced by the one-line description that Claude Code writes for a command.
 * [Claude] When Claude Code writes no description, the command is passed with an instruction right next to it, because
 * [Claude] a command read aloud is gibberish, while voice Claude can turn it into a short summary.
 */
export function autoStepFrom(tool: string, input: unknown): string | undefined {
  const i = (input ?? {}) as Record<string, unknown>;
  const command = oneLine(i.command);
  if (tool === 'Bash' && !oneLine(i.description) && command) {
    return (
      'a command with no description (do not read the command aloud; say in a few plain words what it does, such as ' +
      '"pushing the commits" or "committing the README", or if you cannot, say "running" and the name of its ' +
      `program, such as "running git"): ${command.slice(0, COMMAND_STEP_MAX_LENGTH)}`
    );
  }
  return plainStepFrom(tool, i)?.slice(0, PROGRESS_NOTE_MAX_LENGTH);
}

/** [Claude] A step that names only a file name, never a path, because it is read aloud. */
function plainStepFrom(tool: string, i: Record<string, unknown>): string | undefined {
  const text = oneLine;
  const file = (v: unknown) => path.basename(text(v));
  switch (tool) {
    case 'Bash':
      return text(i.description) || 'running a command';
    case 'Read':
      return i.file_path ? `reading ${file(i.file_path)}` : undefined;
    case 'Write':
      return i.file_path ? `writing ${file(i.file_path)}` : undefined;
    case 'Edit':
    case 'MultiEdit':
    case 'NotebookEdit':
      return i.file_path || i.notebook_path ? `editing ${file(i.file_path ?? i.notebook_path)}` : undefined;
    case 'Grep':
    case 'Glob':
      return 'searching the files';
    case 'WebFetch':
      return 'reading a web page';
    case 'WebSearch':
      return 'searching the web';
    case 'Task':
    case 'Agent':
      return text(i.description) ? `a subagent: ${text(i.description)}` : 'starting a subagent';
    case 'TodoWrite': {
      // [Claude] Use the item in progress, because Claude Code marks exactly one item of its to-do list in progress
      // [Claude] and gives it a present-tense form ("Writing the tests") meant for showing while it works.
      const todos = Array.isArray(i.todos) ? (i.todos as Record<string, unknown>[]) : [];
      const current = todos.find((t) => t.status === 'in_progress');
      return current ? text(current.activeForm) || text(current.content) || undefined : undefined;
    }
    default:
      return undefined;
  }
}

/** [Claude] The latest step of a job, of either kind, if the current turn has one. */
export function latestStep(job: Job): ProgressStep | undefined {
  const note = job.notes?.at(-1);
  const auto = job.autoStep;
  if (!note || !auto) return note ?? auto;
  return note.n > auto.n ? note : auto;
}

export function hasTranscript(sessionId: string, projectsDir = path.join(os.homedir(), '.claude/projects')): boolean {
  try {
    return fs.readdirSync(projectsDir).some((d) => fs.existsSync(path.join(projectsDir, d, `${sessionId}.jsonl`)));
  } catch {
    return false;
  }
}

/** [Claude] What the user hears for a permission question: the action and its full target. */
export function summarize(tool: string, input: unknown): string {
  const i = (input ?? {}) as Record<string, unknown>;
  const s = (v: unknown) => String(v).replace(/\s+/g, ' ').slice(0, 300);
  if (tool === 'Bash' && i.command) return `run the command: ${s(i.command)}`;
  if (tool === 'Write' && i.file_path) return `create or overwrite ${s(i.file_path)}`;
  if ((tool === 'Edit' || tool === 'MultiEdit' || tool === 'NotebookEdit') && (i.file_path || i.notebook_path)) {
    return `edit ${s(i.file_path ?? i.notebook_path)}`;
  }
  if (tool === 'WebFetch' && i.url) return `fetch ${s(i.url)}`;
  return `use ${tool}: ${s(JSON.stringify(input))}`;
}

/** The last non-empty line of a reply, when it starts with QUESTION: (the convention the job is told). */
export function questionIn(reply: string): string | undefined {
  const last = reply.trim().split('\n').filter((l) => l.trim()).pop() ?? '';
  const m = last.match(/^\W*QUESTION:[\s*_]*(.+)$/i);
  return m ? m[1].trim() : undefined;
}

/**
 * [Claude] Tells whether a progress note seems to ask the user for something: it ends with a question mark, says
 * [Claude] "please", or addresses the user by name ("Alex, ...").
 */
export function looksLikeRequest(note: string): boolean {
  const name = user().replace(/[.*+?^${}()|[\]\\]/g, '\\$&').replace(/\s+/g, '\\s+');
  return /\?\W*$/.test(note) || /\bplease\b/i.test(note) || new RegExp(`^\\W*${name}\\s*[,:!]`, 'i').test(note);
}

/**
 * [Claude] Returns the id of the background task that a tool call started (PostToolUse), if it started one: a command
 * [Claude] run in the background, or a subagent run in the background.
 */
export function backgroundTaskStarted(e: HookEvent): string | undefined {
  if (e.hook_event_name !== 'PostToolUse' || !e.tool_response || typeof e.tool_response !== 'object') return undefined;
  const r = e.tool_response as { backgroundTaskId?: unknown; isAsync?: unknown; agentId?: unknown };
  if (typeof r.backgroundTaskId === 'string') return r.backgroundTaskId;
  if (r.isAsync === true && typeof r.agentId === 'string') return r.agentId;
  return undefined;
}

/**
 * [Claude] Returns the id of the background task that ended, if the event reports one.
 * [Claude] Claude Code reports a task that ends by itself with a prompt of its own, a task-notification; a task stopped
 * [Claude] with TaskStop (KillShell before) gets no task-notification (checked with Claude Code 2.1.328 on 2026-11-19),
 * [Claude] so the call of TaskStop is taken as its end.
 * [Claude] Claude Code reports a subagent run in the background that ends with a prompt of its own that hands back the
 * [Claude] report of the subagent, an agent-message, and puts its task-notification into the result of a tool call,
 * [Claude] which no hook event shows (j128, Claude Code 2.1.332 on 2026-11-26).
 */
export function backgroundTaskEnded(e: HookEvent): string | undefined {
  if (e.hook_event_name === 'UserPromptSubmit') {
    const prompt = String(e.prompt ?? '');
    return (/^\s*<task-notification>[\s\S]*?<task-id>([^<]+)<\/task-id>/.exec(prompt) ?? /^\s*<agent-message from="([^"]+)">/.exec(prompt))?.[1].trim();
  }
  if (e.hook_event_name !== 'PostToolUse' || (e.tool_name !== 'TaskStop' && e.tool_name !== 'KillShell')) return undefined;
  const i = (e.tool_input ?? {}) as { task_id?: unknown; shell_id?: unknown };
  const id = i.task_id ?? i.shell_id;
  return typeof id === 'string' ? id : undefined;
}

/**
 * [Claude] Returns the messages of `queued` that the turn ending with `lastAssistantMessage` has not answered, judging
 * [Claude] by `transcript`, the transcript of the session (JSON Lines).
 * [Claude] Claude Code hands a queued message to the running turn after a tool call, which writes a queued_command
 * [Claude] attachment into the transcript, or runs it as a turn of its own after the running turn ends, which writes a
 * [Claude] user entry after the last reply of that turn; no hook event tells the two apart (Claude Code 2.1.339 on
 * [Claude] 2026-12-08).
 * [Claude] So a message counts as answered when the transcript takes it in before the last reply of the turn, after the
 * [Claude] enqueue entry of the message, which keeps an earlier prompt with the same words from counting.
 */
export function unansweredQueued(transcript: string, lastAssistantMessage: string, queued: string[]): string[] {
  type Entry = { type?: string; operation?: string; content?: unknown; message?: { content?: unknown }; attachment?: { type?: string; prompt?: unknown } };
  const entries: Entry[] = [];
  for (const line of transcript.split('\n')) {
    try {
      if (line.trim()) entries.push(JSON.parse(line) as Entry);
    } catch {
      // [Claude] Skip a line that is cut off, because Claude Code may be writing it right now.
    }
  }
  const textOf = (c: unknown): string =>
    typeof c === 'string' ? c : Array.isArray(c) ? c.map((b: { type?: string; text?: unknown }) => (b?.type === 'text' ? String(b.text ?? '') : '')).join('') : '';
  const replies = entries.map((e, i) => (e.type === 'assistant' ? i : -1)).filter((i) => i >= 0);
  const last = lastAssistantMessage.trim();
  const end = replies.findLast((i) => textOf(entries[i].message?.content).trim() === last) ?? replies.at(-1) ?? entries.length;
  return queued.filter((text) => {
    const enqueued = entries.findLastIndex((e, i) => i < end && e.type === 'queue-operation' && e.operation === 'enqueue' && e.content === text);
    return !entries.slice(enqueued + 1, end).some((e) =>
      e.type === 'attachment' && e.attachment?.type === 'queued_command'
        ? String(e.attachment.prompt ?? '').includes(text)
        : e.type === 'user' && textOf(e.message?.content).includes(text));
  });
}

/** [Claude] What the user hears when Claude Code ends a turn with an API error (a StopFailure hook event). */
export function failureReason(e: HookEvent): string {
  const details = [e.error_details, e.last_assistant_message].map((s) => String(s ?? '').replace(/\s+/g, ' ').trim()).filter(Boolean).join(' ').slice(0, 300);
  const said = details ? ` It said: ${details}` : '';
  switch (e.error) {
    case 'authentication_failed':
    case 'oauth_org_not_allowed':
      return `Claude Code on ${MACHINE_NAME} is not logged in. Run claude in a terminal on ${MACHINE_NAME} and sign in with /login, then send the message again.${said}`;
    case 'rate_limit':
      return `Claude Code hit its usage limit. Send the message again when the limit resets.${said}`;
    case 'overloaded':
    case 'server_error':
      return `The Claude service had an error. Send the message again in a while.${said}`;
    default:
      return `Claude Code couldn't run the turn (${e.error ?? 'unknown error'}). Send the message again.${said}`;
  }
}

export function systemPrompt(job: Job): string {
  const folder = job.addDir ?? job.cwd;
  const where = job.addDir ? `${folder} (you start in ${job.cwd}, a scratch folder for jobs; work in ${folder}, and cd there before running commands)` : folder;
  const git = job.repo
    ? `It is in the git repository ${job.repo}${job.branch ? `, on branch ${job.branch}` : ''}. You work directly there, on the current branch: git is how ${user()} undoes a job, so leave your changes visible to git. Don't rewrite history, switch branches, stash, or discard changes you didn't make.`
    : `It is not in a git repository, so your changes there can't be undone: be careful with deletes and overwrites.`;
  const u = user();
  const U = capital(u);
  return [
    `You are run by Voice Control MCP for ${u}, who talks to you by voice from a phone.`,
    `${U} hears your replies read aloud and doesn't want to hear about jobs: never mention jobs, job names or job numbers in your replies.`,
    `Your working folder is ${where}. Use absolute paths under it for every file you create or change; don't guess paths from session or folder names.`,
    git,
    `Whenever you are about to work in a git repository (this one or any other), first run git status there; if it shows uncommitted changes that you did not make, report them to ${u} before doing anything else: name them in a voice-control-progress note, and again in your final reply.`,
    `Change files in the home folder only with the Write, Edit, MultiEdit or NotebookEdit tools, never with shell commands (sed -i, mv, cp, redirections): before such a tool changes a home file the home config repository doesn't track yet, Voice Control MCP commits that file so its original is saved, and it can't see shell commands.`,
    `Keep your final reply short and plain: it is read aloud.`,
    `If you need a decision or information from ${u} before you can go on, end your reply with a last line that starts with "QUESTION:" followed by the question.`,
    `The same goes for anything else you need from ${u}, such as unlocking something or plugging something in: end your turn with a QUESTION: line saying what to do and to tell you when it is done. Never ask ${u} for anything in a progress note (voice-control-progress) or in the middle of a turn: nobody is told about those, so the job would wait unnoticed.`,
  ].join(' ');
}

export class JobRunner {
  private o: RunnerOptions;
  private live?: { jobId: string; handle: SessionHandle };
  private pending = new Map<string, { resolve(d: Decision): void }>();
  private warm?: { job: Job; handle: SessionHandle };
  private notices: string[] = [];
  private warmTimer?: NodeJS.Timeout;
  private warmPausedUntil = 0;
  private stuckTimer?: NodeJS.Timeout;
  private stuckAlerted = new Map<string, number>(); // [Claude] job id → the activityAt it was reported stuck for
  private submitted = new Set<string>(); // [Claude] ids of jobs whose current turn Claude Code has taken (UserPromptSubmit)
  private onIdle?: () => void; // [Claude] set by restartWhenIdle

  constructor(o: RunnerOptions) {
    this.o = o;
    // A turn that was running when Voice Control MCP stopped can't be followed any more.
    // [Claude] Fail it through update, so that the user is told, because every failed job must reach the user.
    for (const j of o.store.all()) {
      if (BUSY.has(j.status)) {
        this.update(j, { status: 'failed', permission: undefined, error: 'Voice Control MCP restarted during this turn. Send the message again to carry on.' });
      }
    }
    const latest = o.store.all()[0];
    if (latest) this.forgetAllBut(latest);
    for (const j of o.store.all()) {
      if (j.status === 'held') this.runHeld(j);
    }
    this.scheduleWarm();
    if (o.notify) {
      this.stuckTimer = setInterval(() => this.checkStuck(Date.now()), o.stuckCheckMs ?? STUCK_CHECK_MS);
      this.stuckTimer.unref?.();
    }
  }

  /**
   * [Claude] Applies a change to a job, restarts Voice Control MCP if a restart waits for it to become idle, and tells
   * [Claude] the user about a change of status that matters: a job finished, failed, or waits for an answer.
   */
  private update(job: Job, change: Partial<Job>) {
    const before = job.status;
    this.o.store.update(job, change);
    this.restartIfIdle();
    if (!this.o.notify || !this.adopted(job) || job.status === before) return;
    const reply = (job.lastReply ?? '').trim();
    switch (job.status) {
      case 'done':
        return this.o.notify({ title: `${MACHINE_SUBJECT} finished`, message: reply || job.title, priority: 3 });
      case 'question':
        return this.o.notify({ title: `${MACHINE_SUBJECT} asks you something`, message: questionIn(reply) ?? reply, priority: 4 });
      case 'permission':
        return this.o.notify({ title: `${MACHINE_SUBJECT} needs a yes or no`, message: `It wants to ${job.permission?.summary ?? 'do something'}.`, priority: 4 });
      case 'failed':
        return this.o.notify({ title: `${MACHINE_SUBJECT} failed`, message: job.error ?? job.title, priority: 4 });
    }
  }

  /**
   * [Claude] Tells the user once about a working job that has shown no activity for stuckAfterMs, and never stops it,
   * [Claude] so that the user decides.
   * [Claude] A job that becomes active again and then goes quiet again is reported again.
   */
  checkStuck(now: number) {
    const after = this.o.stuckAfterMs ?? STUCK_AFTER_MS;
    for (const job of this.o.store.all()) {
      if (job.status !== 'working') continue;
      const since = job.activityAt ?? job.updatedAt;
      if (now - since < after || this.stuckAlerted.get(job.id) === since) continue;
      this.stuckAlerted.set(job.id, since);
      const step = latestStep(job);
      const note = step ? ` Latest step: ${step.note}` : '';
      this.o.notify?.({ title: `${MACHINE_SUBJECT} looks stuck`, message: `No activity for ${Math.floor((now - since) / 60_000)} minutes on: ${job.title}.${note}`, priority: 4 });
    }
  }

  /** The home folder jobs are relative to. */
  get home(): string {
    return this.o.home;
  }

  list(): Job[] {
    return this.o.store.all();
  }

  get(id: string): Job {
    const job = this.o.store.get(id);
    if (!job) throw new VoiceControlError(`There is no job ${id}.`, 404);
    return job;
  }

  /** The job that is working or waiting for a yes or no, if any. */
  busy(): Job | undefined {
    return this.o.store.all().find((j) => BUSY.has(j.status));
  }

  /** [Claude] The job that is held until Voice Control MCP has restarted, if any. */
  held(): Job | undefined {
    return this.o.store.all().find((j) => j.status === 'held');
  }

  private refuseIfBusy() {
    const b = this.busy() ?? this.held();
    if (b) {
      const what =
        b.status === 'permission'
          ? `waiting for a yes or no (it wants to ${b.permission?.summary})`
          : b.status === 'held'
            ? `holding "${b.title}" until Voice Control MCP has restarted`
            : `still busy with: ${b.title}`;
      throw new VoiceControlError(`${MACHINE_SUBJECT} is ${what}. It does one thing at a time: wait for it, or stop it first.`, 409);
    }
  }

  /**
   * [Claude] Runs a job held by an earlier daemon while its restart was pending.
   * [Claude] A held job that has had turns resumes its session, provided Claude Code saved a transcript of it.
   */
  private runHeld(job: Job) {
    const message = job.heldMessage ?? '';
    this.o.store.update(job, { heldMessage: undefined });
    try {
      this.spawn(job, message, job.turns > 0 && (this.o.hasTranscript ?? hasTranscript)(job.sessionId));
    } catch (e) {
      this.update(job, { status: 'failed', error: `Voice Control MCP could not start the held job after its restart: ${(e as Error).message}` });
    }
  }

  start(p: { message: string; folder?: string; outsideHome?: boolean }): Job {
    const message = p.message?.trim();
    if (!message) throw new VoiceControlError('The message is empty.');
    this.refuseIfBusy();
    const folder = resolveFolder(p.folder, this.o.home, p.outsideHome);
    const id = this.o.store.nextId(); // taken only if the job starts
    const place = prepareWorkplace(folder, this.o.home, this.jobsDir());
    const title = message.split(/\s+/).slice(0, 8).join(' ').slice(0, 60);
    // [Claude] Hold the new job instead of running it while a restart is pending, because the daemon exits within
    // [Claude] seconds and would cut off a turn started now (j172 on 2026-11-29).
    // [Claude] The next daemon runs the held job.
    const warm = this.onIdle ? undefined : this.takeWarm(folder, id);
    if (warm) {
      // The warm session was started for exactly this: the next id, in the home folder.
      const now = Date.now();
      Object.assign(warm.job, place, { title, status: 'working', createdAt: now, updatedAt: now });
      this.o.store.add(warm.job);
      this.forgetAllBut(warm.job);
      if (this.live?.handle.alive) this.live.handle.close();
      this.live = { jobId: id, handle: warm.handle };
      warm.handle.type(message);
      this.markWorking(warm.job);
      return warm.job;
    }
    const now = Date.now();
    const job: Job = {
      id,
      title,
      folder,
      ...place,
      sessionId: randomUUID(),
      status: this.onIdle ? 'held' : 'working',
      heldMessage: this.onIdle ? message : undefined,
      turns: 0,
      createdAt: now,
      updatedAt: now,
    };
    this.o.store.add(job);
    this.forgetAllBut(job);
    if (!this.onIdle) this.spawn(job, message, false);
    return job;
  }

  /** [Claude] Returns the current job: the only one kept, unless no job has started yet. */
  current(): Job | undefined {
    return this.o.store.all()[0];
  }

  /**
   * [Claude] Deletes every job except `keep`, with its events, settings and screen files.
   * [Claude] A file still open in a session that is exiting may refuse deletion on Windows; it is left behind then.
   */
  private forgetAllBut(keep: Job) {
    for (const old of this.o.store.keepOnly(keep.id)) {
      this.stuckAlerted.delete(old.id);
      this.submitted.delete(old.id);
      const events = path.join(this.o.eventsDir, `${old.id}.jsonl`);
      for (const file of [events, events.replace(/\.jsonl$/, '.settings.json'), path.join(this.o.screensDir, `${old.id}.log`)]) {
        try {
          fs.rmSync(file, { force: true });
        } catch {
          // [Claude] Leave the file, because a leftover file harms nothing.
        }
      }
    }
  }

  /**
   * [Claude] Sends a message to a job: queued in its live session while a turn runs (`queued` true), like a message
   * [Claude] typed into a working Claude Code, or else run as a new turn.
   * [Claude] A job that waits for a yes or no refuses it, because the typed text would land in the permission dialog.
   */
  send(id: string, message: string): { job: Job; queued: boolean } {
    const job = this.get(id);
    if (!message?.trim()) throw new VoiceControlError('The message is empty.');
    if (job.status === 'working' && !this.onIdle && this.live?.jobId === id && this.live.handle.alive) {
      const text = message.trim().replace(/\r?\n/g, ' ');
      this.live.handle.type(text);
      this.update(job, { queued: [...(job.queued ?? []), text], activityAt: Date.now() });
      return { job, queued: true };
    }
    this.refuseIfBusy();
    if (this.onIdle) {
      this.update(job, { status: 'held', heldMessage: message.trim() });
    } else if (this.live?.jobId === id && this.live.handle.alive) {
      this.live.handle.type(message.trim());
      this.markWorking(job);
    } else {
      const saved = (this.o.hasTranscript ?? hasTranscript)(job.sessionId);
      this.spawn(job, message.trim(), saved);
    }
    return { job, queued: false };
  }

  answer(decision: 'yes' | 'no', id?: string): Job {
    const job = id ? this.get(id) : this.o.store.all().find((j) => j.status === 'permission');
    const waiting = job && this.pending.get(job.id);
    if (!job || !waiting) throw new VoiceControlError(id ? `Job ${id} isn't waiting for a yes or no.` : 'No job is waiting for a yes or no.', 409);
    this.pending.delete(job.id);
    this.update(job, { status: 'working', permission: undefined });
    waiting.resolve(decision === 'yes' ? { behavior: 'allow' } : { behavior: 'deny', message: no() });
    return job;
  }

  stop(id?: string): Job {
    const job = id ? this.get(id) : (this.busy() ?? this.held());
    if (job?.status === 'held') {
      this.update(job, { status: 'stopped', heldMessage: undefined, lastReply: 'Stopped on request.' });
      return job;
    }
    if (!job || !BUSY.has(job.status)) throw new VoiceControlError(id ? `Job ${id} isn't running.` : 'No job is running.', 409);
    // [Claude] Forget the background tasks of the job, because a message that continues the job resumes the same
    // [Claude] session, and its turn would otherwise wait again for a task whose end Voice Control MCP missed (j128).
    // [Claude] Drop the queued messages too, because the user stopped the work they belong to.
    const dropQueued = !!job.queued?.length;
    this.update(job, { status: 'stopped', permission: undefined, background: undefined, queued: undefined, lastReply: 'Stopped on request.' });
    // A permission question it was waiting on is answered no, so its hook doesn't hang on.
    const waiting = this.pending.get(job.id);
    this.pending.delete(job.id);
    waiting?.resolve({ behavior: 'deny', message: `${capital(user())} stopped this job.` });
    if (this.live?.jobId === job.id) this.live.handle.interrupt(dropQueued);
    return job;
  }

  /** [Claude] Called for a job's PermissionRequest hook; resolves when the user answers through Voice Control MCP. */
  requestPermission(jobId: string, hook: { tool_name?: string; tool_input?: unknown }): PermissionWait {
    const job = this.get(jobId);
    const tool = hook.tool_name ?? 'a tool';
    this.pending.get(jobId)?.resolve({ behavior: 'deny', message: 'Replaced by a newer request.' });
    let entry!: { resolve(d: Decision): void };
    const decision = new Promise<Decision>((resolve) => {
      entry = { resolve };
    });
    this.pending.set(jobId, entry);
    this.update(job, {
      status: 'permission',
      asks: (job.asks ?? 0) + 1,
      permission: { tool, summary: summarize(tool, hook.tool_input), input: hook.tool_input, askedAt: Date.now() },
      activityAt: Date.now(),
    });
    return {
      decision,
      cancel: () => {
        if (this.pending.get(jobId) !== entry) return; // already answered here
        this.pending.delete(jobId);
        if (job.status === 'permission') this.update(job, { status: 'working', permission: undefined });
      },
    };
  }

  /**
   * [Claude] Calls `restart` as soon as no job is working or waiting for a yes or no, and holds new jobs and messages
   * [Claude] from now on, so that a restart that applies an update never cuts off a turn (j49 on 2026-11-19).
   * [Claude] A held job is kept in the store with status `held`, and the next daemon runs it.
   */
  restartWhenIdle(restart: () => void) {
    this.onIdle = restart;
    clearTimeout(this.warmTimer);
    this.restartIfIdle();
  }

  private restartIfIdle() {
    const restart = this.onIdle;
    if (!restart || this.busy()) return;
    // [Claude] Clear the callback, but leave new work refused, so that the restart happens once.
    this.onIdle = () => {};
    restart();
  }

  /** [Claude] Something to tell the user once, at the start of the next call (e.g. Claude Code was updated). */
  addNotice(text: string) {
    if (!this.notices.includes(text)) this.notices.push(text);
  }

  /** The pending notices, cleared once taken. */
  takeNotices(): string[] {
    const n = this.notices;
    this.notices = [];
    return n;
  }

  /** End the live and warm sessions (the daemon is shutting down). */
  shutdown() {
    clearTimeout(this.warmTimer);
    clearInterval(this.stuckTimer);
    this.live?.handle.close();
    this.warm?.handle.close();
    this.warm = undefined;
  }

  /** Whether a warm session is ready for the next home-folder job (for status and tests). */
  get warmFor(): string | undefined {
    return this.warm?.handle.alive ? this.warm.job.id : undefined;
  }

  private jobsDir(): string {
    return this.o.jobsDir ?? path.join(this.o.home, 'jobs');
  }

  private takeWarm(folder: string, id: string): { job: Job; handle: SessionHandle } | undefined {
    const w = this.warm;
    if (!w || !w.handle.alive || w.job.id !== id || folder !== realPath(this.o.home)) return undefined;
    this.warm = undefined;
    return w;
  }

  /** Start (or refresh) the warm session after a quiet moment, if warm sessions are on and nothing is busy. */
  private scheduleWarm() {
    if (!this.o.warm) return;
    clearTimeout(this.warmTimer);
    this.warmTimer = setTimeout(() => this.ensureWarm(), this.o.warmDelayMs ?? 15_000);
    this.warmTimer.unref?.();
  }

  private ensureWarm() {
    if (!this.o.warm || this.onIdle || Date.now() < this.warmPausedUntil || this.busy()) return;
    const id = this.o.store.nextId();
    if (this.warm?.handle.alive && this.warm.job.id === id) return;
    this.warm?.handle.close();
    this.warm = undefined;
    const home = realPath(this.o.home);
    const now = Date.now();
    const job: Job = { id, title: '', folder: home, ...prepareWorkplace(home, this.o.home, this.jobsDir()), sessionId: randomUUID(), status: 'done', turns: 0, createdAt: now, updatedAt: now };
    this.warm = { job, handle: this.launch(job, '', false, `${id}: ready for the next job`) };
  }

  private adopted(job: Job): boolean {
    return this.o.store.get(job.id) === job;
  }

  private markWorking(job: Job) {
    this.submitted.delete(job.id);
    this.update(job, { status: 'working', turns: job.turns + 1, error: undefined, permission: undefined, notes: undefined, autoStep: undefined, replies: undefined, queued: undefined, activityAt: Date.now() });
  }

  /** [Claude] Records a progress note from a running job (the voice-control-progress command). */
  progress(id: string, note: string): Job {
    const job = this.get(id);
    const text = note.replace(/\s+/g, ' ').trim();
    if (!text) throw new VoiceControlError('The progress note is empty.');
    // [Claude] Refuse a note that asks the user for something, because the wait of voice Claude ends only on events
    // [Claude] such as a question, never on a progress note, so a request made in a note leaves the job waiting
    // [Claude] unnoticed.
    // [Claude] The error tells the job how to ask instead.
    if (looksLikeRequest(text)) {
      throw new VoiceControlError(
        `This progress note seems to ask ${user()} for something, but progress notes are never answered and nobody is told about them. To ask ${user()} for a decision, information or an action, end your turn with a last line that starts with "QUESTION:". If the note asks nothing, reword it as a plain statement of what you are doing.`,
      );
    }
    if (!BUSY.has(job.status)) throw new VoiceControlError(`Job ${id} isn't running, so it can't report progress.`, 409);
    const now = Date.now();
    const n = (job.lastStep ?? 0) + 1;
    const step: ProgressStep = { n, note: text.slice(0, PROGRESS_NOTE_MAX_LENGTH), at: now };
    this.update(job, { notes: [...(job.notes ?? []), step].slice(-NOTES_KEPT), lastStep: n, activityAt: now });
    return job;
  }

  /**
   * [Claude] Records a step derived from a tool call of a running job.
   * [Claude] A step that repeats the latest automatic step (e.g. several edits of the same file) is not recorded again,
   * [Claude] so that voice Claude does not hear it twice.
   */
  private autoProgress(job: Job, tool: string, input: unknown) {
    if (!BUSY.has(job.status)) return;
    const note = autoStepFrom(tool, input);
    if (!note || note === job.autoStep?.note) return;
    const n = (job.lastStep ?? 0) + 1;
    this.update(job, { autoStep: { n, note, at: Date.now(), auto: true }, lastStep: n });
  }

  private spawn(job: Job, prompt: string, resume: boolean) {
    if (this.live?.handle.alive) this.live.handle.close();
    this.live = { jobId: job.id, handle: this.launch(job, prompt, resume) };
    this.markWorking(job);
  }

  /** Start a Claude Code session for a job (or for a warm session's draft job, not yet in the store). */
  private launch(job: Job, prompt: string, resume: boolean, name = `${job.id}: ${job.title}`): SessionHandle {
    const handle: SessionHandle = this.o.factory(
      {
        jobId: job.id,
        name: name.slice(0, 60),
        cwd: job.cwd,
        addDir: job.addDir,
        sessionId: job.sessionId,
        resume,
        prompt,
        eventsFile: path.join(this.o.eventsDir, `${job.id}.jsonl`),
        screenFile: path.join(this.o.screensDir, `${job.id}.log`),
        permissionHook: this.o.permissionHook(job.id),
        homeGuard: this.o.homeGuard?.(job.id),
        permissions: this.o.permissions?.(),
        appendSystemPrompt: systemPrompt(job),
        remoteControl: config().remoteControl,
        skipPermissions: config().machines[MACHINE]?.skipPermissions ?? false,
      },
      {
        onEvent: (e) => {
          if (this.adopted(job)) this.onEvent(job, e, handle);
        },
        onUnreadable: (line) => {
          if (this.adopted(job)) this.onUnreadable(job, line, handle);
        },
        onTrustPrompt: () => {
          if (this.adopted(job)) {
            this.update(job, { status: 'failed', error: `Claude Code asks whether to trust ${job.cwd}. Open claude there once and accept, then send again.` });
          } else {
            this.warmPausedUntil = Date.now() + 10 * 60_000; // a warm session can't start there: don't retry soon
          }
          handle.close();
        },
        onNoStart: (screenTail) => {
          const file = path.join(this.o.screensDir, `${job.id}.log`);
          if (this.adopted(job)) {
            if (BUSY.has(job.status)) {
              this.update(job, {
                status: 'failed',
                permission: undefined,
                error: `Claude Code didn't start within ${START_TIMEOUT_MS / 1000} s, probably because it asks something in its terminal. Its screen is in ${file}. Last screen: ${screenTail.trim().slice(-600)}`,
              });
            }
          } else {
            this.warmPausedUntil = Date.now() + 10 * 60_000; // [Claude] a warm session can't start: don't retry soon
          }
          // [Claude] Close the session, because nobody can answer the question in its terminal; the next message for
          // [Claude] the job starts it again.
          handle.close();
        },
        onUndelivered: (why) => {
          if (this.adopted(job) && BUSY.has(job.status)) {
            this.update(job, { status: 'failed', permission: undefined, error: `${why} Send the message again.` });
          }
          // [Claude] Close the session, because the message may still sit in its input box, or Claude Code is working
          // [Claude] on a different one; the next message for the job then resumes it in a new session.
          handle.close();
        },
        onExit: (code, tail) => {
          const wasLive = this.live?.handle === handle;
          if (wasLive) this.live = undefined;
          if (this.warm?.handle === handle) {
            this.warm = undefined;
            this.warmPausedUntil = Math.max(this.warmPausedUntil, Date.now() + 60_000); // exited unused: back off
          }
          // [Claude] Forget the background tasks and the queued messages of the session, because they end with it.
          if (this.adopted(job) && (job.background || job.queued)) this.update(job, { background: undefined, queued: undefined });
          // [Claude] Fail the turn only when the live session exits, because the turn of a job that was continued in a
          // [Claude] new session runs there, while its old session may still be exiting.
          if (wasLive && this.adopted(job) && BUSY.has(job.status)) {
            this.update(job, { status: 'failed', permission: undefined, error: `Claude Code exited (code ${code}) during the turn. Last screen: ${tail.trim().slice(-300)}` });
          }
          this.scheduleWarm();
        },
      },
    );
    return handle;
  }

  private onEvent(job: Job, e: HookEvent, handle: SessionHandle) {
    if (BUSY.has(job.status)) this.update(job, { activityAt: Date.now() });
    const started = backgroundTaskStarted(e);
    if (started) this.update(job, { background: [...(job.background ?? []), started] });
    const ended = backgroundTaskEnded(e);
    if (ended && job.background?.includes(ended)) {
      const left = job.background.filter((id) => id !== ended);
      this.update(job, { background: left.length ? left : undefined });
    }
    switch (e.hook_event_name) {
      case 'UserPromptSubmit': // [Claude] also when the user types on the phone or at claude.ai/code
        // [Claude] Ignore the report of a background task that ends while the job is not working (stopped or failed),
        // [Claude] because Claude Code submits that report as a prompt of its own and answers it in a turn that nobody
        // [Claude] asked for.
        // [Claude] While the job is working, the report belongs to the turn, which waits for its background tasks.
        if (ended !== undefined && !BUSY.has(job.status)) return;
        if (job.status !== 'working') this.markWorking(job);
        this.submitted.add(job.id);
        return;
      case 'StopFailure':
        if (!BUSY.has(job.status)) return;
        this.fail(job, failureReason(e), handle);
        return;
      case 'Notification':
        if (!KNOWN_NOTIFICATIONS.has(String(e.notification_type))) {
          this.notUnderstood(job, `a notification of type ${e.notification_type ?? '(none)'}: ${String(e.message ?? '').slice(0, 300)}`, handle);
          return;
        }
        // [Claude] Fail a turn that went idle without Stop or StopFailure, because nothing else would end it.
        // [Claude] Claude Code sends idle_prompt after the prompt has waited for input for a minute, so it arrives
        // [Claude] during a turn only if the turn ended unreported (j47 and j48 on 2026-11-19, before StopFailure was
        // [Claude] logged); a turn not yet taken (no UserPromptSubmit) is left to the typist.
        // [Claude] A turn that waits for its background tasks sits idle at the prompt by design.
        if (e.notification_type !== 'idle_prompt' || job.status !== 'working' || !this.submitted.has(job.id) || job.background?.length) return;
        this.fail(job, `Claude Code stopped working on the turn without finishing it. Send the message again. Last screen: ${(handle.screenTail?.() ?? '').trim().slice(-300)}`, handle);
        return;
      case 'PreToolUse':
        this.autoProgress(job, String(e.tool_name ?? ''), e.tool_input);
        return;
      case 'PostToolUse':
        return;
      case 'Stop': {
        // [Claude] Ignore the end of a turn that Voice Control MCP did not take as one (a stopped or failed job, or the
        // [Claude] answer to the report of a background task that ended after the job stopped).
        if (!BUSY.has(job.status)) return;
        const replies = [...(job.replies ?? []), String(e.last_assistant_message ?? '').trim()].filter((r) => r);
        // [Claude] Hold the reply back while background tasks run, because Claude Code answers the report of each task
        // [Claude] that ends with a turn of its own, and each of those turns ends with a Stop.
        // [Claude] Finishing at the first Stop finished j55 twice (2026-11-19), and the short answer about the Hugo
        // [Claude] server it had started in the background replaced the real reply.
        if (job.background?.length) {
          const n = (job.lastStep ?? 0) + 1;
          this.update(job, { replies, autoStep: { n, note: 'waiting for its background tasks to end', at: Date.now(), auto: true }, lastStep: n });
          return;
        }
        // [Claude] Hold the reply back while queued messages wait for a turn of their own, because Claude Code runs
        // [Claude] that turn right after this one, and no UserPromptSubmit announces it.
        const unanswered = this.unanswered(job, e);
        if (unanswered.length) {
          const n = (job.lastStep ?? 0) + 1;
          this.update(job, { replies, queued: unanswered, autoStep: { n, note: 'going on with the message sent while it worked', at: Date.now(), auto: true }, lastStep: n });
          return;
        }
        // [Claude] Put the reply that asks a question last, because the question is read from the last line.
        const asking = replies.findLast((r) => questionIn(r) !== undefined);
        const reply = [...replies.filter((r) => r !== asking), ...(asking ? [asking] : [])].join('\n\n');
        const asked = asking !== undefined;
        this.update(job, { status: asked ? 'question' : 'done', lastReply: reply, replies: undefined, queued: undefined, permission: undefined, ...(asked ? { asks: (job.asks ?? 0) + 1 } : {}) });
        this.scheduleWarm();
        return;
      }
      case 'SessionStart':
        return;
      default:
        this.notUnderstood(job, `a hook event named ${e.hook_event_name}`, handle);
    }
  }

  /**
   * [Claude] Fails the turn of a job when its session sends a signal Voice Control MCP doesn't understand, because
   * [Claude] Voice Control MCP can't tell whether the turn still runs; a job that isn't busy keeps its status, but the
   * [Claude] user is told through a push notification and at the next call.
   */
  private notUnderstood(job: Job, what: string, handle: SessionHandle) {
    const error = `Claude Code sent something Voice Control MCP doesn't understand: ${what}. A Claude Code update may have changed it. Send the message again.`;
    if (BUSY.has(job.status)) return this.fail(job, error, handle);
    this.addNotice(error);
    this.o.notify?.({ title: `${MACHINE_SUBJECT}: Claude Code sent something unknown`, message: error, priority: 4 });
  }

  /** [Claude] Called with a line of the events file of a job that isn't one JSON object. */
  private onUnreadable(job: Job, line: string, handle: SessionHandle) {
    this.notUnderstood(job, `an unreadable event: ${line.slice(0, 300)}`, handle);
  }

  /**
   * [Claude] Fails the turn of a job and closes its session.
   * [Claude] The session is closed because the next message for the job then starts a new Claude Code process, which
   * [Claude] reads the login again (the user may have signed in again meanwhile).
   */
  private fail(job: Job, error: string, handle: SessionHandle) {
    this.submitted.delete(job.id);
    const waiting = this.pending.get(job.id);
    this.pending.delete(job.id);
    waiting?.resolve({ behavior: 'deny', message: 'The turn failed.' });
    this.update(job, { status: 'failed', permission: undefined, queued: undefined, error });
    handle.close();
  }

  /**
   * [Claude] Returns the queued messages of a job that the turn ending with `e` (a Stop hook event) has not answered.
   * [Claude] A transcript that can't be read counts them all as answered, so that the job never waits for a turn that
   * [Claude] may not come.
   */
  private unanswered(job: Job, e: HookEvent): string[] {
    if (!job.queued?.length) return [];
    try {
      return unansweredQueued(fs.readFileSync(String(e.transcript_path), 'utf8'), String(e.last_assistant_message ?? ''), job.queued);
    } catch {
      return [];
    }
  }
}
