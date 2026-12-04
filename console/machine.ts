// [Claude] The machine this daemon runs on, from BRIDGE_MACHINE ("orion", the default, or another machine of MACHINES).
// [Claude] It decides the letter of the job names (j1 on Orion, m1 on Vega) and how texts name the machine.

import { DEFAULT_MACHINE, MACHINES, type Machine, machineNamed } from '../shared/protocol.ts';

function fromEnvironment(): Machine {
  const raw = process.env.BRIDGE_MACHINE;
  if (!raw) return DEFAULT_MACHINE;
  const machine = machineNamed(raw);
  if (!machine || !MACHINES[machine]) throw new Error(`BRIDGE_MACHINE is "${raw}", which is not one of: ${Object.keys(MACHINES).join(', ')}.`);
  return machine;
}

export const MACHINE: Machine = fromEnvironment();
/** [Claude] The name of this machine in a sentence: "Orion", "Vega". */
export const MACHINE_NAME = MACHINES[MACHINE].name;
/** [Claude] The name of this machine at the start of a sentence: "Orion", "Vega". */
export const MACHINE_SUBJECT = MACHINE_NAME.charAt(0).toUpperCase() + MACHINE_NAME.slice(1);
/** [Claude] The letter the names of the jobs of this machine start with. */
export const JOB_PREFIX = MACHINES[MACHINE].prefix;
