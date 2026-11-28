// [Claude] Which machine a call of the hub goes to, and which machine a connecting daemon says it is. Pure, so that
// [Claude] tests run in Node.

import { DEFAULT_MACHINE, JOB_PREFIX_HEADER, MACHINE_HEADER, MACHINE_NAME_HEADER, type Machine, type MachineInfo, machineNamed, prefixOfJob, type ToolResult } from '../shared/protocol.ts';

/** [Claude] Represents a machine as the hub knows it: what its daemon said in its headers when it connected. */
export interface KnownMachine extends MachineInfo {
  machine: Machine;
}

/** [Claude] Returns the machine that a connecting daemon describes in its headers, or why the hub refuses it. */
export function agentOf(header: (name: string) => string | null): KnownMachine | { error: string } {
  const machine = machineNamed(header(MACHINE_HEADER));
  if (!machine) return { error: `${MACHINE_HEADER} must name the machine, like "orion".` };
  const prefix = header(JOB_PREFIX_HEADER)?.trim().toLowerCase() ?? '';
  if (!/^[a-z]$/.test(prefix)) return { error: `${JOB_PREFIX_HEADER} must be the letter that the job names of the machine start with.` };
  let name = '';
  try {
    name = decodeURIComponent(header(MACHINE_NAME_HEADER) ?? '').trim();
  } catch {
    // [Claude] Leave the name empty, so that the check below refuses it.
  }
  if (!name || name.length > 40) return { error: `${MACHINE_NAME_HEADER} must be how voice Claude names the machine, like "Orion", URI-encoded.` };
  return { machine, prefix, name };
}

/**
 * [Claude] Returns the machine a call goes to: the one whose letter starts the job or question it names, else the one
 * [Claude] a new job names, else the one that got the latest new job.
 * [Claude] `machineWithPrefix` returns the connected or last connected machine whose job names start with a letter.
 */
export function routeOf(name: string, args: Record<string, unknown>, lastMachine: Machine | undefined, machineWithPrefix: (prefix: string) => Machine | undefined): Machine {
  const prefix = prefixOfJob(name === 'answer' ? args.question : args.job);
  const named = prefix ? machineWithPrefix(prefix) : undefined;
  if (named) return named;
  if (name === 'send_to_claude_code' && !args.job) return String(args.machine ?? '').trim().toLowerCase() || DEFAULT_MACHINE;
  return lastMachine ?? DEFAULT_MACHINE;
}

/**
 * [Claude] Joins the replies of the connected machines to anything_waiting.
 * [Claude] With only Orion connected, its reply is passed on as it is; the other machines are mentioned only while
 * [Claude] they are connected, because Alex starts their bridge only when he wants it.
 */
export function joinWaiting(replies: { machine: Machine; name: string; result: ToolResult }[], orionOffline?: ToolResult): ToolResult {
  if (replies.length === 1 && replies[0].machine === DEFAULT_MACHINE) return replies[0].result;
  const parts = [...(orionOffline ? [orionOffline.text] : []), ...replies.map((r) => `On ${r.name}: ${r.result.text}`)];
  return { text: parts.join('\n\n'), isError: replies.every((r) => r.result.isError) || undefined };
}
