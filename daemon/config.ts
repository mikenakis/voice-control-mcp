// [Claude] Loads the configuration of the owner (shared/config.ts) from the file config.json of the state folder, or
// [Claude] from the file that the environment variable VOICE_CONTROL_CONFIG_FILE names, and puts it in use as soon as
// [Claude] this module loads.
// [Claude] Without such a file Voice Control MCP runs with DEFAULT_CONFIG.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { type VoiceControlConfig, parseConfig, useConfig } from '../shared/config.ts';

/** [Claude] Returns the state folder: VOICE_CONTROL_STATE_DIR, else ~/.voice-control-mcp. */
export function defaultStateDir(): string {
  return process.env.VOICE_CONTROL_STATE_DIR || path.join(os.homedir(), '.voice-control-mcp');
}

/** [Claude] Returns the file of the configuration: VOICE_CONTROL_CONFIG_FILE, else config.json in the state folder. */
export function configFile(): string {
  return process.env.VOICE_CONTROL_CONFIG_FILE || path.join(defaultStateDir(), 'config.json');
}

/** [Claude] Returns the configuration in `file`, or DEFAULT_CONFIG when there is no such file. */
export function loadConfig(file = configFile()): VoiceControlConfig {
  return parseConfig(fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : undefined, file);
}

export const CONFIG: VoiceControlConfig = loadConfig();
useConfig(CONFIG);
