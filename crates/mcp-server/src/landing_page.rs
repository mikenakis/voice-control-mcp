//! [Claude] The landing page at the root of the server, and its logo, which is also the favicon, as SVG and as ICO.

pub const LOGO: &str = include_str!("logo.svg");

/// [Claude] The logo as a Windows icon, for clients that look only for `/favicon.ico`.
pub const FAVICON_ICO: &[u8] = include_bytes!("favicon.ico");

pub const LANDING_PAGE: &str = concat!(
    r#"<!doctype html>
<html lang="en">
<head>
	<meta charset="utf-8">
	<meta name="viewport" content="width=device-width, initial-scale=1">
	<title>Voice Control MCP</title>
	<link rel="icon" type="image/svg+xml" href="/favicon.svg">
	<style>
		:root { color-scheme: light dark; }
		body { font-family: system-ui, sans-serif; min-height: 100vh; margin: 0; display: grid; place-items: center; }
		main { display: grid; grid-template-columns: auto auto; grid-template-rows: auto auto; column-gap: 1.25rem; align-items: center; padding: 1rem; }
		main > svg { grid-row: span 2; width: 6rem; height: 6rem; }
		h1 { margin: 0; font-size: 2rem; align-self: end; }
		p { margin: 0; font-size: 1.1rem; align-self: start; }
	</style>
</head>
<body>
<main>
	"#,
    include_str!("logo.svg"),
    r#"	<h1>Voice Control MCP</h1>
	<p>See <a href="https://blog.michael.gr/post/2026-12-09-voice-control-mcp/">Voice-controlled Claude Code (Voice Control MCP)</a></p>
</main>
</body>
</html>
"#
);
