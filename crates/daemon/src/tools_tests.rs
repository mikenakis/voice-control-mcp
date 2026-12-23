// [Claude] The tests of the actions, against a job runner with fake sessions.

use super::*;
use crate::jobs::RunnerOptions;
use crate::session::{HookEvent, SessionEvent};
use crate::store::Store;
use crate::test_support::{FakeSession, fake_factory, temp_dir};
use serde_json::json;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

struct Harness {
    runner: Arc<Mutex<JobRunner>>,
    sessions: Arc<Mutex<Vec<FakeSession>>>,
    home: PathBuf,
    waits: Arc<dyn Fn(&str) -> u64 + Send + Sync>,
}

/// [Claude] Returns a harness whose actions wait as `waits` says (default: as long as in use).
fn setup(waits: Option<fn(&str) -> u64>) -> Harness {
    let home = temp_dir();
    let state = temp_dir();
    let (factory, sessions) = fake_factory();
    let (tx, rx) = channel::<(u64, SessionEvent)>();
    let mut o = RunnerOptions::new(
        Store::new(state.join("jobs.json"), "j"),
        factory,
        home.clone(),
        &state,
        tx,
    );
    o.has_transcript = Some(Box::new(|_| true));
    let runner = Arc::new(Mutex::new(JobRunner::new(o)));
    // [Claude] Hand the reports of the sessions to the runner, as the dispatcher of the daemon does.
    let dispatched = runner.clone();
    std::thread::spawn(move || {
        for (serial, event) in rx {
            dispatched.lock().unwrap().on_session_event(serial, event);
        }
    });
    let waits: Arc<dyn Fn(&str) -> u64 + Send + Sync> = match waits {
        Some(w) => Arc::new(w),
        None => Arc::new(voice_control_shared::protocol::tool_wait_seconds),
    };
    Harness {
        runner,
        sessions,
        home,
        waits,
    }
}

impl Harness {
    fn call(&self, name: &str, args: Value) -> ToolResult {
        run_tool(&self.runner, name, args.as_object().unwrap(), &*self.waits)
    }
    fn text(&self, name: &str, args: Value) -> String {
        self.call(name, args).text
    }
    fn s(&self, i: usize) -> FakeSession {
        self.sessions.lock().unwrap()[i].clone()
    }
    fn last(&self) -> usize {
        self.sessions.lock().unwrap().len() - 1
    }
    fn event(&self, i: usize, v: Value) {
        let serial = self.s(i).serial;
        self.runner
            .lock()
            .unwrap()
            .on_session_event(serial, SessionEvent::Event(HookEvent::from_json(v)));
    }
    fn stop(&self, i: usize, reply: &str) {
        self.event(i, json!({ "hook_event_name": "Stop", "last_assistant_message": reply }));
    }
    fn current(&self) -> Job {
        self.runner.lock().unwrap().current().unwrap()
    }
}

fn no_wait(_: &str) -> u64 {
    0
}

/// [Claude] Returns the reference that a reply gives, like "orion.kqfa".
fn ref_in(text: &str) -> String {
    Regex::new(r"\(Ref ([a-z]+\.[a-z]+)\.\)")
        .unwrap()
        .captures(text)
        .unwrap()[1]
        .to_string()
}

#[test]
fn send_to_claude_code_says_whether_a_message_for_the_current_work_was_queued_or_sent() {
    let t = setup(Some(no_wait));
    t.call("send_to_claude_code", json!({ "message": "tidy my downloads" }));
    let queued = t.text("send_to_claude_code", json!({ "message": "and the desktop" }));
    assert_eq!(
        queued,
        "Queued for Orion, which was busy: it takes the message in after its current step, or once its current work is done. It's working on it."
    );
    assert_eq!(t.s(0).typed(), ["and the desktop"]);
    t.stop(0, "Tidied.");
    assert_eq!(
        t.text("send_to_claude_code", json!({ "message": "thanks, now empty the bin" })),
        "Sent to Orion. It's working on it."
    );
}

#[test]
fn a_whole_voice_flow_never_names_a_job_number() {
    let t = setup(Some(no_wait));
    let said = Mutex::new(Vec::<String>::new());
    let say = |name: &str, args: Value| {
        let r = t.call(name, args);
        said.lock().unwrap().push(r.text.clone());
        r
    };
    assert_eq!(
        say("anything_waiting", json!({})).text,
        "Nothing needs you. Nothing has been sent to Orion yet."
    );
    assert_eq!(
        say("send_to_claude_code", json!({ "message": "tidy my downloads" })).text,
        "Sent to Orion as new work, in the jobs folder. It's working on it."
    );
    assert_eq!(
        say("send_to_claude_code", json!({ "message": "another", "new_work": true })).text,
        "Orion is still busy with: tidy my downloads. It does one thing at a time: wait for it, or stop it first."
    );

    let job = t.current();
    let wait = t
        .runner
        .lock()
        .unwrap()
        .request_permission(
            &job.id,
            &json!({ "tool_name": "Bash", "tool_input": { "command": "rm ~/Downloads/old.zip" } }),
        )
        .unwrap();
    let first = question_ref(&t.current()).unwrap();
    assert!(Regex::new(r"^orion\.[a-z]{4}$").unwrap().is_match(&first));
    assert_eq!(
        say("anything_waiting", json!({})).text,
        format!(
            "Orion is waiting for a yes or no. It wants to run the command: rm ~/Downloads/old.zip. (Ref {first}.)"
        )
    );
    assert!(say("answer", json!({ "ref": first, "answer": "hmm, maybe" })).is_error);
    // [Claude] No question named.
    assert!(say("answer", json!({ "answer": "yes" })).is_error);
    assert_eq!(
        say("answer", json!({ "ref": first, "answer": "Yes, go ahead" })).text,
        "Told Orion yes. It's carrying on."
    );
    assert_eq!(wait.decision.recv().unwrap(), crate::jobs::Decision::Allow);
    // The app sends the same call again: ignored.
    assert_eq!(
        say("answer", json!({ "ref": first, "answer": "Yes, go ahead" })).text,
        "Ignored: that question is already answered or no longer asked. Orion is working on: tidy my downloads. Last activity less than a minute ago."
    );

    // A yes meant for an earlier question doesn't answer the next one.
    let second = t
        .runner
        .lock()
        .unwrap()
        .request_permission(
            &job.id,
            &json!({ "tool_name": "Bash", "tool_input": { "command": "rm -r ~/Downloads/tmp" } }),
        )
        .unwrap();
    let second_ref = ref_in(&say("get_status", json!({})).text);
    assert_ne!(second_ref, first);
    assert!(
        say("answer", json!({ "ref": first, "answer": "yes" }))
            .text
            .starts_with("Ignored: ")
    );
    assert_eq!(
        say(
            "answer",
            json!({ "ref": format!(" {} ", second_ref.to_uppercase()), "answer": "no" })
        )
        .text,
        "Told Orion no. It won't do that."
    );
    assert!(matches!(
        second.decision.recv().unwrap(),
        crate::jobs::Decision::Deny { .. }
    ));

    t.stop(0, "Removed one old file.");
    assert_eq!(
        say("get_status", json!({})).text,
        "Orion finished. Removed one old file."
    );

    assert_eq!(
        say("send_to_claude_code", json!({ "message": "and the desktop" })).text,
        "Sent to Orion. It's working on it."
    );
    t.stop(
        0,
        "Which folder on the desktop?\nQUESTION: The screenshots folder or all of it?",
    );
    let asked = say("anything_waiting", json!({})).text;
    assert_eq!(
        asked,
        format!(
            "Orion wrote: Which folder on the desktop?\n\nThen it asked: The screenshots folder or all of it? (Ref {}.)",
            ref_in(&asked)
        )
    );
    assert_eq!(
        say(
            "answer",
            json!({ "ref": ref_in(&asked), "answer": "just the screenshots" })
        )
        .text,
        "Sent your answer to Orion. It's working on it."
    );
    assert!(
        say(
            "answer",
            json!({ "ref": ref_in(&asked), "answer": "just the screenshots" })
        )
        .text
        .starts_with("Ignored")
    );
    assert_eq!(t.s(0).typed(), ["and the desktop", "just the screenshots"]);
    let job_number = Regex::new(r"\bj\d").unwrap();
    for text in said.lock().unwrap().iter() {
        assert!(!job_number.is_match(text), "{text}");
    }
}

#[test]
fn new_work_replaces_the_current_work_and_the_older_job_is_deleted() {
    let t = setup(Some(no_wait));
    t.call("send_to_claude_code", json!({ "message": "first thing" }));
    let old = t.current();
    t.stop(0, "Done.");
    assert_eq!(
        t.text(
            "send_to_claude_code",
            json!({ "message": "second thing", "new_work": true })
        ),
        "Sent to Orion as new work, in the jobs folder. It's working on it."
    );
    assert_eq!(
        t.runner
            .lock()
            .unwrap()
            .list()
            .iter()
            .map(|j| j.title.clone())
            .collect::<Vec<_>>(),
        ["second thing"]
    );
    assert!(t.runner.lock().unwrap().get(&old.id).is_err());
    assert!(t.s(0).closed());
    assert_eq!(t.s(1).opts.prompt, "second thing");
    // [Claude] A late event of the old session changes nothing.
    t.stop(0, "Late.");
    assert!(
        t.text("get_status", json!({}))
            .starts_with("Orion is working on: second thing.")
    );
}

#[test]
fn a_message_for_another_folder_than_that_of_the_current_work_starts_new_work_there() {
    let t = setup(Some(no_wait));
    std::fs::create_dir(t.home.join("notes")).unwrap();
    t.call("send_to_claude_code", json!({ "message": "first" }));
    t.stop(0, "Done.");
    assert_eq!(
        t.text(
            "send_to_claude_code",
            json!({ "message": "in notes", "folder": "~/notes" })
        ),
        "Sent to Orion as new work, in ~/notes. It's working on it."
    );
    t.stop(t.last(), "Done.");
    assert_eq!(
        t.text(
            "send_to_claude_code",
            json!({ "message": "more in notes", "folder": "~/notes" })
        ),
        "Sent to Orion. It's working on it."
    );
    assert_eq!(t.runner.lock().unwrap().list().len(), 1);
}

#[test]
fn send_to_claude_code_answers_at_once_with_the_default_waits() {
    let t = setup(None);
    let t0 = Instant::now();
    assert_eq!(
        t.text("send_to_claude_code", json!({ "message": "which folders?" })),
        "Sent to Orion as new work, in the jobs folder. It's working on it."
    );
    t.stop(0, "Ten folders.");
    assert_eq!(
        t.text("send_to_claude_code", json!({ "message": "again?" })),
        "Sent to Orion. It's working on it."
    );
    assert!(t0.elapsed() < Duration::from_secs(1));
}

fn wait_five(name: &str) -> u64 {
    if name == "wait_for_machine" { 5 } else { 0 }
}

#[test]
fn only_wait_for_machine_waits_and_get_status_answers_at_once() {
    let t = setup(Some(wait_five));
    t.call("send_to_claude_code", json!({ "message": "slow one" }));
    assert_eq!(
        t.text("get_status", json!({})),
        "Orion is working on: slow one. Last activity less than a minute ago."
    );
    let (runner, serial) = (t.runner.clone(), t.s(0).serial);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        let stop = HookEvent::from_json(json!({ "hook_event_name": "Stop", "last_assistant_message": "Done." }));
        runner
            .lock()
            .unwrap()
            .on_session_event(serial, SessionEvent::Event(stop));
    });
    let t0 = Instant::now();
    assert_eq!(t.text("wait_for_machine", json!({})), "Orion finished. Done.");
    assert!(t0.elapsed() < Duration::from_secs(2));
}

#[test]
fn get_status_answers_while_a_wait_for_machine_is_going() {
    let t = Arc::new(setup(Some(wait_five)));
    t.call("send_to_claude_code", json!({ "message": "slow one" }));
    let waiter = t.clone();
    let waiting = std::thread::spawn(move || waiter.text("wait_for_machine", json!({})));
    std::thread::sleep(Duration::from_millis(50));
    let t0 = Instant::now();
    assert!(
        t.text("get_status", json!({}))
            .starts_with("Orion is working on: slow one.")
    );
    assert!(t0.elapsed() < Duration::from_millis(200));
    t.stop(0, "Done.");
    assert_eq!(waiting.join().unwrap(), "Orion finished. Done.");
}

#[test]
fn a_working_machine_is_described_with_its_latest_note_and_the_time_since_its_last_activity() {
    let t = setup(None);
    let job = t.runner.lock().unwrap().start("build it", None, false).unwrap();
    let job = t.runner.lock().unwrap().progress(&job.id, "Built the parser.").unwrap();
    let at = job.activity_at.unwrap();
    assert_eq!(
        describe(&job, at + 30_000, None),
        "Orion is working on: build it. Latest step: Built the parser. Last activity less than a minute ago. (Heard up to step 1.)"
    );
    assert_eq!(
        describe(&job, at + 60_000, None),
        "Orion is working on: build it. Latest step: Built the parser. Last activity 1 minute ago. (Heard up to step 1.)"
    );
    assert_eq!(spoken_duration(125 * 60_000), "2 hours and 5 minutes");
    assert_eq!(spoken_duration(60 * 60_000), "1 hour");
}

#[test]
fn steps_only_those_not_heard_yet_and_an_automatic_step_only_when_newer_than_the_notes() {
    let t = setup(None);
    let id = t.runner.lock().unwrap().start("build it", None, false).unwrap().id;
    t.event(
        0,
        json!({ "hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": { "file_path": "/p/spec.md" } }),
    );
    t.runner.lock().unwrap().progress(&id, "Read the spec").unwrap();
    t.runner.lock().unwrap().progress(&id, "Planned the work").unwrap();
    let notes = |after: Option<u64>| {
        new_steps(&t.current(), after)
            .into_iter()
            .map(|s| s.note)
            .collect::<Vec<_>>()
    };
    assert_eq!(notes(None), ["Planned the work"]);
    // [Claude] The older automatic step is left out.
    assert_eq!(notes(Some(0)), ["Read the spec", "Planned the work"]);
    assert_eq!(notes(Some(2)), ["Planned the work"]);
    t.event(
        0,
        json!({ "hook_event_name": "PreToolUse", "tool_name": "Edit", "tool_input": { "file_path": "/p/parser.ts" } }),
    );
    assert_eq!(notes(Some(2)), ["Planned the work", "editing parser.ts"]);
    assert!(notes(Some(4)).is_empty());
    let job = t.current();
    let at = job.activity_at.unwrap();
    assert_eq!(
        describe(&job, at, Some(2)),
        "Orion is working on: build it. New steps: Planned the work. Editing parser.ts. Last activity less than a minute ago. (Heard up to step 4.)"
    );
    assert_eq!(
        describe(&job, at, Some(4)),
        "Orion is working on: build it. Last activity less than a minute ago. (Heard up to step 4.)"
    );
    assert_eq!(step_number(Some(&json!("step 7"))), Some(7));
    assert_eq!(step_number(Some(&json!(7))), Some(7));
    assert_eq!(step_number(None), None);
}

fn wait_one(name: &str) -> u64 {
    if name == "wait_for_machine" { 1 } else { 0 }
}

#[test]
fn steps_do_not_end_a_wait_and_a_wait_that_runs_out_tells_no_steps() {
    let t = setup(Some(wait_one));
    t.call("send_to_claude_code", json!({ "message": "slow one" }));
    let id = t.current().id;
    t.runner.lock().unwrap().progress(&id, "Read the spec").unwrap();
    let (runner, serial) = (t.runner.clone(), t.s(0).serial);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        runner.lock().unwrap().progress(&id, "Wrote the parser").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let tool = json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": { "command": "npm test", "description": "Run the tests" } });
        runner
            .lock()
            .unwrap()
            .on_session_event(serial, SessionEvent::Event(HookEvent::from_json(tool)));
    });
    let t0 = Instant::now();
    assert_eq!(
        t.text("wait_for_machine", json!({})),
        "Nothing yet: Orion is still working. Call the tool wait again to keep waiting."
    );
    assert!(t0.elapsed() >= Duration::from_secs(1));
    assert_eq!(
        t.text("get_status", json!({ "after": 1 })),
        "Orion is working on: slow one. New steps: Wrote the parser. Run the tests. Last activity less than a minute ago. (Heard up to step 3.)"
    );
    assert_eq!(
        t.text("get_status", json!({ "after": 3 })),
        "Orion is working on: slow one. Last activity less than a minute ago. (Heard up to step 3.)"
    );
}

#[test]
fn a_follow_up_that_is_still_working_reports_its_new_steps() {
    let t = setup(Some(no_wait));
    t.call("send_to_claude_code", json!({ "message": "first" }));
    let id = t.current().id;
    t.runner.lock().unwrap().progress(&id, "Old step").unwrap();
    t.stop(0, "Done.");
    assert_eq!(
        t.text("send_to_claude_code", json!({ "message": "more" })),
        "Sent to Orion. It's working on it. (Heard up to step 1.)"
    );
    t.runner.lock().unwrap().progress(&id, "New step").unwrap();
    assert_eq!(
        t.text("get_status", json!({ "after": 1 })),
        "Orion is working on: first. Latest step: New step. Last activity less than a minute ago. (Heard up to step 2.)"
    );
}

#[test]
fn errors_are_spoken_not_thrown() {
    let t = setup(None);
    assert_eq!(
        t.call("get_status", json!({})),
        ToolResult::error("Nothing has been sent to Orion yet.")
    );
    assert!(
        t.call("send_to_claude_code", json!({ "message": "x", "folder": "/etc" }))
            .is_error
    );
}

#[test]
fn a_notice_is_told_once_at_the_next_anything_waiting() {
    let t = setup(Some(no_wait));
    t.runner
        .lock()
        .unwrap()
        .add_notice("Claude Code was updated from 1 to 2.".into());
    assert_eq!(
        t.text("anything_waiting", json!({})),
        "Claude Code was updated from 1 to 2. Nothing needs you. Nothing has been sent to Orion yet."
    );
    assert_eq!(
        t.text("anything_waiting", json!({})),
        "Nothing needs you. Nothing has been sent to Orion yet."
    );
}

#[test]
fn stop_stops_the_machine_answering_no_to_its_question_frees_it_and_is_safe_to_repeat() {
    let t = setup(Some(no_wait));
    assert_eq!(
        t.text("stop", json!({})),
        "Orion isn't working on anything, so there is nothing to stop."
    );
    t.call("send_to_claude_code", json!({ "message": "something slow" }));
    let id = t.current().id;
    let wait = t
        .runner
        .lock()
        .unwrap()
        .request_permission(
            &id,
            &json!({ "tool_name": "Bash", "tool_input": { "command": "sudo reboot" } }),
        )
        .unwrap();
    assert_eq!(
        t.text("stop", json!({})),
        "Stopped Orion. It can take new work now, or carry on with this work when you send it more."
    );
    assert_eq!(
        wait.decision.recv().unwrap(),
        crate::jobs::Decision::Deny {
            message: "Alex stopped this job.".into()
        }
    );
    assert_eq!(t.s(0).interrupted(), 1);
    assert_eq!(t.text("stop", json!({})), "Orion is already stopped.");
    assert_eq!(t.s(0).interrupted(), 1);
    // [Claude] The Stop hook after Esc doesn't undo "stopped".
    t.stop(0, "Interrupted.");
    assert_eq!(t.text("get_status", json!({})), "Orion was stopped.");
    assert!(
        t.text(
            "send_to_claude_code",
            json!({ "message": "something else", "new_work": true })
        )
        .starts_with("Sent to Orion as new work")
    );
    t.stop(t.last(), "Done.");
    assert_eq!(
        t.text("stop", json!({})),
        "Orion isn't working on anything, so there is nothing to stop."
    );
}

/// [Claude] Sends `message` to Orion after 300 ms, as a call of send_to_claude_code that arrives after a wait, and ends
/// [Claude] the turn that it starts with `reply` 200 ms later.
fn send_late(t: &Arc<Harness>, args: Value, reply: &'static str) -> std::thread::JoinHandle<()> {
    let t = t.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        t.call("send_to_claude_code", args);
        std::thread::sleep(Duration::from_millis(200));
        t.stop(t.last(), reply);
    })
}

#[test]
fn a_wait_that_arrives_before_new_work_waits_for_the_new_work() {
    let t = Arc::new(setup(Some(wait_five)));
    t.call("send_to_claude_code", json!({ "message": "first" }));
    t.stop(0, "Old result.");
    assert_eq!(t.text("get_status", json!({})), "Orion finished. Old result.");
    let sender = send_late(&t, json!({ "message": "second", "new_work": true }), "New result.");
    assert_eq!(t.text("wait_for_machine", json!({})), "Orion finished. New result.");
    sender.join().unwrap();
}

#[test]
fn a_wait_that_arrives_before_a_follow_up_waits_for_the_follow_up() {
    let t = Arc::new(setup(Some(wait_five)));
    t.call("send_to_claude_code", json!({ "message": "first" }));
    t.stop(0, "Old result.");
    assert_eq!(t.text("wait_for_machine", json!({})), "Orion finished. Old result.");
    let sender = send_late(&t, json!({ "message": "more" }), "New result.");
    assert_eq!(t.text("wait_for_machine", json!({})), "Orion finished. New result.");
    sender.join().unwrap();
}

#[test]
fn a_wait_that_arrives_before_the_first_work_waits_for_it() {
    let t = Arc::new(setup(Some(wait_five)));
    let sender = send_late(&t, json!({ "message": "first" }), "First result.");
    assert_eq!(t.text("wait_for_machine", json!({})), "Orion finished. First result.");
    sender.join().unwrap();
}

#[test]
fn a_wait_after_the_send_tells_a_new_outcome_at_once_and_an_outcome_already_told_after_the_grace() {
    let t = setup(Some(wait_five));
    t.call("send_to_claude_code", json!({ "message": "first" }));
    t.stop(0, "Done.");
    let t0 = Instant::now();
    assert_eq!(t.text("wait_for_machine", json!({})), "Orion finished. Done.");
    assert!(t0.elapsed() < Duration::from_millis(500));
    let t0 = Instant::now();
    assert_eq!(t.text("wait_for_machine", json!({})), "Orion finished. Done.");
    assert!(t0.elapsed() >= WAIT_GRACE);
    assert!(t0.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_wait_before_any_work_says_that_nothing_was_sent_after_the_grace() {
    let t = setup(Some(wait_five));
    let t0 = Instant::now();
    assert_eq!(
        t.text("wait_for_machine", json!({})),
        "Nothing has been sent to Orion yet."
    );
    assert!(t0.elapsed() >= WAIT_GRACE);
}
