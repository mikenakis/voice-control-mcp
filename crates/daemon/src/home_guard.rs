//! A job's PreToolUse hook for file edits: before a job changes a file in the home folder that the home
//! config repository doesn't track yet, add that file and commit it, so its original version is saved
//! [Claude] Runs before the permission check, so it covers allowed edits too.
//!
//! [Claude] Usage (set up by the daemon): voice-control-mcp home-guard <home> <job id>, hook input on stdin.
//! Prints nothing when there is nothing to do or the original was saved; prints an "ask" decision when it
//! [Claude] won't or can't save the file (secrets, big files, a failed commit), so that the user decides.
//! For shell commands that write (sed -i, mv, cp, rm, tee, >, ...) it saves the untracked home files the
//! command names by absolute path (~/..., $HOME/..., /home/...); relative paths it can't see, and jobs are
//! told to use the file tools for home files.
//! [Claude] On Windows it also understands the PowerShell tool, its writing commands (Set-Content, Remove-Item, ...),
//! [Claude] and the forms in which a command can name the home folder there (C:\Users\m, C:/Users/m, /c/Users/m,
//! [Claude] $env:USERPROFILE, %USERPROFILE%).
//! [Claude] A home folder that is not a git repository is left alone.

use crate::files::{is_inside, real_path, relative, resolve, same_path};
use crate::folders::git;
use regex::Regex;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub const EDIT_TOOLS: [&str; 4] = ["Write", "Edit", "MultiEdit", "NotebookEdit"];
/// [Claude] The tools that run shell commands: Bash everywhere, PowerShell on Windows.
pub const SHELL_TOOLS: [&str; 2] = ["Bash", "PowerShell"];
pub const MAX_SAVE_BYTES: u64 = 1_000_000;
/// Never copied into git: keys, keyrings, tokens. Relative to home.
pub const SECRET_PATHS: [&str; 8] =
    [".ssh", ".gnupg", ".voice-control-mcp", ".claude.json", ".local/share/keyrings", ".pki", ".netrc", ".git-credentials"];
/// Claude Code's own state, not config: changed without saving first (and without asking). Relative to home.
pub const STATE_PATHS: [&str; 5] =
    [".claude/history.jsonl", ".claude/todos", ".claude/shell-snapshots", ".claude/file-history", ".claude/statsig"];

/// [Claude] Returns whether `rel` is one of the paths of `list` or lies under one, without regard to case on Windows,
/// [Claude] because its file names are not case-sensitive.
fn under(rel: &str, list: &[&str]) -> bool {
    let fold = |s: &str| if cfg!(windows) { s.to_lowercase() } else { s.to_string() };
    let r = fold(rel);
    list.iter().any(|s| {
        let s = fold(s);
        r == s || r.starts_with(&format!("{s}/"))
    })
}

/// Claude Code state: the listed paths and session transcripts (.claude/projects/<folder>/<id>.jsonl). Memory notes are
/// config.
pub fn is_claude_state(rel: &str) -> bool {
    static TRANSCRIPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\.claude/projects/[^/]+/[^/]+\.jsonl$").unwrap());
    under(rel, &STATE_PATHS) || TRANSCRIPT.is_match(rel)
}

#[derive(Clone, Debug, PartialEq)]
pub enum GuardResult {
    None { why: String },
    Saved { file: String, commit: String },
    Ask { reason: String },
}

fn none(why: &str) -> GuardResult {
    GuardResult::None { why: why.to_string() }
}

/// Shell commands that can change a file: in-place edits, moves, copies, deletes, redirections.
static SHELL_WRITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bsed\b[^|;&]*\s-[a-zA-Z]*i|\bperl\b[^|;&]*\s-[a-zA-Z]*i|\b(mv|cp|rm|tee|truncate|ln|install|unlink|chmod|shred)\b|\bdd\b[^|;&]*\bof=|>").unwrap()
});
/// [Claude] PowerShell cmdlets and cmd commands that can change a file, which matter only on Windows.
static WINDOWS_WRITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(Set-Content|Add-Content|Clear-Content|Out-File|Remove-Item|Move-Item|Copy-Item|Rename-Item|New-Item|del|erase|copy|move|ren|rename|xcopy|robocopy)\b").unwrap()
});

/// [Claude] Returns whether a shell command can change a file.
pub fn writes(command: &str, windows: bool) -> bool {
    SHELL_WRITE.is_match(command) || (windows && WINDOWS_WRITE.is_match(command))
}

/// Paths under home named in a shell command: ~/x, $HOME/x, ${HOME}/x, /home/<user>/x (absolute only).
/// [Claude] On Windows also C:\Users\m\x, C:/Users/m/x, /c/Users/m/x (Git Bash), $env:USERPROFILE\x and %USERPROFILE%\x.
pub fn home_paths_in(command: &str, home: &Path, windows: bool) -> Vec<PathBuf> {
    let home_text = home.to_string_lossy().into_owned();
    let mut found: Vec<PathBuf> = vec![];
    let mut add = |p: PathBuf| {
        if !found.contains(&p) {
            found.push(p);
        }
    };
    let trim = |s: &str| s.trim_end_matches(['.', ',']).to_string();
    if !windows {
        static NAMED: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"(~|\$HOME|\$\{HOME\}|/home/[^/\s'"]+)(/[^\s'";|&<>()`]+)"#).unwrap());
        for c in NAMED.captures_iter(command) {
            let p = match &c[1] {
                "~" | "$HOME" | "${HOME}" => format!("{home_text}{}", &c[2]),
                _ => c[0].to_string(),
            };
            add(resolve(Path::new("/"), Path::new(&trim(&p))));
        }
        // The home folder written out in full, wherever it lives.
        let literal = Regex::new(&format!(r#"{}/[^\s'";|&<>()`]+"#, regex::escape(&home_text))).expect("an escaped path");
        for m in literal.find_iter(command) {
            add(resolve(Path::new("/"), Path::new(&trim(m.as_str()))));
        }
        return found;
    }
    let forward = home_text.replace('\\', "/");
    let git_bash = match forward.as_bytes() {
        [drive, b':', ..] => format!("/{}{}", (*drive as char).to_ascii_lowercase(), &forward[2..]),
        _ => forward.clone(),
    };
    let prefixes: Vec<String> = ["~", "$HOME", "${HOME}", "$env:USERPROFILE", "$env:HOME", "%USERPROFILE%", "$USERPROFILE"]
        .iter()
        .map(|s| s.to_string())
        .chain([home_text.clone(), forward, git_bash])
        .map(|p| regex::escape(&p))
        .collect();
    let named = Regex::new(&format!(r#"(?i)({})([\\/][^\s'";|&<>()`]+)"#, prefixes.join("|"))).expect("escaped prefixes");
    for c in named.captures_iter(command) {
        let p = format!("{home_text}{}", &c[2]).replace('/', "\\");
        add(resolve(home, Path::new(&trim(&p))));
    }
    found
}

/// [Claude] Returns the path of `file` relative to home with forward slashes, as git and the lists above write it.
fn relative_to_home(home_real: &Path, file: &Path) -> String {
    relative(home_real, file).unwrap_or_default()
}

fn top_of(dir: &Path) -> Option<PathBuf> {
    let top = git(dir, &["rev-parse", "--show-toplevel"]).ok()?;
    real_path(Path::new(&top)).ok()
}

fn tracked(home_real: &Path, rel: &str) -> bool {
    git(home_real, &["ls-files", "--error-unmatch", "--", rel]).is_ok()
}

/// [Claude] Commits the files `rels` of the home repository, and only them, with `message`; returns the short id of the
/// [Claude] commit or the first line of the error.
fn commit(home_real: &Path, rels: &[String], message: &str) -> Result<String, String> {
    let mut add = vec!["add", "--force", "--"];
    add.extend(rels.iter().map(String::as_str));
    git(home_real, &add)?;
    // Commit only this file, whatever else is staged.
    let mut commit = vec!["commit", "--quiet", "--no-verify", "-m", message, "--"];
    commit.extend(rels.iter().map(String::as_str));
    git(home_real, &commit)?;
    git(home_real, &["rev-parse", "--short", "HEAD"])
}

fn first_line(e: &str) -> String {
    e.trim().lines().next().unwrap_or("").to_string()
}

/// Before a writing shell command: save every existing, untracked home file it names (secrets and big files skipped).
pub fn guard_home_shell(home: &Path, job_id: &str, command: &str, windows: bool) -> GuardResult {
    if !writes(command, windows) {
        return none("not a writing shell command");
    }
    let home_real = real_path(home).unwrap_or_else(|_| home.to_path_buf());
    let mut rels: Vec<String> = vec![];
    for p in home_paths_in(command, home, windows) {
        let Ok(file) = real_path(&p) else { continue };
        let Ok(meta) = std::fs::metadata(&file) else { continue };
        if !meta.is_file() || meta.len() > MAX_SAVE_BYTES {
            continue;
        }
        if !is_inside(&file, &home_real) || same_path(&file, &home_real) {
            continue;
        }
        let Some(top) = file.parent().and_then(top_of) else { continue };
        if !same_path(&top, &home_real) {
            continue;
        }
        let rel = relative_to_home(&home_real, &file);
        if under(&rel, &SECRET_PATHS) || is_claude_state(&rel) || tracked(&home_real, &rel) || rels.contains(&rel) {
            continue;
        }
        rels.push(rel);
    }
    if rels.is_empty() {
        return none("no untracked home file named");
    }
    let names: Vec<String> = rels.iter().map(|r| format!("~/{r}")).collect();
    let pronoun = if rels.len() > 1 { "them" } else { "it" };
    let message = format!(
        "Save {} before job {job_id} changes {pronoun}\n\nSaved by Voice Control MCP, so the original can be restored.",
        names.join(", ")
    );
    match commit(&home_real, &rels, &message) {
        Ok(commit) => GuardResult::Saved { file: rels.join(", "), commit },
        Err(e) => GuardResult::Ask {
            reason: format!(
                "{job_id} wants to run a command that may change files in your home folder, but saving their originals failed ({}). Allow it anyway?",
                first_line(&e)
            ),
        },
    }
}

pub fn guard_home_edit(home: &Path, job_id: &str, tool: &str, input: &Value, windows: bool) -> GuardResult {
    let text = |k: &str| input.get(k).filter(|v| !v.is_null()).map(|v| voice_control_shared::js::text(Some(v)));
    if SHELL_TOOLS.contains(&tool) {
        return guard_home_shell(home, job_id, &text("command").unwrap_or_default(), windows);
    }
    if !EDIT_TOOLS.contains(&tool) {
        return none("not a file edit");
    }
    let raw = text("file_path").or_else(|| text("notebook_path")).unwrap_or_default();
    if raw.is_empty() {
        return none("no file path");
    }
    let home_real = real_path(home).unwrap_or_else(|_| home.to_path_buf());
    let Ok(file) = real_path(&resolve(home, Path::new(&raw))) else { return none("a new file: no original to save") };
    if !file.is_file() {
        return none("not a file");
    }
    if !is_inside(&file, &home_real) || same_path(&file, &home_real) {
        return none("outside the home folder");
    }
    let Some(top) = file.parent().and_then(top_of) else { return none("the home folder is not a git repository") };
    if !same_path(&top, &home_real) {
        return none("in a project repository, which is its own undo");
    }
    let rel = relative_to_home(&home_real, &file);
    if is_claude_state(&rel) {
        return none("Claude Code's own state, not config");
    }
    if tracked(&home_real, &rel) {
        return none("already tracked");
    }
    if under(&rel, &SECRET_PATHS) {
        return GuardResult::Ask {
            reason: format!(
                "{job_id} wants to change ~/{rel}, which holds secrets, so Voice Control MCP won't copy it into the home repository. Allow the change without saving the original?"
            ),
        };
    }
    let size = std::fs::metadata(&file).map_or(0, |m| m.len());
    if size > MAX_SAVE_BYTES {
        return GuardResult::Ask {
            reason: format!(
                "{job_id} wants to change ~/{rel} ({} kB), too big to save in the home repository first. Allow the change without saving the original?",
                (size as f64 / 1000.0).round()
            ),
        };
    }
    let message = format!("Save ~/{rel} before job {job_id} changes it\n\nSaved by Voice Control MCP, so the original can be restored.");
    match commit(&home_real, std::slice::from_ref(&rel), &message) {
        Ok(commit) => GuardResult::Saved { file: rel, commit },
        Err(e) => GuardResult::Ask {
            reason: format!(
                "{job_id} wants to change ~/{rel}, but saving its original in the home repository failed ({}). Allow the change anyway?",
                first_line(&e)
            ),
        },
    }
}

/// [Claude] Runs the guard as a hook: reads the hook input from `stdin`, and returns what to print on the standard
/// [Claude] output (an "ask" decision, or nothing) and on the standard error (what was saved, or nothing).
pub fn run_hook(home: &Path, job_id: &str, stdin: &str) -> (String, String) {
    let input: Result<Value, _> = serde_json::from_str(if stdin.trim().is_empty() { "{}" } else { stdin });
    let result = match input {
        Ok(h) => {
            let tool = h.get("tool_name").and_then(Value::as_str).unwrap_or("");
            guard_home_edit(home, job_id, tool, h.get("tool_input").unwrap_or(&json!({})), cfg!(windows))
        }
        Err(e) => GuardResult::Ask {
            reason: format!("Voice Control MCP couldn't check whether this file's original needs saving ({e}). Allow the change anyway?"),
        },
    };
    match result {
        GuardResult::Ask { reason } => {
            let decision = json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "ask", "permissionDecisionReason": reason } });
            (format!("{decision}\n"), String::new())
        }
        GuardResult::Saved { file, commit } => (String::new(), format!("saved ~/{file} as {commit}\n")),
        GuardResult::None { .. } => (String::new(), String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{git_repo, temp_dir};
    use std::fs;
    use std::process::Command;

    /// A home folder like Alex's: a git repository that ignores everything but listed config files.
    fn home_repo() -> PathBuf {
        let home = temp_dir();
        let g = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&home).args(args).output().unwrap().status.success());
        g(&["init", "-q", "-b", "main"]);
        g(&["config", "user.name", "t"]);
        g(&["config", "user.email", "t@example.com"]);
        fs::write(home.join(".gitignore"), "/*\n!/.gitignore\n!/.bashrc\n").unwrap();
        fs::write(home.join(".bashrc"), "tracked\n").unwrap();
        g(&["add", "."]);
        g(&["commit", "-q", "-m", "first"]);
        home
    }

    fn git_out(home: &Path, args: &[&str]) -> String {
        git(home, args).unwrap()
    }

    fn edit(home: &Path, job: &str, tool: &str, input: Value) -> GuardResult {
        guard_home_edit(home, job, tool, &input, false)
    }

    fn action(r: &GuardResult) -> &'static str {
        match r {
            GuardResult::None { .. } => "none",
            GuardResult::Saved { .. } => "saved",
            GuardResult::Ask { .. } => "ask",
        }
    }

    #[test]
    fn an_untracked_home_file_is_committed_before_the_edit_and_only_that_file() {
        let home = home_repo();
        fs::create_dir_all(home.join(".config/app")).unwrap();
        fs::write(home.join(".config/app/conf.ini"), "original\n").unwrap();
        // something else staged must not be swept into the commit
        fs::write(home.join(".bashrc"), "tracked, edited by Alex\n").unwrap();
        git_out(&home, &["add", ".bashrc"]);
        let file = home.join(".config/app/conf.ini");
        let r = edit(&home, "j4", "Edit", json!({ "file_path": file }));
        assert_eq!(action(&r), "saved");
        assert_eq!(git_out(&home, &["log", "-1", "--format=%s"]), "Save ~/.config/app/conf.ini before job j4 changes it");
        assert_eq!(git_out(&home, &["show", "--name-only", "--format=", "HEAD"]), ".config/app/conf.ini");
        assert_eq!(git_out(&home, &["show", "HEAD:.config/app/conf.ini"]), "original");
        // [Claude] Still staged, not committed.
        assert_eq!(git_out(&home, &["diff", "--cached", "--name-only"]), ".bashrc");
        // once tracked, later edits need nothing
        assert_eq!(edit(&home, "j4", "Write", json!({ "file_path": file })), none("already tracked"));
    }

    #[test]
    fn nothing_to_do_for_tracked_files_new_files_other_tools_project_repos_outside_home_and_no_home_repo() {
        let home = home_repo();
        assert_eq!(action(&edit(&home, "j1", "Edit", json!({ "file_path": home.join(".bashrc") }))), "none");
        assert_eq!(edit(&home, "j1", "Write", json!({ "file_path": home.join("new.txt") })), none("a new file: no original to save"));
        fs::write(home.join("notes.txt"), "x").unwrap();
        assert_eq!(action(&edit(&home, "j1", "Bash", json!({ "command": "sed -i s/x/y/ notes.txt" }))), "none");
        let repo = git_repo(&home.join("projects/app"));
        assert_eq!(
            edit(&home, "j1", "Edit", json!({ "file_path": repo.join("README.md") })),
            none("in a project repository, which is its own undo")
        );
        let outside = temp_dir();
        fs::write(outside.join("f"), "x").unwrap();
        assert_eq!(edit(&home, "j1", "Edit", json!({ "file_path": outside.join("f") })), none("outside the home folder"));
        let plain = temp_dir();
        fs::write(plain.join("f"), "x").unwrap();
        assert_eq!(edit(&plain, "j1", "Edit", json!({ "file_path": plain.join("f") })), none("the home folder is not a git repository"));
        // [Claude] No commits made.
        assert_eq!(git_out(&home, &["rev-list", "--count", "HEAD"]), "1");
    }

    #[test]
    fn secrets_and_big_files_are_asked_about_not_saved() {
        let home = home_repo();
        fs::create_dir(home.join(".ssh")).unwrap();
        fs::write(home.join(".ssh/config"), "Host x\n").unwrap();
        let s = edit(&home, "j2", "Edit", json!({ "file_path": home.join(".ssh/config") }));
        assert!(matches!(&s, GuardResult::Ask { reason } if reason.contains("holds secrets")), "{s:?}");
        fs::write(home.join("big.log"), vec![0u8; MAX_SAVE_BYTES as usize + 1]).unwrap();
        assert_eq!(action(&edit(&home, "j2", "Write", json!({ "file_path": home.join("big.log") }))), "ask");
        assert_eq!(git_out(&home, &["rev-list", "--count", "HEAD"]), "1");
    }

    #[test]
    fn as_a_hook_silent_when_it_saved_and_an_ask_decision_when_it_wont() {
        let home = home_repo();
        fs::write(home.join("todo.txt"), "buy milk\n").unwrap();
        let input = json!({ "tool_name": "Edit", "tool_input": { "file_path": home.join("todo.txt") } }).to_string();
        let (out, err) = run_hook(&home, "j9", &input);
        assert_eq!(out, "");
        assert!(err.starts_with("saved ~/todo.txt as "));
        assert_eq!(git_out(&home, &["log", "-1", "--format=%s"]), "Save ~/todo.txt before job j9 changes it");
        fs::create_dir(home.join(".gnupg")).unwrap();
        fs::write(home.join(".gnupg/gpg.conf"), "x").unwrap();
        let input = json!({ "tool_name": "Write", "tool_input": { "file_path": home.join(".gnupg/gpg.conf") } }).to_string();
        let asked: Value = serde_json::from_str(&run_hook(&home, "j9", &input).0).unwrap();
        assert_eq!(asked["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(asked["hookSpecificOutput"]["permissionDecision"], "ask");
    }

    #[test]
    fn shell_commands_that_write_save_the_untracked_home_files_they_name_in_one_commit() {
        let home = home_repo();
        fs::write(home.join("notes.txt"), "n1\n").unwrap();
        fs::create_dir(home.join(".config")).unwrap();
        fs::write(home.join(".config/app.conf"), "c1\n").unwrap();
        let cmd = format!("sed -i 's/n1/n2/' ~/notes.txt && cp $HOME/.config/app.conf {}/.bashrc", home.display());
        assert_eq!(action(&edit(&home, "j7", "Bash", json!({ "command": cmd }))), "saved");
        assert_eq!(git_out(&home, &["log", "-1", "--format=%s"]), "Save ~/notes.txt, ~/.config/app.conf before job j7 changes them");
        let mut names: Vec<String> = git_out(&home, &["show", "--name-only", "--format=", "HEAD"]).lines().map(str::to_string).collect();
        names.sort();
        assert_eq!(names, [".config/app.conf", "notes.txt"]);
    }

    #[test]
    fn shell_commands_leave_reads_secrets_new_files_and_project_repos_alone() {
        let home = home_repo();
        fs::write(home.join("notes.txt"), "x").unwrap();
        fs::create_dir(home.join(".ssh")).unwrap();
        fs::write(home.join(".ssh/config"), "x").unwrap();
        let repo = git_repo(&home.join("projects/app"));
        for command in [
            "cat ~/notes.txt | wc -l".to_string(),
            "echo hi > ~/new.txt".to_string(),
            "sed -i s/a/b/ ~/.ssh/config".to_string(),
            format!("rm {}/README.md", repo.display()),
        ] {
            assert_eq!(action(&edit(&home, "j1", "Bash", json!({ "command": command }))), "none", "{command}");
        }
        assert_eq!(git_out(&home, &["rev-list", "--count", "HEAD"]), "1");
    }

    #[test]
    fn home_paths_in_finds_tilde_home_and_slash_home_paths() {
        let mut found = home_paths_in("cp ~/a.txt \"${HOME}/b c\" /home/m/x.y, $HOME/d;", Path::new("/home/m"), false);
        found.sort();
        let expected: Vec<PathBuf> = ["/home/m/a.txt", "/home/m/b", "/home/m/d", "/home/m/x.y"].iter().map(PathBuf::from).collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn claude_code_state_is_changed_without_being_saved_and_memory_notes_are_saved() {
        let home = home_repo();
        let mk = |rel: &str| {
            let file = home.join(rel);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "x\n").unwrap();
            file
        };
        let history = mk(".claude/history.jsonl");
        let transcript = mk(".claude/projects/-home-m-jobs/0b5c.jsonl");
        let memory = mk(".claude/projects/-home-m-jobs/memory/note.md");
        assert_eq!(edit(&home, "j1", "Edit", json!({ "file_path": history })), none("Claude Code's own state, not config"));
        assert_eq!(action(&edit(&home, "j1", "Write", json!({ "file_path": transcript }))), "none");
        let cmd = format!("sed -i d ~/.claude/history.jsonl {}", transcript.display());
        assert_eq!(action(&edit(&home, "j1", "Bash", json!({ "command": cmd }))), "none");
        assert_eq!(git_out(&home, &["rev-list", "--count", "HEAD"]), "1");
        assert_eq!(action(&edit(&home, "j1", "Edit", json!({ "file_path": memory }))), "saved");
    }
}
