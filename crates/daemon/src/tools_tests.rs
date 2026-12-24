// [Claude] The tests of the actions, against a job runner with fake sessions.

use super::*;
use crate::jobs::RunnerOptions;
use crate::session::{HookEvent, SessionEvent};
use crate::store::Store;
use crate::test_support::{FakeSession, fake_factory, temp_dir};
use serde_json::json;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Harness {
    runner: Arc<Mutex<JobRunner>>,
    sessions: Arc<Mutex<Vec<FakeSession>>>,
    home: PathBuf,
}

/// [Claude] Returns a harness with a job runner whose sessions are fake.
fn setup() -> Harness {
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
    Harness { runner, sessions, home }
}

impl Harness {
    fn call(&self, name: &str, args: Value) -> ToolResult {
        run_tool(&self.runner, name, args.as_object().unwrap())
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
    let t = setup();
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
    let t = setup();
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
    let t = setup();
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
    let t = setup();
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
    let t = setup();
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

#[test]
fn a_working_machine_is_described_with_its_latest_note_and_the_time_since_its_last_activity() {
    let t = setup();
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
    let t = setup();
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

#[test]
fn a_follow_up_that_is_still_working_reports_its_new_steps() {
    let t = setup();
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
    let t = setup();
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
    let t = setup();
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
    let t = setup();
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

/// [Claude] Returns the outcome that take_outcome hands to the MCP server, or nothing.
fn taken(t: &Harness) -> Option<Outcome> {
    let text = t.text("take_outcome", json!({}));
    (!text.is_empty()).then(|| serde_json::from_str(&text).unwrap())
}

/// [Claude] Returns the id of the chat named `name`, as in_chat gives it.
fn chat_id(name: &str) -> String {
    in_chat(name, json!({}))["chat_id"].as_str().unwrap().to_string()
}

#[test]
fn take_outcome_hands_over_a_finished_job_once_with_its_chat() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my downloads" })),
    );
    assert_eq!(taken(&t), None);
    t.stop(0, "Tidied.");
    let key = outcome_key(&t.current());
    assert!(key.starts_with("orion:j"), "{key}");
    assert_eq!(
        taken(&t),
        Some(Outcome {
            chat_id: chat_id("Plans"),
            key,
            text: "Orion finished. Tidied.".into(),
        })
    );
    assert_eq!(taken(&t), None);
}

#[test]
fn a_reply_that_tells_the_outcome_names_it_and_take_outcome_leaves_it_out() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my downloads" })),
    );
    t.stop(0, "Tidied.");
    let key = outcome_key(&t.current());
    let status = t.call("get_status", in_chat("Plans", json!({})));
    assert_eq!(status.text, "Orion finished. Tidied.");
    assert_eq!(status.heard, std::slice::from_ref(&key));
    assert_eq!(taken(&t), None);
    // [Claude] A reply that tells the outcome again names it again, so that the MCP server drops any copy that it kept.
    assert_eq!(t.call("get_status", in_chat("Plans", json!({}))).heard, [key]);
}

#[test]
fn take_outcome_hands_over_a_question_and_the_next_outcome_after_it() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my desktop" })),
    );
    t.stop(0, "Which folder?\nQUESTION: The screenshots or all of it?");
    let asked = taken(&t).unwrap();
    assert!(
        asked
            .text
            .starts_with("Orion wrote: Which folder?\n\nThen it asked: The screenshots or all of it? (Ref orion.")
    );
    assert_eq!(taken(&t), None);
    let answered = t.call(
        "answer",
        in_chat("Plans", json!({ "ref": ref_in(&asked.text), "answer": "all of it" })),
    );
    assert!(answered.heard.is_empty(), "{answered:?}");
    t.stop(0, "Tidied it all.");
    let done = taken(&t).unwrap();
    assert_eq!(done.text, "Orion finished. Tidied it all.");
    assert_ne!(done.key, asked.key);
}

#[test]
fn take_outcome_leaves_out_a_stop_work_of_no_chat_and_a_machine_with_no_work() {
    let t = setup();
    assert_eq!(taken(&t), None);
    t.call("send_to_claude_code", json!({ "message": "tidy my downloads" }));
    t.stop(0, "Tidied.");
    assert_eq!(taken(&t), None);
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "weed the garden", "new_work": true })),
    );
    t.call("stop", in_chat("Plans", json!({})));
    assert_eq!(t.current().status, Status::Stopped);
    assert_eq!(taken(&t), None);
}

/// [Claude] Returns `args` with the chat named `name` (its id is derived from the name).
fn in_chat(name: &str, mut args: Value) -> Value {
    let id = match name {
        "Plans" => "0f8e2c1a-3b4d-4e5f-8a9b-0c1d2e3f4a5b",
        "Garden" => "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d",
        _ => panic!("no id for the chat {name}"),
    };
    args["chat_id"] = json!(id);
    args["chat_name"] = json!(name);
    args
}

#[test]
fn work_belongs_to_the_chat_that_started_it_and_another_chat_hears_nothing_of_it() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my downloads" })),
    );
    assert_eq!(t.current().chat.unwrap().name, "Plans");
    let busy = "Orion is busy with another chat, \"Plans\".";
    assert_eq!(t.text("get_status", in_chat("Garden", json!({}))), busy);
    assert_eq!(
        t.text("send_to_claude_code", in_chat("Garden", json!({ "message": "more" }))),
        busy
    );
    assert_eq!(
        t.text(
            "send_to_claude_code",
            in_chat("Garden", json!({ "message": "x", "new_work": true }))
        ),
        busy
    );
    assert_eq!(t.text("stop", in_chat("Garden", json!({}))), busy);
    assert_eq!(t.s(0).typed(), Vec::<String>::new());
    assert_eq!(t.s(0).interrupted(), 0);
    assert_eq!(
        t.text("anything_waiting", in_chat("Garden", json!({}))),
        "Orion is busy with another chat, \"Plans\"."
    );
    t.stop(0, "Tidied.");
    // [Claude] Once the work has finished, the machine is free for any chat at once, but the work stays with its chat,
    // [Claude] and another chat neither hears its outcome nor uses it up.
    let free = "Orion is free for new work. Its latest work belongs to another chat, \"Plans\". To carry on with that \
                work here, the user can switch to it: call get_status with take_over true. Otherwise, send new work \
                with new_work true.";
    assert_eq!(t.text("get_status", in_chat("Garden", json!({}))), free);
    assert_eq!(
        t.text("send_to_claude_code", in_chat("Garden", json!({ "message": "more" }))),
        free
    );
    assert_eq!(
        t.text("anything_waiting", in_chat("Garden", json!({}))),
        "Nothing needs you. Orion is free for new work."
    );
    assert!(!t.current().outcome_heard);
    assert_eq!(taken(&t).unwrap().chat_id, chat_id("Plans"));
    assert!(
        t.text(
            "send_to_claude_code",
            in_chat("Garden", json!({ "message": "weed it", "new_work": true }))
        )
        .starts_with("Sent to Orion as new work")
    );
    assert_eq!(t.current().chat.unwrap().name, "Garden");
}

#[test]
fn a_question_holds_the_machine_until_it_is_answered() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my desktop" })),
    );
    t.stop(0, "QUESTION: The screenshots or all of it?");
    let busy = "Orion is busy with another chat, \"Plans\".";
    assert_eq!(t.text("get_status", in_chat("Garden", json!({}))), busy);
    let asked = t.text("get_status", in_chat("Plans", json!({})));
    assert!(asked.starts_with("Orion asked: The screenshots or all of it?"));
    // [Claude] Hearing the question does not free the machine, because the question still waits for its answer.
    assert_eq!(
        t.text(
            "answer",
            in_chat("Garden", json!({ "ref": ref_in(&asked), "answer": "all" }))
        ),
        busy
    );
    assert_eq!(t.current().status, Status::Question);
    t.call(
        "answer",
        in_chat("Plans", json!({ "ref": ref_in(&asked), "answer": "all" })),
    );
    t.stop(0, "Tidied it all.");
    assert!(
        t.text("get_status", in_chat("Garden", json!({})))
            .starts_with("Orion is free for new work.")
    );
}

#[test]
fn switching_takes_the_work_over_and_stopping_with_take_over_stops_it() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my downloads" })),
    );
    let switched = t.text("get_status", in_chat("Garden", json!({ "take_over": true })));
    assert!(
        switched.starts_with("Orion is working on: tidy my downloads."),
        "{switched}"
    );
    assert_eq!(t.current().chat.unwrap().name, "Garden");
    assert!(
        t.text("get_status", in_chat("Plans", json!({})))
            .starts_with("Orion is busy with another chat, \"Garden\"")
    );
    let stopped = t.text("stop", in_chat("Plans", json!({ "take_over": true })));
    assert!(stopped.starts_with("Stopped Orion."), "{stopped}");
    assert_eq!(t.current().chat.unwrap().name, "Plans");
    assert_eq!(t.current().status, Status::Stopped);
    // [Claude] A stopped machine is free for any chat at once.
    assert!(
        t.text("get_status", in_chat("Garden", json!({})))
            .starts_with("Orion is free for new work.")
    );
}

#[test]
fn the_owning_chat_renames_its_work_and_work_of_no_chat_goes_to_the_first_chat_that_uses_it() {
    let t = setup();
    t.call("send_to_claude_code", json!({ "message": "tidy my downloads" }));
    assert_eq!(t.current().chat, None);
    t.stop(0, "Tidied.");
    // [Claude] The outcome of work of no chat is handed to no chat, and anything_waiting doesn't take the work over.
    assert_eq!(taken(&t), None);
    t.call("anything_waiting", in_chat("Plans", json!({})));
    assert_eq!(t.current().chat, None);
    assert_eq!(
        t.text("get_status", in_chat("Plans", json!({}))),
        "Orion finished. Tidied."
    );
    assert_eq!(t.current().chat.unwrap().name, "Plans");
    let mut renamed = in_chat("Plans", json!({}));
    renamed["chat_name"] = json!("Plans for the weekend");
    t.call("get_status", renamed);
    assert_eq!(t.current().chat.unwrap().name, "Plans for the weekend");
}
