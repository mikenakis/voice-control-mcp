//! [Claude] Paths and files as Voice Control MCP needs them on Linux and on Windows: real paths with full names,
//! [Claude] lexical resolution like `path.resolve` of Node, and files that only their owner can read.

use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

/// [Claude] Returns the real path of `p`, with every link resolved and every folder name in full.
/// PEARL: [Claude] On Windows, canonicalize returns a verbatim path (`\\?\C:\Users\m`), which neither git nor Claude
/// [Claude] Code writes, so the verbatim prefix is removed where the path is valid without it.
pub fn real_path(p: &Path) -> io::Result<PathBuf> {
    let real = fs::canonicalize(p)?;
    Ok(without_verbatim_prefix(real))
}

fn without_verbatim_prefix(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return PathBuf::from(rest);
    }
    p
}

/// [Claude] Returns `p` resolved against `base` and normalized without touching the file system, as `path.resolve`
/// [Claude] of Node does: `.` is dropped and `..` removes the name before it.
pub fn resolve(base: &Path, p: &Path) -> PathBuf {
    let joined = if p.is_absolute() || p.has_root() {
        p.to_path_buf()
    } else {
        base.join(p)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// [Claude] Returns `p` with the case of its letters folded on Windows, where file names are not case-sensitive, and as
/// [Claude] it is elsewhere.
fn comparable(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) { s.to_lowercase() } else { s }
}

/// [Claude] Returns whether `child` is `parent` or lies inside it.
pub fn is_inside(child: &Path, parent: &Path) -> bool {
    let (c, p) = (comparable(child), comparable(parent));
    c == p || c.starts_with(&format!("{p}/")) || (p.ends_with(':') && c.starts_with(&p))
}

/// [Claude] Returns whether two paths name the same folder (on Windows without regard to case or the kind of slash).
pub fn same_path(a: &Path, b: &Path) -> bool {
    comparable(a) == comparable(b)
}

/// [Claude] Returns `file` relative to `base` with forward slashes, as git writes it, or nothing when `file` is not
/// [Claude] inside `base`.
pub fn relative(base: &Path, file: &Path) -> Option<String> {
    let (b, f) = (comparable(base), comparable(file));
    if f == b {
        return Some(String::new());
    }
    let start = format!("{b}/");
    if !f.starts_with(&start) {
        return None;
    }
    // [Claude] Take the rest from the original path, so that the case of the names is kept.
    let original = file.to_string_lossy().replace('\\', "/");
    Some(original[start.len()..].trim_end_matches('/').to_string())
}

/// [Claude] Writes `bytes` to `file`, readable and writable only by its owner (on Linux; on Windows the folder of the
/// [Claude] user already keeps others out).
pub fn write_private(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(file)?;
    f.write_all(bytes)
}

/// [Claude] Creates `dir` and the folders above it, readable only by its owner on Linux.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// [Claude] Returns the last name of a path, whichever kind of slash it uses (`path.basename` of Node on Linux, which
/// [Claude] is also what a step read aloud needs on Windows).
pub fn base_name(p: &str) -> String {
    let trimmed = p.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolving_and_comparing_paths() {
        assert_eq!(
            resolve(Path::new("/home/m"), Path::new("projects/../notes/./x")),
            PathBuf::from("/home/m/notes/x")
        );
        assert_eq!(resolve(Path::new("/home/m"), Path::new("/etc")), PathBuf::from("/etc"));
        assert!(is_inside(Path::new("/home/m/a"), Path::new("/home/m")));
        assert!(is_inside(Path::new("/home/m"), Path::new("/home/m/")));
        assert!(!is_inside(Path::new("/home/mm"), Path::new("/home/m")));
        assert_eq!(
            relative(Path::new("/home/m"), Path::new("/home/m/.config/a")).as_deref(),
            Some(".config/a")
        );
        assert_eq!(relative(Path::new("/home/m"), Path::new("/etc/a")), None);
        assert_eq!(base_name("/a/b/c.ts"), "c.ts");
        assert_eq!(base_name(r"C:\a\b.txt"), "b.txt");
    }
}
