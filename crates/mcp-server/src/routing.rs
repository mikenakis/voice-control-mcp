// [Claude] Which machine a call of the MCP server goes to, and which machine a connecting daemon says it is. Pure, so
// [Claude] that tests run on the host.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use voice_control_shared::protocol::{
    JOB_PREFIX_HEADER, MACHINE_HEADER, MACHINE_NAME_HEADER, ToolResult, decode_uri_component, machine_of_ref,
};
use voice_control_shared::{Config, js, machine_named};

/// [Claude] Represents a machine as the MCP server knows it: what its daemon said in its headers when it connected.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KnownMachine {
    pub machine: String,
    pub prefix: String,
    pub name: String,
}

/// [Claude] Returns the machine that a connecting daemon describes in its headers, or why the MCP server refuses it.
pub fn agent_of(header: impl Fn(&str) -> Option<String>) -> Result<KnownMachine, String> {
    let Some(machine) = machine_named(&header(MACHINE_HEADER).unwrap_or_default()) else {
        return Err(format!("{MACHINE_HEADER} must name the machine, like \"desktop\"."));
    };
    let prefix = header(JOB_PREFIX_HEADER)
        .map(|p| p.trim().to_lowercase())
        .unwrap_or_default();
    if !(prefix.len() == 1 && prefix.bytes().all(|b| b.is_ascii_lowercase())) {
        return Err(format!(
            "{JOB_PREFIX_HEADER} must be the letter that the job names of the machine start with."
        ));
    }
    // [Claude] Leave the name empty when it is malformed, so that the check below refuses it.
    let name = decode_uri_component(&header(MACHINE_NAME_HEADER).unwrap_or_default())
        .map(|n| n.trim().to_string())
        .unwrap_or_default();
    if name.is_empty() || name.encode_utf16().count() > 40 {
        return Err(format!(
            "{MACHINE_NAME_HEADER} must be how voice Claude names the machine, like \"the desktop\", URI-encoded."
        ));
    }
    Ok(KnownMachine { machine, prefix, name })
}

/// [Claude] Returns the machine named by a loosely typed value (`machineNamed(raw)` of the TypeScript version, which
/// [Claude] takes the value as text).
fn machine_named_value(raw: Option<&Value>) -> Option<String> {
    machine_named(&js::text(raw))
}

/// [Claude] Are the actions that name a question by its reference, which names the machine of the question.
const QUESTION_ACTIONS: [&str; 3] = ["answer", "drop_question", "asked_user"];

/// [Claude] Returns the machine a call goes to: the one that the reference of the question it is about names, else the
/// [Claude] one it names, else the default machine of the configuration for new work, else the one that got the latest
/// [Claude] message.
pub fn route_of(config: &Config, name: &str, args: &Map<String, Value>, last_machine: Option<&str>) -> String {
    let from_ref = if QUESTION_ACTIONS.contains(&name) {
        machine_of_ref(args.get("ref"))
    } else {
        None
    };
    if let Some(named) = from_ref.or_else(|| machine_named_value(args.get("machine"))) {
        return named;
    }
    if name == "send_to_claude_code" && args.get("new_work") == Some(&Value::Bool(true)) {
        return config.default_machine.clone();
    }
    last_machine.map_or_else(|| config.default_machine.clone(), str::to_string)
}

/// [Claude] Represents the reply of one connected machine to anything_waiting.
pub struct WaitingReply {
    pub machine: String,
    pub name: String,
    pub result: ToolResult,
}

/// [Claude] Joins the replies of the connected machines to anything_waiting.
/// [Claude] With only the default machine connected, its reply is passed on as it is; the other machines are mentioned
/// [Claude] only while they are connected, because Voice Control MCP may run there only now and then.
pub fn join_waiting(
    config: &Config,
    mut replies: Vec<WaitingReply>,
    default_offline: Option<ToolResult>,
) -> ToolResult {
    if replies.len() == 1 && replies[0].machine == config.default_machine {
        return replies.remove(0).result;
    }
    let is_error = replies.iter().all(|r| r.result.is_error);
    let heard = replies.iter().flat_map(|r| r.result.heard.iter().cloned()).collect();
    let parts: Vec<String> = default_offline
        .map(|offline| offline.text)
        .into_iter()
        .chain(replies.into_iter().map(|r| format!("On {}: {}", r.name, r.result.text)))
        .collect();
    ToolResult {
        text: parts.join("\n\n"),
        is_error,
        heard,
        follows: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use voice_control_shared::protocol::encode_uri_component;

    fn sample() -> Config {
        Config::parse(Some(include_str!("../../shared/sample-config.json")), "sample").unwrap()
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn routing_by_the_reference_else_the_machine_named_else_the_default_for_new_work_else_the_latest() {
        let c = sample();
        let route = |name: &str, a: Value, last: Option<&str>| route_of(&c, name, &args(a), last);
        assert_eq!(
            route(
                "send_to_claude_code",
                json!({"message": "x", "new_work": true}),
                Some("vega")
            ),
            "orion"
        );
        assert_eq!(
            route("send_to_claude_code", json!({"message": "x"}), Some("vega")),
            "vega"
        );
        assert_eq!(route("send_to_claude_code", json!({"message": "x"}), None), "orion");
        assert_eq!(
            route(
                "send_to_claude_code",
                json!({"message": "x", "new_work": true, "machine": "Vega"}),
                None
            ),
            "vega"
        );
        assert_eq!(
            route(
                "send_to_claude_code",
                json!({"message": "x", "machine": "lyra"}),
                Some("orion")
            ),
            "lyra"
        );
        assert_eq!(route("get_status", json!({"machine": "orion"}), Some("vega")), "orion");
        assert_eq!(route("get_status", json!({}), Some("vega")), "vega");
        assert_eq!(route("get_status", json!({}), None), "orion");
        assert_eq!(
            route("answer", json!({"ref": "vega.kqfa", "answer": "yes"}), Some("orion")),
            "vega"
        );
        assert_eq!(
            route("answer", json!({"ref": "kqfa", "answer": "yes"}), Some("lyra")),
            "lyra"
        );
        assert_eq!(route("stop", json!({}), Some("vega")), "vega");
        assert_eq!(
            route("drop_question", json!({"ref": "vega.kqfa"}), Some("orion")),
            "vega"
        );
        assert_eq!(route("asked_user", json!({"ref": "vega.kqfa"}), Some("orion")), "vega");
    }

    #[test]
    fn a_connecting_daemon_names_its_machine_its_job_letter_and_its_spoken_name_in_headers() {
        let good = HashMap::from([
            (MACHINE_HEADER, "Vega".to_string()),
            (JOB_PREFIX_HEADER, "m".to_string()),
            (MACHINE_NAME_HEADER, encode_uri_component("Vega")),
        ]);
        let with = |key: &'static str, value: &str| {
            let mut h = good.clone();
            h.insert(key, value.to_string());
            h
        };
        let agent = |h: &HashMap<&str, String>| agent_of(|name| h.get(name).cloned());
        let vega = KnownMachine {
            machine: "vega".into(),
            prefix: "m".into(),
            name: "Vega".into(),
        };
        assert_eq!(agent(&good), Ok(vega.clone()));
        assert_eq!(
            agent(&with(MACHINE_NAME_HEADER, "Orion")),
            Ok(KnownMachine {
                name: "Orion".into(),
                ..vega
            })
        );
        assert!(agent(&with(MACHINE_HEADER, "")).is_err());
        assert!(agent(&with(JOB_PREFIX_HEADER, "mm")).is_err());
        assert!(agent(&with(JOB_PREFIX_HEADER, "1")).is_err());
        assert!(agent(&with(MACHINE_NAME_HEADER, "%E0%A4%A")).is_err());
        assert!(agent(&HashMap::from([(MACHINE_HEADER, "orion".to_string())])).is_err());
    }

    #[test]
    fn anything_waiting_the_default_machine_alone_as_before_another_machine_named_when_connected() {
        let c = sample();
        let orion = || WaitingReply {
            machine: "orion".into(),
            name: "Orion".into(),
            result: ToolResult::ok("Nothing needs you."),
        };
        let vega = || WaitingReply {
            machine: "vega".into(),
            name: "Vega".into(),
            result: ToolResult::ok("Vega asked: which folder?"),
        };
        assert_eq!(
            join_waiting(&c, vec![orion()], None),
            ToolResult::ok("Nothing needs you.")
        );
        assert_eq!(
            join_waiting(&c, vec![orion(), vega()], None),
            ToolResult::ok("On Orion: Nothing needs you.\n\nOn Vega: Vega asked: which folder?")
        );
        assert_eq!(
            join_waiting(&c, vec![vega()], Some(ToolResult::error("Orion isn't connected."))).text,
            "Orion isn't connected.\n\nOn Vega: Vega asked: which folder?"
        );
    }
}
