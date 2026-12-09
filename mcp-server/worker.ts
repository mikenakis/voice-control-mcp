// [Claude] The MCP server on Cloudflare: a Cloudflare Worker with one Durable Object, Relay.
//   POST /mcp        MCP endpoint for voice Claude (the custom connector); OAuth 2.1 bearer tokens only
//   GET  /authorize  consent page, then GitHub sign-in; /callback finishes it (only allowed GitHub ids)
//   /token, /register, /.well-known/*   OAuth endpoints, served by @cloudflare/workers-oauth-provider
// [Claude]   GET  /agent      WebSocket from the daemon of a machine (Authorization: Bearer <the agent token>, and the
// [Claude]                    headers that describe the machine)
// [Claude]   GET  /health     "ok", plus whether each machine is connected
// [Claude] The Durable Object Relay holds one WebSocket per machine and forwards each tool call to the machine it is
// [Claude] for.
// Relay and timeouts borrowed from GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/worker/index.ts.

import { DurableObject } from 'cloudflare:workers';
import { AuthorizationError, CimdFetchError, OAuthProvider, authorizationErrorRedirect, type OAuthHelpers } from '@cloudflare/workers-oauth-provider';
import { capital, config, defaultMachineName, parseConfig, useConfig, user } from '../shared/config.ts';
import { type AgentToServer, type ServerToAgent, type Machine, MAX_WAIT_SECONDS, RESTART_CLOSE_CODE, RESTART_HOLD_SECONDS, type ToolResult, toolWaitSeconds } from '../shared/protocol.ts';
import { agentOf, joinWaiting, type KnownMachine, routeOf } from './routing.ts';
import { consentPage, isAllowed, messagePage, redirectHostAllowed, refusedPage } from './auth.ts';
import { handleMcpHttp, json, sameSecret } from './mcp.ts';

interface Env {
  RELAY: DurableObjectNamespace<Relay>;
  OAUTH_KV: KVNamespace;
  OAUTH_PROVIDER: OAuthHelpers; // set by OAuthProvider for the default handler
  AGENT_TOKEN: string; // [Claude] shared by the daemons of all the machines
  PUBLIC_URL: string; // e.g. http://localhost:8787 locally; [Claude] https://<the domain of the Worker> when deployed
  GITHUB_CLIENT_ID: string;
  GITHUB_CLIENT_SECRET: string;
  ALLOWED_GITHUB_IDS: string; // "123,456": numeric GitHub user ids
  ALLOWED_REDIRECT_HOSTS?: string; // default claude.ai,claude.com
  /** [Claude] The configuration of the owner (shared/config.ts) as JSON, set by `npm run deploy:mcp-server`. */
  VOICE_CONTROL_CONFIG?: string;
}

let configText: string | undefined;

/**
 * [Claude] Puts in use the configuration that the Worker was deployed with.
 * [Claude] It is parsed again only when the text differs from the one in use.
 */
function configure(env: Env): void {
  if (env.VOICE_CONTROL_CONFIG === configText) return;
  useConfig(parseConfig(env.VOICE_CONTROL_CONFIG, 'the variable VOICE_CONTROL_CONFIG of the Worker'));
  configText = env.VOICE_CONTROL_CONFIG;
}

/** What a token carries (encrypted by the library); checked again on every MCP request. */
interface Props {
  githubId: number;
  login: string;
}

const SCOPE = 'voice-control-mcp';

// [Claude] claude.ai hangs up on a call after 240 s without a reply, so even the wait of wait_for_job
// [Claude] (MAX_WAIT_SECONDS), with the margins below, answers before that.
const CALL_TIMEOUT_MS = 15_000;
const WAIT_TOOL_EXTRA_MS = 5_000;
const HARD_TIMEOUT_MS = MAX_WAIT_SECONDS * 1000 + 10_000;

// [Claude] Cloudflare now and then resets the Durable Object Relay (j118 on 2026-11-25): the call in flight fails with
// [Claude] "Network connection lost", and for about 15 s every new call fails with "internal error", until the machines
// [Claude] reconnect.
// [Claude] The work on the machines is not affected, so voice Claude only needs to ask again.
const RELAY_RESTARTING: ToolResult = {
  text: 'Voice Control MCP is restarting. Try again in a few seconds; the work on the machine keeps running.',
  isError: true,
};

// [Claude] The Durable Object keeps the name 'hub' that it had when the class Relay was called Hub, because a new name
// [Claude] would get a new object, without the machines and the last machine kept in the storage of the old one.
const relayOf = (env: Env) => env.RELAY.get(env.RELAY.idFromName('hub'));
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
    const relay = relayOf(env);
    return handleMcpHttp(req, async (name, args) => {
      const t0 = Date.now();
      const late = new Promise<ToolResult>((resolve) =>
        setTimeout(() => resolve({ text: "Claude Code didn't answer in time. Ask for the status before trying again.", isError: true }), HARD_TIMEOUT_MS),
      );
      // [Claude] Answer every exception from the Durable Object Relay as a restart of Relay.
      // [Claude] callTool returns a timeout and an offline machine as results, so an exception comes only from the
      // [Claude] Durable Object itself.
      const r = await Promise.race([relay.callTool(name, args), late]).catch((e: unknown) => {
        console.log(JSON.stringify({ tool: name, relayError: (e as Error)?.message ?? String(e) }));
        return RELAY_RESTARTING;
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
        const s = await relayOf(env).status();
        return json({ ok: true, machines: s });
      }

      if (url.pathname === '/agent') {
        const auth = req.headers.get('Authorization')?.match(/^Bearer\s+(\S+)$/i)?.[1] ?? '';
        if (!sameSecret(auth, env.AGENT_TOKEN)) return new Response('unauthorized', { status: 401 });
        const agent = agentOf((h) => req.headers.get(h));
        if ('error' in agent) return new Response(agent.error, { status: 400 });
        if (req.headers.get('Upgrade')?.toLowerCase() !== 'websocket') return new Response('expected websocket', { status: 426 });
        return relayOf(env).fetch(req);
      }

      const oauth = env.OAUTH_PROVIDER;

      if (url.pathname === '/authorize' && req.method === 'GET') {
        const request = await oauth.parseAuthRequest(req);
        if (!redirectHostAllowed(request.redirectUri, env.ALLOWED_REDIRECT_HOSTS)) {
          return html(messagePage('Not allowed', `Voice Control MCP only signs in for Claude. This request wants to send access to ${new URL(request.redirectUri).hostname}.`), 400);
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
    headers: { Authorization: `Bearer ${token.access_token}`, Accept: 'application/vnd.github+json', 'User-Agent': 'voice-control-mcp' },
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
    resourceMetadata: { resource: `${env.PUBLIC_URL}/mcp`, authorization_servers: [env.PUBLIC_URL], resource_name: 'Voice Control MCP' },
    accessTokenTTL: 3600,
  });
  return provider;
}

export default {
  fetch(req: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    configure(env);
    if (!env.PUBLIC_URL || !env.GITHUB_CLIENT_ID || !env.GITHUB_CLIENT_SECRET || !env.ALLOWED_GITHUB_IDS) {
      const url = new URL(req.url);
      // [Claude] The links of the machines and health keep working; sign-in and MCP are refused until configured.
      if (url.pathname !== '/agent' && url.pathname !== '/health') return Promise.resolve(new Response('Voice Control MCP sign-in is not configured.', { status: 503 }));
      return site.fetch(req, env);
    }
    return oauthProvider(env).fetch(req, env, ctx);
  },
};

/**
 * [Claude] Represents a machine that has connected, with the time it was last seen connected, and the time its daemon
 * [Claude] exited for a restart, if it has not connected again since.
 */
type SeenMachine = KnownMachine & { lastSeen: number; restartingAt?: number };

/**
 * [Claude] Is the storage key of the machines that have connected, by machine.
 * [Claude] The Durable Object Relay learns the machines from the connections of their daemons, so this record is its
 * [Claude] only list of them.
 */
const MACHINES_KEY = 'machines';

export class Relay extends DurableObject<Env> {
  private pending = new Map<string, (r: ToolResult) => void>();

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    configure(env);
    // Answers the daemon's keep-alive without waking the object.
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair('ping', 'pong'));
  }

  private async machines(): Promise<Record<Machine, SeenMachine>> {
    return (await this.ctx.storage.get<Record<Machine, SeenMachine>>(MACHINES_KEY)) ?? {};
  }

  /** [Claude] Records that `machine` was seen connected just now, and whether its daemon is exiting for a restart. */
  private async seen(machine: Machine, restarting = false): Promise<void> {
    const machines = await this.machines();
    if (!machines[machine]) return;
    machines[machine].lastSeen = Date.now();
    if (restarting) machines[machine].restartingAt = Date.now();
    await this.ctx.storage.put(MACHINES_KEY, machines);
  }

  /** [Claude] Returns the newest open socket of `machine`. */
  private agent(machine: Machine): WebSocket | undefined {
    return this.ctx.getWebSockets(machine).filter((ws) => ws.readyState === WebSocket.OPEN).pop();
  }

  /** [Claude] Returns the machine of a socket, from the tag it was accepted with. */
  private machineOf(ws: WebSocket): Machine | undefined {
    return this.ctx.getTags(ws)[0];
  }

  /** [Claude] Returns the machines that have an open socket. */
  private online(): Machine[] {
    const open = this.ctx.getWebSockets().filter((ws) => ws.readyState === WebSocket.OPEN);
    return [...new Set(open.map((ws) => this.machineOf(ws)).filter((m) => m !== undefined))];
  }

  /** [Claude] Returns how voice Claude names `machine`, falling back to the machine itself for one never seen. */
  private async nameOf(machine: Machine): Promise<string> {
    return (await this.machines())[machine]?.name ?? capital(machine);
  }

  /** [Claude] Accepts the connection of a daemon, which /agent has already checked, headers included. */
  async fetch(req: Request): Promise<Response> {
    const agent = agentOf((h) => req.headers.get(h));
    if ('error' in agent) return new Response(agent.error, { status: 400 });
    const machines = await this.machines();
    // [Claude] Replace the old connection of the same machine with the new one, so that a restarted daemon is never
    // [Claude] locked out by its own stale connection; the other machines keep their own.
    for (const old of this.ctx.getWebSockets(agent.machine)) old.close(1012, 'replaced');
    const pair = new WebSocketPair();
    this.ctx.acceptWebSocket(pair[1], [agent.machine]);
    machines[agent.machine] = { ...agent, lastSeen: Date.now() };
    await this.ctx.storage.put(MACHINES_KEY, machines);
    return new Response(null, { status: 101, webSocket: pair[0] });
  }

  async status(): Promise<Record<Machine, { name: string; online: boolean; lastSeen: number | null }>> {
    const machines = await this.machines();
    const all = [...new Set([...Object.keys(machines), ...this.online()])];
    return Object.fromEntries(all.map((m) => [m, { name: machines[m]?.name ?? capital(m), online: !!this.agent(m), lastSeen: machines[m]?.lastSeen ?? null }]));
  }

  async callTool(name: string, args: Record<string, unknown>): Promise<ToolResult> {
    if (name === 'anything_waiting') return this.anythingWaiting(args);
    const machine = routeOf(name, args, await this.ctx.storage.get<Machine>('lastMachine'));
    // [Claude] Leave out the machine, because the daemon has no use for it.
    const { machine: _, ...forwarded } = args;
    const result = await this.callOn(machine, name, forwarded);
    if (name === 'send_to_claude_code' && !result.isError) await this.ctx.storage.put('lastMachine', machine);
    return result;
  }

  private async anythingWaiting(args: Record<string, unknown>): Promise<ToolResult> {
    const online = this.online();
    const main = config().defaultMachine;
    if (!online.length) return this.offline(main);
    const replies = await Promise.all(online.map(async (machine) => ({ machine, name: await this.nameOf(machine), result: await this.callOn(machine, 'anything_waiting', args) })));
    return joinWaiting(replies, online.includes(main) ? undefined : await this.offline(main));
  }

  /**
   * [Claude] Returns the open socket of `machine`, waiting for its daemon to connect again while it restarts (up to
   * [Claude] RESTART_HOLD_SECONDS after it exited), so that a call made during a restart is held instead of refused.
   */
  private async agentAfterRestart(machine: Machine): Promise<WebSocket | undefined> {
    const restartingAt = (await this.machines())[machine]?.restartingAt ?? 0;
    const until = restartingAt + RESTART_HOLD_SECONDS * 1000;
    let ws = this.agent(machine);
    while (!ws && Date.now() < until) {
      await new Promise((r) => setTimeout(r, 500));
      ws = this.agent(machine);
    }
    return ws;
  }

  private async callOn(machine: Machine, name: string, args: Record<string, unknown>): Promise<ToolResult> {
    const ws = await this.agentAfterRestart(machine);
    if (!ws) return this.offline(machine);
    const spoken = capital(await this.nameOf(machine));
    const id = crypto.randomUUID();
    const wait = toolWaitSeconds(name, args) * 1000;
    const timeoutMs = wait ? wait + WAIT_TOOL_EXTRA_MS : CALL_TIMEOUT_MS;
    const result = new Promise<ToolResult>((resolve) => {
      this.pending.set(id, resolve);
      setTimeout(() => {
        if (this.pending.delete(id)) {
          resolve({ text: `${spoken} didn't answer in time. The request may still have gone through: ask for the status before trying again.`, isError: true });
        }
      }, timeoutMs);
    });
    try {
      ws.send(JSON.stringify({ type: 'call', id, tool: name, args } satisfies ServerToAgent));
    } catch {
      this.pending.delete(id);
      return this.offline(machine);
    }
    return result;
  }

  private async offline(machine: Machine): Promise<ToolResult> {
    const known = (await this.machines())[machine];
    const last = known?.lastSeen;
    const mins = last ? Math.max(1, Math.round((Date.now() - last) / 60000)) : 0;
    const ago = last ? ` It was last connected ${mins} minute${mins === 1 ? '' : 's'} ago.` : '';
    if (machine === config().defaultMachine) return { text: `${capital(defaultMachineName())} isn't connected right now, so I can't reach Claude Code.${ago}`, isError: true };
    if (!known) return { text: `No machine called "${machine}" has connected to Voice Control MCP, so I can't reach Claude Code there. ${capital(user())} starts Voice Control MCP there.`, isError: true };
    return { text: `${capital(known.name)} isn't connected right now, so I can't reach Claude Code there. ${capital(user())} starts Voice Control MCP there.${ago}`, isError: true };
  }

  async webSocketMessage(ws: WebSocket, raw: string | ArrayBuffer): Promise<void> {
    let msg: AgentToServer;
    try {
      msg = JSON.parse(typeof raw === 'string' ? raw : new TextDecoder().decode(raw)) as AgentToServer;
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
      if (machine) await this.seen(machine);
    }
  }

  async webSocketClose(ws: WebSocket, code: number): Promise<void> {
    const machine = this.machineOf(ws);
    if (machine) await this.seen(machine, code === RESTART_CLOSE_CODE);
    try {
      ws.close(code, 'closed');
    } catch {
      // already closed
    }
  }
}
