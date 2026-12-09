//! [Claude] The tray application: it shows the state of the daemon in the notification area and runs the daemon the
//! [Claude] way systemd runs it on Linux.
//! [Claude] Both the tray application and the daemon run from copies in the `bin` folder of the state folder, so that
//! [Claude] `cargo build --release` can replace the executables in `target\release` while they run.

mod folders;
mod icons;
mod instance_lock;
mod log_file;
mod supervisor;
mod window;

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::{env, fs};

use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_OK, MessageBoxW};

use folders::{Folders, TRAY_EXECUTABLE};
use instance_lock::InstanceLock;
use log_file::LogFile;

pub fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    if arguments.len() > 1 {
        message_box("Usage: voice-control-mcp-tray [<machine>]");
        return ExitCode::from(2);
    }
    let machine = arguments.into_iter().next();
    let folders = Folders::find();
    if let Err(error) = fs::create_dir_all(folders.bin()) {
        message_box(&format!(
            "The folder {} can't be created: {error}",
            folders.bin().display()
        ));
        return ExitCode::FAILURE;
    }
    let log_file = Arc::new(LogFile::new(folders.log_file()));

    // [Claude] Refuse to run a second time for the same state folder, because the second daemon would fail to start and
    // [Claude] its tray application would keep trying.
    let lock = match InstanceLock::acquire(&folders.state) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            message_box("The Voice Control MCP tray application is already running.");
            return ExitCode::FAILURE;
        }
        Err(error) => {
            message_box(&format!(
                "The Voice Control MCP tray application can't create its mutex: {error}"
            ));
            return ExitCode::FAILURE;
        }
    };

    // [Claude] Exit on a panic in any thread, as an unhandled exception would, rather than keep showing an icon that no
    // [Claude] longer follows the daemon; the daemon then stops, because its standard input closes with this process.
    let panic_log_file = Arc::clone(&log_file);
    std::panic::set_hook(Box::new(move |info| {
        panic_log_file.append(&format!("tray: crashed: {info}"));
        std::process::exit(1);
    }));

    // [Claude] Hand over to the copy in the state folder when started from anywhere else, such as `target\release`.
    let running = env::current_exe().unwrap_or_default();
    let copy = folders.copy_of(TRAY_EXECUTABLE);
    if !is_same_file(&running, &copy) {
        match fs::copy(&running, &copy) {
            Ok(_) => {
                drop(lock);
                return start_tray(&copy, &log_file);
            }
            Err(error) => log_file.append(&format!(
                "tray: {} can't be copied to {}: {error}; running from where it is",
                running.display(),
                copy.display()
            )),
        }
    }
    // [Claude] Delete the copy that the previous instance renamed when it replaced itself; it may still be exiting, in
    // [Claude] which case the next start deletes it.
    let _ = fs::remove_file(folders.old_copy_of(TRAY_EXECUTABLE));

    // SAFETY: [Claude] Called before any window exists, as the documentation of the function requires.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let replacement_due = window::run(&folders, machine, Arc::clone(&log_file));
    if !replacement_due {
        return ExitCode::SUCCESS;
    }
    install_new_tray(&folders, &log_file);
    drop(lock);
    start_tray(&copy, &log_file)
}

/// [Claude] Puts the tray application of `target\release` in place of the running copy, which Windows lets a program
/// [Claude] rename but not overwrite while it runs.
fn install_new_tray(folders: &Folders, log_file: &LogFile) {
    let copy = folders.copy_of(TRAY_EXECUTABLE);
    let old_copy = folders.old_copy_of(TRAY_EXECUTABLE);
    let result =
        fs::rename(&copy, &old_copy).and_then(|()| fs::copy(folders.built(TRAY_EXECUTABLE), &copy));
    if let Err(error) = result {
        log_file.append(&format!(
            "tray: the new tray application can't be installed: {error}; starting the old one again"
        ));
        if !copy.exists() {
            let _ = fs::rename(&old_copy, &copy);
        }
    }
}

/// [Claude] Starts `executable` with the arguments of this instance, which must have released its instance lock.
fn start_tray(executable: &Path, log_file: &LogFile) -> ExitCode {
    match Command::new(executable)
        .args(env::args_os().skip(1))
        .spawn()
    {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            log_file.append(&format!(
                "tray: {} can't be started: {error}",
                executable.display()
            ));
            message_box(&format!(
                "{} can't be started: {error}",
                executable.display()
            ));
            ExitCode::FAILURE
        }
    }
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn message_box(text: &str) {
    let text = wide(text);
    let caption = wide("Voice Control MCP");
    // SAFETY: [Claude] Both strings are null-terminated and outlive the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), MB_OK) };
}

/// [Claude] Returns `text` as a null-terminated UTF-16 string, the form that the `W` functions of Win32 take.
fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}
