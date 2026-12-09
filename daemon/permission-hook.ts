// [Claude] A job's PermissionRequest hook: hands the request to the Voice Control MCP daemon and waits for the answer
// [Claude] of the user.
// Usage (set up by the daemon): node permission-hook.ts <socket> <job id>, hook input on stdin.
// If the daemon can't be reached it prints nothing, so the normal permission dialog decides
// (on the phone, at claude.ai/code, or in the terminal).

import http from 'node:http';

const [socketPath, jobId] = process.argv.slice(2);

// If whatever started the hook goes away (Claude Code cancelled it), stop waiting: the closed
// connection tells the daemon the question was answered elsewhere.
// [Claude] Also check that the parent still runs, because on Windows an orphan keeps the id of its parent as ppid.
const parent = process.ppid;
const alive = (pid: number) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return (e as NodeJS.ErrnoException).code === 'EPERM';
  }
};
setInterval(() => {
  if (process.ppid !== parent || !alive(parent)) process.exit(0);
}, 1000).unref();
let input = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', (c) => (input += c));
process.stdin.on('end', () => {
  const req = http.request({ socketPath, path: `/permission/${encodeURIComponent(jobId)}`, method: 'POST', headers: { 'content-type': 'application/json' } }, (res) => {
    let body = '';
    res.setEncoding('utf8');
    res.on('data', (c) => (body += c));
    res.on('end', () => {
      try {
        const d = JSON.parse(body) as { behavior?: string; message?: string };
        if (res.statusCode !== 200 || (d.behavior !== 'allow' && d.behavior !== 'deny')) process.exit(0);
        const decision = d.behavior === 'allow' ? { behavior: 'allow' } : { behavior: 'deny', message: d.message ?? 'The answer was no.' };
        process.stdout.write(JSON.stringify({ hookSpecificOutput: { hookEventName: 'PermissionRequest', decision } }) + '\n');
      } catch {
        // no decision: the dialog decides
      }
      process.exit(0);
    });
  });
  req.on('error', () => process.exit(0));
  req.end(input || '{}');
});
