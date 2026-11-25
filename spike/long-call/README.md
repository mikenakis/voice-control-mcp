# Long-call test (throwaway)

A separate custom connector, not part of the Bridge, to find out before building a status check that waits
until a job needs Alex:

1. Can one tool call from voice Claude stay open for many minutes and still deliver its result?
2. While it waits, can Alex keep talking with voice Claude?

Live at `https://long-call-test.example.com/<PATH_TOKEN>/mcp` (no sign-in; the secret path segment is in
`spike/long-call/.dev.vars`, never committed). Tools, all marked read-only so voice mode doesn't ask:

- `wait_quietly(minutes)`: holds the call open, sends nothing, then returns a JSON reply.
- `wait_with_heartbeats(minutes)`: the same over server-sent events, with a progress notification every 10 s
  (falls back to the quiet wait if the client doesn't accept `text/event-stream`).
- `mark(note)`: writes a note into the log at once; asking for one while a wait runs shows whether voice
  Claude can make other calls meanwhile.
- `test_log`: the log of the last three hours.

The log has an entry every 10 s while a wait runs. When the caller hangs up, Cloudflare stops the Worker and
the entries just stop (no "hung up" entry, measured 2026-11-25), so the last entry dates the hang-up
within 10 s.

Measured from Orion with curl on 2026-11-25: a quiet 2.5-minute call through Cloudflare returned fine, so a
cutoff seen from voice Claude comes from the Claude app or claude.ai, not from Cloudflare.

```sh
export CLOUDFLARE_API_TOKEN=$(cat ~/.claude-bridge/cloudflare-token)
npx wrangler deploy --config spike/long-call/wrangler.jsonc
npx wrangler delete --config spike/long-call/wrangler.jsonc     # when the test is over
```
