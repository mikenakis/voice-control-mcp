//! The daemon end to end with a fake Claude Code: HTTP over the socket, and the real permission hook
//! [Claude] (voice-control-mcp permission-hook) talking to it, including the "answered elsewhere" case where Claude Code
//! [Claude] kills the hook.

use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use voice_control::daemon::{Daemon, DaemonOptions, start_daemon};
use voice_control::identity::{Identity, install};
use voice_control::ipc::{self, CallError};
use voice_control::session::{HookCommand, HookEvent, PermissionRules, SessionEvent, SessionFactory};
use voice_control::test_support::{fake_factory, temp_dir};

const EXE: &str = env!("CARGO_BIN_EXE_voice-control-mcp");

fn start(state: &Path, home: &Path, factory: SessionFactory) -> Result<Daemon, String> {
    install(Identity::sample());
    start_daemon(DaemonOptions {
        state_dir: state.to_path_buf(),
        socket: voice_control::paths::socket_path(state),
        home: home.to_path_buf(),
        exe: PathBuf::from(EXE),
        factory,
        log: Arc::new(|_: &str| {}),
        server_url: None,
        warm: false,
        claude_version: Box::new(|| Some("1.0.0".into())),
        permissions: Box::new(|| Ok(PermissionRules::default())),
        notify: None,
        exit: Arc::new(|code| panic!("the daemon exited with {code}")),
    })
    .map_err(|e| e.message)
}

/// [Claude] Returns the status of a reply (200 for any success) and its body.
fn call(socket: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    match ipc::call(socket, method, path, body.as_ref()) {
        Ok(v) => (200, v),
        Err(CallError::Refused(status, message)) => (status, json!({ "error": message })),
        Err(e) => panic!("{e:?}"),
    }
}

/// Run the real hook the way Claude Code would, from the command the daemon gave the job.
fn run_hook(command: &HookCommand, input: Value) -> Child {
    let mut cmd = match command {
        HookCommand::Shell(line) => {
            let mut c = Command::new("sh");
            c.args(["-c", line]);
            c
        }
        HookCommand::Exec { command, args } => {
            let mut c = Command::new(command);
            c.args(args);
            c
        }
    };
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
    child
}

fn wait_for(mut pred: impl FnMut() -> bool) {
    for _ in 0..100 {
        if pred() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out");
}

fn status_of(socket: &str, id: &str) -> String {
    call(socket, "GET", &format!("/jobs/{id}"), None).1["status"].as_str().unwrap_or("").to_string()
}

#[test]
fn the_daemon_end_to_end() {
    let (state, home) = (temp_dir(), temp_dir());
    let socket = voice_control::paths::socket_path(&state);
    let (factory, sessions) = fake_factory();
    let daemon = start(&state, &home, factory).unwrap();
    let session = |i: usize| sessions.lock().unwrap()[i].clone();
    let last = || sessions.lock().unwrap().len() - 1;
    let stop = |i: usize, reply: &str| {
        let event = HookEvent::from_json(json!({ "hook_event_name": "Stop", "last_assistant_message": reply }));
        daemon.runner.lock().unwrap().on_session_event(session(i).serial, SessionEvent::Event(event));
    };

    // [Claude] Make the socket owner-only.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777, 0o600);
    }

    // [Claude] Refuse a second daemon on the same socket.
    let (second, _) = fake_factory();
    assert!(start(&state, &home, second).err().unwrap().contains("already running"));

    // [Claude] Start, permission answered through Voice Control MCP, finish, continue.
    let (_, job) = call(&socket, "POST", "/jobs", Some(json!({ "message": "make notes.txt" })));
    let id = job["id"].as_str().unwrap().to_string();
    let s = last();
    let file = format!("{}/notes.txt", home.display());
    let input = json!({ "hook_event_name": "PermissionRequest", "tool_name": "Write", "tool_input": { "file_path": file } });
    let hook = run_hook(&session(s).opts.permission_hook, input);
    wait_for(|| status_of(&socket, &id) == "permission");
    let (_, job) = call(&socket, "GET", &format!("/jobs/{id}"), None);
    assert_eq!(job["permission"]["summary"], format!("create or overwrite {file}"));
    assert_eq!(call(&socket, "POST", "/answer", Some(json!({ "decision": "yes" }))).0, 200);
    let out: Value = serde_json::from_slice(&hook.wait_with_output().unwrap().stdout).unwrap();
    assert_eq!(out, json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "allow" } } }));
    stop(s, "Made it.");
    assert_eq!(status_of(&socket, &id), "done");
    assert_eq!(call(&socket, "POST", &format!("/jobs/{id}/messages"), Some(json!({ "message": "thanks" }))).0, 200);
    assert_eq!(session(s).typed(), ["thanks"]);
    stop(s, "You are welcome.");

    // [Claude] Permission answered elsewhere: the killed hook drops the question.
    let (_, job) = call(&socket, "POST", "/jobs", Some(json!({ "message": "delete build" })));
    let id = job["id"].as_str().unwrap().to_string();
    let s = last();
    let input = json!({ "tool_name": "Bash", "tool_input": { "command": "rm -r build" } });
    let mut hook = run_hook(&session(s).opts.permission_hook, input);
    wait_for(|| status_of(&socket, &id) == "permission");
    // Claude Code cancels the hook when the phone answers.
    hook.kill().unwrap();
    let _ = hook.wait();
    wait_for(|| status_of(&socket, &id) == "working");
    assert_eq!(call(&socket, "POST", "/answer", Some(json!({ "decision": "no" }))).0, 409);
    stop(s, "Deleted.");

    // [Claude] Errors come back as JSON with a status.
    assert_eq!(call(&socket, "GET", "/jobs/j99", None).0, 404);
    assert_eq!(call(&socket, "POST", "/answer", Some(json!({ "decision": "maybe" }))).0, 400);
    let (status, body) = call(&socket, "POST", "/jobs", Some(json!({ "message": "x", "folder": "/" })));
    assert_eq!(status, 400);
    assert!(body["error"].as_str().unwrap().contains("outside the home folder"), "{body}");

    // [Claude] Make the hook print nothing when the daemon is unreachable, so the dialog decides.
    let elsewhere = voice_control::paths::socket_path(&state.join("nope"));
    let cmd = match session(0).opts.permission_hook {
        HookCommand::Shell(line) => HookCommand::Shell(line.replace(&socket, &elsewhere)),
        HookCommand::Exec { command, args } => {
            HookCommand::Exec { command, args: args.into_iter().map(|a| if a == socket { elsewhere.clone() } else { a }).collect() }
        }
    };
    let out = run_hook(&cmd, json!({ "tool_name": "Write" })).wait_with_output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");

    daemon.close(false);
}

#[cfg(unix)]
#[test]
fn the_home_guard_hook_command_saves_an_untracked_home_file_through_sh() {
    let home = temp_dir();
    let git = |args: &[&str]| {
        let out = Command::new("git").arg("-C").arg(&home).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@example.com"]);
    std::fs::write(home.join(".gitignore"), "/*\n!/.gitignore\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "first"]);
    std::fs::write(home.join("todo.txt"), "buy milk\n").unwrap();
    let command = voice_control::daemon::home_guard_command(Path::new(EXE), &home, "j3", false);
    let input = json!({ "tool_name": "Edit", "tool_input": { "file_path": home.join("todo.txt") } });
    let out = run_hook(&command, input).wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(git(&["log", "-1", "--format=%s"]), "Save ~/todo.txt before job j3 changes it");
}
