//! [Claude] Where a job runs: the folder that the user named, or the jobs folder when none is named, directly, on its
//! [Claude] current branch.
//! Git is the undo: a job records its repository's branch and starting commit.

use crate::errors::{Result, VoiceControlError};
use crate::files::{is_inside, real_path, resolve, same_path};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// [Claude] Returns the folder where a job runs, made absolute and real: the jobs folder `jobs_dir` when `input` names
/// [Claude] none, else the folder that `input` names.
/// [Claude] Returns an error when the named folder is missing, is not a folder, is the home folder, or is outside home
/// [Claude] without approval.
/// [Claude] The home folder is refused because Claude Code never saves trust for the home folder ("home trust is
/// [Claude] session-only"), so a job there would stop at the question of trust every time.
pub fn resolve_folder(input: Option<&str>, home: &Path, jobs_dir: &Path, outside_home: bool) -> Result<PathBuf> {
    let Some(raw) = input.map(str::trim).filter(|s| !s.is_empty()) else {
        std::fs::create_dir_all(jobs_dir).map_err(|e| {
            VoiceControlError::new(format!(
                "Voice Control MCP could not create the jobs folder {}: {e}",
                jobs_dir.display()
            ))
        })?;
        return Ok(real_path(jobs_dir).unwrap_or_else(|_| jobs_dir.to_path_buf()));
    };
    // [Claude] Take "~\" as well as "~/", because on Windows a folder can be written either way.
    let expanded = match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => format!("{}{rest}", home.display()),
        _ => raw.to_string(),
    };
    let abs = resolve(home, Path::new(&expanded));
    let real = real_path(&abs).map_err(|_| VoiceControlError::new(format!("There is no folder {}.", abs.display())))?;
    if !real.is_dir() {
        return Err(VoiceControlError::new(format!("{} is not a folder.", abs.display())));
    }
    let home_real = real_path(home).unwrap_or_else(|_| home.to_path_buf());
    if same_path(&real, &home_real) {
        return Err(VoiceControlError::new(format!(
            "Jobs can't run in the home folder {}. Name a folder under it, or name no folder to work in the jobs folder.",
            real.display()
        )));
    }
    if !outside_home && !is_inside(&real, &home_real) {
        return Err(VoiceControlError::new(format!(
            "{} is outside the home folder, which needs the approval of the user (--outside-home).",
            real.display()
        )));
    }
    Ok(real)
}

/// [Claude] Runs git in `cwd` and returns its trimmed output, or nothing when it fails.
pub fn git(cwd: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// The top folder of the git repository holding `folder`, or nothing when it is not in one.
/// [Claude] It is a real path, because git writes it with forward slashes on Windows.
pub fn repo_root(folder: &Path) -> Option<PathBuf> {
    let top = git(folder, &["rev-parse", "--show-toplevel"]).ok()?;
    real_path(Path::new(&top)).ok()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Workplace {
    /// [Claude] Where Claude Code runs: the folder of the job.
    pub cwd: PathBuf,
    /// The git repository the folder is in, if any.
    pub repo: Option<PathBuf>,
    /// Its branch when the job started.
    pub branch: Option<String>,
    /// Its commit when the job started: where an undo goes back to.
    pub start_commit: Option<String>,
}

fn git_or_nothing(cwd: &Path, args: &[&str]) -> Option<String> {
    git(cwd, args).ok().filter(|s| !s.is_empty())
}

/// [Claude] Returns where a new job runs: in `folder` itself, on the current branch of its repository, if any.
/// [Claude] No worktrees: git is the undo, so the job records the branch and the commit of the repository.
/// [Claude] Claude Code must trust `folder` or a folder above it; `trust_folder` sees to that.
pub fn prepare_workplace(folder: &Path) -> Workplace {
    let repo = repo_root(folder);
    let mut place = Workplace {
        cwd: folder.to_path_buf(),
        ..Default::default()
    };
    if let Some(repo) = &repo {
        place.branch = git_or_nothing(repo, &["branch", "--show-current"]);
        place.start_commit = git_or_nothing(repo, &["rev-parse", "--verify", "--quiet", "HEAD"]);
    }
    place.repo = repo;
    place
}

/// [Claude] Records `folder` as trusted in `config`, the configuration file of Claude Code, unless `folder` or a folder
/// [Claude] above it is trusted there already.
/// [Claude] Claude Code asks in the terminal whether to trust a folder that is not trusted, and nobody answers there,
/// [Claude] so a job in such a folder would never start.
/// [Claude] A trusted entry for `home` does not count, because Claude Code keeps trust for the home folder for one
/// [Claude] session only.
pub fn trust_folder(config: &Path, folder: &Path, home: &Path) -> Result<()> {
    let fail = |what: &dyn std::fmt::Display| {
        VoiceControlError::new(format!(
            "Voice Control MCP could not mark {} as trusted in {}: {what}",
            folder.display(),
            config.display()
        ))
    };
    // [Claude] Write through a link to the file, if `config` is one, instead of replacing the link with a file.
    let config = real_path(config).unwrap_or_else(|_| config.to_path_buf());
    let mut root: Value = match fs::read_to_string(&config) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| fail(&e))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(fail(&e)),
    };
    let top = root
        .as_object_mut()
        .ok_or_else(|| fail(&"the file does not hold a JSON object"))?;
    let projects = top.entry("projects").or_insert_with(|| json!({}));
    let projects = projects
        .as_object_mut()
        .ok_or_else(|| fail(&"its \"projects\" is not a JSON object"))?;
    let trusted = |dir: &Path| {
        projects
            .iter()
            .any(|(key, entry)| same_path(Path::new(key), dir) && entry["hasTrustDialogAccepted"] == json!(true))
    };
    if folder.ancestors().filter(|dir| !same_path(dir, home)).any(trusted) {
        return Ok(());
    }
    // [Claude] Write the key with forward slashes, because Claude Code writes the keys of Windows folders that way.
    let key = folder.to_string_lossy().replace('\\', "/");
    let entry = projects.entry(key).or_insert_with(|| json!({}));
    match entry.as_object_mut() {
        Some(fields) => {
            fields.insert("hasTrustDialogAccepted".into(), json!(true));
        }
        None => *entry = json!({ "hasTrustDialogAccepted": true }),
    }
    let text = serde_json::to_string_pretty(&root).map_err(|e| fail(&e))?;
    write_replacing(&config, &text).map_err(|e| fail(&e))
}

/// [Claude] Replaces the content of `file` with `text` through a new file that is renamed over `file`, so that a
/// [Claude] program that reads `file` meanwhile, such as Claude Code, sees the old content or the new, never a part.
/// [Claude] The new file gets the permissions of `file`, because the configuration of Claude Code holds its sign-in and
/// [Claude] is readable by its owner only; on Unix it is created readable by its owner only, so that it is never more
/// [Claude] open than that.
fn write_replacing(file: &Path, text: &str) -> std::io::Result<()> {
    let temp = file.with_file_name(format!(
        "{}.voice-control-{}.tmp",
        file.file_name()
            .map_or_else(Default::default, |n| n.to_string_lossy().into_owned()),
        std::process::id()
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let result = options
        .open(&temp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()))
        .and_then(|()| match fs::metadata(file) {
            Ok(meta) => fs::set_permissions(&temp, meta.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| fs::rename(&temp, file));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{git_repo, temp_dir};
    use std::fs;
    use std::process::Command;

    fn git_out(dir: &Path, args: &[&str]) -> String {
        git(dir, args).unwrap()
    }

    #[test]
    fn resolve_folder_defaults_to_the_jobs_folder_expands_tilde_and_puts_relative_folders_under_home() {
        let home = temp_dir();
        let jobs = home.join("jobs");
        fs::create_dir_all(home.join("projects/x")).unwrap();
        assert_eq!(resolve_folder(None, &home, &jobs, false).unwrap(), jobs);
        assert!(jobs.is_dir());
        assert_eq!(
            resolve_folder(Some("~/projects/x"), &home, &jobs, false).unwrap(),
            home.join("projects/x")
        );
        assert_eq!(
            resolve_folder(Some("projects/x"), &home, &jobs, false).unwrap(),
            home.join("projects/x")
        );
    }

    #[test]
    fn resolve_folder_refuses_missing_folders_files_the_home_folder_and_outside_home_without_approval() {
        let (home, outside) = (temp_dir(), temp_dir());
        let jobs = home.join("jobs");
        fs::write(home.join("f"), "").unwrap();
        let error = |input: &Path| {
            resolve_folder(Some(&input.to_string_lossy()), &home, &jobs, false)
                .unwrap_err()
                .message
        };
        assert!(error(Path::new("nope")).contains("There is no folder"));
        assert!(error(Path::new("f")).contains("not a folder"));
        assert!(error(&home).contains("Jobs can't run in the home folder"));
        assert!(error(Path::new("~")).contains("Jobs can't run in the home folder"));
        assert!(error(&outside).contains("outside the home folder"));
        assert_eq!(
            resolve_folder(Some(&outside.to_string_lossy()), &home, &jobs, true).unwrap(),
            outside
        );
        // a symlink inside home that points outside is still outside
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, home.join("link")).unwrap();
            assert!(error(Path::new("link")).contains("outside the home folder"));
        }
    }

    #[test]
    fn outside_any_repository_the_job_runs_in_the_folder_itself() {
        let home = temp_dir();
        let docs = home.join("Documents");
        fs::create_dir(&docs).unwrap();
        assert_eq!(
            prepare_workplace(&docs),
            Workplace {
                cwd: docs.clone(),
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_project_repository_is_worked_in_directly_on_its_current_branch_recording_the_start_commit() {
        let home = temp_dir();
        let repo = git_repo(&home.join("projects/app"));
        fs::create_dir(repo.join("src")).unwrap();
        let head = git_out(&repo, &["rev-parse", "HEAD"]);
        let w = prepare_workplace(&repo.join("src"));
        let expected = Workplace {
            cwd: repo.join("src"),
            repo: Some(repo.clone()),
            branch: Some("main".into()),
            start_commit: Some(head),
        };
        assert_eq!(w, expected);
        // no worktrees, no new branches
        assert_eq!(git_out(&repo, &["worktree", "list"]).lines().count(), 1);
        assert_eq!(git_out(&repo, &["branch", "--list"]), "* main");
    }

    #[test]
    fn a_repository_without_commits_is_fine() {
        let home = temp_dir();
        let repo = home.join("empty");
        fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["init", "-q", "-b", "main"])
                .status()
                .unwrap()
                .success()
        );
        let expected = Workplace {
            cwd: repo.clone(),
            repo: Some(repo.clone()),
            branch: Some("main".into()),
            ..Default::default()
        };
        assert_eq!(prepare_workplace(&repo), expected);
    }

    fn read_json(file: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
    }

    #[test]
    fn trust_folder_records_the_folder_and_keeps_everything_else() {
        let home = temp_dir();
        let config = home.join(".claude.json");
        let docs = home.join("Documents");
        fs::write(
            &config,
            r#"{"oauthAccount":{"x":1},"projects":{"/elsewhere":{"hasTrustDialogAccepted":true,"n":2}}}"#,
        )
        .unwrap();
        trust_folder(&config, &docs, &home).unwrap();
        let key = docs.to_string_lossy().replace('\\', "/");
        let expected = json!({
            "oauthAccount": { "x": 1 },
            "projects": { "/elsewhere": { "hasTrustDialogAccepted": true, "n": 2 }, key: { "hasTrustDialogAccepted": true } }
        });
        assert_eq!(read_json(&config), expected);
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
    }

    #[test]
    fn trust_folder_creates_the_file_when_it_is_missing() {
        let home = temp_dir();
        let config = home.join(".claude.json");
        trust_folder(&config, &home.join("a"), &home).unwrap();
        assert_eq!(read_json(&config)["projects"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn trust_folder_leaves_a_folder_under_a_trusted_folder_alone_but_not_one_under_a_trusted_home() {
        let home = temp_dir();
        let config = home.join(".claude.json");
        let key = |p: &Path| p.to_string_lossy().replace('\\', "/");
        let original = json!({ "projects": { key(&home): { "hasTrustDialogAccepted": true }, key(&home.join("a")): { "hasTrustDialogAccepted": true } } });
        fs::write(&config, original.to_string()).unwrap();
        trust_folder(&config, &home.join("a/b"), &home).unwrap();
        assert_eq!(read_json(&config), original);
        trust_folder(&config, &home.join("c"), &home).unwrap();
        assert_eq!(
            read_json(&config)["projects"][key(&home.join("c"))],
            json!({ "hasTrustDialogAccepted": true })
        );
    }

    #[test]
    fn trust_folder_refuses_a_file_it_cannot_read_and_leaves_it_as_it_is() {
        let home = temp_dir();
        let config = home.join(".claude.json");
        fs::write(&config, "not json").unwrap();
        let error = trust_folder(&config, &home.join("a"), &home).unwrap_err().message;
        assert!(error.contains("could not mark"), "{error}");
        assert_eq!(fs::read_to_string(&config).unwrap(), "not json");
    }
}
