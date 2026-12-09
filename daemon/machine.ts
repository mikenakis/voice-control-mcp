// [Claude] The machine this daemon runs on, from VOICE_CONTROL_MACHINE (default: the default machine of the
// [Claude] configuration).
// [Claude] It decides the letter of the job names (j1, m1) and how texts name the machine.

import { CONFIG } from './config.ts';
import { type Machine, machineNamed } from '../shared/config.ts';

function fromEnvironment(): Machine {
  const raw = process.env.VOICE_CONTROL_MACHINE;
  if (!raw) return CONFIG.defaultMachine;
  const machine = machineNamed(raw);
  if (!machine || !CONFIG.machines[machine]) throw new Error(`VOICE_CONTROL_MACHINE is "${raw}", which is not one of the machines of the configuration: ${Object.keys(CONFIG.machines).join(', ')}.`);
  return machine;
}

export const MACHINE: Machine = fromEnvironment();
/** [Claude] The name of this machine in a sentence: "the desktop", "Vega". */
export const MACHINE_NAME = CONFIG.machines[MACHINE].name;
/** [Claude] The name of this machine at the start of a sentence: "The desktop", "Vega". */
export const MACHINE_SUBJECT = MACHINE_NAME.charAt(0).toUpperCase() + MACHINE_NAME.slice(1);
/** [Claude] The letter the names of the jobs of this machine start with. */
export const JOB_PREFIX = CONFIG.machines[MACHINE].prefix;
