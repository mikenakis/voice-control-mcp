//! [Claude] The tray application of Voice Control MCP on Windows: `voice-control-mcp-tray [<machine>]`.
//! [Claude] It is a program of its own, rather than a command of `voice-control-mcp`, because Windows decides from the
//! [Claude] executable whether a program gets a console window, and the tray must not get one while the command-line
//! [Claude] tool must.
//! [Claude] Its code lives in `src/tray`, included here rather than in the library, so that it builds only into this
//! [Claude] program.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
#[path = "../tray/mod.rs"]
mod tray;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    tray::main()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("voice-control-mcp-tray runs only on Windows; on Linux, systemd runs the daemon.");
    std::process::ExitCode::FAILURE
}
