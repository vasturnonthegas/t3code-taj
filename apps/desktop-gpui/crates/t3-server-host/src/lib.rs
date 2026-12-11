//! Launches, proves, authenticates to, supervises and stops the local T3 server for the native
//! desktop client. A port of Electron's `apps/desktop/src/backend/DesktopBackendManager.ts`
//! (`makeBackendInstance`), `DesktopBackendConfiguration.ts` and `DesktopLocalEnvironmentAuth.ts`.
//! See `README.md` for the lifecycle and every deliberate difference.
//!
//! Plain blocking threads, no async runtime: one supervisor thread owns the lifecycle and talks
//! to the embedder through [`ServerHost::events`] (a channel GPUI can drain from its own
//! executor) and the blocking [`ServerHost::wait_ready`].

// `cargo build --workspace` unifies features, so t3-l3 turns `test-support` on for every member
// built with it. Packaging builds `-p` the app with `distribution`, which must never meet it.
#[cfg(all(feature = "distribution", feature = "test-support"))]
compile_error!("t3-server-host: `test-support` must not be enabled in a distribution build");

#[cfg(not(unix))]
compile_error!("t3-server-host supports macOS and Linux; Windows/WSL launch is not ported yet");

mod child;
pub mod config;
pub mod crypto;
mod http;
mod output;

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub use config::{
    ReadinessMode, ServerEntry, ServerHostConfig, ServerLayout, resolve_server_entry, select_port,
};

use child::{ExitStatus, ProcessGroup, SpawnSpec};
use config::LaunchSecrets;
pub use output::DatabaseMigrationProgress;
use output::RunOutput;

/// `INITIAL_RESTART_DELAY` / `MAX_RESTART_DELAY` (`DesktopBackendManager.ts:43-44`).
const INITIAL_RESTART_DELAY: Duration = Duration::from_millis(500);
const MAX_RESTART_DELAY: Duration = Duration::from_secs(10);
/// `STARTUP_FAILURE_RESTART_ATTEMPTS` (`DesktopBackendManager.ts:61`).
const STARTUP_FAILURE_RESTART_ATTEMPTS: u32 = 3;
/// `DEFAULT_BACKEND_TERMINATE_GRACE` (`DesktopBackendManager.ts:51`).
const TERMINATE_GRACE: Duration = Duration::from_secs(5);
/// Readiness poll interval and per-request timeout (`DesktopBackendManager.ts:48-49`).
const READINESS_INTERVAL: Duration = Duration::from_millis(100);
const READINESS_REQUEST_TIMEOUT: Duration = Duration::from_secs(1);
/// `BOOTSTRAP_TRANSIENT_RETRY_*` and the per-request timeout (`DesktopLocalEnvironmentAuth.ts:20-23`,
/// `packages/client-runtime/src/authorization/remote.ts:29`).
const TOKEN_RETRY_TIMEOUT: Duration = Duration::from_secs(60);
const TOKEN_RETRY_INTERVAL: Duration = Duration::from_millis(500);
const TOKEN_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the post-`serverReady` listener check may take; the server sends `serverReady`
/// only after HTTP is listening, so this covers a busy loop, not a slow start.
const LISTENER_PROOF_TIMEOUT: Duration = Duration::from_secs(5);
/// `SERVER_EXIT_CODE_*` (`packages/contracts/src/desktopBootstrap.ts:5-8`).
pub const SERVER_EXIT_CODE_STATE_DIR_OWNED: i32 = 78;
pub const SERVER_EXIT_CODE_MANAGED_POLICY: i32 = 77;

/// What a client needs to talk to the ready server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    /// `http://127.0.0.1:<port>`.
    pub http_base_url: String,
    /// `ws://127.0.0.1:<port>/ws`; the client appends `orchestrationProtocol` and its other query
    /// parameters (`apps/desktop-gpui/docs/wire-protocol.md` §1.1).
    pub ws_url: String,
    /// Desktop-bootstrap bearer token (`Authorization: Bearer …` on HTTP and the `/ws` upgrade).
    pub bearer_token: String,
    /// The server process this connection was proven against.
    pub pid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupFailure {
    pub reason: String,
    /// The server refused to start under this machine's managed policy (exit 77).
    pub managed_policy: bool,
    /// Tail of the run's stdout and stderr.
    pub output: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostEvent {
    Started {
        pid: u32,
    },
    Ready(Connection),
    /// Startup migration step changed; `None` clears the migration screen.
    DatabaseMigrationProgress(Option<DatabaseMigrationProgress>),
    Exited {
        pid: u32,
        reason: String,
        code: Option<i32>,
    },
    RestartScheduled {
        attempt: u32,
        delay: Duration,
        reason: String,
    },
    /// Electron's `onStartupFailure`: repeated crashes or a readiness timeout before ready.
    StartupFailure(StartupFailure),
    /// Exit 78: another server owns this T3 home. Supervision stops (Electron `onStateDirOwned`).
    StateDirOwned,
    /// The server is ready but the bootstrap exchange failed.
    AuthFailed {
        reason: String,
    },
    /// Supervision ended; no server process remains.
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub desired_running: bool,
    pub ready: bool,
    pub migration_progress: Option<DatabaseMigrationProgress>,
    pub active_pid: Option<u32>,
    pub restart_attempt: u32,
    pub restart_scheduled: bool,
    pub port: u16,
}

#[derive(Debug)]
pub enum HostError {
    Port(io::Error),
    Thread(io::Error),
    Timeout,
    Auth(String),
    StateDirOwned,
    Stopped,
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Port(error) => write!(f, "no desktop backend port is available: {error}"),
            Self::Thread(error) => write!(f, "could not start the supervisor thread: {error}"),
            Self::Timeout => f.write_str("timed out waiting for the server"),
            Self::Auth(reason) => write!(
                f,
                "failed to create the local desktop bearer session: {reason}"
            ),
            Self::StateDirOwned => f.write_str("another server owns this T3 home"),
            Self::Stopped => f.write_str("the server host has stopped"),
        }
    }
}

impl std::error::Error for HostError {}

#[derive(Default)]
struct State {
    desired_running: bool,
    ready: bool,
    migration_progress: Option<DatabaseMigrationProgress>,
    active_pid: Option<u32>,
    /// The run's group, for [`ServerHost::signal_active_group`]. Cleared with `active_pid`.
    active_group: Option<Arc<ProcessGroup>>,
    restart_attempt: u32,
    restart_scheduled: bool,
    connection: Option<Connection>,
    auth_error: Option<String>,
    state_dir_owned: bool,
    stopped: bool,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    events: Mutex<Events>,
}

#[derive(Default)]
struct Events {
    phase: Option<HostEvent>,
    subscribers: Vec<Sender<HostEvent>>,
}

impl Shared {
    fn update<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let result = f(&mut state);
        self.changed.notify_all();
        result
    }

    fn emit(&self, event: HostEvent) {
        let mut events = self.events.lock().unwrap_or_else(|e| e.into_inner());
        events
            .subscribers
            .retain(|subscriber| subscriber.send(event.clone()).is_ok());
        if !matches!(event, HostEvent::DatabaseMigrationProgress(_)) {
            events.phase = Some(event);
        }
    }
}

enum Msg {
    Stop,
    ServerReady {
        run: u64,
    },
    ReadinessTimeout {
        run: u64,
    },
    Token {
        run: u64,
        result: Result<String, String>,
    },
    Exited {
        run: u64,
        status: ExitStatus,
    },
}

/// Supervises one local server. Dropping it stops the server and waits for the process to exit.
pub struct ServerHost {
    shared: Arc<Shared>,
    commands: Sender<Msg>,
    supervisor: Option<JoinHandle<()>>,
    port: u16,
}

impl ServerHost {
    /// Selects the port, then starts supervising on a background thread and returns at once.
    /// Use [`Self::wait_ready`] or [`Self::events`] to learn when the server is usable.
    pub fn launch(config: ServerHostConfig) -> Result<Self, HostError> {
        let port = match config.port {
            Some(port) => port,
            None => select_port(config::DEFAULT_PORT).map_err(HostError::Port)?,
        };
        let home_dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        let entry = resolve_server_entry(&config.layout, &home_dir);
        let host_scope = config::read_or_create_host_scope(&config::state_dir(&config.base_dir));
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                desired_running: true,
                ..State::default()
            }),
            changed: Condvar::new(),
            events: Mutex::default(),
        });
        let (commands, inbox) = mpsc::channel();
        let supervisor = Supervisor {
            addr: SocketAddr::V4(SocketAddrV4::new(config::LOOPBACK_HOST, port)),
            env_patch: config::child_env_patch(&config, &host_scope),
            args: config::server_args(&entry, &config.base_dir),
            entry,
            // One secret per host, like Electron's per-process `secretRef` (DesktopBackendConfiguration.ts:797-816).
            bootstrap_secret: crypto::random_hex(32),
            port,
            config,
            shared: Arc::clone(&shared),
            inbox,
            outbox: commands.clone(),
            bearer_token: None,
            next_run: 0,
        };
        let supervisor = thread::Builder::new()
            .name("t3-server-host".into())
            .spawn(move || supervisor.run())
            .map_err(HostError::Thread)?;
        Ok(Self {
            shared,
            commands,
            supervisor: Some(supervisor),
            port,
        })
    }

    /// Receives the current lifecycle phase, if any, followed by new events.
    /// Migration progress is available separately in [`Self::snapshot`].
    pub fn events(&self) -> Receiver<HostEvent> {
        let (sender, receiver) = mpsc::channel();
        let mut events = self.shared.events.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(phase) = &events.phase {
            sender.send(phase.clone()).expect("receiver is still local");
        }
        events.subscribers.push(sender);
        receiver
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn snapshot(&self) -> Snapshot {
        let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        Snapshot {
            desired_running: state.desired_running,
            ready: state.ready,
            migration_progress: state.migration_progress,
            active_pid: state.active_pid,
            restart_attempt: state.restart_attempt,
            restart_scheduled: state.restart_scheduled,
            port: self.port,
        }
    }

    /// The current run's connection once it is proven ready and authenticated.
    pub fn connection(&self) -> Option<Connection> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connection
            .clone()
    }

    /// Blocks until a ready, authenticated server is available (Electron `waitForReady` plus
    /// `getBearerToken`).
    pub fn wait_ready(&self, timeout: Duration) -> Result<Connection, HostError> {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(connection) = &state.connection {
                return Ok(connection.clone());
            }
            if let Some(reason) = &state.auth_error {
                return Err(HostError::Auth(reason.clone()));
            }
            if state.state_dir_owned {
                return Err(HostError::StateDirOwned);
            }
            if state.stopped {
                return Err(HostError::Stopped);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(HostError::Timeout);
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Test support: sends `signal` to the current run's process group, but only while the host
    /// has not reaped its leader, so a recycled pgid is never hit. Returns the leader pid when the
    /// signal was delivered. The host observes the effect like any other exit.
    #[cfg(any(test, feature = "test-support"))]
    pub fn signal_active_group(&self, signal: i32) -> Option<u32> {
        let group = self
            .shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_group
            .clone()?;
        group.signal(signal).then(|| group.pid())
    }

    /// Stops supervision and waits until the server process and its group are gone.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if let Some(supervisor) = self.supervisor.take() {
            let _ = self.commands.send(Msg::Stop);
            let _ = supervisor.join();
        }
    }
}

impl Drop for ServerHost {
    fn drop(&mut self) {
        self.stop();
    }
}

enum RunEnd {
    Exited(ExitStatus),
    SpawnFailed(String),
    Stopped,
}

struct Supervisor {
    config: ServerHostConfig,
    entry: ServerEntry,
    args: Vec<std::ffi::OsString>,
    env_patch: Vec<(std::ffi::OsString, Option<std::ffi::OsString>)>,
    addr: SocketAddr,
    port: u16,
    bootstrap_secret: String,
    shared: Arc<Shared>,
    inbox: Receiver<Msg>,
    outbox: Sender<Msg>,
    /// Electron caches the bearer token for the app's lifetime (`DesktopLocalEnvironmentAuth.ts:73-82,133`);
    /// sessions live in the server's database, so a restarted server still accepts it.
    bearer_token: Option<String>,
    next_run: u64,
}

impl Supervisor {
    fn run(mut self) {
        loop {
            let output = Arc::new(RunOutput::new(Arc::clone(&self.shared)));
            let (reason, code) = if !self.entry.entry.is_file() {
                (
                    format!("missing server entry at {}", self.entry.entry.display()),
                    None,
                )
            } else {
                match self.run_once(&output) {
                    RunEnd::Stopped => break,
                    RunEnd::SpawnFailed(reason) => (reason, None),
                    RunEnd::Exited(status) => {
                        if status.code() == Some(SERVER_EXIT_CODE_STATE_DIR_OWNED) {
                            self.shared.update(|s| {
                                s.desired_running = false;
                                s.state_dir_owned = true;
                            });
                            self.shared.emit(HostEvent::StateDirOwned);
                            break;
                        }
                        (status.reason(), status.code())
                    }
                }
            };
            if !self.wait_before_restart(&reason, code, &output) {
                break;
            }
        }
        self.shared.update(|s| {
            s.desired_running = false;
            s.ready = false;
            s.connection = None;
            s.active_pid = None;
            s.active_group = None;
            s.restart_scheduled = false;
            s.stopped = true;
        });
        self.shared.emit(HostEvent::Stopped);
    }

    /// `scheduleRestart` (`DesktopBackendManager.ts:1191-1255`). Returns false if stopped meanwhile.
    fn wait_before_restart(&mut self, reason: &str, code: Option<i32>, output: &RunOutput) -> bool {
        let (attempt, delay) = self.shared.update(|s| {
            let delay = INITIAL_RESTART_DELAY
                .saturating_mul(2u32.saturating_pow(s.restart_attempt))
                .min(MAX_RESTART_DELAY);
            s.restart_attempt += 1;
            s.restart_scheduled = true;
            (s.restart_attempt, delay)
        });
        self.shared.emit(HostEvent::RestartScheduled {
            attempt,
            delay,
            reason: reason.to_owned(),
        });
        let managed_policy = code == Some(SERVER_EXIT_CODE_MANAGED_POLICY);
        if managed_policy || attempt >= STARTUP_FAILURE_RESTART_ATTEMPTS {
            self.shared.emit(HostEvent::StartupFailure(StartupFailure {
                reason: format!("The server could not start ({reason})."),
                managed_policy,
                output: output.tail(),
            }));
        }
        let deadline = Instant::now() + delay;
        loop {
            match self
                .inbox
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => return false,
                Ok(_stale) => {}
                Err(RecvTimeoutError::Timeout) => {
                    self.shared.update(|s| s.restart_scheduled = false);
                    return true;
                }
            }
        }
    }

    fn run_once(&mut self, output: &Arc<RunOutput>) -> RunEnd {
        self.next_run += 1;
        let run = self.next_run;
        // A secret per launch: only the backend started with it can pass that launch's probe.
        let readiness_secret = crypto::random_hex(32);
        let bootstrap_token =
            crypto::current_desktop_bootstrap_token(&self.bootstrap_secret, crypto::now_ms());
        let bootstrap_line = config::bootstrap_envelope(
            &self.config,
            self.port,
            &LaunchSecrets {
                bootstrap_token: &bootstrap_token,
                bootstrap_secret: &self.bootstrap_secret,
                readiness_secret: &readiness_secret,
            },
        );
        let control_channel = self.config.readiness == ReadinessMode::ControlChannel;
        let exit_outbox = self.outbox.clone();
        let spawned = child::spawn(
            SpawnSpec {
                program: self.config.node.clone(),
                args: self.args.clone(),
                cwd: self.entry.cwd.clone(),
                env_patch: self.env_patch.clone(),
                clear_env: self.config.clear_env,
                bootstrap_line,
                control_channel,
            },
            move |status| {
                let _ = exit_outbox.send(Msg::Exited { run, status });
            },
        );
        let spawned = match spawned {
            Ok(spawned) => spawned,
            Err(error) => {
                return RunEnd::SpawnFailed(format!(
                    "Failed to spawn desktop backend entry {} with {}: {error}",
                    self.entry.entry.display(),
                    self.config.node.display()
                ));
            }
        };
        let group = spawned.group;
        let pid = group.pid();
        let run_alive = Arc::new(AtomicBool::new(true));
        let run_ready = Arc::new(AtomicBool::new(false));
        self.shared.update(|s| {
            s.active_pid = Some(pid);
            s.active_group = Some(Arc::clone(&group));
            s.ready = false;
            s.connection = None;
            s.auth_error = None;
        });
        self.shared.emit(HostEvent::Started { pid });
        let log = self.open_output_log(pid);
        let (draining, drained) = mpsc::channel();
        output.drain(
            spawned.stdout,
            log.as_ref().and_then(|f| f.try_clone().ok()),
            draining.clone(),
        );
        output.drain(spawned.stderr, log, draining);

        if let Some(control) = spawned.control {
            read_control_channel(control, run, self.outbox.clone());
        } else {
            poll_readiness_proof(
                self.addr,
                readiness_secret.clone(),
                self.config.readiness_timeout,
                run,
                Arc::clone(&run_alive),
                self.outbox.clone(),
            );
        }

        let mut control_deadline =
            control_channel.then(|| Instant::now() + self.config.readiness_timeout);
        let end = loop {
            let message = match control_deadline {
                Some(deadline) if !run_ready.load(Ordering::SeqCst) => {
                    match self
                        .inbox
                        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    {
                        Ok(message) => message,
                        Err(RecvTimeoutError::Timeout) => Msg::ReadinessTimeout { run },
                        Err(RecvTimeoutError::Disconnected) => Msg::Stop,
                    }
                }
                _ => self.inbox.recv().unwrap_or(Msg::Stop),
            };
            match message {
                Msg::Stop => {
                    run_alive.store(false, Ordering::SeqCst);
                    run_ready.store(false, Ordering::SeqCst);
                    self.shared.update(|s| {
                        s.desired_running = false;
                        s.ready = false;
                        s.connection = None;
                    });
                    self.terminate(&group, run);
                    break RunEnd::Stopped;
                }
                Msg::ServerReady { run: r } if r == run && !run_ready.load(Ordering::SeqCst) => {
                    if control_channel && !verify_listener(self.addr, &readiness_secret) {
                        self.report_startup_failure(
                            "The server signalled readiness but the listener at its port did not prove it belongs to this launch.",
                            output,
                        );
                        run_alive.store(false, Ordering::SeqCst);
                        let (status, stop_requested) = self.terminate(&group, run);
                        if stop_requested {
                            self.shared.update(|s| s.desired_running = false);
                            break RunEnd::Stopped;
                        }
                        break RunEnd::Exited(status.unwrap_or(ExitStatus::Signal(libc::SIGTERM)));
                    }
                    run_ready.store(true, Ordering::SeqCst);
                    output.finish_startup();
                    // Electron resets restartAttempt on ready (DesktopBackendManager.ts:1090-1105).
                    self.shared.update(|s| {
                        s.ready = true;
                        s.restart_attempt = 0;
                    });
                    match &self.bearer_token {
                        Some(token) => self.publish(pid, token.clone()),
                        None => exchange_in_background(
                            self.addr,
                            self.bootstrap_secret.clone(),
                            self.config.client_label.clone(),
                            run,
                            Arc::clone(&run_ready),
                            self.outbox.clone(),
                        ),
                    }
                }
                Msg::ReadinessTimeout { run: r }
                    if r == run && !run_ready.load(Ordering::SeqCst) =>
                {
                    if let Some(deadline) = &mut control_deadline {
                        *deadline = Instant::now() + self.config.readiness_timeout;
                    }
                    // DesktopBackendManager.ts:1124-1142: a migrating database is slow, not stuck.
                    if !output.migrating() {
                        self.report_startup_failure(
                            "The server started but did not become ready in time.",
                            output,
                        );
                    }
                }
                Msg::Token { run: r, result } if r == run && run_ready.load(Ordering::SeqCst) => {
                    match result {
                        Ok(token) => {
                            self.bearer_token = Some(token.clone());
                            self.publish(pid, token);
                        }
                        Err(reason) => {
                            self.shared.update(|s| s.auth_error = Some(reason.clone()));
                            self.shared.emit(HostEvent::AuthFailed { reason });
                        }
                    }
                }
                Msg::Exited { run: r, status } if r == run => {
                    run_alive.store(false, Ordering::SeqCst);
                    run_ready.store(false, Ordering::SeqCst);
                    break RunEnd::Exited(status);
                }
                _stale => {}
            }
        };
        let status = match &end {
            RunEnd::Exited(status) => {
                // Pipes can still contain the final diagnostic after waitpid. Like Electron
                // (DesktopBackendManager.ts:58,763-769), don't hang on an inherited writer.
                let _ = drained.recv_timeout(Duration::from_secs(5));
                Some(*status)
            }
            _ => None,
        };
        output.finish_startup();
        self.shared.update(|s| {
            s.ready = false;
            s.connection = None;
            s.active_pid = None;
            s.active_group = None;
        });
        if let Some(status) = status {
            self.shared.emit(HostEvent::Exited {
                pid,
                reason: status.reason(),
                code: status.code(),
            });
        }
        end
    }

    fn publish(&self, pid: u32, bearer_token: String) {
        let connection = Connection {
            http_base_url: format!("http://{}", self.addr),
            ws_url: format!("ws://{}/ws", self.addr),
            bearer_token,
            pid,
        };
        self.shared.update(|s| {
            s.auth_error = None;
            s.connection = Some(connection.clone());
        });
        self.shared.emit(HostEvent::Ready(connection));
    }

    fn report_startup_failure(&self, reason: &str, output: &RunOutput) {
        self.shared.emit(HostEvent::StartupFailure(StartupFailure {
            reason: reason.to_owned(),
            managed_policy: false,
            output: output.tail(),
        }));
    }

    /// Stop sequence of Effect's spawner with `killSignal: "SIGTERM"`, `forceKillAfter: 5s`
    /// (`DesktopBackendManager.ts:524-525`, `NodeChildProcessSpawner.ts:606-633`). Returns the
    /// observed exit and whether a stop request arrived meanwhile.
    fn terminate(&self, group: &ProcessGroup, run: u64) -> (Option<ExitStatus>, bool) {
        let mut status = None;
        let mut stop_requested = false;
        let mut record = |message: Msg, status: &mut Option<ExitStatus>| match message {
            Msg::Exited { run: r, status: s } if r == run => *status = Some(s),
            Msg::Stop => stop_requested = true,
            _ => {}
        };
        if group.signal(libc::SIGTERM) {
            let deadline = Instant::now() + TERMINATE_GRACE;
            while status.is_none() {
                let remaining = deadline.saturating_duration_since(Instant::now());
                match self.inbox.recv_timeout(remaining) {
                    Ok(message) => record(message, &mut status),
                    Err(_) => break,
                }
            }
            if status.is_none() {
                group.signal(libc::SIGKILL);
            }
        }
        // SIGKILL cannot be ignored; wait for the exit so nothing is orphaned.
        while status.is_none() {
            match self.inbox.recv() {
                Ok(message) => record(message, &mut status),
                Err(_) => break,
            }
        }
        (status, stop_requested)
    }

    fn open_output_log(&self, pid: u32) -> Option<File> {
        let path = self.config.output_log.as_ref()?;
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()?;
        let _ = writeln!(
            file,
            "---- t3-server-host run pid={pid} port={} cwd={} ----",
            self.port,
            self.entry.cwd.display()
        );
        Some(file)
    }
}

fn spawn_named(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(error) = thread::Builder::new().name(name.into()).spawn(f) {
        eprintln!("t3-server-host: could not start {name}: {error}");
    }
}

/// Reads the private control channel until EOF; only `serverReady` matters to the host
/// (`DesktopBackendManager.ts:550-587`). Draining to EOF keeps the server's writes from blocking.
fn read_control_channel(control: File, run: u64, outbox: Sender<Msg>) {
    spawn_named("t3-server-control", move || {
        for line in BufReader::new(control).lines() {
            let Ok(line) = line else { return };
            let Ok(message) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
                continue;
            };
            if message["type"] == "serverReady" {
                let _ = outbox.send(Msg::ServerReady { run });
            }
        }
    });
}

enum ProofOutcome {
    Proven,
    NotListening,
    Rejected,
}

fn prove_once(addr: SocketAddr, secret: &str) -> ProofOutcome {
    let challenge = crypto::random_hex(16);
    let path = format!(
        "{}?{}={challenge}",
        crypto::DESKTOP_READINESS_PROOF_PATH,
        crypto::DESKTOP_READINESS_CHALLENGE_PARAM
    );
    match http::request(addr, "GET", &path, &[], None, READINESS_REQUEST_TIMEOUT) {
        Ok(response)
            if response.status == 200
                && crypto::is_valid_desktop_readiness_proof(secret, &challenge, &response.body) =>
        {
            ProofOutcome::Proven
        }
        Ok(_) => ProofOutcome::Rejected,
        Err(_) => ProofOutcome::NotListening,
    }
}

/// After `serverReady`, the URL credentials go to must answer this launch's challenge.
fn verify_listener(addr: SocketAddr, secret: &str) -> bool {
    let deadline = Instant::now() + LISTENER_PROOF_TIMEOUT;
    loop {
        match prove_once(addr, secret) {
            ProofOutcome::Proven => return true,
            ProofOutcome::Rejected => return false,
            ProofOutcome::NotListening if Instant::now() >= deadline => return false,
            ProofOutcome::NotListening => thread::sleep(READINESS_INTERVAL),
        }
    }
}

/// `waitForHttpReady` with a readiness probe (`DesktopBackendManager.ts:387-423`,
/// `packages/shared/src/httpReadiness.ts`): any failure or wrong proof retries until the window
/// ends, and windows repeat while the run is alive (`DesktopBackendManager.ts:710-714`).
fn poll_readiness_proof(
    addr: SocketAddr,
    secret: String,
    window: Duration,
    run: u64,
    alive: Arc<AtomicBool>,
    outbox: Sender<Msg>,
) {
    spawn_named("t3-server-readiness", move || {
        let mut window_end = Instant::now() + window;
        while alive.load(Ordering::SeqCst) {
            if let ProofOutcome::Proven = prove_once(addr, &secret) {
                let _ = outbox.send(Msg::ServerReady { run });
                return;
            }
            if Instant::now() >= window_end {
                let _ = outbox.send(Msg::ReadinessTimeout { run });
                window_end = Instant::now() + window;
            }
            thread::sleep(READINESS_INTERVAL);
        }
    });
}

/// `getBearerToken` (`DesktopLocalEnvironmentAuth.ts:73-134`): derive the current-window token,
/// then exchange it, retrying transient failures every 500 ms for up to 60 s while the run is ready.
fn exchange_in_background(
    addr: SocketAddr,
    bootstrap_secret: String,
    client_label: String,
    run: u64,
    ready: Arc<AtomicBool>,
    outbox: Sender<Msg>,
) {
    spawn_named("t3-server-auth", move || {
        let result = exchange_bootstrap_token(addr, &bootstrap_secret, &client_label, &ready);
        let _ = outbox.send(Msg::Token { run, result });
    });
}

fn exchange_bootstrap_token(
    addr: SocketAddr,
    bootstrap_secret: &str,
    client_label: &str,
    ready: &AtomicBool,
) -> Result<String, String> {
    // Secret-authenticated backends accept the current window token; the launch token may be stale.
    let credential = crypto::current_desktop_bootstrap_token(bootstrap_secret, crypto::now_ms());
    let body = http::form_urlencode(&[
        (
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        ),
        ("subject_token", &credential),
        (
            "subject_token_type",
            "urn:t3:params:oauth:token-type:environment-bootstrap",
        ),
        (
            "requested_token_type",
            "urn:ietf:params:oauth:token-type:access_token",
        ),
        ("client_label", client_label),
        ("client_device_type", "desktop"),
    ]);
    let deadline = Instant::now() + TOKEN_RETRY_TIMEOUT;
    loop {
        if !ready.load(Ordering::SeqCst) {
            return Err("the local backend is no longer ready".into());
        }
        let attempt = http::request(
            addr,
            "POST",
            "/oauth/token",
            &[("Accept", "application/json")],
            Some(http::Body {
                content_type: "application/x-www-form-urlencoded",
                bytes: body.as_bytes(),
            }),
            TOKEN_REQUEST_TIMEOUT,
        );
        let transient = match attempt {
            Ok(response) if response.status == 200 => return parse_access_token(&response.body),
            Ok(response) if matches!(response.status, 502..=504) => {
                format!("HTTP {}", response.status)
            }
            Ok(response) => return Err(format!("HTTP {}: {}", response.status, response.body)),
            Err(http::HttpError::Malformed(reason)) => return Err(reason),
            Err(error) => error.to_string(),
        };
        if Instant::now() + TOKEN_RETRY_INTERVAL >= deadline {
            return Err(format!("timed out after retrying: {transient}"));
        }
        thread::sleep(TOKEN_RETRY_INTERVAL);
    }
}

fn parse_access_token(body: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|error| format!("bad token response: {error}"))?;
    if value["token_type"] != "Bearer" {
        return Err(format!("unexpected token_type {}", value["token_type"]));
    }
    value["access_token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "token response has no access_token".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::is_running_database_migrations;

    #[test]
    fn migration_detection_matches_typescript_rules() {
        assert!(!is_running_database_migrations(""));
        assert!(is_running_database_migrations(
            "x\nRunning database migrations\n"
        ));
        assert!(is_running_database_migrations(
            "Running database migrations\nUpgrading database (1 of 3)"
        ));
        assert!(!is_running_database_migrations(
            "Running database migrations\nMigrations ran successfully"
        ));
    }

    #[test]
    fn signal_active_group_reaches_only_the_live_run() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("t3-host-signal-{}", crypto::random_hex(6)));
        std::fs::create_dir_all(root.join("apps/server/src")).unwrap();
        std::fs::write(root.join("apps/server/src/bin.ts"), "").unwrap();
        let node = root.join("fake-node");
        std::fs::write(&node, "#!/bin/sh\nread -r _ <&3\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = ServerHostConfig::new(
            ServerLayout::Development {
                repo_root: root.clone(),
            },
            root.join("home"),
        );
        config.node = node;
        // Never bound: the fake never listens, and the test ends before readiness times out.
        config.port = Some(1);
        let host = ServerHost::launch(config).unwrap();
        let events = host.events();
        let next = |accept: &dyn Fn(&HostEvent) -> bool| loop {
            let event = events.recv_timeout(Duration::from_secs(10)).unwrap();
            if accept(&event) {
                return event;
            }
        };
        let HostEvent::Started { pid } = next(&|e| matches!(e, HostEvent::Started { .. })) else {
            unreachable!()
        };
        assert_eq!(host.signal_active_group(libc::SIGKILL), Some(pid));
        let exited = next(&|e| matches!(e, HostEvent::Exited { .. }));
        assert_eq!(
            exited,
            HostEvent::Exited {
                pid,
                reason: "killed by SIGKILL".into(),
                code: None
            }
        );
        // The reaped run is unreachable; a restart has a new group or none yet.
        assert_ne!(host.signal_active_group(0), Some(pid));
        host.shutdown();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn access_token_must_be_a_bearer_token() {
        assert_eq!(
            parse_access_token(r#"{"access_token":"a.b","token_type":"Bearer"}"#),
            Ok("a.b".into())
        );
        assert!(parse_access_token(r#"{"access_token":"a.b","token_type":"DPoP"}"#).is_err());
        assert!(parse_access_token(r#"{"token_type":"Bearer"}"#).is_err());
    }
}
