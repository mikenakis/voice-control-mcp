//! [Claude] More than one machine, as the daemon sees it: the job names of each, the agent token they share, and the
//! [Claude] Windows forms of paths, pipes and executables.

use std::path::Path;
use std::time::Duration;
use voice_control::daemon::{AGENT_TOKEN_COMMAND_TIMEOUT, agent_token_from_command};
use voice_control::session::with_path_first;
use voice_control::store::Store;
use voice_control::test_support::temp_dir;

#[test]
fn job_names_on_vega_used_only_inside_the_machine_start_with_m() {
    let store = Store::new(temp_dir().join("jobs.json"), "m");
    assert_eq!(store.next_id(), "m1");
}

#[test]
fn the_agent_token_is_what_the_agent_token_command_prints() {
    let timeout = AGENT_TOKEN_COMMAND_TIMEOUT;
    assert_eq!(agent_token_from_command("echo abcdefghijklmnopqrstuvwxyz", timeout).unwrap(), "abcdefghijklmnopqrstuvwxyz");
    assert!(agent_token_from_command("echo short", timeout).is_err());
    assert!(agent_token_from_command("echo two words two words two words", timeout).is_err());
    assert!(agent_token_from_command("exit 3", timeout).is_err());
}

#[test]
fn an_agent_token_command_that_hangs_is_killed_and_fails() {
    let command = if cfg!(windows) { "ping -n 60 127.0.0.1 >nul & echo abcdefghijklmnopqrstuvwxyz" } else { "sleep 60; echo abcdefghijklmnopqrstuvwxyz" };
    let start = std::time::Instant::now();
    let error = agent_token_from_command(command, Duration::from_secs(1)).unwrap_err();
    assert!(error.to_string().contains("did not finish within 1 seconds"), "{error}");
    assert!(start.elapsed() < Duration::from_secs(30));
}

#[test]
fn with_path_first_keeps_the_name_the_path_variable_has() {
    let pairs = |p: &[(&str, &str)]| p.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
    assert_eq!(
        with_path_first(pairs(&[("Path", r"C:\Windows"), ("X", "1")]), Path::new(r"C:\voice-control-mcp\bin"), ';'),
        pairs(&[("Path", r"C:\voice-control-mcp\bin;C:\Windows"), ("X", "1")])
    );
    assert_eq!(with_path_first(pairs(&[("PATH", "/usr/bin")]), Path::new("/b"), ':'), pairs(&[("PATH", "/b:/usr/bin")]));
    assert_eq!(with_path_first(vec![], Path::new("/b"), ':'), pairs(&[("PATH", "/b:")]));
}

#[cfg(windows)]
#[test]
fn on_windows_the_daemon_listens_on_a_named_pipe_made_from_the_state_folder() {
    use voice_control::paths::socket_path;
    let a = socket_path(Path::new(r"C:\Users\m\.voice-control-mcp"));
    assert!(regex::Regex::new(r"^\\\\\.\\pipe\\voice-control-mcp-[0-9a-f]{16}$").unwrap().is_match(&a), "{a}");
    assert_eq!(socket_path(Path::new(r"c:\users\M\.voice-control-mcp")), a);
    assert_ne!(socket_path(Path::new(r"C:\Temp\state")), a);
}

#[cfg(windows)]
#[test]
fn on_windows_claude_is_claude_exe_looked_for_in_local_bin_then_on_the_path() {
    let found = voice_control::session::find_claude(Path::new(r"C:\nowhere"));
    assert!(found.ends_with("claude.exe"), "{}", found.display());
}
