// [Claude] A hook of a job on Windows: appends the hook input (one JSON object) as one line to the events file of the
// [Claude] job, which the daemon tails.
// [Claude] It does what the shell hook `cat >> file; echo >> file` does on Orion, without a shell, because Claude
// [Claude] Code on Windows runs a hook without `args` through Git Bash or PowerShell, whichever it finds.
//
// [Claude] Usage (set up by the daemon): node append-event.ts <events file>, hook input on stdin.

import fs from 'node:fs';

const [file] = process.argv.slice(2);
const chunks: Buffer[] = [];
process.stdin.on('data', (c: Buffer) => chunks.push(c));
process.stdin.on('end', () => {
  // [Claude] Write the line in one call, so that the daemon never reads half of it with the newline of another.
  const text = Buffer.concat(chunks).toString('utf8').replace(/\r?\n/g, ' ').trim();
  fs.appendFileSync(file, `${text}\n`);
});
