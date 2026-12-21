//! The Voice Control MCP daemon: owns the jobs and serves a small JSON API on a Unix socket (owner-only).
//! [Claude] On Windows the socket is a named pipe.
//! [Claude] The command-line tool, the hooks of the jobs and voice-control-progress use it; voice Claude reaches the
//! [Claude] jobs through the link to the MCP server (server_link.rs).
//!
//!   GET  /jobs                      list           POST /jobs {message, folder?, outsideHome?}  start
//!   GET  /jobs/:id                  one job        POST /jobs/:id/messages {message}            continue
//!   POST /answer {decision, job?}   yes or no      POST /jobs/:id/stop                          interrupt
//!   POST /permission/:id            [Claude] a permission question that the PermissionRequest hook of a job answered yes
//!   POST /jobs/:id/progress {note}  [Claude] a progress note from a running job (voice-control-progress)
//!   POST /restart                   [Claude] restart once no job is busy

use crate::errors::{Result, VoiceControlError};
use crate::identity::identity;
use crate::ipc::{self, Caller, Reply, Request};
use crate::jobs::{JobRunner, RunnerOptions};
use crate::log_file::Log;
use crate::notify::Notifier;
use crate::server_link::{RunTool, ServerLink, ServerLinkOptions};
use crate::session::{HookCommand, SessionFactory, shell_quote};
use crate::store::Store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use voice_control_shared::protocol::{RESTART_CLOSE_CODE, decode_uri_component, tool_wait_seconds};

/// [Claude] How long a requested restart waits, once no job is busy, before the daemon exits.
pub const RESTART_DELAY_MS: u64 = 3000;
/// [Claude] The exit code of the daemon when it ends for a restart.
/// [Claude] systemd starts the daemon again after any exit; on Windows the program starts itself again for this code,
/// [Claude] and then updates the code of Voice Control MCP.
pub const RESTART_EXIT_CODE: i32 = 75;

/// [Claude] Returns the secret the daemon shows the MCP server (AGENT_TOKEN there), which is the same on every machine:
/// [Claude] the setting VOICE_CONTROL_AGENT_TOKEN, from the environment or the settings file of `state_dir`.
pub fn agent_token(state_dir: &Path) -> Result<String> {
    let token = crate::settings::get(state_dir, crate::settings::AGENT_TOKEN)
        .map_err(VoiceControlError::new)?
        .ok_or_else(|| {
            VoiceControlError::new(format!(
                "{} is not set: put the agent token in {} (see deploy/settings.example.env).",
                crate::settings::AGENT_TOKEN,
                crate::settings::file(state_dir).display()
            ))
        })?;
    check_agent_token(&token)?;
    Ok(token)
}

/// [Claude] Checks the form of an agent token without showing it, because the message goes to the log.
pub fn check_agent_token(token: &str) -> Result<()> {
    if token.chars().count() < 20 || token.chars().any(char::is_whitespace) {
        return Err(VoiceControlError::new(format!(
            "{} is no agent token: an agent token is a single word of at least 20 characters.",
            crate::settings::AGENT_TOKEN
        )));
    }
    Ok(())
}

/// [Claude] Returns the command of the PermissionRequest hook of a job.
/// [Claude] On Linux it is a shell command whose exec makes the hook itself the process that Claude Code cancels; on
/// [Claude] Windows the hook is that process already, because it runs in exec form, without a shell.
pub fn permission_hook_command(exe: &Path, socket: &str, job_id: &str, windows: bool) -> HookCommand {
    let exe = exe.to_string_lossy().into_owned();
    if windows {
        return HookCommand::Exec {
            command: exe,
            args: vec!["permission-hook".into(), socket.into(), job_id.into()],
        };
    }
    HookCommand::Shell(format!(
        "exec {} permission-hook {} {}",
        shell_quote(&exe),
        shell_quote(socket),
        shell_quote(job_id)
    ))
}

pub struct DaemonOptions {
    pub state_dir: PathBuf,
    pub socket: String,
    pub home: PathBuf,
    /// [Claude] The configuration file of Claude Code, in which the daemon marks the folder of each job as trusted.
    pub claude_config: Option<PathBuf>,
    /// [Claude] The program that the hooks of the jobs run (voice-control-mcp itself).
    pub exe: PathBuf,
    pub factory: SessionFactory,
    pub log: Log,
    pub server_url: Option<String>,
    pub warm: bool,
    pub claude_version: Box<dyn Fn() -> Option<String> + Send + Sync>,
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
            if restarting {
                link.stop(RESTART_CLOSE_CODE, "restarting")
            } else {
                link.stop(1000, "stopping")
            }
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
        return Err(VoiceControlError::new(format!(
            "A Voice Control MCP daemon is already running ({}).",
            o.socket
        )));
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
        Some(_) => Some(agent_token(&o.state_dir)?),
        None => None,
    };
    let listener = ipc::listen(&o.socket).map_err(io)?;

    let (events_tx, events_rx) = channel();
    let me = identity();
    let mut options = RunnerOptions::new(
        Store::new(o.state_dir.join("jobs.json"), &me.job_prefix),
        o.factory,
        o.home.clone(),
        &o.state_dir,
        events_tx,
    );
    options.notify = o.notify.clone();
    options.claude_config = o.claude_config.clone();
    // [Claude] Keep a warm session for the next job, in the folder of the latest job (VOICE_CONTROL_WARM=0 turns it off).
    options.warm = o.warm;
    // exec: when Claude Code cancels the hook, the signal reaches the hook itself, not just a shell around it.
    let (exe, socket) = (o.exe.clone(), o.socket.clone());
    options.permission_hook = Box::new(move |id| permission_hook_command(&exe, &socket, id, cfg!(windows)));
    let runner = Arc::new(Mutex::new(JobRunner::new(options)));
    ipc::serve(
        listener,
        handler(runner.clone(), log.clone(), o.exit.clone()),
        log.clone(),
    );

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
        let run_tool: RunTool =
            Arc::new(move |name, args| crate::tools::run_tool(&tools, name, args, &|n| tool_wait_seconds(n)));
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
    let source = if file.exists() {
        file.display().to_string()
    } else {
        format!("none (no {}), so the defaults", file.display())
    };
    log(&format!("configuration: {source}"));
    log(&format!("this machine: {} ({})", me.machine, me.machine_name));
    log(&format!(
        "default machine: {} ({})",
        me.config.default_machine,
        me.config.default_machine_name()
    ));
    log(&format!(
        "MCP server: {}",
        o.server_url
            .as_deref()
            .unwrap_or("none, so the daemon serves only this terminal")
    ));
    log(if o.notify.is_some() {
        "push notifications on (ntfy)"
    } else {
        "push notifications off: no ntfy topic (voice-control-mcp ntfy creates one)"
    });
    log(&format!("Voice Control MCP daemon listening on {}", o.socket));
    Ok(Daemon {
        runner,
        link,
        socket: o.socket,
    })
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
        let arrived = if req.method == "POST" {
            format!(": {}", req.body)
        } else {
            String::new()
        };
        log(&format!("{call} arrived{arrived}"));
        let t0 = Instant::now();
        let reply = route(&runner, &log, &exit, req).unwrap_or_else(error_reply);
        let took = format!("in {} ms", t0.elapsed().as_millis());
        if caller.gone() {
            log(&format!("{call} closed by the caller {took}, without a reply"));
        } else {
            log(&format!("{call} finished {took}: {} {}", reply.status, reply.body));
        }
        reply
    })
}

fn route(
    runner: &Arc<Mutex<JobRunner>>,
    log: &Log,
    exit: &Arc<dyn Fn(i32) + Send + Sync>,
    req: Request,
) -> Result<Reply> {
    let path = req.path.split('?').next().unwrap_or("").to_string();
    let parts: Vec<String> = path
        .split('/')
        .filter(|p| !p.is_empty())
        .map(|p| decode_uri_component(p).unwrap_or_else(|| p.to_string()))
        .collect();
    let part = |i: usize| parts.get(i).map(String::as_str);
    let text = |k: &str| voice_control_shared::js::text(req.body.get(k));
    let not_found = || VoiceControlError::with_status("Not found.", 404);
    if req.method == "GET" {
        return match (part(0), parts.len()) {
            (Some("jobs"), 1) => Ok(Reply::new(
                200,
                serde_json::to_value(runner.lock().unwrap().list()).expect("jobs serialize"),
            )),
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
            log(&format!(
                "{} {}",
                job.id,
                if queued { "got a queued message" } else { "continued" }
            ));
            let mut body = job_json(&job);
            body["queued"] = json!(queued);
            Ok(Reply::new(200, body))
        }
        (Some("jobs"), Some("stop"), 3) => Ok(Reply::new(
            200,
            job_json(&runner.lock().unwrap().stop(Some(&parts[1]))?),
        )),
        (Some("jobs"), Some("progress"), 3) => Ok(Reply::new(
            200,
            job_json(&runner.lock().unwrap().progress(&parts[1], &text("note"))?),
        )),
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
            Ok(Reply::new(
                202,
                match waiting_for {
                    Some(id) => json!({ "waitingFor": id }),
                    None => json!({}),
                },
            ))
        }
        (Some("answer"), None, 1) => {
            let decision = req.body.get("decision").and_then(Value::as_str);
            let yes = match decision {
                Some("yes") => true,
                Some("no") => false,
                _ => return Err(VoiceControlError::new("The answer must be yes or no.")),
            };
            let job = runner
                .lock()
                .unwrap()
                .answer(yes, req.body.get("job").and_then(Value::as_str))?;
            log(&format!("{} answered {}", job.id, if yes { "yes" } else { "no" }));
            Ok(Reply::new(200, job_json(&job)))
        }
        (Some("permission"), None, 2) => {
            let id = &parts[1];
            let job = runner.lock().unwrap().permission_answered_yes(id, &req.body)?;
            let note = job
                .notes
                .as_ref()
                .and_then(|n| n.last())
                .map(|n| n.note.clone())
                .unwrap_or_default();
            log(&format!("{id}: {note}"));
            Ok(Reply::new(200, json!({})))
        }
        _ => Err(not_found()),
    }
}
