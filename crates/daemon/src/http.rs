//! [Claude] The HTTP client of Voice Control MCP (ntfy, the npm registry, the API of Cloudflare), and the TLS set-up
//! [Claude] that it shares with the WebSocket to the MCP server.

use std::sync::Once;

/// [Claude] Makes aws-lc-rs, the default of rustls, the cryptography of TLS for the whole process, once.
/// [Claude] rustls needs one chosen before the first connection when more than one is built in, as can happen when a
/// [Claude] dependency asks for ring.
pub fn install_crypto() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

/// [Claude] Returns an HTTP client that gives up on a request after 30 s.
pub fn agent() -> ureq::Agent {
    install_crypto();
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .build()
        .new_agent()
}
