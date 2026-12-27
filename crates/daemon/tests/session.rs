//! [Claude] The session of a job in a real pseudo-terminal, driving a fake Claude Code (examples/fake-claude.rs) end
//! [Claude] to end.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use voice_control::session::{
    HookCommand, HookEvent, PtySession, SessionEvent, SessionEvents, SessionHandle, SessionOptions,
};
use voice_control::test_support::temp_dir;

/// [Claude] Returns the path of the fake Claude Code, next to voice-control-mcp, building it first if needed, because
/// [Claude] cargo builds the examples only for a run of all the tests.
fn fake_claude() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let dir = Path::new(env!("CARGO_BIN_EXE_voice-control-mcp"))
                .parent()
                .unwrap()
                .join("examples");
            let fake = dir.join(if cfg!(windows) {
                "fake-claude.exe"
            } else {
                "fake-claude"
            });
            if !fake.exists() {
                let mut cargo = Command::new(env!("CARGO"));
                cargo.args([
                    "build",
                    "--quiet",
                    "-p",
                    "voice-control-mcp",
                    "--example",
                    "fake-claude",
                ]);
                if !cfg!(debug_assertions) {
                    cargo.arg("--release");
                }
                assert!(
                    cargo.status().unwrap().success(),
                    "the fake Claude Code could not be built"
                );
            }
            fake
        })
        .clone()
}

/// [Claude] Returns whether what a test waits for has happened, given the events so far and the exit, if any.
type Done<'a> = dyn Fn(&[HookEvent], Option<Option<i32>>) -> bool + 'a;

fn options(dir: &Path) -> SessionOptions {
    SessionOptions {
        job_id: "m1".into(),
        name: "m1: test".into(),
        remote_control: false,
        cwd: dir.to_path_buf(),
        session_id: "00000000-0000-4000-8000-000000000001".into(),
        resume: false,
        prompt: String::new(),
        events_file: dir.join("m1.jsonl"),
        screen_file: dir.join("m1.log"),
        start_timeout_ms: 30_000,
        permission_hook: HookCommand::Shell("true".into()),
        append_system_prompt: "x".into(),
    }
}

#[test]
fn a_real_pseudo_terminal_the_session_starts_a_typed_message_is_taken_the_reply_arrives_and_exit_ends_it() {
    // [Claude] Make the events hook on Windows run voice-control-mcp append-event, not this test runner.
    voice_control::paths::use_exe(PathBuf::from(env!("CARGO_BIN_EXE_voice-control-mcp")));
    let dir = temp_dir();
    let (tx, rx) = channel();
    let session = PtySession::start(options(&dir), SessionEvents { serial: 1, tx }, &fake_claude()).unwrap();
    let mut events: Vec<HookEvent> = vec![];
    let mut unexpected: Vec<String> = vec![];
    let mut exit = None;
    let mut wait_for = |what: &str, events: &mut Vec<HookEvent>, done: &Done<'_>| {
        let until = Instant::now() + Duration::from_secs(30);
        while !done(events, exit) {
            let left = until.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "timed out waiting for {what}; screen: {}",
                session.screen_tail()
            );
            match rx.recv_timeout(left) {
                Ok((_, SessionEvent::Event(e))) => events.push(e),
                Ok((_, SessionEvent::Exit(code, _))) => exit = Some(code),
                Ok((_, other)) => unexpected.push(format!("{other:?}")),
                Err(_) => {}
            }
        }
    };
    let named = |events: &[HookEvent], name: &str| events.iter().find(|e| e.name == name).cloned();
    wait_for("SessionStart", &mut events, &|e, _| named(e, "SessionStart").is_some());
    session.type_text("hello\n\tthere");
    wait_for("Stop", &mut events, &|e, _| named(e, "Stop").is_some());
    assert_eq!(
        named(&events, "UserPromptSubmit").unwrap().text("prompt"),
        "hello\n    there"
    );
    assert_eq!(
        named(&events, "Stop").unwrap().text("last_assistant_message"),
        "echo: hello\n    there"
    );
    assert_eq!(named(&events, "PreToolUse").unwrap().text("tool_name"), "Read");
    session.close();
    wait_for("the exit", &mut events, &|_, exit| exit.is_some());
    assert_eq!(exit, Some(Some(0)));
    assert!(unexpected.is_empty(), "{unexpected:?}");
}

#[test]
fn a_real_pseudo_terminal_the_question_whether_to_trust_the_folder_is_reported() {
    voice_control::paths::use_exe(PathBuf::from(env!("CARGO_BIN_EXE_voice-control-mcp")));
    let dir = temp_dir();
    let mut o = options(&dir);
    o.prompt = "ask whether to trust".into();
    let (tx, rx) = channel();
    let session = PtySession::start(o, SessionEvents { serial: 1, tx }, &fake_claude()).unwrap();
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        assert!(
            !left.is_zero(),
            "timed out waiting for the question; screen: {}",
            session.screen_tail()
        );
        if let Ok((_, SessionEvent::TrustPrompt)) = rx.recv_timeout(left) {
            break;
        }
    }
    session.close();
    while !matches!(
        rx.recv_timeout(Duration::from_secs(30)),
        Ok((_, SessionEvent::Exit(..))) | Err(_)
    ) {}
}

#[test]
fn a_missing_working_folder_fails_the_start() {
    let dir = temp_dir();
    let mut o = options(&dir);
    o.cwd = dir.join("missing");
    let (tx, _rx) = channel();
    let fake = fake_claude();
    assert!(fake.exists());
    let error = PtySession::start(o, SessionEvents { serial: 1, tx }, &fake)
        .err()
        .unwrap();
    assert!(error.to_string().contains("the working folder"), "{error}");
}
