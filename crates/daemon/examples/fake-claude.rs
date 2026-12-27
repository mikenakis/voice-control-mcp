//! [Claude] Plays Claude Code in a pseudo-terminal for tests/session.rs: it reads the hooks from --settings (JSON or a
//! [Claude] file), runs them the way Claude Code does (a command line through sh, the exec form directly), and answers
//! [Claude] every typed message with a Stop hook whose last_assistant_message is "echo: <message>".
//! [Claude] Typing "/exit" and Enter ends it, like Claude Code.
//! [Claude] A bracketed paste keeps its line breaks and turns each tab into four spaces, and the message loses its
//! [Claude] trailing whitespace, like a short paste in Claude Code 2.1.352.

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::process::{Command, Stdio};

struct Fake {
    hooks: Value,
    session_id: String,
}

impl Fake {
    fn fire(&self, event: &str, fields: Value, tool: Option<&str>) {
        let mut input = json!({ "hook_event_name": event, "session_id": self.session_id });
        if let (Some(input), Some(fields)) = (input.as_object_mut(), fields.as_object()) {
            input.extend(fields.clone());
        }
        let Some(matchers) = self.hooks.get(event).and_then(Value::as_array) else {
            return;
        };
        for m in matchers {
            let matcher = m.get("matcher").and_then(Value::as_str).unwrap_or("");
            if let Some(tool) = tool
                && !matcher.is_empty()
                && matcher != "*"
                && !matcher.split('|').any(|t| t == tool)
            {
                continue;
            }
            for h in m.get("hooks").and_then(Value::as_array).into_iter().flatten() {
                let command = h["command"].as_str().unwrap_or("");
                let mut cmd = match h.get("args").and_then(Value::as_array) {
                    Some(args) => {
                        let mut c = Command::new(command);
                        c.args(args.iter().map(|a| a.as_str().unwrap_or("")));
                        c
                    }
                    None => {
                        let mut c = Command::new("sh");
                        c.args(["-c", command]);
                        c
                    }
                };
                let child = cmd
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn();
                let Ok(mut child) = child else {
                    print!("hook {event} failed to start\r\n");
                    continue;
                };
                let _ = child
                    .stdin
                    .take()
                    .map(|mut s| s.write_all(input.to_string().as_bytes()));
                let out = child.wait_with_output();
                if !out.as_ref().is_ok_and(|o| o.status.success()) {
                    let err = out
                        .map(|o| String::from_utf8_lossy(&o.stderr).into_owned())
                        .unwrap_or_default();
                    print!("hook {event} failed: {err}\r\n");
                }
            }
        }
    }

    fn turn(&self, prompt: &str) {
        self.fire("UserPromptSubmit", json!({ "prompt": prompt }), None);
        self.fire(
            "PreToolUse",
            json!({ "tool_name": "Read", "tool_input": { "file_path": "notes.txt" } }),
            Some("Read"),
        );
        self.fire(
            "Stop",
            json!({ "last_assistant_message": format!("echo: {prompt}") }),
            None,
        );
    }
}

#[cfg(unix)]
fn raw_mode() {
    // SAFETY: [Claude] The terminal settings are read into a zeroed struct before they are changed and written back.
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut t) == 0 {
            libc::cfmakeraw(&mut t);
            libc::tcsetattr(0, libc::TCSANOW, &t);
        }
    }
}

#[cfg(windows)]
fn raw_mode() {
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, ENABLE_VIRTUAL_TERMINAL_INPUT, GetConsoleMode,
        GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
    };
    // [Claude] Turn on ENABLE_VIRTUAL_TERMINAL_INPUT, as Claude Code does, because only then does ConPTY pass the
    // [Claude] bytes typed into the terminal through unchanged, the markers of a bracketed paste included.
    // SAFETY: [Claude] The mode is read from the console input before it is changed and written back.
    unsafe {
        let input = GetStdHandle(STD_INPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(input, &mut mode) != 0 {
            SetConsoleMode(
                input,
                (mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT))
                    | ENABLE_VIRTUAL_TERMINAL_INPUT,
            );
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let after = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
            .unwrap_or_default()
    };
    let raw = after("--settings");
    let text = if raw.trim().starts_with('{') {
        raw
    } else {
        std::fs::read_to_string(&raw).unwrap_or_default()
    };
    let settings: Value = serde_json::from_str(&text).unwrap_or_default();
    let fake = Fake {
        hooks: settings["hooks"].clone(),
        session_id: after("--session-id"),
    };

    let prompt = args.iter().any(|a| a == "--").then(|| after("--"));
    // [Claude] Given the prompt "ask whether to trust", ask that question and start no session, as Claude Code does in a
    // [Claude] folder that is not trusted.
    if prompt.as_deref() == Some("ask whether to trust") {
        print!("Do you trust this folder?\r\n");
        let _ = std::io::stdout().flush();
    } else {
        fake.fire("SessionStart", json!({ "source": "startup" }), None);
        // [Claude] Show the words "trust this folder" right after SessionStart, as Claude Code does when it shows again a
        // [Claude] resumed conversation that contains them.
        print!("Yes, I trust this folder.\r\nfake claude ready\r\n");
        let _ = std::io::stdout().flush();
        if let Some(prompt) = prompt {
            fake.turn(&prompt);
        }
    }
    raw_mode();
    let mut line = String::new();
    // [Claude] The escape sequence being read, from its Esc on, and whether a bracketed paste is under way.
    let mut escape: Option<String> = None;
    let mut pasting = false;
    let mut stdin = std::io::stdin();
    let mut buf = [0u8; 1024];
    while let Ok(n) = stdin.read(&mut buf) {
        if n == 0 {
            break;
        }
        for ch in String::from_utf8_lossy(&buf[..n]).chars() {
            if let Some(sequence) = escape.as_mut()
                && ch != '\x1b'
            {
                sequence.push(ch);
                // [Claude] End the sequence at its final character, or after Esc and one character that is not "[".
                if sequence.len() == 2 && ch != '[' || sequence.len() > 2 && (ch.is_ascii_alphabetic() || ch == '~') {
                    match sequence.as_str() {
                        "\x1b[200~" => pasting = true,
                        "\x1b[201~" => pasting = false,
                        _ => {}
                    }
                    escape = None;
                }
                continue;
            }
            match ch {
                '\x1b' => escape = Some(ch.to_string()),
                '\n' if pasting => line.push('\n'),
                '\t' if pasting => line.push_str("    "),
                '\r' | '\n' => {
                    let text = line.trim_end().to_string();
                    line.clear();
                    if text == "/exit" {
                        std::process::exit(0);
                    }
                    if !text.is_empty() {
                        fake.turn(&text);
                    }
                }
                // [Claude] Ctrl+C empties the input box, as in Claude Code.
                '\x03' => line.clear(),
                _ => {
                    line.push(ch);
                    print!("{ch}");
                    let _ = std::io::stdout().flush();
                }
            }
        }
    }
}
