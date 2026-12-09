// [Claude] Where the claude executable is, for the job sessions and the version check.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

/**
 * [Claude] Returns the path of the claude executable: the one of the native installer in ~/.local/bin if it is there,
 * [Claude] else, on Windows, the first claude.exe on the PATH, else the bare name, which the system looks up.
 * [Claude] On Windows only an .exe will do, because ConPTY starts the program without a shell, and a claude.cmd
 * [Claude] (from an npm install) needs one.
 */
export function findClaude(home = os.homedir(), platform = process.platform, envPath = process.env.PATH ?? process.env.Path ?? ''): string {
  if (platform !== 'win32') return [path.join(home, '.local/bin/claude')].find((p) => fs.existsSync(p)) ?? 'claude';
  const dirs = [path.win32.join(home, '.local', 'bin'), ...envPath.split(';').filter(Boolean)];
  return dirs.map((d) => path.win32.join(d, 'claude.exe')).find((p) => fs.existsSync(p)) ?? 'claude.exe';
}
