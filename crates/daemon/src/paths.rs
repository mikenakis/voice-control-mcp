//! [Claude] Where Voice Control MCP keeps its things on a machine: the state folder, the configuration file, the socket
//! [Claude] of the daemon, the program itself and the folder of the commands that jobs run (bin/).

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// [Claude] Returns the home folder of the user.
pub fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// [Claude] Returns the state folder: VOICE_CONTROL_STATE_DIR, else ~/.voice-control-mcp.
pub fn state_dir() -> PathBuf {
    match std::env::var_os("VOICE_CONTROL_STATE_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => home().join(".voice-control-mcp"),
    }
}

/// [Claude] Returns the cache folder: `voice-control-mcp` in the cache folder of the system, which is LOCALAPPDATA on
/// [Claude] Windows, ~/Library/Caches on macOS, and XDG_CACHE_HOME, else ~/.cache, elsewhere.
pub fn cache_dir() -> PathBuf {
    let non_empty = |var: &str| std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from);
    let system = if cfg!(windows) {
        non_empty("LOCALAPPDATA").unwrap_or_else(|| home().join("AppData").join("Local"))
    } else if cfg!(target_os = "macos") {
        home().join("Library").join("Caches")
    } else {
        non_empty("XDG_CACHE_HOME").unwrap_or_else(|| home().join(".cache"))
    };
    system.join("voice-control-mcp")
}

/// [Claude] Returns the file of the configuration: VOICE_CONTROL_CONFIG_FILE, else config.json in the state folder.
pub fn config_file() -> PathBuf {
    match std::env::var_os("VOICE_CONTROL_CONFIG_FILE") {
        Some(file) if !file.is_empty() => PathBuf::from(file),
        _ => state_dir().join("config.json"),
    }
}

/// [Claude] Returns where the daemon listens: `daemon.sock` in the state folder, or on Windows a named pipe whose name
/// [Claude] is made from the state folder, because named pipes live in a namespace of their own, not in a folder.
pub fn socket_path(state_dir: &Path) -> String {
    if !cfg!(windows) {
        return state_dir.join("daemon.sock").to_string_lossy().into_owned();
    }
    let resolved = crate::files::resolve(&std::env::current_dir().unwrap_or_default(), state_dir);
    let digest = Sha256::digest(resolved.to_string_lossy().to_lowercase().as_bytes());
    let id: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!(r"\\.\pipe\voice-control-mcp-{id}")
}

/// [Claude] Returns the path of this program, found once.
/// PEARL: [Claude] On Linux the path of a running program gets " (deleted)" appended once its file is replaced, which
/// [Claude] `cargo build` does while the daemon runs, so the path is taken when the program starts and kept.
pub fn exe() -> &'static Path {
    EXE.get_or_init(|| std::env::current_exe().unwrap_or_else(|_| PathBuf::from("voice-control-mcp")))
}

static EXE: OnceLock<PathBuf> = OnceLock::new();

/// [Claude] Makes `exe` return `path` instead of this program, for the tests, whose program is the test runner rather
/// [Claude] than voice-control-mcp, and which need the hooks of the sessions to run voice-control-mcp.
/// [Claude] Has no effect once `exe` has been called.
pub fn use_exe(path: PathBuf) {
    let _ = EXE.set(path);
}

/// [Claude] Returns the folder of the repository of Voice Control MCP: the folder above this program that holds the
/// [Claude] Cargo.toml of the workspace (the program runs from target/release), else the repository it was built in.
pub fn repo_root() -> PathBuf {
    let mut dir = exe().parent();
    while let Some(d) = dir {
        if std::fs::read_to_string(d.join("Cargo.toml")).is_ok_and(|t| t.contains("[workspace]")) {
            return d.to_path_buf();
        }
        dir = d.parent();
    }
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    package.ancestors().nth(2).unwrap_or(package).to_path_buf()
}

/// [Claude] Returns the folder of the commands that jobs run (voice-control-progress), which comes first on their PATH.
pub fn bin_dir() -> PathBuf {
    repo_root().join("bin")
}

/// [Claude] Returns the configuration file of Claude Code: .claude.json in CLAUDE_CONFIG_DIR when that is set, else in
/// [Claude] the home folder.
pub fn claude_config_file() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join(".claude.json"),
        _ => home().join(".claude.json"),
    }
}
