//! [Claude] The MCP server on Cloudflare: a Cloudflare Worker with one Durable Object, Relay.
//!   GET  /           landing page; GET /favicon.svg and /favicon.ico are its logo
//!   POST /mcp        MCP endpoint for voice Claude (the custom connector); OAuth 2.1 bearer tokens only
//!   GET  /authorize  consent page, then GitHub sign-in; /callback finishes it (only allowed GitHub ids)
//!   /token, /register, /.well-known/*   OAuth endpoints, served by @cloudflare/workers-oauth-provider
//! [Claude]   GET  /agent      WebSocket from the daemon of a machine (Authorization: Bearer <the agent token>, and the
//! [Claude]                    headers that describe the machine)
//! [Claude]   GET  /health     "ok", plus whether each machine is connected
//! [Claude] The Durable Object Relay holds one WebSocket per machine and forwards each tool call to the machine it is
//! [Claude] for.
//! [Claude] The OAuth library stays JavaScript: entry.js, the main module of the Worker, runs it and hands each request
//! [Claude] to the exports `site` and `mcp` of this crate (see worker.rs).
//! [Claude] The modules auth, mcp, relay and routing are pure Rust, so that `cargo test` runs their tests on the host;
//! [Claude] the others build only for WebAssembly.

pub mod auth;
pub mod mcp;
pub mod relay;
pub mod routing;

#[cfg(target_arch = "wasm32")]
mod interop;
#[cfg(target_arch = "wasm32")]
mod landing_page;
#[cfg(target_arch = "wasm32")]
mod relay_object;
#[cfg(target_arch = "wasm32")]
mod worker;
