use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub const DAEMON_EXECUTABLE: &str = "voice-control-mcp.exe";
pub const TRAY_EXECUTABLE: &str = "voice-control-mcp-tray.exe";

/// [Claude] The folders that the tray application works with: the clone of the voice-control-mcp repository, which it
/// [Claude] updates and builds, and the state folder of Voice Control MCP.
#[derive(Clone, Debug)]
pub struct Folders {
    pub repository: PathBuf,
    pub state: PathBuf,
}

impl Folders {
    pub fn find() -> Self {
        Self {
            repository: repository_folder(),
            state: state_folder(),
        }
    }

    pub fn log_file(&self) -> PathBuf {
        self.state.join("daemon.log")
    }

    /// [Claude] Returns the folder of the state folder that holds the copies of the executables that run.
    pub fn bin(&self) -> PathBuf {
        self.state.join("bin")
    }

    /// [Claude] Returns where `cargo build --release` puts `executable`.
    pub fn built(&self, executable: &str) -> PathBuf {
        self.repository
            .join("target")
            .join("release")
            .join(executable)
    }

    pub fn copy_of(&self, executable: &str) -> PathBuf {
        self.bin().join(executable)
    }

    /// [Claude] Returns the name to which a running copy of `executable` is renamed to make room for a new one.
    pub fn old_copy_of(&self, executable: &str) -> PathBuf {
        self.bin().join(format!("{executable}.old"))
    }
}

/// [Claude] Returns the folder of the voice-control-mcp repository: the first folder above the executable that holds
/// [Claude] the `Cargo.toml` of a workspace, because the tray application is built inside the repository.
/// [Claude] The copy in the state folder has no repository above it, so it falls back to the repository it was built
/// [Claude] in, two folders above the package folder of the daemon.
fn repository_folder() -> PathBuf {
    if let Ok(executable) = env::current_exe()
        && let Some(folder) = executable
            .ancestors()
            .skip(1)
            .find(|folder| is_workspace_folder(folder))
    {
        return folder.to_path_buf();
    }
    let package_folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    package_folder
        .ancestors()
        .nth(2)
        .unwrap_or(package_folder)
        .to_path_buf()
}

fn is_workspace_folder(folder: &Path) -> bool {
    fs::read_to_string(folder.join("Cargo.toml"))
        .is_ok_and(|text| text.lines().any(|line| line.trim() == "[workspace]"))
}

/// [Claude] Returns the state folder of Voice Control MCP, as the daemon determines it.
fn state_folder() -> PathBuf {
    if let Some(overridden) =
        env::var_os("VOICE_CONTROL_STATE_DIR").filter(|value| !value.is_empty())
    {
        let overridden = PathBuf::from(overridden);
        return std::path::absolute(&overridden).unwrap_or(overridden);
    }
    env::home_dir()
        .unwrap_or_default()
        .join(".voice-control-mcp")
}
