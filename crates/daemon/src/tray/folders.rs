use std::path::PathBuf;

use crate::paths;

pub const EXECUTABLE: &str = "voice-control-mcp.exe";
/// [Claude] The tray application that ran the daemon before the two became one program, whose copies may be left in
/// [Claude] the `bin` folder of the state folder.
pub const LEGACY_TRAY_EXECUTABLE: &str = "voice-control-mcp-tray.exe";

/// [Claude] The folders that the program works with on Windows: the clone of the voice-control-mcp repository, which it
/// [Claude] updates and builds, and the state folder of Voice Control MCP.
#[derive(Clone, Debug)]
pub struct Folders {
    pub repository: PathBuf,
    pub state: PathBuf,
}

impl Folders {
    pub fn find() -> Self {
        let state = paths::state_dir();
        Self { repository: paths::repo_root(), state: std::path::absolute(&state).unwrap_or(state) }
    }

    pub fn log_file(&self) -> PathBuf {
        self.state.join("daemon.log")
    }

    /// [Claude] Returns the folder of the state folder that holds the copy of the program that runs.
    pub fn bin(&self) -> PathBuf {
        self.state.join("bin")
    }

    /// [Claude] Returns where `cargo build --release` puts the program.
    pub fn built(&self) -> PathBuf {
        self.repository.join("target").join("release").join(EXECUTABLE)
    }

    pub fn copy(&self) -> PathBuf {
        self.bin().join(EXECUTABLE)
    }

    pub fn copy_of_legacy_tray(&self) -> PathBuf {
        self.bin().join(LEGACY_TRAY_EXECUTABLE)
    }

    /// [Claude] Returns the name to which a running copy of `executable` is renamed to make room for a new one.
    pub fn old_copy_of(&self, executable: &str) -> PathBuf {
        self.bin().join(format!("{executable}.old"))
    }
}
