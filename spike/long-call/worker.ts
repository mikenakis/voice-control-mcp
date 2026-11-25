// Throwaway test connector: can one MCP tool call from voice Claude stay open for minutes, and can Alex
// keep talking while it waits? No sign-in: the MCP endpoint hides behind a secret path (PATH_TOKEN).
// Every call is logged in one Durable Object, so the log shows who gave up and when.

import { DurableObject } from 'cloudflare:workers';

interface Env {
  LOG: DurableObjectNamespace<CallLog>;
  PATH_TOKEN: string;
}

interface Entry {
  at: string;
  call: string;
  event: string;
}

export class CallLog extends DurableObject {
  async add(call: string, event: string): Promise<void> {
    const now = new Date();
    const entry: Entry = { at: now.toISOString(), call, event };
    await this.ctx.storage.put(`e:${now.getTime().toString().padStart(15, '0')}:${crypto.randomUUID()}`, entry);
  }

  async list(): Promise<Entry[]> {
    const map = await this.ctx.storage.list<Entry>({ prefix: 'e:', reverse: true, limit: 300 });
    return [...map.values()].reverse();
  }
}

const READ = { readOnlyHint: true, openWorldHint: false };
const TOOLS = [
  {
    name: 'wait_quietly',
    title: 'Wait quietly',
    description:
      'Test tool. Holds the call open for the given number of minutes without sending anything, then returns. ' +
      'Call it only when Alex asks for a long-call test.',
    inputSchema: {
      type: 'object',
      properties: { minutes: { type: 'number', description: 'How long to wait, 0.1 to 60 minutes.' } },
      required: ['minutes'],
      additionalProperties: false,
    },
    annotations: READ,
  },
  {
    name: 'wait_with_heartbeats',
    title: 'Wait with heartbeats',
    description:
      'Test tool. Like wait_quietly, but streams a progress notification every 10 seconds while it waits ' +
      '(server-sent events). Call it only when Alex asks for a long-call test with heartbeats.',
    inputSchema: {
      type: 'object',
      properties: { minutes: { type: 'number', description: 'How long to wait, 0.1 to 60 minutes.' } },
      required: ['minutes'],
      additionalProperties: false,
    },
    annotations: READ,
  },
  {
    name: 'mark',
    title: 'Mark',
    description:
      'Test tool. Writes a note into the test log and returns at once. Call it when Alex asks to mark something, ' +
      'including while a wait is still running.',
    inputSchema: {
      type: 'object',
      properties: { note: { type: 'string', description: 'What to write, in Alex\'s words.' } },
      required: ['note'],
      additionalProperties: false,
    },
    annotations: READ,
  },
  {
    name: 'test_log',
    title: 'Test log',
    description: 'Test tool. Returns the test log: when each call started, kept waiting, ended or was abandoned.',
    inputSchema: { type: 'object', properties: {}, additionalProperties: false },
    annotations: READ,
  },
];

const INSTRUCTIONS =
  'Long-call test connector. Alex is testing whether a tool call can stay open for minutes. ' +
  'When he asks, call wait_quietly (or wait_with_heartbeats) with the minutes he names, and tell him when it returns. ' +
  'If he talks to you while it waits, answer him normally; if he asks to mark something, call mark. ' +
  'test_log tells what happened. Keep replies short: he is talking by voice.';

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const elapsed = (t0: number) => `${Math.round((Date.now() - t0) / 1000)} s`;

/**
 * Waits in steps of 10 s, logging each step, so the log shows how long the Worker stayed alive.
 * Returns early when the client hangs up, which the request signal reports.
 */
async function waitLogged(log: DurableObjectStub<CallLog>, call: string, minutes: number, signal: AbortSignal,
  onTick?: (secondsSoFar: number) => void): Promise<boolean> {
  const t0 = Date.now();
  const end = t0 + minutes * 60_000;
  let gone = false;
  signal.addEventListener('abort', () => {
    gone = true;
    log.add(call, `client hung up after ${elapsed(t0)}`);
  });
  while (Date.now() < end && !gone) {
    await sleep(Math.min(10_000, end - Date.now()));
    if (gone) break;
    await log.add(call, `still waiting, ${elapsed(t0)}`);
    onTick?.(Math.round((Date.now() - t0) / 1000));
  }
  return !gone;
}

function clampMinutes(v: unknown): number {
  const n = Number(v);
  return Number.isFinite(n) ? Math.min(Math.max(n, 0.1), 60) : 1;
}

function rpcResult(id: unknown, result: unknown) {
  return { jsonrpc: '2.0', id, result };
}

function text(t: string) {
  return { content: [{ type: 'text', text: t }] };
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
}

async function handleMcp(req: Request, env: Env): Promise<Response> {
  if (req.method !== 'POST') return new Response('POST JSON-RPC here.', { status: 405, headers: { Allow: 'POST' } });
  const log = env.LOG.get(env.LOG.idFromName('log'));
  let m: { id?: unknown; method?: string; params?: Record<string, unknown> };
  try {
    m = await req.json();
  } catch {
    return json({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'Parse error' } }, 400);
  }
  if (Array.isArray(m)) return json({ jsonrpc: '2.0', id: null, error: { code: -32600, message: 'No batches' } }, 400);
  const id = m.id;
  const isNotification = id === undefined || id === null;

  switch (m.method) {
    case 'initialize': {
      await log.add('-', `initialize from ${req.headers.get('user-agent') ?? 'unknown client'}`);
      return json(rpcResult(id, {
        protocolVersion: String(m.params?.protocolVersion ?? '2025-06-18'),
        capabilities: { tools: { listChanged: false } },
        serverInfo: { name: 'long-call-test', title: 'Long-call test', version: '0.1.0' },
        instructions: INSTRUCTIONS,
      }));
    }
    case 'ping':
      return isNotification ? new Response(null, { status: 202 }) : json(rpcResult(id, {}));
    case 'tools/list':
      return json(rpcResult(id, { tools: TOOLS }));
    case 'tools/call':
      break;
    default:
      return isNotification
        ? new Response(null, { status: 202 })
        : json({ jsonrpc: '2.0', id, error: { code: -32601, message: `Method not found: ${m.method}` } });
  }

  const name = String(m.params?.name ?? '');
  const args = (m.params?.arguments ?? {}) as Record<string, unknown>;
  const call = `${name} #${crypto.randomUUID().slice(0, 4)}`;

  if (name === 'mark') {
    await log.add(call, `note: ${String(args.note ?? '')}`);
    return json(rpcResult(id, text('Marked.')));
  }
  if (name === 'test_log') {
    const entries = await log.list();
    const cutoff = Date.now() - 3 * 3600_000;
    const lines = entries.filter((e) => Date.parse(e.at) >= cutoff).map((e) => `${e.at.slice(11, 19)} UTC  ${e.call}  ${e.event}`);
    return json(rpcResult(id, text(lines.length ? lines.join('\n') : 'The log is empty.')));
  }
  if (name !== 'wait_quietly' && name !== 'wait_with_heartbeats') {
    return json({ jsonrpc: '2.0', id, error: { code: -32602, message: `Unknown tool: ${name}` } });
  }

  const minutes = clampMinutes(args.minutes);
  const t0 = Date.now();
  const accept = req.headers.get('accept') ?? '';
  await log.add(call, `started, ${minutes} min, accept: ${accept || 'none'}`);
  const done = () => text(`Waited ${minutes} minutes: started ${new Date(t0).toISOString().slice(11, 19)} UTC, ` +
    `returned ${new Date().toISOString().slice(11, 19)} UTC.`);

  if (name === 'wait_quietly') {
    const stayed = await waitLogged(log, call, minutes, req.signal);
    if (!stayed) return new Response(null, { status: 499 });
    await log.add(call, `returning after ${elapsed(t0)}`);
    return json(rpcResult(id, done()));
  }

  // [Claude] Heartbeats need server-sent events, so a client that does not accept them gets the quiet wait.
  if (!accept.includes('text/event-stream')) {
    await log.add(call, 'client does not accept text/event-stream: waiting quietly instead');
    const stayed = await waitLogged(log, call, minutes, req.signal);
    if (!stayed) return new Response(null, { status: 499 });
    await log.add(call, `returning after ${elapsed(t0)}`);
    return json(rpcResult(id, done()));
  }
  const progressToken = (m.params?._meta as { progressToken?: unknown } | undefined)?.progressToken;
  const { readable, writable } = new TransformStream<Uint8Array, Uint8Array>();
  const writer = writable.getWriter();
  const enc = new TextEncoder();
  const send = (msg: unknown) => writer.write(enc.encode(`event: message\ndata: ${JSON.stringify(msg)}\n\n`)).catch(() => {});
  const work = (async () => {
    const stayed = await waitLogged(log, call, minutes, req.signal, (s) => {
      send(progressToken !== undefined
        ? { jsonrpc: '2.0', method: 'notifications/progress', params: { progressToken, progress: s, total: minutes * 60 } }
        : { jsonrpc: '2.0', method: 'notifications/message', params: { level: 'info', data: `still waiting, ${s} s` } });
    });
    if (stayed) {
      await log.add(call, `returning after ${elapsed(t0)}, progress token: ${progressToken === undefined ? 'none' : 'yes'}`);
      await send(rpcResult(id, done()));
    }
    await writer.close().catch(() => {});
  })();
  void work;
  return new Response(readable, { headers: { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' } });
}

export default {
  async fetch(req: Request, env: Env): Promise<Response> {
    const path = new URL(req.url).pathname;
    if (!env.PATH_TOKEN) return new Response('Not configured.', { status: 503 });
    if (path === `/${env.PATH_TOKEN}/mcp`) return handleMcp(req, env);
    return new Response('Not found.', { status: 404 });
  },
} satisfies ExportedHandler<Env>;
