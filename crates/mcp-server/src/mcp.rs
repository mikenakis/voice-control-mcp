// MCP over Streamable HTTP: stateless, JSON replies only (no SSE), which works in Claude voice mode on
// Android. Pure: the tool runner is passed in, so tests run on the host.

use futures_util::future::join_all;
use serde_json::{Map, Value, json};
use voice_control_shared::protocol::{
    LISTING_ACTION, TOOL_NAMES, ToolResult, WAIT_ACTION, WAIT_TOOL, action_listing, actions, check_parameters,
    server_instructions, server_title, tools, wait_action,
};
use voice_control_shared::{Config, js};

pub const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// [Claude] Runs a call of the tool `tool`: the wait, for the tool `wait`, or the action that a call of `multitool`
/// [Claude] names, after checking its parameters.
/// [Claude] `list_actions` and every refusal are answered here in the Worker, so they work even while every machine is
/// [Claude] offline.
/// [Claude] `run_tool` runs one action on a machine, with parameters already checked.
pub async fn dispatch<R>(config: &Config, tool: &str, args: &Value, run_tool: &R) -> ToolResult
where
    R: AsyncFn(&'static str, Map<String, Value>) -> ToolResult,
{
    if tool == WAIT_TOOL {
        if let Some(action) = args.get("action") {
            return ToolResult::error(format!(
                "The tool {WAIT_TOOL} has no actions. For the action \"{}\", call multitool.",
                js::text(Some(action)).trim()
            ));
        }
        // [Claude] Take the parameters given without `parameters` around them too, because a conversation that started
        // [Claude] while the tool `wait` took its parameters directly still calls it that way.
        let given = args.get("parameters").unwrap_or(args);
        return match check_parameters(&wait_action(config), Some(given)) {
            Ok(parameters) => run_tool(WAIT_ACTION, parameters).await,
            Err(error) => ToolResult::error(error),
        };
    }
    let name = js::text(args.get("action")).trim().to_string();
    if name == LISTING_ACTION {
        return ToolResult::ok(action_listing(config));
    }
    let all = actions(config);
    let Some(action) = all.iter().find(|a| a.name == name) else {
        // [Claude] Point a call that tries to wait through multitool to the tool wait, because voice Claude may know
        // [Claude] the wait as an action.
        if name == WAIT_TOOL || name == WAIT_ACTION {
            return ToolResult::error(format!("To wait, call the tool {WAIT_TOOL}, not an action of {tool}."));
        }
        let names: Vec<&str> = std::iter::once(LISTING_ACTION)
            .chain(all.iter().map(|a| a.name))
            .collect();
        return ToolResult::error(format!(
            "There is no action \"{name}\". The actions of {tool} are: {}. Call \"{LISTING_ACTION}\" to see the actions and their parameters.",
            names.join(", ")
        ));
    };
    match check_parameters(action, args.get("parameters")) {
        Ok(parameters) => run_tool(action.name, parameters).await,
        Err(error) => ToolResult::error(error),
    }
}

/// [Claude] Returns whether a JSON value is truthy, as JavaScript decides it.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// [Claude] Returns the reply to one JSON-RPC message, or nothing for a notification, a response or junk.
pub async fn handle_rpc<R>(config: &Config, public_url: &str, m: &Value, run_tool: &R) -> Option<Value>
where
    R: AsyncFn(&'static str, Map<String, Value>) -> ToolResult,
{
    // [Claude] Answer nothing to a response or junk.
    let message = m.as_object()?;
    let method = message.get("method");
    if !truthy(method) {
        return None;
    }
    let id = message.get("id");
    let is_notification = matches!(id, None | Some(Value::Null));
    // [Claude] Leave out the id of a reply when the message had none, as JSON.stringify leaves out `undefined`.
    let ok = |result: Value| {
        let mut reply = Map::new();
        reply.insert("jsonrpc".into(), json!("2.0"));
        if let Some(id) = id {
            reply.insert("id".into(), id.clone());
        }
        reply.insert("result".into(), result);
        Some(Value::Object(reply))
    };
    let fail = |code: i64, text: String| {
        Some(
            json!({ "jsonrpc": "2.0", "id": id.cloned().unwrap_or(Value::Null), "error": { "code": code, "message": text } }),
        )
    };
    let params = message.get("params");
    let param = |key: &str| params.and_then(|p| p.get(key));

    match method.and_then(Value::as_str) {
        Some("initialize") => {
            let asked = js::text(param("protocolVersion"));
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&PROTOCOL_VERSIONS[0]);
            ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": {
                    "name": "voice-control-mcp",
                    "title": server_title(config),
                    "version": "0.1.0",
                    "icons": icons(public_url),
                },
                "instructions": server_instructions(config),
            }))
        }
        Some("ping") => {
            if is_notification {
                None
            } else {
                ok(json!({}))
            }
        }
        Some("tools/list") => ok(json!({ "tools": tools() })),
        Some("tools/call") => {
            let name = js::text(param("name"));
            let Some(tool) = TOOL_NAMES.iter().find(|t| **t == name) else {
                return fail(-32602, format!("Unknown tool: {name}"));
            };
            let empty = json!({});
            let args = match param("arguments") {
                None | Some(Value::Null) => &empty,
                Some(args) => args,
            };
            let result = dispatch(config, tool, args, run_tool).await;
            let mut reply = json!({ "content": [{ "type": "text", "text": result.text }] });
            if result.is_error {
                reply["isError"] = json!(true);
            }
            ok(reply)
        }
        _ => {
            if is_notification {
                None
            } else {
                fail(-32601, format!("Method not found: {}", js::text(method)))
            }
        }
    }
}

/// [Claude] Represents an HTTP response of the MCP endpoint, before it becomes a Response of the Worker.
#[derive(Debug, PartialEq)]
pub struct HttpReply {
    pub status: u16,
    /// [Claude] The headers of the response, in order.
    pub headers: Vec<(&'static str, &'static str)>,
    /// [Claude] The body of the response; nothing for a response without a body.
    pub body: Option<String>,
}

impl HttpReply {
    pub fn json(body: &Value, status: u16) -> HttpReply {
        HttpReply {
            status,
            headers: vec![("Content-Type", "application/json")],
            body: Some(body.to_string()),
        }
    }
}

/// [Claude] Returns the icons of the server, which the Worker serves under `public_url`, the address that clients reach
/// [Claude] it at.
fn icons(public_url: &str) -> Value {
    json!([
        { "src": format!("{public_url}/favicon.svg"), "mimeType": "image/svg+xml", "sizes": ["any"] },
        { "src": format!("{public_url}/favicon.ico"), "mimeType": "image/x-icon", "sizes": ["16x16", "32x32", "48x48"] },
    ])
}

/// One HTTP request to the MCP endpoint, after the access check.
/// [Claude] `body` is the text of the request body, which only a POST reads.
pub async fn handle_mcp_http<R>(config: &Config, public_url: &str, method: &str, body: &str, run_tool: &R) -> HttpReply
where
    R: AsyncFn(&'static str, Map<String, Value>) -> ToolResult,
{
    if method != "POST" {
        return HttpReply {
            status: 405,
            headers: vec![("Content-Type", "text/plain;charset=UTF-8"), ("Allow", "POST")],
            body: Some("voice-control-mcp MCP server: send JSON-RPC with POST.".into()),
        };
    }
    let Ok(body) = serde_json::from_str::<Value>(body) else {
        return HttpReply::json(
            &json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } }),
            400,
        );
    };
    let messages = match &body {
        Value::Array(messages) => messages.iter().collect(),
        single => vec![single],
    };
    let replies: Vec<Value> = join_all(
        messages
            .into_iter()
            .map(|m| handle_rpc(config, public_url, m, run_tool)),
    )
    .await
    .into_iter()
    .flatten()
    .collect();
    match (replies.is_empty(), body.is_array()) {
        (true, _) => HttpReply {
            status: 202,
            headers: vec![],
            body: None,
        },
        (false, true) => HttpReply::json(&Value::Array(replies), 200),
        (false, false) => HttpReply::json(&replies[0], 200),
    }
}

/// Constant-time string compare, so the token check does not leak timing.
pub fn same_secret(a: &str, b: &str) -> bool {
    let (a, b): (Vec<u16>, Vec<u16>) = (a.encode_utf16().collect(), b.encode_utf16().collect());
    if a.is_empty() || b.is_empty() || a.len() != b.len() {
        return false;
    }
    a.iter().zip(&b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_executor::block_on;

    fn sample() -> Config {
        Config::parse(Some(include_str!("../../shared/sample-config.json")), "sample").unwrap()
    }

    async fn ran(name: &'static str, args: Map<String, Value>) -> ToolResult {
        ToolResult::ok(format!("ran {name} {}", Value::Object(args)))
    }

    const CHAT_ID: &str = "0f8e2c1a-3b4d-4e5f-8a9b-0c1d2e3f4a5b";
    const CHAT_FIELDS: &str = r#""chat_id":"0f8e2c1a-3b4d-4e5f-8a9b-0c1d2e3f4a5b","chat_name":"Plans""#;
    const CHAT_JSON: &str = r#"{"chat_id":"0f8e2c1a-3b4d-4e5f-8a9b-0c1d2e3f4a5b","chat_name":"Plans"}"#;

    fn chat() -> Value {
        json!({"chat_id": CHAT_ID, "chat_name": "Plans"})
    }

    async fn never(_: &'static str, _: Map<String, Value>) -> ToolResult {
        panic!("a call answered by the Worker must not reach a machine")
    }

    #[test]
    fn mcp_initialize_tools_list_tools_call_notifications_unknown_tool() {
        let c = sample();
        let rpc = |m: Value| block_on(handle_rpc(&c, "https://mcp.example.com", &m, &ran));
        let init = rpc(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(
            init["result"]["serverInfo"]["icons"][1]["src"],
            "https://mcp.example.com/favicon.ico"
        );
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("call `multitool` with action \"list_actions\""));
        assert!(!regex::Regex::new(r"\bjobs?\b").unwrap().is_match(instructions));
        let old =
            rpc(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "1999"}}))
                .unwrap();
        assert_eq!(old["result"]["protocolVersion"], "2025-11-25");
        let list = rpc(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["multitool", "wait"]);
        let call = |args: Value, tool: &str| {
            rpc(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": tool, "arguments": args}}))
                .unwrap()["result"]
                .clone()
        };
        assert_eq!(
            call(json!({"action": "anything_waiting", "parameters": chat()}), "multitool")["content"],
            json!([{"type": "text", "text": format!("ran anything_waiting {CHAT_JSON}")}])
        );
        assert_eq!(
            call(
                json!({"action": "get_status", "parameters": {"chat_id": CHAT_ID, "chat_name": "Plans", "machine": "orion", "after": 0}}),
                "multitool"
            )["content"][0]["text"],
            format!("ran get_status {{{CHAT_FIELDS},\"machine\":\"orion\",\"after\":0}}")
        );
        assert_eq!(
            call(
                json!({"action": "stop", "parameters": format!("{{{CHAT_FIELDS},\"machine\":\"orion\"}}")}),
                "multitool"
            )["content"][0]["text"],
            format!("ran stop {{{CHAT_FIELDS},\"machine\":\"orion\"}}")
        );
        assert_eq!(
            call(json!({"parameters": chat()}), "wait")["content"][0]["text"],
            format!("ran wait_for_machine {CHAT_JSON}")
        );
        assert_eq!(
            call(
                json!({"parameters": {"chat_id": CHAT_ID, "chat_name": "Plans", "machine": "vega"}}),
                "wait"
            )["content"][0]["text"],
            format!("ran wait_for_machine {{{CHAT_FIELDS},\"machine\":\"vega\"}}")
        );
        // [Claude] Take the parameters without `parameters` around them, as the earlier tool wait took them.
        assert_eq!(
            call(chat(), "wait")["content"][0]["text"],
            format!("ran wait_for_machine {CHAT_JSON}")
        );
        let unchatted = call(json!({"parameters": {"machine": "vega"}}), "wait");
        assert_eq!(unchatted["isError"], true);
        let text = unchatted["content"][0]["text"].as_str().unwrap();
        assert!(
            text.starts_with("Wrong parameters for \"wait\": \"chat_id\" is missing."),
            "{text}"
        );
        assert!(text.contains("read_conversation"), "{text}");
        let action_on_wait = call(json!({"action": "get_status", "parameters": chat()}), "wait");
        assert_eq!(action_on_wait["isError"], true);
        assert_eq!(
            action_on_wait["content"][0]["text"],
            "The tool wait has no actions. For the action \"get_status\", call multitool."
        );
        for name in ["wait", "wait_for_machine"] {
            let wrong_tool = call(json!({"action": name}), "multitool");
            assert_eq!(wrong_tool["isError"], true);
            assert_eq!(
                wrong_tool["content"][0]["text"],
                "To wait, call the tool wait, not an action of multitool."
            );
        }
        let old_name = rpc(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "claude_code", "arguments": {}}})).unwrap();
        assert_eq!(old_name["error"]["code"], -32602);
        assert_eq!(
            rpc(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
            None
        );
        let bad = rpc(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "rm_rf"}})).unwrap();
        assert_eq!(bad["error"]["code"], -32602);
        let unknown = rpc(json!({"jsonrpc": "2.0", "id": 6, "method": "resources/list"})).unwrap();
        assert_eq!(
            unknown,
            json!({"jsonrpc": "2.0", "id": 6, "error": {"code": -32601, "message": "Method not found: resources/list"}})
        );
        let http =
            |method: &str, body: &str| block_on(handle_mcp_http(&c, "https://mcp.example.com", method, body, &ran));
        assert_eq!(
            http("POST", r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).status,
            202
        );
        assert_eq!(http("POST", "{").status, 400);
        assert_eq!(http("GET", "").status, 405);
        let batch = http(
            "POST",
            r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"ping"}]"#,
        );
        assert_eq!(batch.body.as_deref(), Some(r#"[{"jsonrpc":"2.0","id":1,"result":{}}]"#));
        assert!(same_secret("abc", "abc") && !same_secret("abc", "abd") && !same_secret("", ""));
    }

    #[test]
    fn list_actions_answers_without_asking_a_machine() {
        let c = sample();
        let listing = block_on(dispatch(&c, "multitool", &json!({"action": "list_actions"}), &never)).text;
        assert!(listing.contains("Only answer what the user decided"));
        assert!(listing.contains("If the user agrees (\"yes\", \"okay\", \"go ahead\"), send yes"));
    }

    #[test]
    fn parameters_are_checked_against_the_schema_of_the_action() {
        let c = sample();
        let refused = |args: Value| {
            let r = block_on(dispatch(&c, "multitool", &args, &never));
            assert!(r.is_error);
            r.text
        };
        assert!(refused(json!({"action": "send_to_claude_code"})).contains("\"message\" is missing"));
        assert!(
            refused(json!({"action": "send_to_claude_code", "parameters": chat()})).starts_with(
                "Wrong parameters for \"send_to_claude_code\": \"message\" is missing.\n\nIts parameters: {"
            )
        );
        assert!(refused(json!({"action": "stop", "parameters": "{machine"})).contains("not a string that is not JSON"));
        assert!(refused(json!({"action": "get_job_status"})).starts_with(
            "There is no action \"get_job_status\". The actions of multitool are: list_actions, send_to_claude_code, get_status, "
        ));
        let passed = block_on(dispatch(
            &c,
            "multitool",
            &json!({"action": "send_to_claude_code", "parameters": {"chat_id": CHAT_ID, "chat_name": "Plans", "message": "x", "new_work": "true"}}),
            &async |_: &'static str, a: Map<String, Value>| ToolResult::ok(a["new_work"].to_string()),
        ));
        assert_eq!(passed.text, "true");
    }

    #[test]
    fn every_action_but_list_actions_needs_the_id_and_the_name_of_the_chat() {
        let c = sample();
        let refused = |args: Value| {
            let r = block_on(dispatch(&c, "multitool", &args, &never));
            assert!(r.is_error, "{}", r.text);
            r.text
        };
        for action in [
            "send_to_claude_code",
            "get_status",
            "anything_waiting",
            "answer",
            "stop",
        ] {
            let text = refused(
                json!({"action": action, "parameters": {"message": "x", "ref": "orion.abcd", "answer": "yes"}}),
            );
            assert!(text.contains("\"chat_id\" is missing"), "{action}: {text}");
            assert!(text.contains("\"chat_name\" is missing"), "{action}: {text}");
            assert!(
                text.contains("read_conversation with conversation_id \"current\""),
                "{action}: {text}"
            );
            assert!(
                text.contains("hand the lookup of chat_id and chat_name to the background agent"),
                "{action}: {text}"
            );
            assert!(
                text.contains("Never give up because chat_id is unknown."),
                "{action}: {text}"
            );
        }
        let guessed =
            refused(json!({"action": "get_status", "parameters": {"chat_id": "my chat", "chat_name": "Plans"}}));
        assert!(guessed.contains("\"chat_id\" must be the ID of this chat"));
        assert!(guessed.contains("read_conversation"));
        let unnamed = refused(json!({"action": "get_status", "parameters": {"chat_id": CHAT_ID, "chat_name": " "}}));
        assert!(unnamed.contains("\"chat_name\" must not be empty"));
        // [Claude] Take the whole address too, and keep the id in lowercase.
        let passed = block_on(dispatch(
            &c,
            "multitool",
            &json!({"action": "get_status", "parameters": {"chat_id": "https://claude.ai/chat/0F8E2C1A-3B4D-4E5F-8A9B-0C1D2E3F4A5B?x=1", "chat_name": " Plans "}}),
            &ran,
        ));
        assert_eq!(passed.text, format!("ran get_status {CHAT_JSON}"));
    }
}
