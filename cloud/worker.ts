// The cloud part: a Cloudflare Worker with one Durable Object, the hub.
//   POST /mcp        MCP endpoint for voice Claude (the custom connector); OAuth 2.1 bearer tokens only
//   GET  /authorize  consent page, then GitHub sign-in; /callback finishes it (only allowed GitHub ids)
//   /token, /register, /.well-known/*   OAuth endpoints, served by @cloudflare/workers-oauth-provider
// [Claude]   GET  /agent      WebSocket from the daemon of a machine (Authorization: Bearer <its agent token>)
// [Claude]   GET  /health     "ok", plus whether each machine is connected
// [Claude] The hub holds one WebSocket per machine (Orion, Vega) and forwards each tool call to the machine that
// [Claude] has the job.
// Hub and timeouts borrowed from GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/worker/index.ts.

import { DurableObject } from 'cloudflare:workers';
import { AuthorizationError, CimdFetchError, OAuthProvider, authorizationErrorRedirect, type OAuthHelpers } from '@cloudflare/workers-oauth-provider';
import { type AgentToHub, DEFAULT_MACHINE, type HubToAgent, MACHINE_HEADER, MACHINES, type Machine, machineNamed, MAX_WAIT_SECONDS, type ToolResult, toolWaitSeconds } from '../shared/protocol.ts';
import { agentMachine, joinWaiting, routeOf } from './routing.ts';
import { consentPage, isAllowed, messagePage, redirectHostAllowed, refusedPage } from './auth.ts';
import { handleMcpHttp, json } from './mcp.ts';

interface Env {
  HUB: DurableObjectNamespace<Hub>;
  OAUTH_KV: KVNamespace;
  OAUTH_PROVIDER: OAuthHelpers; // set by OAuthProvider for the default handler
  AGENT_TOKEN: string; // [Claude] Orion
  AGENT_TOKEN_VEGA?: string; // [Claude] Vega; without it, only Orion can connect
  PUBLIC_URL: string; // e.g. http://localhost:8787 locally; the example.com subdomain when deployed
  GITHUB_CLIENT_ID: string;
  GITHUB_CLIENT_SECRET: string;
  ALLOWED_GITHUB_IDS: string; // "123,456": numeric GitHub user ids
  ALLOWED_REDIRECT_HOSTS?: string; // default claude.ai,claude.com
}

/** What a token carries (encrypted by the library); checked again on every MCP request. */
interface Props {
  githubId: number;
  login: string;
}

const SCOPE = 'claude-bridge';

// [Claude] claude.ai hangs up on a call after 240 s without a reply, so even the longest get_job_status wait
// [Claude] (MAX_WAIT_SECONDS), with the margins below, answers before that.
const CALL_TIMEOUT_MS = 15_000;
const WAIT_TOOL_EXTRA_MS = 5_000;
const HARD_TIMEOUT_MS = MAX_WAIT_SECONDS * 1000 + 10_000;

// [Claude] Cloudflare now and then resets the Durable Object Hub (j118 on 2026-11-25): the call in flight fails with
// [Claude] "Network connection lost", and for about 15 s every new call fails with "internal error", until Orion
// [Claude] reconnects.
// [Claude] The job on Orion is not affected, so voice Claude only needs to ask again.
const HUB_RESTARTING: ToolResult = {
  text: 'The Bridge is restarting. Try again in a few seconds; the job keeps running.',
  isError: true,
};

const hubOf = (env: Env) => env.HUB.get(env.HUB.idFromName('hub'));
const html = (body: string, status = 200, headers = new Headers()) => {
  headers.set('Content-Type', 'text/html; charset=utf-8');
  return new Response(body, { status, headers });
};

/** The MCP endpoint, reached only with a valid token (the library checks it first). */
const mcpApi = {
  async fetch(req: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    const props = (ctx as unknown as { props: Props }).props;
    // Removing an id from the allowlist cuts off its existing tokens at once.
    if (!isAllowed(props?.githubId, env.ALLOWED_GITHUB_IDS)) {
      return json({ jsonrpc: '2.0', id: null, error: { code: -32001, message: 'This GitHub account is no longer allowed.' } }, 403);
    }
    const hub = hubOf(env);
    return handleMcpHttp(req, async (name, args) => {
      const t0 = Date.now();
      const late = new Promise<ToolResult>((resolve) =>
        setTimeout(() => resolve({ text: "Claude Code didn't answer in time. Ask for the job's status before trying again.", isError: true }), HARD_TIMEOUT_MS),
      );
      // [Claude] Answer every exception from the hub as a restart of the hub.
      // [Claude] callTool returns a timeout and an offline machine as results, so an exception comes only from the
      // [Claude] Durable Object itself.
      const r = await Promise.race([hub.callTool(name, args), late]).catch((e: unknown) => {
        console.log(JSON.stringify({ tool: name, hubError: (e as Error)?.message ?? String(e) }));
        return HUB_RESTARTING;
      });
      console.log(JSON.stringify({ tool: name, ms: Date.now() - t0, error: !!r.isError, github: props.login }));
      return r;
    });
  },
};

async function s256(verifier: string): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier)));
  return btoa(String.fromCharCode(...digest)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/** [Claude] Everything that isn't the MCP endpoint: health, the sockets of the machines, consent and GitHub sign-in. */
const site = {
  async fetch(req: Request, env: Env): Promise<Response> {
    const url = new URL(req.url);
    try {
      if (url.pathname === '/health') {
        const s = await hubOf(env).status();
        // [Claude] Keep the fields "orion" and "lastSeen" as they were before Vega, for whatever reads them.
        return json({ ok: true, orion: s.orion.online ? 'online' : 'offline', lastSeen: s.orion.lastSeen, vega: s.vega.online ? 'online' : 'offline', vegaLastSeen: s.vega.lastSeen });
      }

      if (url.pathname === '/agent') {
        const auth = req.headers.get('Authorization')?.match(/^Bearer\s+(\S+)$/i)?.[1] ?? '';
        const machine = agentMachine(env, auth);
        if (!machine) return new Response('unauthorized', { status: 401 });
        const claimed = req.headers.get(MACHINE_HEADER)?.trim().toLowerCase() || 'orion';
        if (claimed !== machine) {
          return new Response(`This is the agent token of ${MACHINES[machine].name}, but the daemon says it runs on ${claimed}.`, { status: 403 });
        }
        if (req.headers.get('Upgrade')?.toLowerCase() !== 'websocket') return new Response('expected websocket', { status: 426 });
        // [Claude] Tell the hub the machine that the token proved, in place of the header the daemon sent.
        const forwarded = new Request(req);
        forwarded.headers.set(MACHINE_HEADER, machine);
        return hubOf(env).fetch(forwarded);
      }

      const oauth = env.OAUTH_PROVIDER;

      if (url.pathname === '/authorize' && req.method === 'GET') {
        const request = await oauth.parseAuthRequest(req);
        if (!redirectHostAllowed(request.redirectUri, env.ALLOWED_REDIRECT_HOSTS)) {
          return html(messagePage('Not allowed', `Claude Bridge only signs in for Claude. This request wants to send access to ${new URL(request.redirectUri).hostname}.`), 400);
        }
        const details = await oauth.describeConsent(request);
        const consent = await oauth.beginConsent(request);
        return html(consentPage(details, consent.handle), 200, consent.headers);
      }

      if (url.pathname === '/authorize' && req.method === 'POST') {
        const form = await req.formData();
        const handle = String(form.get('handle') ?? '');
        if (form.get('decision') !== 'approve') {
          const denied = await oauth.denyConsent(req, handle);
          return new Response(null, { status: 302, headers: denied.headers });
        }
        const approved = await oauth.approveConsent(req, handle, { scope: [SCOPE] });
        const verifier = crypto.randomUUID() + crypto.randomUUID();
        const { state, headers } = await oauth.beginUpstream(approved.request, { data: { verifier }, headers: approved.headers });
        const github = new URL('https://github.com/login/oauth/authorize');
        github.searchParams.set('client_id', env.GITHUB_CLIENT_ID);
        github.searchParams.set('redirect_uri', `${env.PUBLIC_URL}/callback`);
        github.searchParams.set('state', state);
        github.searchParams.set('code_challenge', await s256(verifier));
        github.searchParams.set('code_challenge_method', 'S256');
        github.searchParams.set('allow_signup', 'false'); // no scope: only the public profile (id, login)
        headers.set('Location', github.toString());
        return new Response(null, { status: 302, headers });
      }

      if (url.pathname === '/callback' && req.method === 'GET') {
        const { request: original, data, headers } = await oauth.finishUpstream<{ verifier: string }>(req);
        const code = url.searchParams.get('code');
        if (url.searchParams.get('error') || !code) {
          headers.set('Location', authorizationErrorRedirect(original, 'access_denied'));
          return new Response(null, { status: 302, headers });
        }
        const user = await githubUser(env, code, data.verifier);
        if (!user) return html(messagePage('GitHub sign-in failed', 'GitHub did not confirm who you are. Try again.'), 502, headers);
        if (!isAllowed(user.id, env.ALLOWED_GITHUB_IDS)) {
          console.log(JSON.stringify({ refused: user.login, id: user.id }));
          return html(refusedPage(user.login, user.id), 403, headers);
        }
        const props: Props = { githubId: user.id, login: user.login };
        const { redirectTo } = await oauth.completeAuthorization({ request: original, userId: String(user.id), metadata: { login: user.login }, scope: [SCOPE], props });
        headers.set('Location', redirectTo);
        return new Response(null, { status: 302, headers });
      }
    } catch (e) {
      if (e instanceof AuthorizationError && e.redirectTo) return Response.redirect(e.redirectTo, 302);
      if (e instanceof AuthorizationError || e instanceof CimdFetchError) {
        const message = e instanceof AuthorizationError ? e.description : 'This app could not be verified.';
        return html(messagePage('Sign-in stopped', `${message ?? 'The request is not valid.'} Start again from Claude.`), 400);
      }
      throw e;
    }
    return new Response('Not found', { status: 404 });
  },
};

/** Exchange GitHub's code for a token, read the account's id and login, and drop the token. */
async function githubUser(env: Env, code: string, verifier: string): Promise<{ id: number; login: string } | null> {
  const tokenRes = await fetch('https://github.com/login/oauth/access_token', {
    method: 'POST',
    headers: { Accept: 'application/json', 'Content-Type': 'application/json' },
    body: JSON.stringify({ client_id: env.GITHUB_CLIENT_ID, client_secret: env.GITHUB_CLIENT_SECRET, code, redirect_uri: `${env.PUBLIC_URL}/callback`, code_verifier: verifier }),
  });
  const token = (await tokenRes.json().catch(() => ({}))) as { access_token?: string };
  if (!token.access_token) return null;
  const userRes = await fetch('https://api.github.com/user', {
    headers: { Authorization: `Bearer ${token.access_token}`, Accept: 'application/vnd.github+json', 'User-Agent': 'claude-bridge' },
  });
  const user = (await userRes.json().catch(() => ({}))) as { id?: number; login?: string };
  return typeof user.id === 'number' && user.login ? { id: user.id, login: user.login } : null;
}

// The provider needs absolute URLs, which depend on where the Worker runs (PUBLIC_URL): built once.
let provider: OAuthProvider<Env> | undefined;
function oauthProvider(env: Env): OAuthProvider<Env> {
  provider ??= new OAuthProvider<Env>({
    apiRoute: '/mcp',
    apiHandler: mcpApi,
    defaultHandler: site,
    authorizeEndpoint: '/authorize',
    tokenEndpoint: '/token',
    clientRegistrationEndpoint: '/register',
    clientIdMetadataDocumentEnabled: true,
    scopesSupported: [SCOPE],
    requiredScopes: [SCOPE],
    resourceMetadata: { resource: `${env.PUBLIC_URL}/mcp`, authorization_servers: [env.PUBLIC_URL], resource_name: 'Claude Bridge' },
    accessTokenTTL: 3600,
  });
  return provider;
}

export default {
  fetch(req: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    if (!env.PUBLIC_URL || !env.GITHUB_CLIENT_ID || !env.GITHUB_CLIENT_SECRET || !env.ALLOWED_GITHUB_IDS) {
      const url = new URL(req.url);
      // [Claude] The links of the machines and health keep working; sign-in and MCP are refused until configured.
      if (url.pathname !== '/agent' && url.pathname !== '/health') return Promise.resolve(new Response('Claude Bridge sign-in is not configured.', { status: 503 }));
      return site.fetch(req, env);
    }
    return oauthProvider(env).fetch(req, env, ctx);
  },
};

const MACHINE_LIST = Object.keys(MACHINES) as Machine[];
const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
// [Claude] Orion keeps the storage key it had before Vega, so that its last connection time carries over.
const seenKey = (m: Machine) => (m === 'orion' ? 'lastSeen' : `lastSeen:${m}`);
// [Claude] Is the tag of the socket of Orion accepted before Vega.
// [Claude] A socket kept by the hibernation API outlives a deploy, so Orion can still be connected through one.
const LEGACY_TAG = 'agent';
const tagsOf = (m: Machine) => (m === 'orion' ? ['orion', LEGACY_TAG] : [m]);

export class Hub extends DurableObject<Env> {
  private pending = new Map<string, (r: ToolResult) => void>();

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    // Answers the daemon's keep-alive without waking the object.
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair('ping', 'pong'));
  }

  /** [Claude] Returns the newest open socket of `machine`. */
  private agent(machine: Machine): WebSocket | undefined {
    return tagsOf(machine).flatMap((t) => this.ctx.getWebSockets(t)).filter((ws) => ws.readyState === WebSocket.OPEN).pop();
  }

  /** [Claude] Returns the machine of a socket, from the tag it was accepted with. */
  private machineOf(ws: WebSocket): Machine | undefined {
    const tags = this.ctx.getTags(ws);
    return MACHINE_LIST.find((m) => tagsOf(m).some((t) => tags.includes(t)));
  }

  async fetch(req: Request): Promise<Response> {
    const machine = machineNamed(req.headers.get(MACHINE_HEADER)) ?? DEFAULT_MACHINE;
    // [Claude] Replace the old connection of the same machine with the new one; the other machine keeps its own.
    for (const old of tagsOf(machine).flatMap((t) => this.ctx.getWebSockets(t))) old.close(1012, 'replaced');
    const pair = new WebSocketPair();
    this.ctx.acceptWebSocket(pair[1], [machine]);
    await this.ctx.storage.put(seenKey(machine), Date.now());
    return new Response(null, { status: 101, webSocket: pair[0] });
  }

  async status(): Promise<Record<Machine, { online: boolean; lastSeen: number | null }>> {
    const entry = async (m: Machine) => ({ online: !!this.agent(m), lastSeen: (await this.ctx.storage.get<number>(seenKey(m))) ?? null });
    return { orion: await entry('orion'), vega: await entry('vega') };
  }

  async callTool(name: string, args: Record<string, unknown>): Promise<ToolResult> {
    if (name === 'anything_waiting') return this.anythingWaiting(args);
    const machine = routeOf(name, args, await this.ctx.storage.get<Machine>('lastMachine'));
    // [Claude] Leave out the machine, because the daemon has no use for it.
    const { machine: _, ...forwarded } = args;
    const result = await this.callOn(machine, name, forwarded);
    if (name === 'send_to_claude_code' && !args.job && !result.isError) await this.ctx.storage.put('lastMachine', machine);
    return result;
  }

  private async anythingWaiting(args: Record<string, unknown>): Promise<ToolResult> {
    const online = MACHINE_LIST.filter((m) => this.agent(m));
    if (!online.length) return this.offline(DEFAULT_MACHINE);
    const replies = await Promise.all(online.map(async (machine) => ({ machine, result: await this.callOn(machine, 'anything_waiting', args) })));
    return joinWaiting(replies, online.includes(DEFAULT_MACHINE) ? undefined : await this.offline(DEFAULT_MACHINE));
  }

  private async callOn(machine: Machine, name: string, args: Record<string, unknown>): Promise<ToolResult> {
    const ws = this.agent(machine);
    if (!ws) return this.offline(machine);
    const id = crypto.randomUUID();
    const wait = toolWaitSeconds(name, args) * 1000;
    const timeoutMs = wait ? wait + WAIT_TOOL_EXTRA_MS : CALL_TIMEOUT_MS;
    const result = new Promise<ToolResult>((resolve) => {
      this.pending.set(id, resolve);
      setTimeout(() => {
        if (this.pending.delete(id)) {
          resolve({ text: `${capital(MACHINES[machine].name)} didn't answer in time. The request may still have gone through: ask for the job's status before trying again.`, isError: true });
        }
      }, timeoutMs);
    });
    try {
      ws.send(JSON.stringify({ type: 'call', id, tool: name, args } satisfies HubToAgent));
    } catch {
      this.pending.delete(id);
      return this.offline(machine);
    }
    return result;
  }

  private async offline(machine: Machine): Promise<ToolResult> {
    const last = await this.ctx.storage.get<number>(seenKey(machine));
    const mins = last ? Math.max(1, Math.round((Date.now() - last) / 60000)) : 0;
    const ago = last ? ` It was last connected ${mins} minute${mins === 1 ? '' : 's'} ago.` : '';
    if (machine === 'orion') return { text: `Orion isn't connected right now, so I can't reach Claude Code.${ago}`, isError: true };
    return { text: `${capital(MACHINES[machine].name)} isn't connected right now, so I can't reach Claude Code there. Alex starts the bridge there himself.${ago}`, isError: true };
  }

  async webSocketMessage(ws: WebSocket, raw: string | ArrayBuffer): Promise<void> {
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
      const machine = this.machineOf(ws);
      if (machine) await this.ctx.storage.put(seenKey(machine), Date.now());
    }
  }

  async webSocketClose(ws: WebSocket, code: number): Promise<void> {
    const machine = this.machineOf(ws);
    if (machine) await this.ctx.storage.put(seenKey(machine), Date.now());
    try {
      ws.close(code, 'closed');
    } catch {
      // already closed
    }
  }
}
