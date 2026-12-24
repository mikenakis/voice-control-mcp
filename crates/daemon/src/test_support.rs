//! [Claude] What the tests share: temporary folders, git repositories and a fake Claude Code session.

use crate::session::{SessionEvent, SessionEvents, SessionFactory, SessionHandle, SessionOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

/// [Claude] Returns a new empty folder, with its real path, which is removed only with the temporary folder of the
/// [Claude] system.
pub fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("voice-control-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    crate::files::real_path(&dir).unwrap()
}

/// A git repository with one commit.
pub fn git_repo(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let g = |args: &[&str]| {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    g(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "hi\n").unwrap();
    g(&["add", "."]);
    g(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "-q",
        "-m",
        "first",
    ]);
    crate::files::real_path(dir).unwrap()
}

/// [Claude] Represents what a fake session was given and what happened to it.
#[derive(Debug, Default)]
pub struct FakeState {
    pub typed: Vec<String>,
    pub interrupted: u32,
    /// [Claude] How many interrupts dropped the queued messages.
    pub dropped_queue: u32,
    pub closed: bool,
    pub exited: bool,
    /// [Claude] Whether close() leaves the process running until the test reports its exit, as a real /exit takes a
    /// [Claude] moment; otherwise close() reports the exit at once.
    pub slow_exit: bool,
}

/// [Claude] Represents a session that runs nothing; the test reports for it what Claude Code would.
#[derive(Clone)]
pub struct FakeSession {
    pub opts: SessionOptions,
    pub serial: u64,
    pub state: Arc<Mutex<FakeState>>,
}

impl FakeSession {
    pub fn typed(&self) -> Vec<String> {
        self.state.lock().unwrap().typed.clone()
    }
    pub fn closed(&self) -> bool {
        self.state.lock().unwrap().closed
    }
    pub fn interrupted(&self) -> u32 {
        self.state.lock().unwrap().interrupted
    }
    pub fn dropped_queue(&self) -> u32 {
        self.state.lock().unwrap().dropped_queue
    }
}

struct FakeHandle(Arc<Mutex<FakeState>>, SessionEvents);

impl SessionHandle for FakeHandle {
    fn alive(&self) -> bool {
        let s = self.0.lock().unwrap();
        !s.exited && !s.closed
    }
    fn screen_tail(&self) -> String {
        "screen".into()
    }
    fn type_text(&self, text: &str) {
        self.0.lock().unwrap().typed.push(text.to_string());
    }
    fn type_command(&self, text: &str) {
        self.0.lock().unwrap().typed.push(text.to_string());
    }
    fn interrupt(&self, drop_queued: bool) {
        let mut s = self.0.lock().unwrap();
        s.interrupted += 1;
        if drop_queued {
            s.dropped_queue += 1;
        }
    }
    fn close(&self) {
        let mut s = self.0.lock().unwrap();
        s.closed = true;
        if !s.slow_exit && !s.exited {
            s.exited = true;
            self.1.send(SessionEvent::Exit(Some(0), "screen".into()));
        }
    }
}

/// [Claude] Returns a factory of fake sessions and the list in which it records each session it makes.
pub fn fake_factory() -> (SessionFactory, Arc<Mutex<Vec<FakeSession>>>) {
    let sessions: Arc<Mutex<Vec<FakeSession>>> = Arc::default();
    let recorded = sessions.clone();
    let factory: SessionFactory = Box::new(move |opts: SessionOptions, events: SessionEvents| {
        let state = Arc::new(Mutex::new(FakeState::default()));
        recorded.lock().unwrap().push(FakeSession {
            opts,
            serial: events.serial,
            state: state.clone(),
        });
        Box::new(FakeHandle(state, events)) as Box<dyn SessionHandle>
    });
    (factory, sessions)
}

/// [Claude] Returns the exit of a fake session to report to the runner, and marks the session as exited.
pub fn exit_of(session: &FakeSession, code: Option<i32>) -> SessionEvent {
    session.state.lock().unwrap().exited = true;
    SessionEvent::Exit(code, "screen".into())
}
