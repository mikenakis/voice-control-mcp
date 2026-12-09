# Spike findings (build step 1), 2026-11-15

Claude Code 2.1.325, Node.js 26.13.1 (NodeSource apt repo, `/etc/apt/sources.list.d/nodesource.list`).
Raw runs are in `out/` and `long/`; `summarize.py out/<file>.jsonl` prints one line per event.

## `claude -p --output-format stream-json --verbose`

| Case | What shows up |
| --- | --- |
| Finished run | `system/init` (session_id, permissionMode), `assistant`/`user` tool events, then one `result` (`subtype: success`, `result` text, `session_id`, `total_cost_usd`, `permission_denials: []`). |
| A question | No separate event. The run ends as `result success` whose text happens to be a question. Voice Control MCP can't tell "done" from "asking" without a convention in the prompt (GoldenGuts asks for a VOICE line). |
| Refused action | `system/permission_denied` (tool_name, message) as it happens, and the same entry in `result.permission_denials`. The run carries on and still ends `success`. |
| Continue | With `--input-format stream-json`, a second user message on stdin after `result` runs a new turn in the same session and process. |

Pass `< /dev/null` when stdin is unused, or `-p` waits 3 s and warns.

## Yes/no, three ways (all in `-p`, all answered after 75 s and after 12 min)

| Mechanism | Works | Notes |
| --- | --- | --- |
| `--permission-prompt-tool mcp__approver__approve` (`approver-mcp.mjs`) | yes | Return text `{"behavior":"allow","updatedInput":…}` or `{"behavior":"deny","message":…}`. Documented. |
| PermissionRequest hook (`hook-approver.sh`, via `--settings`) | yes | Output `hookSpecificOutput.decision.behavior`. Command hooks time out at 600 s by default; set `timeout`. Also the only one that can work in interactive sessions. |
| `--permission-prompts host` (`host.mjs`) | only with `--permission-prompt-tool stdio` | Then `control_request` `can_use_tool` arrives on stdout, answer with `control_response`. Host alone denies. `stdio` is undocumented; the documented form is the Agent SDK `canUseTool`. |

## Channels (docs, plus a test; see the Channels test below)

Ignored under `-p` and the SDK, so useless for `-p` jobs. Interactive sessions only.

## Remote Control

Interactive only. GoldenGuts (`bridge/agent/cli.ts`, `pty.py`) runs `claude --remote-control` in a pty,
types messages as keystrokes, reads progress from UserPromptSubmit/Notification/Stop hooks, and answers
permission dialogs by pressing `1` or Esc. Tried here: see the Remote Control test below.

Also new since the design: `claude --bg`, `claude agents --json`, `claude remote-control` server mode.

## Remote Control test (run 2026-11-15 with Alex's go-ahead; `rc-test.mjs`, logs in `out/rc*`)

- `claude --remote-control` in a pty works on Orion: it printed "remote-control is active · Continue here,
  on your phone, or at https://claude.ai/code/session_…". Messages typed as keystrokes ran as turns, and the
  UserPromptSubmit/Notification/Stop hooks reported each turn (Stop carries `last_assistant_message`).
- The session takes the user's default permission mode (auto here): with no `--permission-mode` nothing
  prompted at all. Jobs must pass `--permission-mode` explicitly.
- With `--permission-mode default`, a PermissionRequest hook fires in the interactive Remote Control session,
  and its yes and no both take effect ("Allowed/Denied by PermissionRequest hook").
- The normal dialog is shown at the same time as the hook waits, and `Notification permission_prompt`
  fires at that moment. It is a race: pressing "1" at the terminal 5 s in won against a hook that
  would have said no 60 s later. Claude Code then cancels the hook, so Voice Control MCP is left holding a stale
  question.
- Phone test (`out/rc-phone`): Alex tapped Yes in the Claude app about 2 minutes after the prompt,
  while the hook was set to say no after 10 minutes. The file was created, the hook was cancelled without
  answering, and the terminal showed no "Allowed by PermissionRequest hook" line. So the phone answer wins
  the race just like a key press, and Voice Control MCP only learns of it indirectly (the hook process ends,
  or the next PostToolUse/Stop event arrives).
- No folder-trust dialog appeared for the new sandbox folder (the parent folder is already trusted).

## Channels test (`voice-control-channel.mjs`, `ch-test.mjs`, logs in `out/ch*`)

A hand-written stdio channel (no SDK) loaded into an interactive Remote Control session with
`--dangerously-load-development-channels server:voice-control` (server defined in the folder's `.mcp.json`,
consent skipped with `enabledMcpjsonServers` in `--settings`). No PermissionRequest hook.

- Start-up shows a full-screen warning naming `server:voice-control`; option 1 "I am using this for local
  development" is preselected, so Enter accepts. A pty is still needed for that one key.
- Claude Code first probes with `server/discover` (protocol 2026-07-28), then `initialize` at 2025-11-25;
  answering 2025-06-18 registered the channel fine.
- A `notifications/claude/channel` push into an idle session starts a turn by itself. Claude sees
  `<channel source="voice-control" chat_id="alex" file="01_first_txt">…</channel>`, and the
  UserPromptSubmit hook fires with that text. This replaces typing keystrokes.
- Permission relay works: `permission_request` carries `request_id` (5 letters), `tool_name`,
  `description`, `input_preview`; a `permission` verdict with `allow` and with `deny` both took effect.
  The terminal dialog stays open meanwhile (docs: first answer wins).
- The `reply` tool works (Claude used it to report back), but it is an MCP tool and asks permission
  itself unless allowed (`permissions.allow: ["mcp__voice-control__reply"]`).
- Odd: in both channel runs Claude wrote `ch1.txt` to a made-up path, the session's
  `~/.claude/projects/-home-…-ch2-sb` folder name with hyphens read as slashes
  (`~/projects/voice-control-mcp-spike/out/ch2-sb/`), and said it "guessed the path from the session name".
  0 of 7 writes went wrong in the typed-prompt runs. Cause unknown. Either way, a spoken approval must
  read out the full path, and jobs should be told their working folder explicitly.
- Not tested: pushes while busy (docs: queued and delivered together on the next turn).
