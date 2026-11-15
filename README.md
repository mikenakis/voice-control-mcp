# Claude Bridge

Voice Claude driving Claude Code on Orion through a Cloudflare relay. The design, decisions and
build plan live in the Claude Doc "Claude Bridge"; `spike/FINDINGS.md` holds the build step 1 results.

## Console part (build step 2)

Needs Node.js 26+ (it runs the TypeScript directly) and Claude Code logged in with a claude.ai account.

```sh
bin/claude-bridge daemon                              # keep running; owns the jobs
bin/claude-bridge send -w "summarize my notes"         # new job in the home folder, follow it
bin/claude-bridge send -f ~/projects/app -w "fix the failing test"   # in a repo: own worktree
bin/claude-bridge send -j j3 -w "now add a test"       # continue job j3
bin/claude-bridge status [job] [-w] | list | answer yes|no [job] | stop [job]
```

- One job works at a time. Each job is an interactive `claude --remote-control` session, so it also
  shows in the Claude app, where it can be watched and answered too.
- A job in a git repository runs in `<repo>/.claude/worktrees/bridge-<id>` on branch `bridge/<id>`.
- Permission questions wait for `answer yes|no`, or are asked in the terminal with `-w`. An answer
  given in the Claude app first wins, and the bridge drops the question.
- A job's reply that ends with `QUESTION: ...` marks the job as asking.
- A job for a folder that isn't in a repository (home is the default) starts in `~/jobs` with that
  folder added (`--add-dir`): Claude Code never saves trust for the home folder itself.
- Folders outside home need `--outside-home`. Claude Code asks once per git repository, and once for
  `~/jobs`, whether to trust it. The bridge doesn't answer that: open `claude` there once in a terminal.
- State: `~/.claude-bridge/` (jobs.json, events, the owner-only socket); `BRIDGE_STATE_DIR` overrides it.

`npm test` runs the tests (a fake Claude Code); `npm run typecheck` checks types.
