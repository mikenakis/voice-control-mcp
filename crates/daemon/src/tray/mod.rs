//! [Claude] The daemon on Windows: it runs in this process with its icon in the notification area, the way systemd runs
//! [Claude] it on Linux.
//! [Claude] The program runs from a copy in the `bin` folder of the state folder, so that `cargo build --release` can
//! [Claude] replace the program in `target\release` while it runs.

mod about;
mod folders;
mod host;
mod icons;
mod instance_lock;
mod window;

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::{env, fs};

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Console::GetConsoleWindow;
use windows_sys::Win32::System::Threading::{
    DETACHED_PROCESS, INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_OK, MessageBoxW};

use folders::{EXECUTABLE, Folders};
pub use host::StartDaemon;
use instance_lock::InstanceLock;

/// [Claude] The environment variable through which the program, when it starts itself again, gives the new instance its
/// [Claude] own process id, so that the new instance waits until the old one has exited.
const PREDECESSOR_VARIABLE: &str = "VOICE_CONTROL_PREDECESSOR_PID";

/// [Claude] Runs the daemon until it is stopped; returns only when it can't run.
/// [Claude] `start_daemon` starts the daemon itself, once the code is up to date.
pub fn run_daemon(machine: Option<String>, start_daemon: StartDaemon) -> Result<(), String> {
    let predecessor = env::var(PREDECESSOR_VARIABLE)
        .ok()
        .and_then(|pid| pid.parse::<u32>().ok());
    // SAFETY: [Claude] No other thread runs yet, so none reads the environment while it changes.
    unsafe {
        env::remove_var(PREDECESSOR_VARIABLE);
    }
    let folders = Folders::find();
    fs::create_dir_all(folders.bin())
        .map_err(|error| format!("The folder {} can't be created: {error}", folders.bin().display()))?;
    let log = crate::log_file::console_and_file(&folders.log_file());
    if let Some(predecessor) = predecessor {
        wait_for_exit(predecessor);
    }

    // [Claude] Hand over to the copy in the state folder when started from anywhere else, such as `target\release`.
    let running = crate::paths::exe();
    let copy = folders.copy();
    if !is_same_file(running, &copy) {
        match fs::copy(running, &copy) {
            Ok(_) => return start_copy(&copy),
            Err(error) => log(&format!(
                "{} can't be copied to {}: {error}; running from where it is",
                running.display(),
                copy.display()
            )),
        }
    }

    // [Claude] Refuse to run a second time for the same state folder, because the second daemon would fail to start.
    let _lock = match InstanceLock::acquire(&folders.state) {
        Ok(Some(lock)) => lock,
        Ok(None) => return Err(report_error("The Voice Control MCP daemon is already running.")),
        Err(error) => {
            return Err(report_error(&format!(
                "The Voice Control MCP daemon can't create its mutex: {error}"
            )));
        }
    };
    // [Claude] Delete the copy that the previous instance renamed when it replaced itself; a copy that is still running
    // [Claude] is deleted by the next start.
    let _ = fs::remove_file(folders.old_copy_of(EXECUTABLE));

    // [Claude] Abort on a panic in any thread, rather than let the thread end and the daemon go on without it, because
    // [Claude] Windows counts an abort as a crash, and then starts the program again (see `register_restart` in
    // [Claude] host.rs), whereas a panic that unwinds ends only its thread.
    let panic_log = Arc::clone(&log);
    std::panic::set_hook(Box::new(move |info| {
        panic_log(&format!("crashed: {info}"));
        std::process::abort();
    }));

    // SAFETY: [Claude] Called before any window exists, as the documentation of the function requires.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    window::run(&folders, machine, log, start_daemon)
}

/// [Claude] Starts the copy of the program in the state folder with the arguments of this instance.
fn start_copy(copy: &Path) -> Result<(), String> {
    Command::new(copy)
        .args(env::args_os().skip(1))
        .env(PREDECESSOR_VARIABLE, std::process::id().to_string())
        .creation_flags(DETACHED_PROCESS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| report_error(&format!("{} can't be started: {error}", copy.display())))
}

/// [Claude] Waits until the process `pid` has exited, or returns at once when it can't be opened, because it has exited
/// [Claude] already.
fn wait_for_exit(pid: u32) {
    // SAFETY: [Claude] The handle is checked and closed.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !process.is_null() {
            WaitForSingleObject(process, INFINITE);
            CloseHandle(process);
        }
    }
}

/// [Claude] Returns `text` for the standard error, and shows it in a message box too when the program has no console,
/// [Claude] such as when it starts at logon.
fn report_error(text: &str) -> String {
    // SAFETY: [Claude] GetConsoleWindow has no preconditions.
    if unsafe { GetConsoleWindow() }.is_null() {
        let text = wide(text);
        let caption = wide("Voice Control MCP");
        // SAFETY: [Claude] Both strings are null-terminated and outlive the call.
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), MB_OK) };
    }
    text.to_owned()
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// [Claude] Returns `text` as a null-terminated UTF-16 string, the form that the `W` functions of Win32 take.
fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}
