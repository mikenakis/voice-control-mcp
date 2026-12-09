//! [Claude] The hooks of a job that run as `voice-control-mcp` itself: the PermissionRequest hook, and on Windows the
//! [Claude] hook that appends to the events file.

use crate::ipc::{self, CallError};
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;

/// [Claude] The PermissionRequest hook of a job: hands the request to the daemon and waits for the answer of the user.
/// [Claude] If the daemon can't be reached it prints nothing, so the normal permission dialog decides (on the phone, at
/// [Claude] claude.ai/code, or in the terminal).
/// [Claude] Usage (set up by the daemon): voice-control-mcp permission-hook <socket> <job id>, hook input on stdin.
pub fn permission_hook(socket: &str, job_id: &str, input: &str) -> Option<String> {
    // If whatever started the hook goes away (Claude Code cancelled it), stop waiting: the closed
    // connection tells the daemon the question was answered elsewhere.
    exit_with_parent();
    let body: Value = serde_json::from_str(input).unwrap_or_else(|_| json!({}));
    let path = format!("/permission/{}", voice_control_shared::protocol::encode_uri_component(job_id));
    let reply = match ipc::call(socket, "POST", &path, Some(&body)) {
        Ok(reply) => reply,
        Err(CallError::NotRunning | CallError::Refused(..) | CallError::Io(_)) => return None,
    };
    let decision = match reply.get("behavior").and_then(Value::as_str) {
        Some("allow") => json!({ "behavior": "allow" }),
        Some("deny") => {
            let message = reply.get("message").and_then(Value::as_str).unwrap_or("The answer was no.");
            json!({ "behavior": "deny", "message": message })
        }
        // [Claude] Give no decision, so that the dialog decides.
        _ => return None,
    };
    Some(json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": decision } }).to_string())
}

/// [Claude] Ends this process as soon as the process that started it ends, checked every second.
fn exit_with_parent() {
    let Some(parent) = parent_process() else { return };
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if parent_process() != Some(parent) || !alive(parent) {
                std::process::exit(0);
            }
        }
    });
}

#[cfg(unix)]
fn parent_process() -> Option<u32> {
    Some(std::os::unix::process::parent_id())
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    // SAFETY: [Claude] kill with signal 0 only checks whether the process exists.
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// [Claude] Returns the id of the parent process, from a snapshot of the processes.
/// PEARL: [Claude] Windows keeps the id of the parent of a process after the parent has ended, so the parent must also
/// [Claude] be checked for being alive.
#[cfg(windows)]
fn parent_process() -> Option<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    let me = std::process::id();
    // SAFETY: [Claude] The snapshot handle is checked and closed, and the entry has its size set as the API requires.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = None;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            if entry.th32ProcessID == me {
                found = Some(entry.th32ParentProcessID);
                break;
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
        found
    }
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: [Claude] The process handle is checked and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        ok && code == STILL_ACTIVE as u32
    }
}

/// [Claude] A hook of a job on Windows: appends the hook input (one JSON object) as one line to the events file of the
/// [Claude] job, which the daemon tails.
/// [Claude] It does what the shell hook `cat >> file; echo >> file` does on Linux, without a shell, because Claude
/// [Claude] Code on Windows runs a hook without `args` through Git Bash or PowerShell, whichever it finds.
/// [Claude] Usage (set up by the daemon): voice-control-mcp append-event <events file>, hook input on stdin.
pub fn append_event(file: &Path, input: &str) -> std::io::Result<()> {
    let text = input.replace("\r\n", " ").replace('\n', " ");
    // [Claude] Write the line in one call, so that the daemon never reads half of it with the newline of another.
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    f.write_all(format!("{}\n", text.trim()).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_event_writes_the_input_as_one_line() {
        let file = crate::test_support::temp_dir().join("j1.jsonl");
        append_event(&file, "{\"a\":\n1}\r\n").unwrap();
        append_event(&file, "{\"b\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"a\": 1}\n{\"b\":2}\n");
    }

    #[test]
    fn the_permission_hook_gives_no_decision_when_the_daemon_is_unreachable() {
        let socket = crate::paths::socket_path(&crate::test_support::temp_dir().join("nope"));
        assert_eq!(permission_hook(&socket, "j1", "{\"tool_name\":\"Write\"}"), None);
    }
}
