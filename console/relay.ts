// The link of the bridge daemon to the cloud relay: one outbound WebSocket, kept open. It reconnects on its own
// (1 s, doubling to 60 s) and pings every 30 s; no pong within 10 s means the link is dead.
// The relay sends tool calls; each is run against the job runner and its result sent back.

import os from 'node:os';
import { type AgentToRelay, type RelayToAgent, JOB_PREFIX_HEADER, MACHINE_HEADER, MACHINE_NAME_HEADER, type ToolResult } from '../shared/protocol.ts';
import { JOB_PREFIX, MACHINE, MACHINE_NAME } from './machine.ts';

export interface RelayOptions {
  url: string; // the agent endpoint of the relay, e.g. ws://127.0.0.1:8787/agent
  token: string;
  runTool(name: string, args: Record<string, unknown>): Promise<ToolResult>;
  log?(m: string): void;
  pingMs?: number;
  pongMs?: number;
}

export const VERSION = '0.1.0';

export class Relay {
  private o: RelayOptions;
  private ws?: WebSocket;
  private retryMs = 1000;
  private stopped = false;
  private pingTimer?: NodeJS.Timeout;
  private pongTimer?: NodeJS.Timeout;
  private reconnectTimer?: NodeJS.Timeout;
  connected = false;

  constructor(o: RelayOptions) {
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
   * [Claude] Closes the connection to the relay with `code`, and resolves once the relay has acknowledged the close, or
   * [Claude] after a second, so that the relay learns the code even when the process exits right after.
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

  private connect() {
    if (this.stopped) return;
    // Node's WebSocket (undici) takes request headers; the relay checks the token before upgrading.
    // [Claude] Every machine shows the same token, so the headers after it tell the relay which machine this is.
    const headers = {
      Authorization: `Bearer ${this.o.token}`,
      [MACHINE_HEADER]: MACHINE,
      [JOB_PREFIX_HEADER]: JOB_PREFIX,
      [MACHINE_NAME_HEADER]: encodeURIComponent(MACHINE_NAME),
    };
    const ws = new WebSocket(this.o.url, { headers } as unknown as string[]);
    this.ws = ws;
    ws.addEventListener('open', () => {
      this.connected = true;
      this.retryMs = 1000;
      this.log(`relay connected to ${this.o.url}`);
      this.send({ type: 'hello', version: VERSION, host: os.hostname() });
      this.pingTimer = setInterval(() => this.ping(), this.o.pingMs ?? 30_000);
    });
    ws.addEventListener('message', (ev) => {
      const raw = typeof ev.data === 'string' ? ev.data : Buffer.from(ev.data as ArrayBuffer).toString();
      if (raw === 'pong') {
        clearTimeout(this.pongTimer);
        return;
      }
      let msg: RelayToAgent;
      try {
        msg = JSON.parse(raw) as RelayToAgent;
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
      this.log('relay: no pong, reconnecting');
      this.ws?.close(4000, 'no pong');
      if (this.ws) this.closed(this.ws, 'no pong');
    }, this.o.pongMs ?? 10_000);
  }

  private closed(ws: WebSocket, why: string) {
    if (ws !== this.ws) return; // an old socket
    this.ws = undefined;
    this.clearTimers();
    if (this.connected) this.log(`relay ${why}`);
    this.connected = false;
    if (this.stopped) return;
    const wait = this.retryMs;
    this.retryMs = Math.min(this.retryMs * 2, 60_000);
    this.reconnectTimer = setTimeout(() => this.connect(), wait);
  }

  private async call(msg: Extract<RelayToAgent, { type: 'call' }>) {
    // [Claude] Log the call in full, with its text JSON-encoded, so that each log entry stays on one line.
    const t0 = Date.now();
    this.log(`relay call ${msg.id} arrived: ${msg.tool} ${JSON.stringify(msg.args ?? {})}`);
    let result: ToolResult;
    try {
      result = await this.o.runTool(msg.tool, msg.args ?? {});
    } catch (e) {
      result = { text: `Something went wrong on ${MACHINE_NAME}: ${(e as Error).message}`, isError: true };
    }
    this.log(`relay call ${msg.id} finished in ${Date.now() - t0} ms: ${msg.tool} -> ${result.isError ? 'error ' : ''}${JSON.stringify(result.text)}`);
    this.send({ type: 'result', id: msg.id, ...result });
  }

  private send(m: AgentToRelay) {
    try {
      this.ws?.send(JSON.stringify(m));
    } catch {
      // the close handler reconnects
    }
  }
}
