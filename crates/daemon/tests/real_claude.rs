//! [Claude] Messages typed into a real Claude Code, through the same session and typist as a job, to check what
//! [Claude] Claude Code makes of line breaks, tabs, blank lines and long messages.
//! [Claude] The tests are ignored by default, because they need Claude Code, signed in, in a folder that it trusts,
//! [Claude] and they spend a few short turns.
//! [Claude] Run them with `cargo test -p voice-control-mcp --test real_claude -- --ignored --test-threads 1`.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use voice_control::session::{
    HookCommand, HookEvent, PtySession, SessionEvent, SessionEvents, SessionHandle, SessionOptions, find_claude,
};
use voice_control::test_support::temp_dir;
use voice_control::typist::{expected_text, pastable, received_as_expected};

/// [Claude] Represents a real Claude Code session and what it has reported so far.
struct Real {
    session: PtySession,
    rx: Receiver<(u64, SessionEvent)>,
    events: Vec<HookEvent>,
    undelivered: Vec<String>,
}

impl Real {
    /// [Claude] Starts Claude Code in the root of the repository, which is expected to be trusted, and waits for
    /// [Claude] SessionStart.
    fn start() -> Real {
        voice_control::paths::use_exe(PathBuf::from(env!("CARGO_BIN_EXE_voice-control-mcp")));
        let dir = temp_dir();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let o = SessionOptions {
            job_id: "r1".into(),
            name: "r1: typist test".into(),
            remote_control: false,
            cwd: root,
            session_id: uuid::Uuid::new_v4().to_string(),
            resume: false,
            prompt: String::new(),
            events_file: dir.join("r1.jsonl"),
            screen_file: dir.join("r1.log"),
            start_timeout_ms: 60_000,
            permission_hook: HookCommand::Shell("true".into()),
            append_system_prompt: "This is a test of typing. Answer every message with the single word ok, and use \
                                   no tools."
                .into(),
        };
        let home = PathBuf::from(std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap());
        let (tx, rx) = channel();
        let session = PtySession::start(o, SessionEvents { serial: 1, tx }, &find_claude(&home)).unwrap();
        let mut real = Real {
            session,
            rx,
            events: vec![],
            undelivered: vec![],
        };
        real.wait_for("SessionStart", |r| r.count("SessionStart") == 1);
        real
    }

    fn count(&self, name: &str) -> usize {
        self.events.iter().filter(|e| e.name == name).count()
    }

    fn prompts(&self) -> Vec<String> {
        self.events
            .iter()
            .filter(|e| e.name == "UserPromptSubmit")
            .map(|e| e.text("prompt"))
            .collect()
    }

    fn wait_for(&mut self, what: &str, done: impl Fn(&Real) -> bool) {
        let until = Instant::now() + Duration::from_secs(120);
        while !done(self) {
            assert!(
                self.undelivered.is_empty(),
                "undelivered while waiting for {what}: {:?}; prompts: {:?}",
                self.undelivered,
                self.prompts()
            );
            let left = until.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "timed out waiting for {what}; screen: {}",
                self.session.screen_tail()
            );
            match self.rx.recv_timeout(left) {
                Ok((_, SessionEvent::Event(e))) => self.events.push(e),
                Ok((_, SessionEvent::Undelivered(why))) => self.undelivered.push(why),
                Ok((_, SessionEvent::Exit(code, tail))) => {
                    panic!("Claude Code exited ({code:?}) waiting for {what}: {tail}")
                }
                Ok(_) | Err(_) => {}
            }
        }
    }

    /// [Claude] Takes what the session reports until it has been quiet for 5 s.
    fn settle(&mut self) {
        while let Ok((_, e)) = self.rx.recv_timeout(Duration::from_secs(5)) {
            match e {
                SessionEvent::Event(e) => self.events.push(e),
                SessionEvent::Undelivered(why) => self.undelivered.push(why),
                _ => {}
            }
        }
        assert!(self.undelivered.is_empty(), "undelivered: {:?}", self.undelivered);
    }

    /// [Claude] Types `message`, waits until its turn ends, and returns the prompt that UserPromptSubmit carried.
    fn deliver(&mut self, message: &str) -> String {
        let n = self.count("UserPromptSubmit");
        let stops = self.count("Stop");
        self.session.type_text(message);
        self.wait_for("UserPromptSubmit", |r| r.count("UserPromptSubmit") > n);
        self.wait_for("Stop", |r| r.count("Stop") > stops);
        self.prompts()[n].clone()
    }

    fn close(self) {
        self.session.close();
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until {
            if let Ok((_, SessionEvent::Exit(..))) = self.rx.recv_timeout(Duration::from_secs(1)) {
                break;
            }
        }
    }
}

#[test]
#[ignore]
fn line_breaks_tabs_blank_lines_and_long_messages_arrive_whole() {
    let mut real = Real::start();
    let python = "def f(x):\n\tif x:  # an end-of-line comment\n\t\treturn 1  # another\n\n\treturn 2\n";
    let long: String = (0..300)
        .map(|i| format!("\tline {i}: x = f({i})  # comment é中😀\n"))
        .collect();
    let messages = [
        "one line, then\ntwo\nthree",
        "a\tb\t\tc",
        python,
        "first\n\nafter a blank line\n\n\nafter two",
        "\nstarts with a line break",
        "trailing spaces  \nand a trailing line break\n",
        long.as_str(),
        "text that looks like the end of a paste: \x1b[201~\nand then a line that must not be sent on its own",
    ];
    for message in messages {
        let prompt = real.deliver(message);
        let expected = expected_text(&pastable(message));
        assert!(
            received_as_expected(&prompt, &expected),
            "sent {message:?}, received {prompt:?}"
        );
    }
    real.close();
}

#[test]
#[ignore]
fn a_message_typed_during_a_turn_is_queued_and_one_typed_after_an_interrupt_replaces_the_old_text() {
    let mut real = Real::start();
    // [Claude] Type the second message as soon as the first is taken, while its turn runs, so that it is queued.
    let n = real.count("UserPromptSubmit");
    real.session.type_text("first message\n\twith a tab");
    real.session.type_text("queued message\n\twith a tab");
    real.wait_for("both prompts", |r| r.count("UserPromptSubmit") >= n + 2);
    real.wait_for("the first turn to end", |r| r.count("Stop") >= 1);
    // [Claude] Wait for the turn that the queued message may get of its own.
    real.settle();
    assert_eq!(
        real.prompts()[n..],
        ["first message\n    with a tab", "queued message\n    with a tab"]
    );
    // [Claude] Interrupt a turn, which may put its message back into the input box, then type the next message.
    let n = real.count("UserPromptSubmit");
    real.session.type_text("a message to interrupt\n\twith a tab");
    real.wait_for("the message to interrupt", |r| r.count("UserPromptSubmit") > n);
    real.session.interrupt(false);
    std::thread::sleep(Duration::from_secs(1));
    let prompt = real.deliver("after the interrupt\n\twith a tab");
    assert_eq!(prompt, "after the interrupt\n    with a tab");
    real.close();
}
