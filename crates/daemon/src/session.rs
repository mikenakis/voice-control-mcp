//! [Claude] One interactive `claude` process per live job, in a pseudo-terminal.
//! [Claude] With `remoteControl` in the configuration, it runs with --remote-control, so the job also shows in the
//! [Claude] Claude app and on claude.ai/code. Spike findings this relies on (2026-11-15):
//! - Remote Control needs an interactive session; messages are typed in as keystrokes.
//! - Hooks report progress: UserPromptSubmit (a turn starts, also when typed on the phone) and Stop
//!   (a turn ends; carries last_assistant_message). They append JSON lines to an events file we tail.
//! - [Claude] PreToolUse is logged the same way for every tool, so that the job runner can tell what the job is doing.
//! - A PermissionRequest hook asks the daemon. The normal dialog stays open meanwhile (phone, terminal);
//!   if it is answered there first, Claude Code cancels the hook.
//! - [Claude] Typed messages wait for the SessionStart hook and are confirmed by UserPromptSubmit (typist.rs).
//! - [Claude] A session whose SessionStart hook doesn't fire within START_TIMEOUT_MS is reported (NoStart), because
//!   [Claude] it is waiting on a question in its terminal; the terminal output of each job goes to its screen file.
//! - --permission-mode is explicit, so jobs don't depend on the user's default.
//!   [Claude] Jobs run in auto mode; ask rules still reach the PermissionRequest hook there (checked 2026-11-15).
//!   [Claude] deploy/job-permissions.json has no ask rules, so the hook sees only questions that
//!   [Claude] Claude Code raises on its own.
//!   [Claude] On a machine with `skipPermissions` in the configuration, jobs run with --dangerously-skip-permissions
//!   [Claude] instead of --permission-mode.
//! - [Claude] The pseudo-terminal comes from portable-pty: a Unix pseudo-terminal on Linux, ConPTY on Windows, where the
//!   [Claude] hooks run as programs with arguments (exec form), without a shell.
//!
//! [Claude] Running `claude --remote-control` in a pseudo-terminal with hooks that append to an events file is the
//! [Claude] approach of GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts; the pieces of code taken
//! [Claude] from that file are marked where they appear (see THIRD-PARTY-NOTICES.md).

use crate::typist::{self, Actions, Typist};
use serde_json::{Map, Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use voice_control_shared::js;

/// [Claude] A PermissionRequest hook waits for the user; this is only an upper bound (24 h).
pub const PERMISSION_HOOK_TIMEOUT_S: u64 = 86400;
/// [Claude] How long Claude Code may take to reach the SessionStart hook.
/// [Claude] It takes about 5 s on a slow machine; a session that takes longer is almost always waiting on a question in
/// [Claude] its terminal, which nobody sees (j31 on 2026-11-17: the "Adding a new directory" question of Claude Code
/// [Claude] 2.1.326).
pub const START_TIMEOUT_MS: u64 = 60_000;
/// [Claude] The size at which a screen file stops growing.
/// [Claude] The TUI repaints its spinner many times a second, so a job that runs for hours would otherwise fill the
/// [Claude] disk.
pub const SCREEN_FILE_MAX_BYTES: u64 = 20_000_000;
/// [Claude] The size of the terminal: roomy, so that the TUI does not wrap everything.
const COLUMNS: u16 = 160;
const ROWS: u16 = 50;
/// [Claude] The Up arrow key, which moves the queued messages of Claude Code into its input box.
const UP: &str = "\x1b[A";
/// [Claude] The request of a program for the cursor position (Device Status Report).
const DSR: &[u8] = b"\x1b[6n";
/// [Claude] How often the events file is read while no message is being typed.
const POLL_INTERVAL_MS: u64 = 300;

/// [Claude] Represents one line of the events file: the input of a hook, a JSON object with at least
/// [Claude] `hook_event_name`.
/// [Claude] The other fields are kept as they came (prompt, last_assistant_message, tool_name, tool_input,
/// [Claude] tool_response, notification_type, message, error, error_details, transcript_path, ...), because Claude
/// [Claude] Code adds fields over time and the job runner reads only some of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookEvent {
    pub name: String,
    pub fields: Map<String, Value>,
}

impl HookEvent {
    /// [Claude] Returns the hook input in `line`, or nothing when it is not a JSON object with a `hook_event_name`.
    pub fn parse(line: &str) -> Option<HookEvent> {
        let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(line) else { return None };
        let name = fields.get("hook_event_name")?.as_str()?.to_string();
        Some(HookEvent { name, fields })
    }

    /// [Claude] Returns an event made of a JSON object, for tests and fakes.
    pub fn from_json(v: Value) -> HookEvent {
        let line = v.to_string();
        HookEvent::parse(&line).expect("an object with hook_event_name")
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.fields.get(key).filter(|v| !v.is_null())
    }

    /// [Claude] Returns a field as text the way JavaScript writes `String(e.field ?? '')`.
    pub fn text(&self, key: &str) -> String {
        js::text(self.get(key))
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str)
    }
}

/// [Claude] Represents the command of a hook: a shell command line, or a program with its arguments, which Claude Code
/// [Claude] starts without a shell (the exec form of a hook).
#[derive(Clone, Debug, PartialEq)]
pub enum HookCommand {
    Shell(String),
    Exec { command: String, args: Vec<String> },
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PermissionRules {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SessionOptions {
    pub job_id: String,
    /// [Claude] The name of the session (and its Remote Control name), e.g. "j3: fix the login bug".
    pub name: String,
    /// [Claude] Whether to run with --remote-control, so that the job shows in the Claude app.
    pub remote_control: bool,
    pub cwd: PathBuf,
    /// [Claude] Passed as permissions.additionalDirectories in --settings (see claude_args).
    pub add_dir: Option<PathBuf>,
    pub session_id: String,
    /// Continue an existing Claude Code session.
    pub resume: bool,
    pub prompt: String,
    pub events_file: PathBuf,
    /// [Claude] Everything the terminal shows is appended here, escape codes included.
    pub screen_file: PathBuf,
    /// [Claude] How long to wait for the SessionStart hook.
    pub start_timeout_ms: u64,
    pub permission_hook: HookCommand,
    /// [Claude] The PreToolUse hook that saves home files before edits.
    pub home_guard: Option<HookCommand>,
    /// Allow / ask / deny rules for the job (deploy/job-permissions.json).
    pub permissions: Option<PermissionRules>,
    pub append_system_prompt: String,
    pub permission_mode: Option<String>,
    /// [Claude] Whether to run with --dangerously-skip-permissions instead of --permission-mode.
    pub skip_permissions: bool,
}

/// [Claude] Represents what a session reports to the job runner.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionEvent {
    Event(HookEvent),
    /// [Claude] A line of the events file that isn't one JSON object.
    Unreadable(String),
    /// Claude Code asks whether to trust the folder: Voice Control MCP doesn't answer that.
    TrustPrompt,
    /// [Claude] A typed message wasn't taken, or arrived different.
    Undelivered(String),
    /// [Claude] No SessionStart hook within the start timeout; carries the end of the screen.
    NoStart(String),
    /// [Claude] The process ended, with its exit code (none when a signal ended it) and the end of the screen.
    Exit(Option<i32>, String),
}

/// [Claude] Represents where a session sends what it reports: the job runner reads the channel, and the serial tells it
/// [Claude] which session a report comes from.
#[derive(Clone)]
pub struct SessionEvents {
    pub serial: u64,
    pub tx: Sender<(u64, SessionEvent)>,
}

impl SessionEvents {
    pub fn send(&self, event: SessionEvent) {
        let _ = self.tx.send((self.serial, event));
    }
}

/// What the job runner needs from a live session (a fake in tests).
pub trait SessionHandle: Send {
    fn alive(&self) -> bool;
    /// [Claude] Returns the end of the text in the terminal, for error messages.
    fn screen_tail(&self) -> String;
    fn type_text(&self, text: &str);
    /// [Claude] Interrupts the turn; with `drop_queued`, the messages queued in Claude Code are dropped instead of run.
    fn interrupt(&self, drop_queued: bool);
    fn close(&self);
}

pub type SessionFactory = Box<dyn FnMut(SessionOptions, SessionEvents) -> Box<dyn SessionHandle> + Send>;

/// [Claude] Returns `s` quoted for a POSIX shell.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// [Claude] Returns the hook entry that runs `h`, with the extra fields (such as a timeout).
fn hook(h: &HookCommand, extra: Option<(&str, Value)>) -> Value {
    let mut entry = Map::new();
    entry.insert("type".into(), json!("command"));
    match h {
        HookCommand::Shell(command) => {
            entry.insert("command".into(), json!(command));
        }
        HookCommand::Exec { command, args } => {
            entry.insert("command".into(), json!(command));
            entry.insert("args".into(), json!(args));
        }
    }
    if let Some((key, value)) = extra {
        entry.insert(key.into(), value);
    }
    Value::Object(entry)
}

/// [Claude] Returns the hook that appends the hook input to the events file of the job: a shell command on Linux, and
/// [Claude] `voice-control-mcp append-event` on Windows, where the shell that Claude Code picks is not known.
// [Claude] The shell command is from GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts, `cliArgs`.
pub fn event_hook(events_file: &Path, windows: bool) -> HookCommand {
    let file = events_file.to_string_lossy();
    if windows {
        let exe = crate::paths::exe().to_string_lossy().into_owned();
        return HookCommand::Exec { command: exe, args: vec!["append-event".into(), file.into_owned()] };
    }
    let q = shell_quote(&file);
    HookCommand::Shell(format!("cat >> {q}; echo >> {q}"))
}

/// [Claude] Returns the settings that a session gets through --settings: the hooks, the permission rules, the extra
/// [Claude] folder.
pub fn claude_settings(o: &SessionOptions, windows: bool) -> Value {
    let log_hooks = json!([hook(&event_hook(&o.events_file, windows), None)]);
    let log = json!([{ "hooks": log_hooks }]);
    let mut pre_tool_use = vec![json!({ "matcher": "*", "hooks": log_hooks })];
    if let Some(guard) = &o.home_guard {
        // [Claude] Guard the PowerShell tool too on Windows, because jobs there can change files with it as well.
        let matcher = format!("Write|Edit|MultiEdit|NotebookEdit|Bash{}", if windows { "|PowerShell" } else { "" });
        pre_tool_use.push(json!({ "matcher": matcher, "hooks": [hook(guard, Some(("timeout", json!(60))))] }));
    }
    let permission_hook = hook(&o.permission_hook, Some(("timeout", json!(PERMISSION_HOOK_TIMEOUT_S))));
    let mut settings = json!({
        "hooks": {
            "SessionStart": log,
            "UserPromptSubmit": log,
            "Notification": log,
            "Stop": log,
            // [Claude] Log failed turns, because a turn that ends with an API error (e.g. an expired login) fires
            // [Claude] StopFailure instead of Stop, and the job would otherwise look busy forever (j47 and j48 on
            // [Claude] 2026-11-19).
            "StopFailure": log,
            "PermissionRequest": [{ "matcher": "*", "hooks": [permission_hook] }],
            // [Claude] Log every tool call, because the job runner turns tool calls into steps that voice Claude reads
            // [Claude] out.
            "PreToolUse": pre_tool_use,
            // [Claude] Log the tool calls that start or stop background tasks, because a job finishes only once its
            // [Claude] background tasks have ended, and only the result of the call carries the id of the task it
            // [Claude] started.
            "PostToolUse": [{ "matcher": "Bash|Agent|Task|TaskStop|KillShell", "hooks": log_hooks }],
        },
    });
    // [Claude] Give the extra folder through the settings, because since Claude Code 2.1.326 --add-dir asks in the
    // [Claude] terminal whether to trust the folder, and for the home folder the answer holds for one session only.
    if o.permissions.is_some() || o.add_dir.is_some() {
        let mut permissions = match &o.permissions {
            Some(rules) => serde_json::to_value(rules).expect("rules always serialize"),
            None => json!({}),
        };
        if let Some(dir) = &o.add_dir {
            permissions["additionalDirectories"] = json!([dir.to_string_lossy()]);
        }
        settings["permissions"] = permissions;
    }
    // [Claude] Skip the warning that --dangerously-skip-permissions shows at start, because the warning waits for an
    // [Claude] answer in the terminal, which nobody gives, so the job would never start (checked with 2.1.340).
    if o.skip_permissions {
        settings["skipDangerousModePermissionPrompt"] = json!(true);
    }
    settings
}

/// The claude command line for a session. Pure, so tests can check it.
/// [Claude] With `settings_file`, --settings names that file, which the caller writes, instead of carrying the settings.
pub fn claude_args(o: &SessionOptions, windows: bool, settings_file: Option<&Path>) -> Vec<String> {
    let mut args = vec![if o.remote_control { "--remote-control" } else { "--name" }.to_string(), o.name.clone()];
    if o.skip_permissions {
        args.push("--dangerously-skip-permissions".into());
    } else {
        args.push("--permission-mode".into());
        args.push(o.permission_mode.clone().unwrap_or_else(|| "auto".into()));
    }
    args.push("--settings".into());
    args.push(match settings_file {
        Some(file) => file.to_string_lossy().into_owned(),
        None => claude_settings(o, windows).to_string(),
    });
    args.push("--append-system-prompt".into());
    args.push(o.append_system_prompt.clone());
    args.push(if o.resume { "--resume" } else { "--session-id" }.into());
    args.push(o.session_id.clone());
    if !o.prompt.is_empty() {
        args.push("--".into());
        args.push(o.prompt.replace("\r\n", " ").replace('\n', " "));
    }
    args
}

/// The environment for a job: without the markers of a Claude Code session the daemon may run under.
// [Claude] The filter of the variables is from GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts,
// [Claude] `CliProcess` constructor.
pub fn job_env(base: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    static MARKER: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^CLAUDE(CODE$|_CODE_|_AGENT_SDK|_PID$|_EFFORT$|_PREVIEW)").unwrap());
    let mut env: Vec<(String, String)> = base.into_iter().filter(|(k, _)| k != "TERM").collect();
    env.push(("TERM".into(), "xterm-256color".into()));
    env.retain(|(k, _)| !MARKER.is_match(k));
    env
}

/// [Claude] Returns `env` with `dir` first on its PATH.
/// [Claude] The variable keeps the name it has, because on Windows it is usually "Path", and a second variable named
/// [Claude] "PATH" next to it would leave it to chance which of the two the job sees.
pub fn with_path_first(mut env: Vec<(String, String)>, dir: &Path, delimiter: char) -> Vec<(String, String)> {
    let dir = dir.to_string_lossy();
    match env.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case("PATH")) {
        Some((_, value)) => *value = format!("{dir}{delimiter}{value}"),
        None => env.push(("PATH".into(), format!("{dir}{delimiter}"))),
    }
    env
}

static OSC: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\x1b\][^\x07]*\x07").unwrap());
static CSI: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;?<>=]*[ -/]*[@-~]").unwrap());

/// Terminal output as plain text: escape codes and whitespace removed (the TUI positions words with escapes).
// [Claude] The patterns of the escape codes are from GoldenGuts/voice-bridge-claude-code-oss (MIT),
// [Claude] bridge/agent/cli.ts, `CliProcess.screenText`.
pub fn flat_text(screen: &str) -> String {
    let text = OSC.replace_all(screen, "");
    let text = CSI.replace_all(&text, "");
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The terminal's text, escape codes removed, lines kept (for error messages).
// [Claude] From GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts, `CliProcess.screenText`.
pub fn screen_text(screen: &str) -> String {
    static BLANK_LINES: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\n{2,}").unwrap());
    let text = OSC.replace_all(screen, "");
    let text = CSI.replace_all(&text, "").replace('\r', "\n");
    BLANK_LINES.replace_all(&text, "\n").into_owned()
}

/// [Claude] Returns the path of the claude executable: the one of the native installer in ~/.local/bin if it is there,
/// [Claude] else, on Windows, the first claude.exe on the PATH, else the bare name, which the system looks up.
/// [Claude] On Windows only an .exe will do, because ConPTY starts the program without a shell, and a claude.cmd
/// [Claude] (from an npm install) needs one.
pub fn find_claude(home: &Path) -> PathBuf {
    if !cfg!(windows) {
        let native = home.join(".local/bin/claude");
        return if native.exists() { native } else { PathBuf::from("claude") };
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::iter::once(home.join(".local").join("bin"))
        .chain(std::env::split_paths(&path))
        .map(|d| d.join("claude.exe"))
        .find(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("claude.exe"))
}

/// [Claude] Holds what the threads of a running session share.
struct Shared {
    /// [Claude] The end of what the terminal showed (the last 20,000 characters).
    screen: String,
    trust_seen: bool,
    exited: bool,
    closing: bool,
    started: bool,
    typist: Typist,
    offset: u64,
    screen_file: Option<File>,
    screen_bytes: u64,
    writer: Box<dyn Write + Send>,
}

impl Shared {
    fn key(&mut self, k: &str) {
        if !self.exited {
            let _ = self.writer.write_all(k.as_bytes());
            let _ = self.writer.flush();
        }
    }

    fn write_screen_file(&mut self, bytes: &[u8]) {
        let Some(file) = self.screen_file.as_mut() else { return };
        if self.screen_bytes >= SCREEN_FILE_MAX_BYTES {
            return;
        }
        let _ = file.write_all(bytes);
        self.screen_bytes += bytes.len() as u64;
        if self.screen_bytes >= SCREEN_FILE_MAX_BYTES {
            let _ = write!(file, "\r\n=== screen file full ({SCREEN_FILE_MAX_BYTES} bytes): nothing more is written ===\r\n");
        }
    }

    fn screen_tail(&self, chars: usize) -> String {
        js::last_chars(&screen_text(&self.screen), chars)
    }

    /// [Claude] Presses the keys that the typist asks for and reports a failed delivery.
    fn act(&mut self, actions: Actions, events: &SessionEvents) {
        for k in &actions.keys {
            self.key(k);
        }
        if let Some(why) = actions.failure {
            events.send(SessionEvent::Undelivered(why));
        }
    }
}

/// [Claude] Represents a Claude Code process in a pseudo-terminal.
pub struct PtySession {
    shared: Arc<Mutex<Shared>>,
    killer: Mutex<Box<dyn portable_pty::ChildKiller + Send + Sync>>,
}

fn timestamp() -> String {
    humantime::format_rfc3339_millis(std::time::SystemTime::now()).to_string()
}

impl PtySession {
    /// [Claude] Starts `claude` for a job in a pseudo-terminal; what the session does is reported to `events`.
    pub fn start(o: SessionOptions, events: SessionEvents, claude: &Path) -> std::io::Result<PtySession> {
        let windows = cfg!(windows);
        if !o.cwd.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("the working folder {} does not exist", o.cwd.display()),
            ));
        }
        // [Claude] Start reading the events file at its end: from GoldenGuts/voice-bridge-claude-code-oss (MIT),
        // [Claude] bridge/agent/cli.ts, `CliProcess` constructor.
        if let Some(dir) = o.events_file.parent() {
            fs::create_dir_all(dir)?;
        }
        let events_file = OpenOptions::new().create(true).append(true).open(&o.events_file)?;
        let offset = events_file.metadata()?.len();
        drop(events_file);

        // [Claude] Append to the screen file, because a job that is continued later (--resume) starts a new process.
        if let Some(dir) = o.screen_file.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut screen_options = OpenOptions::new();
        screen_options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            screen_options.mode(0o600);
        }
        let screen_file = screen_options.open(&o.screen_file)?;
        let screen_bytes = screen_file.metadata()?.len();

        // [Claude] Hand the settings over in a file on Windows, because the permission rules make them about 10 kB of
        // [Claude] JSON, whose quotes the Windows command line doubles in length, and a Windows command line holds at
        // [Claude] most 32,767 characters.
        let settings_file = windows.then(|| {
            let name = o.events_file.to_string_lossy();
            PathBuf::from(format!("{}.settings.json", name.strip_suffix(".jsonl").unwrap_or(&name)))
        });
        if let Some(file) = &settings_file {
            let text = serde_json::to_string_pretty(&claude_settings(&o, windows)).expect("settings always serialize");
            crate::files::write_private(file, text.as_bytes())?;
        }

        let pty = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize { rows: ROWS, cols: COLUMNS, pixel_width: 0, pixel_height: 0 })
            .map_err(std::io::Error::other)?;
        let mut command = portable_pty::CommandBuilder::new(claude);
        command.args(claude_args(&o, windows, settings_file.as_deref()));
        command.cwd(&o.cwd);
        // [Claude] Tell the job its id and put bin/ first on its PATH, so that the voice-control-progress command in
        // [Claude] its shell reaches the daemon and names the job.
        let mut env = job_env(std::env::vars());
        env.push(("VOICE_CONTROL_JOB".into(), o.job_id.clone()));
        let env = with_path_first(env, &crate::paths::bin_dir(), if windows { ';' } else { ':' });
        command.env_clear();
        for (k, v) in env {
            command.env(k, v);
        }
        // [Claude] Report a failed start as output followed by an exit, so that only the job of this terminal fails.
        let mut child = match pty.slave.spawn_command(command) {
            Ok(child) => child,
            Err(e) => {
                let reason =
                    if o.cwd.exists() { e.to_string() } else { format!("the working folder {} does not exist", o.cwd.display()) };
                let text = format!("\r\nCould not start {}: {reason}\r\n", claude.display());
                events.send(SessionEvent::Exit(None, screen_text(&text)));
                return Err(std::io::Error::other(text.trim().to_string()));
            }
        };
        // [Claude] Drop the slave end, so that the reader sees the end of the output once the program exits.
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().map_err(std::io::Error::other)?;
        let writer = pty.master.take_writer().map_err(std::io::Error::other)?;
        let killer = child.clone_killer();

        let shared = Arc::new(Mutex::new(Shared {
            screen: String::new(),
            trust_seen: false,
            exited: false,
            closing: false,
            started: false,
            typist: Typist::new(),
            offset,
            screen_file: Some(screen_file),
            screen_bytes,
            writer,
        }));
        let what = if o.resume { "resumed" } else { "started" };
        shared.lock().unwrap().write_screen_file(format!("\r\n=== {} {what} {} ===\r\n", timestamp(), o.name).as_bytes());

        // [Claude] Read what the terminal shows, keep its end, and notice the question whether to trust the folder.
        let reading = {
            let shared = shared.clone();
            let events = events.clone();
            let events_file = o.events_file.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 8192];
                // [Claude] Keep the bytes of a character split between two reads until the rest arrives.
                let mut pending: Vec<u8> = Vec::new();
                loop {
                    let n = match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let mut s = shared.lock().unwrap();
                    s.write_screen_file(&buf[..n]);
                    // [Claude] Answer the request for the cursor position, because portable-pty creates the ConPTY
                    // [Claude] with PSEUDOCONSOLE_INHERIT_CURSOR, so ConPTY sends that request first and runs nothing
                    // [Claude] until it gets an answer.
                    if windows && buf[..n].windows(DSR.len()).any(|w| w == DSR) {
                        let _ = s.writer.write_all(b"\x1b[1;1R");
                        let _ = s.writer.flush();
                    }
                    pending.extend_from_slice(&buf[..n]);
                    let valid = match std::str::from_utf8(&pending) {
                        Ok(_) => pending.len(),
                        Err(e) if e.error_len().is_none() => e.valid_up_to(),
                        Err(_) => pending.len(),
                    };
                    let text = String::from_utf8_lossy(&pending[..valid]).into_owned();
                    pending.drain(..valid);
                    s.screen.push_str(&text);
                    s.screen = js::last_chars(&s.screen, 20_000);
                    // [Claude] Take the words "trust this folder" for the question whether to trust the folder only until
                    // [Claude] the SessionStart hook fires.
                    // [Claude] Claude Code asks that question before it runs any hook, so the words seen later come from
                    // [Claude] the work of the job, such as code shown in a tool result, or a resumed conversation that
                    // [Claude] Claude Code shows again (j268 and j269 on 2026-12-09).
                    // [Claude] Read the events file before deciding, because Claude Code shows a resumed conversation
                    // [Claude] about 0.3 s after the hook fires, sooner than the next poll.
                    if !s.trust_seen && !s.started && flat_text(&s.screen).to_lowercase().contains("trustthisfolder") {
                        poll(&mut s, &events_file, &events);
                        if !s.started {
                            s.trust_seen = true;
                            events.send(SessionEvent::TrustPrompt);
                        }
                    }
                }
            })
        };

        // [Claude] Read the events file and drive the typist until the process exits.
        let polling = {
            let shared = shared.clone();
            let events = events.clone();
            let events_file = o.events_file.clone();
            let start_timeout = Duration::from_millis(o.start_timeout_ms);
            thread::spawn(move || {
                let begun = Instant::now();
                let mut last_poll = Instant::now();
                let mut last_tick = Instant::now();
                let mut no_start_reported = false;
                loop {
                    thread::sleep(Duration::from_millis(50));
                    let mut s = shared.lock().unwrap();
                    if s.exited {
                        break;
                    }
                    if !s.started && !no_start_reported && begun.elapsed() >= start_timeout {
                        no_start_reported = true;
                        events.send(SessionEvent::NoStart(s.screen_tail(1500)));
                    }
                    // [Claude] Read the events file before each keystroke, so that Enter stops as soon as
                    // [Claude] UserPromptSubmit is written.
                    let typing = s.typist.busy();
                    if typing && last_tick.elapsed() >= Duration::from_millis(typist::ENTER_INTERVAL_MS) {
                        last_tick = Instant::now();
                        last_poll = Instant::now();
                        poll(&mut s, &events_file, &events);
                        let actions = s.typist.tick(crate::now_ms());
                        s.act(actions, &events);
                    } else if last_poll.elapsed() >= Duration::from_millis(POLL_INTERVAL_MS) {
                        last_poll = Instant::now();
                        poll(&mut s, &events_file, &events);
                    }
                }
            })
        };

        // [Claude] Wait for the process, then report its exit once the output and the events file are read.
        {
            let shared = shared.clone();
            let events_file = o.events_file.clone();
            thread::spawn(move || {
                let status = child.wait();
                let code = match &status {
                    Ok(s) if s.signal().is_none() => Some(s.exit_code() as i32),
                    _ => None,
                };
                // [Claude] Give the reader a moment for the last output instead of waiting for it to end, because a
                // [Claude] process that the job left running in the background can hold the terminal open, and ConPTY
                // [Claude] ends the output only when the terminal is closed.
                thread::sleep(Duration::from_millis(200));
                drop(reading);
                {
                    let mut s = shared.lock().unwrap();
                    s.exited = true;
                    s.typist.cancel();
                }
                let _ = polling.join();
                let mut s = shared.lock().unwrap();
                poll(&mut s, &events_file, &events);
                let shown = code.map_or("null".to_string(), |c| c.to_string());
                s.write_screen_file(format!("\r\n=== {} exited (code {shown}) ===\r\n", timestamp()).as_bytes());
                s.screen_file = None;
                let tail = s.screen_tail(600);
                drop(s);
                drop(pty.master);
                events.send(SessionEvent::Exit(code, tail));
            });
        }
        Ok(PtySession { shared, killer: Mutex::new(killer) })
    }
}

/// [Claude] Reads the lines added to the events file since the last read and reports them.
// [Claude] Adapted from GoldenGuts/voice-bridge-claude-code-oss (MIT), bridge/agent/cli.ts, `CliProcess.poll`.
fn poll(s: &mut Shared, file: &Path, events: &SessionEvents) {
    let Ok(mut f) = File::open(file) else { return };
    let Ok(size) = f.metadata().map(|m| m.len()) else { return };
    if size <= s.offset {
        return;
    }
    let mut buf = Vec::with_capacity((size - s.offset) as usize);
    if f.seek(SeekFrom::Start(s.offset)).is_err() || f.take(size - s.offset).read_to_end(&mut buf).is_err() {
        return;
    }
    // [Claude] Wait for a whole line.
    let Some(end) = buf.iter().rposition(|b| *b == b'\n') else { return };
    s.offset += end as u64 + 1;
    let text = String::from_utf8_lossy(&buf[..end]).into_owned();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let Some(e) = HookEvent::parse(line) else {
            events.send(SessionEvent::Unreadable(line.to_string()));
            continue;
        };
        if e.name == "SessionStart" {
            s.started = true;
            s.typist.session_started();
        }
        let submitted = (e.name == "UserPromptSubmit").then(|| e.str("prompt").map(str::to_string));
        events.send(SessionEvent::Event(e));
        if let Some(prompt) = submitted {
            let actions = s.typist.submitted(prompt.as_deref());
            s.act(actions, events);
        }
    }
}

impl SessionHandle for PtySession {
    /// [Claude] Returns whether the session still takes messages: false as soon as close() is called, because a
    /// [Claude] message typed into a session that is exiting is lost, and the turn fails when /exit takes effect (m6 on
    /// [Claude] 2026-11-29).
    fn alive(&self) -> bool {
        let s = self.shared.lock().unwrap();
        !s.exited && !s.closing
    }

    fn screen_tail(&self) -> String {
        self.shared.lock().unwrap().screen_tail(600)
    }

    /// [Claude] Types a message and presses Enter until Claude Code takes it (typist.rs).
    fn type_text(&self, text: &str) {
        if !self.alive() {
            return;
        }
        self.shared.lock().unwrap().typist.type_text(text, crate::now_ms());
    }

    /// Esc, like in the terminal: interrupts the turn; the session stays open.
    /// [Claude] With `drop_queued`, Up and then Ctrl+C instead, because Esc makes Claude Code run its queued messages
    /// [Claude] as the next turn right away, while Up moves them into the input box and Ctrl+C then interrupts the turn
    /// [Claude] and leaves them there (Claude Code 2.1.339 on 2026-12-08).
    /// [Claude] The typist empties the input box before the next message.
    fn interrupt(&self, drop_queued: bool) {
        let mut s = self.shared.lock().unwrap();
        s.typist.cancel();
        if drop_queued {
            s.key(UP);
            // [Claude] Press Ctrl+C separately, because the TUI takes keys that arrive together as part of a paste.
            let shared = self.shared.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(typist::ENTER_INTERVAL_MS));
                shared.lock().unwrap().key(typist::CLEAR_INPUT);
            });
        } else {
            s.key("\x1b");
        }
        s.typist.interrupted();
    }

    /// [Claude] Ends the session: /exit, then kills it if it is still there after 5 s.
    fn close(&self) {
        if !self.alive() {
            return;
        }
        let mut s = self.shared.lock().unwrap();
        s.closing = true;
        s.typist.cancel();
        // [Claude] Press Enter separately, because the TUI takes an Enter that arrives with the text as a pasted
        // [Claude] newline.
        s.key("/exit");
        drop(s);
        let shared = self.shared.clone();
        let mut killer = self.killer.lock().unwrap().clone_killer();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            shared.lock().unwrap().key("\r");
            thread::sleep(Duration::from_millis(4700));
            if !shared.lock().unwrap().exited {
                let _ = killer.kill();
            }
        });
    }
}

/// [Claude] Returns the factory of real sessions, which run `claude` (found once) in a pseudo-terminal.
/// [Claude] A session that can't start reports its exit at once, so that only its job fails.
pub fn pty_session_factory(home: &Path) -> SessionFactory {
    let claude = find_claude(home);
    Box::new(move |o, events| {
        let report = SessionEvents { serial: events.serial, tx: events.tx.clone() };
        match PtySession::start(o, events, &claude) {
            Ok(session) => Box::new(session),
            Err(e) => {
                report.send(SessionEvent::Exit(None, format!("[Voice Control MCP] {e}")));
                Box::new(DeadSession)
            }
        }
    })
}

/// [Claude] Represents a session whose process could not start; its exit was already reported.
struct DeadSession;

impl SessionHandle for DeadSession {
    fn alive(&self) -> bool {
        false
    }
    fn screen_tail(&self) -> String {
        String::new()
    }
    fn type_text(&self, _: &str) {}
    fn interrupt(&self, _: bool) {}
    fn close(&self) {}
}

/// [Claude] Returns environment variables given as pairs as a map, for tests.
#[cfg(test)]
pub fn env_map(env: &[(String, String)]) -> std::collections::HashMap<String, String> {
    env.iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn options() -> SessionOptions {
        SessionOptions {
            job_id: "j1".into(),
            name: "j1: x".into(),
            remote_control: false,
            cwd: PathBuf::from("/"),
            add_dir: None,
            session_id: "abc".into(),
            resume: false,
            prompt: "do\nit".into(),
            events_file: PathBuf::from("/s/it's.jsonl"),
            screen_file: PathBuf::from("/s/j1.log"),
            start_timeout_ms: START_TIMEOUT_MS,
            permission_hook: HookCommand::Shell("hook".into()),
            home_guard: None,
            permissions: None,
            append_system_prompt: "sys".into(),
            permission_mode: None,
            skip_permissions: false,
        }
    }

    fn settings_of(args: &[String]) -> Value {
        let i = args.iter().position(|a| a == "--settings").unwrap();
        serde_json::from_str(&args[i + 1]).unwrap()
    }

    #[test]
    fn claude_args_explicit_permission_mode_remote_control_hooks_new_vs_resume() {
        let base = options();
        let a = claude_args(&base, false, None);
        assert_eq!(a[..4], ["--name", "j1: x", "--permission-mode", "auto"]);
        let remote = SessionOptions { remote_control: true, ..options() };
        assert_eq!(claude_args(&remote, false, None)[..2], ["--remote-control", "j1: x"]);
        let skipping = claude_args(&SessionOptions { skip_permissions: true, ..options() }, false, None);
        assert_eq!(skipping[..3], ["--name", "j1: x", "--dangerously-skip-permissions"]);
        assert!(!skipping.contains(&"--permission-mode".to_string()));
        // [Claude] The warning of --dangerously-skip-permissions would wait for an answer in the terminal.
        assert_eq!(settings_of(&skipping)["skipDangerousModePermissionPrompt"], json!(true));
        assert_eq!(settings_of(&a).get("skipDangerousModePermissionPrompt"), None);
        assert_eq!(a[a.len() - 4..], ["--session-id", "abc", "--", "do it"]);
        let settings = settings_of(&a);
        assert_eq!(settings["hooks"]["PermissionRequest"][0]["hooks"][0]["command"], "hook");
        assert_eq!(settings["hooks"]["SessionStart"], settings["hooks"]["Stop"]);
        assert_eq!(settings["hooks"]["StopFailure"], settings["hooks"]["Stop"]);
        assert_eq!(settings["hooks"]["Stop"][0]["hooks"][0]["command"], r#"cat >> '/s/it'\''s.jsonl'; echo >> '/s/it'\''s.jsonl'"#);
        assert_eq!(settings.get("permissions"), None);
        assert_eq!(settings["hooks"]["PreToolUse"], json!([{ "matcher": "*", "hooks": settings["hooks"]["Stop"][0]["hooks"] }]));
        let rules = PermissionRules { allow: vec!["Read".into()], ask: vec![], deny: vec![] };
        let d = claude_args(
            &SessionOptions { add_dir: Some(PathBuf::from("/home/m")), permissions: Some(rules), ..options() },
            false,
            None,
        );
        // [Claude] Since Claude Code 2.1.326, --add-dir asks in the terminal.
        assert!(!d.contains(&"--add-dir".to_string()));
        assert_eq!(d[d.len() - 4..], ["--session-id", "abc", "--", "do it"]);
        assert_eq!(
            settings_of(&d)["permissions"],
            json!({ "allow": ["Read"], "ask": [], "deny": [], "additionalDirectories": ["/home/m"] })
        );
        let r = claude_args(&SessionOptions { resume: true, ..options() }, false, None);
        assert_eq!(r[r.len() - 4..], ["--resume", "abc", "--", "do it"]);
    }

    #[test]
    fn the_home_guard_is_a_pre_tool_use_hook_for_the_tools_that_change_files() {
        let guard = HookCommand::Exec { command: "vcm".into(), args: vec!["home-guard".into(), "/home/m".into(), "j1".into()] };
        let o = SessionOptions { home_guard: Some(guard), ..options() };
        let linux = claude_settings(&o, false);
        assert_eq!(linux["hooks"]["PreToolUse"][1]["matcher"], "Write|Edit|MultiEdit|NotebookEdit|Bash");
        assert_eq!(linux["hooks"]["PreToolUse"][1]["hooks"][0], json!({ "type": "command", "command": "vcm", "args": ["home-guard", "/home/m", "j1"], "timeout": 60 }));
        let windows = claude_settings(&o, true);
        assert_eq!(windows["hooks"]["PreToolUse"][1]["matcher"], "Write|Edit|MultiEdit|NotebookEdit|Bash|PowerShell");
        assert_eq!(windows["hooks"]["Stop"][0]["hooks"][0]["args"][0], "append-event");
    }

    #[test]
    fn the_environment_of_a_job() {
        let base = vec![
            ("CLAUDECODE".to_string(), "1".to_string()),
            ("CLAUDE_CODE_ENTRYPOINT".into(), "cli".into()),
            ("CLAUDE_CONFIG_DIR".into(), "/c".into()),
            ("TERM".into(), "dumb".into()),
            ("Path".into(), r"C:\Windows".into()),
        ];
        let env = env_map(&with_path_first(job_env(base), Path::new(r"C:\vcm\bin"), ';'));
        assert_eq!(env.get("CLAUDECODE"), None);
        assert_eq!(env.get("CLAUDE_CODE_ENTRYPOINT"), None);
        assert_eq!(env["CLAUDE_CONFIG_DIR"], "/c");
        assert_eq!(env["TERM"], "xterm-256color");
        assert_eq!(env["Path"], r"C:\vcm\bin;C:\Windows");
        assert_eq!(env.get("PATH"), None);
    }

    #[test]
    fn terminal_text() {
        assert_eq!(flat_text("\x1b]0;title\x07Do you \x1b[1mtrust\x1b[0m this\r\n folder?"), "Doyoutrustthisfolder?");
        assert_eq!(screen_text("a\r\n\r\nb\x1b[2K"), "a\nb");
    }

    #[test]
    fn hook_events() {
        let e = HookEvent::parse(r#"{"hook_event_name":"Stop","last_assistant_message":"hi","n":3}"#).unwrap();
        assert_eq!(e.name, "Stop");
        assert_eq!(e.text("last_assistant_message"), "hi");
        assert_eq!(e.text("n"), "3");
        assert_eq!(e.text("missing"), "");
        assert_eq!(HookEvent::parse("[1]"), None);
        assert_eq!(HookEvent::parse(r#"{"hook_event_name":3}"#), None);
    }
}
