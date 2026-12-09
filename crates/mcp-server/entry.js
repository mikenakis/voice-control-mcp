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

export default {
  fetch(request, env, ctx) {
    if (!env.PUBLIC_URL || !env.GITHUB_CLIENT_ID || !env.GITHUB_CLIENT_SECRET || !env.ALLOWED_GITHUB_IDS) {
      const url = new URL(request.url);
      // [Claude] The links of the machines and health keep working; sign-in and MCP are refused until configured.
      if (url.pathname !== "/agent" && url.pathname !== "/health") return new Response("Voice Control MCP sign-in is not configured.", { status: 503 });
      return site.fetch(request, env);
    }
    return oauthProvider(env).fetch(request, env, ctx);
  },
};
