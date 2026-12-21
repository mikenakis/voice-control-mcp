use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use std::{env, fs, thread};

use windows_sys::Win32::System::Recovery::{RESTART_NO_REBOOT, RegisterApplicationRestart};
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, DETACHED_PROCESS};

use crate::daemon::{Daemon, RESTART_EXIT_CODE};
use crate::log_file::Log;

use super::folders::{EXECUTABLE, Folders};
use super::{PREDECESSOR_VARIABLE, is_same_file, wide};

// [Claude] The daemon stops its jobs and closes its connection to the MCP server before the program exits, which takes
// [Claude] seconds.
const STOP_TIMEOUT: Duration = Duration::from_secs(20);
const NOT_CONNECTED: &str = "running, not connected to the MCP server";
// [Claude] After a failed start of the daemon, the program tries again this many times, this far apart, and then not
// [Claude] again until "Restart" in the menu.
const START_RETRY_COUNT: u32 = 3;
const START_RETRY_DELAY: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonState {
    Updating,
    Running,
    Connected,
    Failed,
    Stopping,
}

#[derive(Clone, Debug)]
pub struct DaemonStatus {
    pub state: DaemonState,
    pub text: String,
}

/// [Claude] Receives each change of the state of the daemon, on any thread.
pub type StatusSink = Box<dyn Fn(DaemonStatus) + Send + Sync>;

/// [Claude] Starts the daemon with the log and the function through which the daemon ends the program.
/// [Claude] Shows a notification with a title and a text.
pub type NotificationSink = Box<dyn Fn(&str, &str) + Send + Sync>;

/// [Claude] A start that fails leaves nothing running, so it can be called again.
pub type StartDaemon = Box<dyn Fn(Log, Arc<dyn Fn(i32) + Send + Sync>) -> Result<Daemon, String> + Send>;

/// [Claude] Runs the daemon in this process, the way systemd runs it on Linux: it updates and builds the code of Voice
/// [Claude] Control MCP before the daemon starts, and at a restart it starts the program again, which updates and builds
/// [Claude] the code again.
/// [Claude] When a build changes the program, the new program takes over.
/// [Claude] Windows starts the program again after a crash, through RegisterApplicationRestart.
pub struct Host {
    shared: Arc<Shared>,
}

struct Shared {
    folders: Folders,
    log: Log,
    status_changed: StatusSink,
    remove_icon: Box<dyn Fn() + Send + Sync>,
    show_notification: NotificationSink,
    daemon: Mutex<Option<Daemon>>,
    stopping: AtomicBool,
}

impl Host {
    /// [Claude] Returns the host and the log that the daemon must use, which also follows the connection of the daemon
    /// [Claude] to the MCP server for the icon.
    pub fn new(
        folders: Folders,
        file_log: Log,
        status_changed: StatusSink,
        remove_icon: Box<dyn Fn() + Send + Sync>,
        show_notification: NotificationSink,
    ) -> Self {
        let shared = Arc::new_cyclic(|weak: &std::sync::Weak<Shared>| {
            let weak = weak.clone();
            let log: Log = Arc::new(move |message: &str| {
                file_log(message);
                if let Some(shared) = weak.upgrade() {
                    shared.follow_log_line(message);
                }
            });
            Shared {
                folders,
                log,
                status_changed,
                remove_icon,
                show_notification,
                daemon: Mutex::new(None),
                stopping: AtomicBool::new(false),
            }
        });
        Self { shared }
    }

    pub fn log(&self) -> Log {
        Arc::clone(&self.shared.log)
    }

    /// [Claude] Updates the code and starts the daemon, on a thread of its own.
    pub fn start(&self, start_daemon: StartDaemon) {
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("start".into())
            .spawn(move || shared.start(start_daemon))
            .expect("the thread that starts the daemon can't be started");
    }

    /// [Claude] Restarts the daemon through `voice-control-mcp restart`, which waits until no job is busy, or at once
    /// [Claude] when the daemon does not run.
    pub fn restart(&self) {
        let shared = Arc::clone(&self.shared);
        thread::spawn(move || {
            if shared.lock_daemon().is_none() {
                (shared.log)("Restart: the daemon does not run; starting the program again");
                shared.stop(RESTART_EXIT_CODE);
                return;
            }
            let (exit_code, output) = shared.run_tool(crate::paths::exe(), ["restart"]);
            let suffix = if exit_code == 0 {
                String::new()
            } else {
                format!(" (exit code {exit_code})")
            };
            (shared.log)(&format!("Restart: {}{suffix}", output.join(" | ")));
        });
    }

    /// [Claude] Stops the daemon as Ctrl+C would, and ends the program.
    pub fn quit(&self) {
        let shared = Arc::clone(&self.shared);
        thread::spawn(move || {
            (shared.log)("Quit: stopping the daemon");
            shared.stop(0);
        });
    }
}

impl Shared {
    fn lock_daemon(&self) -> std::sync::MutexGuard<'_, Option<Daemon>> {
        self.daemon.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn report(&self, state: DaemonState, text: impl Into<String>) {
        (self.status_changed)(DaemonStatus {
            state,
            text: text.into(),
        });
    }

    fn start(self: &Arc<Self>, start_daemon: StartDaemon) {
        self.report(DaemonState::Updating, "updating the code");
        self.update_code();
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        // [Claude] Try a failed start again a few times, because its cause may pass, such as a network that is not up
        // [Claude] yet at logon; tell the user at the first failure, because the daemon may stay down.
        for retry in 0..=START_RETRY_COUNT {
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            let exit = {
                let shared = Arc::clone(self);
                Arc::new(move |code| shared.stop(code))
            };
            // [Claude] Report the state before the start, because the daemon reports its connection while it starts.
            self.report(DaemonState::Running, NOT_CONNECTED);
            let error = match start_daemon(Arc::clone(&self.log), exit) {
                Ok(daemon) => {
                    *self.lock_daemon() = Some(daemon);
                    self.register_restart();
                    return;
                }
                Err(error) => error,
            };
            if retry == 0 {
                (self.show_notification)("The Voice Control MCP daemon can't start", &error);
            }
            if retry == START_RETRY_COUNT {
                (self.log)(&format!(
                    "the daemon can't start: {error}; not trying again until Restart"
                ));
                self.report(DaemonState::Failed, format!("can't start: {error}"));
                return;
            }
            let seconds = START_RETRY_DELAY.as_secs();
            (self.log)(&format!("the daemon can't start: {error}; trying again in {seconds} s"));
            self.report(
                DaemonState::Failed,
                format!("can't start, trying again in {seconds} s: {error}"),
            );
            thread::sleep(START_RETRY_DELAY);
        }
    }

    /// [Claude] Brings the code up to date and builds it, so that the daemon runs what was last pushed; when the build
    /// [Claude] changes the program, it starts the new program in place of this one.
    /// [Claude] Claude Code also works in this clone, which may hold uncommitted edits or unpushed commits, so the pull
    /// [Claude] only fast-forwards, and when it can't, the code is built as it is.
    fn update_code(&self) {
        let (pull_exit_code, pull_output) = self.run_tool("git", ["pull", "--ff-only"]);
        for line in &pull_output {
            (self.log)(&format!("git pull: {line}"));
        }
        if pull_exit_code != 0 {
            (self.log)("git pull failed; building the code as it is");
        }
        let (build_exit_code, build_output) = self.run_tool(crate::cli::cargo(), ["build", "--release"]);
        for line in &build_output {
            (self.log)(&format!("cargo build: {line}"));
        }
        if build_exit_code != 0 {
            (self.log)("cargo build failed; starting the daemon that was built before");
            return;
        }
        if self.build_differs() {
            (self.log)("cargo build changed the program; starting the new one");
            self.install_new_build();
            self.stop(RESTART_EXIT_CODE);
        }
    }

    /// [Claude] Tells whether the program in `target\release` differs from the running copy in the state folder.
    /// [Claude] A program that runs from anywhere else, which happens only when it can't be copied to the state
    /// [Claude] folder, is never replaced.
    fn build_differs(&self) -> bool {
        let running = crate::paths::exe();
        if !is_same_file(running, &self.folders.copy()) {
            return false;
        }
        match (fs::read(self.folders.built()), fs::read(running)) {
            (Ok(built), Ok(running)) => built != running,
            _ => false,
        }
    }

    /// [Claude] Puts the program of `target\release` in place of the running copy, which Windows lets a program rename
    /// [Claude] but not overwrite while it runs.
    fn install_new_build(&self) {
        let copy = self.folders.copy();
        let old_copy = self.folders.old_copy_of(EXECUTABLE);
        let _ = fs::remove_file(&old_copy);
        let result = fs::rename(&copy, &old_copy).and_then(|()| fs::copy(self.folders.built(), &copy));
        if let Err(error) = result {
            (self.log)(&format!(
                "the new program can't be installed: {error}; starting the old one again"
            ));
            if !copy.exists() {
                let _ = fs::rename(&old_copy, &copy);
            }
        }
    }

    /// [Claude] Asks Windows to start the program again with the same arguments when it crashes or hangs, which Windows
    /// [Claude] does only for a program that has run for at least 60 s.
    /// [Claude] Not after a restart of Windows, because the Run key of the user starts the program at logon.
    fn register_restart(&self) {
        let arguments: Vec<String> = env::args().skip(1).map(|argument| quote_argument(&argument)).collect();
        let command_line = wide(arguments.join(" "));
        // SAFETY: [Claude] The command line is null-terminated, and Windows copies it.
        let result = unsafe { RegisterApplicationRestart(command_line.as_ptr(), RESTART_NO_REBOOT) };
        if result != 0 {
            (self.log)(&format!(
                "RegisterApplicationRestart failed (0x{result:08X}), so Windows won't restart the program after a crash"
            ));
        }
    }

    /// [Claude] Stops the daemon, then ends the program; for RESTART_EXIT_CODE, it starts the program again first.
    fn stop(&self, code: i32) {
        if self.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        let restarting = code == RESTART_EXIT_CODE;
        self.report(
            DaemonState::Stopping,
            if restarting { "restarting" } else { "stopping" },
        );
        // [Claude] End the program even when the daemon does not stop, such as when a job does not end.
        {
            let log = Arc::clone(&self.log);
            thread::spawn(move || {
                thread::sleep(STOP_TIMEOUT);
                log(&format!(
                    "the daemon did not stop within {} s; ending the program",
                    STOP_TIMEOUT.as_secs()
                ));
                std::process::exit(code);
            });
        }
        if let Some(daemon) = self.lock_daemon().take() {
            daemon.close(restarting);
        }
        if restarting {
            self.start_again();
        }
        (self.remove_icon)();
        (self.log)("stopped");
        std::process::exit(if restarting { 0 } else { code });
    }

    /// [Claude] Starts the program again with the arguments of this one, from its copy in the state folder; the new
    /// [Claude] program waits until this one has exited, because it needs the instance lock and the named pipe of this
    /// [Claude] one.
    fn start_again(&self) {
        let copy = self.folders.copy();
        let program = if copy.exists() {
            copy
        } else {
            crate::paths::exe().to_path_buf()
        };
        let result = Command::new(&program)
            .args(env::args_os().skip(1))
            .env(PREDECESSOR_VARIABLE, std::process::id().to_string())
            .creation_flags(DETACHED_PROCESS)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Err(error) = result {
            (self.log)(&format!("{} can't be started: {error}", program.display()));
        }
    }

    /// [Claude] Follows the connection to the MCP server from the log lines of the daemon.
    fn follow_log_line(&self, message: &str) {
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        if message.starts_with("server link connected to ") {
            self.report(DaemonState::Connected, "connected to the MCP server");
        } else if [
            "server link closed",
            "server link connection error",
            "server link can't connect",
            "server link: no pong",
        ]
        .iter()
        .any(|prefix| message.starts_with(prefix))
        {
            self.report(DaemonState::Running, NOT_CONNECTED);
        }
    }

    /// [Claude] Runs a program in the repository folder without a window and returns its exit code with the lines of
    /// [Claude] its output and its error output, together.
    fn run_tool<I, S>(&self, program: impl AsRef<OsStr>, arguments: I) -> (i32, Vec<String>)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let program = program.as_ref();
        let mut command = Command::new(program);
        command
            .args(arguments)
            .current_dir(&self.folders.repository)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // [Claude] Make git fail rather than wait for a password, because nobody would see the prompt.
            .env("GIT_TERMINAL_PROMPT", "0");
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                return (
                    -1,
                    vec![format!("{} can't be started: {error}", Path::new(program).display())],
                );
            }
        };
        let output = Mutex::new(Vec::new());
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let push = |line| output.lock().unwrap_or_else(PoisonError::into_inner).push(line);
        thread::scope(|scope| {
            scope.spawn(|| collect_lines(stdout, push));
            scope.spawn(|| collect_lines(stderr, push));
        });
        let exit_code = child.wait().ok().and_then(|status| status.code()).unwrap_or(-1);
        (exit_code, output.into_inner().unwrap_or_else(PoisonError::into_inner))
    }
}

/// [Claude] Returns `argument` quoted for a Windows command line when it needs quotes.
fn quote_argument(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '"']) {
        return argument.to_owned();
    }
    format!("\"{}\"", argument.replace('"', "\\\""))
}

/// [Claude] Calls `consume` with each line that `source` yields until it ends.
fn collect_lines(source: Option<impl Read>, consume: impl Fn(String)) {
    let Some(source) = source else {
        return;
    };
    for line in BufReader::new(source).split(b'\n').map_while(Result::ok) {
        consume(String::from_utf8_lossy(&line).trim_end_matches('\r').to_owned());
    }
}
