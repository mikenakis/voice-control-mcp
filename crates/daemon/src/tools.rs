//! [Claude] The actions of the MCP tools (voice_control_shared::protocol), run on the machine against the job runner.
//! [Claude] Every reply is a few short plain sentences, because voice Claude reads it aloud.
//! [Claude] Replies speak only of the machine and its current work, never of jobs: the runner keeps only the current
//! [Claude] job, so the machine alone says what is meant.

use crate::errors::{Result, VoiceControlError};
use crate::files::{relative, same_path};
use crate::folders::resolve_folder;
use crate::identity::identity;
use crate::jobs::{JobRunner, latest_step, question_in};
use crate::now_ms;
use crate::store::{Chat, Job, ProgressStep, QuestionHandling, Status};
use regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use voice_control_shared::js;
use voice_control_shared::protocol::{
    CONTINUES_PARAMETER, MAX_WAIT_SECONDS, OF_CHAT_PARAMETER, OPEN_QUESTION_ACTION, Outcome, TAKE_OUTCOME_ACTION,
    ToolResult, WAIT_ACTION, WAIT_SECONDS_PARAMETER, WAIT_TOOL,
};

/// [Claude] Returns a folder as the user hears it: "the jobs folder" for the jobs folder `jobs_dir`, a path under home
/// [Claude] starting with "~/", or the full path.
pub fn place(job: &Job, home: &Path, jobs_dir: &Path) -> String {
    let folder = PathBuf::from(&job.cwd);
    if same_path(&folder, jobs_dir) {
        return "the jobs folder".into();
    }
    match relative(home, &folder) {
        Some(rel) if !rel.is_empty() => format!("~/{rel}"),
        _ => folder.to_string_lossy().into_owned(),
    }
}

/// [Claude] Returns the reference of the question the job is waiting on, like "orion.kqfa", which `answer` must quote,
/// [Claude] or nothing when it waits on none.
/// [Claude] The part before the dot names the machine, so that the MCP server routes the answer there.
/// [Claude] The letters after it are derived from the session and the count of questions, so that each question gets
/// [Claude] its own reference, and nothing in it sounds like the name or number of a job.
pub fn question_ref(job: &Job) -> Option<String> {
    if job.status != Status::Permission && job.status != Status::Question {
        return None;
    }
    let digest = Sha256::digest(format!("{}:{}", job.session_id, job.asks.unwrap_or(0)).as_bytes());
    let letters: String = digest.iter().take(4).map(|b| char::from(b'a' + b % 26)).collect();
    Some(format!("{}.{letters}", identity().machine))
}

/// [Claude] Returns a length of time as voice Claude says it: "less than a minute", "3 minutes", "1 hour and 5
/// [Claude] minutes".
pub fn spoken_duration(ms: u64) -> String {
    let minutes = ms / 60_000;
    let count = |n: u64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    if minutes < 1 {
        return "less than a minute".into();
    }
    if minutes < 60 {
        return count(minutes, "minute");
    }
    let (hours, rest) = (minutes / 60, minutes % 60);
    if rest == 0 {
        count(hours, "hour")
    } else {
        format!("{} and {}", count(hours, "hour"), count(rest, "minute"))
    }
}

/// [Claude] "4", "step 4", 4 → 4; anything else → nothing.
pub fn step_number(raw: Option<&Value>) -> Option<u64> {
    static STEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:step\s*)?(\d+)$").unwrap());
    let text = js::text(raw);
    STEP.captures(text.trim()).and_then(|c| c[1].parse().ok())
}

/// [Claude] Returns the steps of a working job that voice Claude has not heard yet: every note after step `after`, and
/// [Claude] the latest automatic step if it is newer than those notes.
/// [Claude] An automatic step older than the latest note is left out, because a later note already says more.
/// [Claude] Without `after`, only the latest step.
pub fn new_steps(job: &Job, after: Option<u64>) -> Vec<ProgressStep> {
    let Some(after) = after else {
        return latest_step(job).into_iter().collect();
    };
    let mut steps: Vec<ProgressStep> = job.notes.iter().flatten().filter(|s| s.n > after).cloned().collect();
    let newest_note = steps.last().map_or(0, |s| s.n);
    if let Some(auto) = job.auto_step.as_ref().filter(|a| a.n > after && a.n > newest_note) {
        steps.push(auto.clone());
    }
    steps
}

/// [Claude] Returns a step as a spoken sentence: "reading jobs.ts" → "Reading jobs.ts."
fn sentence(note: &str) -> String {
    let bare = note.trim_end_matches(['.', '!', '?']);
    format!("{}.", voice_control_shared::capital(bare))
}

/// [Claude] Returns the steps voice Claude has not heard, as spoken sentences, or an empty string.
fn spoken_steps(job: &Job, after: Option<u64>) -> String {
    let steps = new_steps(job, after);
    if steps.is_empty() {
        return String::new();
    }
    let label = if steps.len() == 1 { "Latest step" } else { "New steps" };
    let sentences: Vec<String> = steps.iter().map(|s| sentence(&s.note)).collect();
    format!(" {label}: {}", sentences.join(" "))
}

/// [Claude] Returns the name of the latest step, like "(Heard up to step 7.)", which voice Claude passes back as
/// [Claude] `after`; empty while the job has no steps.
fn heard_marker(job: &Job) -> String {
    match job.last_step {
        Some(n) if n > 0 => format!(" (Heard up to step {n}.)"),
        _ => String::new(),
    }
}

/// [Claude] Returns the steps of a working job that voice Claude has not heard (after step `after`), and how long ago
/// [Claude] it last showed signs of life.
pub fn activity(job: &Job, now: u64, after: Option<u64>) -> String {
    let since = job.activity_at.unwrap_or(job.updated_at);
    format!(
        "{} Last activity {} ago.{}",
        spoken_steps(job, after),
        spoken_duration(now.saturating_sub(since)),
        heard_marker(job)
    )
}

fn ref_of(job: &Job) -> String {
    question_ref(job).unwrap_or_else(|| "undefined".into())
}

/// [Claude] Returns the current work of the machine, spoken; when working, only the steps after step `after` (default:
/// [Claude] only the latest step).
pub fn describe(job: &Job, now: u64, after: Option<u64>) -> String {
    let subject = &identity().machine_subject;
    match job.status {
        Status::Working => format!("{subject} is working on: {}.{}", job.title, activity(job, now, after)),
        Status::Permission => format!(
            "{subject} is waiting for a yes or no. It wants to {}. (Ref {}.)",
            job.permission.as_ref().map_or("do something", |p| p.summary.as_str()),
            ref_of(job)
        ),
        Status::Question => {
            let asked = describe_question(job);
            if job.question_handling == Some(QuestionHandling::Dropped) {
                format!(
                    "{subject} is free for new work, because this chat dropped its question, which can still be \
                     answered. {asked}"
                )
            } else {
                asked
            }
        }
        Status::Done => format!("{subject} finished. {}", job.last_reply.as_deref().unwrap_or(""))
            .trim()
            .to_string(),
        Status::Failed => format!("{subject} failed. {}", job.error.as_deref().unwrap_or(""))
            .trim()
            .to_string(),
        Status::Stopped => format!("{subject} was stopped."),
        Status::Held => format!(
            "{subject} holds this until Voice Control MCP has restarted to apply an update. It starts by itself as soon as \
             Voice Control MCP is back, in a few seconds."
        ),
    }
}

/// [Claude] Returns the question that `job` waits on, as voice Claude hears it, with its reference.
/// [Claude] The text above the question line is told too, because a job explains its question there, and the bare
/// [Claude] question would leave the user without it.
fn describe_question(job: &Job) -> String {
    let subject = &identity().machine_subject;
    let reply = job.last_reply.as_deref().unwrap_or("").trim();
    let Some(question) = question_in(reply) else {
        return format!("{subject} asked: {reply} (Ref {}.)", ref_of(job));
    };
    let explanation = reply[..reply.rfind('\n').map_or(0, |i| i + 1)].trim();
    let asked = format!("asked: {question} (Ref {}.)", ref_of(job));
    if explanation.is_empty() {
        format!("{subject} {asked}")
    } else {
        format!("{subject} wrote: {explanation}\n\nThen it {asked}")
    }
}

static YES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(yes|yeah|yep|yup|sure|ok(ay)?|allow|approve|go ahead|do it)\b").unwrap());
static NO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(no|nope|nah|deny|don'?t|do not|stop|cancel)\b").unwrap());

/// [Claude] Returns whether the status of a job is an outcome that voice Claude is told about: an end of the turn, a
/// [Claude] question, or a yes or no to give.
fn is_outcome(status: Status) -> bool {
    matches!(
        status,
        Status::Done | Status::Failed | Status::Stopped | Status::Question | Status::Permission
    )
}

/// [Claude] Returns the key that names the outcome that `job` has now (`Outcome::key`): the machine, the job, its
/// [Claude] status, and the counts of its turns and of its questions, so that each outcome of a piece of work gets its
/// [Claude] own key.
pub fn outcome_key(job: &Job) -> String {
    format!(
        "{}:{}:{:?}:{}:{}",
        identity().machine,
        job.id,
        job.status,
        job.turns,
        job.asks.unwrap_or(0)
    )
    .to_lowercase()
}

/// [Claude] Returns the beginning that the keys of all the outcomes of the job `id` have in common (see `outcome_key`).
pub fn outcome_key_prefix(id: &str) -> String {
    format!("{}:{id}:", identity().machine).to_lowercase()
}

/// [Claude] Returns `text` as the reply to a chat that is being told about `job`, and records that the chat has been
/// [Claude] told the outcome of `job`, if `job` has one.
/// [Claude] The reply names that outcome in `heard`, so that the MCP server does not tell it again as a progress update.
fn tell(runner: &Mutex<JobRunner>, job: &Job, text: String) -> ToolResult {
    let mut result = ToolResult::ok(text);
    if is_outcome(job.status) {
        runner.lock().unwrap().outcome_heard(&job.id, job.status);
        result.heard.push(outcome_key(job));
    }
    result
}

/// [Claude] Hands to the MCP server the outcome of the current work that no chat has been told yet, as the JSON text of
/// [Claude] an Outcome, and counts it as told; the text is empty when there is none.
/// [Claude] The MCP server keeps the outcome for the chat of the work, so the outcome is taken whichever chat asks.
/// [Claude] A stop is left out, because a stop happens only when a chat asks for it, and that chat hears it in the reply.
/// [Claude] Work of no chat is left out too, because no chat started it.
/// [Claude] The outcome is claimed under the same lock that finds it, so that a wait never tells it too.
fn take_outcome(runner: &Mutex<JobRunner>) -> ToolResult {
    let mut r = runner.lock().unwrap();
    let Some(job) = r.current() else {
        return ToolResult::ok("");
    };
    let Some(chat) = job.chat.clone() else {
        return ToolResult::ok("");
    };
    if job.status == Status::Stopped || !is_outcome(job.status) || !r.outcome_heard(&job.id, job.status) {
        return ToolResult::ok("");
    }
    let outcome = Outcome {
        chat_id: chat.id,
        key: outcome_key(&job),
        text: describe(&job, now_ms(), None),
    };
    ToolResult::ok(serde_json::to_string(&outcome).expect("an outcome always serializes"))
}

/// [Claude] Hands to the MCP server the question that the machine waits on for the chat named in OF_CHAT_PARAMETER, as
/// [Claude] the JSON text of an Outcome, when the chat has neither dropped it nor said that it asked the user about it;
/// [Claude] the text is empty otherwise.
/// [Claude] A question that no longer holds the machine (asked before a restart, or set aside by another chat) is left
/// [Claude] out, because the machine no longer waits for it, and so is a question that the request for work answers
/// [Claude] itself (CONTINUES_PARAMETER).
/// [Claude] The question is counted as told, because the MCP server refuses the request with it.
fn open_question(runner: &Mutex<JobRunner>, args: &Map<String, Value>) -> ToolResult {
    let of_chat = js::text(args.get(OF_CHAT_PARAMETER)).trim().to_lowercase();
    let mut r = runner.lock().unwrap();
    let Some(job) = r.current() else {
        return ToolResult::ok("");
    };
    let open = job.status == Status::Question
        && job.chat.as_ref().is_some_and(|c| c.id == of_chat)
        && holds_machine(&job)
        && job.question_handling.is_none()
        && r.pushed_aside_by(&job.id).is_none()
        && args.get(CONTINUES_PARAMETER) != Some(&Value::Bool(true));
    if !open {
        return ToolResult::ok("");
    }
    r.outcome_heard(&job.id, job.status);
    let outcome = Outcome {
        chat_id: of_chat,
        key: outcome_key(&job),
        text: describe_question(&job),
    };
    ToolResult::ok(serde_json::to_string(&outcome).expect("an outcome always serializes"))
}

/// [Claude] Is how long a wait holds back an outcome that voice Claude has already been told, or the lack of any work
/// [Claude] of its chat, before it answers with that.
/// [Claude] A call of `wait` may arrive just before the call of send_to_claude_code or answer that starts the next
/// [Claude] turn (on 2026-12-22, a wait arrived 60 ms before the send), and must then follow that turn instead.
/// [Claude] Michael approved one second on 2026-12-23.
pub const WAIT_GRACE: Duration = Duration::from_secs(1);

/// [Claude] Is how often a wait looks at the work it waits for.
const WAIT_LOOK: Duration = Duration::from_millis(100);

/// [Claude] Returns the job that a wait for `chat` follows from now on: the current job, if it belongs to the chat,
/// [Claude] or to no chat (which the chat then takes over, as get_status does).
/// [Claude] Until the grace is over (`grace_over`), a job whose outcome has already been told is not followed, because
/// [Claude] a message on its way may still start its next turn, or new work that replaces it (see WAIT_GRACE).
fn work_to_follow(runner: &Mutex<JobRunner>, chat: &Chat, grace_over: bool) -> Option<String> {
    let mut r = runner.lock().unwrap();
    let job = r.current()?;
    match &job.chat {
        Some(owner) if owner.id != chat.id => return None,
        Some(_) => {}
        None => r.set_chat(&job.id, chat),
    }
    let told = is_outcome(job.status) && job.outcome_heard;
    (grace_over || !told).then_some(job.id)
}

/// [Claude] Returns the reply of a wait that speaks of the end of the job `id` without telling its outcome, because
/// [Claude] its outcome has been handed over already.
/// [Claude] The reply names the job in `follows`, so that the MCP server tells instead the outcome that it kept for the
/// [Claude] chat, if another chat handed it over; otherwise the outcome has been told in this chat already.
fn told_already(id: &str) -> ToolResult {
    let mut result = ToolResult::ok(format!(
        "The work of this chat on {} has ended, and its outcome has already been told in this chat: don't tell it again.",
        identity().machine_name
    ));
    result.follows = Some(outcome_key_prefix(id));
    result
}

/// [Claude] Returns the reply of a wait whose work was set aside because the chat named `by` took the machine over.
fn set_aside(by: &str) -> ToolResult {
    ToolResult::ok(format!(
        "Another chat, \"{by}\", took {} over, so the work of this chat there was set aside.",
        identity().machine_name
    ))
}

/// [Claude] Looks at the job `id` that a wait follows, and returns the reply of the wait once the job has
/// [Claude] an outcome or is gone; nothing while it still works.
/// [Claude] The outcome is claimed under the same lock that finds it, so that it is told only once, by the wait or by
/// [Claude] whichever call takes it first.
fn look_at(runner: &Mutex<JobRunner>, id: &str) -> Option<ToolResult> {
    let mut r = runner.lock().unwrap();
    // [Claude] Speak of a job that is gone as of a job that has ended, or was set aside, because only new work deletes
    // [Claude] a job, and the call that starts new work first hands the outcome of the old job over to the MCP server.
    let Ok(job) = r.get(id) else {
        return Some(
            r.pushed_aside_by(id)
                .map_or_else(|| told_already(id), |by| set_aside(&by)),
        );
    };
    if let Some(by) = r.pushed_aside_by(id) {
        return Some(set_aside(&by));
    }
    if !is_outcome(job.status) {
        return None;
    }
    if !r.outcome_heard(&job.id, job.status) {
        return Some(told_already(id));
    }
    let mut result = ToolResult::ok(describe(&job, now_ms(), None));
    result.heard.push(outcome_key(&job));
    Some(result)
}

/// [Claude] Waits up to `seconds` until the work of `chat` on the machine finishes, fails, is stopped or asks
/// [Claude] something, and returns its outcome, or "Nothing yet".
/// [Claude] The wait follows the job that the chat has when the wait starts (after the grace, see WAIT_GRACE), so that
/// [Claude] new work of another chat, after that job ends, never keeps it waiting or makes it speak of that chat.
/// [Claude] The runner is locked only to look, so that the other calls go on meanwhile.
fn wait_for_work(runner: &Mutex<JobRunner>, chat: &Chat, seconds: u64) -> ToolResult {
    let start = Instant::now();
    let until = start + Duration::from_secs(seconds);
    let grace_until = (start + WAIT_GRACE).min(until);
    let mut followed: Option<String> = None;
    loop {
        let now = Instant::now();
        if followed.is_none() {
            followed = work_to_follow(runner, chat, now >= grace_until);
            if followed.is_none() && now >= grace_until {
                // [Claude] Name the machine in `follows`, so that the MCP server tells instead an outcome of this
                // [Claude] machine that it kept for the chat, if it has one.
                let mut result = ToolResult::ok(format!(
                    "There is nothing to wait for: {} has no work of this chat.",
                    identity().machine_name
                ));
                result.follows = Some(format!("{}:", identity().machine).to_lowercase());
                return result;
            }
        }
        if let Some(reply) = followed.as_deref().and_then(|id| look_at(runner, id)) {
            return reply;
        }
        if now >= until {
            return ToolResult::ok(format!(
                "Nothing yet: {} is still working. Call the tool {WAIT_TOOL} again to keep waiting.",
                identity().machine_name
            ));
        }
        std::thread::sleep(WAIT_LOOK);
    }
}

/// [Claude] Runs an action and returns what voice Claude hears; an error meant for the user is spoken, not thrown.
pub fn run_tool(runner: &Mutex<JobRunner>, name: &str, args: &Map<String, Value>) -> ToolResult {
    match run(runner, name, args) {
        Ok(result) => result,
        Err(e) => ToolResult::error(e.message),
    }
}

fn nothing_sent() -> String {
    format!("Nothing has been sent to {} yet.", identity().machine_name)
}

fn current(runner: &Mutex<JobRunner>) -> Result<Job> {
    runner
        .lock()
        .unwrap()
        .current()
        .ok_or_else(|| VoiceControlError::new(nothing_sent()))
}

/// [Claude] Returns the chat that a call comes from, or nothing for a call from a terminal, which names no chat.
/// [Claude] The MCP server refuses every call of an action without a valid chat id and name, so only a terminal
/// [Claude] leaves them out.
pub fn chat_of(args: &Map<String, Value>) -> Option<Chat> {
    let id = js::text(args.get("chat_id")).trim().to_lowercase();
    if id.is_empty() {
        return None;
    }
    let name = js::text(args.get("chat_name")).trim().to_string();
    Some(Chat { id, name })
}

/// [Claude] Returns whether a job holds the machine for its chat: while it works, waits for a yes or no or for the
/// [Claude] answer to a question asked since Voice Control MCP last started and not dropped, or is held for a restart.
/// [Claude] Once it has finished, failed or been stopped, the machine is free for any chat at once, because the MCP
/// [Claude] server keeps the outcome for the chat of the job until that chat hears it.
pub fn holds_machine(job: &Job) -> bool {
    match job.status {
        Status::Working | Status::Permission | Status::Held => true,
        Status::Question => !job.asked_before_restart && job.question_handling != Some(QuestionHandling::Dropped),
        Status::Done | Status::Failed | Status::Stopped => false,
    }
}

/// [Claude] Are the actions with which a chat uses the current work of a machine, and which take over work of no chat.
const USES: [&str; 6] = [
    "send_to_claude_code",
    "get_status",
    "answer",
    "stop",
    "drop_question",
    "asked_user",
];

/// [Claude] Are the actions that take the machine over from another chat with take_over: send_to_claude_code, to
/// [Claude] send new work of the calling chat, and stop, to only free the machine.
/// [Claude] get_status and answer don't, because with them the calling chat would carry on with the work of the other
/// [Claude] chat, which taking over never does.
const TAKES_OVER: [&str; 2] = ["send_to_claude_code", "stop"];

/// [Claude] Says what `run` does after keep_to_its_chat.
enum Gate {
    /// [Claude] The action runs as asked.
    Go,
    /// [Claude] The calling chat took the machine over from the chat `0`: send_to_claude_code sends new work.
    TookOver(String),
    /// [Claude] The call must not reach the work: this is the reply.
    Reply(ToolResult),
}

/// [Claude] Returns why the work of another chat, named `other`, holds the machine, for a chat that is refused it: the
/// [Claude] name of that chat, whether the machine works for it or waits there for the user, and, when it waits for an
/// [Claude] answer, what its last turn said, with its question.
/// [Claude] The reply carries no reference of a question, so that the calling chat cannot answer in place of the other
/// [Claude] chat; nor does it count the outcome as heard, because only the other chat can hear it.
fn busy_reason(job: &Job, other: &str) -> String {
    let busy = format!("{} is busy with another chat, \"{other}\":", identity().machine_subject);
    match job.status {
        Status::Permission => format!(
            "{busy} it is waiting there for the user to say yes or no. It wants to {}.",
            job.permission.as_ref().map_or("do something", |p| p.summary.as_str())
        ),
        Status::Question => format!(
            "{busy} it is waiting there for the answer of the user. Its last turn said: {}",
            job.last_reply.as_deref().unwrap_or("").trim()
        ),
        _ => format!("{busy} it is working for that chat on: {}.", job.title),
    }
}

/// [Claude] Returns what a chat that is refused the machine for the action `name` is to do after telling the user why.
fn after_busy(name: &str, working: bool) -> &'static str {
    match (name, working) {
        ("send_to_claude_code", true) => {
            "Tell the user this, and ask whether to take over. If the user says yes, call send_to_claude_code again \
             with take_over true: this stops that work, and the message goes as new work of this chat. The work of \
             the other chat is not carried on here."
        }
        ("send_to_claude_code", false) => {
            "Tell the user this, and ask whether to take over. If the user says yes, call send_to_claude_code again \
             with take_over true: the other chat is set aside, and the message goes as new work of this chat. The \
             work of the other chat is not carried on here."
        }
        ("stop", _) => {
            "Tell the user this, and ask whether to stop it anyway. If the user says yes, call stop with take_over \
             true: the other chat is set aside, and its work is not carried on here."
        }
        _ => "Tell the user this, and ask nothing about it.",
    }
}

/// [Claude] Keeps the current work of the machine to the chat that it belongs to, and returns what `run` does for
/// [Claude] `chat` (see Gate).
/// [Claude] A chat that uses work of no chat (work from a terminal, or from before work belonged to chats) takes it
/// [Claude] over; the owning chat updates the name of the chat.
/// [Claude] A chat that asks for it with take_over takes the machine from another chat: work that runs or waits for a
/// [Claude] yes or no is stopped first, and the work stays with its own chat, set aside, so that the calling chat never
/// [Claude] carries it on.
fn keep_to_its_chat(runner: &Mutex<JobRunner>, name: &str, args: &Map<String, Value>, chat: &Chat) -> Result<Gate> {
    let (machine_name, subject) = (&identity().machine_name, &identity().machine_subject);
    let mut r = runner.lock().unwrap();
    let Some(job) = r.current() else {
        return Ok(Gate::Go);
    };
    let uses = USES.contains(&name);
    let owner = match &job.chat {
        Some(owner) if owner.id == chat.id => {
            r.set_chat(&job.id, chat);
            return Ok(Gate::Go);
        }
        None if uses => {
            r.set_chat(&job.id, chat);
            return Ok(Gate::Go);
        }
        None => return Ok(Gate::Go),
        Some(owner) => owner.clone(),
    };
    let other = owner.name;
    let busy = holds_machine(&job) && r.pushed_aside_by(&job.id).is_none();
    let working = matches!(job.status, Status::Working | Status::Permission | Status::Held);
    if busy && TAKES_OVER.contains(&name) && args.get("take_over") == Some(&Value::Bool(true)) {
        if working {
            r.stop(Some(&job.id))?;
        }
        r.push_aside(&job.id, &chat.name);
        if name == "send_to_claude_code" {
            return Ok(Gate::TookOver(other));
        }
        let text = if working {
            format!("Stopped {machine_name}, which was working for another chat, \"{other}\". It is free for new work.")
        } else {
            format!("{subject} no longer waits for the answer in another chat, \"{other}\". It is free for new work.")
        };
        return Ok(Gate::Reply(ToolResult::ok(text)));
    }
    let text = match name {
        _ if busy => format!("{} {}", busy_reason(&job, &other), after_busy(name, working)),
        "anything_waiting" => format!("Nothing needs you. {subject} is free for new work."),
        "send_to_claude_code" if args.get("new_work") == Some(&Value::Bool(true)) => return Ok(Gate::Go),
        "send_to_claude_code" if args.get("take_over") == Some(&Value::Bool(true)) => return Ok(Gate::TookOver(other)),
        "stop" => format!("{subject} isn't working on anything for this chat, so there is nothing to stop."),
        _ => format!(
            "{subject} is free for new work. Its latest work belongs to another chat, \"{other}\", and is not carried \
             on here: to send something to {machine_name}, send it as new work, with new_work true."
        ),
    };
    Ok(Gate::Reply(ToolResult::ok(text)))
}

/// [Claude] Says whether the question that a call names (`ref`) is the one that the machine waits on.
enum Named {
    /// [Claude] It is: the job that asked it, and its reference.
    Asked(Box<Job>, String),
    /// [Claude] It is not, or no longer: this is the reply.
    Ignored(ToolResult),
}

/// [Claude] Returns whether the question that the call `args` names in `ref` is the one that the machine waits on; `verb`
/// [Claude] says how the call relates to it ("answers").
/// [Claude] A call that names another question is ignored, with the current work as the reply, because the app may
/// [Claude] send a call again after the question has changed.
fn question_named(runner: &Mutex<JobRunner>, args: &Map<String, Value>, verb: &str) -> Result<Named> {
    let asked = js::without_whitespace(&js::text(args.get("ref"))).to_lowercase();
    if asked.is_empty() {
        return Err(VoiceControlError::new(format!(
            "Say which question this {verb}: its reference, like {}.abcd, as the status gave it.",
            identity().machine
        )));
    }
    let job = current(runner)?;
    if question_ref(&job).as_deref() != Some(asked.as_str()) {
        let text = format!(
            "Ignored: that question is already answered or no longer asked. {}",
            describe(&job, now_ms(), None)
        );
        return Ok(Named::Ignored(tell(runner, &job, text)));
    }
    Ok(Named::Asked(Box::new(job), asked))
}

fn run(runner: &Mutex<JobRunner>, name: &str, args: &Map<String, Value>) -> Result<ToolResult> {
    if name == TAKE_OUTCOME_ACTION {
        return Ok(take_outcome(runner));
    }
    if name == OPEN_QUESTION_ACTION {
        return Ok(open_question(runner, args));
    }
    if name == WAIT_ACTION {
        let Some(chat) = chat_of(args) else {
            return Err(VoiceControlError::new("A wait needs chat_id and chat_name."));
        };
        let seconds = args
            .get(WAIT_SECONDS_PARAMETER)
            .and_then(Value::as_u64)
            .unwrap_or(MAX_WAIT_SECONDS)
            .min(MAX_WAIT_SECONDS);
        return Ok(wait_for_work(runner, &chat, seconds));
    }
    let me = identity();
    let (machine_name, subject) = (&me.machine_name, &me.machine_subject);
    let chat = chat_of(args);
    let gate = match &chat {
        Some(chat) => keep_to_its_chat(runner, name, args, chat)?,
        None => Gate::Go,
    };
    let took_over_from = match gate {
        Gate::Reply(reply) => return Ok(reply),
        Gate::TookOver(other) => Some(other),
        Gate::Go => None,
    };
    match name {
        "send_to_claude_code" => {
            let message = js::text(args.get("message"));
            let folder = args
                .get("folder")
                .filter(|v| !js::text(Some(v)).is_empty())
                .map(|v| js::text(Some(v)));
            let latest = runner.lock().unwrap().current();
            // [Claude] Start new work in another folder than that of the current work, because Claude Code fixes the
            // [Claude] folder of a session when it starts.
            let fresh = match (&latest, &folder) {
                _ if args.get("new_work") == Some(&Value::Bool(true)) || took_over_from.is_some() => true,
                (None, _) => true,
                (Some(latest), Some(folder)) => {
                    let runner = runner.lock().unwrap();
                    let (home, jobs_dir) = (runner.home().to_path_buf(), runner.jobs_dir());
                    resolve_folder(Some(folder), &home, &jobs_dir, false)?.to_string_lossy() != latest.folder
                }
                (Some(_), None) => false,
            };
            if let (false, Some(latest)) = (fresh, latest) {
                let before = latest.last_step.unwrap_or(0);
                let (sent, queued) = runner.lock().unwrap().send(&latest.id, &message)?;
                let job = runner.lock().unwrap().get(&sent.id)?;
                // [Claude] Say whether the message was queued, because a queued message is taken in only after the next
                // [Claude] step of the current work, or after that work.
                let how = if queued {
                    format!(
                        "Queued for {machine_name}, which was busy: it takes the message in after its current step, or once its current work is done."
                    )
                } else {
                    format!("Sent to {machine_name}.")
                };
                let text = if job.status == Status::Working {
                    format!(
                        "{how} It's working on it.{}{}",
                        spoken_steps(&job, Some(before)),
                        heard_marker(&job)
                    )
                } else if queued {
                    format!("{how} {}", describe(&job, now_ms(), None))
                } else {
                    describe(&job, now_ms(), None)
                };
                return Ok(tell(runner, &job, text));
            }
            let started = {
                let mut r = runner.lock().unwrap();
                let started = r.start(&message, folder.as_deref(), false)?;
                if let Some(chat) = &chat {
                    r.set_chat(&started.id, chat);
                }
                started
            };
            let job = runner.lock().unwrap().get(&started.id)?;
            let (home, jobs_dir) = {
                let runner = runner.lock().unwrap();
                (runner.home().to_path_buf(), runner.jobs_dir())
            };
            let took_over = took_over_from
                .map(|other| format!("Took {machine_name} over from another chat, \"{other}\". "))
                .unwrap_or_default();
            let text = if job.status == Status::Working {
                format!(
                    "{took_over}Sent to {machine_name} as new work, in {}. It's working on it.{}{}",
                    place(&job, &home, &jobs_dir),
                    spoken_steps(&job, Some(0)),
                    heard_marker(&job)
                )
            } else {
                format!("{took_over}{}", describe(&job, now_ms(), None))
            };
            Ok(tell(runner, &job, text))
        }

        "get_status" => {
            let job = current(runner)?;
            let text = describe(&job, now_ms(), step_number(args.get("after")));
            Ok(tell(runner, &job, text))
        }

        "anything_waiting" => {
            let (notices, job) = {
                let mut r = runner.lock().unwrap();
                (r.take_notices().join(" "), r.current())
            };
            let text = match &job {
                None => format!("Nothing needs you. {}", nothing_sent()),
                Some(job) if job.question_handling == Some(QuestionHandling::Dropped) => {
                    format!("Nothing needs you right now. {}", describe(job, now_ms(), None))
                }
                Some(job) if matches!(job.status, Status::Permission | Status::Question | Status::Failed) => {
                    describe(job, now_ms(), None)
                }
                Some(job) => format!("Nothing needs you right now. {}", describe(job, now_ms(), None)),
            };
            let text = if notices.is_empty() {
                text
            } else {
                format!("{notices} {text}")
            };
            Ok(match &job {
                Some(job) => tell(runner, job, text),
                None => ToolResult::ok(text),
            })
        }

        "answer" => {
            // Idempotent, because the app may send the same call again: an answer names the question it
            // answers, and one that doesn't match the job's current question is ignored.
            let answer = js::text(args.get("answer")).trim().to_string();
            if answer.is_empty() {
                return Err(VoiceControlError::new("The answer is empty."));
            }
            let (job, asked) = match question_named(runner, args, "answers")? {
                Named::Asked(job, asked) => (*job, asked),
                Named::Ignored(reply) => return Ok(reply),
            };
            let before = job.last_step.unwrap_or(0);
            if job.status == Status::Permission {
                let yes = if YES.is_match(&answer) {
                    true
                } else if NO.is_match(&answer) {
                    false
                } else {
                    let summary = job.permission.as_ref().map_or("undefined", |p| p.summary.as_str());
                    return Ok(ToolResult::error(format!(
                        "{subject} needs a plain yes or no. It wants to {summary}. (Ref {asked}.)"
                    )));
                };
                runner.lock().unwrap().answer(yes, Some(&job.id))?;
                let after = runner.lock().unwrap().get(&job.id)?;
                let decision = if yes { "yes" } else { "no" };
                let told = format!("Told {machine_name} {decision}.");
                let text = if after.status == Status::Working {
                    let next = if yes { "It's carrying on." } else { "It won't do that." };
                    format!(
                        "{told} {next}{}{}",
                        spoken_steps(&after, Some(before)),
                        heard_marker(&after)
                    )
                } else {
                    format!("{told} {}", describe(&after, now_ms(), None))
                };
                return Ok(tell(runner, &after, text));
            }
            runner.lock().unwrap().send(&job.id, &answer)?;
            let after = runner.lock().unwrap().get(&job.id)?;
            let text = if after.status == Status::Working {
                format!(
                    "Sent your answer to {machine_name}. It's working on it.{}{}",
                    spoken_steps(&after, Some(before)),
                    heard_marker(&after)
                )
            } else {
                describe(&after, now_ms(), None)
            };
            Ok(tell(runner, &after, text))
        }

        "stop" => {
            // Idempotent like answer, because the app may send the same call again.
            let mut r = runner.lock().unwrap();
            let job = r.current();
            if job.as_ref().is_some_and(|j| j.status == Status::Stopped) {
                return Ok(ToolResult::ok(format!("{subject} is already stopped.")));
            }
            let Some(job) = job.filter(|j| matches!(j.status, Status::Working | Status::Permission | Status::Held))
            else {
                return Ok(ToolResult::ok(format!(
                    "{subject} isn't working on anything, so there is nothing to stop."
                )));
            };
            let stopped = r.stop(Some(&job.id))?;
            // [Claude] Count the stop as heard by the chat that asked for it, so that the machine is free at once.
            if is_outcome(stopped.status) {
                r.outcome_heard(&stopped.id, stopped.status);
            }
            Ok(ToolResult::ok(format!(
                "Stopped {machine_name}. It can take new work now, or carry on with this work when you send it more."
            )))
        }

        "drop_question" | "asked_user" => {
            // [Claude] Idempotent like answer, because the app may send the same call again.
            let job = match question_named(runner, args, "is about")? {
                Named::Asked(job, _) => *job,
                Named::Ignored(reply) => return Ok(reply),
            };
            if job.status != Status::Question {
                return Ok(ToolResult::error(format!(
                    "{subject} waits for a yes or no, not for the answer to a question: answer it, or stop {machine_name}."
                )));
            }
            let mut r = runner.lock().unwrap();
            r.outcome_heard(&job.id, job.status);
            let text = if name == "drop_question" {
                r.handle_question(&job.id, QuestionHandling::Dropped);
                format!(
                    "Dropped the question: {machine_name} no longer waits for its answer, and is free for new work. \
                     The question can still be answered later."
                )
            } else {
                r.handle_question(&job.id, QuestionHandling::WithUser);
                format!(
                    "Noted that the user has been asked. {subject} keeps waiting for the answer, and stays busy until \
                     then; this chat can send work to other machines meanwhile."
                )
            };
            Ok(ToolResult::ok(text))
        }

        _ => Ok(ToolResult::error(format!("Unknown action {name}."))),
    }
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
