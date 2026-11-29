// [Claude] Remove every BRIDGE_ variable from the environment before any test file loads, because a bridge job inherits
// [Claude] the variables of its daemon (BRIDGE_MACHINE=vega on Vega, BRIDGE_JOB, BRIDGE_RELAY_URL).
// [Claude] `console/machine.ts` reads BRIDGE_MACHINE once, when it loads, so tests run inside a Vega job would
// [Claude] otherwise name their jobs m1, m2 instead of the j1, j2 that they expect.
// [Claude] `npm test` loads this file with `--import`, which runs it before the test files and their imports.
for (const name of Object.keys(process.env)) if (name.startsWith('BRIDGE_')) delete process.env[name];
