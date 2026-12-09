// [Claude] Which machine a call of the MCP server goes to, and which machine a connecting daemon says it is. Pure, so
// [Claude] that tests run in Node.

import { config } from '../shared/config.ts';
import { JOB_PREFIX_HEADER, MACHINE_HEADER, MACHINE_NAME_HEADER, type Machine, type MachineInfo, machineNamed, machineOfRef, type ToolResult } from '../shared/protocol.ts';

/** [Claude] Represents a machine as the MCP server knows it: what its daemon said in its headers when it connected. */
export interface KnownMachine extends MachineInfo {
  machine: Machine;
}

/** [Claude] Returns the machine that a connecting daemon describes in its headers, or why the MCP server refuses it. */
export function agentOf(header: (name: string) => string | null): KnownMachine | { error: string } {
  const machine = machineNamed(header(MACHINE_HEADER));
  if (!machine) return { error: `${MACHINE_HEADER} must name the machine, like "desktop".` };
  const prefix = header(JOB_PREFIX_HEADER)?.trim().toLowerCase() ?? '';
  if (!/^[a-z]$/.test(prefix)) return { error: `${JOB_PREFIX_HEADER} must be the letter that the job names of the machine start with.` };
  let name = '';
  try {
    name = decodeURIComponent(header(MACHINE_NAME_HEADER) ?? '').trim();
  } catch {
    // [Claude] Leave the name empty, so that the check below refuses it.
  }
  if (!name || name.length > 40) return { error: `${MACHINE_NAME_HEADER} must be how voice Claude names the machine, like "the desktop", URI-encoded.` };
  return { machine, prefix, name };
}

/**
 * [Claude] Returns the machine a call goes to: the one that the reference of the question it answers names, else the
 * [Claude] one it names, else the default machine of the configuration for new work, else the one that got the latest
 * [Claude] message.
 */
export function routeOf(name: string, args: Record<string, unknown>, lastMachine: Machine | undefined): Machine {
  const named = (name === 'answer' ? machineOfRef(args.ref) : undefined) ?? machineNamed(args.machine);
  if (named) return named;
  if (name === 'send_to_claude_code' && args.new_work === true) return config().defaultMachine;
  return lastMachine ?? config().defaultMachine;
}

/**
 * [Claude] Joins the replies of the connected machines to anything_waiting.
 * [Claude] With only the default machine connected, its reply is passed on as it is; the other machines are mentioned
 * [Claude] only while they are connected, because Voice Control MCP may run there only now and then.
 */
export function joinWaiting(replies: { machine: Machine; name: string; result: ToolResult }[], defaultOffline?: ToolResult): ToolResult {
  if (replies.length === 1 && replies[0].machine === config().defaultMachine) return replies[0].result;
  const parts = [...(defaultOffline ? [defaultOffline.text] : []), ...replies.map((r) => `On ${r.name}: ${r.result.text}`)];
  return { text: parts.join('\n\n'), isError: replies.every((r) => r.result.isError) || undefined };
}
