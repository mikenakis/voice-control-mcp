// [Claude] Deploys the Worker (cloud/) to Cloudflare on the domain in the file "domain" of the state folder
// [Claude] (~/.claude-bridge/domain, or BRIDGE_STATE_DIR), which the daemon also reads.
// [Claude] The domain is not in cloud/wrangler.jsonc, so that the repository names no deployer's domain; this script
// [Claude] hands it to Wrangler as the custom domain and as PUBLIC_URL.
// [Claude] Usage: npm run deploy:cloud [-- <more Wrangler options, such as --dry-run>]

import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { paths, relayDomain } from './daemon.ts';

const p = paths();
const domain = relayDomain(p);
if (!domain) {
  console.error(`There is no domain to deploy to: put it, such as claude-bridge.example.com, in ${path.join(p.stateDir, 'domain')}.`);
  process.exit(1);
}
const root = path.join(import.meta.dirname, '..');
const wrangler = path.join(root, 'node_modules', 'wrangler', 'bin', 'wrangler.js');
const args = ['deploy', '--config', path.join(root, 'cloud', 'wrangler.jsonc'), '--domain', domain, '--var', `PUBLIC_URL:https://${domain}`, ...process.argv.slice(2)];
const result = spawnSync(process.execPath, [wrangler, ...args], { stdio: 'inherit' });
process.exit(result.status ?? 1);
