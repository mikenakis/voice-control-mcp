// [Claude] Where a job runs: the folder that the user named (default: home), directly, on its current branch.
// Git is the undo: a job records its repository's branch and starting commit.

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { VoiceControlError } from './errors.ts';

/**
 * [Claude] Returns the real path of `p`, with every folder name in full.
 * [Claude] The native realpath is used, because on Windows the other one keeps a short 8.3 name (C:\Users\RUNNER~1)
 * [Claude] where git reports the full name (C:/Users/runneradmin), and then the two don't compare as the same folder.
 */
export const realPath = (p: string): string => fs.realpathSync.native(p);

/** The folder a job asked for, made absolute and real. Throws when it is missing or outside home without approval. */
export function resolveFolder(input: string | undefined, home: string, outsideHome = false): string {
  const raw = input?.trim() || home;
  // [Claude] Take "~\" as well as "~/", because on Windows a folder can be written either way.
  const abs = path.resolve(home, raw.replace(/^~(?=$|[\\/])/, home));
  let real: string;
  try {
    real = realPath(abs);
  } catch {
    throw new VoiceControlError(`There is no folder ${abs}.`);
  }
  if (!fs.statSync(real).isDirectory()) throw new VoiceControlError(`${abs} is not a folder.`);
  if (!outsideHome && !isInside(real, realPath(home))) {
    throw new VoiceControlError(`${real} is outside the home folder, which needs the approval of the user (--outside-home).`);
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

/**
 * The top folder of the git repository holding `folder`, or null when it is not in one.
 * [Claude] It is a real path, because git writes it with forward slashes on Windows.
 */
export function repoRoot(folder: string): string | null {
  try {
    return realPath(git(folder, ['rev-parse', '--show-toplevel']));
  } catch {
    return null;
  }
}

export interface Workplace {
  cwd: string; // where Claude Code runs
  addDir?: string; // [Claude] a folder given to the session as an additional directory (when Claude Code runs in ~/jobs)
  repo?: string; // the git repository the folder is in, if any
  branch?: string; // its branch when the job started
  startCommit?: string; // its commit when the job started: where an undo goes back to
}

function gitOrNothing(cwd: string, args: string[]): string | undefined {
  try {
    return git(cwd, args) || undefined;
  } catch {
    return undefined;
  }
}

/**
 * Where a new job runs. No worktrees (decided 2026-11-15): a job works directly in the real folder, on
 * its current branch, and git is the undo, so the job records the repository's branch and commit.
 * - In a project repository (any repository other than the home folder's own): Claude Code runs in the
 *   folder itself. The repository must be trusted in Claude Code once; its subfolders inherit that.
 * - Anywhere else, home included: Claude Code runs in `jobsDir` (~/jobs, trusted once) with the folder
 * [Claude]   added as an additional directory (claudeArgs in session.ts says how).
 *   Claude Code never saves trust for the home folder ("home trust is
 *   session-only"), and the home config repository covers every folder under home that isn't a project.
 */
export function prepareWorkplace(folder: string, home: string, jobsDir: string): Workplace {
  const repo = repoRoot(folder);
  const vcs = repo ? { repo, branch: gitOrNothing(repo, ['branch', '--show-current']), startCommit: gitOrNothing(repo, ['rev-parse', '--verify', '--quiet', 'HEAD']) } : {};
  if (repo && path.relative(repo, realPath(home)) !== '') return { cwd: folder, ...vcs };
  fs.mkdirSync(jobsDir, { recursive: true });
  return isInside(folder, jobsDir) ? { cwd: folder, ...vcs } : { cwd: jobsDir, addDir: folder, ...vcs };
}
