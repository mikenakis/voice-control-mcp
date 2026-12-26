// [Claude] What the Durable Object Relay decides without touching the Workers runtime: its timeouts, its record of the
// [Claude] machines that have connected, and what it says about a machine that is not connected. Pure, so that tests
// [Claude] run on the host; the Durable Object itself is in relay_object.rs.

use crate::routing::KnownMachine;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use voice_control_shared::protocol::{Outcome, ToolResult};
use voice_control_shared::{Config, capital};

/// [Claude] Is how long a call waits for the answer of a machine.
/// [Claude] A call of the tool `wait` waits longer (`wait_timeout_ms`), because the machine answers it only at the end
/// [Claude] of its wait.
pub const CALL_TIMEOUT_MS: u64 = 15_000;
/// [Claude] Is how much longer than the wait of the machine a call of the tool `wait` waits for its answer.
pub const WAIT_TOOL_EXTRA_MS: u64 = 5_000;
/// [Claude] Is how long the Worker waits for the Durable Object Relay before it answers that Claude Code was late.
/// [Claude] claude.ai hangs up on a call after 240 s without a byte of the reply, so the Worker answers 20 s before
/// [Claude] that.
pub const HARD_TIMEOUT_MS: u64 = 220_000;

/// [Claude] Returns how long a call of the tool `wait` waits for the answer of a machine whose wait lasts up to
/// [Claude] `seconds`.
pub fn wait_timeout_ms(seconds: u64) -> u64 {
    seconds * 1000 + WAIT_TOOL_EXTRA_MS
}

/// [Claude] Is how often a call held during the restart of a daemon looks again for its connection.
pub const RESTART_POLL_MS: u64 = 500;

// [Claude] Cloudflare now and then resets the Durable Object Relay: the call in flight fails with
// [Claude] "Network connection lost", and for about 15 s every new call fails with "internal error", until the machines
// [Claude] reconnect.
// [Claude] The work on the machines is not affected, so voice Claude only needs to ask again.
pub fn relay_restarting() -> ToolResult {
    ToolResult::error(
        "Voice Control MCP is restarting. Try again in a few seconds; the work on the machine keeps running.",
    )
}

pub fn late() -> ToolResult {
    ToolResult::error("Claude Code didn't answer in time. Ask for the status before trying again.")
}

/// [Claude] Returns what voice Claude hears when the machine named `spoken` did not answer a call in time.
pub fn machine_late(spoken: &str) -> ToolResult {
    ToolResult::error(format!(
        "{spoken} didn't answer in time. The request may still have gone through: ask for the status before trying again."
    ))
}

/// [Claude] Is the storage key of the machines that have connected, by machine.
/// [Claude] The Durable Object Relay learns the machines from the connections of their daemons, so this record is its
/// [Claude] only list of them.
pub const MACHINES_KEY: &str = "machines";

/// [Claude] Returns the storage key of the machine that got the latest message from the chat `chat_id`.
/// [Claude] Each chat has its own, because the work of a machine belongs to the chat that started it.
pub fn last_machine_key(chat_id: &str) -> String {
    format!("lastMachine:{chat_id}")
}

/// [Claude] Is the beginning of the storage keys of the outcomes kept for chats (`kept_outcome_key`).
pub const KEPT_OUTCOME_PREFIX: &str = "outcome:";

/// [Claude] Is how long an outcome is kept for a chat that does not hear it: one week, in milliseconds.
pub const OUTCOME_KEPT_MS: f64 = 7.0 * 24.0 * 60.0 * 60.0 * 1000.0;

/// [Claude] Returns the storage key of the outcome kept for the chat `chat_id`.
/// [Claude] Each chat has one, which holds only its latest outcome not heard yet.
pub fn kept_outcome_key(chat_id: &str) -> String {
    format!("{KEPT_OUTCOME_PREFIX}{chat_id}")
}

/// [Claude] Represents an outcome of the work of a chat that the chat has not heard yet: its key (`Outcome::key`), the
/// [Claude] name of its machine, its text, and when the MCP server took it from the machine (milliseconds since 1970).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptOutcome {
    pub key: String,
    pub machine_name: String,
    pub text: String,
    pub at: f64,
}

impl KeptOutcome {
    /// [Claude] Returns whether the outcome is too old to tell at the time `now`.
    pub fn expired(&self, now: f64) -> bool {
        now - self.at >= OUTCOME_KEPT_MS
    }

    /// [Claude] Returns whether the outcome comes from `machine`, whose name every key of its outcomes starts with.
    pub fn is_from(&self, machine: &str) -> bool {
        self.key.starts_with(&format!("{}:", machine.to_lowercase()))
    }
}

/// [Claude] Returns the reply of a wait, given the outcomes of its machine that were kept for the chat (`outcomes`).
/// [Claude] A reply that speaks of the end of the work it followed without telling its outcome (`follows`) gets
/// [Claude] instead the latest of those outcomes that is an outcome of that work, because another chat handed it over,
/// [Claude] and so the chat of the wait has not heard it yet.
pub fn settle_wait(mut result: ToolResult, outcomes: &[KeptOutcome]) -> ToolResult {
    let Some(follows) = result.follows.take() else {
        return result;
    };
    if let Some(outcome) = outcomes
        .iter()
        .rev()
        .find(|o| o.key.starts_with(&follows) && !result.heard.contains(&o.key))
    {
        result.text = outcome.text.clone();
        result.is_error = false;
        result.heard.push(outcome.key.clone());
    }
    result
}

/// [Claude] Returns the outcomes to tell before a reply, as progress updates `(name of the machine, text)`, leaving
/// [Claude] out those that the reply tells itself (`heard`).
pub fn untold(outcomes: &[KeptOutcome], heard: &[String]) -> Vec<(String, String)> {
    outcomes
        .iter()
        .filter(|o| !heard.contains(&o.key))
        .map(|o| (o.machine_name.clone(), o.text.clone()))
        .collect()
}

/// [Claude] Represents a machine that has connected, with the time it was last seen connected, and the time its daemon
/// [Claude] exited for a restart, if it has not connected again since.
/// [Claude] The times are milliseconds since 1970, as `Date.now()` gives them, kept as JavaScript numbers (`f64`), because
/// [Claude] storage gives back every number as one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeenMachine {
    #[serde(flatten)]
    pub known: KnownMachine,
    pub last_seen: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restarting_at: Option<f64>,
}

/// [Claude] Is the record of the machines that have connected, kept in the order in which they first connected.
pub type Machines = IndexMap<String, SeenMachine>;

/// [Claude] Returns the record of the machines in `stored`, leaving out any entry that is not a machine, so that an
/// [Claude] entry written by an older version never locks the Durable Object out of the other machines.
pub fn machines_from(stored: Value) -> Machines {
    let Value::Object(entries) = stored else {
        return Machines::new();
    };
    entries
        .into_iter()
        .filter_map(|(key, entry)| Some((key, serde_json::from_value(entry).ok()?)))
        .collect()
}

/// [Claude] Returns the refusal of send_to_claude_code while machines wait for the answers to questions of the calling
/// [Claude] chat: each question `(name of the machine, Outcome)`, and the three ways to deal with it.
/// [Claude] The refusal names the questions in `heard`, because it tells them.
pub fn questions_first(questions: &[(String, Outcome)]) -> ToolResult {
    let names: Vec<&str> = questions.iter().map(|(name, _)| name.as_str()).collect();
    let told: Vec<&str> = questions.iter().map(|(_, q)| q.text.as_str()).collect();
    let (waits, them) = if questions.len() == 1 {
        (
            format!("{} waits for the answer to a question of this chat", names[0]),
            "the question",
        )
    } else {
        (
            format!("{} wait for the answers to questions of this chat", names.join(" and ")),
            "each question",
        )
    };
    ToolResult {
        heard: questions.iter().map(|(_, q)| q.key.clone()).collect(),
        ..ToolResult::error(format!(
            "Nothing was sent, because {waits}:\n\n{}\n\nTell the user {them}, unless the user has already heard \
             it. Then deal with {them} in one of three ways, and send again:\n1. When the user has answered it, call \
             answer with its ref and the words of the user.\n2. When the user doesn't want it answered any more, or \
             has settled the matter some other way or moved on, call drop_question with its ref: this frees the \
             machine.\n3. When you have told the user and wait for the answer, call asked_user with its ref: the \
             machine stays busy, and this chat can send work to other machines meanwhile.",
            told.join("\n\n")
        ))
    }
}

/// [Claude] Returns `result` with the progress updates of the machines before it: each progress update
/// [Claude] `(name, text)` with the prefix "Progress update from <name>:", then "Now, your question:" before the text
/// [Claude] of `result`.
/// [Claude] Without progress updates, `result` is returned as it is.
pub fn with_progress_updates(updates: &[(String, String)], result: ToolResult) -> ToolResult {
    if updates.is_empty() {
        return result;
    }
    let told: Vec<String> = updates
        .iter()
        .map(|(name, text)| format!("Progress update from {name}: {text}"))
        .collect();
    ToolResult {
        text: format!("{}\n\nNow, your question: {}", told.join("\n\n"), result.text),
        ..result
    }
}

/// [Claude] Returns how voice Claude names `machine`, falling back to the machine itself for one never seen.
pub fn name_of(machines: &Machines, machine: &str) -> String {
    machines
        .get(machine)
        .map_or_else(|| capital(machine), |m| m.known.name.clone())
}

/// [Claude] Returns what voice Claude hears about `machine`, which is not connected, at the time `now`.
pub fn offline(config: &Config, machines: &Machines, machine: &str, now: f64) -> ToolResult {
    let known = machines.get(machine);
    let ago = match known.map(|k| k.last_seen).filter(|last| *last != 0.0) {
        Some(last) => {
            let mins = ((now - last) / 60_000.0).round().max(1.0) as i64;
            format!(
                " It was last connected {mins} minute{} ago.",
                if mins == 1 { "" } else { "s" }
            )
        }
        None => String::new(),
    };
    let user = capital(&config.user);
    if machine == config.default_machine {
        return ToolResult::error(format!(
            "{} isn't connected right now, so I can't reach Claude Code.{ago}",
            capital(config.default_machine_name())
        ));
    }
    match known {
        None => ToolResult::error(format!(
            "No machine called \"{machine}\" has connected to Voice Control MCP, so I can't reach Claude Code there. {user} starts Voice Control MCP there."
        )),
        Some(known) => ToolResult::error(format!(
            "{} isn't connected right now, so I can't reach Claude Code there. {user} starts Voice Control MCP there.{ago}",
            capital(&known.known.name)
        )),
    }
}

/// [Claude] Returns what /health tells about each machine: the machines that have connected, then any other machine
/// [Claude] with an open socket, each with its name, whether it is connected, and when it was last seen connected.
pub fn status(machines: &Machines, online: &[String]) -> Value {
    let mut all: Vec<&str> = machines.keys().map(String::as_str).collect();
    for machine in online {
        if !all.contains(&machine.as_str()) {
            all.push(machine);
        }
    }
    let entries = all.into_iter().map(|m| {
        let seen = machines.get(m);
        let entry = json!({
            "name": name_of(machines, m),
            "online": online.iter().any(|o| o == m),
            "lastSeen": seen.map(|s| s.last_seen as i64),
        });
        (m.to_string(), entry)
    });
    Value::Object(entries.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Config {
        Config::parse(Some(include_str!("../../shared/sample-config.json")), "sample").unwrap()
    }

    fn seen(machine: &str, name: &str, last_seen: f64) -> (String, SeenMachine) {
        let known = KnownMachine {
            machine: machine.into(),
            prefix: "m".into(),
            name: name.into(),
        };
        (
            machine.to_string(),
            SeenMachine {
                known,
                last_seen,
                restarting_at: None,
            },
        )
    }

    #[test]
    fn a_machine_that_is_not_connected() {
        let c = sample();
        let machines: Machines = [seen("vega", "Vega", 1_000.0)].into_iter().collect();
        assert_eq!(
            offline(&c, &machines, "orion", 0.0).text,
            "Orion isn't connected right now, so I can't reach Claude Code."
        );
        assert_eq!(
            offline(&c, &machines, "vega", 151_000.0).text,
            "Vega isn't connected right now, so I can't reach Claude Code there. Alex starts Voice Control MCP there. It was last connected 3 minutes ago."
        );
        assert_eq!(
            offline(&c, &machines, "vega", 11_000.0).text,
            "Vega isn't connected right now, so I can't reach Claude Code there. Alex starts Voice Control MCP there. It was last connected 1 minute ago."
        );
        let lyra = offline(&c, &machines, "lyra", 0.0);
        assert!(lyra.is_error);
        assert_eq!(
            lyra.text,
            "No machine called \"lyra\" has connected to Voice Control MCP, so I can't reach Claude Code there. Alex starts Voice Control MCP there."
        );
    }

    #[test]
    fn the_record_of_the_machines_reads_what_the_typescript_version_stored() {
        let stored = r#"{"orion":{"machine":"orion","prefix":"j","name":"Orion","lastSeen":1765000000000,"restartingAt":1765000000001},
                         "vega":{"machine":"vega","prefix":"m","name":"Vega","lastSeen":5},"old":{"name":"Old"}}"#;
        let machines = machines_from(serde_json::from_str(stored).unwrap());
        assert_eq!(machines.keys().collect::<Vec<_>>(), ["orion", "vega"]);
        assert_eq!(machines["orion"].restarting_at, Some(1765000000001.0));
        assert_eq!(
            serde_json::to_string(&machines["vega"]).unwrap(),
            r#"{"machine":"vega","prefix":"m","name":"Vega","lastSeen":5.0}"#
        );
        assert_eq!(
            status(&machines, &["lyra".to_string(), "vega".to_string()]).to_string(),
            r#"{"orion":{"name":"Orion","online":false,"lastSeen":1765000000000},"vega":{"name":"Vega","online":true,"lastSeen":5},"lyra":{"name":"Lyra","online":true,"lastSeen":null}}"#
        );
    }

    #[test]
    fn progress_updates_come_before_the_reply_with_the_name_of_each_machine() {
        let reply = ToolResult::ok("Vega is working on: tests.");
        assert_eq!(with_progress_updates(&[], reply.clone()), reply);
        let updates = [
            ("the NUC".to_string(), "The NUC finished. Done.".to_string()),
            ("Vega".to_string(), "Vega failed. No disk.".to_string()),
        ];
        assert_eq!(
            with_progress_updates(&updates, reply).text,
            "Progress update from the NUC: The NUC finished. Done.\n\nProgress update from Vega: Vega failed. No disk.\n\nNow, your question: Vega is working on: tests."
        );
        assert!(with_progress_updates(&updates, ToolResult::error("Lyra isn't connected.")).is_error);
    }

    #[test]
    fn send_to_claude_code_is_refused_with_each_open_question_of_the_chat_and_the_three_ways_out() {
        let question = |key: &str, text: &str| Outcome {
            chat_id: "c".into(),
            key: key.into(),
            text: text.into(),
        };
        let one = questions_first(&[(
            "Vega".into(),
            question(
                "vega:m2:question:1:1",
                "Vega asked: Which program opens the images? (Ref vega.kqfa.)",
            ),
        )]);
        assert!(one.is_error);
        assert_eq!(one.heard, ["vega:m2:question:1:1"]);
        assert_eq!(
            one.text,
            "Nothing was sent, because Vega waits for the answer to a question of this chat:\n\nVega asked: Which \
             program opens the images? (Ref vega.kqfa.)\n\nTell the user the question, unless the user has already \
             heard it. Then deal with the question in one of three ways, and send again:\n1. When the user has \
             answered it, call answer with its ref and the words of the user.\n2. When the user doesn't want it \
             answered any more, or has settled the matter some other way or moved on, call drop_question with its \
             ref: this frees the machine.\n3. When you have told the user and wait for the answer, call asked_user \
             with its ref: the machine stays busy, and this chat can send work to other machines meanwhile."
        );
        let two = questions_first(&[
            (
                "Vega".into(),
                question("vega:m2:question:1:1", "Vega asked: Which? (Ref vega.kqfa.)"),
            ),
            (
                "Orion".into(),
                question("orion:j4:question:2:1", "Orion asked: Where? (Ref orion.bcde.)"),
            ),
        ]);
        assert_eq!(two.heard.len(), 2);
        assert!(two.text.starts_with(
            "Nothing was sent, because Vega and Orion wait for the answers to questions of this chat:\n\nVega asked: \
             Which? (Ref vega.kqfa.)\n\nOrion asked: Where? (Ref orion.bcde.)\n\nTell the user each question,"
        ));
    }

    #[test]
    fn a_wait_outlasts_the_machine_but_not_the_worker() {
        use voice_control_shared::protocol::MAX_WAIT_SECONDS;
        assert_eq!(wait_timeout_ms(MAX_WAIT_SECONDS), 215_000);
        assert!(wait_timeout_ms(MAX_WAIT_SECONDS) > CALL_TIMEOUT_MS);
        assert!(wait_timeout_ms(MAX_WAIT_SECONDS) < HARD_TIMEOUT_MS);
        assert_eq!(wait_timeout_ms(0), 5_000);
    }

    #[test]
    fn a_wait_that_speaks_of_the_end_of_its_work_tells_an_outcome_of_that_work_kept_for_the_chat() {
        let kept = |key: &str, text: &str| KeptOutcome {
            key: key.into(),
            machine_name: "Vega".into(),
            text: text.into(),
            at: 1_000.0,
        };
        let already = || ToolResult {
            follows: Some("vega:m2:".into()),
            ..ToolResult::ok("Already told.")
        };
        let outcomes = [
            kept("vega:m1:done:1:0", "Vega finished. Old."),
            kept("vega:m2:done:1:0", "Vega finished. New."),
        ];
        let settled = settle_wait(already(), &outcomes);
        assert_eq!(settled.text, "Vega finished. New.");
        assert_eq!(settled.heard, ["vega:m2:done:1:0"]);
        assert_eq!(settled.follows, None);
        assert_eq!(
            untold(&outcomes, &settled.heard),
            [("Vega".to_string(), "Vega finished. Old.".to_string())]
        );
        // [Claude] Without an outcome of that work, the reply stays as it is.
        let alone = settle_wait(already(), &outcomes[..1]);
        assert_eq!(alone.text, "Already told.");
        assert!(alone.heard.is_empty());
        let told = ToolResult::ok("Vega finished. Now.");
        assert_eq!(settle_wait(told.clone(), &outcomes), told);
        assert!(outcomes[0].is_from("Vega"));
        assert!(!outcomes[0].is_from("veg"));
    }

    #[test]
    fn an_outcome_is_told_unless_the_reply_tells_it_and_is_kept_for_a_week() {
        let kept = |key: &str, machine_name: &str, text: &str| KeptOutcome {
            key: key.into(),
            machine_name: machine_name.into(),
            text: text.into(),
            at: 1_000.0,
        };
        let outcomes = [
            kept("vega:m1:done:1:0", "Vega", "Vega finished. Tidied."),
            kept("orion:j2:question:1:1", "Orion", "Orion asked: Which one?"),
        ];
        assert_eq!(
            untold(&outcomes, &["orion:j2:question:1:1".to_string()]),
            [("Vega".to_string(), "Vega finished. Tidied.".to_string())]
        );
        assert_eq!(untold(&outcomes, &[]).len(), 2);
        assert_eq!(kept_outcome_key("0f8e2c1a"), "outcome:0f8e2c1a");
        let week = 7.0 * 24.0 * 3_600_000.0;
        assert!(!outcomes[0].expired(1_000.0 + week - 1.0));
        assert!(outcomes[0].expired(1_000.0 + week));
        let stored = r#"{"key":"k","machineName":"Vega","text":"t","at":5}"#;
        assert_eq!(
            serde_json::from_str::<KeptOutcome>(stored).unwrap(),
            KeptOutcome {
                key: "k".into(),
                machine_name: "Vega".into(),
                text: "t".into(),
                at: 5.0
            }
        );
    }
}
