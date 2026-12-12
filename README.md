# Voice Control MCP

Voice Claude (the Claude app, in voice mode) driving Claude Code on your own machines, Linux or Windows, through an
MCP server on Cloudflare. `spike/FINDINGS.md` holds the results of the first experiments.

Designation: claude-first. Claude commits and pushes changes here without asking.

Voice Control MCP has two parts:

- **The MCP server on Cloudflare** (`crates/mcp-server/`): a Cloudflare Worker, written in Rust and compiled to
  WebAssembly, that voice Claude reaches as a custom connector. It signs voice Claude in, and passes each tool call on
  to the machine it is for.
- **The daemon** (`crates/daemon/`), one on each machine: the Rust program `voice-control-mcp`, which runs next to
  Claude Code, keeps an outbound WebSocket open to the MCP server, and runs the work of voice Claude as Claude Code
  sessions (jobs). It is called the daemon because on Linux it runs as one, a systemd user service. On Windows it is
  the same program, but it does not run as a service: it starts at logon and shows its state with an icon in the
  notification area (see "The daemon on Windows" for why). The same program is also the command-line tool, the hooks
  of the jobs, `voice-control-progress`, and the tool that deploys the MCP server.
- **The shared crate** (`crates/shared/`): the configuration and the protocol between the two, with every text that
  voice Claude sees.

Everything that is particular to one owner of Voice Control MCP (their name, their machines, their domain, their
secrets) is kept out of this repository, in the state folder `~/.voice-control-mcp` of each machine; the configuration
file `~/.voice-control-mcp/config.json` holds the names (see step 1 below).

## Setting up your own Voice Control MCP

This is for someone starting from scratch, with their own Cloudflare account and domain, their own GitHub sign-in
app, their own claude.ai account and their own machines. You need:

- A Cloudflare account (the free plan is enough) with a domain whose DNS Cloudflare manages, because the MCP server is
  served on a subdomain of it, such as `voice-control-mcp.example.com`.
- A GitHub account. Only the GitHub accounts that you list may sign in to Voice Control MCP.
- A claude.ai account (a plan that includes Claude Code), for voice Claude and for Claude Code.
- At least one machine to run Claude Code on: Linux (with systemd) or Windows. Each machine needs:
  - Rust, from [rustup](https://rustup.rs) (stable), with a C compiler for the cryptography library (on Linux the
    `build-essential` package or its like; on Windows the Visual Studio Build Tools, which rustup offers to install);
  - git;
  - Claude Code from the native installer (step 4);
  - on Windows, Git for Windows (Git Bash).

In the steps below, replace `voice-control-mcp.example.com` with your subdomain. Steps 1 to 3 are done once, on your
main machine (the one that is always on, if you have one); step 4 and step 5 are done on every machine.

### 1. Clone the repository and write the configuration

```sh
git clone https://github.com/mikenakis/voice-control-mcp.git ~/projects/voice-control-mcp
cd ~/projects/voice-control-mcp
cargo build --release
cargo test
```

The systemd unit expects the clone at `~/projects/voice-control-mcp`; if you put it elsewhere, change the paths in
`deploy/voice-control-mcp.service`.

Write the configuration, `~/.voice-control-mcp/config.json` (the environment variable `VOICE_CONTROL_CONFIG_FILE` names
another file); `crates/shared/sample-config.json` is a sample:

```json
{
  "domain": "voice-control-mcp.example.com",
  "user": "Alex",
  "serverSubject": "Alex's Claude Code on his always-on Linux machine (Orion)",
  "defaultMachine": "orion",
  "machines": {
    "orion": { "name": "Orion", "prefix": "j", "description": "the always-on Linux machine" },
    "vega": { "name": "Vega", "prefix": "m", "description": "the Windows machine, where the user starts Voice Control MCP when wanted" }
  },
  "extraAllow": ["mcp__github"],
  "remoteControl": false
}
```

- `domain` is your subdomain, on which `bin/voice-control-mcp deploy` serves the MCP server and to which the daemons
  connect (`wss://<domain>/agent`); the repository names no domain. Without it, nothing can be deployed and each daemon
  serves only its own terminal.
- `user` is how the texts of Voice Control MCP name you: the instructions given to each job, the instructions of the
  connector (through `serverSubject`), and some messages. The guidance for voice Claude (the listing of the actions)
  calls you "the user" instead of naming you. Default: "the user".
- `machines` lists your machines, as an object with one entry per machine. Default: one machine, `main`, named
  "the main machine", with the prefix `j`. The key of each entry is the name that `VOICE_CONTROL_MACHINE` takes on that
  machine: a lowercase word (letters, digits and dashes, starting with a letter). Each entry has:
  - `name` (required): how voice Claude names the machine in a sentence (`Vega`, or `the desktop`), at most 40
    characters.
  - `prefix` (required): one lowercase letter that the internal job names of the machine start with, different on
    each machine.
  - `description` (optional): what voice Claude is told about the machine, such as what it is and when it is
    connected. Write it without your name (`the always-on Linux machine`), because the guidance for voice Claude
    calls you "the user".
  - `skipPermissions` (optional, true or false): makes the jobs of the machine run Claude Code with
    `--dangerously-skip-permissions` instead of auto mode, so that no tool call waits for a permission question or
    is refused by the auto-mode classifier; the deny rules still hold, and so do the hooks. Voice Control MCP also
    passes `skipDangerousModePermissionPrompt` in the settings of the job, because otherwise Claude Code shows a
    warning at start that waits for an answer in the terminal. Default: false.
- `defaultMachine` is the machine that gets new work when you don't name one. It is also the default of
  `VOICE_CONTROL_MACHINE`. It must be one of the keys of `machines`. Default: the first machine.
- `serverSubject` is what the instructions of the connector say that it gives access to. Default: "Claude Code on
  the machines of" followed by `user`.
- `extraAllow` holds permission rules that every job gets, in addition to those of `deploy/job-permissions.json`,
  such as the MCP servers of your own connectors. Default: none.
- `remoteControl` (true or false) makes every job run with Remote Control (`claude --remote-control`). Turning it
  on lets you watch and drive each job from the Claude app and from claude.ai/code, for oversight: you can read
  along, type messages and answer permission questions there. The cost is that the Claude app then sends your
  phone a notification every time a job finishes a turn. Default: false.

Copy the same file to every machine. The daemon reads it when it starts, and the MCP server gets it when it is
deployed (step 3). Settle `user` and `serverSubject` before you add the connector in the Claude app (step 6): they are
part of the instructions of the connector, and the Claude app forgets the "always allow" permission of its tools
whenever their definition changes.

### 2. Make the GitHub sign-in app

In GitHub, open Settings → Developer settings → OAuth Apps → New OAuth App, and fill in:

- Application name: anything, such as "Voice Control MCP".
- Homepage URL: `https://voice-control-mcp.example.com`
- Authorization callback URL: `https://voice-control-mcp.example.com/callback`

Keep its client ID, and generate a client secret and keep it too. Then find the numeric id of each GitHub account
that may sign in, with `gh api users/<username> --jq .id` or at `https://api.github.com/users/<username>`.
Voice Control MCP checks ids, not usernames, because a username can be renamed and then taken by someone else.

### 3. Deploy the MCP server to Cloudflare

Make a Cloudflare API token that may edit Workers scripts, Workers KV storage and the DNS and Workers routes of your
domain, and keep it in your password manager. The deploy takes it from the environment variable `CLOUDFLARE_API_TOKEN`
only, never from a file, so give it to the deploy command alone, straight from the password manager (on the NUC:
`CLOUDFLARE_API_TOKEN=$(get-keeshare-secret "cloudflare.com API token") bin/voice-control-mcp deploy`; on Mistletoe:
`cloudflare-api run bin/voice-control-mcp.cmd deploy`). Put the id of your Cloudflare account in
`~/.voice-control-mcp/cloudflare-account-id` (or `CLOUDFLARE_ACCOUNT_ID`). The config file names no account, and no id
of the store that the MCP server keeps sign-ins in: the first deploy creates that store, and later deploys keep it.

Make the agent token, with which the daemons of your machines sign in to the MCP server: a random single word of at
least 20 characters, kept in your password manager (KeePass, in the entry "Voice Control MCP agent token", with the URL
`https://agent-token.voice-control-mcp.worker-secret`). Then deploy (with `CLOUDFLARE_API_TOKEN` given as above):

```sh
rustup target add wasm32-unknown-unknown   # once
bin/voice-control-mcp deploy               # builds the MCP server and deploys it on "domain" of config.json
<command that prints the agent token> | bin/voice-control-mcp deploy --secret AGENT_TOKEN
bin/voice-control-mcp deploy --secret GITHUB_CLIENT_ID       # paste the client ID
bin/voice-control-mcp deploy --secret GITHUB_CLIENT_SECRET   # paste the client secret
bin/voice-control-mcp deploy --secret ALLOWED_GITHUB_IDS     # the numeric ids, comma-separated
```

The deploy needs no Node.js and no Wrangler: it builds the crate to WebAssembly, runs `wasm-bindgen` (installing the
version that `Cargo.lock` names, the first time), downloads the one JavaScript library the Worker uses
(`@cloudflare/workers-oauth-provider`, at a fixed version, refused unless its checksum matches), and uploads the Worker
through the API of Cloudflare, with a small handwritten entry module (`crates/mcp-server/entry.js`). It gives the MCP
server the configuration as the variable `VOICE_CONTROL_CONFIG`, so deploy again after every change to `config.json`.
`--script` and `--domain` deploy a second copy, such as one for testing.

`https://voice-control-mcp.example.com/health` now answers, and shows every machine as offline.

### 4. Prepare Claude Code on each machine

On every machine:

1. Install Claude Code with the native installer: on Linux `curl -fsSL https://claude.ai/install.sh | bash`, on
   Windows (in PowerShell) `irm https://claude.ai/install.ps1 | iex`. The daemon looks for `claude` in
   `~/.local/bin`, where the native installer puts it, and then on the PATH.
2. Log in to your own claude.ai account: run `claude`, choose to sign in with your claude.ai account, and finish the
   sign-in in the browser. Jobs use this login; when it expires, a job fails with the reason, and running `claude`
   once more to log in again is the fix.
3. Make the folder `~/jobs`, run `claude` once in it and accept the question whether to trust it. Jobs outside git
   repositories start there. Do the same in each git repository that jobs will work in: Voice Control MCP doesn't
   answer that question for you.
4. Add this rule to `~/.claude/CLAUDE.md`, so that you hear what a job is doing while it works:

   ```markdown
   When you run as a Voice Control MCP job (the environment variable `VOICE_CONTROL_JOB` is set), run
   `voice-control-progress "<short note>"` at the start of each step of the work, saying in a few plain words what you
   are about to do, in the present tense.
   ```

5. Read `deploy/job-permissions.json`, the permission rules that every job gets. As committed, they allow every tool
   and ask about nothing, and git is the undo; narrow them if you want jobs to ask first (see "Safeguards").

### 5. Run the daemon on each machine

On every machine other than the main one, clone the repository and build it as in step 1, copy
`~/.voice-control-mcp/config.json` from the main machine to the same place.

On every machine, set the environment variable `VOICE_CONTROL_AGENT_TOKEN_COMMAND` of the daemon to a command that
prints the agent token from the password manager; the daemon runs it (through `sh -c` on Linux, `cmd /c` on Windows)
each time it starts, and refuses to start without it. No copy of the token is kept in a file. On Linux the service file
sets it (`get-keeshare-secret 'Voice Control MCP agent token'`); on Windows it goes in the user environment, which the
daemon reads each time it starts:

```powershell
[Environment]::SetEnvironmentVariable('VOICE_CONTROL_AGENT_TOKEN_COMMAND', 'dotnet run --file C:\Users\Michael\Documents\Dev\Dotnet\Main\trinkets\cloudflare-api\cloudflare-api.cs -- get-secret voice-control-mcp AGENT_TOKEN', 'User')
```

When KeePassXC is locked as the daemon starts on Windows, KeePassXC shows its unlock dialog, and the daemon waits
until it is unlocked.

The daemon connects to `wss://<domain>/agent` (`--server` or the environment variable `VOICE_CONTROL_SERVER_URL`
override it). It writes its log to `~/.voice-control-mcp/daemon.log` as well as to its standard output, and renames
the file to `daemon.log.1` when it grows over 10 MB.

#### On Linux

The daemon runs as a systemd user service. Tell it its machine name with a drop-in,
`~/.config/systemd/user/voice-control-mcp.service.d/local.conf` (not needed on the default machine):

```ini
[Service]
Environment=VOICE_CONTROL_MACHINE=orion
```

```sh
systemctl --user link ~/projects/voice-control-mcp/deploy/voice-control-mcp.service
systemctl --user enable --now voice-control-mcp
loginctl enable-linger                     # so that it starts at boot, without a login
journalctl --user -u voice-control-mcp -f      # its log
```

#### On Windows

The daemon starts at logon. From the repository folder:

1. Build with `cargo build --release` (step 1).
2. Make the daemon start at logon, with the name of the machine as its argument, by adding a value to the Run key of
   the user (in PowerShell, from the repository folder):

   ```powershell
   Set-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Run 'Voice Control MCP' "`"$PWD\target\release\voice-control-mcp.exe`" daemon vega"
   ```

   If Claude Code does this from the Claude desktop app, the write lands in the private registry of the app, so it
   must run the command outside the app.
3. Start `target\release\voice-control-mcp.exe daemon vega` (or log on again). It copies itself to
   `~\.voice-control-mcp\bin` and runs from there, so that a build can replace the program in `target\release`.

Claude Code on the Windows machine can do these steps.

`https://voice-control-mcp.example.com/health` now shows each machine whose daemon runs as online.

### 6. Add the connector in the Claude app

In claude.ai, open Settings → Connectors → Add custom connector, give it a name (such as "Voice Control MCP") and the
URL `https://voice-control-mcp.example.com/mcp`. Connecting it opens a consent page of the MCP server, then the GitHub
sign-in. In the settings of the connector, allow both tools always, so that voice mode doesn't ask before every call.
The connector then shows in the Claude app on your phone too, signed in with the same claude.ai account.

Add the permission rule of the connector to `extraAllow` in the configuration, so that jobs may use it too:
`mcp__claude_ai_` followed by the name you gave the connector, with spaces as underscores
(`mcp__claude_ai_Voice_Control_MCP` for "Voice Control MCP"), then copy the configuration to every machine and
restart the daemons.

Then, in a voice conversation with Claude, ask it to have Claude Code on one of your machines do something.

### 7. Push notifications (optional)

The daemon can tell your phone when a job finishes, asks something, needs a yes or no, fails or looks stuck, through
[ntfy](https://ntfy.sh). Run `bin/voice-control-mcp ntfy` on your main machine: it makes a random topic, prints its
address and sends a test notification. Subscribe to that address in the ntfy app, then restart the daemon with
`bin/voice-control-mcp restart`. On your other machines, copy `~/.voice-control-mcp/ntfy-topic` from the main machine
and restart their daemons.

## The daemon

Needs the release build (`cargo build --release`) and Claude Code logged in with a claude.ai account.

```sh
bin/voice-control-mcp daemon                              # keep running; owns the jobs
bin/voice-control-mcp send -w "summarize my notes"         # new job in the home folder, follow it
bin/voice-control-mcp send -f ~/projects/app -w "fix the failing test"   # works in the repo itself
bin/voice-control-mcp send -j j3 -w "now add a test"       # continue job j3
bin/voice-control-mcp status [job] [-w] | list | answer yes|no [job] | stop [job]
```

- One job works at a time. Each job is an interactive `claude` session in a pseudo-terminal. With
  `remoteControl` in the configuration, it runs with `--remote-control`, so it also shows in the Claude app.
- Only the latest job is kept: starting a job deletes every other job, with its events, settings and screen files,
  and the daemon keeps only the latest job when it starts. Job names stay inside Voice Control MCP: voice Claude speaks
  only of the machine and its current work (see "The MCP server on Cloudflare").
- No worktrees: a job works directly in the real folder, on the current branch, and git is the undo.
  A job records its repository, branch and starting commit, and is told not to rewrite history, switch
  branches, stash, or discard changes it didn't make. Before it works in any git repository, a job is told to run
  `git status` there and to report uncommitted changes it didn't make (leftovers of an earlier job or of manual
  work) before doing anything else. One job at a time, so jobs can't collide.
- A message sent to a job while its turn runs is typed into its session, where Claude Code queues it, as when
  someone types into a working Claude Code. Voice Control MCP reports it as queued (`queued: true` from the daemon,
  "Queued" to voice Claude). Claude Code hands it to the running turn after its next tool call, or runs it as a
  turn of its own once the running turn ends. No hook event tells which, so at the end of each turn Voice Control MCP
  reads the transcript of the session to see whether the turn took in every queued message. If it didn't, the
  job keeps working and the reply is held back until the next turn ends. Stopping a job with queued messages
  drops them (Up, then Ctrl+C), because Esc would make Claude Code run them at once. New work, and anything
  for a job that waits for a yes or no, is still refused while a job is busy.
- Permission questions wait for `answer yes|no`, or are asked in the terminal with `-w`. With Remote
  Control, an answer given in the Claude app first wins, and Voice Control MCP drops the question.
- A job's reply that ends with `QUESTION: ...` marks the job as asking. Jobs are told to ask that way for
  anything they need from the user (an action too, like unlocking something), because only events like a
  question end the wait of voice Claude. `voice-control-progress` refuses a note that looks like a request (it ends
  with a question mark, says "please", or starts with the name of the user and a comma) and tells the job to end
  its turn with `QUESTION:` instead.
- A turn that Claude Code ends with an API error (logged out, usage limit, service error) fails the job
  with the reason, through the StopFailure hook, and closes its session, so the next message starts a new
  process that reads the login again. A turn that ends unreported fails the job too: Claude Code's
  `idle_prompt` notification while the job is working, which Claude Code sends only when no turn is running
  (not during a long build or long thinking) and its prompt has waited a minute for input.
- A signal from Claude Code that Voice Control MCP doesn't understand (an unknown hook event, an unknown
  notification type, an unreadable event line) fails the running job with the reason; for a job that
  isn't running, the user is told through a push notification and at the next call of voice Claude.
- With an ntfy topic, every job that finishes, asks something, needs a yes or no or fails sends a push notification,
  including a turn cut off by a restart of Voice Control MCP (sent when the daemon starts again), and so does a working
  job that has shown no activity for 10 minutes (once; it is never stopped automatically).
- A job in a project repository (any git repository other than the home config repository) runs in that folder. A
  job anywhere else, home included, starts in `~/jobs` with its folder added (`--add-dir`): Claude Code never saves
  trust for the home folder itself.
- Folders outside home need `--outside-home`. Claude Code asks once per project repository, and once
  for `~/jobs`, whether to trust it. Voice Control MCP doesn't answer that: open `claude` there once in a terminal.

## Safeguards

Every job gets allow / ask / deny rules from `deploy/job-permissions.json`, read at each job start (edit
it and the next job uses it; a missing or broken file stops jobs from starting), plus the rules in `extraAllow` of
the configuration.

- **Nothing is prohibited:** the deny list is empty.
- **Nothing asks:** the ask list is empty and no hook asks. Force pushes, destructive `sudo` commands, `ssh` / `scp`
  / `sftp` anywhere, mail, Drive shares and edits to the permission settings all go through. Rules of conduct that
  are not permission rules still hold, such as those in `~/.claude/CLAUDE.md`.
- **Allow:** every tool and the common claude.ai connectors: reads, edits, any shell command, web fetches and
  searches, Artifacts, and the Google, Claude Docs and Cloudflare browser connectors. The connector of Voice Control
  MCP itself goes in `extraAllow`, because its permission rule depends on the name you give it in claude.ai
  (`mcp__claude_ai_Voice_Control_MCP` for a connector named "Voice Control MCP").
- Jobs run in auto mode (`crates/daemon/src/session.rs`), so the auto mode classifier can still block an action it
  judges dangerous; it blocks rather than asks. The PermissionRequest hook stays in place for any question
  Claude Code raises on its own. git is the undo. On a machine with `skipPermissions` in the configuration, jobs
  run with `--dangerously-skip-permissions` instead, so the classifier blocks nothing there.

**Confirming by voice** (in voice Claude's instructions, `crates/shared/src/protocol.rs`): for each permission
question voice Claude says what is about to happen in as few words as possible, at most eight, naming
what it affects, then "please confirm", and sends yes when the user agrees; a plain "yes" is enough.

Bash rules match command prefixes: a reworded command can slip past one, so the rules are a seatbelt
and git is the undo.

## Home config repository

If `~` is a git repository for config files only (its `.gitignore` ignores everything with `/*`, and a config
file is tracked only when listed there with `!`), jobs in the home folder are told that they work in that repository,
so that git is how their changes to tracked files are undone. Voice Control MCP itself never commits anything there:
a change to a file the repository doesn't track can't be undone. Project repositories under `~/projects` stay separate
(ignored by the home repository).

- State: `~/.voice-control-mcp/` (config.json, jobs.json, events, the owner-only socket);
  `VOICE_CONTROL_STATE_DIR` overrides it.

## The MCP server on Cloudflare

A Cloudflare Worker (`crates/mcp-server/`, Rust compiled to WebAssembly, on the `worker` crate) with one Durable Object, `Relay`, which holds the connections of the daemons.
Voice Claude calls the MCP endpoint `/mcp`; the MCP server forwards each call over the outbound WebSocket of the daemon
(`/agent`) and answers well before claude.ai gives up on a tool call (about 270 s).

The server offers two tools, `multitool` and `wait`, whose names, descriptions, parameters and server
instructions never change, because the Claude app resets the "always allow" permission of a tool whenever its
definition changes. The server instructions name the user and `serverSubject` of the configuration, so those must stay
as they were when the connector was added. `multitool` takes `action` and `parameters`; its actions are
`send_to_claude_code`, `get_status`, `anything_waiting`, `answer` and `stop` (`actions` in
`crates/shared/src/protocol.rs`). `wait` has no actions: it is the long wait, and takes only `machine`. The wait has a
tool of its own because claude.ai runs one call of a tool at a time: while `wait` waits, voice Claude can still call
`multitool`.

Voice Claude never hears of jobs: it sends things to a machine and hears back from it, and every reply speaks of
the machine ("Orion finished. ..."). Each machine keeps only its current work, plus a warm session for a fast
start. Voice Claude decides whether a message goes on with the current work or is new work (`new_work`), and asks
the user when unsure; new work replaces the current work, and a message for another folder than that of the
current work is always new work.

`multitool` also takes `list_actions`, which returns the guidance for voice Claude
(`listing_preamble`), every action with the JSON schema of its parameters, and the tool `wait`. The MCP server answers
`list_actions` itself, and checks the parameters of every other call against the schema of its action, or of `wait`
(unknown ones are refused, and the error repeats the schema; an attempt to wait through `multitool` is pointed to
`wait`) before forwarding the call to a machine. `wait` also takes the old form of its calls (`action`
`wait_for_machine` with `parameters`), because claude.ai keeps the tool definitions that a conversation started with. Actions of `multitool` can be added or changed freely; the tool
definitions (`tools`, `server_instructions`) must stay as they are.
`crates/shared/tests/texts.rs` pins every text that voice Claude sees, for the sample configuration, so that none of
them changes by accident.

The tools are marked read-only (`readOnlyHint`), though three actions act,
because the Claude app's voice mode asks for approval on every call to any other tool, despite
"always allow"; the safeguards are the job permission rules and the yes or no questions on the machines.
Since the app may retry a read-only call, `answer` is idempotent: every question gets a reference like
`orion.kqfa` (the machine, then letters derived from the session and the count of questions; `question_ref` in
`crates/daemon/src/tools.rs`), an answer must name it, and one that doesn't match the current question is ignored.

Sign-in: `/mcp` takes OAuth 2.1 bearer tokens only (`@cloudflare/workers-oauth-provider`, the only JavaScript left,
which `entry.js` wraps around the WebAssembly).
The MCP server is the authorization server for the Claude connector: a consent page, then GitHub sign-in,
and only GitHub accounts whose numeric id is in `ALLOWED_GITHUB_IDS` get a token (ids, because a
username can be renamed and taken by someone else). The id is checked again on every MCP request, so
removing it cuts off existing tokens. Tokens may only go to redirect URIs on `ALLOWED_REDIRECT_HOSTS`
(claude.ai and claude.com by default). The MCP server keeps no GitHub token. `/agent` (the daemons of all the
machines) uses `AGENT_TOKEN`; `/health` is open.

To try a change without touching the deployed MCP server, deploy a second copy on another subdomain
(`bin/voice-control-mcp deploy --script voice-control-mcp-test --domain voice-control-mcp-test.example.com`), give it
the secrets with `--secret` and `--script`, and point a daemon at it with `--server`.

## Deployed

The MCP server runs on a subdomain of the owner's domain (Cloudflare custom domain, no workers.dev address), connected
in Claude as the custom connector `https://<the domain>/mcp`, with its own GitHub OAuth app (callback
`https://<the domain>/callback`). The repository names no domain: it is `domain` in `~/.voice-control-mcp/config.json`
on every machine, which the daemon and `bin/voice-control-mcp deploy` read. `~/.voice-control-mcp/` (owner-only) holds
`config.json` and, for deploying, `cloudflare-account-id`; no secret lives in a file. The secrets live in KeePass, in
the group `KeeShare-for-Claude`, which reaches the NUC as `KeeShare-for-Claude.kdbx`: "Voice Control MCP agent token"
(URL `https://agent-token.voice-control-mcp.worker-secret`), "Voice Control MCP GitHub client secret" (URL
`https://github-client-secret.voice-control-mcp.worker-secret`) and "cloudflare.com API token". The repository names
neither the account nor the id of the sign-in store (`OAUTH_KV`): each deploy binds the store that the deployed Worker
already has.

```sh
# On the NUC:
CLOUDFLARE_API_TOKEN=$(get-keeshare-secret "cloudflare.com API token") bin/voice-control-mcp deploy
get-keeshare-secret "Voice Control MCP GitHub client secret" | CLOUDFLARE_API_TOKEN=$(get-keeshare-secret "cloudflare.com API token") bin/voice-control-mcp deploy --secret GITHUB_CLIENT_SECRET
```

```powershell
# On Mistletoe (the cloudflare-api trinket, which reads KeePassXC through its browser integration):
cloudflare-api run bin/voice-control-mcp.cmd deploy
cloudflare-api put-secret <account-id> voice-control-mcp GITHUB_CLIENT_SECRET
```

Secrets on the MCP server: `AGENT_TOKEN` (shared by all the machines), `GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET`,
`ALLOWED_GITHUB_IDS`.

## Running unattended

On Linux the daemon runs as a systemd user service, `deploy/voice-control-mcp.service` (linked from the repo, so it
is versioned with the code), with lingering on, so it starts at boot without a login and restarts 5 s
after a crash. It connects to the MCP server on its own (`domain` in `~/.voice-control-mcp/config.json`).

```sh
systemctl --user link ~/projects/voice-control-mcp/deploy/voice-control-mcp.service   # once
systemctl --user enable --now voice-control-mcp                                    # once
loginctl enable-linger                                                         # once
bin/voice-control-mcp restart                   # after changing the code: builds, then waits until no job is busy
systemctl --user restart voice-control-mcp      # at once, cutting off a running turn
journalctl --user -u voice-control-mcp -f       # its log
```

After a change to `deploy/voice-control-mcp.service` itself, run `systemctl --user daemon-reload` before the restart,
because systemd keeps the unit as it read it.

A restart never cuts off a job, on any machine, as long as it goes through `voice-control-mcp restart`; a job that
changes Voice Control MCP ends with `voice-control-mcp restart`, which waits for the turn of that job itself to end.

- The daemon exits only once no job is working or waiting for a yes or no.
- Meanwhile it holds a new job or a message to a job instead of running it: the job gets the status `held`, is kept
  in `jobs.json`, and the next daemon runs it as it starts. A held job can be stopped.
- The daemon closes its connection to the MCP server with the code `RESTART_CLOSE_CODE` (`crates/shared/src/protocol.rs`), and
  the MCP server holds calls for that machine until its daemon connects again, up to `RESTART_HOLD_SECONDS`, instead of
  answering that the machine is not connected.
- `systemctl --user restart voice-control-mcp` (or `systemctl --user stop`) stays the way to restart at once, for
  example when a job hangs: it cuts off a running turn, and the MCP server answers calls at once that the machine is
  not connected.

When Claude Code's version changes (checked at start and hourly, kept in `~/.voice-control-mcp/claude-version`),
voice Claude hears it once, at the next `anything_waiting`: Voice Control MCP depends on Claude Code's
screen text, hooks and flags, so an update is the first suspect when jobs act oddly.

## Several machines

The MCP server holds one daemon connection per machine. All the daemons show the same agent token (`AGENT_TOKEN`),
which says only that its holder may talk to the MCP server. A daemon describes its machine in the headers it connects
with, from `VOICE_CONTROL_MACHINE` and the machines of the configuration: `X-Voice-Control-Machine` (`vega`),
`X-Voice-Control-Job-Prefix` (`m`) and `X-Voice-Control-Machine-Name` (`Vega`). The MCP server keeps what it learns
that way in its storage, and has no list of machines of its own, so adding or removing a machine needs only a change
to the configuration on the machines, and a deploy of the MCP server only for the guidance of voice Claude, which
describes the machines.

- A new connection of a machine replaces the old one, so that a restarted daemon is never locked out by its own
  stale connection.
- One shared token is a deliberate shortcut: a machine could claim the name of another. Separate tokens per machine
  were rejected because all the machines have one owner, after a leak every token would be replaced anyway, and a
  machine using the wrong name would be noticed quickly.
- Each machine names its jobs with its own letter (`prefix` in the configuration): j1, j2, and so on, on one, m1, m2,
  and so on, on another; those names stay inside each machine.
- The MCP server sends a call to the machine that the reference of the question names (for `answer`), else to the one
  that `machine` names, else to the default machine for new work (another machine only when the user names it),
  else to the machine that got the latest message (`route_of` in `crates/mcp-server/src/routing.rs`). `anything_waiting` asks
  every connected machine; with only the default machine connected, its answer is passed on as it is.
- A machine other than the default one may be offline most of the time, such as a Windows PC that is often off.

The token lives in KeePass, and every daemon reads it from there as it starts, through the command in
`VOICE_CONTROL_AGENT_TOKEN_COMMAND`. To replace the token, put a new value in the KeePass entry, give it to the MCP
server (`cloudflare-api put-secret <account-id> voice-control-mcp AGENT_TOKEN` on Mistletoe), and restart every daemon.

### The daemon on Windows

Same code, with these differences (`cfg!(windows)` in the code):

- The terminal is ConPTY (through `portable-pty`) instead of a Unix pseudo-terminal.
- The daemon listens on a named pipe (`socket_path` in `crates/daemon/src/paths.rs`) instead of a Unix socket.
- Every hook runs in exec form (`command` plus `args`, no shell), because Claude Code on Windows runs a hook
  command line through Git Bash or PowerShell, whichever it finds: the events go through
  `voice-control-mcp append-event` instead of `cat >>`, and the permission hook runs as `voice-control-mcp` directly.
  `deploy/job-permissions.json` allows `Bash` but not `PowerShell`, whose calls auto mode decides.
- The settings go to Claude Code in a file next to the events file, because a Windows command line holds at most
  32,767 characters.
- `claude` is `claude.exe` from `~/.local/bin` (the native installer) or the PATH.
- `bin/voice-control-progress` serves Git Bash; `bin/voice-control-progress.cmd` serves PowerShell and cmd.
- It is not a service, because a service runs in session 0, which has no desktop, so jobs that need the desktop
  (computer use, starting a browser, the clipboard) would fail there. Instead, `voice-control-mcp daemon <machine>`
  starts at logon from the Run key of the user (setup in step 5 above), and shows an icon in the notification area
  (`crates/daemon/src/tray/`, plain Win32), in the same process as the daemon:
  - The argument sets `VOICE_CONTROL_MACHINE` (`voice-control-mcp.exe daemon vega`), on Linux too.
  - The program is a console program, so that a shell waits for it and shows its output. Its application manifest
    (`crates/daemon/assets/voice-control-mcp.manifest`) sets the console allocation policy "detached", so that it gets
    no console window when it starts at logon (Windows 11 24H2 and later).
  - It runs from a copy of itself in `~\.voice-control-mcp\bin`, so that `cargo build` can replace the program in
    `target\release`, which Windows locks while it runs.
  - Before the daemon starts, it runs `git pull --ff-only` and `cargo build --release`; when the build changes the
    program, the new program takes over. When the pull or the build fails, the daemon starts as it was.
  - At a restart (`voice-control-mcp restart`), it stops the daemon and starts the program again, which updates and
    builds the code again.
  - When the program crashes or hangs, Windows starts it again, with the same arguments but without the environment of
    the crashed program, because the program registers itself with `RegisterApplicationRestart` once the daemon has
    started; Windows does so only for a program that has run for at least 60 s. A panic in any thread aborts the
    program, which Windows counts as a crash, rather than ending only its thread (tested on 2026-12-12: Windows started
    the program again 6 s after the abort).
  - When the daemon can't start (such as when the agent token command fails, or the machine is not one of the
    configuration), a notification says why, and the program tries again three times, 10 s apart. After that, it stays
    running with a gray icon whose tooltip tells why, until "Restart" in its menu.
  - Its program icon is a green speech bubble with a terminal prompt in it, drawn as an SVG
    (`crates/daemon/assets/VoiceMcp.svg`), which the build turns into an ICO with
    [svg_to_ico](https://github.com/Ortham/svg_to_ico) (`crates/daemon/build.rs`) and links into the program as its
    icon resource with [embed-resource](https://github.com/nabijaczleweli/rust-embed-resource), so that File Explorer
    shows it. Its icon in the notification area is the same icon with the bubble recolored to show the state of the
    daemon: green while it is connected to the MCP server, amber while it runs but is not connected, gray while it
    doesn't run. The tooltip says the same in words.
  - Its menu has "Open log" (also a double-click on the icon), "Restart" (`voice-control-mcp restart`) and "Quit",
    which stops the daemon as Ctrl+C would.
  - Until 2026-12-12, a separate tray application, `voice-control-mcp-tray.exe`, ran the daemon as a program of its
    own. At a restart, that tray application starts the new program as `voice-control-mcp daemon
    --stop-on-stdin-close`, and the new program then takes the place of the tray application
    (`crates/daemon/src/tray/legacy.rs`).

### A machine without GitHub credentials

A Linux machine that has no GitHub credentials can get the repository from another machine instead of cloning it:
`rsync -a --delete --exclude target ~/projects/voice-control-mcp/
<host>:projects/voice-control-mcp/`, then `ssh <host> projects/voice-control-mcp/bin/voice-control-mcp restart`, which
builds it there. Copy the ntfy topic and the configuration from `~/.voice-control-mcp/` too, and set `VOICE_CONTROL_AGENT_TOKEN_COMMAND` there.

The tests run on Linux and Windows in GitHub Actions on every push (`.github/workflows/test.yml`).

## Speed

Measured 2026-11-15 on a slow Linux machine (2-core 1.6 GHz Celeron, 5,400 rpm laptop hard drive): a trivial
read-only job took 16 s, of which about 5 s was Claude Code starting, 2 s preparing the first request,
8.5 s two model calls (Opus 5.5, medium effort). Voice Claude also heard late, up to 28 s after a job
finished. Fixes:

- The tool `wait` waits up to 3.5 minutes (210 s) for the machine to finish, fail, stop or need the user
  (`MAX_WAIT_SECONDS` in `crates/shared/src/protocol.rs`), and voice Claude keeps one such wait going while a machine works.
  It is the only call that waits: `get_status` answers at once. A call that takes more than about 10 s goes on
  in the background while voice Claude talks. claude.ai hangs up on a call of this connector after 240 s without a
  byte of the reply ("The connector's server isn't responding"), so a 240 s wait always failed; 210 s leaves a
  margin. Progress steps don't end the wait, because a result arriving in the background can cut voice Claude off
  mid-sentence; voice Claude tells them when the user asks (`get_status`, with `after`). A wait that runs out
  answers "Nothing yet", without steps. `send_to_claude_code` and `answer` answer at once.
- A warm session: while nothing is busy (after 15 s of quiet), the daemon keeps one Claude Code
  session started in `~/jobs` for the next home-folder job, which types into it. `VOICE_CONTROL_WARM=0` turns
  it off. The same job now takes about 10 s.

Not done: a faster model or lower effort for voice jobs; an SSD.

`cargo test` runs the tests (with a fake Claude Code, `crates/daemon/examples/fake-claude.rs`), and
`cargo test -p voice-control-mcp-server` those of the MCP server. `cargo clippy --all-targets` must give no warnings.

## Credits

Voice Control MCP builds on [Voice Bridge for Claude Code](https://github.com/GoldenGuts/voice-bridge-claude-code-oss)
by GoldenGuts (MIT License): its approach to running Claude Code under Remote Control, its relay through Cloudflare,
and parts of its code. `THIRD-PARTY-NOTICES.md` lists what was taken, where it went, and the license.
