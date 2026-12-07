// [Claude] Loads the configuration of the owner (shared/config.ts) from the file config.json of the state folder, or
// [Claude] from the file that the environment variable BRIDGE_CONFIG_FILE names, and puts it in use as soon as this
// [Claude] module loads.
// [Claude] Without such a file the bridge runs with DEFAULT_CONFIG.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { type BridgeConfig, parseConfig, useConfig } from '../shared/config.ts';

/** [Claude] Returns the state folder: BRIDGE_STATE_DIR, else ~/.claude-bridge. */
export function defaultStateDir(): string {
  return process.env.BRIDGE_STATE_DIR || path.join(os.homedir(), '.claude-bridge');
}

/** [Claude] Returns the file of the configuration: BRIDGE_CONFIG_FILE, else config.json in the state folder. */
export function configFile(): string {
  return process.env.BRIDGE_CONFIG_FILE || path.join(defaultStateDir(), 'config.json');
}

/** [Claude] Returns the configuration in `file`, or DEFAULT_CONFIG when there is no such file. */
export function loadConfig(file = configFile()): BridgeConfig {
  return parseConfig(fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : undefined, file);
}

export const CONFIG: BridgeConfig = loadConfig();
useConfig(CONFIG);
