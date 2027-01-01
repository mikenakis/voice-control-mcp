//! [Claude] Deploys the MCP server (crates/mcp-server) to Cloudflare, on the domain named by "domain" in the
//! [Claude] configuration of the owner (config.json in the state folder), which the daemon also reads.
//! [Claude] It builds the Rust crate to WebAssembly, runs wasm-bindgen on it, downloads the pinned OAuth library, and
//! [Claude] uploads the modules through the API of Cloudflare, with the bindings of the Worker; then it turns off the
//! [Claude] workers.dev address and serves the Worker on its domain.
//! [Claude] The whole configuration goes to the Worker too, as the variable VOICE_CONTROL_CONFIG, because the Worker
//! [Claude] names the owner and the machines in its texts.
//! [Claude] Usage: voice-control-mcp deploy [--script NAME] [--domain DOMAIN] [--dry-run]
//! [Claude]        voice-control-mcp deploy --secret NAME [--script NAME]   (the value comes from the standard input)

use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha512};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use voice_control_shared::Config;

/// [Claude] Is the name of the Worker on Cloudflare unless `--script` names another.
const DEFAULT_SCRIPT: &str = "voice-control-mcp";

const COMPATIBILITY_DATE: &str = "2026-10-01";

/// [Claude] The OAuth library is the only JavaScript dependency of the Worker; it is taken from the npm registry at
/// [Claude] this version only, and refused unless its tarball has this checksum (the `integrity` of the registry).
const OAUTH_VERSION: &str = "1.2.4";
const OAUTH_TARBALL: &str =
    "https://registry.npmjs.org/@cloudflare/workers-oauth-provider/-/workers-oauth-provider-1.2.4.tgz";
const OAUTH_INTEGRITY: &str =
    "sha512-ayo6Z8DBHdAxwDpplFU8BrEoxoSn6wNo+E7ypTENRHUOc8R89A8/+nZ+a8pMZjjXzF0JXfpYXhw/7qqG+DC18Q==";
const OAUTH_FILE_IN_TARBALL: &str = "package/dist/oauth-provider.js";

const API: &str = "https://api.cloudflare.com/client/v4";

/// [Claude] Represents what the command line asked for.
struct Options {
    script: String,
    domain: Option<String>,
    dry_run: bool,
    /// [Claude] The name of a secret of the Worker to set, instead of deploying.
    secret: Option<String>,
}

fn parse_options(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        script: DEFAULT_SCRIPT.to_string(),
        domain: None,
        dry_run: false,
        secret: None,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().cloned().ok_or_else(|| format!("{name} needs a value."));
        match arg.as_str() {
            "--script" => options.script = value("--script")?,
            "--domain" => options.domain = Some(value("--domain")?),
            "--dry-run" => options.dry_run = true,
            "--secret" => options.secret = Some(value("--secret")?),
            other => {
                return Err(format!(
                    "Unknown option {other}. Usage: voice-control-mcp deploy [--script NAME] [--domain DOMAIN] [--dry-run] [--secret NAME]"
                ));
            }
        }
    }
    Ok(options)
}

/// [Claude] Sets the secret `name` of the Worker `script` to the first line of the standard input, which is read
/// [Claude] rather than taken from the command line, because shells keep their command lines in their history.
fn set_secret(state: &Path, script: &str, name: &str) -> Result<(), String> {
    let mut value = String::new();
    std::io::stdin().read_line(&mut value).map_err(|e| e.to_string())?;
    let value = value.trim_end_matches(['\r', '\n']);
    if value.is_empty() {
        return Err(format!("No value for {name} came on the standard input."));
    }
    let cloudflare = Cloudflare::new(state)?;
    cloudflare.call(
        "PUT",
        &format!("/accounts/{}/workers/scripts/{script}/secrets", cloudflare.account),
        Some(Body::json(
            &json!({ "name": name, "text": value, "type": "secret_text" }),
        )),
    )?;
    println!("Set the secret {name} of the Worker {script}.");
    Ok(())
}

/// [Claude] Deploys the MCP server, as `voice-control-mcp deploy` asks with `args` (the arguments after `deploy`).
pub fn run(args: &[String]) -> Result<(), String> {
    let options = parse_options(args)?;
    let state = state_dir()?;
    if let Some(name) = &options.secret {
        return set_secret(&state, &options.script, name);
    }
    let config_file =
        std::env::var_os("VOICE_CONTROL_CONFIG_FILE").map_or_else(|| state.join("config.json"), PathBuf::from);
    let config_text = match std::fs::read_to_string(&config_file) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("Cannot read {}: {e}", config_file.display())),
    };
    let config = Config::parse(config_text.as_deref(), &config_file.display().to_string())?;
    let Some(domain) = options.domain.clone().or_else(|| config.domain.clone()) else {
        return Err(format!(
            "There is no domain to deploy to: put it, such as \"domain\": \"voice-control-mcp.example.com\", in {}.",
            config_file.display()
        ));
    };

    let root = repo_root()?;
    let oauth = oauth_library(&crate::paths::cache_dir())?;
    let bundle = build(&root)?;
    let mut modules = bundle.modules;
    modules.push(Module::javascript("oauth-provider.js", oauth));
    let size: usize = modules.iter().map(|m| m.bytes.len()).sum();

    if options.dry_run {
        let metadata = metadata(&domain, &config, "<the id of the namespace OAUTH_KV>");
        println!(
            "Built the Worker in {}: {} modules, {} KiB:",
            bundle.dir.display(),
            modules.len(),
            size / 1024
        );
        for module in &modules {
            println!("  {} ({} bytes)", module.name, module.bytes.len());
        }
        println!(
            "Metadata of the upload:\n{}",
            serde_json::to_string_pretty(&metadata).unwrap_or_default()
        );
        println!("Dry run: nothing was uploaded.");
        return Ok(());
    }

    let cloudflare = Cloudflare::new(&state)?;
    let script = &options.script;
    let settings = cloudflare.script_settings(script)?;
    let is_new = settings.is_none();
    let kv = match settings
        .as_ref()
        .and_then(|s| binding_value(s, "OAUTH_KV", "namespace_id"))
    {
        Some(id) => id,
        None => cloudflare.kv_namespace(&format!("{script}-OAUTH_KV"))?,
    };
    let metadata = metadata(&domain, &config, &kv);
    let body = multipart(&metadata, &modules);
    cloudflare.call(
        "PUT",
        &format!("/accounts/{}/workers/scripts/{script}", cloudflare.account),
        Some(Body {
            content_type: body.content_type,
            bytes: body.bytes,
        }),
    )?;
    cloudflare.call(
        "POST",
        &format!("/accounts/{}/workers/scripts/{script}/subdomain", cloudflare.account),
        Some(Body::json(&json!({ "enabled": false, "previews_enabled": false }))),
    )?;
    let zone = cloudflare.zone_of(&domain)?;
    cloudflare.call(
        "PUT",
        &format!("/accounts/{}/workers/domains", cloudflare.account),
        Some(Body::json(&json!({
            "hostname": domain,
            "service": script,
            "zone_id": zone.id,
            "zone_name": zone.name,
            "environment": "production",
        }))),
    )?;
    println!(
        "Deployed the Worker {script} ({} modules, {} KiB{}) to https://{domain}.",
        modules.len(),
        size / 1024,
        if is_new {
            ", new, with the Durable Object class Relay"
        } else {
            ""
        }
    );
    Ok(())
}

/// [Claude] Returns the state folder: VOICE_CONTROL_STATE_DIR, else ~/.voice-control-mcp.
fn state_dir() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("VOICE_CONTROL_STATE_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or("There is no home folder.")?;
    Ok(PathBuf::from(home).join(".voice-control-mcp"))
}

/// [Claude] Returns the root of the repository, which holds the source of the MCP server.
/// [Claude] The deploy tool builds the MCP server from source, so it needs a clone: the clone it was built in, else the
/// [Claude] clone that holds the current folder, else the clone that holds the program.
fn repo_root() -> Result<PathBuf, String> {
    let is_root = |dir: &Path| dir.join("crates").join("mcp-server").join("Cargo.toml").is_file();
    let built_in = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    if is_root(&built_in) {
        return built_in.canonicalize().map_err(|e| e.to_string());
    }
    let places = [std::env::current_dir().ok(), std::env::current_exe().ok()];
    places
        .iter()
        .flatten()
        .find_map(|place| place.ancestors().find(|dir| is_root(dir)).map(Path::to_path_buf))
        .ok_or_else(|| {
            "The deploy tool needs a clone of the repository of Voice Control MCP, and it cannot find one.".to_string()
        })
}

/// [Claude] Represents one module of the Worker, as it is uploaded.
struct Module {
    name: String,
    content_type: &'static str,
    bytes: Vec<u8>,
}

impl Module {
    fn javascript(name: &str, bytes: Vec<u8>) -> Module {
        Module {
            name: name.to_string(),
            content_type: "application/javascript+module",
            bytes,
        }
    }
}

/// [Claude] Returns the file of the OAuth library, from its tarball in the folder `cache` or from the npm registry,
/// [Claude] after checking the checksum of the tarball.
fn oauth_library(cache: &Path) -> Result<Vec<u8>, String> {
    let tarball_file = cache.join(format!("workers-oauth-provider-{OAUTH_VERSION}.tgz"));
    let tarball = match std::fs::read(&tarball_file) {
        Ok(bytes) if integrity(&bytes) == OAUTH_INTEGRITY => bytes,
        _ => {
            println!("Downloading @cloudflare/workers-oauth-provider {OAUTH_VERSION}.");
            let mut response = agent()
                .get(OAUTH_TARBALL)
                .call()
                .map_err(|e| format!("Cannot download {OAUTH_TARBALL}: {e}"))?;
            let bytes = response
                .body_mut()
                .with_config()
                .limit(64 << 20)
                .read_to_vec()
                .map_err(|e| format!("Cannot download {OAUTH_TARBALL}: {e}"))?;
            let got = integrity(&bytes);
            if got != OAUTH_INTEGRITY {
                return Err(format!(
                    "The tarball of @cloudflare/workers-oauth-provider {OAUTH_VERSION} has the checksum {got} instead of {OAUTH_INTEGRITY}: refusing to deploy it."
                ));
            }
            std::fs::create_dir_all(cache).map_err(|e| format!("Cannot create {}: {e}", cache.display()))?;
            std::fs::write(&tarball_file, &bytes)
                .map_err(|e| format!("Cannot write {}: {e}", tarball_file.display()))?;
            bytes
        }
    };
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball.as_slice()));
    for entry in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        if entry.path().map_err(|e| e.to_string())?.to_str() == Some(OAUTH_FILE_IN_TARBALL) {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            return Ok(bytes);
        }
    }
    Err(format!(
        "The tarball of the OAuth library has no {OAUTH_FILE_IN_TARBALL}."
    ))
}

/// [Claude] Returns the checksum of `bytes` the way the npm registry writes it in `integrity`.
fn integrity(bytes: &[u8]) -> String {
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    )
}

/// [Claude] Represents the output of the build: the folder that wasm-bindgen wrote, and the modules to upload, the
/// [Claude] main module first.
struct Bundle {
    dir: PathBuf,
    modules: Vec<Module>,
}

/// [Claude] Builds the MCP server to WebAssembly, runs wasm-bindgen on it, and returns its modules with entry.js.
fn build(root: &Path) -> Result<Bundle, String> {
    let cargo = std::env::var_os("CARGO").map_or_else(|| tool("cargo"), PathBuf::from);
    println!("Building the MCP server.");
    run_tool(Command::new(&cargo).current_dir(root).args([
        "build",
        "--release",
        "--target",
        "wasm32-unknown-unknown",
        "-p",
        "voice-control-mcp-server",
    ]))?;
    let wasm_bindgen = wasm_bindgen(root, &cargo)?;
    let target = root.join("target");
    let out = target.join("mcp-server");
    if out.exists() {
        std::fs::remove_dir_all(&out).map_err(|e| format!("Cannot empty {}: {e}", out.display()))?;
    }
    let wasm = target
        .join("wasm32-unknown-unknown")
        .join("release")
        .join("voice_control_mcp_server.wasm");
    run_tool(Command::new(wasm_bindgen).arg(&wasm).arg("--out-dir").arg(&out).args([
        "--target",
        "bundler",
        "--out-name",
        "index",
        "--no-typescript",
    ]))?;
    let read = |file: &Path| std::fs::read(file).map_err(|e| format!("Cannot read {}: {e}", file.display()));
    let mut modules = vec![
        Module::javascript(
            "entry.js",
            read(&root.join("crates").join("mcp-server").join("entry.js"))?,
        ),
        Module::javascript("index_bg.js", read(&out.join("index_bg.js"))?),
        Module {
            name: "index_bg.wasm".into(),
            content_type: "application/wasm",
            bytes: read(&out.join("index_bg.wasm"))?,
        },
    ];
    // [Claude] Add the snippets, the JavaScript that Rust crates inline with `#[wasm_bindgen(inline_js)]`, which
    // [Claude] index_bg.js and the WebAssembly module import by their paths under snippets/.
    let mut snippets = Vec::new();
    let mut folders = vec![out.join("snippets")];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path.strip_prefix(&out).expect("a file under the output folder");
                let name = name
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                modules.push(Module::javascript(&name, read(&path)?));
                snippets.push(name);
            }
        }
    }
    snippets.sort();
    modules.push(Module::javascript(
        "wasm-imports.js",
        wasm_imports(&snippets).into_bytes(),
    ));
    Ok(Bundle { dir: out, modules })
}

/// [Claude] Returns the module wasm-imports.js, whose default export is the imports object that entry.js instantiates
/// [Claude] the WebAssembly module with: index_bg.js and every snippet, under the module names that the WebAssembly
/// [Claude] module imports them by.
/// [Claude] The names of the snippets carry hashes that wasm-bindgen chooses, so this module is generated at each build,
/// [Claude] while entry.js stays a fixed file.
fn wasm_imports(snippets: &[String]) -> String {
    let mut text = String::from(
        "// Generated by `voice-control-mcp deploy`: the imports of the WebAssembly module, for entry.js.\n\
         import * as bindings from \"./index_bg.js\";\n",
    );
    for (i, snippet) in snippets.iter().enumerate() {
        text.push_str(&format!("import * as snippet{i} from \"./{snippet}\";\n"));
    }
    text.push_str("export default {\n  \"./index_bg.js\": bindings,\n");
    for (i, snippet) in snippets.iter().enumerate() {
        text.push_str(&format!("  \"./{snippet}\": snippet{i},\n"));
    }
    text.push_str("};\n");
    text
}

/// [Claude] Returns the program `name` from ~/.cargo/bin when it is there, else the bare name, for a search of PATH.
fn tool(name: &str) -> PathBuf {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(|h| PathBuf::from(h).join(".cargo"))
    });
    match home.map(|h| h.join("bin").join(&exe)) {
        Some(path) if path.is_file() => path,
        _ => PathBuf::from(exe),
    }
}

fn run_tool(command: &mut Command) -> Result<(), String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let status = command.status().map_err(|e| format!("Cannot run {program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} failed ({status})."))
    }
}

/// [Claude] Returns wasm-bindgen, installing it with cargo first when it is missing or of another version than the
/// [Claude] crate wasm-bindgen in Cargo.lock, because the two must match exactly.
fn wasm_bindgen(root: &Path, cargo: &Path) -> Result<PathBuf, String> {
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).map_err(|e| format!("Cannot read Cargo.lock: {e}"))?;
    let version = locked_version(&lock, "wasm-bindgen").ok_or("Cargo.lock has no wasm-bindgen.")?;
    let program = tool("wasm-bindgen");
    let installed = Command::new(&program)
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    if installed.as_deref().map(str::trim) != Some(&format!("wasm-bindgen {version}")) {
        println!("Installing wasm-bindgen-cli {version}.");
        run_tool(Command::new(cargo).args(["install", "wasm-bindgen-cli", "--locked", "--version", &version]))?;
    }
    Ok(tool("wasm-bindgen"))
}

/// [Claude] Returns the version of the package `name` in the text of a Cargo.lock.
fn locked_version(lock: &str, name: &str) -> Option<String> {
    let mut lines = lock.lines();
    while let Some(line) = lines.next() {
        if line == format!("name = \"{name}\"") {
            let version = lines.next()?.strip_prefix("version = \"")?.strip_suffix('"')?;
            return Some(version.to_string());
        }
    }
    None
}

/// [Claude] Returns the metadata of the upload: the main module, the bindings, and the Durable Object class Relay.
/// [Claude] The class is declared in `exports` rather than in `migrations`, because Cloudflare reconciles `exports`
/// [Claude] against the deployed Worker on each upload and so needs no list of the steps applied before.
/// [Claude] The secrets (AGENT_TOKEN, GITHUB_CLIENT_ID, GITHUB_CLIENT_SECRET, ALLOWED_GITHUB_IDS) are set apart from the
/// [Claude] upload, so `keep_bindings` keeps them.
fn metadata(domain: &str, config: &Config, kv_namespace: &str) -> Value {
    json!({
        "main_module": "entry.js",
        "compatibility_date": COMPATIBILITY_DATE,
        // CIMD client lookups must not reach private addresses (SSRF protection, workers-oauth-provider).
        "compatibility_flags": ["global_fetch_strictly_public"],
        "bindings": [
            { "type": "durable_object_namespace", "name": "RELAY", "class_name": "Relay" },
            // OAuth grants, tokens and clients (hashed / encrypted by workers-oauth-provider).
            { "type": "kv_namespace", "name": "OAUTH_KV", "namespace_id": kv_namespace },
            { "type": "plain_text", "name": "PUBLIC_URL", "text": format!("https://{domain}") },
            { "type": "plain_text", "name": "VOICE_CONTROL_CONFIG", "text": config.to_json() },
        ],
        "exports": { "Relay": { "type": "durable-object", "storage": "sqlite" } },
        "keep_bindings": ["secret_text"],
        "observability": { "enabled": true },
    })
}

/// [Claude] Returns the id of the one account in `accounts`, the reply of `GET /accounts`.
/// [Claude] A token that reaches several accounts is refused, because the deploy tool can't tell which one to use.
fn account_of(accounts: &Value) -> Result<String, String> {
    match accounts.as_array().map(Vec::as_slice) {
        Some([account]) => account["id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "Cloudflare returned an account without an id.".to_string()),
        Some([]) | None => {
            Err("The Cloudflare API token reaches no account; give it access to the account of the domain.".into())
        }
        Some(_) => {
            Err("The Cloudflare API token reaches more than one account; limit it to the account of the domain.".into())
        }
    }
}

/// [Claude] Represents the body of a request, with its content type.
struct Body {
    content_type: String,
    bytes: Vec<u8>,
}

impl Body {
    fn json(value: &Value) -> Body {
        Body {
            content_type: "application/json".into(),
            bytes: value.to_string().into_bytes(),
        }
    }
}

/// [Claude] Returns the multipart/form-data body of an upload: the metadata, then one part per module, named by its
/// [Claude] path.
/// [Claude] ureq is built without its multipart feature, so the body is put together here.
fn multipart(metadata: &Value, modules: &[Module]) -> Body {
    let boundary = format!("voice-control-mcp-{}", uuid::Uuid::new_v4().simple());
    let mut bytes = Vec::new();
    let mut part = |name: &str, content_type: &str, content: &[u8]| {
        let header = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{name}\"\r\nContent-Type: {content_type}\r\n\r\n"
        );
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(content);
        bytes.extend_from_slice(b"\r\n");
    };
    part("metadata", "application/json", metadata.to_string().as_bytes());
    for module in modules {
        part(&module.name, module.content_type, &module.bytes);
    }
    bytes.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Body {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        bytes,
    }
}

/// [Claude] Returns the field `field` of the binding named `name` in the settings of a Worker.
fn binding_value(settings: &Value, name: &str, field: &str) -> Option<String> {
    let bindings = settings.get("bindings")?.as_array()?;
    let binding = bindings
        .iter()
        .find(|b| b.get("name").and_then(Value::as_str) == Some(name))?;
    binding.get(field)?.as_str().map(str::to_string)
}

/// [Claude] Returns an HTTP client that keeps the body of an error response readable, because the API of Cloudflare
/// [Claude] explains its errors there, and that waits up to 5 minutes, because an upload can be slow.
fn agent() -> ureq::Agent {
    crate::http::install_crypto();
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(300)))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

/// [Claude] Represents a zone of the account, which the domain of the Worker is in.
struct Zone {
    id: String,
    name: String,
}

/// [Claude] Represents the API of Cloudflare, with the token and the account of the owner.
struct Cloudflare {
    agent: ureq::Agent,
    token: String,
    account: String,
}

impl Cloudflare {
    /// [Claude] Returns the API with the token from the setting CLOUDFLARE_API_TOKEN (the environment, else the settings
    /// [Claude] file of `state`), and the account that the token reaches.
    fn new(state: &Path) -> Result<Cloudflare, String> {
        let name = crate::settings::CLOUDFLARE_API_TOKEN;
        let token = crate::settings::get(state, name)?.ok_or_else(|| {
            format!(
                "{name} is not set: set it in the environment or in {}.",
                crate::settings::file(state).display()
            )
        })?;
        let mut cloudflare = Cloudflare {
            agent: agent(),
            token,
            account: String::new(),
        };
        cloudflare.account = account_of(&cloudflare.call("GET", "/accounts", None)?)?;
        Ok(cloudflare)
    }

    /// [Claude] Calls the API and returns the HTTP status and the JSON reply.
    fn request(&self, method: &str, path: &str, body: Option<Body>) -> Result<(u16, Value), String> {
        let url = format!("{API}{path}");
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(&url)
            .header("Authorization", format!("Bearer {}", self.token));
        let request = match &body {
            Some(body) => request.header("Content-Type", &body.content_type),
            None => request,
        };
        let request = request
            .body(body.map(|b| b.bytes).unwrap_or_default())
            .map_err(|e| e.to_string())?;
        let mut response = self
            .agent
            .run(request)
            .map_err(|e| format!("{method} {url} failed: {e}"))?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("{method} {url} failed: {e}"))?;
        let reply = serde_json::from_str(&text)
            .unwrap_or_else(|_| json!({ "success": false, "errors": [{ "message": text }] }));
        Ok((status, reply))
    }

    /// [Claude] Calls the API and returns the `result` of a successful reply, or the errors it gave.
    fn call(&self, method: &str, path: &str, body: Option<Body>) -> Result<Value, String> {
        let (status, reply) = self.request(method, path, body)?;
        if reply.get("success") == Some(&Value::Bool(true)) {
            return Ok(reply.get("result").cloned().unwrap_or(Value::Null));
        }
        Err(format!("{method} {path} failed with {status}: {}", errors_of(&reply)))
    }

    /// [Claude] Returns the settings of the Worker `script`, bindings included, or nothing when there is no such Worker.
    fn script_settings(&self, script: &str) -> Result<Option<Value>, String> {
        let path = format!("/accounts/{}/workers/scripts/{script}/settings", self.account);
        let (status, reply) = self.request("GET", &path, None)?;
        match (status, reply.get("success")) {
            (_, Some(Value::Bool(true))) => Ok(reply.get("result").cloned()),
            (404, _) => Ok(None),
            _ => Err(format!("GET {path} failed with {status}: {}", errors_of(&reply))),
        }
    }

    /// [Claude] Returns the id of the KV namespace titled `title`, creating the namespace when there is none.
    fn kv_namespace(&self, title: &str) -> Result<String, String> {
        let path = format!("/accounts/{}/storage/kv/namespaces", self.account);
        for page in 1.. {
            let namespaces = self.call("GET", &format!("{path}?per_page=100&page={page}"), None)?;
            let namespaces = namespaces.as_array().cloned().unwrap_or_default();
            if let Some(found) = namespaces
                .iter()
                .find(|n| n.get("title").and_then(Value::as_str) == Some(title))
            {
                return found
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or("A namespace has no id.".into());
            }
            if namespaces.len() < 100 {
                break;
            }
        }
        println!("Creating the KV namespace {title}.");
        let created = self.call("POST", &path, Some(Body::json(&json!({ "title": title }))))?;
        created
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or("The new namespace has no id.".into())
    }

    /// [Claude] Returns the zone of the account that `domain` is in: the one with the longest name that is the domain
    /// [Claude] or ends it.
    fn zone_of(&self, domain: &str) -> Result<Zone, String> {
        let mut best: Option<Zone> = None;
        for page in 1.. {
            let zones = self.call(
                "GET",
                &format!("/zones?account.id={}&per_page=50&page={page}", self.account),
                None,
            )?;
            let zones = zones.as_array().cloned().unwrap_or_default();
            for zone in &zones {
                let (Some(id), Some(name)) = (
                    zone.get("id").and_then(Value::as_str),
                    zone.get("name").and_then(Value::as_str),
                ) else {
                    continue;
                };
                let contains = domain == name || domain.ends_with(&format!(".{name}"));
                if contains && best.as_ref().is_none_or(|b| name.len() > b.name.len()) {
                    best = Some(Zone {
                        id: id.to_string(),
                        name: name.to_string(),
                    });
                }
            }
            if zones.len() < 50 {
                break;
            }
        }
        best.ok_or_else(|| format!("No zone of the Cloudflare account holds {domain}."))
    }
}

/// [Claude] Returns the error messages of a reply of the API, on one line.
fn errors_of(reply: &Value) -> String {
    let errors = reply
        .get("errors")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let messages: Vec<String> = errors
        .iter()
        .map(|e| match (e.get("code"), e.get("message").and_then(Value::as_str)) {
            (Some(code), Some(message)) => format!("{message} ({code})"),
            (_, Some(message)) => message.to_string(),
            _ => e.to_string(),
        })
        .collect();
    if messages.is_empty() {
        reply.to_string()
    } else {
        messages.join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_is_written_as_npm_writes_it() {
        assert_eq!(
            integrity(b""),
            "sha512-z4PhNX7vuL3xVChQ1m2AB9Yg5AULVxXcg/SpIdNs6c5H0NE8XYXysP+DGNKHfuwvY7kxvUdBeoGlODJ6+SfaPg=="
        );
    }

    #[test]
    fn the_version_of_a_locked_package() {
        let lock =
            "[[package]]\nname = \"wasm-bindgen\"\nversion = \"0.2.130\"\n\n[[package]]\nname = \"wasm-bindgen-cli\"\n";
        assert_eq!(locked_version(lock, "wasm-bindgen").as_deref(), Some("0.2.130"));
        assert_eq!(locked_version(lock, "serde"), None);
    }

    #[test]
    fn the_account_is_the_only_one_that_the_token_reaches() {
        assert_eq!(
            account_of(&json!([{ "id": "abc", "name": "Alex" }])).as_deref(),
            Ok("abc")
        );
        assert!(account_of(&json!([])).unwrap_err().contains("no account"));
        assert!(
            account_of(&json!([{ "id": "a" }, { "id": "b" }]))
                .unwrap_err()
                .contains("more than one")
        );
    }

    #[test]
    fn the_relay_is_declared_in_the_exports() {
        let metadata = metadata("x.example", &Config::default(), "kv");
        assert_eq!(
            metadata["exports"],
            json!({ "Relay": { "type": "durable-object", "storage": "sqlite" } })
        );
        assert!(metadata.get("migrations").is_none());
        assert_eq!(metadata["bindings"][2]["text"], "https://x.example");
    }

    #[test]
    fn the_multipart_body_names_each_part_by_its_path() {
        let modules = [Module::javascript("snippets/a/inline0.js", b"export {}".to_vec())];
        let body = multipart(&json!({}), &modules);
        let boundary = body
            .content_type
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        let text = String::from_utf8(body.bytes).unwrap();
        assert!(text.starts_with(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"metadata\""
        )));
        assert!(text.contains(
            "name=\"snippets/a/inline0.js\"; filename=\"snippets/a/inline0.js\"\r\nContent-Type: application/javascript+module\r\n\r\nexport {}\r\n"
        ));
        assert!(text.ends_with(&format!("--{boundary}--\r\n")));
    }

    #[test]
    fn the_imports_of_the_webassembly_module_name_every_snippet() {
        assert_eq!(
            wasm_imports(&["snippets/a-1/inline0.js".to_string()]),
            "// Generated by `voice-control-mcp deploy`: the imports of the WebAssembly module, for entry.js.\n\
             import * as bindings from \"./index_bg.js\";\n\
             import * as snippet0 from \"./snippets/a-1/inline0.js\";\n\
             export default {\n  \"./index_bg.js\": bindings,\n  \"./snippets/a-1/inline0.js\": snippet0,\n};\n"
        );
    }

    #[test]
    fn options() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let o = parse_options(&args(&["--script", "t", "--domain", "t.example", "--dry-run"])).unwrap();
        assert_eq!(
            (o.script.as_str(), o.domain.as_deref(), o.dry_run),
            ("t", Some("t.example"), true)
        );
        assert_eq!(parse_options(&[]).unwrap().script, "voice-control-mcp");
        assert!(parse_options(&args(&["--script"])).is_err());
        assert!(parse_options(&args(&["--bogus"])).is_err());
    }
}
