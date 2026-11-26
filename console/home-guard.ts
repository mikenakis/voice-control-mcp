// A job's PreToolUse hook for file edits: before a job changes a file in the home folder that the home
// config repository doesn't track yet, add that file and commit it, so its original version is saved
// (Alex's rule, 2026-11-15). Runs before the permission check, so it covers allowed edits too.
//
// Usage (set up by the daemon): node home-guard.ts <home> <job id>, hook input on stdin.
// Prints nothing when there is nothing to do or the original was saved; prints an "ask" decision when it
// won't or can't save the file (secrets, big files, a failed commit), so Alex decides.
// For shell commands that write (sed -i, mv, cp, rm, tee, >, ...) it saves the untracked home files the
// command names by absolute path (~/..., $HOME/..., /home/...); relative paths it can't see, and jobs are
// told to use the file tools for home files.
// [Claude] On Windows it also understands the PowerShell tool, its writing commands (Set-Content, Remove-Item, ...),
// [Claude] and the forms in which a command can name the home folder there (C:\Users\m, C:/Users/m, /c/Users/m,
// [Claude] $env:USERPROFILE, %USERPROFILE%).
// [Claude] A home folder that is not a git repository (as on Vega, unless Alex makes it one) is left alone.

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { realPath } from './folders.ts';

export const EDIT_TOOLS = new Set(['Write', 'Edit', 'MultiEdit', 'NotebookEdit']);
/** [Claude] The tools that run shell commands: Bash everywhere, PowerShell on Windows. */
export const SHELL_TOOLS = new Set(['Bash', 'PowerShell']);
export const MAX_SAVE_BYTES = 1_000_000;
/** Never copied into git: keys, keyrings, tokens. Relative to home. */
export const SECRET_PATHS = ['.ssh', '.gnupg', '.claude-bridge', '.claude.json', '.local/share/keyrings', '.pki', '.netrc', '.git-credentials'];
/** Claude Code's own state, not config: changed without saving first (and without asking). Relative to home. */
export const STATE_PATHS = ['.claude/history.jsonl', '.claude/todos', '.claude/shell-snapshots', '.claude/file-history', '.claude/statsig'];
// [Claude] Compare without regard to case on Windows, because its file names are not case-sensitive.
const under = (rel: string, list: string[], platform = process.platform) => {
  const r = platform === 'win32' ? rel.toLowerCase() : rel;
  return list.some((s0) => {
    const s = platform === 'win32' ? s0.toLowerCase() : s0;
    return r === s || r.startsWith(s + '/');
  });
};
/** Claude Code state: the listed paths and session transcripts (.claude/projects/<folder>/<id>.jsonl). Memory notes are config. */
export const isClaudeState = (rel: string) => under(rel, STATE_PATHS) || /^\.claude\/projects\/[^/]+\/[^/]+\.jsonl$/.test(rel);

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

/** [Claude] Whether two paths name the same folder (on Windows without regard to case or the kind of slash). */
const samePath = (a: string, b: string) => path.relative(a, b) === '';

/** [Claude] A path relative to home, with forward slashes, as git and the lists above write it. */
const relativeToHome = (homeReal: string, file: string) => path.relative(homeReal, file).split(path.sep).join('/');

/** Shell commands that can change a file: in-place edits, moves, copies, deletes, redirections. */
export const SHELL_WRITE = /\bsed\b[^|;&]*\s-[a-zA-Z]*i|\bperl\b[^|;&]*\s-[a-zA-Z]*i|\b(mv|cp|rm|tee|truncate|ln|install|unlink|chmod|shred)\b|\bdd\b[^|;&]*\bof=|>/;
/** [Claude] PowerShell cmdlets and cmd commands that can change a file, which matter only on Windows. */
export const WINDOWS_WRITE = /\b(Set-Content|Add-Content|Clear-Content|Out-File|Remove-Item|Move-Item|Copy-Item|Rename-Item|New-Item|del|erase|copy|move|ren|rename|xcopy|robocopy)\b/i;

/** [Claude] Whether a shell command can change a file. */
export const writes = (command: string, platform = process.platform) => SHELL_WRITE.test(command) || (platform === 'win32' && WINDOWS_WRITE.test(command));

const escapeRegex = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/**
 * Paths under home named in a shell command: ~/x, $HOME/x, ${HOME}/x, /home/<user>/x (absolute only).
 * [Claude] On Windows also C:\Users\m\x, C:/Users/m/x, /c/Users/m/x (Git Bash), $env:USERPROFILE\x and %USERPROFILE%\x.
 */
export function homePathsIn(command: string, home: string, platform = process.platform): string[] {
  const found = new Set<string>();
  if (platform !== 'win32') {
    const re = /(?:~|\$HOME|\$\{HOME\}|\/home\/[^/\s'"]+)\/[^\s'";|&<>()`]+/g;
    for (const m of command.matchAll(re)) {
      const p = m[0].replace(/^(~|\$HOME|\$\{HOME\})(?=\/)/, home).replace(/[.,]+$/, '');
      found.add(path.resolve(p));
    }
    // The home folder written out in full, wherever it lives.
    const literal = new RegExp(escapeRegex(home) + '\\/[^\\s\'";|&<>()`]+', 'g');
    for (const m of command.matchAll(literal)) found.add(path.resolve(m[0].replace(/[.,]+$/, '')));
    return [...found];
  }
  const w = path.win32;
  const forward = home.replace(/\\/g, '/');
  const gitBash = forward.replace(/^([A-Za-z]):/, (_, d: string) => `/${d.toLowerCase()}`);
  const prefixes = ['~', '$HOME', '${HOME}', '$env:USERPROFILE', '$env:HOME', '%USERPROFILE%', '$USERPROFILE', home, forward, gitBash].map(escapeRegex);
  const re = new RegExp(`(?:${prefixes.join('|')})[\\\\/][^\\s'";|&<>()\`]+`, 'gi');
  for (const m of command.matchAll(re)) {
    const p = m[0].replace(new RegExp(`^(?:${prefixes.join('|')})(?=[\\\\/])`, 'i'), home).replace(/[.,]+$/, '');
    found.add(w.resolve(p));
  }
  return [...found];
}

/** Before a writing shell command: save every existing, untracked home file it names (secrets and big files skipped). */
export function guardHomeShell(home: string, jobId: string, command: string): GuardResult {
  if (!writes(command)) return { action: 'none', why: 'not a writing shell command' };
  const homeReal = realPath(home);
  const rels: string[] = [];
  for (const p of homePathsIn(command, home)) {
    let file: string;
    try {
      file = realPath(p);
      if (!fs.statSync(file).isFile() || fs.statSync(file).size > MAX_SAVE_BYTES) continue;
    } catch {
      continue;
    }
    if (!isInside(file, homeReal) || samePath(file, homeReal)) continue;
    try {
      if (!samePath(realPath(git(path.dirname(file), ['rev-parse', '--show-toplevel'])), homeReal)) continue;
    } catch {
      continue;
    }
    const rel = relativeToHome(homeReal, file);
    if (under(rel, SECRET_PATHS) || isClaudeState(rel)) continue;
    try {
      git(homeReal, ['ls-files', '--error-unmatch', '--', rel]);
      continue; // already tracked
    } catch {
      rels.push(rel);
    }
  }
  if (!rels.length) return { action: 'none', why: 'no untracked home file named' };
  try {
    git(homeReal, ['add', '--force', '--', ...rels]);
    const names = rels.map((r) => `~/${r}`).join(', ');
    git(homeReal, ['commit', '--quiet', '--no-verify', '-m', `Save ${names} before job ${jobId} changes ${rels.length > 1 ? 'them' : 'it'}\n\nSaved by Claude Bridge, so the original can be restored.`, '--', ...rels]);
    return { action: 'saved', file: rels.join(', '), commit: git(homeReal, ['rev-parse', '--short', 'HEAD']) };
  } catch (e) {
    const detail = String((e as { stderr?: string }).stderr ?? e).trim().split('\n')[0];
    return { action: 'ask', reason: `${jobId} wants to run a command that may change files in your home folder, but saving their originals failed (${detail}). Allow it anyway?` };
  }
}

export function guardHomeEdit(home: string, jobId: string, tool: string, input: Record<string, unknown>): GuardResult {
  if (SHELL_TOOLS.has(tool)) return guardHomeShell(home, jobId, String(input.command ?? ''));
  if (!EDIT_TOOLS.has(tool)) return { action: 'none', why: 'not a file edit' };
  const raw = String(input.file_path ?? input.notebook_path ?? '');
  if (!raw) return { action: 'none', why: 'no file path' };
  const homeReal = realPath(home);
  let file: string;
  try {
    file = realPath(path.resolve(home, raw));
  } catch {
    return { action: 'none', why: 'a new file: no original to save' };
  }
  if (!fs.statSync(file).isFile()) return { action: 'none', why: 'not a file' };
  if (!isInside(file, homeReal) || samePath(file, homeReal)) return { action: 'none', why: 'outside the home folder' };

  let top: string;
  try {
    top = realPath(git(path.dirname(file), ['rev-parse', '--show-toplevel']));
  } catch {
    return { action: 'none', why: 'the home folder is not a git repository' };
  }
  if (!samePath(top, homeReal)) return { action: 'none', why: 'in a project repository, which is its own undo' };

  const rel = relativeToHome(homeReal, file);
  if (isClaudeState(rel)) return { action: 'none', why: "Claude Code's own state, not config" };
  try {
    git(homeReal, ['ls-files', '--error-unmatch', '--', rel]);
    return { action: 'none', why: 'already tracked' };
  } catch {
    // not tracked yet: save it below
  }
  if (under(rel, SECRET_PATHS)) {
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
if (process.argv[1] && realPath(fileURLToPath(import.meta.url)) === realPath(process.argv[1])) {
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
