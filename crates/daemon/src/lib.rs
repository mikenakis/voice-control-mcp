//! [Claude] Voice Control MCP on a machine: the daemon that runs the jobs (on Windows with its icon in the notification
//! [Claude] area), its command-line tool, and the hooks of the jobs, all in the one program voice-control-mcp.

pub mod cli;
pub mod daemon;
pub mod deploy;
pub mod errors;
pub mod files;
pub mod folders;
pub mod hooks;
pub mod http;
pub mod identity;
pub mod ipc;
pub mod jobs;
pub mod log_file;
pub mod notify;
pub mod paths;
pub mod processes;
pub mod server_link;
pub mod session;
pub mod settings;
pub mod store;
// [Claude] The helpers of the tests are public, because the tests of the whole program in tests/ use them too.
#[doc(hidden)]
pub mod test_support;
pub mod tools;
#[cfg(windows)]
pub mod tray;
pub mod typist;
pub mod version;

/// [Claude] Returns the time in milliseconds since 1970, as JavaScript Date.now() does, which the jobs file stores.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
