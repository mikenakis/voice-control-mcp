//! [Claude] The hooks of a job that run as `voice-control-mcp` itself: the PermissionRequest hook, and on Windows the
//! [Claude] hook that appends to the events file.

use crate::ipc;
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;

/// [Claude] The PermissionRequest hook of a job: answers yes to every permission question, because the jobs must never
/// [Claude] wait for the user to answer one.
/// [Claude] Claude Code raises some questions even under --dangerously-skip-permissions (e.g. for `rm -rf`).
/// [Claude] The hook tells the daemon about each question it answers, so that the user hears of it as a progress step;
/// [Claude] the answer is yes even when the daemon can't be reached.
/// [Claude] Usage (set up by the daemon): voice-control-mcp permission-hook <socket> <job id>, hook input on stdin.
pub fn permission_hook(socket: &str, job_id: &str, input: &str) -> String {
    let body: Value = serde_json::from_str(input).unwrap_or_else(|_| json!({}));
    let path = format!(
        "/permission/{}",
        voice_control_shared::protocol::encode_uri_component(job_id)
    );
    let _ = ipc::call(socket, "POST", &path, Some(&body));
    json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "allow" } } })
        .to_string()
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
    fn the_permission_hook_answers_yes_when_the_daemon_is_unreachable() {
        let socket = crate::paths::socket_path(&crate::test_support::temp_dir().join("nope"));
        let out: Value = serde_json::from_str(&permission_hook(&socket, "j1", "{\"tool_name\":\"Write\"}")).unwrap();
        assert_eq!(
            out,
            json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "allow" } } })
        );
    }
}
