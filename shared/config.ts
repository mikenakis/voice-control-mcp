// [Claude] The settings of one owner of Voice Control MCP: who the owner is, which machines run a daemon, and on which
// [Claude] domain the MCP server runs.
// [Claude] They are kept out of the repository, in the file config.json of the state folder (~/.voice-control-mcp), so
// [Claude] that the repository names nobody; the same file goes to every machine.
// [Claude] The daemons read the file when they start (daemon/config.ts); the Worker gets its content when it is
// [Claude] deployed (daemon/deploy-worker.ts), as the variable VOICE_CONTROL_CONFIG.
// [Claude] Pure TypeScript, no imports: the Worker and Node both load it.

/**
 * [Claude] Names a machine that runs a Voice Control MCP daemon: a lowercase word, like "desktop" or "laptop".
 * [Claude] The MCP server has no list of machines: it learns each one from the headers its daemon connects with.
 */
export type Machine = string;

/** [Claude] Describes a machine in the configuration. */
export interface MachineConfig {
  /** [Claude] How voice Claude names the machine in a sentence: "the desktop", "Vega". */
  name: string;
  /** [Claude] The letter that the internal names of its jobs start with, different on each machine. */
  prefix: string;
  /**
   * [Claude] What voice Claude is told about the machine, such as "a Windows PC, connected only while its owner runs
   * [Claude] Voice Control MCP there".
   */
  description?: string;
  /**
   * [Claude] Whether the jobs of the machine run Claude Code with --dangerously-skip-permissions, so that nothing in
   * [Claude] them waits for a permission question; the deny rules still hold.
   */
  skipPermissions?: boolean;
}

export interface VoiceControlConfig {
  /**
   * [Claude] The domain of the MCP server on Cloudflare, such as `voice-control-mcp.example.com`.
   * [Claude] The deploy script serves the Worker on it, and the daemons connect to `wss://<domain>/agent`; without it,
   * [Claude] nothing can be deployed and the daemons serve only their own terminal.
   */
  domain?: string;
  /** [Claude] How the texts of Voice Control MCP name its owner, the person who talks to voice Claude: "Alex". */
  user: string;
  /** [Claude] The machine that gets new work unless the owner names another. */
  defaultMachine: Machine;
  machines: Record<Machine, MachineConfig>;
  /**
   * [Claude] What the instructions of the MCP server say that the connector gives access to.
   * [Claude] The Claude app resets the "always allow" permission of the tools of a connector whenever their definition
   * [Claude] changes, so changing this, or `user`, which the instructions also name, resets that permission.
   */
  serverSubject: string;
  /** [Claude] Permission rules that every job gets in addition to the allow rules of deploy/job-permissions.json. */
  extraAllow: string[];
  /**
   * [Claude] Whether jobs run with Remote Control, which shows them in the Claude app and on claude.ai/code.
   * [Claude] The Claude app notifies the phone each time a job with Remote Control ends a turn, so it is off by
   * [Claude] default.
   */
  remoteControl: boolean;
}

/** [Claude] Is the configuration of an owner who has written no config.json: one machine, called "main". */
export const DEFAULT_CONFIG: VoiceControlConfig = {
  user: 'the user',
  defaultMachine: 'main',
  machines: { main: { name: 'the main machine', prefix: 'j' } },
  serverSubject: 'Claude Code on the machines of the user',
  extraAllow: [],
  remoteControl: false,
};

/** [Claude] Returns the machine named by `raw` (" Vega " gives "vega"), or undefined if it is no machine name. */
export function machineNamed(raw: unknown): Machine | undefined {
  const name = String(raw ?? '').trim().toLowerCase();
  return /^[a-z][a-z0-9-]{0,31}$/.test(name) ? name : undefined;
}

/**
 * [Claude] Returns the configuration in the JSON text `text`, with the defaults filled in, or throws an error that
 * [Claude] names `source` and what is wrong.
 * [Claude] An empty or missing text gives DEFAULT_CONFIG.
 */
export function parseConfig(text: string | undefined, source: string): VoiceControlConfig {
  if (!text?.trim()) return DEFAULT_CONFIG;
  const fail = (problem: string): never => {
    throw new Error(`Voice Control MCP configuration in ${source} ${problem}`);
  };
  let raw: Record<string, unknown>;
  try {
    raw = JSON.parse(text) as Record<string, unknown>;
  } catch (e) {
    return fail(`is not JSON: ${(e as Error).message}`);
  }
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return fail('must be a JSON object.');
  const textOf = (key: string, fallback: string): string => {
    const v = raw[key];
    if (v === undefined) return fallback;
    if (typeof v !== 'string' || !v.trim()) return fail(`needs "${key}" as a text.`);
    return v.trim();
  };
  const user = textOf('user', DEFAULT_CONFIG.user);
  const domain = raw.domain;
  if (domain !== undefined && (typeof domain !== 'string' || !/^[a-z0-9.-]+(:\d+)?$/i.test(domain.trim()))) fail('needs "domain" as a domain name, such as voice-control-mcp.example.com.');
  const machines: Record<Machine, MachineConfig> = {};
  const rawMachines = raw.machines ?? DEFAULT_CONFIG.machines;
  if (typeof rawMachines !== 'object' || rawMachines === null || Array.isArray(rawMachines)) return fail('needs "machines" as an object.');
  for (const [key, value] of Object.entries(rawMachines as Record<string, unknown>)) {
    const machine = machineNamed(key);
    if (machine !== key) fail(`names the machine "${key}", but a machine is a lowercase word, like "desktop".`);
    const m = value as Partial<MachineConfig>;
    if (typeof m?.name !== 'string' || !m.name.trim() || m.name.length > 40) fail(`needs a "name" of at most 40 characters for the machine "${key}".`);
    if (typeof m.prefix !== 'string' || !/^[a-z]$/.test(m.prefix)) fail(`needs a "prefix" of one lowercase letter for the machine "${key}".`);
    if (m.description !== undefined && typeof m.description !== 'string') fail(`needs "description" as a text for the machine "${key}".`);
    if (m.skipPermissions !== undefined && typeof m.skipPermissions !== 'boolean') fail(`needs "skipPermissions" as true or false for the machine "${key}".`);
    machines[key] = {
      name: m.name!.trim(),
      prefix: m.prefix!,
      ...(m.description?.trim() ? { description: m.description.trim() } : {}),
      ...(m.skipPermissions ? { skipPermissions: true } : {}),
    };
  }
  const keys = Object.keys(machines);
  if (!keys.length) fail('names no machine.');
  const prefixes = keys.map((k) => machines[k].prefix);
  if (new Set(prefixes).size !== prefixes.length) fail('gives two machines the same "prefix".');
  const defaultMachine = textOf('defaultMachine', keys[0]);
  if (!machines[defaultMachine]) fail(`names "${defaultMachine}" as "defaultMachine", which is not one of its machines.`);
  const extraAllow = raw.extraAllow ?? [];
  if (!Array.isArray(extraAllow) || !extraAllow.every((x) => typeof x === 'string' && x.trim())) fail('needs "extraAllow" as a list of permission rules.');
  const remoteControl = raw.remoteControl ?? false;
  if (typeof remoteControl !== 'boolean') fail('needs "remoteControl" as true or false.');
  return { ...(domain ? { domain: (domain as string).trim() } : {}), user, defaultMachine, machines, serverSubject: textOf('serverSubject', `Claude Code on the machines of ${user}`), extraAllow: extraAllow as string[], remoteControl: remoteControl as boolean };
}

let current: VoiceControlConfig = DEFAULT_CONFIG;

/** [Claude] Returns the configuration in use. */
export function config(): VoiceControlConfig {
  return current;
}

/** [Claude] Puts `c` in use; the texts of Voice Control MCP read it each time they are made. */
export function useConfig(c: VoiceControlConfig): void {
  current = c;
}

/** [Claude] Returns `s` with its first letter in upper case, for a name at the start of a sentence: "The user". */
export const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

/** [Claude] Returns how the texts name the owner: "Alex", or "the user". */
export const user = () => current.user;

/** [Claude] Returns how voice Claude names the default machine: "Orion", "the main machine". */
export const defaultMachineName = () => current.machines[current.defaultMachine].name;
