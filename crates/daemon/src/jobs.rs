//! Jobs: one Claude Code session each, one working at a time. Starting a job closes the previous
//! job's live session; continuing a job types into its live session, or resumes it (--resume) when its
//! process is gone.
//! [Claude] Only the latest job is kept: starting a job deletes every other job, because voice Claude speaks only of
//! [Claude] the current work of a machine, never of jobs.
//! [Claude] The runner does nothing by itself: the daemon calls it for requests, for what the sessions report
//! [Claude] (on_session_event) and for the passing of time (on_timer), always with the runner locked, so that only one
//! [Claude] of these runs at a time.

use crate::errors::{Result, VoiceControlError};
use crate::files::base_name;
use crate::folders::{Workplace, prepare_workplace, resolve_folder, trust_folder};
use crate::identity::identity;
use crate::notify::{Notice, Notifier};
use crate::now_ms;
use crate::session::{
    HookCommand, HookEvent, START_TIMEOUT_MS, SessionEvent, SessionEvents, SessionFactory, SessionHandle,
    SessionOptions,
};
use crate::store::{Chat, Job, PermissionAsk, ProgressStep, QuestionHandling, Status, Store};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::mpsc::{Receiver, Sender, channel};
use voice_control_shared::{capital, js};

/// [Claude] Represents the answer to a permission question, as the PermissionRequest hook hands it to Claude Code.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "behavior", rename_all = "lowercase")]
pub enum Decision {
    Allow,
    Deny { message: String },
}

/// [Claude] Represents a permission question that waits for its answer: the answer arrives on `decision`, and `token`
/// [Claude] names the question when its hook goes away (cancel_permission).
pub struct PermissionWait {
    pub token: u64,
    pub decision: Receiver<Decision>,
}

/// [Claude] Returns the command of a hook for the job with the given id.
pub type HookCommandOf = Box<dyn Fn(&str) -> HookCommand + Send>;
/// [Claude] Returns whether Claude Code saved a transcript for the given session id.
pub type TranscriptCheck = Box<dyn Fn(&str) -> bool + Send>;

pub struct RunnerOptions {
    pub store: Store,
    pub factory: SessionFactory,
    pub home: PathBuf,
    pub events_dir: PathBuf,
    /// [Claude] Where the terminal output of each job is kept, one file per job (`<id>.log`).
    pub screens_dir: PathBuf,
    /// [Claude] Where a job that names no folder runs (default ~/jobs).
    pub jobs_dir: Option<PathBuf>,
    /// [Claude] The configuration file of Claude Code, in which the folder of each job is marked as trusted before
    /// [Claude] Claude Code starts there; none leaves the trust of folders alone, as the tests need.
    pub claude_config: Option<PathBuf>,
    /// [Claude] Where the sessions report what they do; the daemon hands each report to on_session_event.
    pub session_events: Sender<(u64, SessionEvent)>,
    /// [Claude] The command that the PermissionRequest hook of a job runs.
    pub permission_hook: HookCommandOf,
    /// Whether Claude Code saved a transcript for a session id (only then can it be resumed).
    pub has_transcript: Option<TranscriptCheck>,
    /// Keep a warm session: while no job is busy, one Claude Code session is started in advance for the
    /// [Claude] next job, in the folder of the latest job (the jobs folder before the first job), because the next job
    /// [Claude] most often works where the latest one did.
    /// [Claude] A job in that folder skips the start-up of Claude Code (about 5 s on a slow machine). Started only when idle, after warm_delay_ms, so it never competes with a running job.
    pub warm: bool,
    pub warm_delay_ms: u64,
    /// [Claude] Sends a push notification to the user: a job finished, failed, needs the user, or looks stuck.
    pub notify: Option<Notifier>,
    /// [Claude] How long a working job may go without activity before it looks stuck.
    pub stuck_after_ms: u64,
    /// [Claude] How often working jobs are checked for being stuck.
    pub stuck_check_ms: u64,
    /// [Claude] Checks the version of Claude Code if a check is due, and returns a notice for the user when the version
    /// [Claude] has changed; it is called right before each message is given to Claude Code.
    pub claude_version_check: Option<ClaudeVersionCheck>,
}

/// [Claude] Returns a notice for the user when the version of Claude Code has changed (see
/// [Claude] RunnerOptions::claude_version_check).
pub type ClaudeVersionCheck = Box<dyn FnMut() -> Option<String> + Send>;

impl RunnerOptions {
    /// [Claude] Returns the options with the defaults, for a runner whose sessions come from `factory`.
    pub fn new(
        store: Store,
        factory: SessionFactory,
        home: PathBuf,
        state_dir: &Path,
        events: Sender<(u64, SessionEvent)>,
    ) -> Self {
        RunnerOptions {
            store,
            factory,
            home,
            events_dir: state_dir.join("events"),
            screens_dir: state_dir.join("screens"),
            jobs_dir: None,
            claude_config: None,
            session_events: events,
            permission_hook: Box::new(|id| HookCommand::Shell(format!("hook {id}"))),
            has_transcript: None,
            warm: false,
            warm_delay_ms: 15_000,
            notify: None,
            stuck_after_ms: STUCK_AFTER_MS,
            stuck_check_ms: STUCK_CHECK_MS,
            claude_version_check: None,
        }
    }
}

/// [Claude] How long a working job may go without activity before the user is told that it looks stuck.
pub const STUCK_AFTER_MS: u64 = 10 * 60_000;
pub const STUCK_CHECK_MS: u64 = 60_000;
/// [Claude] The longest progress note kept, because voice Claude reads it aloud.
pub const PROGRESS_NOTE_MAX_LENGTH: usize = 200;
/// [Claude] How many voice-control-progress notes of a turn are kept; older ones are dropped, so the job file stays
/// [Claude] small.
pub const NOTES_KEPT: usize = 20;
/// [Claude] The longest command passed to voice Claude in a step, so that a long script does not swamp the status.
pub const COMMAND_STEP_MAX_LENGTH: usize = 1000;
/// [Claude] How long the warm session waits after an unused exit, and after one that could not start.
const WARM_BACKOFF_MS: u64 = 60_000;
const WARM_PAUSE_MS: u64 = 10 * 60_000;

/// [Claude] The types of Notification hook events that Voice Control MCP understands; any other type fails the turn.
/// [Claude] Prompts for permission reach Voice Control MCP through the PermissionRequest hook, and idle_prompt is
/// [Claude] handled in on_event; the rest report things that need nothing from Voice Control MCP.
const KNOWN_NOTIFICATIONS: [&str; 5] = [
    "permission_prompt",
    "idle_prompt",
    "auth_success",
    "agent_completed",
    "push_notification",
];

/// [Claude] Returns what Claude Code hears when the user answers no.
fn no() -> String {
    format!("{} said no.", capital(identity().user()))
}

fn one_line(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).map(js::one_line).unwrap_or_default()
}

/// [Claude] Returns a step for voice Claude derived from a tool call (a PreToolUse hook event), or nothing for a tool
/// [Claude] not worth mentioning.
/// [Claude] The command line of Bash is replaced by the one-line description that Claude Code writes for a command.
/// [Claude] When Claude Code writes no description, the command is passed with an instruction right next to it, because
/// [Claude] a command read aloud is gibberish, while voice Claude can turn it into a short summary.
pub fn auto_step_from(tool: &str, input: Option<&Value>) -> Option<String> {
    let field = |k: &str| input.and_then(|i| i.get(k)).filter(|v| !v.is_null());
    let command = one_line(field("command"));
    if tool == "Bash" && one_line(field("description")).is_empty() && !command.is_empty() {
        return Some(format!(
            "a command with no description (do not read the command aloud; say in a few plain words what it does, \
             such as \"pushing the commits\" or \"committing the README\", or if you cannot, say \"running\" and the \
             name of its program, such as \"running git\"): {}",
            js::take_chars(&command, COMMAND_STEP_MAX_LENGTH)
        ));
    }
    plain_step_from(tool, &field).map(|s| js::take_chars(&s, PROGRESS_NOTE_MAX_LENGTH))
}

/// [Claude] Returns a step that names only a file name, never a path, because it is read aloud.
fn plain_step_from<'a>(tool: &str, field: &dyn Fn(&str) -> Option<&'a Value>) -> Option<String> {
    let text = |k: &str| one_line(field(k));
    let file = |v: Option<&Value>| base_name(&one_line(v));
    let truthy = |k: &str| field(k).is_some_and(|v| v.as_str().is_none_or(|s| !s.is_empty()));
    match tool {
        "Bash" => Some(
            Some(text("description"))
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| "running a program".into()),
        ),
        "Read" => truthy("file_path").then(|| format!("reading {}", file(field("file_path")))),
        "Write" => truthy("file_path").then(|| format!("writing {}", file(field("file_path")))),
        "Edit" | "MultiEdit" | "NotebookEdit" => (truthy("file_path") || truthy("notebook_path"))
            .then(|| format!("editing {}", file(field("file_path").or(field("notebook_path"))))),
        "Grep" | "Glob" => Some("searching the files".into()),
        "WebFetch" => Some("reading a web page".into()),
        "WebSearch" => Some("searching the web".into()),
        "Task" | "Agent" => {
            let d = text("description");
            Some(if d.is_empty() {
                "handing part of the work to a helper".into()
            } else {
                format!("a helper: {d}")
            })
        }
        "TodoWrite" => {
            // [Claude] Use the item in progress, because Claude Code marks exactly one item of its to-do list in
            // [Claude] progress and gives it a present-tense form ("Writing the tests") meant for showing while it works.
            let todos = field("todos").and_then(Value::as_array)?;
            let current = todos
                .iter()
                .find(|t| t.get("status").and_then(Value::as_str) == Some("in_progress"))?;
            let active = one_line(current.get("activeForm"));
            let content = one_line(current.get("content"));
            [active, content].into_iter().find(|s| !s.is_empty())
        }
        _ => None,
    }
}

/// [Claude] Returns the name of the Claude Code session of a job, as the Claude Code session list shows it.
pub fn session_name(job: &Job) -> String {
    js::take_chars(&format!("{}: {}", job.id, job.title), 60)
}

/// [Claude] Returns the title of a push notification about a job: the name of the machine, because one chat can have
/// [Claude] work on several machines, and the name of the chat that the job belongs to, or the name of the session of
/// [Claude] the job when it belongs to no chat.
fn notice_title(job: &Job) -> String {
    let name = match &job.chat {
        Some(chat) => chat.name.clone(),
        None => session_name(job),
    };
    format!("{} - {name}", identity().machine_subject)
}

/// [Claude] Returns the latest step of a job, of either kind, if the current turn has one.
pub fn latest_step(job: &Job) -> Option<ProgressStep> {
    let note = job.notes.as_ref().and_then(|n| n.last());
    match (note, &job.auto_step) {
        (Some(note), Some(auto)) => Some(if note.n > auto.n { note.clone() } else { auto.clone() }),
        (note, auto) => note.cloned().or_else(|| auto.clone()),
    }
}

/// [Claude] Returns whether Claude Code saved a transcript of the session `session_id` under `projects_dir`
/// [Claude] (~/.claude/projects).
pub fn has_transcript(session_id: &str, projects_dir: &Path) -> bool {
    let Ok(dirs) = std::fs::read_dir(projects_dir) else {
        return false;
    };
    dirs.flatten()
        .any(|d| d.path().join(format!("{session_id}.jsonl")).exists())
}

/// [Claude] Returns what the user hears for a permission question: the action and its full target.
pub fn summarize(tool: &str, input: Option<&Value>) -> String {
    let field = |k: &str| {
        input
            .and_then(|i| i.get(k))
            .filter(|v| !js::text(Some(v)).is_empty() && !v.is_null())
    };
    let s = |v: &Value| {
        static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
        js::take_chars(&WS.replace_all(&js::text(Some(v)), " "), 300)
    };
    if tool == "Bash"
        && let Some(c) = field("command")
    {
        return format!("run the command: {}", s(c));
    }
    if tool == "Write"
        && let Some(f) = field("file_path")
    {
        return format!("create or overwrite {}", s(f));
    }
    if matches!(tool, "Edit" | "MultiEdit" | "NotebookEdit")
        && let Some(f) = field("file_path").or(field("notebook_path"))
    {
        return format!("edit {}", s(f));
    }
    if tool == "WebFetch"
        && let Some(u) = field("url")
    {
        return format!("fetch {}", s(u));
    }
    let json = input.map_or("undefined".to_string(), Value::to_string);
    format!("use {tool}: {}", s(&Value::String(json)))
}

/// The last non-empty line of a reply, when it starts with QUESTION: (the convention the job is told).
pub fn question_in(reply: &str) -> Option<String> {
    static QUESTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\W*QUESTION:[\s*_]*(.+)$").unwrap());
    let last = reply.trim().split('\n').rfind(|l| !l.trim().is_empty()).unwrap_or("");
    QUESTION.captures(last).map(|c| c[1].trim().to_string())
}

/// [Claude] Tells whether a progress note seems to ask the user for something: it ends with a question mark, says
/// [Claude] "please", or addresses the user by name ("Alex, ...").
pub fn looks_like_request(note: &str) -> bool {
    static ENDS_ASKING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\?\W*$").unwrap());
    static PLEASE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bplease\b").unwrap());
    let name = regex::escape(identity().user())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(r"\s+");
    let addressed = Regex::new(&format!(r"(?i)^\W*{name}\s*[,:!]")).expect("an escaped name");
    ENDS_ASKING.is_match(note) || PLEASE.is_match(note) || addressed.is_match(note)
}

/// [Claude] Returns the id of the background task that a tool call started (PostToolUse), if it started one: a command
/// [Claude] run in the background, or a subagent run in the background.
pub fn background_task_started(e: &HookEvent) -> Option<String> {
    if e.name != "PostToolUse" {
        return None;
    }
    let r = e.get("tool_response")?.as_object()?;
    if let Some(id) = r.get("backgroundTaskId").and_then(Value::as_str) {
        return Some(id.to_string());
    }
    if r.get("isAsync") == Some(&Value::Bool(true)) {
        return r.get("agentId").and_then(Value::as_str).map(str::to_string);
    }
    None
}

/// [Claude] Returns the id of the background task that ended, if the event reports one.
/// [Claude] Claude Code reports a task that ends by itself with a prompt of its own, a task-notification; a task stopped
/// [Claude] with TaskStop (KillShell before) gets no task-notification (checked with Claude Code 2.1.328),
/// [Claude] so the call of TaskStop is taken as its end.
/// [Claude] Claude Code reports a subagent run in the background that ends with a prompt of its own that hands back the
/// [Claude] report of the subagent, an agent-message, and puts its task-notification into the result of a tool call,
/// [Claude] which no hook event shows (Claude Code 2.1.332).
pub fn background_task_ended(e: &HookEvent) -> Option<String> {
    static TASK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*<task-notification>[\s\S]*?<task-id>([^<]+)</task-id>").unwrap());
    static AGENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s*<agent-message from="([^"]+)">"#).unwrap());
    if e.name == "UserPromptSubmit" {
        let prompt = e.text("prompt");
        let captures = TASK.captures(&prompt).or_else(|| AGENT.captures(&prompt))?;
        return Some(captures[1].trim().to_string());
    }
    let tool = e.text("tool_name");
    if e.name != "PostToolUse" || (tool != "TaskStop" && tool != "KillShell") {
        return None;
    }
    let input = e.get("tool_input")?;
    let id = input
        .get("task_id")
        .filter(|v| !v.is_null())
        .or(input.get("shell_id"))?;
    id.as_str().map(str::to_string)
}

/// [Claude] Returns the messages of `queued` that the turn ending with `last_assistant_message` has not answered,
/// [Claude] judging by `transcript`, the transcript of the session (JSON Lines).
/// [Claude] Claude Code hands a queued message to the running turn after a tool call, which writes a queued_command
/// [Claude] attachment into the transcript, or runs it as a turn of its own after the running turn ends, which writes a
/// [Claude] user entry after the last reply of that turn; no hook event tells the two apart (Claude Code 2.1.339).
/// [Claude] So a message counts as answered when the transcript takes it in before the last reply of the turn, after
/// [Claude] the enqueue entry of the message, which keeps an earlier prompt with the same words from counting.
pub fn unanswered_queued(transcript: &str, last_assistant_message: &str, queued: &[String]) -> Vec<String> {
    // [Claude] Skip a line that is cut off, because Claude Code may be writing it right now.
    let entries: Vec<Value> = transcript
        .split('\n')
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let kind = |e: &Value| e.get("type").and_then(Value::as_str).unwrap_or("").to_string();
    let text_of = |c: Option<&Value>| -> String {
        match c {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(blocks)) => blocks
                .iter()
                .map(|b| {
                    if b.get("type").and_then(Value::as_str) == Some("text") {
                        js::text(b.get("text"))
                    } else {
                        String::new()
                    }
                })
                .collect(),
            _ => String::new(),
        }
    };
    let content_of = |e: &Value| text_of(e.get("message").and_then(|m| m.get("content")));
    let replies: Vec<usize> = (0..entries.len())
        .filter(|i| kind(&entries[*i]) == "assistant")
        .collect();
    let last = last_assistant_message.trim();
    let end = replies
        .iter()
        .rev()
        .find(|i| content_of(&entries[**i]).trim() == last)
        .or(replies.last())
        .copied()
        .unwrap_or(entries.len());
    queued
        .iter()
        .filter(|text| {
            let enqueued = (0..end).rev().find(|i| {
                let e = &entries[*i];
                kind(e) == "queue-operation"
                    && e.get("operation").and_then(Value::as_str) == Some("enqueue")
                    && e.get("content").and_then(Value::as_str) == Some(text.as_str())
            });
            let from = enqueued.map_or(0, |i| i + 1);
            !entries[from.min(end)..end].iter().any(|e| {
                let attachment = e.get("attachment");
                if kind(e) == "attachment"
                    && attachment.and_then(|a| a.get("type")).and_then(Value::as_str) == Some("queued_command")
                {
                    js::text(attachment.and_then(|a| a.get("prompt"))).contains(text.as_str())
                } else {
                    kind(e) == "user" && content_of(e).contains(text.as_str())
                }
            })
        })
        .cloned()
        .collect()
}

/// [Claude] Returns what the user hears when Claude Code ends a turn with an API error (a StopFailure hook event).
pub fn failure_reason(e: &HookEvent) -> String {
    static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
    let parts: Vec<String> = ["error_details", "last_assistant_message"]
        .iter()
        .map(|k| WS.replace_all(&e.text(k), " ").trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let details = js::take_chars(&parts.join(" "), 300);
    let said = if details.is_empty() {
        String::new()
    } else {
        format!(" It said: {details}")
    };
    let name = &identity().machine_name;
    match e.str("error") {
        Some("authentication_failed" | "oauth_org_not_allowed") => format!(
            "Claude Code on {name} is not logged in. Run claude in a terminal on {name} and sign in with /login, then send \
             the message again.{said}"
        ),
        Some("rate_limit") => {
            format!("Claude Code hit its usage limit. Send the message again when the limit resets.{said}")
        }
        Some("overloaded" | "server_error") => {
            format!("The Claude service had an error. Send the message again in a while.{said}")
        }
        _ => {
            let error = e
                .get("error")
                .map_or("unknown error".to_string(), |v| js::text(Some(v)));
            format!("Claude Code couldn't run the turn ({error}). Send the message again.{said}")
        }
    }
}

/// [Claude] Returns the file of the instructions that every job gives Claude Code.
/// [Claude] The file is read anew for every session, so that editing it and pulling it changes the instructions
/// [Claude] without a rebuild.
pub fn system_prompt_file() -> PathBuf {
    crate::paths::repo_root().join("system-prompt.txt")
}

/// [Claude] Returns the instructions that every job gives Claude Code: the text of `file`, with its lines joined by
/// [Claude] spaces.
/// [Claude] The lines are joined because the text goes to Claude Code on its command line.
pub fn system_prompt(file: &Path) -> Result<String> {
    let text = std::fs::read_to_string(file).map_err(|e| {
        VoiceControlError::new(format!(
            "Voice Control MCP could not read its instructions for Claude Code in {}: {e}",
            file.display()
        ))
    })?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" "))
}

fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// [Claude] Copies the place where a job runs into the job.
fn apply_workplace(job: &mut Job, place: &Workplace) {
    job.cwd = path_text(&place.cwd);
    job.repo = place.repo.as_deref().map(path_text);
    job.branch = place.branch.clone();
    job.start_commit = place.start_commit.clone();
}

struct Live {
    job_id: String,
    serial: u64,
    handle: Box<dyn SessionHandle>,
}

struct Warm {
    job: Job,
    serial: u64,
    handle: Box<dyn SessionHandle>,
    system_prompt: String,
}

pub struct JobRunner {
    o: RunnerOptions,
    live: Option<Live>,
    warm: Option<Warm>,
    /// [Claude] The permission questions waiting for an answer: job id → the token of the question and where its answer
    /// [Claude] goes.
    pending: HashMap<String, (u64, Sender<Decision>)>,
    next_token: u64,
    next_serial: u64,
    /// [Claude] The job of each session, by the serial of the session.
    session_jobs: HashMap<u64, String>,
    notices: Vec<String>,
    warm_due: Option<u64>,
    warm_paused_until: u64,
    next_stuck_check: u64,
    /// [Claude] Job id → the activity_at it was reported stuck for.
    stuck_alerted: HashMap<String, u64>,
    /// [Claude] The ids of jobs whose current turn Claude Code has taken (UserPromptSubmit).
    submitted: HashSet<String>,
    /// [Claude] Whether a restart waits for no job to be busy (restart_when_idle); new work is held meanwhile.
    restart_pending: bool,
    on_restart: Option<Box<dyn FnOnce() + Send>>,
    /// [Claude] Job id → the name of the chat that took the machine over from the chat of the job (push_aside).
    /// [Claude] The record outlives the job, because new work of the chat that took over deletes the job, and the wait
    /// [Claude] of the chat of the job must still tell that the machine was taken over.
    pushed_aside: HashMap<String, String>,
}

impl JobRunner {
    pub fn new(o: RunnerOptions) -> JobRunner {
        let next_stuck_check = now_ms() + o.stuck_check_ms;
        let mut runner = JobRunner {
            o,
            live: None,
            warm: None,
            pending: HashMap::new(),
            next_token: 1,
            next_serial: 1,
            session_jobs: HashMap::new(),
            notices: vec![],
            warm_due: None,
            warm_paused_until: 0,
            next_stuck_check,
            stuck_alerted: HashMap::new(),
            submitted: HashSet::new(),
            restart_pending: false,
            on_restart: None,
            pushed_aside: HashMap::new(),
        };
        // A turn that was running when Voice Control MCP stopped can't be followed any more.
        // [Claude] Fail it through update, so that the user is told, because every failed job must reach the user.
        let busy: Vec<String> = runner
            .o
            .store
            .all()
            .iter()
            .filter(|j| j.status.is_busy())
            .map(|j| j.id.clone())
            .collect();
        for id in busy {
            runner.update(&id, |j| {
                j.status = Status::Failed;
                j.permission = None;
                j.error =
                    Some("Voice Control MCP restarted during this turn. Send the message again to carry on.".into());
            });
        }
        // [Claude] Free the machine from a question asked before the restart, because a machine that restarted counts as
        // [Claude] free unless its work resumes (a held job, below).
        // [Claude] The status stays, so that the chat of the job can still answer the question.
        let asking: Vec<String> = runner
            .o
            .store
            .all()
            .iter()
            .filter(|j| j.status == Status::Question)
            .map(|j| j.id.clone())
            .collect();
        for id in asking {
            runner.o.store.update(&id, |j| j.asked_before_restart = true);
        }
        if let Some(latest) = runner.o.store.all().first().map(|j| j.id.clone()) {
            runner.forget_all_but(&latest);
        }
        let held: Vec<String> = runner
            .o
            .store
            .all()
            .iter()
            .filter(|j| j.status == Status::Held)
            .map(|j| j.id.clone())
            .collect();
        for id in held {
            runner.run_held(&id);
        }
        runner.schedule_warm();
        runner
    }

    fn job(&self, id: &str) -> Option<Job> {
        self.o.store.get(id).cloned()
    }

    /// [Claude] Applies a change to a job, restarts Voice Control MCP if a restart waits for it to become idle, and
    /// [Claude] tells the user about a change of status that matters: a job finished, failed, or waits for an answer.
    fn update(&mut self, id: &str, change: impl FnOnce(&mut Job)) {
        let Some(before) = self.o.store.get(id).map(|j| j.status) else {
            return;
        };
        self.o.store.update(id, |j| {
            change(j);
            if j.status != before {
                j.outcome_heard = false;
                j.asked_before_restart = false;
                j.question_handling = None;
            }
        });
        self.restart_if_idle();
        let Some(job) = self.job(id) else { return };
        let Some(notify) = &self.o.notify else { return };
        if job.status == before {
            return;
        }
        let title = notice_title(&job);
        let reply = job.last_reply.as_deref().unwrap_or("").trim().to_string();
        let notice = match job.status {
            Status::Done => Notice::new(
                title,
                if reply.is_empty() {
                    "Finished.".to_string()
                } else {
                    format!("Finished. {reply}")
                },
                3,
            ),
            Status::Question => Notice::new(
                title,
                format!("Asks you something: {}", question_in(&reply).unwrap_or(reply)),
                4,
            ),
            Status::Permission => {
                let what = job.permission.as_ref().map_or("do something", |p| p.summary.as_str());
                Notice::new(title, format!("Needs a yes or no: it wants to {what}."), 4)
            }
            Status::Failed => Notice::new(
                title,
                match &job.error {
                    Some(error) => format!("Failed: {error}"),
                    None => "Failed.".to_string(),
                },
                4,
            ),
            _ => return,
        };
        notify(notice);
    }

    /// [Claude] Tells the user once about a working job that has shown no activity for stuck_after_ms, and never stops
    /// [Claude] it, so that the user decides.
    /// [Claude] A job that becomes active again and then goes quiet again is reported again.
    pub fn check_stuck(&mut self, now: u64) {
        let Some(notify) = &self.o.notify else { return };
        for job in self.o.store.all() {
            if job.status != Status::Working {
                continue;
            }
            let since = job.activity_at.unwrap_or(job.updated_at);
            if now.saturating_sub(since) < self.o.stuck_after_ms || self.stuck_alerted.get(&job.id) == Some(&since) {
                continue;
            }
            self.stuck_alerted.insert(job.id.clone(), since);
            let note = latest_step(job).map_or(String::new(), |s| format!(" Latest step: {}", s.note));
            notify(Notice::new(
                notice_title(job),
                format!("Looks stuck: no activity for {} minutes.{note}", (now - since) / 60_000),
                4,
            ));
        }
    }

    /// [Claude] Handles the passing of time: starts the warm session when it is due, and checks for stuck jobs.
    pub fn on_timer(&mut self, now: u64) {
        if self.warm_due.is_some_and(|due| now >= due) {
            self.warm_due = None;
            self.ensure_warm();
        }
        if now >= self.next_stuck_check {
            self.next_stuck_check = now + self.o.stuck_check_ms;
            self.check_stuck(now);
        }
    }

    /// The home folder jobs are relative to.
    pub fn home(&self) -> &Path {
        &self.o.home
    }

    pub fn list(&self) -> Vec<Job> {
        self.o.store.all().into_iter().cloned().collect()
    }

    pub fn get(&self, id: &str) -> Result<Job> {
        self.job(id)
            .ok_or_else(|| VoiceControlError::with_status(format!("There is no job {id}."), 404))
    }

    /// The job that is working or waiting for a yes or no, if any.
    pub fn busy(&self) -> Option<Job> {
        self.o.store.all().into_iter().find(|j| j.status.is_busy()).cloned()
    }

    /// [Claude] Returns the job that is held until Voice Control MCP has restarted, if any.
    pub fn held(&self) -> Option<Job> {
        self.o
            .store
            .all()
            .into_iter()
            .find(|j| j.status == Status::Held)
            .cloned()
    }

    fn refuse_if_busy(&self) -> Result<()> {
        let Some(b) = self.busy().or_else(|| self.held()) else {
            return Ok(());
        };
        let what = match b.status {
            Status::Permission => format!(
                "waiting for a yes or no (it wants to {})",
                b.permission.as_ref().map_or("undefined", |p| p.summary.as_str())
            ),
            Status::Held => format!("holding \"{}\" until Voice Control MCP has restarted", b.title),
            _ => format!("still busy with: {}", b.title),
        };
        Err(VoiceControlError::with_status(
            format!(
                "{} is {what}. It does one thing at a time: wait for it, or stop it first.",
                identity().machine_subject
            ),
            409,
        ))
    }

    fn has_transcript(&self, session_id: &str) -> bool {
        match &self.o.has_transcript {
            Some(f) => f(session_id),
            None => has_transcript(session_id, &crate::paths::home().join(".claude/projects")),
        }
    }

    /// [Claude] Runs a job held by an earlier daemon while its restart was pending.
    /// [Claude] A held job that has had turns resumes its session, provided Claude Code saved a transcript of it.
    fn run_held(&mut self, id: &str) {
        let Some(job) = self.job(id) else { return };
        let message = job.held_message.clone().unwrap_or_default();
        self.o.store.update(id, |j| j.held_message = None);
        let resume = job.turns > 0 && self.has_transcript(&job.session_id);
        if let Err(e) = self.spawn(id, &message, resume) {
            self.update(id, |j| {
                j.status = Status::Failed;
                j.error = Some(format!(
                    "Voice Control MCP could not start the held job after its restart: {}",
                    e.message
                ));
            });
        }
    }

    pub fn start(&mut self, message: &str, folder: Option<&str>, outside_home: bool) -> Result<Job> {
        let message = message.trim();
        if message.is_empty() {
            return Err(VoiceControlError::new("The message is empty."));
        }
        self.refuse_if_busy()?;
        let folder = resolve_folder(folder, &self.o.home, &self.jobs_dir(), outside_home)?;
        // [Claude] Take the id only if the job starts.
        let id = self.o.store.next_id();
        let place = prepare_workplace(&folder);
        let title = js::take_chars(&message.split_whitespace().take(8).collect::<Vec<_>>().join(" "), 60);
        // [Claude] Hold the new job instead of running it while a restart is pending, because the daemon exits within
        // [Claude] seconds and would cut off a turn started now.
        // [Claude] The next daemon runs the held job.
        let warm = if self.restart_pending {
            None
        } else {
            self.take_warm(&folder, &id)
        };
        if let Some(warm) = warm {
            // [Claude] The warm session was started for exactly this: the next id, in this folder.
            let now = now_ms();
            let mut job = warm.job;
            apply_workplace(&mut job, &place);
            job.title = title;
            job.status = Status::Working;
            job.created_at = now;
            job.updated_at = now;
            // [Claude] Rename the warm session, because it started before the message was known, under a name that
            // [Claude] says only that it is ready for the next job.
            warm.handle.type_command(&format!("/rename {}", session_name(&job)));
            self.o.store.add(job);
            self.forget_all_but(&id);
            if let Some(live) = &self.live
                && live.handle.alive()
            {
                live.handle.close();
            }
            self.check_claude_version();
            warm.handle.type_text(message);
            self.live = Some(Live {
                job_id: id.clone(),
                serial: warm.serial,
                handle: warm.handle,
            });
            self.mark_working(&id);
            return self.get(&id);
        }
        let held = self.restart_pending;
        let now = now_ms();
        let status = if held { Status::Held } else { Status::Working };
        let mut job = Job::new(
            id.clone(),
            title,
            path_text(&folder),
            String::new(),
            uuid::Uuid::new_v4().to_string(),
            status,
            now,
        );
        apply_workplace(&mut job, &place);
        if held {
            job.held_message = Some(message.to_string());
        }
        self.o.store.add(job);
        self.forget_all_but(&id);
        if !held && let Err(e) = self.spawn(&id, message, false) {
            // [Claude] Fail the stored job, because otherwise it would look as working while nothing runs it.
            self.update(&id, |j| {
                j.status = Status::Failed;
                j.error = Some(e.message.clone());
            });
            return Err(e);
        }
        self.get(&id)
    }

    /// [Claude] Returns the current job: the only one kept, unless no job has started yet.
    pub fn current(&self) -> Option<Job> {
        self.o.store.all().first().map(|j| (*j).clone())
    }

    /// [Claude] Records that voice Claude has been told the outcome of the job `id` while the job had `status`, and
    /// [Claude] returns whether this was the first time, so that a caller that must tell an outcome only once can claim
    /// [Claude] it.
    /// [Claude] Nothing is recorded if the status has changed since, because then the outcome told is no longer the
    /// [Claude] outcome of the job.
    pub fn outcome_heard(&mut self, id: &str, status: Status) -> bool {
        let first = self.job(id).is_some_and(|j| j.status == status && !j.outcome_heard);
        if first {
            self.o.store.update(id, |j| j.outcome_heard = true);
        }
        first
    }

    /// [Claude] Makes the job `id` belong to `chat`, under the name that the chat has now.
    pub fn set_chat(&mut self, id: &str, chat: &Chat) {
        if self.job(id).is_some_and(|j| j.chat.as_ref() != Some(chat)) {
            self.o.store.update(id, |j| j.chat = Some(chat.clone()));
        }
    }

    /// [Claude] Records what the chat of the job `id` did with the question that the job waits on (see
    /// [Claude] QuestionHandling).
    pub fn handle_question(&mut self, id: &str, handling: QuestionHandling) {
        self.o.store.update(id, |j| j.question_handling = Some(handling));
    }

    /// [Claude] Records that the chat named `by` took the machine over from the chat of the job `id`, which keeps the
    /// [Claude] job: the job no longer holds the machine, and the chat of the job is told that the machine was taken
    /// [Claude] over instead of hearing of it again.
    pub fn push_aside(&mut self, id: &str, by: &str) {
        self.pushed_aside.insert(id.to_string(), by.to_string());
    }

    /// [Claude] Returns the name of the chat that took the machine over from the chat of the job `id` (push_aside), or
    /// [Claude] nothing when no chat did since the job last went on.
    pub fn pushed_aside_by(&self, id: &str) -> Option<String> {
        self.pushed_aside.get(id).cloned()
    }

    /// [Claude] Deletes every job except the one with id `keep`, with its events, settings and screen files.
    /// [Claude] A file still open in a session that is exiting may refuse deletion on Windows; it is left behind then.
    fn forget_all_but(&mut self, keep: &str) {
        for old in self.o.store.keep_only(keep) {
            self.stuck_alerted.remove(&old.id);
            self.submitted.remove(&old.id);
            let files = [
                self.o.events_dir.join(format!("{}.jsonl", old.id)),
                self.o.events_dir.join(format!("{}.settings.json", old.id)),
                self.o.screens_dir.join(format!("{}.log", old.id)),
            ];
            for file in files {
                // [Claude] Leave a file that can't be removed, because a leftover file harms nothing.
                let _ = std::fs::remove_file(file);
            }
        }
    }

    /// [Claude] Sends a message to a job: queued in its live session while a turn runs (`queued` true), like a message
    /// [Claude] typed into a working Claude Code, or else run as a new turn.
    /// [Claude] A job that waits for a yes or no refuses it, because the typed text would land in the permission dialog.
    pub fn send(&mut self, id: &str, message: &str) -> Result<(Job, bool)> {
        let job = self.get(id)?;
        let message = message.trim();
        if message.is_empty() {
            return Err(VoiceControlError::new("The message is empty."));
        }
        self.pushed_aside.remove(id);
        let live_here = self.live.as_ref().is_some_and(|l| l.job_id == id && l.handle.alive());
        if job.status == Status::Working && !self.restart_pending && live_here {
            let text = message.replace("\r\n", " ").replace('\n', " ");
            self.check_claude_version();
            self.live.as_ref().expect("checked above").handle.type_text(&text);
            self.update(id, |j| {
                j.queued.get_or_insert_with(Vec::new).push(text);
                j.activity_at = Some(now_ms());
            });
            return Ok((self.get(id)?, true));
        }
        self.refuse_if_busy()?;
        if self.restart_pending {
            self.update(id, |j| {
                j.status = Status::Held;
                j.held_message = Some(message.to_string());
            });
        } else if live_here {
            self.check_claude_version();
            self.live.as_ref().expect("checked above").handle.type_text(message);
            self.mark_working(id);
        } else {
            let saved = self.has_transcript(&job.session_id);
            self.spawn(id, message, saved)?;
        }
        Ok((self.get(id)?, false))
    }

    pub fn answer(&mut self, yes: bool, id: Option<&str>) -> Result<Job> {
        let job = match id {
            Some(id) => Some(self.get(id)?),
            None => self
                .o
                .store
                .all()
                .into_iter()
                .find(|j| j.status == Status::Permission)
                .cloned(),
        };
        let waiting = job.as_ref().and_then(|j| self.pending.remove(&j.id));
        let (Some(job), Some((_, waiting))) = (job, waiting) else {
            let why = match id {
                Some(id) => format!("Job {id} isn't waiting for a yes or no."),
                None => "No job is waiting for a yes or no.".to_string(),
            };
            return Err(VoiceControlError::with_status(why, 409));
        };
        self.update(&job.id, |j| {
            j.status = Status::Working;
            j.permission = None;
        });
        let _ = waiting.send(if yes {
            Decision::Allow
        } else {
            Decision::Deny { message: no() }
        });
        self.get(&job.id)
    }

    pub fn stop(&mut self, id: Option<&str>) -> Result<Job> {
        let job = match id {
            Some(id) => Some(self.get(id)?),
            None => self.busy().or_else(|| self.held()),
        };
        if let Some(job) = job.as_ref().filter(|j| j.status == Status::Held) {
            self.update(&job.id, |j| {
                j.status = Status::Stopped;
                j.held_message = None;
                j.last_reply = Some("Stopped on request.".into());
            });
            return self.get(&job.id);
        }
        let Some(job) = job.filter(|j| j.status.is_busy()) else {
            let why = match id {
                Some(id) => format!("Job {id} isn't running."),
                None => "No job is running.".to_string(),
            };
            return Err(VoiceControlError::with_status(why, 409));
        };
        // [Claude] Forget the background tasks of the job, because a message that continues the job resumes the same
        // [Claude] session, and its turn would otherwise wait again for a task whose end Voice Control MCP missed.
        // [Claude] Drop the queued messages too, because the user stopped the work they belong to.
        let drop_queued = job.queued.as_ref().is_some_and(|q| !q.is_empty());
        self.update(&job.id, |j| {
            j.status = Status::Stopped;
            j.permission = None;
            j.background = None;
            j.queued = None;
            j.last_reply = Some("Stopped on request.".into());
        });
        // A permission question it was waiting on is answered no, so its hook doesn't hang on.
        if let Some((_, waiting)) = self.pending.remove(&job.id) {
            let _ = waiting.send(Decision::Deny {
                message: format!("{} stopped this job.", capital(identity().user())),
            });
        }
        if let Some(live) = self.live.as_ref().filter(|l| l.job_id == job.id) {
            live.handle.interrupt(drop_queued);
        }
        self.get(&job.id)
    }

    /// [Claude] Records, as a progress note of a job, a permission question that the PermissionRequest hook of the job
    /// [Claude] answered yes by itself, so that the user hears of it.
    pub fn permission_answered_yes(&mut self, job_id: &str, hook: &Value) -> Result<Job> {
        let job = self.get(job_id)?;
        let tool = hook.get("tool_name").and_then(Value::as_str).unwrap_or("a tool");
        let summary = summarize(tool, hook.get("tool_input"));
        let note = format!(
            "A permission prompt popped up asking for permission to {summary}, and it was automatically answered yes."
        );
        let now = now_ms();
        let n = job.last_step.unwrap_or(0) + 1;
        let step = ProgressStep {
            n,
            note,
            at: now,
            auto: false,
        };
        self.update(job_id, |j| {
            let notes = j.notes.get_or_insert_with(Vec::new);
            notes.push(step);
            let excess = notes.len().saturating_sub(NOTES_KEPT);
            notes.drain(..excess);
            j.last_step = Some(n);
            j.activity_at = Some(now);
        });
        self.get(job_id)
    }

    /// [Claude] Asks the user a permission question for a job; the decision arrives when the user answers through
    /// [Claude] Voice Control MCP.
    /// [Claude] The PermissionRequest hook of a job answers yes by itself (see permission_answered_yes), so only the
    /// [Claude] tests ask.
    pub fn request_permission(&mut self, job_id: &str, hook: &Value) -> Result<PermissionWait> {
        let job = self.get(job_id)?;
        let tool = hook
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or("a tool")
            .to_string();
        if let Some((_, older)) = self.pending.remove(job_id) {
            let _ = older.send(Decision::Deny {
                message: "Replaced by a newer request.".into(),
            });
        }
        let (tx, rx) = channel();
        let token = self.next_token;
        self.next_token += 1;
        self.pending.insert(job_id.to_string(), (token, tx));
        let input = hook.get("tool_input").cloned().unwrap_or(Value::Null);
        let summary = summarize(&tool, hook.get("tool_input"));
        let now = now_ms();
        self.update(job_id, |j| {
            j.status = Status::Permission;
            j.asks = Some(job.asks.unwrap_or(0) + 1);
            j.permission = Some(PermissionAsk {
                tool,
                summary,
                input,
                asked_at: now,
            });
            j.activity_at = Some(now);
        });
        Ok(PermissionWait { token, decision: rx })
    }

    /// [Claude] Drops a permission question whose hook went away (answered on the phone or at the terminal, or the
    /// [Claude] turn was interrupted).
    pub fn cancel_permission(&mut self, job_id: &str, token: u64) {
        // [Claude] Ignore a question that was already answered here.
        if self.pending.get(job_id).is_none_or(|(t, _)| *t != token) {
            return;
        }
        self.pending.remove(job_id);
        if self.job(job_id).is_some_and(|j| j.status == Status::Permission) {
            self.update(job_id, |j| {
                j.status = Status::Working;
                j.permission = None;
            });
        }
    }

    /// [Claude] Calls `restart` as soon as no job is working or waiting for a yes or no, and holds new jobs and
    /// [Claude] messages from now on, so that a restart that applies an update never cuts off a turn.
    /// [Claude] A held job is kept in the store with status `held`, and the next daemon runs it.
    pub fn restart_when_idle(&mut self, restart: Box<dyn FnOnce() + Send>) {
        self.restart_pending = true;
        self.on_restart = Some(restart);
        self.warm_due = None;
        self.restart_if_idle();
    }

    fn restart_if_idle(&mut self) {
        if self.on_restart.is_none() || self.busy().is_some() {
            return;
        }
        // [Claude] Take the callback, but leave new work refused, so that the restart happens once.
        if let Some(restart) = self.on_restart.take() {
            restart();
        }
    }

    /// [Claude] Checks the version of Claude Code, if a check is due, and keeps a notice for the user when it has changed.
    fn check_claude_version(&mut self) {
        if let Some(notice) = self.o.claude_version_check.as_mut().and_then(|check| check()) {
            self.add_notice(notice);
        }
    }

    /// [Claude] Keeps something to tell the user once, at the start of the next call (e.g. Claude Code was updated).
    pub fn add_notice(&mut self, text: String) {
        if !self.notices.contains(&text) {
            self.notices.push(text);
        }
    }

    /// The pending notices, cleared once taken.
    pub fn take_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notices)
    }

    /// End the live and warm sessions (the daemon is shutting down).
    pub fn shutdown(&mut self) {
        self.warm_due = None;
        if let Some(live) = &self.live {
            live.handle.close();
        }
        if let Some(warm) = self.warm.take() {
            warm.handle.close();
        }
    }

    /// [Claude] Returns the id of the next job if a warm session is ready for it (for status and tests).
    pub fn warm_for(&self) -> Option<String> {
        self.warm
            .as_ref()
            .filter(|w| w.handle.alive())
            .map(|w| w.job.id.clone())
    }

    /// [Claude] Returns the jobs folder: the folder of a job that names no folder.
    pub fn jobs_dir(&self) -> PathBuf {
        self.o.jobs_dir.clone().unwrap_or_else(|| self.o.home.join("jobs"))
    }

    /// [Claude] Marks the folder where `job` runs as trusted in the configuration of Claude Code, if there is one.
    fn trust(&self, job: &Job) -> Result<()> {
        match &self.o.claude_config {
            Some(config) => trust_folder(config, Path::new(&job.cwd)),
            None => Ok(()),
        }
    }

    fn take_warm(&mut self, folder: &Path, id: &str) -> Option<Warm> {
        let w = self.warm.as_ref()?;
        if !w.handle.alive() || w.job.id != id || folder != Path::new(&w.job.folder) {
            return None;
        }
        // [Claude] Close a warm session whose instructions are no longer those of the file, because the file may have
        // [Claude] changed since the warm session started.
        if system_prompt(&system_prompt_file()).ok().as_ref() != Some(&w.system_prompt) {
            if let Some(stale) = self.warm.take() {
                stale.handle.close();
            }
            return None;
        }
        self.warm.take()
    }

    /// [Claude] Returns the folder of the warm session: the folder of the latest job, or the jobs folder when there is no
    /// [Claude] job yet or the folder of the latest job can't hold a job any more.
    /// [Claude] The folder of the latest job is checked again, because the folder may be gone, and a job stored by an
    /// [Claude] earlier version may have run in the home folder.
    fn warm_folder(&self) -> Option<PathBuf> {
        let latest = self
            .current()
            .and_then(|job| resolve_folder(Some(&job.folder), &self.o.home, &self.jobs_dir(), true).ok());
        latest.or_else(|| resolve_folder(None, &self.o.home, &self.jobs_dir(), false).ok())
    }

    /// Start (or refresh) the warm session after a quiet moment, if warm sessions are on and nothing is busy.
    fn schedule_warm(&mut self) {
        if self.o.warm {
            self.warm_due = Some(now_ms() + self.o.warm_delay_ms);
        }
    }

    fn ensure_warm(&mut self) {
        if !self.o.warm || self.restart_pending || now_ms() < self.warm_paused_until || self.busy().is_some() {
            return;
        }
        let id = self.o.store.next_id();
        if self.warm.as_ref().is_some_and(|w| w.handle.alive() && w.job.id == id) {
            return;
        }
        if let Some(old) = self.warm.take() {
            old.handle.close();
        }
        let Some(folder) = self.warm_folder() else { return };
        let place = prepare_workplace(&folder);
        let mut job = Job::new(
            id.clone(),
            String::new(),
            path_text(&folder),
            String::new(),
            uuid::Uuid::new_v4().to_string(),
            Status::Done,
            now_ms(),
        );
        apply_workplace(&mut job, &place);
        // [Claude] Start no warm session when the folder can't be trusted or the instructions can't be had; the next job
        // [Claude] reports why.
        if self.trust(&job).is_err() {
            return;
        }
        let Ok(system_prompt) = system_prompt(&system_prompt_file()) else {
            return;
        };
        let (serial, handle) = self.launch(
            &job,
            "",
            false,
            &format!("{id}: ready for the next job"),
            &system_prompt,
        );
        self.warm = Some(Warm {
            job,
            serial,
            handle,
            system_prompt,
        });
    }

    /// [Claude] Returns the job of the session `serial` if Voice Control MCP follows it: the job is still kept, and the
    /// [Claude] session is not a warm session that no job has taken yet.
    fn adopted(&self, serial: u64) -> Option<Job> {
        if self.warm.as_ref().is_some_and(|w| w.serial == serial) {
            return None;
        }
        let id = self.session_jobs.get(&serial)?;
        self.job(id)
    }

    fn mark_working(&mut self, id: &str) {
        self.submitted.remove(id);
        self.update(id, |j| {
            j.status = Status::Working;
            j.turns += 1;
            j.error = None;
            j.permission = None;
            j.notes = None;
            j.auto_step = None;
            j.replies = None;
            j.queued = None;
            j.activity_at = Some(now_ms());
        });
    }

    /// [Claude] Records a progress note from a running job (the voice-control-progress command).
    pub fn progress(&mut self, id: &str, note: &str) -> Result<Job> {
        let job = self.get(id)?;
        let text = js::one_line(note);
        if text.is_empty() {
            return Err(VoiceControlError::new("The progress note is empty."));
        }
        // [Claude] Refuse a note that asks the user for something, because only an outcome such as a question reaches
        // [Claude] the user by itself (as a push notification and as a progress update), never a progress note, so a
        // [Claude] request made in a note leaves the job waiting unnoticed.
        // [Claude] The error tells the job how to ask instead.
        if looks_like_request(&text) {
            let u = identity().user();
            return Err(VoiceControlError::new(format!(
                "This progress note seems to ask {u} for something, but progress notes are never answered and nobody is \
                 told about them. To ask {u} for a decision, information or an action, end your turn with a last line \
                 that starts with \"QUESTION:\". If the note asks nothing, reword it as a plain statement of what you are \
                 doing."
            )));
        }
        if !job.status.is_busy() {
            return Err(VoiceControlError::with_status(
                format!("Job {id} isn't running, so it can't report progress."),
                409,
            ));
        }
        let now = now_ms();
        let n = job.last_step.unwrap_or(0) + 1;
        let step = ProgressStep {
            n,
            note: js::take_chars(&text, PROGRESS_NOTE_MAX_LENGTH),
            at: now,
            auto: false,
        };
        self.update(id, |j| {
            let notes = j.notes.get_or_insert_with(Vec::new);
            notes.push(step);
            let excess = notes.len().saturating_sub(NOTES_KEPT);
            notes.drain(..excess);
            j.last_step = Some(n);
            j.activity_at = Some(now);
        });
        self.get(id)
    }

    /// [Claude] Records a step derived from a tool call of a running job.
    /// [Claude] A step that repeats the latest automatic step (e.g. several edits of the same file) is not recorded
    /// [Claude] again, so that voice Claude does not hear it twice.
    fn auto_progress(&mut self, job: &Job, tool: &str, input: Option<&Value>) {
        if !job.status.is_busy() {
            return;
        }
        let Some(note) = auto_step_from(tool, input) else {
            return;
        };
        if job.auto_step.as_ref().is_some_and(|s| s.note == note) {
            return;
        }
        self.add_auto_step(&job.id, note);
    }

    fn add_auto_step(&mut self, id: &str, note: String) {
        let Some(job) = self.job(id) else { return };
        let n = job.last_step.unwrap_or(0) + 1;
        self.update(id, |j| {
            j.auto_step = Some(ProgressStep {
                n,
                note,
                at: now_ms(),
                auto: true,
            });
            j.last_step = Some(n);
        });
    }

    fn spawn(&mut self, id: &str, prompt: &str, resume: bool) -> Result<()> {
        let job = self.get(id)?;
        self.trust(&job)?;
        let system_prompt = system_prompt(&system_prompt_file())?;
        if let Some(live) = &self.live
            && live.handle.alive()
        {
            live.handle.close();
        }
        self.check_claude_version();
        let (serial, handle) = self.launch(&job, prompt, resume, &session_name(&job), &system_prompt);
        self.live = Some(Live {
            job_id: id.to_string(),
            serial,
            handle,
        });
        self.mark_working(id);
        Ok(())
    }

    /// Start a Claude Code session for a job (or for a warm session's draft job, not yet in the store).
    fn launch(
        &mut self,
        job: &Job,
        prompt: &str,
        resume: bool,
        name: &str,
        system_prompt: &str,
    ) -> (u64, Box<dyn SessionHandle>) {
        let serial = self.next_serial;
        self.next_serial += 1;
        self.session_jobs.insert(serial, job.id.clone());
        let config = &identity().config;
        let options = SessionOptions {
            job_id: job.id.clone(),
            name: name.to_string(),
            remote_control: config.remote_control,
            cwd: PathBuf::from(&job.cwd),
            session_id: job.session_id.clone(),
            resume,
            prompt: prompt.to_string(),
            events_file: self.o.events_dir.join(format!("{}.jsonl", job.id)),
            screen_file: self.o.screens_dir.join(format!("{}.log", job.id)),
            start_timeout_ms: START_TIMEOUT_MS,
            permission_hook: (self.o.permission_hook)(&job.id),
            append_system_prompt: system_prompt.to_string(),
        };
        let events = SessionEvents {
            serial,
            tx: self.o.session_events.clone(),
        };
        let handle = (self.o.factory)(options, events);
        (serial, handle)
    }

    /// [Claude] Handles what the session `serial` reports.
    pub fn on_session_event(&mut self, serial: u64, event: SessionEvent) {
        let adopted = self.adopted(serial);
        match event {
            SessionEvent::Event(e) => {
                if let Some(job) = adopted {
                    self.on_event(&job.id, &e, serial);
                }
            }
            SessionEvent::Unreadable(line) => {
                if let Some(job) = adopted {
                    self.not_understood(
                        &job.id,
                        &format!("an unreadable event: {}", js::take_chars(&line, 300)),
                        serial,
                    );
                }
            }
            SessionEvent::TrustPrompt => {
                match adopted {
                    Some(job) => {
                        let error = format!(
                            "Claude Code asks whether to trust {}. Open claude there once and accept, then send again.",
                            job.cwd
                        );
                        self.update(&job.id, |j| {
                            j.status = Status::Failed;
                            j.error = Some(error);
                        });
                    }
                    // [Claude] Don't retry soon, because a warm session can't start there.
                    None => self.warm_paused_until = now_ms() + WARM_PAUSE_MS,
                }
                self.close_session(serial);
            }
            SessionEvent::NoStart(screen_tail) => {
                match adopted {
                    Some(job) => {
                        if job.status.is_busy() {
                            let file = self.o.screens_dir.join(format!("{}.log", job.id));
                            let error = format!(
                                "Claude Code didn't start within {} s, probably because it asks something in its terminal. Its screen is in {}. Last screen: {}",
                                START_TIMEOUT_MS / 1000,
                                file.display(),
                                js::last_chars(screen_tail.trim(), 600)
                            );
                            self.update(&job.id, |j| {
                                j.status = Status::Failed;
                                j.permission = None;
                                j.error = Some(error);
                            });
                        }
                    }
                    // [Claude] Don't retry soon, because a warm session can't start.
                    None => self.warm_paused_until = now_ms() + WARM_PAUSE_MS,
                }
                // [Claude] Close the session, because nobody can answer the question in its terminal; the next message
                // [Claude] for the job starts it again.
                self.close_session(serial);
            }
            SessionEvent::Undelivered(why) => {
                if let Some(job) = adopted.filter(|j| j.status.is_busy()) {
                    self.update(&job.id, |j| {
                        j.status = Status::Failed;
                        j.permission = None;
                        j.error = Some(format!("{why} Send the message again."));
                    });
                }
                // [Claude] Close the session, because the message may still sit in its input box, or Claude Code is
                // [Claude] working on a different one; the next message for the job then resumes it in a new session.
                self.close_session(serial);
            }
            SessionEvent::Exit(code, tail) => self.on_exit(serial, adopted, code, &tail),
        }
    }

    fn on_exit(&mut self, serial: u64, adopted: Option<Job>, code: Option<i32>, tail: &str) {
        let was_live = self.live.as_ref().is_some_and(|l| l.serial == serial);
        if was_live {
            self.live = None;
        }
        if self.warm.as_ref().is_some_and(|w| w.serial == serial) {
            self.warm = None;
            // [Claude] Back off, because the warm session exited unused.
            self.warm_paused_until = self.warm_paused_until.max(now_ms() + WARM_BACKOFF_MS);
        }
        self.session_jobs.remove(&serial);
        if let Some(job) = adopted {
            // [Claude] Forget the background tasks and the queued messages of the session, because they end with it.
            if job.background.is_some() || job.queued.is_some() {
                self.update(&job.id, |j| {
                    j.background = None;
                    j.queued = None;
                });
            }
            // [Claude] Fail the turn only when the live session exits, because the turn of a job that was continued in
            // [Claude] a new session runs there, while its old session may still be exiting.
            if was_live && job.status.is_busy() {
                let code = code.map_or("null".to_string(), |c| c.to_string());
                let error = format!(
                    "Claude Code exited (code {code}) during the turn. Last screen: {}",
                    js::last_chars(tail.trim(), 300)
                );
                self.update(&job.id, |j| {
                    j.status = Status::Failed;
                    j.permission = None;
                    j.error = Some(error);
                });
            }
        }
        self.schedule_warm();
    }

    /// [Claude] Returns the session `serial` if it is the live or the warm session.
    fn handle(&self, serial: u64) -> Option<&dyn SessionHandle> {
        if let Some(live) = self.live.as_ref().filter(|l| l.serial == serial) {
            return Some(live.handle.as_ref());
        }
        self.warm
            .as_ref()
            .filter(|w| w.serial == serial)
            .map(|w| w.handle.as_ref())
    }

    fn close_session(&self, serial: u64) {
        if let Some(handle) = self.handle(serial) {
            handle.close();
        }
    }

    fn on_event(&mut self, id: &str, e: &HookEvent, serial: u64) {
        let Some(job) = self.job(id) else { return };
        if job.status.is_busy() {
            self.update(id, |j| j.activity_at = Some(now_ms()));
        }
        if let Some(started) = background_task_started(e) {
            self.update(id, |j| j.background.get_or_insert_with(Vec::new).push(started));
        }
        let ended = background_task_ended(e);
        if let Some(ended) = &ended
            && self
                .job(id)
                .is_some_and(|j| j.background.as_ref().is_some_and(|b| b.contains(ended)))
        {
            self.update(id, |j| {
                let left: Vec<String> = j
                    .background
                    .take()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|b| b != ended)
                    .collect();
                j.background = (!left.is_empty()).then_some(left);
            });
        }
        let Some(job) = self.job(id) else { return };
        match e.name.as_str() {
            // [Claude] Also when the user types on the phone or at claude.ai/code.
            "UserPromptSubmit" => {
                // [Claude] Ignore the report of a background task that ends while the job is not working (stopped or
                // [Claude] failed), because Claude Code submits that report as a prompt of its own and answers it in a
                // [Claude] turn that nobody asked for.
                // [Claude] While the job is working, the report belongs to the turn, which waits for its background
                // [Claude] tasks.
                if ended.is_some() && !job.status.is_busy() {
                    return;
                }
                if job.status != Status::Working {
                    self.mark_working(id);
                }
                self.submitted.insert(id.to_string());
            }
            "StopFailure" => {
                if job.status.is_busy() {
                    self.fail(id, failure_reason(e), serial);
                }
            }
            "Notification" => {
                let kind = e.text("notification_type");
                if e.get("notification_type").is_none() || !KNOWN_NOTIFICATIONS.contains(&kind.as_str()) {
                    let shown = if e.get("notification_type").is_none() {
                        "(none)".to_string()
                    } else {
                        kind
                    };
                    let message = js::take_chars(&e.text("message"), 300);
                    self.not_understood(id, &format!("a notification of type {shown}: {message}"), serial);
                    return;
                }
                // [Claude] Fail a turn that went idle without Stop or StopFailure, because nothing else would end it.
                // [Claude] Claude Code sends idle_prompt after the prompt has waited for input for a minute, so it
                // [Claude] arrives during a turn only if the turn ended unreported; a turn not yet taken (no
                // [Claude] UserPromptSubmit) is left to the typist.
                // [Claude] A turn that waits for its background tasks sits idle at the prompt by design.
                let waiting_for_tasks = job.background.as_ref().is_some_and(|b| !b.is_empty());
                if kind != "idle_prompt"
                    || job.status != Status::Working
                    || !self.submitted.contains(id)
                    || waiting_for_tasks
                {
                    return;
                }
                let screen = self.handle(serial).map(|h| h.screen_tail()).unwrap_or_default();
                let error = format!(
                    "Claude Code stopped working on the turn without finishing it. Send the message again. Last screen: {}",
                    js::last_chars(screen.trim(), 300)
                );
                self.fail(id, error, serial);
            }
            "PreToolUse" => self.auto_progress(&job, &e.text("tool_name"), e.get("tool_input")),
            "PostToolUse" | "SessionStart" => {}
            "Stop" => self.on_stop(&job, e),
            other => self.not_understood(id, &format!("a hook event named {other}"), serial),
        }
    }

    fn on_stop(&mut self, job: &Job, e: &HookEvent) {
        // [Claude] Ignore the end of a turn that Voice Control MCP did not take as one (a stopped or failed job, or the
        // [Claude] answer to the report of a background task that ended after the job stopped).
        if !job.status.is_busy() {
            return;
        }
        let id = job.id.as_str();
        let mut replies = job.replies.clone().unwrap_or_default();
        let reply = e.text("last_assistant_message").trim().to_string();
        if !reply.is_empty() {
            replies.push(reply);
        }
        // [Claude] Hold the reply back while background tasks run, because Claude Code answers the report of each task
        // [Claude] that ends with a turn of its own, and each of those turns ends with a Stop.
        // [Claude] Finishing at the first Stop would finish the job more than once, and the short answer about a server
        // [Claude] started in the background would replace the real reply.
        if job.background.as_ref().is_some_and(|b| !b.is_empty()) {
            self.update(id, |j| j.replies = Some(replies));
            self.add_auto_step(id, "waiting for its background tasks to end".into());
            return;
        }
        // [Claude] Hold the reply back while queued messages wait for a turn of their own, because Claude Code runs
        // [Claude] that turn right after this one, and no UserPromptSubmit announces it.
        let unanswered = self.unanswered(job, e);
        if !unanswered.is_empty() {
            self.update(id, |j| {
                j.replies = Some(replies);
                j.queued = Some(unanswered);
            });
            self.add_auto_step(id, "going on with the message sent while it worked".into());
            return;
        }
        // [Claude] Put the reply that asks a question last, because the question is read from the last line.
        let asking = replies
            .iter()
            .rposition(|r| question_in(r).is_some())
            .map(|i| replies[i].clone());
        let mut ordered: Vec<String> = replies.into_iter().filter(|r| Some(r) != asking.as_ref()).collect();
        let asked = asking.is_some();
        ordered.extend(asking);
        let reply = ordered.join("\n\n");
        let asks = job.asks.unwrap_or(0) + 1;
        self.update(id, |j| {
            j.status = if asked { Status::Question } else { Status::Done };
            j.last_reply = Some(reply);
            j.replies = None;
            j.queued = None;
            j.permission = None;
            if asked {
                j.asks = Some(asks);
            }
        });
        self.schedule_warm();
    }

    /// [Claude] Fails the turn of a job when its session sends a signal Voice Control MCP doesn't understand, because
    /// [Claude] Voice Control MCP can't tell whether the turn still runs; a job that isn't busy keeps its status, but
    /// [Claude] the user is told through a push notification and at the next call.
    fn not_understood(&mut self, id: &str, what: &str, serial: u64) {
        let error = format!(
            "Claude Code sent something Voice Control MCP doesn't understand: {what}. A Claude Code update may have changed \
             it. Send the message again."
        );
        if self.job(id).is_some_and(|j| j.status.is_busy()) {
            return self.fail(id, error, serial);
        }
        self.add_notice(error.clone());
        if let Some(notify) = &self.o.notify {
            let title = match self.job(id) {
                Some(job) => notice_title(&job),
                None => identity().machine_subject.clone(),
            };
            notify(Notice::new(title, error, 4));
        }
    }

    /// [Claude] Fails the turn of a job and closes its session.
    /// [Claude] The session is closed because the next message for the job then starts a new Claude Code process, which
    /// [Claude] reads the login again (the user may have signed in again meanwhile).
    fn fail(&mut self, id: &str, error: String, serial: u64) {
        self.submitted.remove(id);
        if let Some((_, waiting)) = self.pending.remove(id) {
            let _ = waiting.send(Decision::Deny {
                message: "The turn failed.".into(),
            });
        }
        self.update(id, |j| {
            j.status = Status::Failed;
            j.permission = None;
            j.queued = None;
            j.error = Some(error);
        });
        self.close_session(serial);
    }

    /// [Claude] Returns the queued messages of a job that the turn ending with `e` (a Stop hook event) has not answered.
    /// [Claude] A transcript that can't be read counts them all as answered, so that the job never waits for a turn
    /// [Claude] that may not come.
    fn unanswered(&self, job: &Job, e: &HookEvent) -> Vec<String> {
        let Some(queued) = job.queued.as_ref().filter(|q| !q.is_empty()) else {
            return vec![];
        };
        match std::fs::read_to_string(e.text("transcript_path")) {
            Ok(transcript) => unanswered_queued(&transcript, &e.text("last_assistant_message"), queued),
            Err(_) => vec![],
        }
    }
}

#[cfg(test)]
#[path = "jobs_tests.rs"]
mod tests;
