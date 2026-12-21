//! [Claude] The secret settings of Voice Control MCP on a machine.
//! [Claude] Each setting is taken from the environment variable of its name, else from the settings file `settings.env`
//! [Claude] in the state folder, which holds lines of the form `NAME=value`; deploy/settings.example.env is a template
//! [Claude] of it.
//! [Claude] The settings file holds the agent token, so on Linux it is refused while users other than its owner may
//! [Claude] read it; on Windows, the state folder is in the profile of the user, which other users cannot read.

use std::path::{Path, PathBuf};

/// [Claude] Is the token with which the daemon signs in to the MCP server; the secret AGENT_TOKEN of the Worker.
pub const AGENT_TOKEN: &str = "VOICE_CONTROL_AGENT_TOKEN";

/// [Claude] Is the token of the API of Cloudflare, which only the deploy tool needs.
pub const CLOUDFLARE_API_TOKEN: &str = "CLOUDFLARE_API_TOKEN";

/// [Claude] Returns the settings file in the state folder `state_dir`.
pub fn file(state_dir: &Path) -> PathBuf {
    state_dir.join("settings.env")
}

/// [Claude] Returns the setting `name`: the environment variable `name` when it is set, else the line of `name` in the
/// [Claude] settings file of `state_dir`, else nothing.
pub fn get(state_dir: &Path, name: &str) -> Result<Option<String>, String> {
    if let Ok(value) = std::env::var(name)
        && !value.trim().is_empty()
    {
        return Ok(Some(value.trim().to_string()));
    }
    from_file(&file(state_dir), name)
}

/// [Claude] Returns the setting `name` from the settings file `file`, or nothing when the file does not exist or has no
/// [Claude] value for it.
pub fn from_file(file: &Path, name: &str) -> Result<Option<String>, String> {
    let metadata = match std::fs::metadata(file) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!("The settings file {} can't be read: {e}", file.display()));
        }
    };
    refuse_if_others_may_read(file, &metadata)?;
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("The settings file {} can't be read: {e}", file.display()))?;
    Ok(parse(&text, name))
}

#[cfg(unix)]
fn refuse_if_others_may_read(file: &Path, metadata: &std::fs::Metadata) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "The settings file {0} may be read by other users, so it is not used. Make it readable by its owner only: chmod 600 {0}",
            file.display()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn refuse_if_others_may_read(_file: &Path, _metadata: &std::fs::Metadata) -> Result<(), String> {
    Ok(())
}

/// [Claude] Returns the value of `name` in `text`, the content of a settings file: the last line `name=value`, with
/// [Claude] blank lines, lines starting with `#`, and quotes around the value left out.
fn parse(text: &str, name: &str) -> Option<String> {
    let mut found = None;
    for line in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != name {
            continue;
        }
        let value = value.trim();
        let unquoted = ['"', '\'']
            .iter()
            .find_map(|q| value.strip_prefix(*q).and_then(|v| v.strip_suffix(*q)))
            .unwrap_or(value);
        found = (!unquoted.is_empty()).then(|| unquoted.to_string());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_found_by_its_name() {
        let text = "# A comment\n\nVOICE_CONTROL_AGENT_TOKEN = abcdefghijklmnopqrstuvwxyz\nCLOUDFLARE_API_TOKEN=\"abc def\"\nOTHER='x'\n";
        assert_eq!(parse(text, AGENT_TOKEN).as_deref(), Some("abcdefghijklmnopqrstuvwxyz"));
        assert_eq!(parse(text, CLOUDFLARE_API_TOKEN).as_deref(), Some("abc def"));
        assert_eq!(parse(text, "OTHER").as_deref(), Some("x"));
        assert_eq!(parse(text, "MISSING"), None);
        assert_eq!(parse("VOICE_CONTROL_AGENT_TOKEN=\n", AGENT_TOKEN), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_settings_file_that_others_may_read_is_refused() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::test_support::temp_dir();
        let path = file(&dir);
        assert_eq!(from_file(&path, AGENT_TOKEN), Ok(None));
        std::fs::write(&path, "VOICE_CONTROL_AGENT_TOKEN=abcdefghijklmnopqrstuvwxyz\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(from_file(&path, AGENT_TOKEN).unwrap_err().contains("chmod 600"));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            from_file(&path, AGENT_TOKEN).unwrap().as_deref(),
            Some("abcdefghijklmnopqrstuvwxyz")
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
