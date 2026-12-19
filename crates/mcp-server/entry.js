// [Claude] The main module of the Worker: the only JavaScript of Voice Control MCP besides the OAuth library and what
// [Claude] wasm-bindgen generates.
// [Claude] It starts the WebAssembly module (the Rust crate voice-control-mcp-server), runs
// [Claude] @cloudflare/workers-oauth-provider, which the deploy tool downloads and checks against a pinned checksum,
// [Claude] and hands each request that the library lets through to Rust: the MCP endpoint to `mcp`, with the identity
// [Claude] that the token carries, and everything else to `site`.
// [Claude] The deploy tool uploads this file as it is, next to index_bg.js, index_bg.wasm and the snippets that
// [Claude] wasm-bindgen writes (`wasm-bindgen --target bundler --out-name index`), oauth-provider.js, and
// [Claude] wasm-imports.js, which it generates.

import { DurableObject } from "cloudflare:workers";
import { OAuthProvider } from "./oauth-provider.js";
import * as bindings from "./index_bg.js";
import wasmModule from "./index_bg.wasm";
import wasmImports from "./wasm-imports.js";

// [Claude] Instantiate the module the way a bundler would for the bundler target of wasm-bindgen, as worker-build does:
// [Claude] Workers hands an imported .wasm module over already compiled, so the instance is made synchronously here.
// [Claude] The WebAssembly module imports from index_bg.js and from snippets whose names carry hashes, so the imports
// [Claude] object comes from wasm-imports.js.
const instance = new WebAssembly.Instance(wasmModule, wasmImports);
bindings.__wbg_set_wasm(instance.exports);
instance.exports.__wbindgen_start?.();

// PEARL: [Claude] The Workers runtime offers RPC only on classes that derive from DurableObject, and a class that
// [Claude] wasm-bindgen generates derives from nothing, so worker-build links the class into the chain of DurableObject
// [Claude] after the fact; the same is done here, although Relay is reached only through fetch.
Object.setPrototypeOf(bindings.Relay.prototype, DurableObject.prototype);
Object.setPrototypeOf(bindings.Relay, DurableObject);
export const Relay = bindings.Relay;

const SCOPE = "voice-control-mcp";

/** The MCP endpoint, reached only with a valid token (the library checks it first). */
const mcpApi = {
  fetch(request, env, ctx) {
    return bindings.mcp(request, env, ctx.props);
  },
};

/** [Claude] Everything that isn't the MCP endpoint: health, the sockets of the machines, consent and GitHub sign-in. */
const site = {
  fetch(request, env) {
    return bindings.site(request, env);
  },
};

// The provider needs absolute URLs, which depend on where the Worker runs (PUBLIC_URL): built once.
let provider;
function oauthProvider(env) {
  provider ??= new OAuthProvider({
    apiRoute: "/mcp",
    apiHandler: mcpApi,
    defaultHandler: site,
    authorizeEndpoint: "/authorize",
    tokenEndpoint: "/token",
    clientRegistrationEndpoint: "/register",
    clientIdMetadataDocumentEnabled: true,
    scopesSupported: [SCOPE],
    requiredScopes: [SCOPE],
    resourceMetadata: { resource: `${env.PUBLIC_URL}/mcp`, authorization_servers: [env.PUBLIC_URL], resource_name: "Voice Control MCP" },
    accessTokenTTL: 3600,
  });
  return provider;
}

// [Claude] Request logging is temporary diagnostics, to find out whether anything in a request (such as the header
// [Claude] Mcp-Session-Id) identifies the claude.ai voice session that made it; it is read with `wrangler tail` or
// [Claude] Workers Logs.
// [Claude] Credentials would otherwise end up in the logs, so the values of these headers are replaced with a
// [Claude] fingerprint, which still tells whether two requests carry the same credential.
const SECRET_HEADERS = new Set(["authorization", "cookie"]);

async function fingerprint(text) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return "sha256:" + [...new Uint8Array(digest).slice(0, 8)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

// [Claude] The parameters of an action carry what the user says to Claude Code (prompts, answers, file contents), so
// [Claude] the arguments of a tool call are reduced to the name of the action and the names of its parameters.
// [Claude] The parameters come either as an object or as a string of JSON.
function withoutContent(message) {
  const args = message?.params?.arguments;
  if (args === null || typeof args !== "object") return message;
  let parameters = args.parameters;
  if (typeof parameters === "string") {
    try {
      parameters = JSON.parse(parameters);
    } catch {
      parameters = undefined;
    }
  }
  const names = parameters !== null && typeof parameters === "object" ? Object.keys(parameters) : [];
  return { ...message, params: { ...message.params, arguments: { action: args.action, parameterNames: names } } };
}

async function logRequest(request) {
  const url = new URL(request.url);
  const headers = {};
  for (const [name, value] of request.headers) {
    headers[name] = SECRET_HEADERS.has(name) ? `[redacted ${await fingerprint(value)}]` : value;
  }
  let body;
  // [Claude] The body of the token endpoint carries authorization codes and refresh tokens, so it is left out.
  if (url.pathname === "/token") body = "[omitted: token endpoint]";
  else if (request.body === null) body = null;
  else {
    const text = await request.clone().text();
    // [Claude] Log a body that is not JSON only by its length, because nothing tells what it carries.
    try {
      const json = JSON.parse(text);
      body = Array.isArray(json) ? json.map(withoutContent) : withoutContent(json);
    } catch {
      body = `[omitted: ${text.length} characters, not JSON]`;
    }
  }
  console.log(JSON.stringify({ request: { method: request.method, url: request.url, headers, body } }));
}

export default {
  async fetch(request, env, ctx) {
    try {
      await logRequest(request);
    } catch (error) {
      console.log(`Request logging failed: ${error}`);
    }
    if (!env.PUBLIC_URL || !env.GITHUB_CLIENT_ID || !env.GITHUB_CLIENT_SECRET || !env.ALLOWED_GITHUB_IDS) {
      const url = new URL(request.url);
      // [Claude] The landing page, the links of the machines and health keep working;
      // sign-in and MCP are refused until configured.
      if (!["/", "/favicon.svg", "/favicon.ico", "/agent", "/health"].includes(url.pathname)) return new Response("Voice Control MCP sign-in is not configured.", { status: 503 });
      return site.fetch(request, env);
    }
    return oauthProvider(env).fetch(request, env, ctx);
  },
};
