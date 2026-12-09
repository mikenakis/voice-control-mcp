use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime};

const ATTEMPT_COUNT: u32 = 3;

/// [Claude] Appends lines to the log file of the daemon, `daemon.log` in the state folder, in the format of the daemon,
/// [Claude] so that one file tells what both did.
/// [Claude] The daemon renames the file when it grows too big, so each line is appended with its own open and close.
pub struct LogFile {
    path: PathBuf,
    lock: Mutex<()>,
}

impl LogFile {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, message: &str) {
        let line = format!(
            "{} {message}\n",
            humantime::format_rfc3339_millis(SystemTime::now())
        );
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        // [Claude] Try again a few times when the file is busy, because the daemon may be appending to it or renaming
        // [Claude] it at the same moment; drop the line after that, because the log must not stop the application.
        for attempt in 1..=ATTEMPT_COUNT {
            let result = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .and_then(|mut file| file.write_all(line.as_bytes()));
            if result.is_ok() || attempt == ATTEMPT_COUNT {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}
