//! The Voice Control MCP daemon: owns the jobs and serves a small JSON API on a Unix socket (owner-only).
//! [Claude] On Windows the socket is a named pipe.
//! [Claude] The command-line tool, the hooks of the jobs and voice-control-progress use it; voice Claude reaches the
//! [Claude] jobs through the link to the MCP server (server_link.rs).
//!
//!   GET  /jobs                      list           POST /jobs {message, folder?, outsideHome?}  start
//!   GET  /jobs/:id                  one job        POST /jobs/:id/messages {message}            continue
//!   POST /answer {decision, job?}   yes or no      POST /jobs/:id/stop                          interrupt
//!   POST /permission/:id            a job's PermissionRequest hook; the response waits for the answer
//!   POST /jobs/:id/progress {note}  [Claude] a progress note from a running job (voice-control-progress)
//!   POST /restart                   [Claude] restart once no job is busy

use crate::errors::{Result, VoiceControlError};
use crate::identity::identity;
use crate::ipc::{self, Caller, Reply, Request};
use crate::jobs::{JobRunner, RunnerOptions};
use crate::log_file::Log;
use crate::notify::Notifier;
use crate::server_link::{RunTool, ServerLink, ServerLinkOptions};
use crate::session::{HookCommand, PermissionRules, SessionFactory, shell_quote};
use crate::store::Store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use voice_control_shared::protocol::{RESTART_CLOSE_CODE, decode_uri_component, tool_wait_seconds};

/// [Claude] How long a requested restart waits, once no job is busy, before the daemon exits.
pub const RESTART_DELAY_MS: u64 = 3000;
/// [Claude] The exit code of the daemon when it ends for a restart.
/// [Claude] systemd starts the daemon again after any exit; on Windows the program starts itself again for this code,
/// [Claude] and then updates the code of Voice Control MCP.
pub const RESTART_EXIT_CODE: i32 = 75;

/// [Claude] The environment variable that holds the command which prints the agent token.
pub const AGENT_TOKEN_COMMAND_VARIABLE: &str = "VOICE_CONTROL_AGENT_TOKEN_COMMAND";

/// [Claude] How long the daemon waits for the agent token command before it kills the command and fails.
/// [Claude] On Windows the command is a program that may compile before it asks the password manager.
pub const AGENT_TOKEN_COMMAND_TIMEOUT: Duration = Duration::from_secs(180);

/// [Claude] Returns the secret the daemon shows the MCP server (AGENT_TOKEN there), which is the same on every machine,
/// [Claude] by running the command in `AGENT_TOKEN_COMMAND_VARIABLE`.
/// [Claude] The token lives in the password manager, and the command fetches it from there (the token command on Linux,
/// [Claude] a similar command on Windows), so that no copy of it is kept in a file.
pub fn agent_token() -> Result<String> {
    let command = std::env::var(AGENT_TOKEN_COMMAND_VARIABLE).unwrap_or_default();
    if command.trim().is_empty() {
        return Err(VoiceControlError::new(format!(
            "{AGENT_TOKEN_COMMAND_VARIABLE} is not set: set it to a command that prints the agent token from the password manager."
        )));
    }
    agent_token_from_command(&command, AGENT_TOKEN_COMMAND_TIMEOUT)
}

/// [Claude] Runs `command` through the shell of the system and returns what it prints, which must be an agent token.
/// [Claude] A command that runs longer than `timeout` is killed, with everything it started, and the call fails.
pub fn agent_token_from_command(command: &str, timeout: Duration) -> Result<String> {
    #[cfg(windows)]
    let mut process = {
        use std::os::windows::process::CommandExt;
        // [Claude] Pass the command to cmd as it is written, because the quoting of Rust for one argument is not the
        // [Claude] quoting that cmd expects.
        let mut process = std::process::Command::new("cmd");
        process.arg("/c").raw_arg(command);
        // [Claude] Start cmd without a console window.
        // [Claude] The daemon runs detached from any console, so cmd would otherwise open a console window of its own,
        // [Claude] which stays on the screen for as long as the command runs.
        process.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        process
    };
    #[cfg(not(windows))]
    let mut process = {
        use std::os::unix::process::CommandExt;
        let mut process = std::process::Command::new("sh");
        process.args(["-c", command]);
        // [Claude] Start the command in a process group of its own, so that a timeout can kill everything it started.
        process.process_group(0);
        process
    };
    let mut child = process
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| VoiceControlError::new(format!("The agent token command can't be started ({command}): {e}")))?;
    let stdout_reader = read_all_in_background(child.stdout.take().expect("stdout is piped"));
    let stderr_reader = read_all_in_background(child.stderr.take().expect("stderr is piped"));
    let pid = child.id();
    let (status_tx, status_rx) = channel();
    std::thread::spawn(move || {
        let _ = status_tx.send(child.wait());
    });
    let status = match status_rx.recv_timeout(timeout) {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => return Err(VoiceControlError::new(format!("The agent token command can't be waited for ({command}): {e}"))),
        Err(_) => {
            // [Claude] Kill the whole tree, because killing only the shell would leave the programs it started running,
            // [Claude] still holding the output pipes open.
            kill_process_tree(pid);
            return Err(VoiceControlError::new(format!(
                "The agent token command ({command}) did not finish within {} seconds, so it was killed.",
                timeout.as_secs()
            )));
        }
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    if !status.success() {
        return Err(VoiceControlError::new(format!(
            "The agent token command failed ({command}, {status}): {}",
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    let token = String::from_utf8_lossy(&stdout).trim().to_string();
    // [Claude] Check the form of the token without showing it, because the message goes to the log.
    if token.chars().count() < 20 || token.chars().any(char::is_whitespace) {
        return Err(VoiceControlError::new(format!(
            "The agent token command ({command}) printed no agent token: an agent token is a single word of at least 20 characters."
        )));
    }
    Ok(token)
}

/// [Claude] Reads `stream` to its end on a thread of its own, so that a full pipe never blocks the process that writes.
fn read_all_in_background(mut stream: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stream.read_to_end(&mut bytes);
        bytes
    })
}

/// [Claude] Kills the process `pid` and every process it started.
fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    let mut killer = {
        use std::os::windows::process::CommandExt;
        let mut killer = std::process::Command::new("taskkill");
        killer.args(["/T", "/F", "/PID", &pid.to_string()]);
        killer.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        killer
    };
    #[cfg(not(windows))]
    let mut killer = {
        // [Claude] Kill the process group, which agent_token_from_command made with the same id as the process.
        let mut killer = std::process::Command::new("kill");
        killer.args(["-KILL", "--", &format!("-{pid}")]);
        killer
    };
    let _ = killer.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
}

/// [Claude] Returns the command of the PermissionRequest hook of a job.
/// [Claude] On Linux it is a shell command whose exec makes the hook itself the process that Claude Code cancels; on
/// [Claude] Windows the hook is that process already, because it runs in exec form, without a shell.
pub fn permission_hook_command(exe: &Path, socket: &str, job_id: &str, windows: bool) -> HookCommand {
    let exe = exe.to_string_lossy().into_owned();
    if windows {
        return HookCommand::Exec { command: exe, args: vec!["permission-hook".into(), socket.into(), job_id.into()] };
    }
    HookCommand::Shell(format!("exec {} permission-hook {} {}", shell_quote(&exe), shell_quote(socket), shell_quote(job_id)))
}

/// The job permission rules (build step 6). A missing or broken file stops jobs from starting.
/// [Claude] The allow rules of the file are followed by `extra_allow`, the allow rules of the configuration of the
/// [Claude] owner.
pub fn load_permissions(file: &Path, extra_allow: &[String]) -> Result<PermissionRules> {
    let fail = |why: String| VoiceControlError::with_status(why, 500);
    let raw: Value = std::fs::read_to_string(file)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
        .map_err(|e| fail(format!("The job permission rules in {} can't be read ({e}), so no job starts until they're fixed.", file.display())))?;
    let list = |k: &str| -> Result<Vec<String>> {
        let rules = raw.get(k).and_then(Value::as_array).filter(|a| a.iter().all(|x| x.as_str().is_some_and(|s| !s.trim().is_empty())));
        match rules {
            Some(rules) => Ok(rules.iter().map(|r| r.as_str().expect("checked above").to_string()).collect()),
            None => Err(fail(format!(
                "The job permission rules in {} need \"{k}\" as a list of rules, so no job starts until that's fixed.",
                file.display()
            ))),
        }
    };
    let mut allow = list("allow")?;
    let (deny, ask) = (list("deny")?, list("ask")?);
    for rule in extra_allow {
        if !allow.contains(rule) {
            allow.push(rule.clone());
        }
    }
    Ok(PermissionRules { allow, ask, deny })
}

pub struct DaemonOptions {
    pub state_dir: PathBuf,
    pub socket: String,
    pub home: PathBuf,
    /// [Claude] The program that the hooks of the jobs run (voice-control-mcp itself).
    pub exe: PathBuf,
    pub factory: SessionFactory,
    pub log: Log,
    pub server_url: Option<String>,
    pub warm: bool,
    pub claude_version: Box<dyn Fn() -> Option<String> + Send + Sync>,
    pub permissions: Box<dyn Fn() -> Result<PermissionRules> + Send>,
    pub notify: Option<Notifier>,
    /// [Claude] Ends the daemon for a restart (systemd starts it again); called by POST /restart once no job is busy.
    pub exit: Arc<dyn Fn(i32) + Send + Sync>,
}

pub struct Daemon {
    pub runner: Arc<Mutex<JobRunner>>,
    pub link: Option<ServerLink>,
    socket: String,
}

impl Daemon {
    /// [Claude] Ends the daemon; `restarting` tells the MCP server to hold the calls for this machine until it is back.
    pub fn close(&self, restarting: bool) {
        if let Some(link) = &self.link {
            if restarting { link.stop(RESTART_CLOSE_CODE, "restarting") } else { link.stop(1000, "stopping") }
        }
        self.runner.lock().unwrap().shutdown();
        if !cfg!(windows) {
            let _ = std::fs::remove_file(&self.socket);
        }
    }
}

pub fn start_daemon(o: DaemonOptions) -> Result<Daemon> {
    let log = o.log.clone();
    let io = |e: std::io::Error| VoiceControlError::new(e.to_string());
    crate::files::create_private_dir(&o.state_dir).map_err(io)?;
    if ipc::in_use(&o.socket) {
        return Err(VoiceControlError::new(format!("A Voice Control MCP daemon is already running ({}).", o.socket)));
    }
    if !cfg!(windows) {
        if o.socket.len() > 107 {
            return Err(VoiceControlError::new(format!(
                "The socket path is too long for Linux (over 107 bytes): {}. Set VOICE_CONTROL_STATE_DIR to a shorter folder.",
                o.socket
            )));
        }
        // [Claude] Remove a socket left behind by a crash; a named pipe goes away with the process that made it.
        let _ = std::fs::remove_file(&o.socket);
    }
    // [Claude] Get the agent token and the socket before anything starts, because a start that fails must leave nothing
    // [Claude] running, so that it can be tried again in the same process (as the program does on Windows).
    let token = match &o.server_url {
        Some(_) => Some(agent_token()?),
        None => None,
    };
    let listener = ipc::listen(&o.socket).map_err(io)?;

    let (events_tx, events_rx) = channel();
    let me = identity();
    let mut options = RunnerOptions::new(Store::new(o.state_dir.join("jobs.json"), &me.job_prefix), o.factory, o.home.clone(), &o.state_dir, events_tx);
    options.notify = o.notify.clone();
    // Safeguards (build step 6): read at each job start, so an edit applies to the next job.
    options.permissions = Some(o.permissions);
    // A warm session for the next home-folder job (VOICE_CONTROL_WARM=0 turns it off).
    options.warm = o.warm;
    // exec: when Claude Code cancels the hook, the signal reaches the hook itself, not just a shell around it.
    let (exe, socket) = (o.exe.clone(), o.socket.clone());
    options.permission_hook = Box::new(move |id| permission_hook_command(&exe, &socket, id, cfg!(windows)));
    let runner = Arc::new(Mutex::new(JobRunner::new(options)));
    ipc::serve(listener, handler(runner.clone(), log.clone(), o.exit.clone()), log.clone());

    // [Claude] Hand what the sessions report to the runner, one report at a time.
    let dispatched = runner.clone();
    std::thread::spawn(move || {
        for (serial, event) in events_rx {
            dispatched.lock().unwrap().on_session_event(serial, event);
        }
    });

    // [Claude] Check Claude Code's version (build step 7): a change is told to the user once. Checked now and hourly.
    let version_file = o.state_dir.join("claude-version");
    let claude_version = Arc::new(o.claude_version);
    let check_claude = {
        let (runner, log) = (runner.clone(), log.clone());
        move || {
            if let Some(notice) = crate::version::check_version(&version_file, claude_version().as_deref()) {
                log(&notice);
                runner.lock().unwrap().add_notice(notice);
            }
        }
    };
    check_claude();
    // [Claude] Let time pass for the runner (the warm session, stuck jobs), and check the version hourly.
    let timed = runner.clone();
    std::thread::spawn(move || {
        let mut next_version_check = Instant::now() + Duration::from_secs(3600);
        loop {
            std::thread::sleep(Duration::from_millis(500));
            timed.lock().unwrap().on_timer(crate::now_ms());
            if Instant::now() >= next_version_check {
                next_version_check = Instant::now() + Duration::from_secs(3600);
                check_claude();
            }
        }
    });

    // [Claude] Open the link to the MCP server (build step 3), when a server URL is given.
    let mut link = None;
    if let (Some(url), Some(token)) = (&o.server_url, token) {
        let tools = runner.clone();
        let run_tool: RunTool = Arc::new(move |name, args| crate::tools::run_tool(&tools, name, args, &|n| tool_wait_seconds(n)));
        link = Some(ServerLink::start(ServerLinkOptions {
            url: url.clone(),
            token,
            run_tool,
            log: log.clone(),
            ping: Duration::from_secs(30),
            pong: Duration::from_secs(10),
        }));
    }

    // [Claude] Log the configuration only once the start has succeeded, so that a daemon that systemd tries again and
    // [Claude] again to start, such as while another daemon runs, does not fill the log file.
    // [Claude] The reason for a failed start is in the error that the daemon prints.
    let file = crate::paths::config_file();
    let source = if file.exists() { file.display().to_string() } else { format!("none (no {}), so the defaults", file.display()) };
    log(&format!("configuration: {source}"));
    log(&format!("this machine: {} ({})", me.machine, me.machine_name));
    log(&format!("default machine: {} ({})", me.config.default_machine, me.config.default_machine_name()));
    log(&format!("MCP server: {}", o.server_url.as_deref().unwrap_or("none, so the daemon serves only this terminal")));
    log(if o.notify.is_some() {
        "push notifications on (ntfy)"
    } else {
        "push notifications off: no ntfy topic (voice-control-mcp ntfy creates one)"
    });
    log(&format!("Voice Control MCP daemon listening on {}", o.socket));
    Ok(Daemon { runner, link, socket: o.socket })
}

fn job_json(job: &crate::store::Job) -> Value {
    serde_json::to_value(job).expect("a job always serializes")
}

fn error_reply(e: VoiceControlError) -> Reply {
    Reply::new(e.status, json!({ "error": e.message }))
}

/// [Claude] Returns the handler of the requests of the local socket, which logs every call in full when it arrives
/// [Claude] and when it finishes.
fn handler(runner: Arc<Mutex<JobRunner>>, log: Log, exit: Arc<dyn Fn(i32) + Send + Sync>) -> ipc::Handler {
    let calls = Arc::new(AtomicU64::new(0));
    Arc::new(move |req: Request, caller: &Caller| {
        let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
        let call = format!("call {n} ({} {})", req.method, req.path);
        let arrived = if req.method == "POST" { format!(": {}", req.body) } else { String::new() };
        log(&format!("{call} arrived{arrived}"));
        let t0 = Instant::now();
        let reply = route(&runner, &log, &exit, req, caller).unwrap_or_else(error_reply);
        let took = format!("in {} ms", t0.elapsed().as_millis());
        if caller.gone() {
            log(&format!("{call} closed by the caller {took}, without a reply"));
        } else {
            log(&format!("{call} finished {took}: {} {}", reply.status, reply.body));
        }
        reply
    })
}

fn route(runner: &Arc<Mutex<JobRunner>>, log: &Log, exit: &Arc<dyn Fn(i32) + Send + Sync>, req: Request, caller: &Caller) -> Result<Reply> {
    let path = req.path.split('?').next().unwrap_or("").to_string();
    let parts: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(|p| decode_uri_component(p).unwrap_or_else(|| p.to_string())).collect();
    let part = |i: usize| parts.get(i).map(String::as_str);
    let text = |k: &str| voice_control_shared::js::text(req.body.get(k));
    let not_found = || VoiceControlError::with_status("Not found.", 404);
    if req.method == "GET" {
        return match (part(0), parts.len()) {
            (Some("jobs"), 1) => Ok(Reply::new(200, serde_json::to_value(runner.lock().unwrap().list()).expect("jobs serialize"))),
            (Some("jobs"), 2) => Ok(Reply::new(200, job_json(&runner.lock().unwrap().get(&parts[1])?))),
            _ => Err(not_found()),
        };
    }
    if req.method != "POST" {
        return Err(not_found());
    }
    match (part(0), part(2), parts.len()) {
        (Some("jobs"), None, 1) => {
            let folder = req.body.get("folder").and_then(Value::as_str);
            let outside_home = req.body.get("outsideHome") == Some(&Value::Bool(true));
            let job = runner.lock().unwrap().start(&text("message"), folder, outside_home)?;
            log(&format!("{} started in {}: {}", job.id, job.cwd, job.title));
            Ok(Reply::new(201, job_json(&job)))
        }
        (Some("jobs"), Some("messages"), 3) => {
            let (job, queued) = runner.lock().unwrap().send(&parts[1], &text("message"))?;
            log(&format!("{} {}", job.id, if queued { "got a queued message" } else { "continued" }));
            let mut body = job_json(&job);
            body["queued"] = json!(queued);
            Ok(Reply::new(200, body))
        }
        (Some("jobs"), Some("stop"), 3) => Ok(Reply::new(200, job_json(&runner.lock().unwrap().stop(Some(&parts[1]))?))),
        (Some("jobs"), Some("progress"), 3) => Ok(Reply::new(200, job_json(&runner.lock().unwrap().progress(&parts[1], &text("note"))?))),
        (Some("restart"), None, 1) => {
            let mut r = runner.lock().unwrap();
            let busy = r.busy();
            log(&match &busy {
                Some(b) => format!("restart requested: waiting for {} to finish its turn", b.id),
                None => "restart requested".to_string(),
            });
            let (log, exit) = (log.clone(), exit.clone());
            r.restart_when_idle(Box::new(move || {
                log("restarting: no job is busy");
                // [Claude] Wait before exiting, because the notification that the last job finished is still being
                // [Claude] sent.
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(RESTART_DELAY_MS));
                    exit(RESTART_EXIT_CODE);
                });
            }));
            let waiting_for = busy.map(|b| b.id);
            Ok(Reply::new(202, match waiting_for {
                Some(id) => json!({ "waitingFor": id }),
                None => json!({}),
            }))
        }
        (Some("answer"), None, 1) => {
            let decision = req.body.get("decision").and_then(Value::as_str);
            let yes = match decision {
                Some("yes") => true,
                Some("no") => false,
                _ => return Err(VoiceControlError::new("The answer must be yes or no.")),
            };
            let job = runner.lock().unwrap().answer(yes, req.body.get("job").and_then(Value::as_str))?;
            log(&format!("{} answered {}", job.id, if yes { "yes" } else { "no" }));
            Ok(Reply::new(200, job_json(&job)))
        }
        (Some("permission"), None, 2) => {
            let id = &parts[1];
            let wait = {
                let mut r = runner.lock().unwrap();
                let wait = r.request_permission(id, &req.body)?;
                let summary = r.get(id)?.permission.map(|p| p.summary).unwrap_or_default();
                log(&format!("{id} asks: {summary}"));
                wait
            };
            // The hook is cancelled when the dialog is answered elsewhere: the connection closes first.
            loop {
                match wait.decision.recv_timeout(Duration::from_millis(200)) {
                    Ok(decision) => return Ok(Reply::new(200, serde_json::to_value(decision).expect("a decision serializes"))),
                    Err(RecvTimeoutError::Timeout) if caller.gone() => {
                        runner.lock().unwrap().cancel_permission(id, wait.token);
                        log(&format!("{id} question answered elsewhere"));
                        return Ok(Reply::new(200, json!({})));
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return Err(VoiceControlError::with_status("The question was dropped.", 500)),
                }
            }
        }
        _ => Err(not_found()),
    }
}
