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
    state: PathBuf,
}

/// [Claude] Returns a harness with a job runner whose sessions are fake.
fn setup() -> Harness {
    setup_in(temp_dir(), temp_dir())
}

/// [Claude] Returns a harness with a job runner whose sessions are fake, on the home folder `home` and the state folder
/// [Claude] `state`, which may hold the jobs of an earlier runner.
fn setup_in(home: PathBuf, state: PathBuf) -> Harness {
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
    Harness {
        runner,
        sessions,
        home,
        state,
    }
}

impl Harness {
    /// [Claude] Returns a harness on the jobs of this one, as the daemon finds them when it starts again; the sessions
    /// [Claude] of this harness are gone, as they are after a restart of the machine.
    fn restarted(&self) -> Harness {
        setup_in(self.home.clone(), self.state.clone())
    }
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
    let busy = "Orion is busy with another chat, \"Plans\": it is working for that chat on: tidy my downloads.";
    let ask_nothing = format!("{busy} Tell the user this, and ask nothing about it.");
    let ask = format!(
        "{busy} Tell the user this, and ask whether to take over. If the user says yes, call send_to_claude_code \
         again with take_over true: this stops that work, and the message goes as new work of this chat. The work \
         of the other chat is not carried on here."
    );
    assert_eq!(t.text("get_status", in_chat("Garden", json!({}))), ask_nothing);
    assert_eq!(
        t.text("send_to_claude_code", in_chat("Garden", json!({ "message": "more" }))),
        ask
    );
    assert_eq!(
        t.text(
            "send_to_claude_code",
            in_chat("Garden", json!({ "message": "x", "new_work": true }))
        ),
        ask
    );
    assert_eq!(
        t.text("stop", in_chat("Garden", json!({}))),
        format!(
            "{busy} Tell the user this, and ask whether to stop it anyway. If the user says yes, call stop with \
             take_over true: the other chat is set aside, and its work is not carried on here."
        )
    );
    // [Claude] take_over on get_status is ignored, because with it this chat would carry on with the work of the other
    // [Claude] chat.
    assert_eq!(
        t.text("get_status", in_chat("Garden", json!({ "take_over": true }))),
        ask_nothing
    );
    assert_eq!(t.s(0).typed(), Vec::<String>::new());
    assert_eq!(t.s(0).interrupted(), 0);
    assert_eq!(t.text("anything_waiting", in_chat("Garden", json!({}))), ask_nothing);
    t.stop(0, "Tidied.");
    // [Claude] Once the work has finished, the machine is free for any chat at once, but the work stays with its chat,
    // [Claude] and another chat neither hears its outcome nor uses it up.
    let free = "Orion is free for new work. Its latest work belongs to another chat, \"Plans\", and is not carried on \
                here: to send something to Orion, send it as new work, with new_work true.";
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
    t.stop(0, "There are 40 screenshots.\nQUESTION: The screenshots or all of it?");
    // [Claude] Reproduce the chat "Linux directory naming conventions" on 2026-12-25, which heard only that the machine
    // [Claude] was busy with another chat, while the machine waited there for an answer: now it hears why, without the
    // [Claude] reference of the question, and without counting the question as heard in the chat that it belongs to.
    let busy = "Orion is busy with another chat, \"Plans\": it is waiting there for the answer of the user. Its last \
                turn said: There are 40 screenshots.\nQUESTION: The screenshots or all of it?";
    let ask_nothing = format!("{busy} Tell the user this, and ask nothing about it.");
    assert_eq!(t.text("get_status", in_chat("Garden", json!({}))), ask_nothing);
    assert!(!t.current().outcome_heard);
    assert_eq!(
        t.text(
            "send_to_claude_code",
            in_chat("Garden", json!({ "message": "x", "new_work": true }))
        ),
        format!(
            "{busy} Tell the user this, and ask whether to take over. If the user says yes, call send_to_claude_code \
             again with take_over true: the other chat is set aside, and the message goes as new work of this chat. \
             The work of the other chat is not carried on here."
        )
    );
    let asked = t.text("get_status", in_chat("Plans", json!({})));
    assert!(asked.starts_with("Orion wrote: There are 40 screenshots."), "{asked}");
    // [Claude] Hearing the question does not free the machine, because the question still waits for its answer.
    assert_eq!(
        t.text(
            "answer",
            in_chat("Garden", json!({ "ref": ref_in(&asked), "answer": "all" }))
        ),
        ask_nothing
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

/// [Claude] Returns the question that open_question hands to the MCP server for the chat named `chat`, or nothing;
/// [Claude] `continues` says that the request for work goes on with the work of the machine.
fn open(t: &Harness, chat: &str, continues: bool) -> Option<Outcome> {
    let text = t.text(
        "open_question",
        json!({ "of_chat": chat_id(chat), "continues": continues }),
    );
    (!text.is_empty()).then(|| serde_json::from_str(&text).unwrap())
}

#[test]
fn open_question_hands_over_the_question_of_the_chat_until_the_chat_deals_with_it() {
    // [Claude] Reproduce a machine on 2026-12-26 that stayed busy for hours with a question that its chat never told
    // [Claude] the user: the chat sent work to another machine instead, which the MCP server now refuses while the
    // [Claude] daemon hands over the question.
    let t = setup();
    assert_eq!(open(&t, "Plans", false), None);
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "check the trash folder" })),
    );
    assert_eq!(open(&t, "Plans", false), None);
    t.stop(0, "Nothing is wrong here.\nQUESTION: Which program opens the images?");
    assert_eq!(open(&t, "Garden", false), None);
    // [Claude] A message that goes on with the work answers the question itself.
    assert_eq!(open(&t, "Plans", true), None);
    assert!(!t.current().outcome_heard);
    let question = open(&t, "Plans", false).unwrap();
    assert_eq!(question.chat_id, chat_id("Plans"));
    assert_eq!(question.key, outcome_key(&t.current()));
    assert!(
        question.text.starts_with(
            "Orion wrote: Nothing is wrong here.\n\nThen it asked: Which program opens the images? (Ref orion."
        ),
        "{}",
        question.text
    );
    // [Claude] The question counts as told, and is handed over again until the chat deals with it.
    assert!(t.current().outcome_heard);
    assert_eq!(taken(&t), None);
    assert_eq!(open(&t, "Plans", false), Some(question.clone()));
    let r = ref_in(&question.text);
    // [Claude] Saying that the user has been asked ends the refusal, and the machine stays busy.
    assert_eq!(
        t.text("asked_user", in_chat("Plans", json!({ "ref": r }))),
        "Noted that the user has been asked. Orion keeps waiting for the answer, and stays busy until then; this chat \
         can send work to other machines meanwhile."
    );
    assert_eq!(open(&t, "Plans", false), None);
    assert!(
        t.text("get_status", in_chat("Garden", json!({})))
            .starts_with("Orion is busy with another chat, \"Plans\": it is waiting there for the answer of the user.")
    );
    // [Claude] A new question is handed over again.
    t.call("answer", in_chat("Plans", json!({ "ref": r, "answer": "the viewer" })));
    t.stop(0, "QUESTION: Which version?");
    assert_eq!(t.current().question_handling, None);
    assert!(open(&t, "Plans", false).is_some());
}

#[test]
fn dropping_a_question_frees_the_machine_and_the_question_can_still_be_answered() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "check the trash folder" })),
    );
    t.stop(0, "QUESTION: Which program opens the images?");
    let asked = t.text("get_status", in_chat("Plans", json!({})));
    let r = ref_in(&asked);
    // [Claude] Another chat cannot drop it.
    assert_eq!(
        t.text("drop_question", in_chat("Garden", json!({ "ref": r }))),
        "Orion is busy with another chat, \"Plans\": it is waiting there for the answer of the user. Its last turn \
         said: QUESTION: Which program opens the images? Tell the user this, and ask nothing about it."
    );
    assert!(
        t.text("drop_question", in_chat("Plans", json!({ "ref": "orion.zzzz" })))
            .starts_with("Ignored: that question is already answered or no longer asked. Orion asked:")
    );
    let dropped = "Dropped the question: Orion no longer waits for its answer, and is free for new work. The question \
                   can still be answered later.";
    assert_eq!(t.text("drop_question", in_chat("Plans", json!({ "ref": r }))), dropped);
    // [Claude] Dropping again changes nothing, because the app may send the same call again.
    assert_eq!(t.text("drop_question", in_chat("Plans", json!({ "ref": r }))), dropped);
    assert_eq!(open(&t, "Plans", false), None);
    assert_eq!(taken(&t), None);
    assert_eq!(
        t.text("get_status", in_chat("Plans", json!({}))),
        format!(
            "Orion is free for new work, because this chat dropped its question, which can still be answered. Orion \
             asked: Which program opens the images? (Ref {r}.)"
        )
    );
    assert!(
        t.text("anything_waiting", in_chat("Plans", json!({})))
            .starts_with("Nothing needs you right now. Orion is free for new work, because this chat dropped")
    );
    assert!(
        t.text("get_status", in_chat("Garden", json!({})))
            .starts_with("Orion is free for new work. Its latest work belongs to another chat, \"Plans\"")
    );
    // [Claude] Answering it later holds the machine again.
    t.call("answer", in_chat("Plans", json!({ "ref": r, "answer": "the viewer" })));
    assert_eq!(t.current().status, Status::Working);
    assert!(
        t.text("get_status", in_chat("Garden", json!({})))
            .starts_with("Orion is busy with another chat, \"Plans\": it is working")
    );
}

#[test]
fn a_yes_or_no_cannot_be_dropped_or_left_with_the_user() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "something slow" })),
    );
    let id = t.current().id;
    let _wait = t
        .runner
        .lock()
        .unwrap()
        .request_permission(
            &id,
            &json!({ "tool_name": "Bash", "tool_input": { "command": "sudo reboot" } }),
        )
        .unwrap();
    let r = ref_in(&t.text("get_status", in_chat("Plans", json!({}))));
    for action in ["drop_question", "asked_user"] {
        let refused = t.call(action, in_chat("Plans", json!({ "ref": r })));
        assert!(refused.is_error);
        assert_eq!(
            refused.text,
            "Orion waits for a yes or no, not for the answer to a question: answer it, or stop Orion."
        );
    }
    assert_eq!(t.current().status, Status::Permission);
}

#[test]
fn a_question_asked_before_a_restart_no_longer_holds_the_machine_but_can_still_be_answered() {
    // [Claude] Reproduce Mistletoe on 2026-12-26: its work asked a question in one chat, the machine restarted, and
    // [Claude] afterwards it said to every other chat that it was busy with that chat.
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "review the playback" })),
    );
    t.stop(0, "QUESTION: Shall I fix the buffer size?");
    let asked = t.text("get_status", in_chat("Plans", json!({})));
    let t = t.restarted();
    assert_eq!(t.current().status, Status::Question);
    let free = "Orion is free for new work. Its latest work belongs to another chat, \"Plans\", and is not carried on \
                here: to send something to Orion, send it as new work, with new_work true.";
    assert_eq!(t.text("get_status", in_chat("Garden", json!({}))), free);
    assert_eq!(
        t.text("anything_waiting", in_chat("Garden", json!({}))),
        "Nothing needs you. Orion is free for new work."
    );
    // [Claude] The chat of the question can still answer it, which resumes the work and holds the machine again.
    t.call(
        "answer",
        in_chat("Plans", json!({ "ref": ref_in(&asked), "answer": "yes" })),
    );
    assert_eq!(t.current().status, Status::Working);
    assert!(t.s(t.last()).opts.resume);
    let busy = |why: &str| {
        format!("Orion is busy with another chat, \"Plans\": {why} Tell the user this, and ask nothing about it.")
    };
    assert_eq!(
        t.text("get_status", in_chat("Garden", json!({}))),
        busy("it is working for that chat on: review the playback.")
    );
    // [Claude] A question asked after the restart holds the machine as before.
    t.stop(t.last(), "QUESTION: Also the latency?");
    assert_eq!(
        t.text("get_status", in_chat("Garden", json!({}))),
        busy("it is waiting there for the answer of the user. Its last turn said: QUESTION: Also the latency?")
    );
}

#[test]
fn after_a_restart_another_chat_can_send_new_work_to_a_machine_whose_question_was_left_unanswered() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "review the playback" })),
    );
    t.stop(0, "QUESTION: Shall I fix the buffer size?");
    let t = t.restarted();
    let sent = t.text(
        "send_to_claude_code",
        in_chat("Garden", json!({ "message": "weed the garden", "new_work": true })),
    );
    assert!(sent.starts_with("Sent to Orion as new work"), "{sent}");
    assert_eq!(t.current().chat.unwrap().name, "Garden");
}

#[test]
fn after_a_restart_work_that_was_running_no_longer_holds_the_machine() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "review the playback" })),
    );
    let t = t.restarted();
    assert_eq!(t.current().status, Status::Failed);
    assert!(
        t.text("get_status", in_chat("Garden", json!({})))
            .starts_with("Orion is free for new work.")
    );
}

#[test]
fn after_a_restart_held_work_that_resumes_holds_the_machine() {
    let home = temp_dir();
    let state = temp_dir();
    let mut store = Store::new(state.join("jobs.json"), "j");
    let mut job = Job::new(
        store.next_id(),
        "review the playback".into(),
        home.display().to_string(),
        home.display().to_string(),
        "s1".into(),
        Status::Held,
        1_000,
    );
    job.held_message = Some("review the playback".into());
    job.chat = Some(Chat {
        id: chat_id("Plans"),
        name: "Plans".into(),
    });
    store.add(job);
    drop(store);
    let t = setup_in(home, state);
    assert_eq!(t.current().status, Status::Working);
    assert_eq!(
        t.text("get_status", in_chat("Garden", json!({}))),
        "Orion is busy with another chat, \"Plans\": it is working for that chat on: review the playback. Tell the \
         user this, and ask nothing about it."
    );
}

#[test]
fn taking_over_stops_the_work_of_the_other_chat_and_sends_new_work_of_this_chat() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my downloads" })),
    );
    let sent = t.text(
        "send_to_claude_code",
        in_chat("Garden", json!({ "message": "weed the garden", "take_over": true })),
    );
    assert!(
        sent.starts_with("Took Orion over from another chat, \"Plans\". Sent to Orion as new work"),
        "{sent}"
    );
    assert_eq!(t.s(0).interrupted(), 1);
    let job = t.current();
    assert_eq!(job.title, "weed the garden");
    assert_eq!(job.chat.unwrap().name, "Garden");
    assert_eq!(t.runner.lock().unwrap().list().len(), 1);
    assert!(
        t.text("get_status", in_chat("Plans", json!({}))).starts_with(
            "Orion is busy with another chat, \"Garden\": it is working for that chat on: weed the garden."
        )
    );
}

#[test]
fn taking_over_from_a_question_sets_the_other_chat_aside_without_answering_it() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my desktop" })),
    );
    t.stop(0, "QUESTION: The screenshots or all of it?");
    let sent = t.text(
        "send_to_claude_code",
        in_chat("Garden", json!({ "message": "weed the garden", "take_over": true })),
    );
    assert!(
        sent.starts_with("Took Orion over from another chat, \"Plans\". Sent to Orion as new work"),
        "{sent}"
    );
    assert_eq!(t.s(0).typed(), Vec::<String>::new());
    assert_eq!(t.current().title, "weed the garden");
}

#[test]
fn stopping_with_take_over_stops_the_work_and_leaves_it_with_its_chat() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my downloads" })),
    );
    assert_eq!(
        t.text("stop", in_chat("Garden", json!({ "take_over": true }))),
        "Stopped Orion, which was working for another chat, \"Plans\". It is free for new work."
    );
    assert_eq!(t.current().status, Status::Stopped);
    assert_eq!(t.current().chat.unwrap().name, "Plans");
    // [Claude] The calling chat cannot carry on with the stopped work, only send new work.
    assert!(
        t.text("send_to_claude_code", in_chat("Garden", json!({ "message": "more" })))
            .starts_with("Orion is free for new work. Its latest work belongs to another chat, \"Plans\"")
    );
    assert_eq!(t.s(0).typed(), Vec::<String>::new());
}

#[test]
fn stopping_with_take_over_frees_a_machine_that_waits_for_an_answer_in_another_chat() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my desktop" })),
    );
    t.stop(0, "QUESTION: The screenshots or all of it?");
    assert_eq!(
        t.text("stop", in_chat("Garden", json!({ "take_over": true }))),
        "Orion no longer waits for the answer in another chat, \"Plans\". It is free for new work."
    );
    assert!(
        t.text("get_status", in_chat("Garden", json!({})))
            .starts_with("Orion is free for new work.")
    );
    // [Claude] The chat of the question can still answer it, which holds the machine again.
    let asked = t.text("get_status", in_chat("Plans", json!({})));
    t.call(
        "answer",
        in_chat("Plans", json!({ "ref": ref_in(&asked), "answer": "all" })),
    );
    assert!(
        t.text("get_status", in_chat("Garden", json!({})))
            .starts_with("Orion is busy with another chat, \"Plans\": it is working")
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

/// [Claude] Returns the parameters of a wait of the chat `chat` that lasts up to `seconds`.
fn wait_args(chat: &str, seconds: u64) -> Value {
    in_chat(chat, json!({ "seconds": seconds }))
}

/// [Claude] Runs a wait of the chat `chat` on a thread of its own, as the daemon runs each call.
fn wait_in_background(t: &Arc<Harness>, chat: &'static str, seconds: u64) -> std::thread::JoinHandle<ToolResult> {
    let t = t.clone();
    std::thread::spawn(move || t.call("wait_for_machine", wait_args(chat, seconds)))
}

/// [Claude] Ends the turn of the session `i` with `reply` after `ms` milliseconds, on a thread of its own.
fn stop_later(t: &Arc<Harness>, i: usize, ms: u64, reply: &'static str) -> std::thread::JoinHandle<()> {
    let t = t.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(ms));
        t.stop(i, reply);
    })
}

#[test]
fn a_wait_answers_as_soon_as_the_work_of_its_chat_finishes() {
    let t = Arc::new(setup());
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my downloads" })),
    );
    let key_prefix = outcome_key_prefix(&t.current().id);
    let stopper = stop_later(&t, 0, 300, "Tidied.");
    let t0 = Instant::now();
    let done = t.call("wait_for_machine", wait_args("Plans", 5));
    assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
    assert_eq!(done.text, "Orion finished. Tidied.");
    assert_eq!(done.heard.len(), 1);
    assert!(done.heard[0].starts_with(&key_prefix), "{:?}", done.heard);
    assert_eq!(done.follows, None);
    stopper.join().unwrap();
    // [Claude] The outcome is told once: neither take_outcome nor the next wait tells it again.
    assert_eq!(taken(&t), None);
    let again = t.call("wait_for_machine", wait_args("Plans", 5));
    assert!(
        again.text.contains("has already been told in this chat"),
        "{}",
        again.text
    );
    assert!(again.heard.is_empty());
}

#[test]
fn a_wait_answers_on_a_question_a_yes_or_no_a_failure_and_a_stop() {
    let t = Arc::new(setup());
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my desktop" })),
    );
    let stopper = stop_later(&t, 0, 200, "QUESTION: The screenshots or all of it?");
    let asked = t.text("wait_for_machine", wait_args("Plans", 5));
    assert!(
        asked.starts_with("Orion asked: The screenshots or all of it? (Ref orion."),
        "{asked}"
    );
    stopper.join().unwrap();
    t.call(
        "answer",
        in_chat("Plans", json!({ "ref": ref_in(&asked), "answer": "all of it" })),
    );
    let id = t.current().id;
    let runner = t.runner.clone();
    let asker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        runner
            .lock()
            .unwrap()
            .request_permission(
                &id,
                &json!({ "tool_name": "Bash", "tool_input": { "command": "rm -r ~/Desktop/tmp" } }),
            )
            .unwrap()
    });
    assert!(
        t.text("wait_for_machine", wait_args("Plans", 5))
            .starts_with("Orion is waiting for a yes or no. It wants to run the command: rm -r ~/Desktop/tmp.")
    );
    let _permission = asker.join().unwrap();
    // [Claude] A stop that the chat asked for is told in the reply of the stop, so the wait says that it was told.
    t.call("stop", in_chat("Plans", json!({})));
    let stopped = t.call("wait_for_machine", wait_args("Plans", 5));
    assert!(
        stopped.text.contains("has already been told in this chat"),
        "{}",
        stopped.text
    );
    // [Claude] A failure.
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "weed the garden", "new_work": true })),
    );
    let (runner, serial) = (t.runner.clone(), t.s(t.last()).serial);
    let failer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        runner
            .lock()
            .unwrap()
            .on_session_event(serial, SessionEvent::Exit(Some(1), "No disk.".into()));
    });
    let failed = t.text("wait_for_machine", wait_args("Plans", 5));
    assert!(failed.starts_with("Orion failed."), "{failed}");
    failer.join().unwrap();
}

#[test]
fn a_wait_answers_nothing_yet_when_its_time_is_up_and_tells_no_steps() {
    let t = setup();
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "slow one" })),
    );
    let id = t.current().id;
    t.runner.lock().unwrap().progress(&id, "Read the spec").unwrap();
    let t0 = Instant::now();
    let nothing = t.call("wait_for_machine", wait_args("Plans", 1));
    assert!(t0.elapsed() >= Duration::from_secs(1));
    assert!(t0.elapsed() < Duration::from_secs(3));
    assert_eq!(
        nothing.text,
        "Nothing yet: Orion is still working. Call the tool wait again to keep waiting."
    );
    assert!(nothing.heard.is_empty());
    // [Claude] The steps are still new for get_status.
    assert_eq!(
        t.text("get_status", in_chat("Plans", json!({ "after": 0 }))),
        "Orion is working on: slow one. Latest step: Read the spec. Last activity less than a minute ago. (Heard up to step 1.)"
    );
}

#[test]
fn every_action_answers_at_once_while_a_wait_is_open() {
    let t = Arc::new(setup());
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "slow one" })),
    );
    let waiting = wait_in_background(&t, "Plans", 5);
    std::thread::sleep(Duration::from_millis(100));
    let t0 = Instant::now();
    assert!(
        t.text("get_status", in_chat("Plans", json!({})))
            .starts_with("Orion is working on: slow one.")
    );
    assert!(
        t.text("anything_waiting", in_chat("Plans", json!({})))
            .starts_with("Nothing needs you right now.")
    );
    assert_eq!(taken(&t), None);
    assert!(
        t.text(
            "send_to_claude_code",
            in_chat("Plans", json!({ "message": "and the desktop" }))
        )
        .starts_with("Queued for Orion")
    );
    assert!(t0.elapsed() < Duration::from_millis(500), "{:?}", t0.elapsed());
    t.stop(0, "Tidied both.");
    assert_eq!(waiting.join().unwrap().text, "Orion finished. Tidied both.");
}

#[test]
fn a_wait_says_that_an_outcome_was_already_told_when_get_status_told_it_meanwhile() {
    let t = Arc::new(setup());
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "slow one" })),
    );
    let id = t.current().id;
    let waiting = wait_in_background(&t, "Plans", 5);
    std::thread::sleep(Duration::from_millis(100));
    // [Claude] Make the job finish and get_status tell it under one lock, so that the wait cannot look in between.
    {
        let serial = t.s(0).serial;
        let mut r = t.runner.lock().unwrap();
        let stop = HookEvent::from_json(json!({ "hook_event_name": "Stop", "last_assistant_message": "Done." }));
        r.on_session_event(serial, SessionEvent::Event(stop));
        let job = r.get(&id).unwrap();
        assert!(r.outcome_heard(&id, job.status));
    }
    let told = waiting.join().unwrap();
    assert_eq!(
        told.text,
        "The work of this chat on Orion has ended, and its outcome has already been told in this chat: don't tell it again."
    );
    assert!(told.heard.is_empty());
    assert_eq!(told.follows, Some(outcome_key_prefix(&id)));
}

#[test]
fn a_wait_follows_its_own_work_when_another_chat_starts_new_work_after_it_ends() {
    let t = Arc::new(setup());
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my downloads" })),
    );
    let id = t.current().id;
    let waiting = wait_in_background(&t, "Plans", 5);
    std::thread::sleep(Duration::from_millis(100));
    // [Claude] Under one lock, so that the wait cannot look in between: the work ends, another chat calls, which hands
    // [Claude] the outcome over to the MCP server (take_outcome), and starts new work, which deletes the old job.
    let handed = {
        let serial = t.s(0).serial;
        let mut r = t.runner.lock().unwrap();
        let stop = HookEvent::from_json(json!({ "hook_event_name": "Stop", "last_assistant_message": "Tidied." }));
        r.on_session_event(serial, SessionEvent::Event(stop));
        let job = r.get(&id).unwrap();
        assert!(r.outcome_heard(&id, job.status));
        let key = outcome_key(&job);
        let started = r.start("weed the garden", None, false).unwrap();
        r.set_chat(
            &started.id,
            &Chat {
                id: chat_id("Garden"),
                name: "Garden".into(),
            },
        );
        key
    };
    let t0 = Instant::now();
    let reply = waiting.join().unwrap();
    assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
    assert!(!reply.text.contains("busy"), "{}", reply.text);
    assert!(!reply.text.contains("Garden"), "{}", reply.text);
    // [Claude] The reply names the old work, so that the MCP server tells the outcome that it kept for the chat.
    let follows = reply.follows.unwrap();
    assert!(handed.starts_with(&follows), "{handed} {follows}");
    // [Claude] A wait of the chat that starts now does not wait for the work of the other chat either.
    let t0 = Instant::now();
    let none = t.call("wait_for_machine", wait_args("Plans", 5));
    assert!(t0.elapsed() < Duration::from_secs(2));
    assert_eq!(
        none.text,
        "There is nothing to wait for: Orion has no work of this chat."
    );
    assert_eq!(none.follows.as_deref(), Some("orion:"));
}

#[test]
fn a_wait_whose_work_another_chat_sets_aside_by_taking_over_says_so() {
    let t = Arc::new(setup());
    t.call(
        "send_to_claude_code",
        in_chat("Plans", json!({ "message": "tidy my downloads" })),
    );
    let waiting = wait_in_background(&t, "Plans", 5);
    std::thread::sleep(Duration::from_millis(100));
    t.call(
        "send_to_claude_code",
        in_chat("Garden", json!({ "message": "weed the garden", "take_over": true })),
    );
    assert_eq!(
        waiting.join().unwrap().text,
        "Another chat, \"Garden\", took Orion over, so the work of this chat there was set aside."
    );
}

/// [Claude] Sends `args` to Orion after 300 ms, as a call of send_to_claude_code that arrives after a wait, and ends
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
    let t = Arc::new(setup());
    t.call("send_to_claude_code", in_chat("Plans", json!({ "message": "first" })));
    t.stop(0, "Old result.");
    assert_eq!(
        t.text("get_status", in_chat("Plans", json!({}))),
        "Orion finished. Old result."
    );
    let sender = send_late(
        &t,
        in_chat("Plans", json!({ "message": "second", "new_work": true })),
        "New result.",
    );
    assert_eq!(
        t.text("wait_for_machine", wait_args("Plans", 5)),
        "Orion finished. New result."
    );
    sender.join().unwrap();
}

#[test]
fn a_wait_that_arrives_before_a_follow_up_waits_for_the_follow_up() {
    let t = Arc::new(setup());
    t.call("send_to_claude_code", in_chat("Plans", json!({ "message": "first" })));
    t.stop(0, "Old result.");
    assert_eq!(
        t.text("wait_for_machine", wait_args("Plans", 5)),
        "Orion finished. Old result."
    );
    let sender = send_late(&t, in_chat("Plans", json!({ "message": "more" })), "New result.");
    assert_eq!(
        t.text("wait_for_machine", wait_args("Plans", 5)),
        "Orion finished. New result."
    );
    sender.join().unwrap();
}

#[test]
fn a_wait_that_arrives_before_the_first_work_waits_for_it() {
    let t = Arc::new(setup());
    let sender = send_late(&t, in_chat("Plans", json!({ "message": "first" })), "First result.");
    assert_eq!(
        t.text("wait_for_machine", wait_args("Plans", 5)),
        "Orion finished. First result."
    );
    sender.join().unwrap();
}

#[test]
fn a_wait_tells_a_new_outcome_at_once_and_an_outcome_already_told_only_after_the_grace() {
    let t = setup();
    t.call("send_to_claude_code", in_chat("Plans", json!({ "message": "first" })));
    t.stop(0, "Done.");
    let t0 = Instant::now();
    assert_eq!(
        t.text("wait_for_machine", wait_args("Plans", 5)),
        "Orion finished. Done."
    );
    assert!(t0.elapsed() < Duration::from_millis(500));
    let t0 = Instant::now();
    assert!(
        t.text("wait_for_machine", wait_args("Plans", 5))
            .contains("has already been told in this chat")
    );
    assert!(t0.elapsed() >= WAIT_GRACE);
    assert!(t0.elapsed() < Duration::from_secs(3));
    // [Claude] A wait of no time at all, as the MCP server asks for when it has an outcome to tell at once, has no
    // [Claude] grace.
    let t0 = Instant::now();
    t.call("wait_for_machine", wait_args("Plans", 0));
    assert!(t0.elapsed() < Duration::from_millis(500));
}

#[test]
fn a_wait_before_any_work_of_its_chat_says_so_after_the_grace_and_never_names_the_other_chat() {
    let t = setup();
    let t0 = Instant::now();
    assert_eq!(
        t.text("wait_for_machine", wait_args("Plans", 5)),
        "There is nothing to wait for: Orion has no work of this chat."
    );
    assert!(t0.elapsed() >= WAIT_GRACE);
    t.call(
        "send_to_claude_code",
        in_chat("Garden", json!({ "message": "weed it" })),
    );
    let other = t.text("wait_for_machine", wait_args("Plans", 5));
    assert_eq!(other, "There is nothing to wait for: Orion has no work of this chat.");
    assert!(t.call("wait_for_machine", json!({})).is_error);
}
