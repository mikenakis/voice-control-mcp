//! [Claude] Helpers for the programs that the daemon runs.

use std::process::Command;

/// [Claude] Makes `command` start its program without a console window on Windows, and leaves it unchanged elsewhere.
/// [Claude] The daemon runs on Windows without a console of its own, so a console program that it starts gets a new
/// [Claude] console, which Windows shows as a window, unless the program is started with CREATE_NO_WINDOW.
pub fn without_window(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    command
}
