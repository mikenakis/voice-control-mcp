//! [Claude] Push notifications to the phone of the user through ntfy (https://ntfy.sh), the public server.
//! [Claude] The topic name is the only secret: anyone who knows it can read and send notifications, so it is a long
//! [Claude] random name kept owner-only in the state folder of Voice Control MCP (`ntfy-topic`), created by
//! [Claude] `voice-control-mcp ntfy`.

use base64::Engine;
use std::path::Path;
use std::sync::Arc;

pub const NTFY_SERVER: &str = "https://ntfy.sh";

/// [Claude] ntfy delivers a body longer than 4,096 bytes as an attached file instead of as text, so the body is cut to
/// [Claude] that many bytes.
const MAX_BODY_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub title: String,
    pub message: String,
    /// [Claude] The ntfy priority (https://docs.ntfy.sh/publish/#message-priority): 3 or 4, both make a sound on the
    /// [Claude] phone.
    pub priority: u8,
}

impl Notice {
    pub fn new(title: impl Into<String>, message: impl Into<String>, priority: u8) -> Notice {
        Notice {
            title: title.into(),
            message: message.into(),
            priority,
        }
    }
}

pub type Notifier = Arc<dyn Fn(Notice) + Send + Sync>;

/// [Claude] Returns the topic in `file`, nothing when notifications aren't set up, or an error when the file holds no
/// [Claude] valid topic.
pub fn read_topic(file: &Path) -> Result<Option<String>, String> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Ok(None);
    };
    let topic = text.trim();
    let valid = (20..=64).contains(&topic.len())
        && topic
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !valid {
        return Err(format!(
            "The ntfy topic in {} is not a valid topic name.",
            file.display()
        ));
    }
    Ok(Some(topic.to_string()))
}

/// [Claude] Returns the topic in `file`, creating a random one first when there is none.
pub fn ensure_topic(file: &Path) -> Result<String, String> {
    if let Some(topic) = read_topic(file)? {
        return Ok(topic);
    }
    if let Some(dir) = file.parent() {
        crate::files::create_private_dir(dir).map_err(|e| e.to_string())?;
    }
    let mut bytes = [0u8; 18];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    let topic = format!(
        "voice-control-{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    );
    crate::files::write_private(file, format!("{topic}\n").as_bytes()).map_err(|e| e.to_string())?;
    Ok(topic)
}

/// [Claude] Creates a notifier that posts to `topic` on a thread of its own, so that a slow network never holds up a
/// [Claude] job.
/// [Claude] A notification that can't be sent is logged and dropped, because a network problem must not stop a job.
pub fn ntfy_notifier(topic: String, log: crate::log_file::Log) -> Notifier {
    Arc::new(move |n: Notice| {
        let (topic, log) = (topic.clone(), log.clone());
        std::thread::spawn(move || {
            if let Err(why) = post(&topic, &n) {
                log(&format!("ntfy could not send \"{}\": {why}", n.title));
            }
        });
    })
}

/// [Claude] Posts a notification to `topic` and waits for the answer of ntfy.
pub fn post(topic: &str, n: &Notice) -> Result<(), String> {
    let body = truncate_utf8(&n.message, MAX_BODY_BYTES);
    let response = crate::http::agent()
        .post(&format!("{NTFY_SERVER}/{topic}"))
        .header("Title", &ascii_header(&n.title))
        .header("Priority", &n.priority.to_string())
        .config()
        .http_status_as_error(false)
        .build()
        .send(body)
        .map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("ntfy refused it: HTTP {status}"));
    }
    Ok(())
}

/// [Claude] Returns the longest start of `s` whose UTF-8 encoding fits in `max_bytes`, without splitting a character.
pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// [Claude] Returns a header value as ASCII, because HTTP headers carry no other characters reliably.
fn ascii_header(s: &str) -> String {
    s.chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .take(200)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_body_is_cut_at_a_character_boundary() {
        assert_eq!(truncate_utf8("abc", 10), "abc");
        assert_eq!(truncate_utf8("aé", 2), "a");
        assert_eq!(truncate_utf8(&"€".repeat(2000), 4096).len(), 4095);
        assert_eq!(ascii_header("Orion – done"), "Orion ? done");
    }

    #[test]
    fn topics() {
        let dir = crate::test_support::temp_dir();
        let file = dir.join("ntfy-topic");
        assert_eq!(read_topic(&file), Ok(None));
        let topic = ensure_topic(&file).unwrap();
        assert!(topic.starts_with("voice-control-") && topic.len() == 38, "{topic}");
        assert_eq!(ensure_topic(&file).unwrap(), topic);
        std::fs::write(&file, "short\n").unwrap();
        assert!(read_topic(&file).unwrap_err().contains("not a valid topic name"));
    }
}
