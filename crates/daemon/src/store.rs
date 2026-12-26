//! The job list, kept in one small JSON file and saved after every change (write, then rename).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Claude Code is on a turn.
    Working,
    /// Waiting for a yes or no on an action.
    Permission,
    /// [Claude] The turn ended with a question for the user.
    Question,
    /// The turn ended.
    Done,
    Failed,
    Stopped,
    /// [Claude] A new job or message that arrived while a restart was pending; it runs once Voice Control MCP is back.
    Held,
}

impl Status {
    /// [Claude] Returns whether a job with this status is busy: working, or waiting for a yes or no.
    pub fn is_busy(self) -> bool {
        matches!(self, Status::Working | Status::Permission)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Status::Working => "working",
            Status::Permission => "permission",
            Status::Question => "question",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Stopped => "stopped",
            Status::Held => "held",
        }
    }
}

/// [Claude] Represents what the chat of a job did with the question that the job waits on, other than answering it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuestionHandling {
    /// [Claude] The chat dropped the question: it no longer holds the machine, but the chat can still answer it.
    Dropped,
    /// [Claude] The chat asked the user and waits for the answer: the question still holds the machine, and the chat
    /// [Claude] may send work to other machines meanwhile.
    WithUser,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionAsk {
    pub tool: String,
    /// [Claude] What the user hears: the tool and its target, with the full path or command.
    pub summary: String,
    #[serde(default)]
    pub input: Value,
    pub asked_at: u64,
}

/// [Claude] Represents one step of a working job, as voice Claude reads it out: a note the job gave with
/// [Claude] voice-control-progress, or a step Voice Control MCP derived from a tool call (auto).
/// [Claude] Steps are numbered across all the turns of a job, so that voice Claude can say which steps it has heard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProgressStep {
    pub n: u64,
    pub note: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
}

/// [Claude] Represents a chat in the Claude app: its permanent id (a UUID, from the address of the chat) and its name,
/// [Claude] which can change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    /// [Claude] "j1", "j2", ...: only for Voice Control MCP itself, never told to voice Claude.
    pub id: String,
    /// First words of the first message.
    pub title: String,
    /// [Claude] The folder of the job: the folder asked for, or the jobs folder when none was asked for.
    pub folder: String,
    /// [Claude] Where Claude Code runs: the folder of the job.
    pub cwd: String,
    /// The git repository the folder is in, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Its branch when the job started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Its commit when the job started (git is the undo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_commit: Option<String>,
    /// Claude Code session id, for --resume.
    pub session_id: String,
    pub status: Status,
    pub turns: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reply: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<PermissionAsk>,
    /// [Claude] How many times it has asked the user (a yes or no, or a question): numbers each question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<u64>,
    /// [Claude] The progress notes of the current turn, oldest first (the last NOTES_KEPT): the voice-control-progress notes
    /// [Claude] and the permission questions that the PermissionRequest hook answered yes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<ProgressStep>>,
    /// [Claude] The latest step derived from a tool call in the current turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_step: Option<ProgressStep>,
    /// [Claude] The number of the latest step of any kind, counting on across turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_step: Option<u64>,
    /// [Claude] The last sign of life of the job: a turn started, a hook event or a progress note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_at: Option<u64>,
    /// [Claude] The ids of the background tasks of the session that are still running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Vec<String>>,
    /// [Claude] The message of a held job, given to Claude Code once Voice Control MCP has restarted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_message: Option<String>,
    /// [Claude] The replies of the current turn, held back until its background tasks have ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replies: Option<Vec<String>>,
    /// [Claude] The messages typed while the turn ran, which Claude Code has not answered yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<Vec<String>>,
    /// [Claude] Whether voice Claude has been told the outcome that the job has now (done, failed, stopped, a question,
    /// [Claude] or a yes or no to give), or the daemon has handed it to the MCP server, which keeps it for the chat of
    /// [Claude] the job, so that each outcome is told only once.
    /// [Claude] Every change of status clears it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outcome_heard: bool,
    /// [Claude] Whether the job asked its question before Voice Control MCP last started.
    /// [Claude] Such a question no longer holds the machine, because nothing of the job runs any more after a restart;
    /// [Claude] its chat can still answer it, which resumes the job.
    /// [Claude] Every change of status clears it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asked_before_restart: bool,
    /// [Claude] What the chat of the job did with the question that the job waits on, other than answering it.
    /// [Claude] Every change of status clears it, so that it applies only to the question asked when it was set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_handling: Option<QuestionHandling>,
    /// [Claude] The chat that the job belongs to: only that chat hears its steps and outcomes.
    /// [Claude] Nothing for a job started in a terminal, or before jobs belonged to chats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<Chat>,
    pub created_at: u64,
    pub updated_at: u64,
}

impl Job {
    /// [Claude] Returns a job that has not had a turn yet, with the times set to `now`.
    pub fn new(
        id: String,
        title: String,
        folder: String,
        cwd: String,
        session_id: String,
        status: Status,
        now: u64,
    ) -> Job {
        Job {
            id,
            title,
            folder,
            cwd,
            repo: None,
            branch: None,
            start_commit: None,
            session_id,
            status,
            turns: 0,
            last_reply: None,
            error: None,
            permission: None,
            asks: None,
            notes: None,
            auto_step: None,
            last_step: None,
            activity_at: None,
            background: None,
            held_message: None,
            replies: None,
            queued: None,
            outcome_heard: false,
            asked_before_restart: false,
            question_handling: None,
            chat: None,
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Data {
    next_id: u64,
    jobs: Vec<Job>,
}

pub struct Store {
    file: PathBuf,
    data: Data,
    prefix: String,
}

impl Store {
    /// [Claude] Opens the job list in `file`; `prefix` is the letter the job names start with.
    pub fn new(file: impl Into<PathBuf>, prefix: &str) -> Store {
        let file = file.into();
        let mut data = Data {
            next_id: 1,
            jobs: vec![],
        };
        if file.exists() {
            match fs::read_to_string(&file)
                .ok()
                .and_then(|t| serde_json::from_str::<Data>(&t).ok())
            {
                Some(d) => data = d,
                None => {
                    // A broken file must not stop Voice Control MCP: keep it aside and start empty.
                    let aside = format!("{}.broken-{}", file.display(), crate::now_ms());
                    let _ = fs::rename(&file, aside);
                }
            }
        }
        Store {
            file,
            data,
            prefix: prefix.to_string(),
        }
    }

    /// The id the next job will get; it is taken only when that job is added.
    pub fn next_id(&self) -> String {
        format!("{}{}", self.prefix, self.data.next_id)
    }

    /// [Claude] Returns the jobs, newest first.
    pub fn all(&self) -> Vec<&Job> {
        // [Claude] Reverse before sorting, so that jobs created in the same millisecond come newest first.
        let mut jobs: Vec<&Job> = self.data.jobs.iter().rev().collect();
        jobs.sort_by_key(|j| std::cmp::Reverse(j.created_at));
        jobs
    }

    pub fn get(&self, id: &str) -> Option<&Job> {
        self.data.jobs.iter().find(|j| j.id == id)
    }

    pub fn add(&mut self, job: Job) {
        assert_eq!(
            job.id,
            self.next_id(),
            "job id {} is not the next id {}",
            job.id,
            self.next_id()
        );
        self.data.next_id += 1;
        self.data.jobs.push(job);
        self.save();
    }

    /// [Claude] Removes every job except the one with id `id`, and returns the removed jobs.
    pub fn keep_only(&mut self, id: &str) -> Vec<Job> {
        let (kept, removed): (Vec<Job>, Vec<Job>) = std::mem::take(&mut self.data.jobs)
            .into_iter()
            .partition(|j| j.id == id);
        self.data.jobs = kept;
        if !removed.is_empty() {
            self.save();
        }
        removed
    }

    /// [Claude] Applies a change to the job with id `id`, sets its time of change, and saves.
    pub fn update(&mut self, id: &str, change: impl FnOnce(&mut Job)) {
        if let Some(job) = self.data.jobs.iter_mut().find(|j| j.id == id) {
            change(job);
            job.updated_at = crate::now_ms();
            self.save();
        }
    }

    fn save(&self) {
        if let Some(dir) = self.file.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = PathBuf::from(format!("{}.tmp", self.file.display()));
        let text = serde_json::to_string_pretty(&self.data).expect("the job list always serializes");
        if crate::files::write_private(&tmp, text.as_bytes()).is_ok() {
            let _ = fs::rename(&tmp, &self.file);
        }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }
}
