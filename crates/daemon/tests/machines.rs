//! [Claude] More than one machine, as the daemon sees it: the job names of each, the agent token they share, and the
//! [Claude] Windows forms of paths, pipes and executables.

use std::path::Path;
use voice_control::daemon::{agent_token, set_agent_token};
use voice_control::home_guard::writes;
use voice_control::session::with_path_first;
use voice_control::store::Store;
use voice_control::test_support::temp_dir;

#[test]
fn job_names_on_vega_used_only_inside_the_machine_start_with_m() {
    let store = Store::new(temp_dir().join("jobs.json"), "m");
    assert_eq!(store.next_id(), "m1");
}

#[test]
fn the_agent_token_made_on_one_machine_is_stored_as_it_is_on_another() {
    let state = temp_dir().join("state");
    assert_eq!(agent_token(&state, false).unwrap(), None);
    set_agent_token(&state, "abcdefghijklmnopqrstuvwxyz").unwrap();
    assert_eq!(agent_token(&state, true).unwrap().as_deref(), Some("abcdefghijklmnopqrstuvwxyz"));
    assert!(set_agent_token(&state, "short").is_err());
    assert!(set_agent_token(&state, "two words two words two words").is_err());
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

#[test]
fn powershell_and_cmd_commands_that_write_count_as_writing_on_windows_and_not_on_linux() {
    assert!(writes("Set-Content -Path ~/x.txt -Value 1", true));
    assert!(writes(r"Remove-Item C:\Users\m\x", true));
    assert!(!writes("Get-Content ~/x.txt", true));
    assert!(!writes("git commit -m \"move on\"", false));
    assert!(writes("rm ~/x", false));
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
fn on_windows_the_home_guard_finds_the_home_folder_in_all_its_forms() {
    let command = r"cp C:\Users\m\a.txt C:/Users/m/b.txt /c/Users/m/c.txt ~/d.txt $env:USERPROFILE\e.txt %USERPROFILE%\f.txt $HOME/g.txt c:\users\m\h.txt D:\x.txt";
    let mut found = voice_control::home_guard::home_paths_in(command, Path::new(r"C:\Users\m"), true);
    found.sort();
    let expected: Vec<_> = "abcdefgh".chars().map(|n| std::path::PathBuf::from(format!(r"C:\Users\m\{n}.txt"))).collect();
    assert_eq!(found, expected);
}

#[cfg(windows)]
#[test]
fn on_windows_claude_is_claude_exe_looked_for_in_local_bin_then_on_the_path() {
    let found = voice_control::session::find_claude(Path::new(r"C:\nowhere"));
    assert!(found.ends_with("claude.exe"), "{}", found.display());
}
