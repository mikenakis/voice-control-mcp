//! [Claude] More than one machine, as the daemon sees it: the job names of each, the agent token they share, and the
//! [Claude] Windows forms of paths, pipes and executables.

use std::path::Path;
use voice_control::daemon::{agent_token, check_agent_token};
use voice_control::session::with_path_first;
use voice_control::store::Store;
use voice_control::test_support::temp_dir;

#[test]
fn job_names_on_vega_used_only_inside_the_machine_start_with_m() {
    let store = Store::new(temp_dir().join("jobs.json"), "m");
    assert_eq!(store.next_id(), "m1");
}

#[test]
fn the_agent_token_is_read_from_the_settings_file() {
    let dir = temp_dir();
    assert!(agent_token(&dir).unwrap_err().to_string().contains("is not set"));
    let file = dir.join("settings.env");
    std::fs::write(
        &file,
        "# The settings\nVOICE_CONTROL_AGENT_TOKEN=abcdefghijklmnopqrstuvwxyz\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert_eq!(agent_token(&dir).unwrap(), "abcdefghijklmnopqrstuvwxyz");
    std::fs::write(&file, "VOICE_CONTROL_AGENT_TOKEN=short\n").unwrap();
    assert!(agent_token(&dir).is_err());
    assert!(check_agent_token("two words two words two words").is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn with_path_first_keeps_the_name_the_path_variable_has() {
    let pairs = |p: &[(&str, &str)]| {
        p.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        with_path_first(
            pairs(&[("Path", r"C:\Windows"), ("X", "1")]),
            Path::new(r"C:\voice-control-mcp\bin"),
            ';'
        ),
        pairs(&[("Path", r"C:\voice-control-mcp\bin;C:\Windows"), ("X", "1")])
    );
    assert_eq!(
        with_path_first(pairs(&[("PATH", "/usr/bin")]), Path::new("/b"), ':'),
        pairs(&[("PATH", "/b:/usr/bin")])
    );
    assert_eq!(with_path_first(vec![], Path::new("/b"), ':'), pairs(&[("PATH", "/b:")]));
}

#[cfg(windows)]
#[test]
fn on_windows_the_daemon_listens_on_a_named_pipe_made_from_the_state_folder() {
    use voice_control::paths::socket_path;
    let a = socket_path(Path::new(r"C:\Users\m\.voice-control-mcp"));
    assert!(
        regex::Regex::new(r"^\\\\\.\\pipe\\voice-control-mcp-[0-9a-f]{16}$")
            .unwrap()
            .is_match(&a),
        "{a}"
    );
    assert_eq!(socket_path(Path::new(r"c:\users\M\.voice-control-mcp")), a);
    assert_ne!(socket_path(Path::new(r"C:\Temp\state")), a);
}

#[cfg(windows)]
#[test]
fn on_windows_claude_is_claude_exe_looked_for_in_local_bin_then_on_the_path() {
    let found = voice_control::session::find_claude(Path::new(r"C:\nowhere"));
    assert!(found.ends_with("claude.exe"), "{}", found.display());
}
