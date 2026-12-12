//! [Claude] The daemon on Windows: it runs in this process with its icon in the notification area, the way systemd runs
//! [Claude] it on Linux.
//! [Claude] The program runs from a copy in the `bin` folder of the state folder, so that `cargo build --release` can
//! [Claude] replace the program in `target\release` while it runs.

mod about;
mod folders;
mod host;
mod icons;
mod instance_lock;
mod legacy;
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
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::Threading::{
    DETACHED_PROCESS, INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_OK, MessageBoxW};

use crate::daemon::AGENT_TOKEN_COMMAND_VARIABLE;
use folders::{EXECUTABLE, Folders, LEGACY_TRAY_EXECUTABLE};
pub use host::StartDaemon;
use instance_lock::InstanceLock;

/// [Claude] The environment variable through which the program, when it starts itself again, gives the new instance its
/// [Claude] own process id, so that the new instance waits until the old one has exited.
const PREDECESSOR_VARIABLE: &str = "VOICE_CONTROL_PREDECESSOR_PID";

/// [Claude] Runs the daemon until it is stopped; returns only when it can't run.
/// [Claude] `start_daemon` starts the daemon itself, once the code is up to date.
pub fn run_daemon(machine: Option<String>, from_legacy_tray: bool, start_daemon: StartDaemon) -> Result<(), String> {
    let predecessor = env::var(PREDECESSOR_VARIABLE).ok().and_then(|pid| pid.parse::<u32>().ok());
    // [Claude] Read the agent token command from the user environment, rather than take it from the environment of this
    // [Claude] process, because a program that starts itself again passes its own environment on, which was fixed when
    // [Claude] the first one started at logon.
    // SAFETY: [Claude] No other thread runs yet, so none reads the environment while it changes.
    unsafe {
        env::remove_var(PREDECESSOR_VARIABLE);
        if let Some(value) = user_environment_variable(AGENT_TOKEN_COMMAND_VARIABLE) {
            env::set_var(AGENT_TOKEN_COMMAND_VARIABLE, value);
        }
    }
    let folders = Folders::find();
    fs::create_dir_all(folders.bin())
        .map_err(|error| format!("The folder {} can't be created: {error}", folders.bin().display()))?;
    let log = crate::log_file::console_and_file(&folders.log_file());
    if from_legacy_tray {
        return legacy::take_over(&folders, &log);
    }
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
        Err(error) => return Err(report_error(&format!("The Voice Control MCP daemon can't create its mutex: {error}"))),
    };
    // [Claude] Delete the copy that the previous instance renamed when it replaced itself, and the copies of the old
    // [Claude] tray application; a copy that is still running is deleted by the next start.
    for leftover in [
        folders.old_copy_of(EXECUTABLE),
        folders.copy_of_legacy_tray(),
        folders.old_copy_of(LEGACY_TRAY_EXECUTABLE),
    ] {
        let _ = fs::remove_file(leftover);
    }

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

/// [Claude] Returns a variable of the user environment (`HKCU\Environment`) as it is stored now, with the variables in
/// [Claude] it expanded, or `None` when it is missing.
fn user_environment_variable(name: &str) -> Option<String> {
    let (key, value) = (wide("Environment"), wide(name));
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut size = 0u32;
    // SAFETY: [Claude] The strings are zero-terminated and outlive the calls; the second call writes at most `size`
    // [Claude] bytes into `buffer`, which holds that many.
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), flags, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) != 0 {
            return None;
        }
        let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
        if RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), flags, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut size) != 0 {
            return None;
        }
        let length = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..length]))
    }
}

/// [Claude] Returns `text` as a null-terminated UTF-16 string, the form that the `W` functions of Win32 take.
fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

