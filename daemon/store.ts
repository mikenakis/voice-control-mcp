// The job list, kept in one small JSON file and saved after every change (write, then rename).

import fs from 'node:fs';
import path from 'node:path';

export type Status =
  | 'working' // Claude Code is on a turn
  | 'permission' // waiting for a yes or no on an action
  | 'question' // [Claude] the turn ended with a question for the user
  | 'done' // the turn ended
  | 'failed'
  | 'stopped'
  | 'held'; // [Claude] a new job or message that arrived while a restart was pending; it runs once Voice Control MCP is back

export interface PermissionAsk {
  tool: string;
  summary: string; // [Claude] what the user hears: the tool and its target, with the full path or command
  input: unknown;
  askedAt: number;
}

/**
 * [Claude] One step of a working job, as voice Claude reads it out: a note the job gave with voice-control-progress, or
 * [Claude] a step
 * [Claude] Voice Control MCP derived from a tool call (auto).
 * [Claude] Steps are numbered across all the turns of a job, so that voice Claude can say which steps it has heard.
 */
export interface ProgressStep {
  n: number;
  note: string;
  at: number;
  auto?: true;
}

export interface Job {
  id: string; // [Claude] "j1", "j2", ...: only for Voice Control MCP itself, never told to voice Claude
  title: string; // first words of the first message
  folder: string; // the folder asked for
  cwd: string; // where Claude Code runs: the folder itself in a project repository, else ~/jobs
  addDir?: string; // [Claude] the folder asked for, given as an additional directory when Claude Code runs in ~/jobs
  repo?: string; // the git repository the folder is in, if any
  branch?: string; // its branch when the job started
  startCommit?: string; // its commit when the job started (git is the undo)
  sessionId: string; // Claude Code session id, for --resume
  status: Status;
  turns: number;
  lastReply?: string;
  error?: string;
  permission?: PermissionAsk;
  asks?: number; // [Claude] how many times it has asked the user (a yes or no, or a question): numbers each question
  notes?: ProgressStep[]; // [Claude] the voice-control-progress notes of the current turn, oldest first (the last NOTES_KEPT)
  autoStep?: ProgressStep; // [Claude] the latest step derived from a tool call in the current turn
  lastStep?: number; // [Claude] the number of the latest step of any kind, counting on across turns
  activityAt?: number; // [Claude] the last sign of life of the job: a turn started, a hook event or a progress note
  background?: string[]; // [Claude] the ids of the background tasks of the session that are still running
  heldMessage?: string; // [Claude] the message of a held job, given to Claude Code once Voice Control MCP has restarted
  replies?: string[]; // [Claude] the replies of the current turn, held back until its background tasks have ended
  queued?: string[]; // [Claude] the messages typed while the turn ran, which Claude Code has not answered yet
  createdAt: number;
  updatedAt: number;
}

interface Data {
  nextId: number;
  jobs: Job[];
}

export class Store {
  private file: string;
  private data: Data;
  private prefix: string;

  /** [Claude] `prefix` is the letter the job names start with (JOB_PREFIX in machine.ts). */
  constructor(file: string, prefix = 'j') {
    this.file = file;
    this.prefix = prefix;
    this.data = { nextId: 1, jobs: [] };
    if (fs.existsSync(file)) {
      try {
        this.data = JSON.parse(fs.readFileSync(file, 'utf8')) as Data;
      } catch {
        // A broken file must not stop Voice Control MCP: keep it aside and start empty.
        fs.renameSync(file, `${file}.broken-${Date.now()}`);
      }
    }
  }

  /** The id the next job will get; it is taken only when that job is added. */
  nextId(): string {
    return `${this.prefix}${this.data.nextId}`;
  }

  all(): Job[] {
    // [Claude] Reverse before sorting, so that jobs created in the same millisecond come newest first.
    return [...this.data.jobs].reverse().sort((a, b) => b.createdAt - a.createdAt);
  }

  get(id: string): Job | undefined {
    return this.data.jobs.find((j) => j.id === id);
  }

  add(job: Job) {
    if (job.id !== this.nextId()) throw new Error(`job id ${job.id} is not the next id ${this.nextId()}`);
    this.data.nextId++;
    this.data.jobs.push(job);
    this.save();
  }

  /** [Claude] Removes every job except the one with id `id`, and returns the removed jobs. */
  keepOnly(id: string): Job[] {
    const removed = this.data.jobs.filter((j) => j.id !== id);
    if (!removed.length) return [];
    this.data.jobs = this.data.jobs.filter((j) => j.id === id);
    this.save();
    return removed;
  }

  /** Apply a change to a job and save. */
  update(job: Job, change: Partial<Job>) {
    Object.assign(job, change, { updatedAt: Date.now() });
    this.save();
  }

  private save() {
    fs.mkdirSync(path.dirname(this.file), { recursive: true });
    const tmp = `${this.file}.tmp`;
    fs.writeFileSync(tmp, JSON.stringify(this.data, null, 2), { mode: 0o600 });
    fs.renameSync(tmp, this.file);
  }
}
