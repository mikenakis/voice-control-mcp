// A job's PreToolUse hook for file edits: before a job changes a file in the home folder that the home
// config repository doesn't track yet, add that file and commit it, so its original version is saved
// (Alex's rule, 2026-11-15). Runs before the permission check, so it covers allowed edits too.
//
// Usage (set up by the daemon): node home-guard.ts <home> <job id>, hook input on stdin.
// Prints nothing when there is nothing to do or the original was saved; prints an "ask" decision when it
// won't or can't save the file (secrets, big files, a failed commit), so Alex decides.
// Limit: it sees the file tools (Write, Edit, MultiEdit, NotebookEdit), not shell commands; jobs are told
// to change home files with those tools only.

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const EDIT_TOOLS = new Set(['Write', 'Edit', 'MultiEdit', 'NotebookEdit']);
export const MAX_SAVE_BYTES = 1_000_000;
/** Never copied into git: keys, keyrings, tokens. Relative to home. */
export const SECRET_PATHS = ['.ssh', '.gnupg', '.claude-bridge', '.claude.json', '.local/share/keyrings', '.pki', '.netrc', '.git-credentials'];

export type GuardResult =
  | { action: 'none'; why: string }
  | { action: 'saved'; file: string; commit: string }
  | { action: 'ask'; reason: string };

function git(cwd: string, args: string[]): string {
  return execFileSync('git', ['-C', cwd, ...args], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

function isInside(child: string, parent: string): boolean {
  const rel = path.relative(parent, child);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}

export function guardHomeEdit(home: string, jobId: string, tool: string, input: Record<string, unknown>): GuardResult {
  if (!EDIT_TOOLS.has(tool)) return { action: 'none', why: 'not a file edit' };
  const raw = String(input.file_path ?? input.notebook_path ?? '');
  if (!raw) return { action: 'none', why: 'no file path' };
  const homeReal = fs.realpathSync(home);
  let file: string;
  try {
    file = fs.realpathSync(path.resolve(home, raw));
  } catch {
    return { action: 'none', why: 'a new file: no original to save' };
  }
  if (!fs.statSync(file).isFile()) return { action: 'none', why: 'not a file' };
  if (!isInside(file, homeReal) || file === homeReal) return { action: 'none', why: 'outside the home folder' };

  let top: string;
  try {
    top = fs.realpathSync(git(path.dirname(file), ['rev-parse', '--show-toplevel']));
  } catch {
    return { action: 'none', why: 'the home folder is not a git repository' };
  }
  if (top !== homeReal) return { action: 'none', why: 'in a project repository, which is its own undo' };

  const rel = path.relative(homeReal, file);
  try {
    git(homeReal, ['ls-files', '--error-unmatch', '--', rel]);
    return { action: 'none', why: 'already tracked' };
  } catch {
    // not tracked yet: save it below
  }
  if (SECRET_PATHS.some((s) => rel === s || rel.startsWith(s + '/'))) {
    return { action: 'ask', reason: `${jobId} wants to change ~/${rel}, which holds secrets, so the bridge won't copy it into the home repository. Allow the change without saving the original?` };
  }
  const size = fs.statSync(file).size;
  if (size > MAX_SAVE_BYTES) {
    return { action: 'ask', reason: `${jobId} wants to change ~/${rel} (${Math.round(size / 1000)} kB), too big to save in the home repository first. Allow the change without saving the original?` };
  }
  try {
    git(homeReal, ['add', '--force', '--', rel]);
    // Commit only this file, whatever else is staged.
    git(homeReal, ['commit', '--quiet', '--no-verify', '-m', `Save ~/${rel} before job ${jobId} changes it\n\nSaved by Claude Bridge, so the original can be restored.`, '--', rel]);
    return { action: 'saved', file: rel, commit: git(homeReal, ['rev-parse', '--short', 'HEAD']) };
  } catch (e) {
    const detail = String((e as { stderr?: string }).stderr ?? e).trim().split('\n')[0];
    return { action: 'ask', reason: `${jobId} wants to change ~/${rel}, but saving its original in the home repository failed (${detail}). Allow the change anyway?` };
  }
}

// As a hook script.
if (process.argv[1] && fileURLToPath(import.meta.url) === fs.realpathSync(process.argv[1])) {
  const [home, jobId] = process.argv.slice(2);
  let stdin = '';
  process.stdin.setEncoding('utf8');
  process.stdin.on('data', (c) => (stdin += c));
  process.stdin.on('end', () => {
    let r: GuardResult;
    try {
      const h = JSON.parse(stdin || '{}') as { tool_name?: string; tool_input?: Record<string, unknown> };
      r = guardHomeEdit(home, jobId, h.tool_name ?? '', h.tool_input ?? {});
    } catch (e) {
      r = { action: 'ask', reason: `The bridge couldn't check whether this file's original needs saving (${(e as Error).message}). Allow the change anyway?` };
    }
    if (r.action === 'ask') {
      process.stdout.write(JSON.stringify({ hookSpecificOutput: { hookEventName: 'PreToolUse', permissionDecision: 'ask', permissionDecisionReason: r.reason } }) + '\n');
    } else if (r.action === 'saved') {
      process.stderr.write(`saved ~/${r.file} as ${r.commit}\n`);
    }
    process.exit(0);
  });
}
