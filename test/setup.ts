// [Claude] Remove every BRIDGE_ variable from the environment before any test file loads, because a bridge job inherits
// [Claude] the variables of its daemon (BRIDGE_MACHINE, BRIDGE_JOB, BRIDGE_RELAY_URL).
// [Claude] `console/machine.ts` reads BRIDGE_MACHINE once, when it loads, so tests run inside a job of another machine
// [Claude] would otherwise name their jobs m1, m2 instead of the j1, j2 that they expect.
// [Claude] Then put in use the sample configuration test/bridge-config.json, instead of the configuration of whoever
// [Claude] runs the tests, because the tests expect the names in the sample.
// [Claude] `npm test` loads this file with `--import`, which runs it before the test files and their imports.
import path from 'node:path';

for (const name of Object.keys(process.env)) if (name.startsWith('BRIDGE_')) delete process.env[name];
process.env.BRIDGE_CONFIG_FILE = path.join(import.meta.dirname, 'bridge-config.json');
await import('../console/config.ts');
