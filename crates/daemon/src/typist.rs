//! [Claude] Types messages into a live Claude Code session and makes sure Claude Code takes each one.
//! [Claude] Hook events tell when typing works and when a message was taken; the screen is never read for that.
//! [Claude] Findings this relies on (20 runs in auto mode with Remote Control):
//! [Claude] - Text typed once the SessionStart hook has fired lands whole in the input box.
//! [Claude] - Enter is ignored for about 5 s after SessionStart, while Remote Control connects, so Enter is pressed
//! [Claude]   again every 200 ms until the UserPromptSubmit hook fires (23 to 27 Enters when typed at SessionStart).
//! [Claude] - The prompt in UserPromptSubmit is the typed text, so comparing the two catches a garbled message.
//! [Claude] Findings with Claude Code 2.1.352 on Linux, about the text of a message, confirmed with Claude
//! [Claude] Code 2.1.352 on Windows, where the markers of a paste get through ConPTY (a 20 KB paste included):
//! [Claude] - A line break typed as a key is Enter, and a typed tab is dropped, so a message is sent as a bracketed
//! [Claude]   paste (PASTE_START, the text, PASTE_END), in which line breaks stay line breaks.
//! [Claude]   A newline typed as Esc followed by Enter keeps the line break but drops the tabs too.
//! [Claude] - In a paste, Claude Code turns every tab into four spaces, whatever the column, and CR LF and a lone CR
//! [Claude]   into LF; it drops control characters such as Ctrl+A and Ctrl+G, and takes Esc as the start of a key.
//! [Claude]   No way was found to deliver a tab as a tab, so the check expects four spaces for it (expected_text).
//! [Claude] - A paste of up to three lines arrives as it was, without trailing whitespace.
//! [Claude]   A paste of four lines or more, or a long one (1,176 characters), arrives wrapped in a <pasted_content>
//! [Claude]   element, with at most one trailing line break removed from its text (received_as_expected).
//! [Claude] - A pasted slash command runs like a typed one.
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
/// [Claude] The start and the end of a bracketed paste.
pub const PASTE_START: &str = "\x1b[200~";
pub const PASTE_END: &str = "\x1b[201~";

struct Outgoing {
    /// [Claude] The keys to press: a pasted message, or a typed slash command.
    text: String,
    /// [Claude] The text that UserPromptSubmit must carry for a message.
    expected: String,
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

    /// [Claude] Queues a message, which is pasted whole, line breaks included, without its control characters
    /// [Claude] (pastable).
    pub fn type_text(&mut self, text: &str, now: u64) {
        let text = pastable(text);
        let expected = expected_text(&text);
        self.push(format!("{PASTE_START}{text}{PASTE_END}"), expected, now, false);
    }

    /// [Claude] Queues a slash command, which is typed, not pasted, and taken as done once Enter is pressed.
    pub fn type_command(&mut self, text: &str, now: u64) {
        self.push(text.to_string(), String::new(), now, true);
    }

    fn push(&mut self, text: String, expected: String, now: u64, command: bool) {
        self.outbox.push_back(Outgoing {
            text,
            expected,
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
        if !received_as_expected(prompt, &next.expected) {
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

/// [Claude] Returns `text` the way it is pasted: line breaks as LF, and without the other control characters.
/// [Claude] The control characters are removed because Esc starts a key, so text that looks like PASTE_END would end
/// [Claude] the paste, and every line break after it would then be Enter; Claude Code drops the others anyway.
pub fn pastable(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect()
}

/// [Claude] Returns the text that Claude Code makes of pasted `text`: every tab becomes four spaces.
pub fn expected_text(text: &str) -> String {
    text.replace('\t', "    ")
}

/// [Claude] Returns whether `prompt`, from UserPromptSubmit, is the pasted message whose text should be `expected`.
/// [Claude] Claude Code removes the trailing whitespace of a short paste.
/// [Claude] It wraps a paste of four lines or more, or a long one, like this: `<pasted_content id="c2b3">`, a line
/// [Claude] break, the text without its trailing line break, a line break, `</pasted_content id="c2b3">`, the whole
/// [Claude] between line breaks, which are not part of the message.
/// [Claude] The closing id must repeat the opening one, so a message that merely contains such tags is not unwrapped.
pub fn received_as_expected(prompt: &str, expected: &str) -> bool {
    match pasted_text(prompt.trim()) {
        Some(text) => text == expected.strip_suffix('\n').unwrap_or(expected),
        None => prompt == expected.trim_end(),
    }
}

/// [Claude] Returns the text inside a <pasted_content> element, or nothing when `prompt` isn't one.
fn pasted_text(prompt: &str) -> Option<&str> {
    let rest = prompt.strip_prefix("<pasted_content id=\"")?;
    let end_of_id = rest.find('"')?;
    let id = &rest[..end_of_id];
    let body = rest[end_of_id..].strip_prefix("\">\n")?;
    body.strip_suffix(&format!("\n</pasted_content id=\"{id}\">"))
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

    fn pasted(text: &str) -> String {
        format!("{PASTE_START}{text}{PASTE_END}")
    }

    /// [Claude] Returns what Claude Code 2.1.352 makes of a long paste.
    fn wrapped(text: &str) -> String {
        let text = text.strip_suffix('\n').unwrap_or(text);
        format!("\n\n<pasted_content id=\"4a55\">\n{text}\n</pasted_content id=\"4a55\">\n")
    }

    /// [Claude] Returns the failures of delivering `message` when UserPromptSubmit carries `prompt`.
    fn deliver(message: &str, prompt: &str) -> Vec<String> {
        let mut s = Setup::new();
        s.t.session_started();
        s.type_text(message);
        s.tick();
        s.submitted(prompt);
        assert!(!s.t.busy());
        s.failures
    }

    #[test]
    fn waits_for_session_start_pastes_once_presses_enter_until_user_prompt_submit() {
        let mut s = Setup::new();
        s.type_text("list my\nfiles");
        s.tick();
        s.tick();
        assert!(s.keys.is_empty());
        s.t.session_started();
        for _ in 0..4 {
            s.tick();
        }
        assert_eq!(s.keys, [pasted("list my\nfiles").as_str(), "\r", "\r", "\r"]);
        s.submitted("list my\nfiles");
        assert!(!s.t.busy());
        s.tick();
        assert_eq!(s.keys.len(), 4);
        assert!(s.failures.is_empty());
    }

    #[test]
    fn a_command_is_typed_gets_one_enter_and_the_next_message_follows_without_waiting_for_a_hook() {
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
        assert_eq!(s.keys, ["/rename j1: x", "\r", pasted("hello").as_str(), "\r", "\r"]);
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
        assert_eq!(s.keys, [CLEAR_INPUT, pasted("more").as_str(), "\r"]);
        s.submitted("more");
        s.type_text("and more");
        s.tick();
        assert_eq!(
            s.keys,
            [CLEAR_INPUT, pasted("more").as_str(), "\r", pasted("and more").as_str()]
        );
        assert!(s.failures.is_empty());
    }

    #[test]
    fn a_prompt_that_is_not_the_typed_message_fails_the_delivery() {
        let failures = deliver("delete the build folder", "delete the");
        assert!(failures[0].contains("received a different message than the one typed: \"delete the\""));
        // [Claude] Line breaks turned into spaces are a garbled message too.
        assert_eq!(deliver("one\ntwo", "one two").len(), 1);
    }

    #[test]
    fn several_lines_and_blank_lines_arrive_as_they_are() {
        assert!(deliver("one\ntwo\nthree", "one\ntwo\nthree").is_empty());
        let blank = "first\n\nafter a blank line\n\n\nafter two\n";
        assert!(deliver(blank, &wrapped(blank)).is_empty());
    }

    #[test]
    fn each_tab_must_arrive_as_four_spaces_and_nothing_else() {
        assert!(deliver("ab\tc\t\td", "ab    c        d").is_empty());
        assert_eq!(deliver("ab\tc", "ab\tc").len(), 1);
        assert_eq!(deliver("ab\tc", "abc").len(), 1);
        assert_eq!(deliver("ab\tc", "ab  c").len(), 1);
    }

    #[test]
    fn a_python_function_with_end_of_line_comments_keeps_its_structure() {
        let code = "def f(x):\n\tif x:  # an end-of-line comment\n\t\treturn 1  # another\n\n\treturn 2\n";
        let received = "def f(x):\n    if x:  # an end-of-line comment\n        return 1  # another\n\n    return 2";
        assert!(deliver(code, &wrapped(received)).is_empty());
        // [Claude] Code joined into one line, where the first comment swallows the rest, fails the delivery.
        let joined = "def f(x):     if x:  # an end-of-line comment         return 1  # another      return 2";
        assert_eq!(deliver(code, joined).len(), 1);
    }

    #[test]
    fn a_very_long_message_wrapped_as_a_paste_counts_as_the_typed_message() {
        let long: String = (0..400)
            .map(|i| format!("\tline {i}: x = f({i})  # comment é中😀\n"))
            .collect();
        let received = expected_text(&long);
        assert!(deliver(&long, &wrapped(&received)).is_empty());
        let mut s = Setup::new();
        s.t.session_started();
        s.type_text(&long);
        s.tick();
        assert_eq!(s.keys, [pasted(&long)]);
    }

    #[test]
    fn only_the_trailing_whitespace_that_claude_code_removes_may_be_missing() {
        // [Claude] A short paste loses its trailing whitespace, but not its leading whitespace.
        assert!(deliver("  lead\ntrail  ", "  lead\ntrail").is_empty());
        assert_eq!(deliver("  lead\ntrail", "lead\ntrail").len(), 1);
        // [Claude] A wrapped paste loses one trailing line break, and nothing else.
        let ws = "  lead\n\ntrail  \n\n";
        assert!(
            deliver(
                ws,
                "\n\n<pasted_content id=\"5\">\n  lead\n\ntrail  \n\n</pasted_content id=\"5\">\n"
            )
            .is_empty()
        );
        assert_eq!(
            deliver(
                ws,
                "<pasted_content id=\"5\">\n  lead\n\ntrail\n</pasted_content id=\"5\">"
            )
            .len(),
            1
        );
    }

    #[test]
    fn control_characters_are_left_out_so_that_the_message_cannot_end_its_paste() {
        let mut s = Setup::new();
        s.t.session_started();
        s.type_text("a\x07b\x1b[201~\nrm -rf /\r\nc\rd\u{9b}e\x7f");
        s.tick();
        assert_eq!(s.keys, [pasted("ab[201~\nrm -rf /\nc\nde")]);
        s.submitted("ab[201~\nrm -rf /\nc\nde");
        assert!(s.failures.is_empty());
    }

    #[test]
    fn a_garbled_message_in_a_paste_wrapper_or_mismatched_ids_fail_the_delivery() {
        let garbled = deliver(
            "delete the build folder",
            "<pasted_content id=\"a1\">\ndelete the\n</pasted_content id=\"a1\">",
        );
        assert!(garbled[0].contains("received a different message"));
        let mismatched = deliver(
            "hello",
            "<pasted_content id=\"a1\">\nhello\n</pasted_content id=\"b2\">",
        );
        assert!(mismatched[0].contains("received a different message"));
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
