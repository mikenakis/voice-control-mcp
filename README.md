# Voice Control MCP

Voice Claude (the Claude app, in voice mode) driving Claude Code on your own machines, Linux or Windows, through an
MCP server on Cloudflare.

> [!WARNING]
> **Every job skips all permission checks.** Every job on every machine runs Claude Code with
> `--dangerously-skip-permissions`, so it reads, changes, deletes and runs anything your user account can, without
> asking. Claude Code still raises a permission question for some actions even so (such as `rm -rf`): the
> PermissionRequest hook of the job answers yes to every one of them by itself, never passes one on to you, and only
> tells you, as a progress step, what it allowed. Nothing turns this off: there is no setting or option for it. Run
> Voice Control MCP only on machines and accounts where you accept that.

Designation: claude-first. (Claude commits and pushes changes here without asking.)

- `crates/mcp-server/`: the MCP server, a Cloudflare Worker in Rust compiled to WebAssembly, which voice Claude reaches
  as a custom connector. It signs voice Claude in through GitHub, and passes each tool call to the right machine
  through the Durable Object `Relay`, over a WebSocket that the daemon of the machine keeps open (`/agent`).
- `crates/daemon/`: the program `voice-control-mcp`, one per machine. It is the daemon, which runs each piece of work
  of voice Claude as an interactive Claude Code session (a job) and follows it through hooks; it is also the
  command-line tool, the hooks, `voice-control-progress`, and the deploy tool of the MCP server. `voice-control-mcp
  help` lists the commands and their options.
- `crates/shared/`: the configuration (`config.rs`, which documents every field) and the protocol (`protocol.rs`), with
  every text that voice Claude sees; `crates/shared/tests/texts.rs` pins those texts.
- `deploy/`: the systemd unit and the template of the settings file.

Nothing particular to one owner (names, machines, domain) is in the repository: it is in `~/.voice-control-mcp/config.json`
on every machine (sample: `crates/shared/sample-config.json`). The secrets, the agent token of the daemon and the
Cloudflare API token of the deploy tool, are in `~/.voice-control-mcp/settings.env`, readable by its owner only
(template: `deploy/settings.example.env`); an environment variable of the same name takes precedence.

## Setting up

**Ask everything first.** Whoever sets up a machine for the user, such as Claude Code, asks the user all of these
questions together, before doing anything else, and then does the rest without stopping to ask. Leave out only the
questions that the user has already answered, and never settle one of them for the user:

- Is the MCP server deployed already? If it is, skip steps 2 to 4.
- What is the name of this machine in `config.json`?
- Which folder should the repository be cloned into?
- Should this machine be able to deploy the MCP server? Ask this also when the MCP server is deployed already.
- Where can `config.json`, the agent token and, if this machine should deploy, the Cloudflare API token be copied from,
  such as another machine or a backup? Copy the tokens from file to file, without showing them. If a token is only in
  a password manager, the user puts it into `settings.env`; never ask for it in the chat.
- Should this machine send push notifications to the phone (step 6)?
- May missing programs be installed (Rust, a C compiler, git, Claude Code)? Check first which ones are missing, and
  name them. On Windows, the C compiler is the workload "Desktop development with C++" of Visual Studio, which takes
  many gigabytes.

You need a Cloudflare account with a domain whose DNS it manages, a GitHub account, a claude.ai plan that includes
Claude Code, and on each machine Rust (rustup, with a C compiler), git, Claude Code from the native installer, and on
Windows Git for Windows.

1. Clone the repository, `cargo build --release`, and write `~/.voice-control-mcp/config.json`. Settle `user` and `serverSubject` before step 4: the instructions of the
   connector contain them, and claude.ai forgets the "always allow" permission of the tools whenever that text changes.
2. Make a GitHub OAuth app with the callback `https://<domain>/callback`, and find the numeric id of each GitHub account
   that may sign in (ids, because a username can be renamed and taken by someone else).
3. Copy `deploy/settings.example.env` to `~/.voice-control-mcp/settings.env`, make it readable by its owner only
   (`chmod 600` on Linux), and fill in a random agent token (`openssl rand -hex 32`) and a Cloudflare API token that
   reaches only the account of the domain (or set `CLOUDFLARE_API_TOKEN` in the environment instead). Then deploy the
   MCP server:

   ```sh
   rustup target add wasm32-unknown-unknown
   bin/voice-control-mcp deploy
   bin/voice-control-mcp deploy --secret AGENT_TOKEN           # the agent token of settings.env
   bin/voice-control-mcp deploy --secret GITHUB_CLIENT_ID
   bin/voice-control-mcp deploy --secret GITHUB_CLIENT_SECRET
   bin/voice-control-mcp deploy --secret ALLOWED_GITHUB_IDS    # comma-separated
   ```

   Each secret is read from the first line of the standard input. Deploy again after every change to `config.json`,
   because the MCP server gets the configuration at deploy time. `--script` and `--domain` deploy a test copy.
4. In claude.ai, add a custom connector with the URL `https://<domain>/mcp`, and set both of its tools, `multitool`
   and `wait`, to "always allow".
5. On each machine: copy `config.json`, and `settings.env` with the agent token (readable by its owner only); log
   Claude Code in (the daemon marks the folder of each job as trusted in `~/.claude.json` itself); add the
   `voice-control-progress` rule (below) to `~/.claude/CLAUDE.md`; start the daemon (below). `https://<domain>/health` shows which machines are online.

   If this machine should be able to deploy the MCP server, also fill in `CLOUDFLARE_API_TOKEN` in `settings.env`, run
   `rustup target add wasm32-unknown-unknown`, and check the build with `bin/voice-control-mcp deploy --dry-run`
   (on Windows, `bin/voice-control-mcp.cmd deploy --dry-run`), which uploads nothing and does not check the token.
   Otherwise leave `CLOUDFLARE_API_TOKEN` empty.
6. `bin/voice-control-mcp ntfy` makes an [ntfy](https://ntfy.sh) topic for push notifications to the phone; copy
   `~/.voice-control-mcp/ntfy-topic` to the other machines and restart their daemons. They tell the user that a
   machine has finished or needs them also when no chat is waiting for it (see "Waiting in the background" below).

The rule for `~/.claude/CLAUDE.md`:

```markdown
When you run as a Voice Control MCP job (the environment variable `VOICE_CONTROL_JOB` is set), run
`voice-control-progress "<short note>"` at the start of each step of the work, saying in a few plain words what you
are about to do, in the present tense.
```

### The daemon on Linux

A systemd user service. The service file `deploy/voice-control-mcp.service` holds placeholders for what differs
between machines, and a drop-in (`~/.config/systemd/user/voice-control-mcp.service.d/local.conf`) replaces them:

```ini
[Service]
WorkingDirectory=<clone>
ExecStart=
ExecStart=<clone>/target/release/voice-control-mcp daemon
```

`<clone>` is the absolute path of the clone of this repository. The empty `ExecStart=` clears the placeholder command
before the real one is set. Add `Environment=PATH=...` when jobs need more than `~/.local/bin` and the system folders
on their PATH (such as `~/.cargo/bin`, for jobs that build Rust code), and, on a machine other than the default one,
`Environment=VOICE_CONTROL_MACHINE=<machine>`.

```sh
systemctl --user link <clone>/deploy/voice-control-mcp.service
systemctl --user enable --now voice-control-mcp
loginctl enable-linger
```

### The daemon on Windows

Not a service, because a service runs in session 0, which has no desktop, and jobs that need the desktop would fail
there. Instead, `voice-control-mcp.exe daemon <machine>` starts at logon from a value in the Run key of the user. This command adds
the value:

```bat
reg add "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v "Voice Control MCP" /t REG_SZ /d "\"%USERPROFILE%\voice-control-mcp\target\release\voice-control-mcp.exe\" daemon <machine>" /f
```

Replace `%USERPROFILE%\voice-control-mcp` with the folder where your clone is, and `<machine>` with the name of the
machine in `config.json`. The value points at the program that `cargo build --release` makes, because that program is
there from the first build on: when it starts, it copies itself to `~\.voice-control-mcp\bin` and hands over to that
copy, so that a build can replace `target\release` while it runs.

It shows an icon in the notification area: green while connected, amber while not, gray while the daemon doesn't run;
its menu has "Open log", "Restart", "About" and "Quit". It pulls and builds before each start.

## Running

- `voice-control-mcp restart` builds, then restarts the daemon once no job is working or waiting for a yes or no; new
  work that arrives meanwhile is held for the next daemon. It never cuts off a job. `systemctl --user restart
  voice-control-mcp` restarts at once, cutting off a running turn.
- Logs: `~/.voice-control-mcp/daemon.log` on every machine; on Linux also `journalctl --user -u voice-control-mcp -f`.
- Deploy with `bin/voice-control-mcp deploy` (on Windows, `bin/voice-control-mcp.cmd deploy`); the Cloudflare API
  token comes from `CLOUDFLARE_API_TOKEN` in the environment, else from `settings.env`.
- Tests: `cargo test`, and `cargo test -p voice-control-mcp-server` for the MCP server; `cargo clippy --all-targets`
  must give no warnings. GitHub Actions runs them on Linux and Windows on every push. The tests that type into a real
  Claude Code (signed in, run in the clone, which it must trust) are left out unless asked for:
  `cargo test -p voice-control-mcp --test real_claude -- --ignored --test-threads 1`.

## Design decisions

- **Fixed tools.** The connector has two tools, whose definitions never change, because claude.ai resets "always
  allow" whenever they do: `multitool` (with `action` and `parameters`), and `wait` (with only `parameters`), which
  waits for a machine. Actions are added behind `multitool`, and the parameters of `wait` are checked behind its
  free `parameters` object; `list_actions` returns both with the guidance for voice Claude, so changing either needs
  only a deploy. The wait is a tool of its own, not an action, because claude.ai runs one call of a tool at a time:
  while a call of `wait` is open, `multitool` still answers at once.
- **Read-only hints.** The tools are marked read-only, though some actions act, because voice mode asks for approval
  on every call of any other tool. Since a read-only call may be retried, `answer` must name the reference of its
  question, and an answer to a question no longer asked is ignored.
- **Waiting in the background.** Every action of `multitool` answers at once, and voice Claude ends its turn after
  sending, so that it is always free to answer the user; when voice Claude itself waited for a machine, it was busy
  for minutes, and the user's questions waited behind it. An MCP server cannot reach a chat after its call has
  returned, so after sending, voice Claude starts one background agent for that machine, which does nothing but call
  `wait` again and again, and reports when the machine is done, has failed, was stopped, or asks something; voice
  Claude then tells the user at once. A call of `wait` lasts up to 210 s (claude.ai hangs up on a call after 240 s)
  and then answers "Nothing yet". It follows the work that its chat had when it started: after that work ends, new
  work of another chat on the machine never keeps it waiting. A wait that arrives within one second before the
  message that starts the next turn follows that turn, instead of telling the previous outcome again. An outcome is
  told once: a wait whose outcome another call of the chat has already told says so, and an outcome that the wait
  told when nobody took its answer any more is kept for the chat. Before every call of `multitool`, the MCP server takes
  from every connected machine the outcome of its current work that no chat has heard yet (finished, failed, a
  question, a yes or no), whichever chat that work belongs to, and keeps it for that chat: one outcome per chat, the
  latest replacing the one before, so that new work from another chat never loses it. The outcomes of the calling
  chat go at the start of the answer as "Progress update from <machine>: ...", then "Now, your question:" and the
  answer itself, and are deleted once told. A reply that tells an outcome itself (such as that of `get_status`) says
  so to the MCP server, which then does not tell it again. An outcome that its chat has not heard within a week is
  deleted. A chat hears only of its own work.
- **Work belongs to a chat.** The MCP server can't tell by itself which chat of the Claude app a call comes from, so
  every action except `list_actions` requires `chat_id` and `chat_name` inside `parameters` (the definition of
  `multitool` stays the same), which voice Claude looks up with the claude.ai tool `read_conversation`. The work of a
  machine belongs to the chat that started it: only that chat hears its steps, questions and outcomes, and the
  push notifications are titled with its name. The work holds the machine while it works, waits for a yes or no or
  for the answer to a question, or is held for a restart; once it has finished, failed or been stopped, the machine
  is free for new work from any chat at once, and the outcome waits for its own chat on the MCP server. Another chat is
  told why the machine is busy: the name of that chat, whether the machine works for it or waits there for the user,
  and, when it waits for an answer, what its last turn said, with its question, but not its reference, so that only
  the chat of the question can answer it; telling it does not count as the chat of the question having heard it.
  When the user wanted to give the machine work, voice Claude then asks whether to take over: `send_to_claude_code`
  with `take_over` stops the work of the other chat if the machine works on it, and sends the message as new work of
  the calling chat. The work of the other chat is set aside, never carried on by the calling chat, and a wait of the
  other chat says that its work was set aside; `stop` with `take_over` only stops that work. Work started in a
  terminal belongs to no chat until a chat uses it.
- **A chat deals with the questions of its machines.** A question that nobody answers would hold its machine
  forever, so the chat that a question belongs to deals with it in one of three ways: it answers it (`answer`); it
  drops it (`drop_question`), which frees the machine, while the question can still be answered later; or it says
  that it has asked the user and waits for the answer (`asked_user`), which keeps the machine busy. Until it does,
  the MCP server refuses `send_to_claude_code` of that chat to every machine, with the question and the three ways
  out: before passing the call on, it asks every connected machine for an open question of that chat
  (`open_question`, not an action of `multitool`). A message that goes on with the work of the machine that asks is
  not refused, because it answers the question itself. Every other action goes on working. Voice Control MCP cannot
  check that the chat really told the user, and a chat that never calls again is never refused; a question on a
  machine that is not connected is not seen.
- **Voice Claude never hears of jobs**, only of machines. Each machine runs one job at a time and keeps only the latest.
- **No worktrees.** A job works in the real folder, on the current branch; git is the undo.
- **One agent token** for all machines: a machine could claim the name of another, which is accepted because all the
  machines have one owner.

## Notes

- **2026-12-15: permission mode of the Claude chat.** In the Auto permission mode, the calls of the Voice Control MCP
  tool kept getting blocked, or the chat offered only "Allow once". We tried this: we switched the permission mode of
  the chat from Auto to Manual, and then chose "Always allow" for the tool. Whether this helps in the long run is not
  recorded yet.

## Credits

Voice Control MCP builds on the ideas of
[Voice Bridge for Claude Code](https://github.com/GoldenGuts/voice-bridge-claude-code-oss) by GoldenGuts: its relay
through Cloudflare, and running Claude Code in a pseudo-terminal. `THIRD-PARTY-NOTICES.md` lists the ideas taken.

## License

Voice Control MCP is licensed under the Apache License 2.0 (`LICENSE`).
