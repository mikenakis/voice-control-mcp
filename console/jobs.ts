// Jobs: one Claude Code session each, one working at a time. Starting a job closes the previous
// job's live session; continuing a job types into its live session, or resumes it (--resume) when its
// process is gone.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { BridgeError } from './errors.ts';
import { prepareWorkplace, resolveFolder } from './folders.ts';
import type { HookEvent, SessionFactory, SessionHandle } from './session.ts';
import type { Job, Store } from './store.ts';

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
  /** Where jobs outside repositories start (default ~/jobs; trusted once in Claude Code). */
  jobsDir?: string;
  /** The shell command a job's PermissionRequest hook runs. */
  permissionHook(jobId: string): string;
  /** The shell command a job's PreToolUse hook runs to save untracked home files before edits. */
  homeGuard?(jobId: string): string;
  /** Whether Claude Code saved a transcript for a session id (only then can it be resumed). */
  hasTranscript?(sessionId: string): boolean;
}

const BUSY = new Set(['working', 'permission']);
const NO = 'Alex said no.';

export function hasTranscript(sessionId: string, projectsDir = path.join(os.homedir(), '.claude/projects')): boolean {
  try {
    return fs.readdirSync(projectsDir).some((d) => fs.existsSync(path.join(projectsDir, d, `${sessionId}.jsonl`)));
  } catch {
    return false;
  }
}

/** What Alex hears for a permission question: the action and its full target. */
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

export function systemPrompt(job: Job): string {
  const folder = job.addDir ?? job.cwd;
  const where = job.addDir ? `${folder} (you start in ${job.cwd}, a scratch folder for jobs; work in ${folder}, and cd there before running commands)` : folder;
  const git = job.repo
    ? `It is in the git repository ${job.repo}${job.branch ? `, on branch ${job.branch}` : ''}. You work directly there, on the current branch: git is how Alex undoes a job, so leave your changes visible to git. Don't rewrite history, switch branches, stash, or discard changes you didn't make.`
    : `It is not in a git repository, so your changes there can't be undone: be careful with deletes and overwrites.`;
  return [
    `You are job ${job.id}, run by Claude Bridge for Alex, who talks to you by voice from his phone.`,
    `Your working folder is ${where}. Use absolute paths under it for every file you create or change; don't guess paths from session or folder names.`,
    git,
    `Change files in Alex's home folder only with the Write, Edit, MultiEdit or NotebookEdit tools, never with shell commands (sed -i, mv, cp, redirections): before such a tool changes a home file the home config repository doesn't track yet, the bridge commits that file so its original is saved, and it can't see shell commands.`,
    `Keep your final reply short and plain: it is read aloud.`,
    `If you need a decision or information from Alex before you can go on, end your reply with a last line that starts with "QUESTION:" followed by the question.`,
  ].join(' ');
}

export class JobRunner {
  private o: RunnerOptions;
  private live?: { jobId: string; handle: SessionHandle };
  private pending = new Map<string, { resolve(d: Decision): void }>();

  constructor(o: RunnerOptions) {
    this.o = o;
    // A turn that was running when the bridge stopped can't be followed any more.
    for (const j of o.store.all()) {
      if (BUSY.has(j.status)) {
        o.store.update(j, { status: 'failed', permission: undefined, error: 'The bridge restarted during this turn. Send a message to continue the job.' });
      }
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
    if (!job) throw new BridgeError(`There is no job ${id}.`, 404);
    return job;
  }

  /** The job that is working or waiting for a yes or no, if any. */
  busy(): Job | undefined {
    return this.o.store.all().find((j) => BUSY.has(j.status));
  }

  private refuseIfBusy() {
    const b = this.busy();
    if (b) {
      const what = b.status === 'permission' ? `waiting for a yes or no (${b.permission?.summary})` : 'still working';
      throw new BridgeError(`Job ${b.id} is ${what}. One job at a time.`, 409);
    }
  }

  start(p: { message: string; folder?: string; outsideHome?: boolean }): Job {
    const message = p.message?.trim();
    if (!message) throw new BridgeError('The message is empty.');
    this.refuseIfBusy();
    const folder = resolveFolder(p.folder, this.o.home, p.outsideHome);
    const id = this.o.store.nextId(); // taken only if the job starts
    const place = prepareWorkplace(folder, this.o.home, this.o.jobsDir ?? path.join(this.o.home, 'jobs'));
    const now = Date.now();
    const job: Job = {
      id,
      title: message.split(/\s+/).slice(0, 8).join(' ').slice(0, 60),
      folder,
      ...place,
      sessionId: randomUUID(),
      status: 'working',
      turns: 0,
      createdAt: now,
      updatedAt: now,
    };
    this.o.store.add(job);
    this.spawn(job, message, false);
    return job;
  }

  send(id: string, message: string): Job {
    const job = this.get(id);
    if (!message?.trim()) throw new BridgeError('The message is empty.');
    this.refuseIfBusy();
    if (this.live?.jobId === id && this.live.handle.alive) {
      this.live.handle.type(message.trim());
      this.markWorking(job);
    } else {
      const saved = (this.o.hasTranscript ?? hasTranscript)(job.sessionId);
      this.spawn(job, message.trim(), saved);
    }
    return job;
  }

  answer(decision: 'yes' | 'no', id?: string): Job {
    const job = id ? this.get(id) : this.o.store.all().find((j) => j.status === 'permission');
    const waiting = job && this.pending.get(job.id);
    if (!job || !waiting) throw new BridgeError(id ? `Job ${id} isn't waiting for a yes or no.` : 'No job is waiting for a yes or no.', 409);
    this.pending.delete(job.id);
    this.o.store.update(job, { status: 'working', permission: undefined });
    waiting.resolve(decision === 'yes' ? { behavior: 'allow' } : { behavior: 'deny', message: NO });
    return job;
  }

  stop(id?: string): Job {
    const job = id ? this.get(id) : this.busy();
    if (!job || !BUSY.has(job.status)) throw new BridgeError(id ? `Job ${id} isn't running.` : 'No job is running.', 409);
    this.o.store.update(job, { status: 'stopped', permission: undefined, lastReply: 'Stopped on request.' });
    if (this.live?.jobId === job.id) this.live.handle.interrupt();
    return job;
  }

  /** Called for a job's PermissionRequest hook; resolves when Alex answers through the bridge. */
  requestPermission(jobId: string, hook: { tool_name?: string; tool_input?: unknown }): PermissionWait {
    const job = this.get(jobId);
    const tool = hook.tool_name ?? 'a tool';
    this.pending.get(jobId)?.resolve({ behavior: 'deny', message: 'Replaced by a newer request.' });
    let entry!: { resolve(d: Decision): void };
    const decision = new Promise<Decision>((resolve) => {
      entry = { resolve };
    });
    this.pending.set(jobId, entry);
    this.o.store.update(job, {
      status: 'permission',
      permission: { tool, summary: summarize(tool, hook.tool_input), input: hook.tool_input, askedAt: Date.now() },
    });
    return {
      decision,
      cancel: () => {
        if (this.pending.get(jobId) !== entry) return; // already answered here
        this.pending.delete(jobId);
        if (job.status === 'permission') this.o.store.update(job, { status: 'working', permission: undefined });
      },
    };
  }

  /** End the live session, if any (the daemon is shutting down). */
  shutdown() {
    this.live?.handle.close();
  }

  private markWorking(job: Job) {
    this.o.store.update(job, { status: 'working', turns: job.turns + 1, error: undefined, permission: undefined });
  }

  private spawn(job: Job, prompt: string, resume: boolean) {
    if (this.live?.handle.alive) this.live.handle.close();
    const handle: SessionHandle = this.o.factory(
      {
        jobId: job.id,
        name: `${job.id}: ${job.title}`.slice(0, 60),
        cwd: job.cwd,
        addDir: job.addDir,
        sessionId: job.sessionId,
        resume,
        prompt,
        eventsFile: path.join(this.o.eventsDir, `${job.id}.jsonl`),
        permissionHook: this.o.permissionHook(job.id),
        homeGuard: this.o.homeGuard?.(job.id),
        appendSystemPrompt: systemPrompt(job),
      },
      {
        onEvent: (e) => this.onEvent(job, e),
        onTrustPrompt: () => {
          this.o.store.update(job, {
            status: 'failed',
            error: `Claude Code asks whether to trust ${job.cwd}. Open claude there once and accept, then send again.`,
          });
          handle.close();
        },
        onExit: (code, tail) => {
          if (this.live?.handle === handle) this.live = undefined;
          if (BUSY.has(job.status)) {
            this.o.store.update(job, { status: 'failed', permission: undefined, error: `Claude Code exited (code ${code}) during the turn. Last screen: ${tail.trim().slice(-300)}` });
          }
        },
      },
    );
    this.live = { jobId: job.id, handle };
    this.markWorking(job);
  }

  private onEvent(job: Job, e: HookEvent) {
    switch (e.hook_event_name) {
      case 'UserPromptSubmit': // also when Alex types on the phone or at claude.ai/code
        if (job.status !== 'working') this.markWorking(job);
        return;
      case 'Stop': {
        if (job.status === 'stopped' || job.status === 'failed') return;
        const reply = String(e.last_assistant_message ?? '').trim();
        this.o.store.update(job, { status: questionIn(reply) ? 'question' : 'done', lastReply: reply, permission: undefined });
        return;
      }
    }
  }
}
