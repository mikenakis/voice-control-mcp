// [Claude] Remove every VOICE_CONTROL_ variable from the environment before any test file loads, because a Voice
// [Claude] Control MCP job inherits the variables of its daemon (VOICE_CONTROL_MACHINE, VOICE_CONTROL_JOB,
// [Claude] VOICE_CONTROL_RELAY_URL).
// [Claude] `console/machine.ts` reads VOICE_CONTROL_MACHINE once, when it loads, so tests run inside a job of another
// [Claude] machine would otherwise name their jobs m1, m2 instead of the j1, j2 that they expect.
// [Claude] Then put in use the sample configuration test/sample-config.json, instead of the configuration of whoever
// [Claude] runs the tests, because the tests expect the names in the sample.
// [Claude] `npm test` loads this file with `--import`, which runs it before the test files and their imports.
import path from 'node:path';

for (const name of Object.keys(process.env)) if (name.startsWith('VOICE_CONTROL_')) delete process.env[name];
process.env.VOICE_CONTROL_CONFIG_FILE = path.join(import.meta.dirname, 'sample-config.json');
await import('../console/config.ts');
