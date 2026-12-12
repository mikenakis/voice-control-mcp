//! [Claude] The handover from the tray application `voice-control-mcp-tray.exe`, which ran the daemon as a program of
//! [Claude] its own before the two became one program.
//! [Claude] At a restart, the old tray application builds the code and starts the new `voice-control-mcp.exe` as
//! [Claude] `voice-control-mcp daemon --stop-on-stdin-close`; the new program then starts itself in place of the old tray
//! [Claude] application, and ends the old tray application, which has no other way to be told to quit.

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{DETACHED_PROCESS, OpenProcess, PROCESS_TERMINATE, TerminateProcess};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId};

use crate::log_file::Log;

use super::folders::{Folders, LEGACY_TRAY_EXECUTABLE};
use super::{PREDECESSOR_VARIABLE, wide};

// [Claude] The class of the window of the old tray application, which owns its icon in the notification area.
const LEGACY_WINDOW_CLASS: &str = "VoiceControlMcpTray";

pub fn take_over(folders: &Folders, log: &Log) -> Result<(), String> {
    let Some(tray) = parent_process().filter(|parent| parent.executable.eq_ignore_ascii_case(LEGACY_TRAY_EXECUTABLE))
    else {
        return Err("--stop-on-stdin-close is only for the old tray application (voice-control-mcp-tray.exe), which \
                    is not the program that started this one."
            .into());
    };
    log("started by the old tray application: starting voice-control-mcp.exe in its place");
    let mut arguments = vec!["daemon".to_owned()];
    arguments.extend(std::env::var("VOICE_CONTROL_MACHINE").ok().filter(|machine| !machine.is_empty()));
    Command::new(folders.copy())
        .args(&arguments)
        .env(PREDECESSOR_VARIABLE, tray.id.to_string())
        .creation_flags(DETACHED_PROCESS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("{} can't be started: {error}", folders.copy().display()))?;
    let window = window_of(tray.id);
    // SAFETY: [Claude] The process handle is checked and closed.
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE, 0, tray.id);
        if process.is_null() {
            return Err(format!("the old tray application can't be ended: {}", std::io::Error::last_os_error()));
        }
        TerminateProcess(process, 0);
        CloseHandle(process);
        // [Claude] Remove the icon of the old tray application, which Windows would otherwise keep showing until the
        // [Claude] mouse passes over it.
        if !window.is_null() {
            super::window::delete_icon(window);
        }
    }
    log("ended the old tray application");
    Ok(())
}

/// [Claude] Returns the window of the old tray application in the process `pid`, or null when there is none.
fn window_of(pid: u32) -> HWND {
    let class = wide(LEGACY_WINDOW_CLASS);
    let mut window: HWND = std::ptr::null_mut();
    loop {
        // SAFETY: [Claude] The class name is null-terminated and outlives the call; `window` is null or a window that
        // [Claude] FindWindowExW returned.
        window = unsafe { FindWindowExW(std::ptr::null_mut(), window, class.as_ptr(), std::ptr::null()) };
        if window.is_null() {
            return window;
        }
        let mut owner = 0u32;
        // SAFETY: [Claude] `owner` outlives the call.
        unsafe { GetWindowThreadProcessId(window, &mut owner) };
        if owner == pid {
            return window;
        }
    }
}

struct Process {
    id: u32,
    executable: String,
}

/// [Claude] Returns the parent process of this one, from a snapshot of the processes.
fn parent_process() -> Option<Process> {
    let me = std::process::id();
    let mut processes = Vec::new();
    // SAFETY: [Claude] The snapshot handle is checked and closed, and the entry has its size set as the API requires.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let length = entry.szExeFile.iter().position(|&unit| unit == 0).unwrap_or(entry.szExeFile.len());
            let executable = String::from_utf16_lossy(&entry.szExeFile[..length]);
            processes.push((entry.th32ProcessID, entry.th32ParentProcessID, executable));
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    let parent = processes.iter().find(|(id, _, _)| *id == me)?.1;
    processes
        .into_iter()
        .find(|(id, _, _)| *id == parent)
        .map(|(id, _, executable)| Process { id, executable })
}
