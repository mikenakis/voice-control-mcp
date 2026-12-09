//! [Claude] Where a job runs: the folder that the user named (default: home), directly, on its current branch.
//! Git is the undo: a job records its repository's branch and starting commit.

use crate::errors::{Result, VoiceControlError};
use crate::files::{is_inside, real_path, resolve, same_path};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// [Claude] Returns the folder a job asked for, made absolute and real, or an error when it is missing, is not a
/// [Claude] folder, or is outside home without approval.
pub fn resolve_folder(input: Option<&str>, home: &Path, outside_home: bool) -> Result<PathBuf> {
    let raw = input.map(str::trim).filter(|s| !s.is_empty()).unwrap_or_else(|| home.to_str().unwrap_or(""));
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
    /// Where Claude Code runs.
    pub cwd: PathBuf,
    /// [Claude] A folder given to the session as an additional directory (when Claude Code runs in ~/jobs).
    pub add_dir: Option<PathBuf>,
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

/// Where a new job runs. No worktrees (decided 2026-11-15): a job works directly in the real folder, on its current
/// branch, and git is the undo, so the job records the repository's branch and commit.
/// - In a project repository (any repository other than the home folder's own): Claude Code runs in the folder itself.
///   The repository must be trusted in Claude Code once; its subfolders inherit that.
/// - Anywhere else, home included: Claude Code runs in `jobs_dir` (~/jobs, trusted once) with the folder
///   [Claude] added as an additional directory (claude_args in session.rs says how).
///   Claude Code never saves trust for the home folder ("home trust is session-only"), and the home config repository
///   covers every folder under home that isn't a project.
pub fn prepare_workplace(folder: &Path, home: &Path, jobs_dir: &Path) -> Workplace {
    let repo = repo_root(folder);
    let mut place = Workplace::default();
    if let Some(repo) = &repo {
        place.branch = git_or_nothing(repo, &["branch", "--show-current"]);
        place.start_commit = git_or_nothing(repo, &["rev-parse", "--verify", "--quiet", "HEAD"]);
    }
    place.repo = repo.clone();
    let home_real = real_path(home).unwrap_or_else(|_| home.to_path_buf());
    if let Some(repo) = &repo
        && !same_path(repo, &home_real)
    {
        place.cwd = folder.to_path_buf();
        return place;
    }
    let _ = std::fs::create_dir_all(jobs_dir);
    if is_inside(folder, jobs_dir) {
        place.cwd = folder.to_path_buf();
    } else {
        place.cwd = jobs_dir.to_path_buf();
        place.add_dir = Some(folder.to_path_buf());
    }
    place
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
    fn resolve_folder_defaults_to_home_expands_tilde_and_puts_relative_folders_under_home() {
        let home = temp_dir();
        fs::create_dir_all(home.join("projects/x")).unwrap();
        assert_eq!(resolve_folder(None, &home, false).unwrap(), home);
        assert_eq!(resolve_folder(Some("~/projects/x"), &home, false).unwrap(), home.join("projects/x"));
        assert_eq!(resolve_folder(Some("projects/x"), &home, false).unwrap(), home.join("projects/x"));
    }

    #[test]
    fn resolve_folder_refuses_missing_folders_files_and_outside_home_without_approval() {
        let (home, outside) = (temp_dir(), temp_dir());
        fs::write(home.join("f"), "").unwrap();
        let error = |input: &Path| resolve_folder(Some(&input.to_string_lossy()), &home, false).unwrap_err().message;
        assert!(error(Path::new("nope")).contains("There is no folder"));
        assert!(error(Path::new("f")).contains("not a folder"));
        assert!(error(&outside).contains("outside the home folder"));
        assert_eq!(resolve_folder(Some(&outside.to_string_lossy()), &home, true).unwrap(), outside);
        // a symlink inside home that points outside is still outside
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, home.join("link")).unwrap();
            assert!(error(Path::new("link")).contains("outside the home folder"));
        }
    }

    #[test]
    fn outside_any_repository_the_job_starts_in_the_jobs_folder_with_the_folder_added() {
        let home = temp_dir();
        let (jobs, docs) = (home.join("jobs"), home.join("Documents"));
        fs::create_dir(&docs).unwrap();
        let outside = |folder: &Path| Workplace { cwd: jobs.clone(), add_dir: Some(folder.to_path_buf()), ..Default::default() };
        assert_eq!(prepare_workplace(&docs, &home, &jobs), outside(&docs));
        assert_eq!(prepare_workplace(&home, &home, &jobs), outside(&home));
        assert!(jobs.exists());
        fs::create_dir(jobs.join("x")).unwrap();
        assert_eq!(prepare_workplace(&jobs.join("x"), &home, &jobs), Workplace { cwd: jobs.join("x"), ..Default::default() });
    }

    #[test]
    fn a_project_repository_is_worked_in_directly_on_its_current_branch_recording_the_start_commit() {
        let home = temp_dir();
        let repo = git_repo(&home.join("projects/app"));
        fs::create_dir(repo.join("src")).unwrap();
        let head = git_out(&repo, &["rev-parse", "HEAD"]);
        let w = prepare_workplace(&repo.join("src"), &home, &home.join("jobs"));
        let expected =
            Workplace { cwd: repo.join("src"), add_dir: None, repo: Some(repo.clone()), branch: Some("main".into()), start_commit: Some(head) };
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
        assert!(Command::new("git").arg("-C").arg(&repo).args(["init", "-q", "-b", "main"]).status().unwrap().success());
        let expected = Workplace { cwd: repo.clone(), repo: Some(repo.clone()), branch: Some("main".into()), ..Default::default() };
        assert_eq!(prepare_workplace(&repo, &home, &home.join("jobs")), expected);
    }

    #[test]
    fn the_home_config_repository_is_not_a_project_so_home_jobs_still_start_in_the_jobs_folder() {
        let home = temp_dir();
        assert!(Command::new("git").arg("-C").arg(&home).args(["init", "-q", "-b", "main"]).status().unwrap().success());
        let (docs, jobs) = (home.join("Documents"), home.join("jobs"));
        fs::create_dir(&docs).unwrap();
        let expected =
            Workplace { cwd: jobs.clone(), add_dir: Some(docs.clone()), repo: Some(home.clone()), branch: Some("main".into()), start_commit: None };
        assert_eq!(prepare_workplace(&docs, &home, &jobs), expected);
        // a project repository inside the home repository is still a project
        let repo = git_repo(&home.join("projects/app"));
        assert_eq!(prepare_workplace(&repo, &home, &jobs).cwd, repo);
    }
}
