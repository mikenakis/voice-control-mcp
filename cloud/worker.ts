// The cloud part: a Cloudflare Worker with one Durable Object, the hub.
//   POST /mcp      MCP endpoint for voice Claude (the custom connector)
//   GET  /agent    WebSocket from Orion's daemon (Authorization: Bearer <AGENT_TOKEN>)
//   GET  /health   "ok", plus whether Orion is connected
// The hub holds Orion's WebSocket and forwards each tool call to it.
// Hub and timeouts borrowed from GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/worker/index.ts.
//
// Until build step 4 (GitHub login) /mcp has no sign-in, so it is refused unless MCP_OPEN is "local-dev",
// which only cloud/.dev.vars sets (for `wrangler dev`, bound to 127.0.0.1). A deploy without step 4
// therefore serves no open MCP endpoint.

import { DurableObject } from 'cloudflare:workers';
import { type AgentToHub, type HubToAgent, MAX_WAIT_SECONDS, type ToolResult } from '../shared/protocol.ts';
import { handleMcpHttp, json, sameSecret } from './mcp.ts';

interface Env {
  HUB: DurableObjectNamespace<Hub>;
  AGENT_TOKEN: string;
  MCP_OPEN?: string;
}

// claude.ai drops a voice-mode tool call after about 30 s, so every call answers well before that.
const CALL_TIMEOUT_MS = 15_000;
const WAIT_TOOL_EXTRA_MS = 5_000;
const HARD_TIMEOUT_MS = 25_000;

export default {
  async fetch(req: Request, env: Env): Promise<Response> {
    const url = new URL(req.url);
    const hub = env.HUB.get(env.HUB.idFromName('hub'));

    if (url.pathname === '/health') {
      const s = await hub.status();
      return json({ ok: true, orion: s.online ? 'online' : 'offline', lastSeen: s.lastSeen });
    }

    if (url.pathname === '/agent') {
      const auth = req.headers.get('Authorization')?.match(/^Bearer\s+(\S+)$/i)?.[1] ?? '';
      if (!sameSecret(auth, env.AGENT_TOKEN)) return new Response('unauthorized', { status: 401 });
      if (req.headers.get('Upgrade')?.toLowerCase() !== 'websocket') return new Response('expected websocket', { status: 426 });
      return hub.fetch(req);
    }

    if (url.pathname === '/mcp') {
      if (env.MCP_OPEN !== 'local-dev') {
        return json({ jsonrpc: '2.0', id: null, error: { code: -32001, message: 'Sign-in is not set up yet.' } }, 401);
      }
      return handleMcpHttp(req, async (name, args) => {
        const t0 = Date.now();
        const late = new Promise<ToolResult>((resolve) =>
          setTimeout(() => resolve({ text: "Orion didn't answer in time. Ask for the job's status before trying again.", isError: true }), HARD_TIMEOUT_MS),
        );
        const r = await Promise.race([hub.callTool(name, args), late]);
        console.log(JSON.stringify({ tool: name, ms: Date.now() - t0, error: !!r.isError }));
        return r;
      });
    }

    return new Response('Not found', { status: 404 });
  },
};

export class Hub extends DurableObject<Env> {
  private pending = new Map<string, (r: ToolResult) => void>();

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    // Answers the daemon's keep-alive without waking the object.
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair('ping', 'pong'));
  }

  /** The newest open Orion socket. */
  private agent(): WebSocket | undefined {
    return this.ctx.getWebSockets('agent').filter((ws) => ws.readyState === WebSocket.OPEN).pop();
  }

  async fetch(_req: Request): Promise<Response> {
    // A new connection from Orion replaces the old one.
    for (const old of this.ctx.getWebSockets('agent')) old.close(1012, 'replaced');
    const pair = new WebSocketPair();
    this.ctx.acceptWebSocket(pair[1], ['agent']);
    await this.ctx.storage.put('lastSeen', Date.now());
    return new Response(null, { status: 101, webSocket: pair[0] });
  }

  async status(): Promise<{ online: boolean; lastSeen: number | null }> {
    return { online: !!this.agent(), lastSeen: (await this.ctx.storage.get<number>('lastSeen')) ?? null };
  }

  async callTool(name: string, args: Record<string, unknown>): Promise<ToolResult> {
    const ws = this.agent();
    if (!ws) return this.offline();
    const id = crypto.randomUUID();
    const wait = Math.min(Math.max(Number(args.wait_seconds) || 0, 0), MAX_WAIT_SECONDS) * 1000;
    const timeoutMs = wait ? wait + WAIT_TOOL_EXTRA_MS : CALL_TIMEOUT_MS;
    const result = new Promise<ToolResult>((resolve) => {
      this.pending.set(id, resolve);
      setTimeout(() => {
        if (this.pending.delete(id)) {
          resolve({ text: "Orion didn't answer in time. The request may still have gone through: ask for the job's status before trying again.", isError: true });
        }
      }, timeoutMs);
    });
    try {
      ws.send(JSON.stringify({ type: 'call', id, tool: name, args } satisfies HubToAgent));
    } catch {
      this.pending.delete(id);
      return this.offline();
    }
    return result;
  }

  private async offline(): Promise<ToolResult> {
    const last = await this.ctx.storage.get<number>('lastSeen');
    const mins = last ? Math.max(1, Math.round((Date.now() - last) / 60000)) : 0;
    const ago = last ? ` It was last connected ${mins} minute${mins === 1 ? '' : 's'} ago.` : '';
    return { text: `Orion isn't connected right now, so I can't reach Claude Code.${ago}`, isError: true };
  }

  async webSocketMessage(_ws: WebSocket, raw: string | ArrayBuffer): Promise<void> {
    let msg: AgentToHub;
    try {
      msg = JSON.parse(typeof raw === 'string' ? raw : new TextDecoder().decode(raw)) as AgentToHub;
    } catch {
      return;
    }
    if (msg.type === 'result') {
      const resolve = this.pending.get(msg.id);
      if (resolve) {
        this.pending.delete(msg.id);
        resolve({ text: msg.text, isError: msg.isError });
      }
    } else if (msg.type === 'hello') {
      await this.ctx.storage.put('lastSeen', Date.now());
    }
  }

  async webSocketClose(ws: WebSocket, code: number): Promise<void> {
    await this.ctx.storage.put('lastSeen', Date.now());
    try {
      ws.close(code, 'closed');
    } catch {
      // already closed
    }
  }
}
