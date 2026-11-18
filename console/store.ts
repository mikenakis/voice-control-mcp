// The job list, kept in one small JSON file and saved after every change (write, then rename).

import fs from 'node:fs';
import path from 'node:path';

export type Status =
  | 'working' // Claude Code is on a turn
  | 'permission' // waiting for a yes or no on an action
  | 'question' // the turn ended with a question for Alex
  | 'done' // the turn ended
  | 'failed'
  | 'stopped';

export interface PermissionAsk {
  tool: string;
  summary: string; // what Alex hears: the tool and its target, with the full path or command
  input: unknown;
  askedAt: number;
}

export interface ProgressNote {
  note: string;
  at: number;
}

export interface Job {
  id: string; // "j1", "j2", ...: short enough to say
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
  asks?: number; // how many times it has asked Alex (a yes or no, or a question): numbers each question
  progress?: ProgressNote; // [Claude] the latest note the job gave with bridge-progress
  activityAt?: number; // [Claude] the last sign of life of the job: a turn started, a hook event or a progress note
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

  constructor(file: string) {
    this.file = file;
    this.data = { nextId: 1, jobs: [] };
    if (fs.existsSync(file)) {
      try {
        this.data = JSON.parse(fs.readFileSync(file, 'utf8')) as Data;
      } catch {
        // A broken file must not stop the bridge: keep it aside and start empty.
        fs.renameSync(file, `${file}.broken-${Date.now()}`);
      }
    }
  }

  /** The id the next job will get; it is taken only when that job is added. */
  nextId(): string {
    return `j${this.data.nextId}`;
  }

  all(): Job[] {
    return [...this.data.jobs].sort((a, b) => b.createdAt - a.createdAt);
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
