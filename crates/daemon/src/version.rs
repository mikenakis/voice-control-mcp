//! Notices when Claude Code's version changes (build step 7). Voice Control MCP relies on Claude Code's screen
//! text, hooks and flags, so an update can break it; after a change, voice Claude hears about it once.

use regex::Regex;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

/// "2.1.325 (Claude Code)" → "2.1.325"; nothing if claude can't be run.
pub fn claude_version(claude: &Path) -> Option<String> {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+\.\d+\.\d+\S*").unwrap());
    let out = Command::new(claude)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match VERSION.find(&text) {
        Some(m) => Some(m.as_str().to_string()),
        None => Some(text).filter(|t| !t.is_empty()),
    }
}

/// Compares the current version with the one last seen (kept in `file`). Returns a notice when it
/// changed, and records the new version. The first run only records.
pub fn check_version(file: &Path, current: Option<&str>) -> Option<String> {
    let current = current?;
    let last = std::fs::read_to_string(file).ok().map(|t| t.trim().to_string());
    if last.as_deref() == Some(current) {
        return None;
    }
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, format!("{current}\n"));
    let last = last?;
    Some(format!(
        "Claude Code was updated from {last} to {current}. Voice Control MCP depends on how Claude Code behaves, so if a job \
         acts oddly, that's the first thing to suspect."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_version_is_told_once_and_the_first_run_only_records() {
        let file = crate::test_support::temp_dir().join("claude-version");
        assert_eq!(check_version(&file, Some("2.1.1")), None);
        assert_eq!(check_version(&file, Some("2.1.1")), None);
        assert!(
            check_version(&file, Some("2.1.2"))
                .unwrap()
                .starts_with("Claude Code was updated from 2.1.1 to 2.1.2.")
        );
        assert_eq!(check_version(&file, None), None);
    }
}
