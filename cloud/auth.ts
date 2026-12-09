// Sign-in rules for the MCP endpoint (build step 4). Pure: no Worker APIs, so tests run in Node.
//
// Who may use Voice Control MCP: GitHub accounts whose numeric user id is in ALLOWED_GITHUB_IDS. Ids, not
// usernames, because a username can be renamed and then registered by someone else.
// Where tokens may go: redirect URIs on ALLOWED_REDIRECT_HOSTS (claude.ai and claude.com by default),
// so a lured click can't send a code to someone else's client.

/** "123, 456" → {123, 456}. Anything not a positive integer is ignored. */
export function parseIds(list: string | undefined): Set<number> {
  return new Set(
    String(list ?? '')
      .split(/[\s,]+/)
      .filter((s) => /^\d+$/.test(s))
      .map(Number)
      .filter((n) => n > 0),
  );
}

export function isAllowed(githubId: unknown, allowlist: string | undefined): boolean {
  return typeof githubId === 'number' && parseIds(allowlist).has(githubId);
}

export const DEFAULT_REDIRECT_HOSTS = 'claude.ai,claude.com';

export function redirectHostAllowed(redirectUri: string, hosts: string | undefined): boolean {
  let host: string;
  try {
    host = new URL(redirectUri).hostname.toLowerCase();
  } catch {
    return false;
  }
  const allowed = String(hosts || DEFAULT_REDIRECT_HOSTS)
    .split(/[\s,]+/)
    .map((h) => h.trim().toLowerCase())
    .filter(Boolean);
  return allowed.includes(host);
}

export const escapeHtml = (value: string) => value.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

function page(title: string, body: string): string {
  return `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>${escapeHtml(title)}</title>
<style>
  :root { color-scheme: light dark; --fg: #1f1f1f; --bg: #fafaf7; --muted: #5f5f5f; --accent: #b4542f; }
  @media (prefers-color-scheme: dark) { :root { --fg: #ececec; --bg: #1b1b1a; --muted: #a8a8a8; --accent: #e08a62; } }
  body { font: 16px/1.5 system-ui, sans-serif; color: var(--fg); background: var(--bg); max-width: 34rem; margin: 3rem auto; padding: 0 16px; }
  h1 { font-size: 1.4rem; } .muted { color: var(--muted); } strong { color: var(--accent); }
  button { font: inherit; padding: .5rem 1.2rem; margin-right: .5rem; border-radius: .4rem; border: 1px solid var(--muted); background: transparent; color: var(--fg); cursor: pointer; }
  button[value=approve] { background: var(--accent); border-color: var(--accent); color: #fff; }
</style></head><body>${body}</body></html>`;
}

export function consentPage(d: { clientName: string; clientDomain?: string; redirectHost: string; redirectIsLoopback: boolean }, handle: string): string {
  const name = escapeHtml(d.clientName);
  const origin = d.clientDomain ? `Published by <strong>${escapeHtml(d.clientDomain)}</strong>.` : 'This app registered itself; its name is not verified.';
  const loopback = d.redirectIsLoopback ? '<p><strong>This sends access to an app on this computer.</strong> Continue only if you just started signing in from it.</p>' : '';
  return page(
    `Allow ${d.clientName}?`,
    `<h1>Allow ${name} to run Claude Code on your machines?</h1>
<p>${origin} Access will be sent to <strong>${escapeHtml(d.redirectHost)}</strong>.</p>
${loopback}
<p class="muted">Next you sign in with GitHub. Only allowed GitHub accounts get through.</p>
<form method="post">
  <input type="hidden" name="handle" value="${escapeHtml(handle)}">
  <p><button name="decision" value="approve">Allow</button><button name="decision" value="deny">Deny</button></p>
</form>`,
  );
}

export function messagePage(title: string, message: string): string {
  return page(title, `<h1>${escapeHtml(title)}</h1><p>${escapeHtml(message)}</p>`);
}

export function refusedPage(login: string, id: number): string {
  return messagePage(
    'This GitHub account isn’t allowed',
    `GitHub account ${login} (id ${id}) is not on Voice Control MCP's allowlist, so it can't use Voice Control MCP. If this is your account, add ${id} to ALLOWED_GITHUB_IDS.`,
  );
}
