// [Claude] The tests of the job runner, against fake sessions whose hook events the tests report.

use super::*;
use crate::files::real_path;
use crate::test_support::{FakeSession, exit_of, fake_factory, git_repo, temp_dir};
use serde_json::json;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

struct Harness {
    runner: JobRunner,
    sessions: Arc<Mutex<Vec<FakeSession>>>,
    rx: Receiver<(u64, SessionEvent)>,
    home: PathBuf,
    state: PathBuf,
    sent: Arc<Mutex<Vec<Notice>>>,
}

/// [Claude] Represents the choices of a test about its runner.
struct Setup {
    transcripts: bool,
    warm: bool,
    notify: bool,
    home: Option<PathBuf>,
    state: Option<PathBuf>,
    /// [Claude] Whether the runner marks the folders of jobs as trusted in .claude.json of the home folder.
    trust: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            transcripts: true,
            warm: false,
            notify: false,
            home: None,
            state: None,
            trust: false,
        }
    }
}

impl Setup {
    fn build(self) -> Harness {
        let home = self.home.unwrap_or_else(temp_dir);
        let state = self.state.unwrap_or_else(temp_dir);
        let (factory, sessions) = fake_factory();
        let (tx, rx) = channel();
        let store = Store::new(state.join("jobs.json"), "j");
        let mut o = RunnerOptions::new(store, factory, home.clone(), &state, tx);
        let transcripts = self.transcripts;
        o.has_transcript = Some(Box::new(move |_| transcripts));
        o.warm = self.warm;
        o.warm_delay_ms = 0;
        if self.trust {
            o.claude_config = Some(home.join(".claude.json"));
        }
        let sent: Arc<Mutex<Vec<Notice>>> = Arc::default();
        if self.notify {
            let sink = sent.clone();
            o.notify = Some(Arc::new(move |n| sink.lock().unwrap().push(n)));
            o.stuck_check_ms = 3_600_000;
        }
        let mut h = Harness {
            runner: JobRunner::new(o),
            sessions,
            rx,
            home,
            state,
            sent,
        };
        h.pump();
        h
    }
}

fn setup() -> Harness {
    Setup::default().build()
}

impl Harness {
    /// [Claude] Hands the reports of the sessions to the runner, as the dispatcher of the daemon does.
    fn pump(&mut self) {
        while let Ok((serial, event)) = self.rx.try_recv() {
            self.runner.on_session_event(serial, event);
        }
    }

    fn s(&self, i: usize) -> FakeSession {
        self.sessions.lock().unwrap()[i].clone()
    }

    fn count(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }

    fn report(&mut self, i: usize, event: SessionEvent) {
        let serial = self.s(i).serial;
        self.runner.on_session_event(serial, event);
        self.pump();
    }

    fn event(&mut self, i: usize, v: Value) {
        self.report(i, SessionEvent::Event(HookEvent::from_json(v)));
    }

    fn stop(&mut self, i: usize, reply: &str) {
        self.event(i, json!({ "hook_event_name": "Stop", "last_assistant_message": reply }));
    }

    fn stop_with(&mut self, i: usize, reply: &str, transcript: &Path) {
        self.event(
            i,
            json!({ "hook_event_name": "Stop", "last_assistant_message": reply, "transcript_path": transcript }),
        );
    }

    fn tool(&mut self, i: usize, name: &str, input: Value) {
        self.event(
            i,
            json!({ "hook_event_name": "PreToolUse", "tool_name": name, "tool_input": input }),
        );
    }

    fn exit(&mut self, i: usize, code: Option<i32>) {
        let event = exit_of(&self.s(i), code);
        self.report(i, event);
    }

    fn start(&mut self, message: &str) -> Job {
        let job = self.runner.start(message, None, false).unwrap();
        self.pump();
        job
    }

    fn send(&mut self, id: &str, message: &str) -> (Job, bool) {
        let r = self.runner.send(id, message).unwrap();
        self.pump();
        r
    }

    fn job(&self, id: &str) -> Job {
        self.runner.get(id).unwrap()
    }

    fn sent(&self) -> Vec<Notice> {
        self.sent.lock().unwrap().clone()
    }

    fn last_sent(&self) -> Option<Notice> {
        self.sent.lock().unwrap().pop()
    }

    /// [Claude] Lets the warm session become due, as the timer of the daemon does.
    fn tick(&mut self) {
        self.runner.on_timer(now_ms());
        self.pump();
    }
}

fn err<T: std::fmt::Debug>(r: Result<T>) -> String {
    r.unwrap_err().message
}

#[test]
fn a_job_in_the_home_folder_fails_before_claude_code_starts() {
    let mut t = setup();
    assert!(err(t.runner.start("x", Some("~"), false)).contains("Jobs can't run in the home folder"));
    assert_eq!(t.count(), 0);
    assert!(t.runner.list().is_empty());
}

#[test]
fn start_runs_in_the_jobs_folder_by_default_gets_an_id_and_finishes_on_stop() {
    let mut t = setup();
    let job = t.start("list my files please");
    assert_eq!(job.id, "j1");
    assert_eq!(job.status, Status::Working);
    assert_eq!(PathBuf::from(&job.cwd), t.home.join("jobs"));
    let s = t.s(0);
    assert_eq!(s.opts.prompt, "list my files please");
    assert!(!s.opts.resume);
    t.stop(0, "Here they are.");
    assert_eq!(t.job("j1").status, Status::Done);
    assert_eq!(t.job("j1").last_reply.as_deref(), Some("Here they are."));
}

#[test]
fn the_version_of_claude_code_is_checked_before_each_message_and_a_change_is_kept_as_a_notice() {
    let mut t = setup();
    // [Claude] Record how many sessions exist at each check, so that the test can tell that the check came before the
    // [Claude] session of the job started.
    let checks: Arc<Mutex<Vec<usize>>> = Arc::default();
    let (record, sessions) = (checks.clone(), t.sessions.clone());
    t.runner.o.claude_version_check = Some(Box::new(move || {
        let mut record = record.lock().unwrap();
        record.push(sessions.lock().unwrap().len());
        (record.len() == 1).then(|| "Claude Code was updated.".to_string())
    }));
    assert!(t.runner.take_notices().is_empty());
    t.start("first");
    assert_eq!(*checks.lock().unwrap(), vec![0]);
    assert_eq!(t.runner.take_notices(), vec!["Claude Code was updated.".to_string()]);
    t.send("j1", "and then this");
    t.stop(0, "ok");
    t.send("j1", "next");
    assert_eq!(*checks.lock().unwrap(), vec![0, 1, 1]);
    assert!(t.runner.take_notices().is_empty());
}

#[test]
fn one_job_at_a_time_a_second_start_is_refused_while_one_works() {
    let mut t = setup();
    t.start("first");
    let refused = err(t.runner.start("second", None, false));
    assert!(
        refused.starts_with("Orion is still busy with: first. It does one thing at a time"),
        "{refused}"
    );
    t.stop(0, "ok");
    assert_eq!(t.start("second").id, "j2");
}

/// [Claude] Writes a transcript of Claude Code, one JSON object per line, and returns its path.
fn transcript(entries: &[Value]) -> PathBuf {
    let file = temp_dir().join("transcript.jsonl");
    let lines: Vec<String> = entries.iter().map(Value::to_string).collect();
    std::fs::write(&file, lines.join("\n") + "\n").unwrap();
    file
}
fn user_entry(content: Value) -> Value {
    json!({ "type": "user", "message": { "role": "user", "content": content } })
}
fn reply_entry(text: &str) -> Value {
    json!({ "type": "assistant", "message": { "role": "assistant", "content": [{ "type": "text", "text": text }] } })
}
fn tool_entry() -> Value {
    json!({ "type": "assistant", "message": { "role": "assistant", "content": [{ "type": "tool_use", "name": "Bash", "input": {} }] } })
}
fn enqueue(content: &str) -> Value {
    json!({ "type": "queue-operation", "operation": "enqueue", "content": content })
}
fn absorbed(prompt: &str) -> Value {
    json!({ "type": "attachment", "attachment": { "type": "queued_command", "prompt": prompt } })
}

#[test]
fn a_message_sent_while_a_turn_runs_is_queued_and_the_turn_that_takes_it_in_ends_the_job() {
    let mut t = setup();
    t.start("first");
    let (_, queued) = t.send("j1", "also this\nplease");
    assert!(queued);
    assert_eq!(t.s(0).typed(), ["also this please"]);
    assert_eq!(t.job("j1").queued, Some(vec!["also this please".to_string()]));
    assert_eq!(t.job("j1").turns, 1);
    let file = transcript(&[
        user_entry(json!("first")),
        tool_entry(),
        enqueue("also this please"),
        user_entry(json!([{ "type": "tool_result" }])),
        absorbed("also this please"),
        reply_entry("FIRST and THIS"),
    ]);
    t.stop_with(0, "FIRST and THIS", &file);
    let job = t.job("j1");
    assert_eq!(job.status, Status::Done);
    assert_eq!(job.last_reply.as_deref(), Some("FIRST and THIS"));
    assert_eq!(job.queued, None);
}

#[test]
fn a_queued_message_that_runs_as_a_turn_of_its_own_holds_the_job_working_until_that_turn_ends() {
    let mut t = setup();
    t.start("first");
    t.send("j1", "second");
    let entries = vec![user_entry(json!("first")), enqueue("second"), reply_entry("FIRST")];
    t.stop_with(0, "FIRST", &transcript(&entries));
    let job = t.job("j1");
    assert_eq!(job.status, Status::Working);
    assert_eq!(job.replies, Some(vec!["FIRST".to_string()]));
    assert_eq!(
        job.auto_step.unwrap().note,
        "going on with the message sent while it worked"
    );
    let mut more = entries.clone();
    more.extend([
        json!({ "type": "queue-operation", "operation": "dequeue" }),
        user_entry(json!("second")),
        reply_entry("SECOND"),
    ]);
    t.stop_with(0, "SECOND", &transcript(&more));
    assert_eq!(t.job("j1").status, Status::Done);
    assert_eq!(t.job("j1").last_reply.as_deref(), Some("FIRST\n\nSECOND"));
}

#[test]
fn a_queued_message_counts_as_answered_when_the_transcript_cannot_be_read() {
    let mut t = setup();
    t.start("first");
    t.send("j1", "second");
    t.stop_with(0, "FIRST", &temp_dir().join("missing.jsonl"));
    assert_eq!(t.job("j1").status, Status::Done);
}

#[test]
fn a_message_is_refused_while_waiting_for_a_yes_or_no_and_stopping_drops_queued_messages() {
    let mut t = setup();
    t.start("first");
    let _wait = t
        .runner
        .request_permission("j1", &json!({ "tool_name": "Bash", "tool_input": { "command": "ls" } }))
        .unwrap();
    assert!(err(t.runner.send("j1", "more")).contains("waiting for a yes or no"));
    t.runner.answer(true, Some("j1")).unwrap();
    t.send("j1", "more");
    t.runner.stop(Some("j1")).unwrap();
    assert_eq!(t.s(0).dropped_queue(), 1);
    assert_eq!(t.job("j1").queued, None);
    t.send("j1", "carry on");
    t.runner.stop(Some("j1")).unwrap();
    assert_eq!(t.s(0).interrupted(), 2);
    assert_eq!(t.s(0).dropped_queue(), 1);
}

#[test]
fn unanswered_queued_counts_only_a_message_taken_in_before_the_last_reply_after_its_enqueue() {
    let t = |entries: &[Value]| {
        let lines: Vec<String> = entries.iter().map(Value::to_string).collect();
        lines.join("\n") + "\n{\"type\":\"cut off"
    };
    let q = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // [Claude] An earlier prompt with the same words does not count, because it comes before the enqueue.
    let earlier = t(&[
        user_entry(json!("yes")),
        reply_entry("ok?"),
        enqueue("yes"),
        reply_entry("done"),
    ]);
    assert_eq!(unanswered_queued(&earlier, "done", &q(&["yes"])), q(&["yes"]));
    assert!(
        unanswered_queued(
            &t(&[enqueue("a"), absorbed("a"), reply_entry("done")]),
            "done",
            &q(&["a"])
        )
        .is_empty()
    );
    // [Claude] A reply of the next turn already in the transcript does not move the end of the turn that stopped.
    let next = t(&[
        enqueue("a"),
        reply_entry("done"),
        user_entry(json!("a")),
        reply_entry("next"),
    ]);
    assert_eq!(unanswered_queued(&next, "done", &q(&["a"])), q(&["a"]));
    let two = t(&[enqueue("a"), enqueue("b"), absorbed("a"), reply_entry("done")]);
    assert_eq!(unanswered_queued(&two, "done", &q(&["a", "b"])), q(&["b"]));
    // [Claude] A message typed just after the turn ended is a plain prompt, without an enqueue.
    let plain = t(&[
        user_entry(json!("first")),
        reply_entry("one"),
        user_entry(json!("b")),
        reply_entry("two"),
    ]);
    assert!(unanswered_queued(&plain, "two", &q(&["b"])).is_empty());
}

#[test]
fn continue_types_into_the_live_session_and_resumes_when_its_process_is_gone() {
    let mut t = setup();
    t.start("first");
    t.stop(0, "ok");
    t.send("j1", "and then this");
    assert_eq!(t.s(0).typed(), ["and then this"]);
    assert_eq!(t.job("j1").turns, 2);
    t.stop(0, "ok again");
    t.exit(0, Some(0));
    t.send("j1", "later");
    assert_eq!(t.count(), 2);
    assert!(t.s(1).opts.resume);
    assert_eq!(t.s(1).opts.session_id, t.job("j1").session_id);
}

#[test]
fn continue_without_a_saved_transcript_starts_the_same_session_id_fresh() {
    let mut t = Setup {
        transcripts: false,
        ..Default::default()
    }
    .build();
    t.start("first");
    // [Claude] Fail early.
    t.exit(0, Some(1));
    assert_eq!(t.job("j1").status, Status::Failed);
    t.send("j1", "again");
    assert!(!t.s(1).opts.resume);
}

#[test]
fn starting_a_new_job_closes_the_previous_session_and_deletes_the_previous_job_with_its_files() {
    let mut t = setup();
    t.start("first");
    t.stop(0, "ok");
    // [Claude] Make the files of the job by hand, because a fake session makes none.
    let files = [
        t.state.join("events/j1.jsonl"),
        t.state.join("events/j1.settings.json"),
        t.state.join("screens/j1.log"),
    ];
    for file in &files {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "").unwrap();
    }
    t.start("second");
    assert!(t.s(0).closed());
    assert_eq!(t.runner.list().iter().map(|j| j.id.clone()).collect::<Vec<_>>(), ["j2"]);
    assert_eq!(t.runner.current().unwrap().id, "j2");
    for file in &files {
        assert!(!file.exists(), "{}", file.display());
    }
}

#[test]
fn on_startup_only_the_latest_job_is_kept() {
    let state = temp_dir();
    let mut store = Store::new(state.join("jobs.json"), "j");
    for (i, message) in ["a", "b", "c"].iter().enumerate() {
        let job = Job::new(
            store.next_id(),
            message.to_string(),
            "/".into(),
            "/".into(),
            message.to_string(),
            Status::Done,
            1000 + i as u64,
        );
        store.add(job);
    }
    let runner = JobRunner::new(RunnerOptions::new(
        store,
        fake_factory().0,
        temp_dir(),
        &state,
        channel().0,
    ));
    assert_eq!(runner.list().iter().map(|j| j.title.clone()).collect::<Vec<_>>(), ["c"]);
    let reread = Store::new(state.join("jobs.json"), "j");
    assert_eq!(reread.all().iter().map(|j| j.title.clone()).collect::<Vec<_>>(), ["c"]);
}

#[test]
fn a_reply_ending_in_question_marks_the_job_as_asking() {
    let mut t = setup();
    t.start("rename it");
    t.stop(
        0,
        "Two functions are called main.\nQUESTION: Which one, the one in app.ts or cli.ts?",
    );
    assert_eq!(t.job("j1").status, Status::Question);
    assert_eq!(question_in("All done."), None);
    assert_eq!(question_in("Hmm.\n**QUESTION:** Which?").as_deref(), Some("Which?"));
}

#[test]
fn permission_answered_through_voice_control_mcp() {
    let mut t = setup();
    t.start("make a file");
    let wait = t
        .runner
        .request_permission(
            "j1",
            &json!({ "tool_name": "Write", "tool_input": { "file_path": "/home/m/x.txt", "content": "x" } }),
        )
        .unwrap();
    let job = t.job("j1");
    assert_eq!(job.status, Status::Permission);
    assert_eq!(job.permission.unwrap().summary, "create or overwrite /home/m/x.txt");
    assert!(
        err(t.runner.start("other", None, false))
            .contains("waiting for a yes or no (it wants to create or overwrite /home/m/x.txt)")
    );
    t.runner.answer(false, None).unwrap();
    assert_eq!(
        wait.decision.recv().unwrap(),
        Decision::Deny {
            message: "Alex said no.".into()
        }
    );
    assert_eq!(t.job("j1").status, Status::Working);
    assert!(err(t.runner.answer(true, None)).contains("No job is waiting"));
    t.stop(0, "ok");
}

#[test]
fn permission_answered_elsewhere_drops_the_question() {
    let mut t = setup();
    t.start("make a file");
    let wait = t
        .runner
        .request_permission(
            "j1",
            &json!({ "tool_name": "Bash", "tool_input": { "command": "rm -r build" } }),
        )
        .unwrap();
    assert_eq!(t.job("j1").permission.unwrap().summary, "run the command: rm -r build");
    t.runner.cancel_permission("j1", wait.token);
    assert_eq!(t.job("j1").status, Status::Working);
    assert_eq!(t.job("j1").permission, None);
    assert!(err(t.runner.answer(true, None)).contains("No job is waiting"));
}

#[test]
fn stop_interrupts_the_live_session_and_a_later_stop_event_does_not_overwrite_it() {
    let mut t = setup();
    t.start("long task");
    t.runner.stop(None).unwrap();
    assert_eq!(t.s(0).interrupted(), 1);
    t.stop(0, "Interrupted");
    assert_eq!(t.job("j1").status, Status::Stopped);
    assert!(err(t.runner.stop(None)).contains("No job is running"));
}

#[test]
fn a_refused_start_does_not_use_up_a_job_id() {
    let mut t = setup();
    assert!(err(t.runner.start("x", Some("missing"), false)).contains("There is no folder"));
    assert_eq!(t.start("x").id, "j1");
    t.stop(0, "ok");
}

#[test]
fn a_job_in_a_project_repository_works_in_the_folder_itself_on_its_branch() {
    let mut t = setup();
    let repo = git_repo(&t.home.join("projects/app"));
    let job = t.runner.start("fix it", Some("~/projects/app"), false).unwrap();
    assert_eq!(job.repo.as_deref().map(PathBuf::from), Some(repo.clone()));
    assert_eq!(job.branch.as_deref(), Some("main"));
    let commit = job.start_commit.unwrap();
    assert!(commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()));
    let s = t.s(0);
    assert_eq!(s.opts.cwd, repo);
}

#[test]
fn the_instructions_come_from_the_file_with_their_lines_joined() {
    let mut t = setup();
    t.start("x");
    let prompt = &t.s(0).opts.append_system_prompt;
    assert!(!prompt.contains('\n'));
    assert!(prompt.contains("You are run by Voice Control MCP for the user"));
    assert!(prompt.contains("If your working folder is in a git repository, work on the current branch."));
}

#[test]
fn missing_instructions_are_reported() {
    let t = setup();
    assert!(err(system_prompt(&t.home.join("missing.txt"))).contains("could not read its instructions"));
}

#[test]
fn a_trust_prompt_fails_the_job_with_instructions() {
    let mut t = setup();
    t.start("x");
    t.report(0, SessionEvent::TrustPrompt);
    assert_eq!(t.job("j1").status, Status::Failed);
    assert!(t.job("j1").error.unwrap().contains("trust"));
}

#[test]
fn progress_notes_are_numbered_a_new_turn_clears_them_and_numbering_goes_on() {
    let mut t = setup();
    t.start("x");
    let started = t.job("j1").activity_at.unwrap();
    assert!(started > 0);
    t.runner.progress("j1", "  Read   the spec\n").unwrap();
    let notes = |t: &Harness| t.job("j1").notes.unwrap_or_default();
    assert_eq!(
        notes(&t).iter().map(|s| (s.n, s.note.clone())).collect::<Vec<_>>(),
        [(1, "Read the spec".to_string())]
    );
    assert!(t.job("j1").activity_at.unwrap() >= started);
    assert!(err(t.runner.progress("j1", " ")).contains("empty"));
    t.runner.progress("j1", &"x".repeat(500)).unwrap();
    assert_eq!(notes(&t).last().unwrap().note.len(), 200);
    for i in 0..NOTES_KEPT {
        t.runner.progress("j1", &format!("step {i}")).unwrap();
    }
    assert_eq!(notes(&t).len(), NOTES_KEPT);
    assert_eq!(notes(&t).last().unwrap().n, NOTES_KEPT as u64 + 2);
    t.stop(0, "ok");
    assert!(err(t.runner.progress("j1", "late")).contains("isn't running"));
    t.send("j1", "more");
    assert_eq!(t.job("j1").notes, None);
    t.runner.progress("j1", "Again").unwrap();
    assert_eq!(notes(&t)[0].n, NOTES_KEPT as u64 + 3);
}

#[test]
fn a_progress_note_that_asks_alex_for_something_is_refused_with_how_to_ask_instead() {
    let mut t = setup();
    t.start("x");
    for note in [
        "Alex, the password manager is showing the database in its new place. Please unlock it once.",
        "Shall I delete the old folder?",
        "Waiting for you, please plug in the drive",
        "alex: the phone needs unlocking",
    ] {
        assert!(err(t.runner.progress("j1", note)).contains("QUESTION:"), "{note}");
    }
    assert_eq!(t.job("j1").notes, None);
    t.runner
        .progress("j1", "Checking what Alex changed in the spec")
        .unwrap();
    t.runner.progress("j1", "Estimate: about an hour.").unwrap();
    assert_eq!(t.job("j1").notes.unwrap().len(), 2);
}

#[test]
fn tool_calls_of_a_running_job_become_steps_and_repeats_and_unknown_tools_are_skipped() {
    let mut t = setup();
    t.start("x");
    t.tool(0, "Read", json!({ "file_path": "/home/m/projects/app/jobs.ts" }));
    let step = t.job("j1").auto_step.unwrap();
    assert_eq!((step.n, step.note.as_str(), step.auto), (1, "reading jobs.ts", true));
    t.tool(0, "Read", json!({ "file_path": "/home/m/projects/app/jobs.ts" }));
    t.tool(0, "ToolSearch", json!({ "query": "x" }));
    assert_eq!(t.job("j1").last_step, Some(1));
    t.runner.progress("j1", "Read the code").unwrap();
    t.tool(
        0,
        "Bash",
        json!({ "command": "npm test", "description": "Run the tests" }),
    );
    let step = t.job("j1").auto_step.unwrap();
    assert_eq!((step.n, step.note.as_str()), (3, "Run the tests"));
    assert_eq!(latest_step(&t.job("j1")).unwrap().note, "Run the tests");
    t.runner.progress("j1", "Tests pass").unwrap();
    assert_eq!(latest_step(&t.job("j1")).unwrap().note, "Tests pass");
    t.stop(0, "ok");
    // [Claude] A tool call after the turn is not a step.
    t.tool(0, "Read", json!({ "file_path": "/a/b.ts" }));
    assert_eq!(t.job("j1").last_step, Some(4));
}

#[test]
fn what_each_tool_call_is_called_aloud() {
    let step = |tool: &str, input: Value| auto_step_from(tool, Some(&input));
    assert_eq!(
        step(
            "Bash",
            json!({ "command": "rm -rf x", "description": "Remove the build folder" })
        )
        .unwrap(),
        "Remove the build folder"
    );
    let undescribed = step("Bash", json!({ "command": "git push\n  origin main" })).unwrap();
    assert!(undescribed.starts_with("a command with no description (do not read the command aloud;"));
    assert!(undescribed.ends_with("\"running git\"): git push origin main"));
    assert!(
        step("Bash", json!({ "command": "x".repeat(5000) }))
            .unwrap()
            .ends_with(&format!(": {}", "x".repeat(COMMAND_STEP_MAX_LENGTH)))
    );
    assert_eq!(step("Bash", json!({})).unwrap(), "running a program");
    assert_eq!(
        step("Read", json!({ "file_path": format!("/a/{}", "y".repeat(500)) }))
            .unwrap()
            .len(),
        PROGRESS_NOTE_MAX_LENGTH
    );
    assert_eq!(
        step("Edit", json!({ "file_path": "/a/b/c.ts" })).unwrap(),
        "editing c.ts"
    );
    assert_eq!(
        step("Write", json!({ "file_path": "/a/new.md" })).unwrap(),
        "writing new.md"
    );
    assert_eq!(step("Grep", json!({ "pattern": "x" })).unwrap(), "searching the files");
    assert_eq!(step("WebSearch", json!({ "query": "x" })).unwrap(), "searching the web");
    assert_eq!(
        step("Task", json!({ "description": "Find the tests", "prompt": "p" })).unwrap(),
        "a helper: Find the tests"
    );
    let todos = json!([
        { "content": "Write tests", "status": "completed", "activeForm": "Writing tests" },
        { "content": "Run tests", "status": "in_progress", "activeForm": "Running tests" },
    ]);
    assert_eq!(step("TodoWrite", json!({ "todos": todos })).unwrap(), "Running tests");
    assert_eq!(step("TodoWrite", json!({ "todos": [todos[0]] })), None);
    assert_eq!(step("mcp__x__y", json!({})), None);
}

fn notifying() -> Harness {
    Setup {
        notify: true,
        ..Default::default()
    }
    .build()
}

#[test]
fn notifications_finished_a_question_a_yes_or_no_and_a_failure_and_a_stop_sends_none() {
    let mut t = notifying();
    t.start("tidy up");
    assert!(t.sent().is_empty());
    t.stop(0, "Tidied.");
    assert_eq!(
        t.last_sent(),
        Some(Notice::new("Orion - j1: tidy up", "Finished. Tidied.", 3))
    );
    t.send("j1", "more");
    t.stop(0, "Hmm.\nQUESTION: Which folder?");
    assert_eq!(
        t.last_sent(),
        Some(Notice::new(
            "Orion - j1: tidy up",
            "Asks you something: Which folder?",
            4
        ))
    );
    t.send("j1", "Downloads");
    let _wait = t
        .runner
        .request_permission(
            "j1",
            &json!({ "tool_name": "Bash", "tool_input": { "command": "rm x" } }),
        )
        .unwrap();
    assert_eq!(
        t.last_sent(),
        Some(Notice::new(
            "Orion - j1: tidy up",
            "Needs a yes or no: it wants to run the command: rm x.",
            4
        ))
    );
    t.runner.stop(Some("j1")).unwrap();
    assert!(t.sent().is_empty());
    t.send("j1", "again");
    t.report(0, SessionEvent::Undelivered("Lost.".into()));
    assert_eq!(t.last_sent().unwrap().title, "Orion - j1: tidy up");
    t.runner.shutdown();
}

#[test]
fn a_quiet_working_job_is_reported_once_per_quiet_spell_and_never_stopped() {
    let mut t = notifying();
    t.start("long build");
    t.runner.progress("j1", "Started the build").unwrap();
    let at = t.job("j1").activity_at.unwrap();
    t.runner.check_stuck(at + STUCK_AFTER_MS - 1);
    assert!(t.sent().is_empty());
    t.runner.check_stuck(at + STUCK_AFTER_MS);
    assert_eq!(
        t.last_sent(),
        Some(Notice::new(
            "Orion - j1: long build",
            "Looks stuck: no activity for 10 minutes. Latest step: Started the build",
            4
        ))
    );
    t.runner.check_stuck(at + 2 * STUCK_AFTER_MS);
    // [Claude] Once per quiet spell.
    assert!(t.sent().is_empty());
    assert_eq!(t.job("j1").status, Status::Working);
    assert_eq!(t.s(0).interrupted(), 0);
    // [Claude] Let a millisecond pass, so that the next note starts a new quiet spell.
    std::thread::sleep(std::time::Duration::from_millis(2));
    t.runner.progress("j1", "Linked").unwrap();
    t.runner.check_stuck(t.job("j1").activity_at.unwrap() + STUCK_AFTER_MS);
    assert_eq!(t.last_sent().unwrap().title, "Orion - j1: long build");
    t.runner.shutdown();
}

#[test]
fn a_session_that_never_starts_fails_the_job_with_its_screen_and_is_closed() {
    let mut t = setup();
    t.start("x");
    assert_eq!(t.s(0).opts.screen_file, t.state.join("screens").join("j1.log"));
    t.report(0, SessionEvent::NoStart("Adding a new directory: /home/alex".into()));
    let job = t.job("j1");
    assert_eq!(job.status, Status::Failed);
    let error = job.error.unwrap();
    assert!(error.contains("didn't start within 60 s"));
    assert!(error.contains(&t.state.join("screens").join("j1.log").display().to_string()));
    assert!(error.contains("Adding a new directory"));
    assert!(t.s(0).closed());
}

#[test]
fn a_warm_session_that_never_starts_is_closed_and_not_restarted_soon() {
    let mut t = Setup {
        warm: true,
        ..Default::default()
    }
    .build();
    t.tick();
    t.report(0, SessionEvent::NoStart("a question".into()));
    assert!(t.s(0).closed());
    t.tick();
    assert_eq!(t.count(), 1);
    assert!(t.runner.list().is_empty());
    t.runner.shutdown();
}

#[test]
fn an_undelivered_message_fails_the_job_and_closes_its_session_and_the_next_message_resumes_it() {
    let mut t = setup();
    t.start("first");
    t.stop(0, "ok");
    t.send("j1", "more");
    t.report(
        0,
        SessionEvent::Undelivered("Claude Code didn't take the message within 30 s.".into()),
    );
    assert_eq!(t.job("j1").status, Status::Failed);
    assert_eq!(
        t.job("j1").error.as_deref(),
        Some("Claude Code didn't take the message within 30 s. Send the message again.")
    );
    assert!(t.s(0).closed());
    t.send("j1", "more");
    assert!(t.s(1).opts.resume);
    assert_eq!(t.s(1).opts.prompt, "more");
}

#[test]
fn a_message_sent_while_the_session_is_still_exiting_goes_to_a_new_session_which_the_old_exit_does_not_fail() {
    let mut t = setup();
    t.start("first");
    t.s(0).state.lock().unwrap().slow_exit = true;
    t.stop(0, "ok");
    t.send("j1", "more");
    t.report(
        0,
        SessionEvent::Undelivered("Claude Code received a different message than the one typed: \"firstmore\".".into()),
    );
    assert!(t.s(0).closed());
    t.send("j1", "more");
    assert_eq!(t.s(0).typed(), ["more"]);
    assert_eq!(t.count(), 2);
    assert!(t.s(1).opts.resume);
    t.exit(0, Some(0));
    assert_eq!(t.job("j1").status, Status::Working);
    t.stop(1, "done");
    assert_eq!(t.job("j1").status, Status::Done);
}

#[test]
fn a_restart_fails_turns_that_were_running() {
    let mut t = setup();
    t.start("x");
    let again = JobRunner::new(RunnerOptions::new(
        Store::new(t.state.join("jobs.json"), "j"),
        fake_factory().0,
        PathBuf::from("/"),
        &t.state,
        channel().0,
    ));
    assert_eq!(again.get("j1").unwrap().status, Status::Failed);
    assert!(again.get("j1").unwrap().error.unwrap().contains("restarted"));
}

#[test]
fn summarize_names_the_full_target() {
    assert_eq!(
        summarize("Edit", Some(&json!({ "file_path": "/a/b.ts" }))),
        "edit /a/b.ts"
    );
    assert_eq!(
        summarize("WebFetch", Some(&json!({ "url": "https://x.y" }))),
        "fetch https://x.y"
    );
    assert_eq!(
        summarize("mcp__x__y", Some(&json!({ "a": 1 }))),
        "use mcp__x__y: {\"a\":1}"
    );
}

#[test]
fn a_warm_session_is_prepared_when_idle_in_the_folder_of_the_latest_job_and_adopted_by_the_next_job_there() {
    let mut t = Setup {
        warm: true,
        ..Default::default()
    }
    .build();
    t.tick();
    assert_eq!(t.runner.warm_for().as_deref(), Some("j1"));
    assert_eq!(t.count(), 1);
    let s = t.s(0);
    // [Claude] Started with no task.
    assert_eq!(s.opts.prompt, "");
    assert_eq!(s.opts.cwd, t.home.join("jobs"));
    assert!(
        s.opts
            .append_system_prompt
            .contains("You are run by Voice Control MCP for the user")
    );
    assert!(!Regex::new(r"\bj1\b").unwrap().is_match(&s.opts.append_system_prompt));

    let job = t.start("which folders are in my home folder?");
    // [Claude] No new process.
    assert_eq!(t.count(), 1);
    assert_eq!(
        t.s(0).typed(),
        [
            "/rename j1: which folders are in my home folder?",
            "which folders are in my home folder?"
        ]
    );
    assert_eq!(job.id, "j1");
    assert_eq!(job.session_id, s.opts.session_id);
    assert_eq!(job.title, "which folders are in my home folder?");
    assert_eq!(t.job("j1").status, Status::Working);
    assert_eq!(t.runner.warm_for(), None);
    t.tick();
    // [Claude] Never warm while a job is busy.
    assert_eq!(t.count(), 1);

    t.stop(0, "Ten folders.");
    assert_eq!(t.job("j1").status, Status::Done);
    t.tick();
    assert_eq!(t.runner.warm_for().as_deref(), Some("j2"));
    assert_eq!(t.count(), 2);
    // [Claude] The session of j1 stays for follow-ups.
    assert!(!t.s(0).closed());

    // [Claude] Start a job somewhere else cold; the warm session for j2 is now stale and gets replaced later.
    let repo = git_repo(&t.home.join("projects/app"));
    let cold = t.runner.start("fix it", Some(&repo.to_string_lossy()), false).unwrap();
    t.pump();
    assert_eq!(cold.id, "j2");
    assert_eq!(t.count(), 3);
    assert_eq!(t.s(2).opts.prompt, "fix it");
    t.stop(2, "Fixed.");
    t.tick();
    assert_eq!(t.runner.warm_for().as_deref(), Some("j3"));
    // [Claude] The stale warm session for j2 was closed.
    assert!(t.s(1).closed());
    // [Claude] The new warm session is in the repository of the latest job.
    let real_repo = real_path(&repo).unwrap();
    assert_eq!(t.count(), 4);
    assert_eq!(t.s(3).opts.cwd, real_repo);

    // [Claude] Adopt the warm session by the next job in that repository.
    let job = t
        .runner
        .start("and test it", Some(&repo.to_string_lossy()), false)
        .unwrap();
    t.pump();
    assert_eq!(job.id, "j3");
    assert_eq!(t.count(), 4);
    assert_eq!(t.s(3).typed(), ["/rename j3: and test it", "and test it"]);
    assert_eq!(t.job("j3").folder, real_repo.to_string_lossy());
    t.stop(3, "Tested.");

    // [Claude] Start a job in the jobs folder cold, because the warm session for j4 is in the repository.
    t.tick();
    assert_eq!(t.runner.warm_for().as_deref(), Some("j4"));
    assert_eq!(t.count(), 5);
    let home_job = t.start("which folders are in my home folder?");
    assert_eq!(home_job.id, "j4");
    assert_eq!(t.count(), 6);
    assert_eq!(t.s(5).opts.prompt, "which folders are in my home folder?");
    t.runner.shutdown();
}

#[test]
fn a_warm_session_starts_in_the_jobs_folder_when_the_folder_of_the_latest_job_is_gone() {
    let mut t = Setup {
        warm: true,
        ..Default::default()
    }
    .build();
    let gone = t.home.join("projects/gone");
    std::fs::create_dir_all(&gone).unwrap();
    t.runner
        .start("look around", Some(&gone.to_string_lossy()), false)
        .unwrap();
    t.pump();
    t.stop(0, "Done.");
    std::fs::remove_dir_all(&gone).unwrap();
    t.tick();
    assert_eq!(t.runner.warm_for().as_deref(), Some("j2"));
    assert_eq!(t.s(1).opts.cwd, t.home.join("jobs"));
    t.runner.shutdown();
}

#[test]
fn a_warm_session_ignores_events_before_adoption_and_backs_off_after_an_unused_exit() {
    let mut t = Setup {
        warm: true,
        ..Default::default()
    }
    .build();
    t.tick();
    t.stop(0, "stray");
    assert!(t.runner.list().is_empty());
    t.exit(0, Some(1));
    t.tick();
    // [Claude] Backed off, not restarted in a loop.
    assert_eq!(t.runner.warm_for(), None);
    assert_eq!(t.count(), 1);
    assert_eq!(t.start("cold then").id, "j1");
    assert_eq!(t.s(1).opts.prompt, "cold then");
    t.runner.shutdown();
}

#[test]
fn a_turn_that_fails_with_an_api_error_fails_the_job_tells_alex_and_closes_the_session() {
    let mut t = notifying();
    t.start("add a rule");
    t.event(
        0,
        json!({ "hook_event_name": "UserPromptSubmit", "prompt": "add a rule" }),
    );
    t.event(0, json!({ "hook_event_name": "StopFailure", "error": "authentication_failed", "last_assistant_message": "Login expired · Please run /login" }));
    let job = t.job("j1");
    assert_eq!(job.status, Status::Failed);
    assert!(
        Regex::new(r"not logged in.*/login.*Login expired")
            .unwrap()
            .is_match(&job.error.unwrap())
    );
    assert!(t.s(0).closed());
    assert_eq!(t.last_sent().unwrap().title, "Orion - j1: add a rule");
    // [Claude] The next message starts a new process.
    t.send("j1", "again");
    assert_eq!(t.count(), 2);
    assert!(t.s(1).opts.resume);
    assert_eq!(t.job("j1").status, Status::Working);
    t.runner.shutdown();
}

#[test]
fn a_taken_turn_that_goes_idle_without_stop_fails_and_an_idle_prompt_before_the_turn_is_taken_does_not() {
    let mut t = setup();
    t.start("x");
    t.event(
        0,
        json!({ "hook_event_name": "Notification", "notification_type": "idle_prompt" }),
    );
    assert_eq!(t.job("j1").status, Status::Working);
    t.event(0, json!({ "hook_event_name": "UserPromptSubmit", "prompt": "x" }));
    t.event(
        0,
        json!({ "hook_event_name": "Notification", "notification_type": "permission_prompt" }),
    );
    assert_eq!(t.job("j1").status, Status::Working);
    t.event(
        0,
        json!({ "hook_event_name": "Notification", "notification_type": "idle_prompt" }),
    );
    assert_eq!(t.job("j1").status, Status::Failed);
    assert!(t.job("j1").error.unwrap().contains("without finishing it"));
    assert!(t.s(0).closed());
}

#[test]
fn an_idle_prompt_after_a_finished_turn_changes_nothing() {
    let mut t = setup();
    t.start("x");
    t.event(0, json!({ "hook_event_name": "UserPromptSubmit", "prompt": "x" }));
    t.stop(0, "ok");
    t.event(
        0,
        json!({ "hook_event_name": "Notification", "notification_type": "idle_prompt" }),
    );
    assert_eq!(t.job("j1").status, Status::Done);
    assert!(!t.s(0).closed());
}

fn bash(id: &str) -> Value {
    json!({ "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_input": { "command": "hugo server", "run_in_background": true }, "tool_response": { "stdout": "", "backgroundTaskId": id } })
}
fn agent(id: &str) -> Value {
    json!({ "hook_event_name": "PostToolUse", "tool_name": "Agent", "tool_input": { "prompt": "p", "run_in_background": true }, "tool_response": { "isAsync": true, "status": "async_launched", "agentId": id } })
}
fn ended(id: &str) -> Value {
    json!({ "hook_event_name": "UserPromptSubmit", "prompt": format!("<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>\n</task-notification>") })
}
fn prompt(text: &str) -> Value {
    json!({ "hook_event_name": "UserPromptSubmit", "prompt": text })
}
fn stop_event(reply: &str) -> Value {
    json!({ "hook_event_name": "Stop", "last_assistant_message": reply })
}

#[test]
fn a_job_with_background_tasks_finishes_once_after_the_last_task_ends_with_all_its_replies() {
    let mut t = notifying();
    t.start("x");
    t.event(0, prompt("x"));
    t.event(0, bash("b1"));
    t.event(0, agent("a1"));
    // [Claude] During the turn.
    t.event(0, ended("a1"));
    t.event(0, stop_event("the real report"));
    assert_eq!(t.job("j1").status, Status::Working);
    assert_eq!(
        t.job("j1").auto_step.unwrap().note,
        "waiting for its background tasks to end"
    );
    // [Claude] Waiting at the prompt for the background task is not a turn that ended unreported.
    t.event(
        0,
        json!({ "hook_event_name": "Notification", "notification_type": "idle_prompt" }),
    );
    assert_eq!(t.job("j1").status, Status::Working);
    t.event(0, ended("b1"));
    t.event(0, stop_event("the server stopped"));
    let job = t.job("j1");
    assert_eq!(job.status, Status::Done);
    assert_eq!(job.last_reply.as_deref(), Some("the real report\n\nthe server stopped"));
    assert_eq!(job.turns, 1);
    assert_eq!(job.background, None);
    let finished: Vec<String> = t
        .sent()
        .into_iter()
        .map(|n| n.message)
        .filter(|m| m.starts_with("Finished"))
        .collect();
    assert_eq!(finished.len(), 1);
    t.runner.shutdown();
}

#[test]
fn a_background_task_stopped_with_task_stop_counts_as_ended_and_a_question_is_read_from_the_reply_that_asks_it() {
    let mut t = setup();
    t.start("x");
    t.event(0, prompt("x"));
    t.event(0, bash("b1"));
    t.event(0, stop_event("Done.\nQUESTION: Push it?"));
    assert_eq!(t.job("j1").status, Status::Working);
    // [Claude] The late report of a task Voice Control MCP does not know.
    t.event(0, ended("unknown"));
    t.event(0, json!({ "hook_event_name": "PostToolUse", "tool_name": "TaskStop", "tool_input": { "task_id": "b1" }, "tool_response": { "message": "stopped" } }));
    t.event(0, stop_event("Stopped the server."));
    let job = t.job("j1");
    assert_eq!(job.status, Status::Question);
    assert_eq!(question_in(&job.last_reply.unwrap()).as_deref(), Some("Push it?"));
}

#[test]
fn the_report_of_a_background_task_that_ends_after_the_job_stopped_starts_no_turn() {
    let mut t = setup();
    t.start("x");
    t.event(0, prompt("x"));
    t.event(0, bash("b1"));
    t.runner.stop(Some("j1")).unwrap();
    t.event(0, ended("b1"));
    t.event(0, stop_event("the server stopped"));
    let job = t.job("j1");
    assert_eq!(job.status, Status::Stopped);
    assert_eq!(job.last_reply.as_deref(), Some("Stopped on request."));
    assert_eq!(job.background, None);
    // [Claude] A prompt typed at claude.ai/code still starts a new turn.
    t.event(0, prompt("more"));
    assert_eq!(t.job("j1").status, Status::Working);
}

#[test]
fn the_hand_back_of_a_subagent_run_in_the_background_counts_as_its_end() {
    let mut t = setup();
    t.start("x");
    t.event(0, prompt("x"));
    t.event(0, agent("a1"));
    t.event(0, stop_event("Waiting for the agent."));
    assert_eq!(t.job("j1").status, Status::Working);
    t.event(
        0,
        prompt("<agent-message from=\"a1\">\n[Subagent hand-back] report\n</agent-message>"),
    );
    t.event(0, stop_event("Done."));
    let job = t.job("j1");
    assert_eq!(job.status, Status::Done);
    assert_eq!(job.last_reply.as_deref(), Some("Waiting for the agent.\n\nDone."));
    assert_eq!(job.background, None);
}

#[test]
fn stopping_a_job_forgets_its_background_tasks_so_the_next_turn_does_not_wait_for_them() {
    let mut t = setup();
    t.start("x");
    t.event(0, prompt("x"));
    t.event(0, agent("a1"));
    t.event(0, stop_event("Waiting for the agent."));
    t.runner.stop(Some("j1")).unwrap();
    assert_eq!(t.job("j1").background, None);
    t.event(0, prompt("more"));
    t.event(0, stop_event("Here is more."));
    assert_eq!(t.job("j1").status, Status::Done);
    assert_eq!(t.job("j1").last_reply.as_deref(), Some("Here is more."));
}

#[test]
fn the_background_tasks_of_a_session_are_forgotten_when_it_exits() {
    let mut t = setup();
    t.start("x");
    t.event(0, prompt("x"));
    t.event(0, bash("b1"));
    t.exit(0, Some(0));
    assert_eq!(t.job("j1").background, None);
    assert_eq!(t.job("j1").status, Status::Failed);
}

#[test]
fn a_turn_cut_off_by_a_restart_fails_the_job_and_tells_alex() {
    let mut t = notifying();
    t.start("long work");
    // [Claude] Start a second runner on the same jobs file without closing the first, like a daemon that was killed.
    let again = Setup {
        notify: true,
        home: Some(t.home.clone()),
        state: Some(t.state.clone()),
        ..Default::default()
    }
    .build();
    assert_eq!(again.job("j1").status, Status::Failed);
    assert_eq!(
        again.last_sent(),
        Some(Notice::new(
            "Orion - j1: long work",
            "Failed: Voice Control MCP restarted during this turn. Send the message again to carry on.",
            4
        ))
    );
    t.runner.shutdown();
}

#[test]
fn a_signal_not_understood_fails_a_busy_job_with_the_reason_and_is_reported_for_an_idle_one() {
    let mut t = notifying();
    t.start("x");
    t.event(
        0,
        json!({ "hook_event_name": "Notification", "notification_type": "auth_success" }),
    );
    t.event(0, json!({ "hook_event_name": "SessionStart" }));
    assert_eq!(t.job("j1").status, Status::Working);
    t.event(0, json!({ "hook_event_name": "Notification", "notification_type": "elicitation_dialog", "message": "Server wants input" }));
    assert_eq!(t.job("j1").status, Status::Failed);
    assert!(
        t.job("j1")
            .error
            .unwrap()
            .contains("doesn't understand: a notification of type elicitation_dialog: Server wants input")
    );
    assert_eq!(t.last_sent().unwrap().title, "Orion - j1: x");
    assert!(t.s(0).closed());

    t.send("j1", "again");
    t.event(1, json!({ "hook_event_name": "BrandNewHook" }));
    assert!(t.job("j1").error.unwrap().contains("a hook event named BrandNewHook"));

    t.send("j1", "once more");
    t.report(2, SessionEvent::Unreadable("garbage".into()));
    assert!(t.job("j1").error.unwrap().contains("an unreadable event: garbage"));

    t.send("j1", "last");
    t.stop(3, "ok");
    t.sent.lock().unwrap().clear();
    t.runner.take_notices();
    t.event(3, json!({ "hook_event_name": "BrandNewHook" }));
    assert_eq!(t.job("j1").status, Status::Done);
    assert_eq!(t.last_sent().unwrap().title, "Orion - j1: x");
    assert!(
        t.runner
            .take_notices()
            .join(" ")
            .contains("doesn't understand: a hook event named BrandNewHook")
    );
    t.runner.shutdown();
}

fn counting_restart(count: &Arc<Mutex<u32>>) -> Box<dyn FnOnce() + Send> {
    let count = count.clone();
    Box::new(move || *count.lock().unwrap() += 1)
}

#[test]
fn a_requested_restart_waits_until_no_job_is_busy() {
    let mut t = setup();
    t.start("x");
    let restarts = Arc::new(Mutex::new(0));
    t.runner.restart_when_idle(counting_restart(&restarts));
    assert_eq!(*restarts.lock().unwrap(), 0);
    assert!(err(t.runner.start("y", None, false)).contains("still busy"));
    t.stop(0, "ok");
    assert_eq!(*restarts.lock().unwrap(), 1);
    t.runner.shutdown();
}

#[test]
fn a_new_job_during_a_pending_restart_is_held_and_the_next_daemon_runs_it() {
    let mut t = setup();
    t.runner.restart_when_idle(Box::new(|| {}));
    let job = t.start("held work");
    assert_eq!(job.status, Status::Held);
    assert_eq!(t.count(), 0);
    assert!(
        err(t.runner.start("another", None, false))
            .contains("holding \"held work\" until Voice Control MCP has restarted")
    );
    t.runner.shutdown();
    let next = Setup {
        transcripts: false,
        home: Some(t.home.clone()),
        state: Some(t.state.clone()),
        ..Default::default()
    }
    .build();
    assert_eq!(next.job("j1").status, Status::Working);
    assert_eq!(next.job("j1").held_message, None);
    assert_eq!(next.s(0).opts.prompt, "held work");
    assert!(!next.s(0).opts.resume);
}

#[test]
fn a_message_during_a_pending_restart_is_held_and_the_next_daemon_resumes_the_job_with_it() {
    let mut t = setup();
    t.start("x");
    t.stop(0, "ok");
    t.runner.restart_when_idle(Box::new(|| {}));
    assert_eq!(t.send("j1", "more").0.status, Status::Held);
    t.runner.shutdown();
    let next = Setup {
        home: Some(t.home.clone()),
        state: Some(t.state.clone()),
        ..Default::default()
    }
    .build();
    assert_eq!(next.job("j1").status, Status::Working);
    assert_eq!(next.s(0).opts.prompt, "more");
    assert!(next.s(0).opts.resume);
}

#[test]
fn a_held_job_can_be_stopped() {
    let mut t = setup();
    t.runner.restart_when_idle(Box::new(|| {}));
    t.start("held work");
    assert_eq!(t.runner.stop(None).unwrap().status, Status::Stopped);
    assert_eq!(t.job("j1").held_message, None);
}

#[test]
fn a_requested_restart_with_no_busy_job_happens_at_once() {
    let mut t = setup();
    let restarts = Arc::new(Mutex::new(0));
    t.runner.restart_when_idle(counting_restart(&restarts));
    assert_eq!(*restarts.lock().unwrap(), 1);
}

#[test]
fn the_folder_of_a_job_is_marked_as_trusted_before_claude_code_starts_and_a_failure_to_do_so_fails_the_job() {
    let mut t = Setup {
        trust: true,
        ..Default::default()
    }
    .build();
    let config = t.home.join(".claude.json");
    t.start("x");
    let key = t.home.join("jobs").to_string_lossy().replace('\\', "/");
    let projects: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert_eq!(projects["projects"][&key]["hasTrustDialogAccepted"], json!(true));
    t.stop(0, "Done.");
    std::fs::write(&config, "not json").unwrap();
    std::fs::create_dir(t.home.join("notes")).unwrap();
    assert!(err(t.runner.start("y", Some("~/notes"), false)).contains("could not mark"));
    assert_eq!(t.job("j2").status, Status::Failed);
    assert_eq!(t.count(), 1);
}

#[test]
fn a_notification_about_work_of_a_chat_is_titled_with_the_name_of_the_chat() {
    let mut t = notifying();
    t.start("tidy up");
    let chat = crate::store::Chat {
        id: "0f8e2c1a-3b4d-4e5f-8a9b-0c1d2e3f4a5b".into(),
        name: "Plans for the weekend".into(),
    };
    t.runner.set_chat("j1", &chat);
    t.stop(0, "Tidied.");
    assert_eq!(
        t.last_sent(),
        Some(Notice::new("Orion - Plans for the weekend", "Finished. Tidied.", 3))
    );
    t.runner.shutdown();
}
