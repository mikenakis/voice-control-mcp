// [Claude] The log file of the daemon, `daemon.log` in the state folder, which keeps the log where no console or journal
// [Claude] does, such as on Windows, where the tray application runs the daemon without a console window.

import fs from 'node:fs';

/** [Claude] The size beyond which the log file is renamed to `<file>.1`, replacing the previous `<file>.1`. */
export const LOG_FILE_MAX_BYTES = 10 * 1024 * 1024;

/**
 * [Claude] Returns a function that appends a line to `file`.
 * [Claude] Each line is appended with its own open and close, because the tray application on Windows appends its own
 * [Claude] lines to the same file.
 * [Claude] A line that can't be written is dropped, because a full disk or a locked file must not stop the daemon.
 */
export function logFile(file: string, maxBytes = LOG_FILE_MAX_BYTES): (line: string) => void {
  let size = fs.existsSync(file) ? fs.statSync(file).size : 0;
  return (line) => {
    try {
      if (size > maxBytes) {
        // [Claude] Rotate here rather than after the write, so that a failed rename is retried with the next line.
        fs.renameSync(file, `${file}.1`);
        size = 0;
      }
    } catch {
      // [Claude] Keep appending to the full file; the rename is retried with the next line.
    }
    try {
      const text = line + '\n';
      fs.appendFileSync(file, text);
      size += Buffer.byteLength(text);
    } catch {
      return;
    }
  };
}
