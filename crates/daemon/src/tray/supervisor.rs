use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject};

use voice_control::daemon::AGENT_TOKEN_COMMAND_VARIABLE;

use super::folders::{DAEMON_EXECUTABLE, Folders, TRAY_EXECUTABLE};
use super::log_file::LogFile;

// [Claude] The exit code with which the daemon exits for `voice-control-mcp restart`.
const RESTART_EXIT_CODE: i32 = 75;
// [Claude] An attempt to start the daemon costs little, so the attempts can be frequent.
const MINIMUM_RETRY_DELAY: Duration = Duration::from_secs(1);
const MAXIMUM_RETRY_DELAY: Duration = Duration::from_secs(10);
// [Claude] A daemon that ran this long before it crashed was working, so the next crash starts the delays over.
const STABLE_RUN_DURATION: Duration = Duration::from_secs(60);
// [Claude] The daemon stops its jobs and closes its connection to the MCP server before it exits, which takes seconds.
const STOP_TIMEOUT: Duration = Duration::from_secs(20);
const NOT_CONNECTED: &str = "running, not connected to the MCP server";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonState {
    Updating,
    Running,
    Connected,
    Waiting,
    Stopping,
    Stopped,
}

#[derive(Clone, Debug)]
pub struct DaemonStatus {
    pub state: DaemonState,
    pub text: String,
}

/// [Claude] Receives each change of the state of the daemon, on the thread of the supervisor.
pub type StatusSink = Box<dyn Fn(DaemonStatus) + Send + Sync>;

/// [Claude] Runs the Voice Control MCP daemon without a console window, on a thread of its own, the way systemd runs it
/// [Claude] on Linux: it updates and builds the code of Voice Control MCP before the first start and before each start
/// [Claude] after a restart, and starts the daemon again after it exits for a restart or a crash.
/// [Claude] When a build changes the tray application itself, the supervisor stops, so that the new one can take over.
pub struct Supervisor {
    shared: Arc<Shared>,
}

struct Shared {
    folders: Folders,
    machine: Option<String>,
    log_file: Arc<LogFile>,
    status_changed: StatusSink,
    state: Mutex<SupervisorState>,
    quit_signal: Condvar,
}

#[derive(Default)]
struct SupervisorState {
    quit_time: Option<Instant>,
    // [Claude] The standard input of the running daemon; dropping it closes it, which stops the daemon.
    daemon_input: Option<ChildStdin>,
    // [Claude] The number of failed starts in a row; only the first one of a row is logged, so that the log file does
    // [Claude] not fill up while the daemon can't start, such as while another daemon runs.
    failure_count: u32,
    tray_replacement_due: bool,
}

impl Supervisor {
    pub fn new(
        folders: Folders,
        machine: Option<String>,
        log_file: Arc<LogFile>,
        status_changed: StatusSink,
    ) -> Self {
        let shared = Shared {
            folders,
            machine,
            log_file,
            status_changed,
            state: Mutex::default(),
            quit_signal: Condvar::new(),
        };
        Self {
            shared: Arc::new(shared),
        }
    }

    pub fn start(&self) {
        let shared = Arc::clone(&self.shared);
        thread::Builder::new()
            .name("supervisor".into())
            .spawn(move || shared.run())
            .expect("the thread of the supervisor can't be started");
    }

    /// [Claude] Stops the daemon as Ctrl+C would, by closing its standard input, and ends the thread, which then
    /// [Claude] reports `DaemonState::Stopped`.
    pub fn quit(&self) {
        if !self.shared.begin_quit() {
            return;
        }
        self.shared.log("tray: Quit: stopping the daemon");
        self.shared.report(DaemonState::Stopping, "stopping");
    }

    /// [Claude] Runs `voice-control-mcp restart`, which restarts the daemon once no job is busy.
    pub fn restart(&self) {
        let shared = Arc::clone(&self.shared);
        thread::spawn(move || {
            let (exit_code, output) =
                shared.run_tool(shared.folders.copy_of(DAEMON_EXECUTABLE), ["restart"]);
            let suffix = if exit_code == 0 {
                String::new()
            } else {
                format!(" (exit code {exit_code})")
            };
            shared.log(&format!("tray: Restart: {}{suffix}", output.join(" | ")));
        });
    }

    /// [Claude] Tells whether the supervisor stopped because a build changed the tray application.
    pub fn tray_replacement_due(&self) -> bool {
        self.shared.lock().tray_replacement_due
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, SupervisorState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn quitting(&self) -> bool {
        self.lock().quit_time.is_some()
    }

    /// [Claude] Closes the standard input of the daemon and wakes the supervisor; returns false when it was done
    /// [Claude] already.
    fn begin_quit(&self) -> bool {
        let mut state = self.lock();
        if state.quit_time.is_some() {
            return false;
        }
        state.quit_time = Some(Instant::now());
        state.daemon_input = None;
        self.quit_signal.notify_all();
        true
    }

    fn wait_for_quit(&self, timeout: Duration) {
        let state = self.lock();
        let _ = self
            .quit_signal
            .wait_timeout_while(state, timeout, |state| state.quit_time.is_none());
    }

    fn log(&self, message: &str) {
        self.log_file.append(message);
    }

    fn report(&self, state: DaemonState, text: impl Into<String>) {
        (self.status_changed)(DaemonStatus {
            state,
            text: text.into(),
        });
    }

    fn run(self: &Arc<Self>) {
        let mut update_needed = true;
        let mut retry_delay = MINIMUM_RETRY_DELAY;
        while !self.quitting() {
            if update_needed {
                self.report(DaemonState::Updating, "updating the code");
                self.update_code();
                update_needed = false;
                if self.quitting() {
                    break;
                }
            }
            let start_time = Instant::now();
            let exit_code = self.run_daemon();
            if self.quitting() {
                break;
            }
            if exit_code == RESTART_EXIT_CODE {
                self.log("tray: the daemon exited for a restart");
                update_needed = true;
                retry_delay = MINIMUM_RETRY_DELAY;
                self.lock().failure_count = 0;
                continue;
            }
            if start_time.elapsed() > STABLE_RUN_DURATION {
                retry_delay = MINIMUM_RETRY_DELAY;
            }
            let seconds = format!("{} s", retry_delay.as_secs());
            let failures_in_row = {
                let mut state = self.lock();
                state.failure_count += 1;
                state.failure_count
            };
            if failures_in_row == 1 {
                self.log(&format!(
                    "tray: the daemon exited with code {exit_code}; starting it again in {seconds}, then less and less \
                     often, up to every {} s, without logging the failures that follow",
                    MAXIMUM_RETRY_DELAY.as_secs()
                ));
            }
            self.report(
                DaemonState::Waiting,
                format!("exited with code {exit_code}; starting again in {seconds}"),
            );
            self.wait_for_quit(retry_delay);
            retry_delay = (retry_delay * 2).min(MAXIMUM_RETRY_DELAY);
        }
        self.log("tray: stopped");
        self.report(DaemonState::Stopped, "stopped");
    }

    /// [Claude] Brings the code up to date and builds it, so that the daemon runs what was last pushed.
    /// [Claude] Claude Code also works in this clone, which may hold uncommitted edits or unpushed commits, so the pull
    /// [Claude] only fast-forwards, and when it can't, the code is built as it is.
    fn update_code(&self) {
        let (pull_exit_code, pull_output) = self.run_tool("git", ["pull", "--ff-only"]);
        for line in &pull_output {
            self.log(&format!("tray: git pull: {line}"));
        }
        if pull_exit_code != 0 {
            self.log("tray: git pull failed; building the code as it is");
        }
        let (build_exit_code, build_output) =
            self.run_tool(cargo_program(), ["build", "--release"]);
        for line in &build_output {
            self.log(&format!("tray: cargo build: {line}"));
        }
        if build_exit_code != 0 {
            self.log("tray: cargo build failed; starting the daemon that was built before");
            return;
        }
        if self.tray_build_differs() {
            self.log("tray: cargo build changed the tray application; starting the new one");
            self.lock().tray_replacement_due = true;
            self.begin_quit();
        }
    }

    /// [Claude] Tells whether the tray application in `target\release` differs from the running one.
    fn tray_build_differs(&self) -> bool {
        let built = self.folders.built(TRAY_EXECUTABLE);
        let Ok(running) = env::current_exe() else {
            return false;
        };
        if super::is_same_file(&running, &built) {
            return false;
        }
        match (fs::read(&built), fs::read(&running)) {
            (Ok(built), Ok(running)) => built != running,
            _ => false,
        }
    }

    /// [Claude] Runs the daemon until it exits and returns its exit code, or -1 when it can't be started.
    fn run_daemon(self: &Arc<Self>) -> i32 {
        // [Claude] Copy the daemon out of `target\release` before running it, so that `cargo build` can replace the
        // [Claude] executable there while the daemon runs.
        let built = self.folders.built(DAEMON_EXECUTABLE);
        let copy = self.folders.copy_of(DAEMON_EXECUTABLE);
        if let Err(error) = fs::copy(&built, &copy)
            && self.lock().failure_count == 0
        {
            self.log(&format!(
                "tray: {} can't be copied to {}: {error}; starting the copy that is there",
                built.display(),
                copy.display()
            ));
        }
        let mut command = self.command(&copy);
        command
            .args(["daemon", "--stop-on-stdin-close"])
            .stdin(Stdio::piped());
        // [Claude] Read the agent token command from the user environment at each start, rather than take it from the
        // [Claude] environment of the tray application, because that environment is fixed when the tray application
        // [Claude] starts, and a tray application that replaces itself after a build passes the old one on.
        if let Some(value) = user_environment_variable(AGENT_TOKEN_COMMAND_VARIABLE) {
            command.env(AGENT_TOKEN_COMMAND_VARIABLE, value);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                if self.lock().failure_count == 0 {
                    self.log(&format!("tray: the daemon can't be started: {error}"));
                }
                return -1;
            }
        };
        {
            let input = child.stdin.take();
            let mut state = self.lock();
            // [Claude] Stop the daemon at once, by dropping its input, when Quit came while it was being started.
            if state.quit_time.is_none() {
                state.daemon_input = input;
            }
        }
        self.report(DaemonState::Running, NOT_CONNECTED);
        self.follow_output(&mut child);

        let mut killed = false;
        while !wait_for_exit(&child, Duration::from_secs(1)) {
            let quit_time = self.lock().quit_time;
            if !killed && quit_time.is_some_and(|quit_time| quit_time.elapsed() > STOP_TIMEOUT) {
                self.log(&format!(
                    "tray: the daemon did not stop within {} s; killing it",
                    STOP_TIMEOUT.as_secs()
                ));
                kill_process_tree(&mut child);
                killed = true;
            }
        }
        self.lock().daemon_input = None;
        child
            .wait()
            .ok()
            .and_then(|status| status.code())
            .unwrap_or(-1)
    }

    /// [Claude] Follows the output of the daemon on threads of their own until the daemon closes it.
    fn follow_output(self: &Arc<Self>, child: &mut Child) {
        let shared = Arc::clone(self);
        let stdout = child.stdout.take();
        thread::spawn(move || collect_lines(stdout, |line| shared.follow_output_line(&line)));
        // [Claude] Write what the daemon prints to its standard error to the log file, because that is where a crash,
        // [Claude] or the reason why the daemon can't start, appears; but not for a start that follows a failed one,
        // [Claude] because it most likely fails for the same reason.
        let shared = Arc::clone(self);
        let stderr = child.stderr.take();
        thread::spawn(move || {
            collect_lines(stderr, |line| {
                let state = shared.lock();
                if state.failure_count == 0 {
                    shared.log(&format!("daemon: {line}"));
                }
            });
        });
    }

    /// [Claude] Follows the connection to the MCP server from the log lines of the daemon; the daemon writes them to
    /// [Claude] the log file itself, so they aren't written again.
    fn follow_output_line(&self, line: &str) {
        // [Claude] Take the last line of a successful start as the end of a row of failed starts.
        if line.contains(" Voice Control MCP daemon listening on ") {
            let mut state = self.lock();
            if state.failure_count > 0 {
                self.log(&format!(
                    "tray: the daemon started after {} failed attempts",
                    state.failure_count
                ));
            }
            state.failure_count = 0;
        } else if line.contains(" server link connected to ") {
            self.report(DaemonState::Connected, "connected to the MCP server");
        } else if [
            " server link closed",
            " server link connection error",
            " server link can't connect",
            " server link: no pong",
        ]
        .iter()
        .any(|pattern| line.contains(pattern))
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
        let mut command = self.command(program);
        command.args(arguments).stdin(Stdio::null());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                return (
                    -1,
                    vec![format!("{} can't be started: {error}", program.display())],
                );
            }
        };
        let output = Mutex::new(Vec::new());
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        thread::scope(|scope| {
            scope.spawn(|| {
                collect_lines(stdout, |line| {
                    output
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(line)
                })
            });
            scope.spawn(|| {
                collect_lines(stderr, |line| {
                    output
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(line)
                })
            });
        });
        let exit_code = child
            .wait()
            .ok()
            .and_then(|status| status.code())
            .unwrap_or(-1);
        (
            exit_code,
            output.into_inner().unwrap_or_else(PoisonError::into_inner),
        )
    }

    fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.folders.repository)
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // [Claude] Make git fail rather than wait for a password, because nobody would see the prompt.
            .env("GIT_TERMINAL_PROMPT", "0");
        if let Some(machine) = &self.machine {
            command.env("VOICE_CONTROL_MACHINE", machine);
        }
        command
    }
}

/// [Claude] Returns a variable of the user environment (`HKCU\Environment`) as it is stored now, with the variables in
/// [Claude] it expanded, or `None` when it is missing.
fn user_environment_variable(name: &str) -> Option<String> {
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, value) = (wide("Environment"), wide(name));
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut size = 0u32;
    // SAFETY: [Claude] The strings are zero-terminated and outlive the calls; the second call writes at most `size`
    // [Claude] bytes into `buffer`, which holds that many.
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), flags, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) != 0 {
            return None;
        }
        let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
        if RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), flags, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut size) != 0 {
            return None;
        }
        let length = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..length]))
    }
}

/// [Claude] Calls `consume` with each line that `source` yields until it ends.
fn collect_lines(source: Option<impl Read>, mut consume: impl FnMut(String)) {
    let Some(source) = source else {
        return;
    };
    for line in BufReader::new(source).split(b'\n').map_while(Result::ok) {
        consume(
            String::from_utf8_lossy(&line)
                .trim_end_matches('\r')
                .to_owned(),
        );
    }
}

/// [Claude] Waits up to `timeout` for `child` to exit and tells whether it did.
fn wait_for_exit(child: &Child, timeout: Duration) -> bool {
    let milliseconds = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: [Claude] The handle belongs to `child`, which outlives the call.
    unsafe { WaitForSingleObject(child.as_raw_handle(), milliseconds) != WAIT_TIMEOUT }
}

/// [Claude] Kills `child` with the processes it started, such as the jobs of the daemon.
fn kill_process_tree(child: &mut Child) {
    let killed = Command::new("taskkill")
        .args(["/pid", &child.id().to_string(), "/t", "/f"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !killed {
        let _ = child.kill();
    }
}

/// [Claude] Returns cargo from the PATH, else from where rustup installs it, since a tray application started at logon
/// [Claude] may lack the PATH of a shell.
fn cargo_program() -> PathBuf {
    let on_path = env::var_os("PATH")
        .iter()
        .flat_map(env::split_paths)
        .map(|folder| folder.join("cargo.exe"))
        .find(|candidate| candidate.is_file());
    on_path.unwrap_or_else(|| {
        let home = env::home_dir().unwrap_or_default();
        Path::new(&home)
            .join(".cargo")
            .join("bin")
            .join("cargo.exe")
    })
}
