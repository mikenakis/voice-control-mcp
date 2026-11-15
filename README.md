# Claude Bridge

Voice Claude driving Claude Code on Orion through a Cloudflare relay. The design, decisions and
build plan live in the Claude Doc "Claude Bridge"; `spike/FINDINGS.md` holds the build step 1 results.

## Console part (build step 2)

Needs Node.js 26+ (it runs the TypeScript directly) and Claude Code logged in with a claude.ai account.

```sh
bin/claude-bridge daemon                              # keep running; owns the jobs
bin/claude-bridge send -w "summarize my notes"         # new job in the home folder, follow it
bin/claude-bridge send -f ~/projects/app -w "fix the failing test"   # works in the repo itself
bin/claude-bridge send -j j3 -w "now add a test"       # continue job j3
bin/claude-bridge status [job] [-w] | list | answer yes|no [job] | stop [job]
```

- One job works at a time. Each job is an interactive `claude --remote-control` session, so it also
  shows in the Claude app, where it can be watched and answered too.
- No worktrees: a job works directly in the real folder, on the current branch, and git is the undo.
  A job records its repository, branch and starting commit, and is told not to rewrite history, switch
  branches, stash, or discard changes it didn't make. One job at a time, so jobs can't collide.
- Permission questions wait for `answer yes|no`, or are asked in the terminal with `-w`. An answer
  given in the Claude app first wins, and the bridge drops the question.
- A job's reply that ends with `QUESTION: ...` marks the job as asking.
- A job in a project repository (under `~/projects`) runs in that folder. A job anywhere else, home
  included, starts in `~/jobs` with its folder added (`--add-dir`): Claude Code never saves trust for
  the home folder itself.
- Folders outside home need `--outside-home`. Claude Code asks once per project repository, and once
  for `~/jobs`, whether to trust it. The bridge doesn't answer that: open `claude` there once in a terminal.

## Home config repository

`~` is a git repository for config files only. Its `.gitignore` ignores everything (`/*`); a config
file is tracked only when listed there with `!`. Project repositories under `~/projects` stay separate
(ignored by the home repository). Tracked now: `.bashrc`, `.profile`, `.gitconfig`,
`.claude/settings.json`, and `.claude/CLAUDE.md` once it exists.

Before a job changes a home file the home repository doesn't track yet, the bridge commits that file
first ("Save ~/<file> before job jN changes it"), so its original can be restored
(`console/home-guard.ts`, a PreToolUse hook on Write, Edit, MultiEdit and NotebookEdit). It runs
before the permission check, so allowed edits are covered too. It doesn't copy secrets (`~/.ssh`,
`~/.gnupg`, the bridge's token and the like) or files over 1 MB into git: those edits are asked about
instead. It can't see shell commands, so jobs are told to change home files only with the edit tools.
- State: `~/.claude-bridge/` (jobs.json, events, the owner-only socket); `BRIDGE_STATE_DIR` overrides it.

## Cloud part (build step 3, local only so far)

A Cloudflare Worker (`cloud/`) with one Durable Object, the hub. Voice Claude calls the MCP endpoint
`/mcp`; the hub forwards each tool call over the daemon's outbound WebSocket (`/agent`) and answers well
under voice mode's 30 s limit. Tools: `send_to_claude_code`, `get_job_status`, `anything_waiting`,
`answer` (`shared/protocol.ts`).

Sign-in (build step 4): `/mcp` takes OAuth 2.1 bearer tokens only (`@cloudflare/workers-oauth-provider`).
The Worker is the authorization server for the Claude connector: a consent page, then GitHub sign-in,
and only GitHub accounts whose numeric id is in `ALLOWED_GITHUB_IDS` get a token (ids, because a
username can be renamed and taken by someone else). The id is checked again on every MCP request, so
removing it cuts off existing tokens. Tokens may only go to redirect URIs on `ALLOWED_REDIRECT_HOSTS`
(claude.ai and claude.com by default). The Worker keeps no GitHub token. `/agent` (Orion) uses
`AGENT_TOKEN`; `/health` is open.

Local run: a GitHub OAuth app with callback `http://localhost:8787/callback`, then `cloud/.dev.vars`
(never committed):

```sh
AGENT_TOKEN=<output of bin/claude-bridge token>
PUBLIC_URL=http://localhost:8787
GITHUB_CLIENT_ID=<the OAuth app's client id>
GITHUB_CLIENT_SECRET=<its client secret>
ALLOWED_GITHUB_IDS=<numeric GitHub user ids, comma-separated>
ALLOWED_REDIRECT_HOSTS=claude.ai,claude.com,localhost,127.0.0.1   # localhost only for local tests
```

```sh
npm run dev:cloud                                      # wrangler dev on 127.0.0.1:8787
bin/claude-bridge daemon --relay ws://127.0.0.1:8787/agent
node spike/oauth-test-client.ts                        # plays the Claude connector: sign in, call /mcp
```

Without the GitHub settings the Worker refuses sign-in and `/mcp` (503); `/agent` and `/health` still work.

`npm test` runs the tests (a fake Claude Code); `npm run typecheck` checks both halves.
