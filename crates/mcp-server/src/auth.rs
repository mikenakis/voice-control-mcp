// Sign-in rules for the MCP endpoint (build step 4). Pure: no Worker APIs, so tests run on the host.
//
// Who may use Voice Control MCP: GitHub accounts whose numeric user id is in ALLOWED_GITHUB_IDS. Ids, not
// usernames, because a username can be renamed and then registered by someone else.
// Where tokens may go: redirect URIs on ALLOWED_REDIRECT_HOSTS (claude.ai and claude.com by default),
// so a lured click can't send a code to someone else's client.

use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

/// "123, 456" → {123, 456}. Anything not a positive integer is ignored.
/// [Claude] The ids are JavaScript numbers in the TypeScript version, so they are compared as `f64` here too.
pub fn parse_ids(list: Option<&str>) -> Vec<f64> {
    let mut ids: Vec<f64> = Vec::new();
    let words = list.unwrap_or("").split(|c: char| c.is_whitespace() || c == ',');
    for word in words.filter(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit())) {
        let id: f64 = word.parse().expect("a run of digits is a number");
        if id > 0.0 && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// [Claude] Returns whether `github_id`, taken from the props of a token or from GitHub, is a number on `allowlist`;
/// [Claude] an id written as a string never matches.
pub fn is_allowed(github_id: Option<&Value>, allowlist: Option<&str>) -> bool {
    match github_id.and_then(Value::as_f64) {
        Some(id) if github_id.is_some_and(Value::is_number) => parse_ids(allowlist).contains(&id),
        _ => false,
    }
}

pub const DEFAULT_REDIRECT_HOSTS: &str = "claude.ai,claude.com";

pub fn redirect_host_allowed(redirect_uri: &str, hosts: Option<&str>) -> bool {
    let Some(host) = Url::parse(redirect_uri)
        .ok()
        .and_then(|u| u.host_str().map(str::to_lowercase))
    else {
        return false;
    };
    let hosts = hosts.filter(|h| !h.is_empty()).unwrap_or(DEFAULT_REDIRECT_HOSTS);
    hosts
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(str::to_lowercase)
        .any(|h| !h.is_empty() && h == host)
}

pub fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' | '<' | '>' | '"' | '\'' => out.push_str(&format!("&#{};", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

fn page(title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{}</title>
<style>
  :root {{ color-scheme: light dark; --fg: #1f1f1f; --bg: #fafaf7; --muted: #5f5f5f; --accent: #b4542f; }}
  @media (prefers-color-scheme: dark) {{ :root {{ --fg: #ececec; --bg: #1b1b1a; --muted: #a8a8a8; --accent: #e08a62; }} }}
  body {{ font: 16px/1.5 system-ui, sans-serif; color: var(--fg); background: var(--bg); max-width: 34rem; margin: 3rem auto; padding: 0 16px; }}
  h1 {{ font-size: 1.4rem; }} .muted {{ color: var(--muted); }} strong {{ color: var(--accent); }}
  button {{ font: inherit; padding: .5rem 1.2rem; margin-right: .5rem; border-radius: .4rem; border: 1px solid var(--muted); background: transparent; color: var(--fg); cursor: pointer; }}
  button[value=approve] {{ background: var(--accent); border-color: var(--accent); color: #fff; }}
</style></head><body>{body}</body></html>"#,
        escape_html(title)
    )
}

/// [Claude] Represents what the consent page tells about the client that asks for access, as `describeConsent` of
/// [Claude] the OAuth library gives it.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsentDetails {
    pub client_name: String,
    #[serde(default)]
    pub client_domain: Option<String>,
    pub redirect_host: String,
    #[serde(default)]
    pub redirect_is_loopback: bool,
}

pub fn consent_page(d: &ConsentDetails, handle: &str) -> String {
    let origin = match d.client_domain.as_deref().filter(|c| !c.is_empty()) {
        Some(domain) => format!("Published by <strong>{}</strong>.", escape_html(domain)),
        None => "This app registered itself; its name is not verified.".to_string(),
    };
    let loopback = if d.redirect_is_loopback {
        "<p><strong>This sends access to an app on this computer.</strong> Continue only if you just started signing in from it.</p>"
    } else {
        ""
    };
    page(
        &format!("Allow {}?", d.client_name),
        &format!(
            r#"<h1>Voice Control MCP: allow Claude to control Claude Code on your machines?</h1>
<p>{origin} Access will be sent to <strong>{}</strong>.</p>
{loopback}
<p class="muted">Next you sign in with GitHub. Only allowed GitHub accounts get through.</p>
<form method="post">
  <input type="hidden" name="handle" value="{}">
  <p><button name="decision" value="approve">Allow</button><button name="decision" value="deny">Deny</button></p>
</form>"#,
            escape_html(&d.redirect_host),
            escape_html(handle)
        ),
    )
}

pub fn message_page(title: &str, message: &str) -> String {
    page(
        title,
        &format!("<h1>{}</h1><p>{}</p>", escape_html(title), escape_html(message)),
    )
}

pub fn refused_page(login: &str, id: i64) -> String {
    message_page(
        "This GitHub account isn’t allowed",
        &format!(
            "GitHub account {login} (id {id}) is not on Voice Control MCP's allowlist, so it can't use Voice Control MCP. If this is your account, add {id} to ALLOWED_GITHUB_IDS."
        ),
    )
}

/// [Claude] Represents the parts of an authorization request (as `parseAuthRequest`, `finishUpstream` or
/// [Claude] `approveConsent` of the OAuth library give it) that an error redirect needs.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedirectTarget {
    pub redirect_uri: String,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub issuer: Option<String>,
}

/// [Claude] Returns the OAuth error redirect back to a client (RFC 6749 §4.1.2.1): `error`, an optional
/// [Claude] `error_description`, the `state` of the client, and `iss` (RFC 9207).
/// [Claude] It does what `authorizationErrorRedirect` of @cloudflare/workers-oauth-provider does, so that the Rust code
/// [Claude] needs no call into the library for it.
pub fn authorization_error_redirect(
    request: &RedirectTarget,
    code: &str,
    description: Option<&str>,
) -> Result<String, String> {
    const ERROR_RESPONSE_PARAMETERS: [&str; 5] = ["error", "error_description", "error_uri", "state", "iss"];
    let mut redirect = Url::parse(&request.redirect_uri).map_err(|e| format!("Invalid redirect URI: {e}"))?;
    let kept: Vec<(String, String)> = redirect
        .query_pairs()
        .filter(|(key, _)| !ERROR_RESPONSE_PARAMETERS.contains(&key.as_ref()))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let mut added = vec![("error", code)];
    if let Some(description) = description.filter(|d| !d.is_empty()) {
        added.push(("error_description", description));
    }
    if let Some(state) = request.state.as_deref().filter(|s| !s.is_empty()) {
        added.push(("state", state));
    }
    if let Some(issuer) = request.issuer.as_deref().filter(|i| !i.is_empty()) {
        added.push(("iss", issuer));
    }
    redirect
        .query_pairs_mut()
        .clear()
        .extend_pairs(&kept)
        .extend_pairs(added);
    Ok(redirect.to_string())
}

/// [Claude] Returns the PKCE code challenge of `verifier` with the method S256: the SHA-256 of it in base64url, without
/// [Claude] padding.
pub fn s256(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// [Claude] Returns where GitHub sign-in starts, with PKCE, and with no scope, so that GitHub shares only the public
/// [Claude] profile (id, login).
pub fn github_authorize_url(client_id: &str, public_url: &str, state: &str, verifier: &str) -> String {
    let mut github = Url::parse("https://github.com/login/oauth/authorize").expect("a valid URL");
    github
        .query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", &format!("{public_url}/callback"))
        .append_pair("state", state)
        .append_pair("code_challenge", &s256(verifier))
        .append_pair("code_challenge_method", "S256")
        .append_pair("allow_signup", "false");
    github.to_string()
}

/// [Claude] Returns the token from an Authorization header of the form `Bearer <token>` (`/^Bearer\s+(\S+)$/i`), or
/// [Claude] an empty string.
pub fn bearer_token(header: Option<&str>) -> &str {
    let Some(header) = header else { return "" };
    let Some(prefix) = header.get(..6).filter(|p| p.eq_ignore_ascii_case("bearer")) else {
        return "";
    };
    let rest = &header[prefix.len()..];
    let token = rest.trim_start();
    if token.len() == rest.len() || token.is_empty() || token.contains(char::is_whitespace) {
        return "";
    }
    token
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn allowlist_numeric_github_ids_only() {
        assert_eq!(parse_ids(Some(" 123, 456 789,abc,-5,0 ")), [123.0, 456.0, 789.0]);
        assert!(is_allowed(Some(&json!(123)), Some("123,456")));
        assert!(!is_allowed(Some(&json!(124)), Some("123,456")));
        // [Claude] Ids from tokens are numbers; a string never matches.
        assert!(!is_allowed(Some(&json!("123")), Some("123")));
        assert!(!is_allowed(Some(&json!(123)), Some("")));
        assert!(!is_allowed(Some(&json!(123)), None));
        assert!(!is_allowed(None, Some("123")));
    }

    #[test]
    fn redirect_hosts_claude_ai_and_claude_com_by_default_exact_host_match() {
        assert!(redirect_host_allowed("https://claude.ai/api/mcp/auth_callback", None));
        assert!(redirect_host_allowed(
            "https://claude.com/api/mcp/auth_callback",
            Some("")
        ));
        assert!(!redirect_host_allowed("https://evil.example/cb", None));
        assert!(!redirect_host_allowed("https://claude.ai.evil.example/cb", None));
        assert!(!redirect_host_allowed("http://localhost:8976/callback", None));
        assert!(redirect_host_allowed(
            "http://localhost:8976/callback",
            Some("claude.ai, localhost")
        ));
        assert!(!redirect_host_allowed("not a url", None));
    }

    #[test]
    fn pages_escape_what_the_client_chose() {
        let details = ConsentDetails {
            client_name: "<script>x</script>".into(),
            redirect_host: "claude.ai".into(),
            ..Default::default()
        };
        let html = consent_page(&details, "h\"1");
        assert!(!html.contains("<script>x"));
        assert!(html.contains("&#60;script&#62;"));
        assert!(html.contains("value=\"h&#34;1\""));
        assert!(html.contains("This app registered itself; its name is not verified."));
        assert!(refused_page("<b>", 42).contains("id 42"));
        assert!(!refused_page("<b>", 42).contains("<b>"));
    }

    #[test]
    fn the_error_redirect_replaces_the_error_parameters_and_keeps_the_others() {
        let request = RedirectTarget {
            redirect_uri: "https://claude.ai/cb?a=1&error=old&state=old".into(),
            state: Some("s 1".into()),
            issuer: Some("https://x.example".into()),
        };
        assert_eq!(
            authorization_error_redirect(&request, "access_denied", None).unwrap(),
            "https://claude.ai/cb?a=1&error=access_denied&state=s+1&iss=https%3A%2F%2Fx.example"
        );
        let bare = RedirectTarget {
            redirect_uri: "https://claude.ai/cb".into(),
            ..Default::default()
        };
        assert_eq!(
            authorization_error_redirect(&bare, "access_denied", Some("No.")).unwrap(),
            "https://claude.ai/cb?error=access_denied&error_description=No."
        );
    }

    #[test]
    fn pkce_s256_matches_rfc_7636() {
        assert_eq!(
            s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let url = github_authorize_url(
            "id",
            "https://x.example",
            "st",
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        );
        assert_eq!(
            url,
            "https://github.com/login/oauth/authorize?client_id=id&redirect_uri=https%3A%2F%2Fx.example%2Fcallback&state=st&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256&allow_signup=false"
        );
    }

    #[test]
    fn the_bearer_token_of_an_authorization_header() {
        assert_eq!(bearer_token(Some("Bearer abc")), "abc");
        assert_eq!(bearer_token(Some("bearer   abc")), "abc");
        assert_eq!(bearer_token(Some("Bearerabc")), "");
        assert_eq!(bearer_token(Some("Bearer a b")), "");
        assert_eq!(bearer_token(Some("Bearer ")), "");
        assert_eq!(bearer_token(Some("Basic abc")), "");
        assert_eq!(bearer_token(None), "");
    }
}
