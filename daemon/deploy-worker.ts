// [Claude] Deploys the Worker (mcp-server/) to Cloudflare on the domain named by "domain" in the configuration of the
// [Claude] owner (config.json in the state folder, see shared/config.ts), which the daemon also reads.
// [Claude] The domain is not in mcp-server/wrangler.jsonc, so that the repository names no deployer's domain; this
// [Claude] script hands it to Wrangler as the custom domain and as PUBLIC_URL.
// [Claude] The whole configuration goes to the Worker too, as the variable VOICE_CONTROL_CONFIG, because the Worker
// [Claude] names the owner and the machines in its texts.
// [Claude] Usage: npm run deploy:mcp-server [-- <more Wrangler options, such as --dry-run>]

import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { CONFIG, configFile } from './config.ts';

const domain = CONFIG.domain;
if (!domain) {
  console.error(`There is no domain to deploy to: put it, such as "domain": "voice-control-mcp.example.com", in ${configFile()}.`);
  process.exit(1);
}
const root = path.join(import.meta.dirname, '..');
const wrangler = path.join(root, 'node_modules', 'wrangler', 'bin', 'wrangler.js');
const vars = ['--var', `PUBLIC_URL:https://${domain}`, '--var', `VOICE_CONTROL_CONFIG:${JSON.stringify(CONFIG)}`];
const args = ['deploy', '--config', path.join(root, 'mcp-server', 'wrangler.jsonc'), '--domain', domain, ...vars, ...process.argv.slice(2)];
const result = spawnSync(process.execPath, [wrangler, ...args], { stdio: 'inherit' });
process.exit(result.status ?? 1);
