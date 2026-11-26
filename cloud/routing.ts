// [Claude] Which machine a call of the hub goes to, and which machine a daemon is, from its agent token. Pure, so that
// [Claude] tests run in Node.

import { DEFAULT_MACHINE, MACHINES, type Machine, machineNamed, machineOfJob, type ToolResult } from '../shared/protocol.ts';
import { sameSecret } from './mcp.ts';

/** [Claude] Returns the machine whose agent token `token` is, or undefined. */
export function agentMachine(env: { AGENT_TOKEN: string; AGENT_TOKEN_VEGA?: string }, token: string): Machine | undefined {
  if (sameSecret(token, env.AGENT_TOKEN)) return 'orion';
  if (env.AGENT_TOKEN_VEGA && sameSecret(token, env.AGENT_TOKEN_VEGA)) return 'vega';
  return undefined;
}

/**
 * [Claude] Returns the machine a call goes to: the one its job or question names, else the one a new job names, else
 * [Claude] the one that got the latest new job.
 */
export function routeOf(name: string, args: Record<string, unknown>, lastMachine: Machine | undefined): Machine {
  const named = machineOfJob(name === 'answer' ? args.question : args.job);
  if (named) return named;
  if (name === 'send_to_claude_code' && !args.job) return machineNamed(args.machine) ?? DEFAULT_MACHINE;
  return lastMachine ?? DEFAULT_MACHINE;
}

/**
 * [Claude] Joins the replies of the connected machines to anything_waiting.
 * [Claude] With only Orion connected, its reply is passed on as it is, as before Vega; Vega is mentioned
 * [Claude] only while it is connected, because Alex starts its bridge only when he wants it.
 */
export function joinWaiting(replies: { machine: Machine; result: ToolResult }[], orionOffline?: ToolResult): ToolResult {
  if (replies.length === 1 && replies[0].machine === DEFAULT_MACHINE) return replies[0].result;
  const parts = [...(orionOffline ? [orionOffline.text] : []), ...replies.map((r) => `On ${MACHINES[r.machine].name}: ${r.result.text}`)];
  return { text: parts.join('\n\n'), isError: replies.every((r) => r.result.isError) || undefined };
}
