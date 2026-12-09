# Third-party notices

## Voice Bridge for Claude Code, by GoldenGuts

Voice Control MCP builds on [voice-bridge-claude-code-oss](https://github.com/GoldenGuts/voice-bridge-claude-code-oss)
by GoldenGuts, released under the MIT License (reproduced below), as of its commit 277ffe6 (2026-11-04).

### Ideas taken from it

- Running Claude Code as an interactive `claude --remote-control` session in a pseudo-terminal, typing messages into it
  as keystrokes, and learning what the session does from Claude Code hooks that append their input to an events file,
  which the daemon reads as it grows.
- An MCP server on Cloudflare: a Worker with one Durable Object that holds an outbound WebSocket from the machine and
  relays each tool call over it, so that no port is opened on the machine.
- Serving MCP over Streamable HTTP statelessly, with JSON replies only (no SSE), which works in Claude voice mode on
  Android.

### Code taken from it

The Rust version carries over the pieces taken into the TypeScript version, translated into Rust:

| Our file | Their file | What |
| --- | --- | --- |
| `crates/mcp-server/src/mcp.rs` | `bridge/worker/mcp.ts` | `handleRpc`, `handleMcpHttp` and `json`, adapted |
| `crates/mcp-server/src/relay.rs`, `crates/mcp-server/src/relay_object.rs` | `bridge/worker/index.ts` | The relay in the Durable Object (`Relay`, from their `Hub`) and its timeouts, adapted to several machines |
| `crates/shared/src/protocol.rs` | `bridge/shared/tools.ts` | The shape of the tool definitions |
| `crates/daemon/src/session.rs` | `bridge/agent/cli.ts` | The events hook (`event_hook`), the filter of the environment variables (`job_env`), reading the events file (`PtySession::start` and the polling of the events file), and the patterns that remove escape codes (`flat_text`, `screen_text`) |

The TypeScript version, which machines not yet switched to the Rust version still run, has these:

| Our file | Their file | What |
| --- | --- | --- |
| `daemon/pty.py`, `spike/pty.py` | `bridge/agent/pty.py` | The whole file, with one word of its comment changed |
| `mcp-server/mcp.ts` | `bridge/worker/mcp.ts` | `handleRpc`, `handleMcpHttp`, `json` and `sameSecret`, adapted |
| `mcp-server/worker.ts` | `bridge/worker/index.ts` | The relay in the Durable Object (`Relay`, from their `Hub`) and its timeouts, adapted to several machines |
| `shared/protocol.ts` | `bridge/shared/tools.ts` | The shape of the tool definitions |
| `daemon/session.ts` | `bridge/agent/cli.ts` | The events hook (`eventHook`), the filter of the environment variables (`jobEnv`), reading the events file (`PtySession` constructor and `PtySession.poll`), and the patterns that remove escape codes (`flatText`, `PtySession.screenText`) |
| `spike/rc-test.mjs`, `spike/ch-test.mjs` | `bridge/agent/cli.ts` | The events hook and the filter of the environment variables |

Each of these places names its source in a comment.

### License

```
MIT License

Copyright (c) 2026 GoldenGuts

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
