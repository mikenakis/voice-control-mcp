// The link of the Voice Control MCP daemon to the MCP server on Cloudflare: one outbound WebSocket, kept open. It
// reconnects on its own (1 s, doubling to 60 s) and pings every 30 s; no pong within 10 s means the link is dead.
// The MCP server sends tool calls; each is run against the job runner and its result sent back.

import os from 'node:os';
import { type AgentToServer, type ServerToAgent, JOB_PREFIX_HEADER, MACHINE_HEADER, MACHINE_NAME_HEADER, type ToolResult } from '../shared/protocol.ts';
import { JOB_PREFIX, MACHINE, MACHINE_NAME } from './machine.ts';

export interface ServerLinkOptions {
  url: string; // the agent endpoint of the MCP server, e.g. ws://127.0.0.1:8787/agent
  token: string;
  runTool(name: string, args: Record<string, unknown>): Promise<ToolResult>;
  log?(m: string): void;
  pingMs?: number;
  pongMs?: number;
}

export const VERSION = '0.1.0';

export class ServerLink {
  private o: ServerLinkOptions;
  private ws?: WebSocket;
  private retryMs = 1000;
  private stopped = false;
  private pingTimer?: NodeJS.Timeout;
  private pongTimer?: NodeJS.Timeout;
  private reconnectTimer?: NodeJS.Timeout;
  // [Claude] Whether the current streak of failed attempts to connect has been logged; a streak is logged only once,
  // [Claude] because the attempts go on every minute.
  private failureLogged = false;
  connected = false;

  constructor(o: ServerLinkOptions) {
    this.o = o;
  }

  private log(m: string) {
    (this.o.log ?? console.log)(m);
  }

  start() {
    this.stopped = false;
    this.connect();
  }

  /**
   * [Claude] Closes the connection to the MCP server with `code`, and resolves once the MCP server has acknowledged the
   * [Claude] close, or after a second, so that the MCP server learns the code even when the process exits right after.
   */
  stop(code = 1000, reason = 'stopping'): Promise<void> {
    this.stopped = true;
    clearTimeout(this.reconnectTimer);
    this.clearTimers();
    const ws = this.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) {
      ws?.close();
      return Promise.resolve();
    }
    return new Promise((resolve) => {
      const timer = setTimeout(resolve, 1000);
      ws.addEventListener('close', () => {
        clearTimeout(timer);
        resolve();
      });
      ws.close(code, reason);
    });
  }

  private clearTimers() {
    clearInterval(this.pingTimer);
    clearTimeout(this.pongTimer);
  }

  // [Claude] Every machine shows the same token, so the headers after it tell the MCP server which machine this is.
  private headers(): Record<string, string> {
    return {
      Authorization: `Bearer ${this.o.token}`,
      [MACHINE_HEADER]: MACHINE,
      [JOB_PREFIX_HEADER]: JOB_PREFIX,
      [MACHINE_NAME_HEADER]: encodeURIComponent(MACHINE_NAME),
    };
  }

  private connect() {
    if (this.stopped) return;
    // Node's WebSocket (undici) takes request headers; the MCP server checks the token before upgrading.
    const ws = new WebSocket(this.o.url, { headers: this.headers() } as unknown as string[]);
    this.ws = ws;
    ws.addEventListener('open', () => {
      this.connected = true;
      this.failureLogged = false;
      this.retryMs = 1000;
      this.log(`server link connected to ${this.o.url}`);
      this.send({ type: 'hello', version: VERSION, host: os.hostname() });
      this.pingTimer = setInterval(() => this.ping(), this.o.pingMs ?? 30_000);
    });
    ws.addEventListener('message', (ev) => {
      const raw = typeof ev.data === 'string' ? ev.data : Buffer.from(ev.data as ArrayBuffer).toString();
      if (raw === 'pong') {
        clearTimeout(this.pongTimer);
        return;
      }
      let msg: ServerToAgent;
      try {
        msg = JSON.parse(raw) as ServerToAgent;
      } catch {
        return;
      }
      if (msg.type === 'call') void this.call(msg);
    });
    ws.addEventListener('close', (ev) => this.closed(ws, `closed ${ev.code}${ev.reason ? ` ${ev.reason}` : ''}`));
    ws.addEventListener('error', () => this.closed(ws, 'connection error'));
  }

  private ping() {
    try {
      this.ws?.send('ping');
    } catch {
      return;
    }
    clearTimeout(this.pongTimer);
    this.pongTimer = setTimeout(() => {
      this.log('server link: no pong, reconnecting');
      this.ws?.close(4000, 'no pong');
      if (this.ws) this.closed(this.ws, 'no pong');
    }, this.o.pongMs ?? 10_000);
  }

  private closed(ws: WebSocket, why: string) {
    if (ws !== this.ws) return; // an old socket
    this.ws = undefined;
    this.clearTimers();
    if (this.connected) this.log(`server link ${why}`);
    else if (!this.failureLogged && !this.stopped) {
      this.failureLogged = true;
      void this.logFailure(why);
    }
    this.connected = false;
    if (this.stopped) return;
    const wait = this.retryMs;
    this.retryMs = Math.min(this.retryMs * 2, 60_000);
    this.reconnectTimer = setTimeout(() => this.connect(), wait);
  }

  /**
   * [Claude] Logs a failed attempt to connect, with the HTTP status that the MCP server answers.
   * PEARL: [Claude] The WebSocket of Node reports a refused upgrade only as an error event, without the HTTP status, so
   * a
   * [Claude] refused agent token (401) looks the same as an unreachable MCP server.
   * [Claude] The status is learned from a plain HTTP request to the same address with the same headers, which the MCP
   * [Claude] server answers with 426 when the token and the headers are good.
   */
  private async logFailure(why: string) {
    let answer: string;
    try {
      const r = await fetch(this.o.url.replace(/^ws/, 'http'), { headers: this.headers(), signal: AbortSignal.timeout(10_000) });
      const body = (await r.text()).trim().slice(0, 200);
      answer = `the MCP server answers ${r.status}${body ? ` ${JSON.stringify(body)}` : ''}${r.status === 401 ? ', so it refuses the agent token' : ''}`;
    } catch (e) {
      answer = `the MCP server can't be reached (${(e as Error).cause ?? (e as Error).message})`;
    }
    this.log(`server link can't connect to ${this.o.url} (${why}): ${answer}; trying again until it connects`);
  }

  private async call(msg: Extract<ServerToAgent, { type: 'call' }>) {
    // [Claude] Log the call in full, with its text JSON-encoded, so that each log entry stays on one line.
    const t0 = Date.now();
    this.log(`server link call ${msg.id} arrived: ${msg.tool} ${JSON.stringify(msg.args ?? {})}`);
    let result: ToolResult;
    try {
      result = await this.o.runTool(msg.tool, msg.args ?? {});
    } catch (e) {
      result = { text: `Something went wrong on ${MACHINE_NAME}: ${(e as Error).message}`, isError: true };
    }
    this.log(`server link call ${msg.id} finished in ${Date.now() - t0} ms: ${msg.tool} -> ${result.isError ? 'error ' : ''}${JSON.stringify(result.text)}`);
    this.send({ type: 'result', id: msg.id, ...result });
  }

  private send(m: AgentToServer) {
    try {
      this.ws?.send(JSON.stringify(m));
    } catch {
      // the close handler reconnects
    }
  }
}
