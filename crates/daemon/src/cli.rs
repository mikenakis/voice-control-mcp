//! voice-control-mcp: the command-line tool of Voice Control MCP.
//!
//!   voice-control-mcp daemon [--server wss://.../agent]        run Voice Control MCP (keeps jobs' sessions alive)
//!   voice-control-mcp token                                     print the agent token for the MCP server
//!   voice-control-mcp token set                                 [Claude] store the agent token made on another machine
//!   voice-control-mcp send [-f folder] [--outside-home] [-w] message...   start a job
//!   voice-control-mcp send -j <job> [-w] message...             continue a job
//!   voice-control-mcp status [job] [-w]                         show a job (default: the latest)
//!   voice-control-mcp list                                      all jobs, newest first
//!   voice-control-mcp answer yes|no [job]                       answer a permission question
//!   voice-control-mcp stop [job]                                interrupt the running job
//!   voice-control-mcp progress [-j job] note...                 [Claude] a progress note from a running job
//!   voice-control-mcp restart                                   [Claude] restart the daemon once no job is busy
//!   voice-control-mcp deploy                                    [Claude] deploy the MCP server to Cloudflare
//!
//! -w / --wait follows the job until its turn ends, asking permission questions here in the terminal.
//! --json prints raw JSON instead.

use crate::daemon::{DaemonOptions, RESTART_EXIT_CODE, agent_token, load_permissions, set_agent_token, start_daemon};
use crate::identity::identity;
use crate::ipc::{self, CallError};
use crate::paths;
use crate::store::{Job, Status};
use serde_json::{Value, json};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use voice_control_shared::protocol::encode_uri_component;

/// [Claude] Returns the help of a command, shown by `voice-control-mcp help <command>` and `voice-control-mcp <command>
/// [Claude] --help`.
fn help(command: &str) -> Option<&'static str> {
    Some(match command {
        "daemon" => "voice-control-mcp daemon [--server <URL>] [--stop-on-stdin-close]

Runs Voice Control MCP on this machine and keeps running until stopped. The daemon owns the jobs: it starts the
Claude Code session of each job, follows it through hooks, and answers the other commands through an
owner-only socket in the state folder. Normally systemd runs it (deploy/voice-control-mcp.service); on Windows
the tray application does (voice-control-mcp-tray). It writes its log to the console and to daemon.log in the state
folder.

  --server <URL>  The agent address of the MCP server, like wss://voice-control-mcp.example.com/agent, so that
                  voice Claude can reach this machine. Default: the environment variable VOICE_CONTROL_SERVER_URL, else
                  wss://<domain>/agent, where <domain> is \"domain\" in the configuration.
                  Without any of these, the daemon serves only this terminal.
  --stop-on-stdin-close
                  Stops the daemon when its standard input closes, as Ctrl+C does.

Environment:
  VOICE_CONTROL_MACHINE    The name of this machine, one of the machines of the configuration (default: its default
                    machine). It decides the letter of the job names.
  VOICE_CONTROL_CONFIG_FILE  The configuration file (default: config.json in the state folder).
  VOICE_CONTROL_STATE_DIR  The state folder (default: ~/.voice-control-mcp).
  VOICE_CONTROL_WARM=0     Turns off the warm session kept ready for the next job in the home folder.",
        "token" => "voice-control-mcp token
voice-control-mcp token set

Without \"set\": prints the agent token, with which the daemon signs in to the MCP server, making the token
first if there is none. The MCP server needs the same token as its secret AGENT_TOKEN.

With \"set\": asks for a token made on another machine (all machines share one) and stores it in place of
the old one. Restart the daemon afterwards (voice-control-mcp restart).",
        "ntfy" => "voice-control-mcp ntfy

Prints the ntfy topic to which the daemon sends push notifications (a failed job, a job that looks stuck),
making the topic first if there is none, and sends a test notification to it. Subscribe to the printed
address in the ntfy app.",
        "send" => "voice-control-mcp send [-f <folder>] [--outside-home] [-w] <message>
voice-control-mcp send -j <job> [-w] <message>

Starts a new job with the message as its task, or, with -j, sends the message to an existing job, which
continues in its own session and folder. All words after the options form the message. Only one job works
at a time; a message sent while another job works is refused.

  -f, --folder <folder>   The folder the new job works in (default: the home folder). A job in a project
                          repository runs in that folder; a job anywhere else starts in ~/jobs with the
                          folder added.
  --outside-home          Allows a folder outside the home folder.
  -j, --job <job>         Continue this job (like j3) instead of starting a new one.
  -w, --wait              Follow the job until its turn ends, asking its permission questions here.
  --json                  Print the job as raw JSON.",
        "status" => "voice-control-mcp status [<job>] [-w]

Shows a job (default: the latest): its status, folder and branch, what it is doing if it works, the
permission question it waits on, its error if it failed, and its last reply.

  -w, --wait   Follow the job until its turn ends, asking its permission questions here.
  --json       Print the job as raw JSON.",
        "list" => "voice-control-mcp list

Lists all jobs, newest first, one line each: name, status, title and folder.

  --json   Print the jobs as raw JSON.",
        "answer" => "voice-control-mcp answer yes|no [<job>]

Answers the permission question that a job waits on (default: the job that waits). When jobs run with
Remote Control, an answer given in the Claude app first wins.",
        "stop" => "voice-control-mcp stop [<job>]

Interrupts the turn of a job (default: the latest). The job keeps its session, so a later send -j
continues it.",
        "progress" => "voice-control-mcp progress [-j <job>] <note>
voice-control-progress <note>

Records a short progress note of a running job, which voice Claude reads out to the user. Jobs run it at
the start of each step of their work. A note says what the job is doing; it must not ask the user for
anything, because nobody is told about notes: one that looks like a request (it ends with a question mark,
says \"please\", or starts with the name of the user and a comma) is refused. To ask, a job ends its turn with a last line that
starts with \"QUESTION:\".

  -j, --job <job>   The job (default: the environment variable VOICE_CONTROL_JOB, which the daemon gives every
                    job).",
        "restart" => "voice-control-mcp restart

Builds Voice Control MCP from its repository (cargo build --release, on Linux; the tray application builds it on
Windows), then restarts the daemon as soon as no job is busy, including the turn of the job that runs the command,
and holds new jobs until the restart is done. systemd (or the tray application on Windows) starts the daemon again.
A failed build leaves the daemon running. Use this rather than systemctl, which cuts off the running job.",
        "deploy" => "voice-control-mcp deploy [--script <name>] [--domain <domain>] [--dry-run]
voice-control-mcp deploy --secret <name> [--script <name>]

Deploys the MCP server (crates/mcp-server) to Cloudflare, on the domain named by \"domain\" in the configuration,
through the API of Cloudflare. It needs an API token (CLOUDFLARE_API_TOKEN, else the file cloudflare-token in the
state folder) and the account id (CLOUDFLARE_ACCOUNT_ID, else the file cloudflare-account-id).

  --script <name>     The name of the Worker (default: voice-control-mcp).
  --domain <domain>   The domain to serve it on (default: \"domain\" in the configuration).
  --dry-run           Builds everything, but uploads nothing.
  --secret <name>     Instead of deploying, sets a secret of the Worker (AGENT_TOKEN, GITHUB_CLIENT_ID,
                      GITHUB_CLIENT_SECRET, ALLOWED_GITHUB_IDS) to the first line of the standard input.",
        _ => return None,
    })
}

const USAGE: &str = "usage: voice-control-mcp <command> [options]

Commands:
  daemon     Runs Voice Control MCP on this machine.
  send       Starts a job, or sends a message to a job.
  status     Shows a job.
  list       Lists all jobs.
  answer     Answers the permission question of a job.
  stop       Interrupts a job.
  progress   Records a progress note of a running job (also: voice-control-progress).
  restart    Builds Voice Control MCP and restarts the daemon once no job is busy.
  token      Prints or stores the agent token.
  ntfy       Shows the push notification topic and sends a test notification.
  deploy     Deploys the MCP server to Cloudflare.
  help       Shows this list, or the help of a command.

Run \"voice-control-mcp help <command>\" or \"voice-control-mcp <command> --help\" for the options of a command.";

/// [Claude] Represents the options and the other words of a command line.
#[derive(Debug, Default)]
struct Args {
    folder: Option<String>,
    job: Option<String>,
    wait: bool,
    outside_home: bool,
    server: Option<String>,
    stop_on_stdin_close: bool,
    json: bool,
    help: bool,
    positionals: Vec<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let (name, inline) = match word.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
            _ => (word.as_str(), None),
        };
        let mut value = |option: &str| -> Result<String, String> {
            inline.clone().or_else(|| words.next().cloned()).ok_or_else(|| format!("Option '{option}' needs a value."))
        };
        match name {
            "-f" | "--folder" => a.folder = Some(value("-f, --folder <value>")?),
            "-j" | "--job" => a.job = Some(value("-j, --job <value>")?),
            "--server" => a.server = Some(value("--server <value>")?),
            "-w" | "--wait" => a.wait = true,
            "--outside-home" => a.outside_home = true,
            "--stop-on-stdin-close" => a.stop_on_stdin_close = true,
            "--json" => a.json = true,
            "-h" | "--help" => a.help = true,
            "--" => a.positionals.extend(words.by_ref().cloned()),
            w if w.starts_with('-') && w.len() > 1 => return Err(format!("Unknown option '{w}'.")),
            _ => a.positionals.push(word.clone()),
        }
    }
    Ok(a)
}

fn socket() -> String {
    paths::socket_path(&paths::state_dir())
}

fn call(method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    ipc::call(&socket(), method, path, body.as_ref()).map_err(|e| match e {
        CallError::NotRunning => "The Voice Control MCP daemon is not running. Start it with: voice-control-mcp daemon".to_string(),
        CallError::Refused(_, message) => message,
        CallError::Io(e) => e.to_string(),
    })
}

fn call_job(method: &str, path: &str, body: Option<Value>) -> Result<Job, String> {
    let v = call(method, path, body)?;
    serde_json::from_value(v).map_err(|e| e.to_string())
}

/// [Claude] Returns a folder written from home ("~/projects/x"), or as it is when it is not under home.
fn tilde(p: &str) -> String {
    let home = paths::home();
    let path = Path::new(p);
    if crate::files::same_path(path, &home) {
        return "~".into();
    }
    match crate::files::relative(&home, path) {
        Some(rel) if !rel.is_empty() => format!("~/{rel}"),
        _ => p.to_string(),
    }
}

fn show(job: &Job, full: bool, json_output: bool) {
    if json_output {
        println!("{}", serde_json::to_string_pretty(job).expect("a job serializes"));
        return;
    }
    let home = paths::home();
    let in_home_repo = job.repo.as_deref().is_some_and(|r| crate::files::same_path(Path::new(r), &home));
    let branch = match &job.branch {
        Some(b) if !in_home_repo => format!(" (branch {b})"),
        _ => String::new(),
    };
    let place = format!("{}{branch}", tilde(job.add_dir.as_ref().unwrap_or(&job.cwd)));
    println!("{}  {:<10} {}  [{place}]", job.id, job.status.as_str(), job.title);
    if !full {
        return;
    }
    if job.status == Status::Working {
        println!(" {}", crate::tools::activity(job, crate::now_ms(), None));
    }
    if let Some(p) = &job.permission {
        println!("  waiting for a yes or no: {}", p.summary);
    }
    if let Some(e) = &job.error {
        println!("  {e}");
    }
    if let Some(reply) = job.last_reply.as_ref().filter(|_| job.status != Status::Working) {
        let indented: Vec<String> = reply.split('\n').map(|l| format!("  {l}")).collect();
        println!("{}", indented.join("\n"));
    }
}

/// [Claude] Returns the lines typed on the standard input, read on a thread of its own, so that a question can be
/// [Claude] given up while it waits for an answer.
fn stdin_lines() -> &'static Mutex<Receiver<String>> {
    static LINES: OnceLock<Mutex<Receiver<String>>> = OnceLock::new();
    LINES.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Mutex::new(rx)
    })
}

/// Follow a job until its turn ends; permission questions are asked here.
fn follow(id: &str, json_output: bool) -> Result<(), String> {
    let mut last = String::new();
    let path = format!("/jobs/{}", encode_uri_component(id));
    loop {
        let job = call_job("GET", &path, None)?;
        let key = format!("{}|{}", job.status.as_str(), job.permission.as_ref().map_or(String::new(), |p| p.asked_at.to_string()));
        if key != last {
            last = key;
            if job.status == Status::Working {
                println!("{} working...", job.id);
            }
        }
        if matches!(job.status, Status::Done | Status::Question | Status::Failed | Status::Stopped | Status::Held) {
            show(&job, true, json_output);
            return Ok(());
        }
        if let (Status::Permission, Some(p)) = (job.status, &job.permission) {
            if !std::io::stdin().is_terminal() {
                println!("{} waits for a yes or no: {}  (voice-control-mcp answer yes|no)", job.id, p.summary);
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            // Ask here, but give up the question if it is answered elsewhere (phone, other terminal).
            print!("{} wants to {}\n  Allow? [y/n] ", job.id, p.summary);
            let _ = std::io::stdout().flush();
            let asked_at = p.asked_at;
            let lines = stdin_lines().lock().unwrap();
            loop {
                match lines.recv_timeout(Duration::from_secs(1)) {
                    Ok(answer) => {
                        let yes = matches!(answer.trim().to_lowercase().as_str(), "y" | "yes");
                        let decision = if yes { "yes" } else { "no" };
                        if let Err(e) = call("POST", "/answer", Some(json!({ "decision": decision, "job": id }))) {
                            println!("  {e}");
                        }
                        break;
                    }
                    Err(_) => {
                        let now = call_job("GET", &path, None).ok();
                        if now.is_some_and(|j| j.status != Status::Permission || j.permission.map(|p| p.asked_at) != Some(asked_at)) {
                            println!("\n  answered elsewhere");
                            break;
                        }
                    }
                }
            }
            continue;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn latest_id() -> Result<String, String> {
    let jobs: Vec<Job> = serde_json::from_value(call("GET", "/jobs", None)?).map_err(|e| e.to_string())?;
    jobs.first().map(|j| j.id.clone()).ok_or_else(|| "There are no jobs yet.".to_string())
}

/// [Claude] Runs the command line `args` (without the name of the program) and returns the exit code.
pub fn main(args: Vec<String>) -> i32 {
    match run(args) {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{message}");
            1
        }
    }
}

fn run(raw: Vec<String>) -> Result<(), String> {
    // [Claude] Hand the hooks and the deploy tool their arguments as they are, because those are not options of the
    // [Claude] command-line tool.
    match raw.first().map(String::as_str) {
        Some("permission-hook") => {
            let (socket, job) = (raw.get(1).cloned().unwrap_or_default(), raw.get(2).cloned().unwrap_or_default());
            let mut input = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input);
            if let Some(out) = crate::hooks::permission_hook(&socket, &job, if input.is_empty() { "{}" } else { &input }) {
                println!("{out}");
            }
            return Ok(());
        }
        Some("home-guard") => {
            let (home, job) = (PathBuf::from(raw.get(1).cloned().unwrap_or_default()), raw.get(2).cloned().unwrap_or_default());
            let mut input = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input);
            let (out, err) = crate::home_guard::run_hook(&home, &job, &input);
            print!("{out}");
            eprint!("{err}");
            return Ok(());
        }
        Some("append-event") => {
            let file = PathBuf::from(raw.get(1).cloned().unwrap_or_default());
            let mut input = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input);
            return crate::hooks::append_event(&file, &input).map_err(|e| e.to_string());
        }
        Some("deploy") if !raw.iter().any(|a| a == "--help" || a == "-h") => return crate::deploy::run(&raw[1..]),
        _ => {}
    }
    let opt = parse(&raw)?;
    let (command, rest) = match opt.positionals.split_first() {
        Some((c, r)) => (c.as_str(), r.to_vec()),
        None => {
            println!("{USAGE}");
            return Ok(());
        }
    };
    if command == "help" && rest.is_empty() {
        println!("{USAGE}");
        return Ok(());
    }
    if command == "help" || opt.help {
        let topic = if command == "help" { rest[0].as_str() } else { command };
        let text = help(topic).ok_or_else(|| format!("Unknown command {topic}.\n{USAGE}"))?;
        println!("{text}");
        return Ok(());
    }
    match command {
        "daemon" => run_daemon(&opt),
        "token" => {
            let state = paths::state_dir();
            if rest.first().map(String::as_str) != Some("set") {
                println!("{}", agent_token(&state, true).map_err(|e| e.message)?.unwrap_or_default());
                return Ok(());
            }
            // [Claude] Read the token from the terminal rather than from the command line, which shells keep in their
            // [Claude] history.
            print!("Paste the agent token: ");
            let _ = std::io::stdout().flush();
            let mut token = String::new();
            std::io::stdin().read_line(&mut token).map_err(|e| e.to_string())?;
            set_agent_token(&state, token.trim()).map_err(|e| e.message)?;
            println!("Saved. Restart the daemon (voice-control-mcp restart) to connect with it.");
            Ok(())
        }
        "ntfy" => {
            // [Claude] Create the topic if needed and send a test notification straight to ntfy, not through the daemon.
            let topic = crate::notify::ensure_topic(&paths::state_dir().join("ntfy-topic"))?;
            println!("Subscribe to this in the ntfy app: {}/{topic}", crate::notify::NTFY_SERVER);
            let test = crate::notify::Notice::new("Voice Control MCP test", "Notifications from Voice Control MCP arrive here.", 3);
            match crate::notify::post(&topic, &test) {
                Ok(()) => println!("Test notification sent. Restart the daemon (voice-control-mcp restart) if it ran without a topic."),
                Err(why) => println!("ntfy could not send \"{}\": {why}", test.title),
            }
            Ok(())
        }
        "send" => {
            let message = rest.join(" ").trim().to_string();
            if message.is_empty() {
                return Err("What should the job do? voice-control-mcp send <message>".into());
            }
            let reply = match &opt.job {
                Some(job) => call("POST", &format!("/jobs/{}/messages", encode_uri_component(job)), Some(json!({ "message": message })))?,
                None => {
                    let body = json!({ "message": message, "folder": opt.folder, "outsideHome": opt.outside_home });
                    call("POST", "/jobs", Some(body))?
                }
            };
            let job: Job = serde_json::from_value(reply.clone()).map_err(|e| e.to_string())?;
            if reply.get("queued") == Some(&Value::Bool(true)) && !opt.json {
                println!("{} is busy: the message is queued in its session.", job.id);
            }
            if opt.wait {
                return follow(&job.id, opt.json);
            }
            show(&job, false, opt.json);
            Ok(())
        }
        "status" => {
            let id = match rest.first() {
                Some(id) => id.clone(),
                None => latest_id()?,
            };
            if opt.wait {
                return follow(&id, opt.json);
            }
            show(&call_job("GET", &format!("/jobs/{}", encode_uri_component(&id)), None)?, true, opt.json);
            Ok(())
        }
        "list" => {
            let jobs = call("GET", "/jobs", None)?;
            if opt.json {
                println!("{}", serde_json::to_string_pretty(&jobs).expect("jobs serialize"));
                return Ok(());
            }
            let jobs: Vec<Job> = serde_json::from_value(jobs).map_err(|e| e.to_string())?;
            if jobs.is_empty() {
                println!("No jobs yet.");
            }
            for j in &jobs {
                show(j, false, false);
            }
            Ok(())
        }
        "answer" => {
            let decision = rest.first().map(|d| d.to_lowercase());
            let Some(decision) = decision.filter(|d| d == "yes" || d == "no") else {
                return Err("voice-control-mcp answer yes|no [job]".into());
            };
            show(&call_job("POST", "/answer", Some(json!({ "decision": decision, "job": rest.get(1) })))?, false, opt.json);
            Ok(())
        }
        "stop" => {
            let id = match rest.first() {
                Some(id) => id.clone(),
                None => latest_id()?,
            };
            show(&call_job("POST", &format!("/jobs/{}/stop", encode_uri_component(&id)), None)?, false, opt.json);
            Ok(())
        }
        "progress" => {
            // [Claude] Take the job from VOICE_CONTROL_JOB, because the daemon puts it in the environment of every job.
            let id = opt.job.clone().or_else(|| std::env::var("VOICE_CONTROL_JOB").ok().filter(|j| !j.is_empty())).ok_or(
                "Which job? VOICE_CONTROL_JOB is not set, so this is not run by a Voice Control MCP job; use -j <job>.",
            )?;
            let note = rest.join(" ").trim().to_string();
            if note.is_empty() {
                return Err("What was done? voice-control-mcp progress <short note>".into());
            }
            call("POST", &format!("/jobs/{}/progress", encode_uri_component(&id)), Some(json!({ "note": note })))?;
            Ok(())
        }
        "restart" => {
            // [Claude] Build first on Linux, so that the daemon restarts into the new build, and a build that fails
            // [Claude] leaves the running daemon alone.
            // [Claude] On Windows the program that runs this command is in target\release, where the build could not
            // [Claude] replace it, so the tray application builds after the daemon has exited.
            if !cfg!(windows) {
                build()?;
            }
            let r = call("POST", "/restart", Some(json!({})))?;
            match r.get("waitingFor").and_then(Value::as_str) {
                Some(id) => println!("The daemon restarts as soon as {id} finishes its turn."),
                None => println!("The daemon restarts now."),
            }
            Ok(())
        }
        _ => Err(format!("Unknown command {command}.\n{USAGE}")),
    }
}

/// [Claude] Returns the cargo of rustup: the one in ~/.cargo/bin if it is there, else the one on the PATH.
pub fn cargo() -> PathBuf {
    let name = if cfg!(windows) { "cargo.exe" } else { "cargo" };
    let rustup = paths::home().join(".cargo").join("bin").join(name);
    if rustup.exists() { rustup } else { PathBuf::from(name) }
}

/// [Claude] Builds Voice Control MCP in its repository, showing the output of cargo.
fn build() -> Result<(), String> {
    let status = std::process::Command::new(cargo())
        .args(["build", "--release", "--quiet"])
        .current_dir(paths::repo_root())
        .status()
        .map_err(|e| format!("cargo could not be started ({e}), so the daemon was not restarted."))?;
    if !status.success() {
        return Err("The build failed, so the daemon was not restarted.".into());
    }
    Ok(())
}

fn run_daemon(opt: &Args) -> Result<(), String> {
    let me = identity();
    let server_url = opt
        .server
        .clone()
        .or_else(|| std::env::var("VOICE_CONTROL_SERVER_URL").ok().filter(|u| !u.is_empty()))
        .or_else(|| me.config.domain.as_ref().map(|d| format!("wss://{d}/agent")));
    let state_dir = paths::state_dir();
    crate::files::create_private_dir(&state_dir).map_err(|e| e.to_string())?;
    let log = crate::log_file::console_and_file(&state_dir.join("daemon.log"));
    let home = paths::home();
    // [Claude] Turn on push notifications when `voice-control-mcp ntfy` has created a topic.
    let notify = crate::notify::read_topic(&state_dir.join("ntfy-topic"))?.map(|t| crate::notify::ntfy_notifier(t, log.clone()));
    let claude = crate::session::find_claude(&home);
    let extra_allow = me.config.extra_allow.clone();
    let permissions_file = paths::permissions_file();

    // [Claude] Let the daemon exit only once, through the stop that closes the link and the sessions.
    let daemon_slot: Arc<Mutex<Option<Arc<crate::daemon::Daemon>>>> = Arc::default();
    let slot = daemon_slot.clone();
    let stop = Arc::new(move |code: i32| {
        if let Some(d) = slot.lock().unwrap().take() {
            d.close(code == RESTART_EXIT_CODE);
        }
        std::process::exit(code);
    });
    // [Claude] Block SIGINT and SIGTERM before any thread starts, so that only the thread that waits for them gets
    // [Claude] them.
    #[cfg(unix)]
    let signals = unix_signals::block();

    // [Claude] Report a failed start on the standard error only, where systemd and the tray application on Windows log
    // [Claude] it.
    let daemon = start_daemon(DaemonOptions {
        state_dir,
        socket: socket(),
        home: home.clone(),
        exe: paths::exe().to_path_buf(),
        factory: crate::session::pty_session_factory(&home),
        log: log.clone(),
        server_url,
        warm: std::env::var("VOICE_CONTROL_WARM").as_deref() != Ok("0"),
        claude_version: Box::new(move || crate::version::claude_version(&claude)),
        permissions: Box::new(move || load_permissions(&permissions_file, &extra_allow)),
        notify,
        exit: stop.clone(),
    })
    .map_err(|e| e.message)?;
    *daemon_slot.lock().unwrap() = Some(Arc::new(daemon));

    #[cfg(unix)]
    {
        let stop = stop.clone();
        std::thread::spawn(move || {
            unix_signals::wait(signals);
            stop(0);
        });
    }
    // [Claude] Stop when the standard input closes, because the tray application on Windows runs the daemon without a
    // [Claude] console, to which it could send Ctrl+C, and closes the standard input of the daemon instead.
    // [Claude] This also stops the daemon when the tray application dies.
    if opt.stop_on_stdin_close {
        let mut sink = Vec::new();
        let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink);
        log("the standard input closed: stopping");
        stop(0);
    }
    loop {
        std::thread::park();
    }
}

/// [Claude] Waiting for SIGINT and SIGTERM on a thread of its own, without a handler that runs in the middle of
/// [Claude] whatever another thread does.
#[cfg(unix)]
mod unix_signals {
    pub fn block() -> libc::sigset_t {
        // SAFETY: [Claude] The set is initialised by sigemptyset before use, and pthread_sigmask only changes the mask
        // [Claude] of this thread, which the threads started later inherit.
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGINT);
            libc::sigaddset(&mut set, libc::SIGTERM);
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            set
        }
    }

    pub fn wait(set: libc::sigset_t) {
        let mut signal = 0;
        // SAFETY: [Claude] The set holds the signals blocked in block(), as sigwait requires.
        unsafe {
            libc::sigwait(&set, &mut signal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_are_parsed_like_node_parse_args() {
        let words = |s: &str| s.split(' ').map(str::to_string).collect::<Vec<_>>();
        let a = parse(&words("send -f ~/x --outside-home -w fix the bug")).unwrap();
        assert_eq!((a.folder.as_deref(), a.outside_home, a.wait), (Some("~/x"), true, true));
        assert_eq!(a.positionals, words("send fix the bug"));
        assert_eq!(parse(&words("send --job=j3 more")).unwrap().job.as_deref(), Some("j3"));
        assert!(parse(&words("send --frobnicate x")).unwrap_err().contains("Unknown option '--frobnicate'"));
        assert!(parse(&words("send -j")).unwrap_err().contains("needs a value"));
    }

    #[test]
    fn every_command_has_help() {
        for command in ["daemon", "token", "ntfy", "send", "status", "list", "answer", "stop", "progress", "restart", "deploy"] {
            assert!(help(command).is_some_and(|h| h.starts_with(&format!("voice-control-mcp {command}"))), "{command}");
            assert!(USAGE.contains(&format!("  {command} ")), "{command}");
        }
    }
}
