//! [Claude] Types messages into a live Claude Code session and makes sure Claude Code takes each one.
//! [Claude] Hook events tell when typing works and when a message was taken; the screen is never read for that.
//! [Claude] Findings this relies on (20 runs in auto mode with Remote Control):
//! [Claude] - Text typed once the SessionStart hook has fired lands whole in the input box.
//! [Claude] - Enter is ignored for about 5 s after SessionStart, while Remote Control connects, so Enter is pressed
//! [Claude]   again every 200 ms until the UserPromptSubmit hook fires (23 to 27 Enters when typed at SessionStart).
//! [Claude] - The prompt in UserPromptSubmit is exactly the typed text, so comparing the two catches a garbled message.
//! [Claude]   The exception is a long message (1,176 characters, Claude Code 2.1.326): Claude Code takes it as a
//! [Claude]   paste and wraps it in a <pasted_content> element, which is removed before comparing.
//! [Claude] Findings with Claude Code on Linux:
//! [Claude] - A turn interrupted with Esc before its first tool call puts its message back into the input box, so a
//! [Claude]   message typed next would be appended to that text.
//! [Claude] - Ctrl+C empties the input box, however long its text; a burst of Ctrl+U doesn't do so reliably.
//! [Claude]   Ctrl+C on an empty input box only shows "Press Ctrl-C again to exit", which the text typed next dismisses.
//! [Claude] - Ctrl+C right after SessionStart ends Claude Code (exit code 130), so Ctrl+C is pressed only after an
//! [Claude]   interrupt, when the TUI is surely up.
//! [Claude] Findings with Claude Code 2.1.339 on Windows:
//! [Claude] - A message typed while a turn runs is queued ("Queued · ctrl+x ctrl+s to send now"), and UserPromptSubmit
//! [Claude]   fires for it at once, so the typist confirms it like any other message.
//! [Claude]   Claude Code then hands it to the running turn after its next tool call, or runs it as a turn of its own
//! [Claude]   after the running turn ends; for that turn, no UserPromptSubmit fires (see unanswered_queued in jobs.rs).
//! [Claude] Findings with Claude Code 2.1.352 on Windows, without Remote Control:
//! [Claude] - A built-in slash command such as `/rename` fires no UserPromptSubmit and starts no turn, so nothing
//! [Claude]   confirms it; the typist presses Enter once for it and goes on with the next message.

use std::collections::VecDeque;

/// [Claude] How long a message may take from type() until Claude Code takes it.
pub const DELIVERY_TIMEOUT_MS: u64 = 30_000;
/// [Claude] How often Enter is pressed until Claude Code takes the message.
pub const ENTER_INTERVAL_MS: u64 = 200;
/// [Claude] The key that empties the input box of Claude Code (Ctrl+C).
pub const CLEAR_INPUT: &str = "\x03";

struct Outgoing {
    text: String,
    deadline: u64,
    typed: bool,
    /// [Claude] Whether the text is a slash command, which no hook confirms.
    command: bool,
}

/// [Claude] Represents what the typist asks of its owner after a call: the keys to press, in order, and the reason a
/// [Claude] delivery failed, if one did.
#[derive(Debug, Default, PartialEq)]
pub struct Actions {
    pub keys: Vec<String>,
    pub failure: Option<String>,
}

#[derive(Default)]
pub struct Typist {
    started: bool,
    /// [Claude] Whether the input box may hold text that was not typed by the typist (after an interrupt).
    input_dirty: bool,
    outbox: VecDeque<Outgoing>,
}

impl Typist {
    pub fn new() -> Typist {
        Typist::default()
    }

    /// [Claude] Returns whether a message is still waiting to be taken (the owner then calls tick() every
    /// [Claude] ENTER_INTERVAL_MS).
    pub fn busy(&self) -> bool {
        !self.outbox.is_empty()
    }

    /// [Claude] Queues a message; newlines become spaces, because the TUI takes a typed newline as Enter.
    pub fn type_text(&mut self, text: &str, now: u64) {
        self.push(text, now, false);
    }

    /// [Claude] Queues a slash command, which is typed like a message but taken as done once Enter is pressed.
    pub fn type_command(&mut self, text: &str, now: u64) {
        self.push(text, now, true);
    }

    fn push(&mut self, text: &str, now: u64, command: bool) {
        let text = text.replace("\r\n", " ").replace('\n', " ");
        self.outbox.push_back(Outgoing {
            text,
            deadline: now + DELIVERY_TIMEOUT_MS,
            typed: false,
            command,
        });
    }

    /// [Claude] Called for the SessionStart hook.
    pub fn session_started(&mut self) {
        self.started = true;
    }

    /// [Claude] Called after Esc interrupted a turn, which may have put its message back into the input box.
    pub fn interrupted(&mut self) {
        self.input_dirty = true;
    }

    /// [Claude] Called for the UserPromptSubmit hook; a prompt that isn't the typed message fails the delivery.
    pub fn submitted(&mut self, prompt: Option<&str>) -> Actions {
        let mut actions = Actions::default();
        match self.outbox.front() {
            // [Claude] Ignore a prompt typed on the phone, or the one given on the command line.
            Some(next) if next.typed && !next.command => {}
            _ => return actions,
        }
        let next = self.outbox.pop_front().expect("checked above");
        let prompt = prompt.unwrap_or("");
        let received = unwrapped_prompt(prompt.trim());
        if received != next.text.trim() {
            let shown = voice_control_shared::js::take_chars(prompt, 200);
            actions.failure = Some(self.fail(format!(
                "Claude Code received a different message than the one typed: \"{shown}\"."
            )));
        }
        actions
    }

    /// [Claude] Empties the input box if an interrupt may have left text in it, otherwise types the next message, or
    /// [Claude] presses Enter again, or gives up once the deadline has passed.
    pub fn tick(&mut self, now: u64) -> Actions {
        let mut actions = Actions::default();
        let Some(next) = self.outbox.front_mut() else {
            return actions;
        };
        if now > next.deadline {
            let why = if next.typed {
                format!(
                    "Claude Code didn't take the message within {} s.",
                    DELIVERY_TIMEOUT_MS / 1000
                )
            } else {
                format!(
                    "Claude Code didn't finish starting within {} s.",
                    DELIVERY_TIMEOUT_MS / 1000
                )
            };
            actions.failure = Some(self.fail(why));
            return actions;
        }
        if !self.started {
            return actions;
        }
        // [Claude] Press Ctrl+C one tick before the text, and the first Enter one tick after the text, because the TUI
        // [Claude] takes keys that arrive together with text as part of a paste.
        if !next.typed && self.input_dirty {
            actions.keys.push(CLEAR_INPUT.into());
            self.input_dirty = false;
        } else if !next.typed {
            actions.keys.push(next.text.clone());
            next.typed = true;
        } else {
            actions.keys.push("\r".into());
            if next.command {
                self.outbox.pop_front();
            }
        }
        actions
    }

    /// [Claude] Drops every message not yet taken (the turn is interrupted, or the session ends).
    pub fn cancel(&mut self) {
        self.outbox.clear();
    }

    fn fail(&mut self, why: String) -> String {
        self.outbox.clear();
        why
    }
}

/// [Claude] Returns the trimmed text inside a <pasted_content> element, or `prompt` itself when it isn't one.
/// [Claude] Claude Code wraps a prompt that it took as a paste like this: `<pasted_content id="c2b3">`, a
/// [Claude] newline, the text, a newline, `</pasted_content id="c2b3">`.
/// [Claude] The closing id must repeat the opening one, so text that merely contains such tags is not unwrapped.
pub fn unwrapped_prompt(prompt: &str) -> &str {
    let Some(rest) = prompt.strip_prefix("<pasted_content id=\"") else {
        return prompt;
    };
    let Some(end_of_id) = rest.find('"') else { return prompt };
    let id = &rest[..end_of_id];
    let Some(body) = rest[end_of_id..].strip_prefix("\">\n") else {
        return prompt;
    };
    let closing = format!("\n</pasted_content id=\"{id}\">");
    match body.strip_suffix(&closing) {
        Some(text) => text.trim(),
        None => prompt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Setup {
        t: Typist,
        keys: Vec<String>,
        failures: Vec<String>,
        clock: u64,
    }

    impl Setup {
        fn new() -> Setup {
            Setup {
                t: Typist::new(),
                keys: vec![],
                failures: vec![],
                clock: 0,
            }
        }
        fn take(&mut self, a: Actions) {
            self.keys.extend(a.keys);
            self.failures.extend(a.failure);
        }
        fn tick(&mut self) {
            let a = self.t.tick(self.clock);
            self.take(a);
        }
        fn submitted(&mut self, prompt: &str) {
            let a = self.t.submitted(Some(prompt));
            self.take(a);
        }
        fn type_text(&mut self, text: &str) {
            self.t.type_text(text, self.clock);
        }
    }

    #[test]
    fn waits_for_session_start_types_once_presses_enter_until_user_prompt_submit() {
        let mut s = Setup::new();
        s.type_text("list my\nfiles");
        s.tick();
        s.tick();
        assert!(s.keys.is_empty());
        s.t.session_started();
        for _ in 0..4 {
            s.tick();
        }
        assert_eq!(s.keys, ["list my files", "\r", "\r", "\r"]);
        s.submitted("list my files");
        assert!(!s.t.busy());
        s.tick();
        assert_eq!(s.keys.len(), 4);
        assert!(s.failures.is_empty());
    }

    #[test]
    fn a_command_gets_one_enter_and_the_next_message_follows_without_waiting_for_a_hook() {
        let mut s = Setup::new();
        s.t.session_started();
        s.t.type_command("/rename j1: x", s.clock);
        s.type_text("hello");
        // [Claude] A prompt from the phone while the command waits for its Enter is not taken as anything.
        s.tick();
        s.submitted("from the phone");
        for _ in 0..4 {
            s.tick();
        }
        assert_eq!(s.keys, ["/rename j1: x", "\r", "hello", "\r", "\r"]);
        s.submitted("hello");
        assert!(!s.t.busy());
        assert!(s.failures.is_empty());
    }

    #[test]
    fn after_an_interrupt_the_input_box_is_emptied_once_before_the_next_message() {
        let mut s = Setup::new();
        s.t.session_started();
        s.t.interrupted();
        s.type_text("more");
        s.tick();
        s.tick();
        s.tick();
        assert_eq!(s.keys, [CLEAR_INPUT, "more", "\r"]);
        s.submitted("more");
        s.type_text("and more");
        s.tick();
        assert_eq!(s.keys, [CLEAR_INPUT, "more", "\r", "and more"]);
        assert!(s.failures.is_empty());
    }

    #[test]
    fn a_prompt_that_is_not_the_typed_message_fails_the_delivery() {
        let mut s = Setup::new();
        s.t.session_started();
        s.type_text("delete the build folder");
        s.tick();
        s.submitted("delete the");
        assert!(!s.t.busy());
        assert!(s.failures[0].contains("received a different message than the one typed: \"delete the\""));
    }

    #[test]
    fn a_long_message_wrapped_as_a_paste_counts_as_the_typed_message() {
        let mut s = Setup::new();
        s.t.session_started();
        s.type_text("Test whether typing `/rename` works.\nDon't commit anything.");
        s.tick();
        s.submitted("\n\n<pasted_content id=\"c2b3\">\nTest whether typing `/rename` works. Don't commit anything.\n</pasted_content id=\"c2b3\">\n");
        assert!(!s.t.busy());
        assert!(s.failures.is_empty());
    }

    #[test]
    fn a_garbled_message_in_a_paste_wrapper_or_mismatched_ids_fail_the_delivery() {
        let mut garbled = Setup::new();
        garbled.t.session_started();
        garbled.type_text("delete the build folder");
        garbled.tick();
        garbled.submitted("<pasted_content id=\"a1\">\ndelete the\n</pasted_content id=\"a1\">");
        assert!(garbled.failures[0].contains("received a different message"));

        let mut mismatched = Setup::new();
        mismatched.t.session_started();
        mismatched.type_text("hello");
        mismatched.tick();
        mismatched.submitted("<pasted_content id=\"a1\">\nhello\n</pasted_content id=\"b2\">");
        assert!(mismatched.failures[0].contains("received a different message"));
    }

    #[test]
    fn a_prompt_before_the_message_is_typed_is_not_taken_as_the_message() {
        let mut s = Setup::new();
        s.type_text("hello");
        s.submitted("from the phone");
        assert!(s.t.busy());
        assert!(s.failures.is_empty());
    }

    #[test]
    fn gives_up_after_the_time_limit_whether_or_not_claude_code_started() {
        let mut late = Setup::new();
        late.t.session_started();
        late.type_text("hello");
        late.tick();
        late.clock += DELIVERY_TIMEOUT_MS + 1;
        late.tick();
        assert!(!late.t.busy());
        assert!(late.failures[0].contains("didn't take the message within 30 s"));

        let mut never = Setup::new();
        never.type_text("hello");
        never.clock += DELIVERY_TIMEOUT_MS + 1;
        never.tick();
        assert!(never.failures[0].contains("didn't finish starting within 30 s"));
        assert!(never.keys.is_empty());
    }

    #[test]
    fn cancel_drops_the_message() {
        let mut s = Setup::new();
        s.t.session_started();
        s.type_text("hello");
        s.t.cancel();
        s.tick();
        assert!(s.keys.is_empty());
        assert!(!s.t.busy());
    }
}
