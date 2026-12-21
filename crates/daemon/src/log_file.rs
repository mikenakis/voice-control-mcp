//! [Claude] The log of the daemon: each line goes to the console and to `daemon.log` in the state folder, which keeps
//! [Claude] the log where no console or journal does, such as on Windows, where the daemon runs without a console
//! [Claude] window.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// [Claude] The size beyond which the log file is renamed to `<file>.1`, replacing the previous `<file>.1`.
pub const LOG_FILE_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// [Claude] Represents where the daemon logs a line.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// [Claude] Represents a log file that rotates once it grows past its limit.
/// [Claude] Each line is appended with its own open and close, so that the file is never held open, and other programs
/// [Claude] can rename or delete it while the daemon runs.
/// [Claude] A line that can't be written is dropped, because a full disk or a locked file must not stop the daemon.
pub struct LogFile {
    file: PathBuf,
    max_bytes: u64,
    size: Mutex<u64>,
}

impl LogFile {
    pub fn new(file: impl Into<PathBuf>, max_bytes: u64) -> LogFile {
        let file = file.into();
        let size = fs::metadata(&file).map_or(0, |m| m.len());
        LogFile {
            file,
            max_bytes,
            size: Mutex::new(size),
        }
    }

    pub fn append(&self, line: &str) {
        let mut size = self.size.lock().unwrap();
        // [Claude] Rotate here rather than after the write, so that a failed rename is retried with the next line.
        if *size > self.max_bytes && fs::rename(&self.file, rotated(&self.file)).is_ok() {
            *size = 0;
        }
        let text = format!("{line}\n");
        let written = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)
            .and_then(|mut f| f.write_all(text.as_bytes()));
        if written.is_ok() {
            *size += text.len() as u64;
        }
    }
}

fn rotated(file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.1", file.display()))
}

/// [Claude] Returns the time now as the log writes it: `2026-12-09T10:11:12.345Z`.
pub fn timestamp() -> String {
    humantime::format_rfc3339_millis(std::time::SystemTime::now()).to_string()
}

/// [Claude] Returns a log that prints each line with the time to the console and appends it to `file`.
pub fn console_and_file(file: &Path) -> Log {
    let file = LogFile::new(file, LOG_FILE_MAX_BYTES);
    Arc::new(move |m: &str| {
        let line = format!("{} {m}", timestamp());
        println!("{line}");
        file.append(&line);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_lines_and_rotates_past_the_limit() {
        let dir = crate::test_support::temp_dir();
        let file = dir.join("daemon.log");
        let log = LogFile::new(&file, 10);
        log.append("first line");
        log.append("second");
        assert_eq!(fs::read_to_string(&file).unwrap(), "second\n");
        assert_eq!(fs::read_to_string(rotated(&file)).unwrap(), "first line\n");
        log.append("third");
        assert_eq!(fs::read_to_string(&file).unwrap(), "second\nthird\n");
    }
}
