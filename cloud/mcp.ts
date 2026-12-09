// MCP over Streamable HTTP: stateless, JSON replies only (no SSE), which works in Claude voice mode on
// Android. Pure: the tool runner is passed in, so tests run in Node.
// From GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/worker/mcp.ts, adapted.

import { actionListing, actions, checkParameters, LISTING_ACTION, serverInstructions, serverTitle, TOOL_NAMES, TOOLS, type ToolName, type ToolResult } from '../shared/protocol.ts';

export const PROTOCOL_VERSIONS = ['2025-11-25', '2025-06-18', '2025-03-26', '2024-11-05'];

export interface RpcMessage {
  jsonrpc: '2.0';
  id?: string | number | null;
  method?: string;
  params?: Record<string, unknown>;
}

/** [Claude] Runs one action on a machine, with parameters already checked. */
export type ToolRunner = (name: string, args: Record<string, unknown>) => Promise<ToolResult>;

/**
 * [Claude] Runs the action that a call of the tool `tool` names, after checking its parameters.
 * [Claude] `list_actions` and every refusal are answered here in the Worker, so they work even while every machine is
 * [Claude] offline.
 * [Claude] `list_actions` is answered on both tools, because voice Claude may look for it on either.
 */
export async function dispatch(tool: ToolName, args: Record<string, unknown>, runTool: ToolRunner): Promise<ToolResult> {
  const name = String(args.action ?? '').trim();
  if (name === LISTING_ACTION) return { text: actionListing() };
  const all = actions();
  const action = all.find((a) => a.name === name);
  if (!action) {
    const names = [LISTING_ACTION, ...all.filter((a) => a.tool === tool).map((a) => a.name)].join(', ');
    return { text: `There is no action "${name}". The actions of ${tool} are: ${names}. Call "${LISTING_ACTION}" to see the actions of both tools and their parameters.`, isError: true };
  }
  if (action.tool !== tool) return { text: `"${name}" is an action of ${action.tool}, not of ${tool}: call ${action.tool}.`, isError: true };
  const checked = checkParameters(action, args.parameters);
  if ('error' in checked) return { text: checked.error, isError: true };
  return runTool(action.name, checked.parameters);
}

export async function handleRpc(m: RpcMessage, runTool: ToolRunner): Promise<unknown | null> {
  if (!m || typeof m !== 'object' || !m.method) return null; // a response or junk: nothing to answer
  const isNotification = m.id === undefined || m.id === null;
  const ok = (result: unknown) => ({ jsonrpc: '2.0', id: m.id, result });
  const fail = (code: number, message: string) => ({ jsonrpc: '2.0', id: m.id ?? null, error: { code, message } });

  switch (m.method) {
    case 'initialize': {
      const asked = String(m.params?.protocolVersion ?? '');
      return ok({
        protocolVersion: PROTOCOL_VERSIONS.includes(asked) ? asked : PROTOCOL_VERSIONS[0],
        capabilities: { tools: { listChanged: false } },
        serverInfo: { name: 'voice-control-mcp', title: serverTitle(), version: '0.1.0' },
        instructions: serverInstructions(),
      });
    }
    case 'ping':
      return isNotification ? null : ok({});
    case 'tools/list':
      return ok({ tools: TOOLS });
    case 'tools/call': {
      const name = String(m.params?.name ?? '');
      const tool = TOOL_NAMES.find((t) => t === name);
      if (!tool) return fail(-32602, `Unknown tool: ${name}`);
      const args = (m.params?.arguments ?? {}) as Record<string, unknown>;
      try {
        const { text, isError } = await dispatch(tool, args, runTool);
        return ok({ content: [{ type: 'text', text }], ...(isError ? { isError: true } : {}) });
      } catch (e) {
        return ok({ content: [{ type: 'text', text: `Something went wrong: ${(e as Error).message}` }], isError: true });
      }
    }
    default:
      return isNotification ? null : fail(-32601, `Method not found: ${m.method}`);
  }
}

export function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
}

/** One HTTP request to the MCP endpoint, after the access check. */
export async function handleMcpHttp(req: Request, runTool: ToolRunner): Promise<Response> {
  if (req.method !== 'POST') {
    return new Response('voice-control-mcp MCP server: send JSON-RPC with POST.', { status: 405, headers: { Allow: 'POST' } });
  }
  let body: unknown;
  try {
    body = await req.json();
  } catch {
    return json({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'Parse error' } }, 400);
  }
  const messages = Array.isArray(body) ? body : [body];
  const replies = (await Promise.all(messages.map((m) => handleRpc(m as RpcMessage, runTool)))).filter((r) => r !== null);
  if (replies.length === 0) return new Response(null, { status: 202 });
  return json(Array.isArray(body) ? replies : replies[0]);
}

/** Constant-time string compare, so the token check does not leak timing. */
export function sameSecret(a: string, b: string): boolean {
  if (!a || !b || a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}
