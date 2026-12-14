# Third-party notices

## Voice Bridge for Claude Code, by GoldenGuts

Voice Control MCP builds on the ideas of
[voice-bridge-claude-code-oss](https://github.com/GoldenGuts/voice-bridge-claude-code-oss) by GoldenGuts, as of its
commit 277ffe6 (2026-11-04). None of its code is in Voice Control MCP.

### Ideas taken from it

- Running Claude Code as an interactive `claude --remote-control` session in a pseudo-terminal, typing messages into it
  as keystrokes, and learning what the session does from Claude Code hooks that append their input to an events file,
  which the daemon reads as it grows.
- An MCP server on Cloudflare: a Worker with one Durable Object that holds an outbound WebSocket from the machine and
  relays each tool call over it, so that no port is opened on the machine.
- Serving MCP over Streamable HTTP statelessly, with JSON replies only (no SSE), which works in Claude voice mode on
  Android.
