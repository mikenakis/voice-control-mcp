// Where a job runs: the folder Alex named (default: home), and, inside a git repository, a worktree
// of its own on a bridge/<job id> branch, so a bad job's work is thrown away with its branch.

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { BridgeError } from './errors.ts';

/** The folder a job asked for, made absolute and real. Throws when it is missing or outside home without approval. */
export function resolveFolder(input: string | undefined, home: string, outsideHome = false): string {
  const raw = input?.trim() || home;
  const abs = path.resolve(home, raw.replace(/^~(?=$|\/)/, home));
  let real: string;
  try {
    real = fs.realpathSync(abs);
  } catch {
    throw new BridgeError(`There is no folder ${abs}.`);
  }
  if (!fs.statSync(real).isDirectory()) throw new BridgeError(`${abs} is not a folder.`);
  if (!outsideHome && !isInside(real, fs.realpathSync(home))) {
    throw new BridgeError(`${real} is outside the home folder, which needs Alex's approval (--outside-home).`);
  }
  return real;
}

export function isInside(child: string, parent: string): boolean {
  const rel = path.relative(parent, child);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}

function git(cwd: string, args: string[]): string {
  return execFileSync('git', ['-C', cwd, ...args], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

/** The top folder of the git repository holding `folder`, or null when it is not in one. */
export function repoRoot(folder: string): string | null {
  try {
    return git(folder, ['rev-parse', '--show-toplevel']);
  } catch {
    return null;
  }
}

export interface Workplace {
  cwd: string; // where Claude Code runs
  addDir?: string; // a folder given to the session with --add-dir (the folder asked for, outside a repo)
  repo?: string; // the repository's top folder
  worktree?: string; // the job's own worktree
  branch?: string;
}

export const WORKTREES = '.claude/worktrees';

/**
 * Where a new job runs.
 * - Inside a repository: a new worktree at <repo>/.claude/worktrees/bridge-<id> on branch bridge/<id>,
 *   from the current commit, at the same relative place as the folder asked for. A worktree inherits
 *   its repository's trust, so the repository must be trusted once.
 * - Elsewhere (no undo): in `jobsDir` (~/jobs, trusted once), with the folder added by --add-dir.
 *   Claude Code never saves trust for the home folder ("home trust is session-only"), and other
 *   folders would each need trusting, so jobs don't start in them.
 */
export function prepareWorkplace(folder: string, jobId: string, jobsDir: string): Workplace {
  const repo = repoRoot(folder);
  if (!repo) {
    fs.mkdirSync(jobsDir, { recursive: true });
    return isInside(folder, jobsDir) ? { cwd: folder } : { cwd: jobsDir, addDir: folder };
  }
  try {
    git(repo, ['rev-parse', '--verify', '--quiet', 'HEAD']);
  } catch {
    throw new BridgeError(`The repository ${repo} has no commits yet, so a job can't get its own worktree. Make a first commit, then send again.`);
  }
  const branch = `bridge/${jobId}`;
  const worktree = path.join(repo, WORKTREES, `bridge-${jobId}`);
  try {
    git(repo, ['worktree', 'add', '--quiet', '-b', branch, worktree, 'HEAD']);
  } catch (e) {
    const detail = String((e as { stderr?: string }).stderr ?? e).trim();
    throw new BridgeError(`Couldn't create a worktree for ${jobId} in ${repo}: ${detail}`);
  }
  excludeWorktrees(repo);
  return { cwd: path.join(worktree, path.relative(repo, folder)), repo, worktree, branch };
}

/** Keep the worktrees folder out of `git status`, locally (info/exclude, not .gitignore). */
function excludeWorktrees(repo: string) {
  const common = path.resolve(repo, git(repo, ['rev-parse', '--git-common-dir']));
  const file = path.join(common, 'info', 'exclude');
  const line = `/${WORKTREES}/`;
  const current = fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : '';
  if (current.split('\n').includes(line)) return;
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.appendFileSync(file, `${current && !current.endsWith('\n') ? '\n' : ''}${line}\n`);
}
