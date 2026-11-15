// Notices when Claude Code's version changes (build step 7). The bridge relies on Claude Code's screen
// text, hooks and flags, so an update can break it; after a change, voice Claude hears about it once.

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const CLAUDE = [path.join(os.homedir(), '.local/bin/claude')].find((p) => fs.existsSync(p)) ?? 'claude';

/** "2.1.325 (Claude Code)" → "2.1.325"; undefined if claude can't be run. */
export function claudeVersion(): string | undefined {
  try {
    const out = execFileSync(CLAUDE, ['--version'], { encoding: 'utf8', timeout: 20_000 }).trim();
    return out.match(/\d+\.\d+\.\d+\S*/)?.[0] ?? (out || undefined);
  } catch {
    return undefined;
  }
}

/**
 * Compares the current version with the one last seen (kept in `file`). Returns a notice when it
 * changed, and records the new version. The first run only records.
 */
export function checkVersion(file: string, current: string | undefined): string | undefined {
  if (!current) return undefined;
  const last = fs.existsSync(file) ? fs.readFileSync(file, 'utf8').trim() : undefined;
  if (last === current) return undefined;
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, current + '\n');
  if (!last) return undefined;
  return `Claude Code was updated from ${last} to ${current}. The bridge depends on how Claude Code behaves, so if a job acts oddly, that's the first thing to suspect.`;
}
