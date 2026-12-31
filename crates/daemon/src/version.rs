//! Notices when Claude Code's version changes (build step 7). Voice Control MCP relies on Claude Code's screen
//! text, hooks and flags, so an update can break it; after a change, voice Claude hears about it once.

use regex::Regex;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// [Claude] The least time between two checks of the version.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(3600);

/// [Claude] Returns the version of Claude Code, or nothing when it can't be read.
pub type VersionReader = Box<dyn Fn() -> Option<String> + Send + Sync>;

/// "2.1.325 (Claude Code)" → "2.1.325"; nothing if claude can't be run.
pub fn claude_version(claude: &Path) -> Option<String> {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+\.\d+\.\d+\S*").unwrap());
    let out = crate::processes::without_window(&mut Command::new(claude))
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

/// [Claude] Checks the version of Claude Code when asked to, at most once per CHECK_INTERVAL, so that nothing runs
/// [Claude] while no work comes.
pub struct VersionCheck {
    /// [Claude] Where the version last seen is kept.
    file: PathBuf,
    read: VersionReader,
    last_check: Option<Instant>,
}

impl VersionCheck {
    pub fn new(file: PathBuf, read: VersionReader) -> Self {
        VersionCheck {
            file,
            read,
            last_check: None,
        }
    }

    /// [Claude] Reads the version unless less than CHECK_INTERVAL has passed since the last check, and returns a notice
    /// [Claude] when the version has changed.
    pub fn check_if_due(&mut self, now: Instant) -> Option<String> {
        if self
            .last_check
            .is_some_and(|last| now.duration_since(last) < CHECK_INTERVAL)
        {
            return None;
        }
        self.last_check = Some(now);
        check_version(&self.file, (self.read)().as_deref())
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
    use std::sync::{Arc, Mutex};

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

    #[test]
    fn the_version_is_read_at_most_once_per_interval() {
        let file = crate::test_support::temp_dir().join("claude-version");
        let version = Arc::new(Mutex::new("2.1.1".to_string()));
        let reads = Arc::new(Mutex::new(0));
        let (v, r) = (version.clone(), reads.clone());
        let mut check = VersionCheck::new(
            file,
            Box::new(move || {
                *r.lock().unwrap() += 1;
                Some(v.lock().unwrap().clone())
            }),
        );
        let start = Instant::now();
        assert_eq!(check.check_if_due(start), None);
        assert_eq!(*reads.lock().unwrap(), 1);
        *version.lock().unwrap() = "2.1.2".into();
        assert_eq!(
            check.check_if_due(start + CHECK_INTERVAL - Duration::from_secs(1)),
            None
        );
        assert_eq!(*reads.lock().unwrap(), 1);
        assert!(
            check
                .check_if_due(start + CHECK_INTERVAL)
                .unwrap()
                .starts_with("Claude Code was updated from 2.1.1 to 2.1.2.")
        );
        assert_eq!(*reads.lock().unwrap(), 2);
    }
}
