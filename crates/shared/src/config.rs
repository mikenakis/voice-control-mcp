//! [Claude] The settings of one owner of Voice Control MCP: who the owner is, which machines run a daemon, and on which
//! [Claude] domain the MCP server runs.
//! [Claude] They are kept out of the repository, in the file config.json of the state folder (~/.voice-control-mcp),
//! [Claude] so that the repository names nobody; the same file goes to every machine.
//! [Claude] The daemons read the file when they start; the MCP server gets its content when it is deployed, as the
//! [Claude] variable VOICE_CONTROL_CONFIG.

use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// [Claude] Describes a machine in the configuration.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineConfig {
    /// [Claude] How voice Claude names the machine in a sentence: "the desktop", "Vega".
    pub name: String,
    /// [Claude] The letter that the internal names of its jobs start with, different on each machine.
    pub prefix: String,
    /// [Claude] What voice Claude is told about the machine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// [Claude] Whether the jobs of the machine run Claude Code with --dangerously-skip-permissions, so that nothing
    /// [Claude] in them waits for a permission question; the deny rules still hold.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub skip_permissions: bool,
}

/// [Claude] Represents the configuration of an owner.
/// [Claude] A machine is named by a lowercase word, like "desktop"; `machines` keeps the order of the file, because the
/// [Claude] first machine is the default one and examples name the machines in that order.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    /// [Claude] The domain of the MCP server on Cloudflare, such as `voice-control-mcp.example.com`.
    /// [Claude] The deploy tool serves the MCP server on it, and the daemons connect to `wss://<domain>/agent`;
    /// [Claude] without it, nothing can be deployed and the daemons serve only their own terminal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// [Claude] How the texts of Voice Control MCP name its owner, the person who talks to voice Claude: "Alex".
    pub user: String,
    /// [Claude] The machine that gets new work unless the owner names another.
    pub default_machine: String,
    #[serde(serialize_with = "serialize_machines")]
    pub machines: Vec<(String, MachineConfig)>,
    /// [Claude] What the instructions of the MCP server say that the connector gives access to.
    /// [Claude] The Claude app resets the "always allow" permission of the tools of a connector whenever their
    /// [Claude] definition changes, so changing this, or `user`, which the instructions also name, resets that
    /// [Claude] permission.
    pub server_subject: String,
    /// [Claude] Permission rules that every job gets in addition to the allow rules of deploy/job-permissions.json.
    pub extra_allow: Vec<String>,
    /// [Claude] Whether jobs run with Remote Control, which shows them in the Claude app and on claude.ai/code.
    /// [Claude] The Claude app notifies the phone each time a job with Remote Control ends a turn, so it is off by
    /// [Claude] default.
    pub remote_control: bool,
}

fn serialize_machines<S: serde::Serializer>(machines: &[(String, MachineConfig)], s: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let mut map = s.serialize_map(Some(machines.len()))?;
    for (key, machine) in machines {
        map.serialize_entry(key, machine)?;
    }
    map.end()
}

impl Default for Config {
    /// [Claude] Returns the configuration of an owner who has written no config.json: one machine, called "main".
    fn default() -> Self {
        Config {
            domain: None,
            user: "the user".into(),
            default_machine: "main".into(),
            machines: vec![(
                "main".into(),
                MachineConfig {
                    name: "the main machine".into(),
                    prefix: "j".into(),
                    description: None,
                    skip_permissions: false,
                },
            )],
            server_subject: "Claude Code on the machines of the user".into(),
            extra_allow: vec![],
            remote_control: false,
        }
    }
}

impl Config {
    /// [Claude] Returns the machine with the key `machine`, if the configuration has it.
    pub fn machine(&self, machine: &str) -> Option<&MachineConfig> {
        self.machines.iter().find(|(k, _)| k == machine).map(|(_, m)| m)
    }

    /// [Claude] Returns how voice Claude names the default machine: "Orion", "the main machine".
    pub fn default_machine_name(&self) -> &str {
        &self.machine(&self.default_machine).expect("the default machine is one of the machines").name
    }

    /// [Claude] Returns the keys of the machines, in the order of the configuration.
    pub fn machine_keys(&self) -> impl Iterator<Item = &str> {
        self.machines.iter().map(|(k, _)| k.as_str())
    }

    /// [Claude] Returns the configuration as one line of JSON, as the MCP server gets it.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a configuration always serializes")
    }

    /// [Claude] Returns the configuration in the JSON text `text`, with the defaults filled in, or an error that names
    /// [Claude] `source` and what is wrong.
    /// [Claude] An empty or missing text gives the default configuration.
    pub fn parse(text: Option<&str>, source: &str) -> Result<Config, String> {
        let text = match text {
            Some(t) if !t.trim().is_empty() => t,
            _ => return Ok(Config::default()),
        };
        let fail = |problem: String| Err(format!("Voice Control MCP configuration in {source} {problem}"));
        let raw: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => return fail(format!("is not JSON: {e}")),
        };
        let Some(raw) = raw.as_object() else {
            return fail("must be a JSON object.".into());
        };
        let text_of = |key: &str, fallback: &str| -> Result<String, String> {
            match raw.get(key) {
                None => Ok(fallback.to_string()),
                Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.trim().to_string()),
                Some(_) => Err(format!("Voice Control MCP configuration in {source} needs \"{key}\" as a text.")),
            }
        };
        let user = text_of("user", "the user")?;
        static DOMAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z0-9.-]+(:\d+)?$").unwrap());
        let domain = match raw.get("domain") {
            None => None,
            Some(Value::String(d)) if DOMAIN.is_match(d.trim()) => Some(d.trim().to_string()).filter(|d| !d.is_empty()),
            Some(_) => {
                return fail("needs \"domain\" as a domain name, such as voice-control-mcp.example.com.".into());
            }
        };
        let default_machines = Value::Object(Map::from_iter([(
            "main".to_string(),
            serde_json::json!({ "name": "the main machine", "prefix": "j" }),
        )]));
        let raw_machines = raw.get("machines").unwrap_or(&default_machines);
        let Some(raw_machines) = raw_machines.as_object() else {
            return fail("needs \"machines\" as an object.".into());
        };
        static PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z]$").unwrap());
        let mut machines = Vec::new();
        for (key, value) in raw_machines {
            if machine_named(key).as_deref() != Some(key.as_str()) {
                return fail(format!("names the machine \"{key}\", but a machine is a lowercase word, like \"desktop\"."));
            }
            let name = value.get("name").and_then(Value::as_str);
            let Some(name) = name.filter(|n| !n.trim().is_empty() && n.encode_utf16().count() <= 40) else {
                return fail(format!("needs a \"name\" of at most 40 characters for the machine \"{key}\"."));
            };
            let Some(prefix) = value.get("prefix").and_then(Value::as_str).filter(|p| PREFIX.is_match(p)) else {
                return fail(format!("needs a \"prefix\" of one lowercase letter for the machine \"{key}\"."));
            };
            let description = match value.get("description") {
                None => None,
                Some(Value::String(d)) => Some(d.trim().to_string()).filter(|d| !d.is_empty()),
                Some(_) => return fail(format!("needs \"description\" as a text for the machine \"{key}\".")),
            };
            let skip_permissions = match value.get("skipPermissions") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return fail(format!("needs \"skipPermissions\" as true or false for the machine \"{key}\"."));
                }
            };
            machines.push((
                key.clone(),
                MachineConfig { name: name.trim().to_string(), prefix: prefix.to_string(), description, skip_permissions },
            ));
        }
        if machines.is_empty() {
            return fail("names no machine.".into());
        }
        let prefixes: BTreeSet<&str> = machines.iter().map(|(_, m)| m.prefix.as_str()).collect();
        if prefixes.len() != machines.len() {
            return fail("gives two machines the same \"prefix\".".into());
        }
        let default_machine = text_of("defaultMachine", &machines[0].0)?;
        if !machines.iter().any(|(k, _)| *k == default_machine) {
            return fail(format!(
                "names \"{default_machine}\" as \"defaultMachine\", which is not one of its machines."
            ));
        }
        let extra_allow = match raw.get("extraAllow") {
            None => vec![],
            Some(Value::Array(rules)) if rules.iter().all(|r| r.as_str().is_some_and(|s| !s.trim().is_empty())) => {
                rules.iter().map(|r| r.as_str().unwrap().to_string()).collect()
            }
            Some(_) => return fail("needs \"extraAllow\" as a list of permission rules.".into()),
        };
        let remote_control = match raw.get("remoteControl") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return fail("needs \"remoteControl\" as true or false.".into()),
        };
        let server_subject = text_of("serverSubject", &format!("Claude Code on the machines of {user}"))?;
        Ok(Config { domain, user, default_machine, machines, server_subject, extra_allow, remote_control })
    }
}

/// [Claude] Returns the machine named by `raw` (" Vega " gives "vega"), or nothing if it is no machine name.
pub fn machine_named(raw: &str) -> Option<String> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]{0,31}$").unwrap());
    let name = raw.trim().to_lowercase();
    NAME.is_match(&name).then_some(name)
}

/// [Claude] Returns `s` with its first letter in upper case, for a name at the start of a sentence: "The user".
pub fn capital(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(text: &str, why: &str) {
        let e = Config::parse(Some(text), "the file f").unwrap_err();
        assert!(e.contains("the file f") && e.contains(why), "{e}");
    }

    #[test]
    fn no_configuration_gives_one_machine_and_names_nobody() {
        assert_eq!(Config::parse(None, "x").unwrap(), Config::default());
        assert_eq!(Config::parse(Some("  "), "x").unwrap(), Config::default());
        let c = Config::parse(Some(r#"{"user": "Sam", "machines": {"box": {"name": "the box", "prefix": "b"}}}"#), "x")
            .unwrap();
        assert_eq!(c.default_machine, "box");
        assert_eq!(c.server_subject, "Claude Code on the machines of Sam");
        assert!(c.extra_allow.is_empty());
        assert!(!c.remote_control);
        assert_eq!(c.domain, None);
        let d = Config::parse(Some(r#"{"domain": " voice-control-mcp.example.com "}"#), "x").unwrap();
        assert_eq!(d.domain.as_deref(), Some("voice-control-mcp.example.com"));
        assert!(Config::parse(Some(r#"{"remoteControl": true}"#), "x").unwrap().remote_control);
        assert!(!c.machine("box").unwrap().skip_permissions);
        let skipping = Config::parse(
            Some(
                r#"{"machines": {"a": {"name": "a", "prefix": "a", "skipPermissions": true},
                    "b": {"name": "b", "prefix": "b", "skipPermissions": false}}}"#,
            ),
            "x",
        )
        .unwrap();
        assert!(skipping.machine("a").unwrap().skip_permissions);
        assert!(!skipping.machine("b").unwrap().skip_permissions);
    }

    #[test]
    fn a_wrong_configuration_is_refused_naming_its_file_and_what_is_wrong() {
        refused("{", "not JSON");
        refused("[]", "JSON object");
        refused(r#"{"machines": {}}"#, "no machine");
        refused(r#"{"machines": {"Box": {"name": "b", "prefix": "b"}}}"#, "lowercase word");
        refused(r#"{"machines": {"a": {"name": "a", "prefix": "x"}, "b": {"name": "b", "prefix": "x"}}}"#, "same \"prefix\"");
        refused(r#"{"machines": {"a": {"name": "a", "prefix": "ab"}}}"#, "\"prefix\"");
        refused(r#"{"defaultMachine": "b", "machines": {"a": {"name": "a", "prefix": "a"}}}"#, "\"defaultMachine\"");
        refused(r#"{"extraAllow": [1]}"#, "\"extraAllow\"");
        refused(r#"{"remoteControl": "yes"}"#, "\"remoteControl\"");
        refused(r#"{"domain": "https://voice-control-mcp.example.com/agent"}"#, "\"domain\"");
        refused(r#"{"domain": 1}"#, "\"domain\"");
        refused(r#"{"machines": {"a": {"name": "a", "prefix": "a", "skipPermissions": "yes"}}}"#, "\"skipPermissions\"");
    }

    #[test]
    fn a_machine_name() {
        assert_eq!(machine_named(" Vega ").as_deref(), Some("vega"));
        assert_eq!(machine_named("lyra").as_deref(), Some("lyra"));
        assert_eq!(machine_named("two words"), None);
        assert_eq!(machine_named(""), None);
    }

    #[test]
    fn the_json_round_trips() {
        let c = Config::parse(Some(include_str!("../sample-config.json")), "x").unwrap();
        assert_eq!(Config::parse(Some(&c.to_json()), "y").unwrap(), c);
    }
}
