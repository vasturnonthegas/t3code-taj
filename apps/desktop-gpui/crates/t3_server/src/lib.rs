//! Server sidecar supervisor (lane S1, R4 §3): Tern starts, watches and stops its own server.
//!
//! ```no_run
//! # async fn demo() -> Result<(), t3_server::ServerError> {
//! let server = t3_server::ServerHandle::start(t3_server::ServerConfig::from_env()?)?;
//! while let Ok(status) = server.status.recv().await {
//!     if let t3_server::ServerStatus::Ready { http_base } = status {
//!         // POST {http_base}oauth/token with subject_token = server.bootstrap_token_now()
//!         break;
//!     }
//! }
//! server.shutdown().await;
//! # Ok(()) }
//! ```
//!
//! - [`ServerConfig::from_env`] finds the runtime ([`ServerCommand::locate`]: `TERN_SERVER_CMD`,
//!   then the bundled `Resources/t3-runtime/t3`, then `node apps/server/src/bin.ts` from a source
//!   checkout) and the home ([`default_home`]: `TERN_T3_HOME`, then
//!   `<data dir>/Tern/t3-home`). The port is probed upward from [`DEFAULT_PORT`] on 127.0.0.1.
//! - [`ServerHandle::start`] refuses `~/.t3` and anything under it, except inside a source
//!   checkout nested there such as `~/.t3/worktrees/<repo>/<wt>/.t3/home-dev`
//!   ([`ensure_safe_home`]), then runs the supervisor on its own thread with its own tokio runtime, so callers need no
//!   runtime and may await the handle from any executor.
//! - The child gets `--bootstrap-fd 0` and one JSON line on stdin. It counts as ready only after
//!   `/.well-known/t3/environment` answers and `/.well-known/t3/desktop-readiness` returns the
//!   HMAC of a fresh challenge under this launch's secret.
//! - Output goes to `<home>/logs/server-child.log` (10 MB × 10). Exit 78 and 77 are final; other
//!   exits restart after 500 ms doubling to 10 s, and three launches in a row that end before or
//!   without staying ready publish [`ServerStatus::Failed`] with the log tail. `Failed` and
//!   `Stopped` are terminal: start a new handle to retry.
//! - [`ServerHandle::shutdown`] (and dropping the handle) sends SIGTERM, waits 5 s, then SIGKILLs.
//!   Dropping blocks the dropping thread until the child is gone.
//! - `http_base` and the bootstrap secret stay fixed across restarts, so a client's bearer
//!   exchange keeps working.

mod auth;
mod log;
mod paths;
mod supervisor;

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::oneshot;
use url::Url;

pub use auth::{BOOTSTRAP_TOKEN_WINDOW_MS, bootstrap_token, random_secret, readiness_proof};
pub use log::{LOG_FILES, LOG_MAX_BYTES, RotatingLog};
pub use paths::{
    ServerCommand, bundled_runtime, default_home, ensure_safe_home, find_dev_server_entry,
};
pub use supervisor::{
    EXIT_HOME_OWNED, EXIT_MANAGED_POLICY, MAX_CONSECUTIVE_FAILURES, READINESS_TIMEOUT,
    TERMINATE_GRACE, restart_delay,
};

/// Off the T3 Code desktop default (3773) so Tern never shadows an installed app's server.
pub const DEFAULT_PORT: u16 = 3873;
const PORT_SCAN: u16 = 100;

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("TERN_SERVER_CMD is set but empty")]
    EmptyCommand,
    #[error(
        "no server runtime found for {exe}: set TERN_SERVER_CMD, bundle Resources/t3-runtime/t3, or run from a source checkout"
    )]
    RuntimeNotFound { exe: PathBuf },
    #[error("this system has no per-user data directory; set TERN_T3_HOME")]
    NoDataDir,
    #[error("the server home must be an absolute path, got {0}")]
    RelativeHome(PathBuf),
    #[error(
        "refusing server home {home}: it is inside {protected}, which holds another installation's live database; set TERN_T3_HOME to a different directory"
    )]
    ProtectedHome { home: PathBuf, protected: PathBuf },
    #[error("no free port on 127.0.0.1 from {0} upward")]
    NoFreePort(u16),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FailureReason {
    #[error("another server already owns this data directory")]
    HomeOwnedElsewhere,
    #[error("a managed policy refused to start the server")]
    ManagedPolicy,
    #[error("the server stopped {attempts} times in a row ({last_exit})")]
    CrashLoop { attempts: u32, last_exit: String },
    #[error("the server could not be started: {0}")]
    Spawn(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerStatus {
    Starting,
    Ready {
        http_base: Url,
    },
    Restarting {
        attempt: u32,
    },
    Failed {
        reason: FailureReason,
        log_tail: String,
    },
    Stopped,
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub command: ServerCommand,
    pub home: PathBuf,
    /// First port probed; the next free one on 127.0.0.1 is used.
    pub port_start: u16,
}

impl ServerConfig {
    pub fn from_env() -> Result<Self, ServerError> {
        Ok(Self {
            command: ServerCommand::locate()?,
            home: default_home()?,
            port_start: DEFAULT_PORT,
        })
    }
}

pub struct ServerHandle {
    /// `http://127.0.0.1:<port>/`; fixed for the handle's life.
    pub http_base: Url,
    /// Every status change, in order. Unbounded; the supervisor never waits on readers.
    pub status: async_channel::Receiver<ServerStatus>,
    bootstrap_secret: Arc<str>,
    pid: Arc<AtomicU32>,
    stop: Option<oneshot::Sender<()>>,
    done: async_channel::Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl ServerHandle {
    pub fn start(config: ServerConfig) -> Result<Self, ServerError> {
        ensure_safe_home(&config.home)?;
        std::fs::create_dir_all(&config.home)?;
        let port = free_port(config.port_start)?;
        let http_base =
            Url::parse(&format!("http://127.0.0.1:{port}/")).expect("loopback URL is valid");
        let bootstrap_secret: Arc<str> = random_secret().into();
        let pid = Arc::new(AtomicU32::new(0));
        let (status_tx, status) = async_channel::unbounded();
        let (stop, stop_rx) = oneshot::channel();
        let (done_tx, done) = async_channel::bounded::<()>(1);

        let supervisor = supervisor::Supervisor {
            command: config.command,
            home: config.home,
            port,
            http_base: http_base.clone(),
            bootstrap_secret: bootstrap_secret.clone(),
            pid: pid.clone(),
            status: status_tx,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let thread = std::thread::Builder::new()
            .name("tern-server-supervisor".into())
            .spawn(move || {
                runtime.block_on(supervisor.run(stop_rx));
                drop(done_tx);
            })?;

        Ok(Self {
            http_base,
            status,
            bootstrap_secret,
            pid,
            stop: Some(stop),
            done,
            thread: Some(thread),
        })
    }

    /// The current rotating bootstrap token for `POST /oauth/token`.
    pub fn bootstrap_token_now(&self) -> String {
        bootstrap_token(&self.bootstrap_secret, unix_ms())
    }

    /// The running child's pid, if one is running.
    pub fn pid(&self) -> Option<u32> {
        Some(self.pid.load(Ordering::SeqCst)).filter(|pid| *pid != 0)
    }

    /// Stops the server (SIGTERM, 5 s grace, SIGKILL) and resolves once it has exited.
    pub async fn shutdown(mut self) {
        self.request_stop();
        let _ = self.done.recv().await;
    }

    fn request_stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn free_port(start: u16) -> Result<u16, ServerError> {
    (start..=start.saturating_add(PORT_SCAN))
        // Loopback-only binds succeed beside a wildcard listener and would steal its local clients.
        .find(|port| {
            TcpListener::bind(("0.0.0.0", *port)).is_ok()
                && TcpListener::bind(("127.0.0.1", *port)).is_ok()
        })
        .ok_or(ServerError::NoFreePort(start))
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_refuses_dot_t3_before_spawning() {
        let config = ServerConfig {
            command: ServerCommand::parse("/nonexistent/should-never-run").unwrap(),
            home: dirs::home_dir().unwrap().join(".t3"),
            port_start: 14120,
        };
        assert!(matches!(
            ServerHandle::start(config),
            Err(ServerError::ProtectedHome { .. })
        ));
    }

    #[test]
    fn free_port_skips_taken_ports() {
        let taken = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        assert_ne!(free_port(port).unwrap(), port);
    }

    fn start_shell(script: &str, home: &std::path::Path) -> ServerHandle {
        ServerHandle::start(ServerConfig {
            command: ServerCommand {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
            },
            home: home.to_owned(),
            port_start: 14120,
        })
        .unwrap()
    }

    fn statuses_until_terminal(handle: &ServerHandle) -> Vec<ServerStatus> {
        let mut seen = Vec::new();
        while let Ok(status) = handle.status.recv_blocking() {
            let terminal = matches!(status, ServerStatus::Failed { .. } | ServerStatus::Stopped);
            seen.push(status);
            if terminal {
                break;
            }
        }
        seen
    }

    #[cfg(unix)]
    #[test]
    fn exit_78_is_final_and_carries_the_log_tail() {
        let home = tempfile::tempdir().unwrap();
        let handle = start_shell("echo home is owned >&2; exit 78", home.path());
        let seen = statuses_until_terminal(&handle);
        assert_eq!(seen.len(), 2, "{seen:?}");
        let ServerStatus::Failed { reason, log_tail } = &seen[1] else {
            panic!("{seen:?}");
        };
        assert_eq!(*reason, FailureReason::HomeOwnedElsewhere);
        assert!(log_tail.contains("home is owned"));
        let log = std::fs::read_to_string(home.path().join("logs/server-child.log")).unwrap();
        assert!(log.contains("home is owned"));
    }

    #[cfg(unix)]
    #[test]
    fn crash_loop_gives_up_after_three_launches() {
        let home = tempfile::tempdir().unwrap();
        let handle = start_shell("exit 3", home.path());
        let seen = statuses_until_terminal(&handle);
        assert_eq!(
            seen[..3],
            [
                ServerStatus::Starting,
                ServerStatus::Restarting { attempt: 1 },
                ServerStatus::Restarting { attempt: 2 },
            ]
        );
        assert!(matches!(
            &seen[3],
            ServerStatus::Failed {
                reason: FailureReason::CrashLoop { attempts: 3, .. },
                ..
            }
        ));
    }

    #[test]
    fn missing_runtime_reports_failed_and_stops() {
        let home = tempfile::tempdir().unwrap();
        let handle = ServerHandle::start(ServerConfig {
            command: ServerCommand::parse("/nonexistent/tern-test-runtime").unwrap(),
            home: home.path().to_owned(),
            port_start: 14120,
        })
        .unwrap();
        assert_eq!(handle.status.recv_blocking(), Ok(ServerStatus::Starting));
        assert!(matches!(
            handle.status.recv_blocking(),
            Ok(ServerStatus::Failed {
                reason: FailureReason::Spawn(_),
                ..
            })
        ));
    }
}
