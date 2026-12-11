//! Starts the bundled server, authenticates, and keeps one supervised client session to it.
//!
//! Everything blocking (the server host's supervisor thread, the client's I/O thread) stays off
//! GPUI's executors; the UI receives [`BackendMsg`]s over a channel and only ever renders them.

use crate::config::AppConfig;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use std::sync::{Arc, Mutex};
use t3_client::{Auth, ConnectionState, Credential, SessionConfig, Supervisor, SupervisorConfig};
use t3_server_host::{HostEvent, ServerHost, ServerHostConfig, ServerLayout};
use url::Url;

/// What the user sees while the server comes up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerPhase {
    Starting,
    Migrating(Option<(u64, u64)>),
    Restarting {
        attempt: u32,
        reason: String,
    },
    Ready,
    /// The server could not be started or authenticated. `output` is the tail of its output.
    Failed {
        reason: String,
        output: String,
    },
}

/// Connection to the running server, handed to the UI once the host proves it ready.
#[derive(Clone)]
pub struct Link {
    pub http_base: Url,
    pub credential: Credential,
    pub supervisor: Arc<Supervisor>,
}

pub enum BackendMsg {
    Server(ServerPhase),
    Connected(Link),
    Connection(ConnectionState),
}

pub struct Backend {
    host: Arc<Mutex<Option<ServerHost>>>,
    link: Arc<Mutex<Option<Link>>>,
}

impl Backend {
    pub fn start(config: &AppConfig) -> (Backend, UnboundedReceiver<BackendMsg>) {
        let (tx, rx) = unbounded();
        let host: Arc<Mutex<Option<ServerHost>>> = Arc::default();
        let link: Arc<Mutex<Option<Link>>> = Arc::default();
        let backend = Backend {
            host: host.clone(),
            link: link.clone(),
        };

        let mut host_config = ServerHostConfig::new(
            ServerLayout::Development {
                repo_root: config.repo_root.clone(),
            },
            &config.base_dir,
        );
        host_config.node = config.node.clone();
        host_config.port = config.port;
        host_config.output_log = Some(config.base_dir.join("logs").join("gpui-server.log"));

        let launched = std::fs::create_dir_all(config.base_dir.join("logs"))
            .map_err(|e| format!("cannot create {}: {e}", config.base_dir.display()))
            .and_then(|()| ServerHost::launch(host_config).map_err(|e| e.to_string()));
        let started = match launched {
            Ok(started) => started,
            Err(reason) => {
                let _ = tx.unbounded_send(BackendMsg::Server(ServerPhase::Failed {
                    reason,
                    output: String::new(),
                }));
                return (backend, rx);
            }
        };
        // Subscribe before parking the host, then check for a connection that beat us to it.
        let events = started.events();
        let already = started.connection();
        *host.lock().unwrap() = Some(started);
        let _ = tx.unbounded_send(BackendMsg::Server(ServerPhase::Starting));

        std::thread::Builder::new()
            .name("t3-backend-events".into())
            .spawn(move || {
                let mut phase = ServerPhase::Starting;
                if let Some(connection) = already {
                    phase = ServerPhase::Ready;
                    ready(&tx, &link, &connection);
                }
                for event in events {
                    let next = next_phase(&phase, &event);
                    match event {
                        HostEvent::Ready(connection) => ready(&tx, &link, &connection),
                        HostEvent::Stopped => break,
                        _ => {
                            if let Some(next) = &next {
                                send(&tx, next.clone());
                            }
                        }
                    }
                    if let Some(next) = next {
                        phase = next;
                    }
                }
            })
            .expect("spawn backend event thread");
        (backend, rx)
    }

    /// Stops the client, then the server and its process group. Idempotent.
    pub fn shutdown(&self) {
        if let Some(link) = self
            .link
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            link.supervisor.shutdown();
        }
        if let Some(host) = self
            .host
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            host.shutdown();
        }
    }
}

/// Host events are lifecycle facts, not screen states. A startup failure stays visible through
/// the supervisor's retry noise until a server actually proves ready; a bare exit is followed by
/// `RestartScheduled` and must never flash a synthetic "attempt 0".
fn next_phase(current: &ServerPhase, event: &HostEvent) -> Option<ServerPhase> {
    let failed = matches!(current, ServerPhase::Failed { .. });
    match event {
        HostEvent::Started { .. } => (!failed).then_some(ServerPhase::Starting),
        HostEvent::DatabaseMigrationProgress(progress) => {
            if failed || matches!(current, ServerPhase::Ready) {
                None
            } else {
                Some(match progress {
                    Some(progress) => {
                        ServerPhase::Migrating(Some((progress.current, progress.total)))
                    }
                    None => ServerPhase::Starting,
                })
            }
        }
        HostEvent::Ready(_) => Some(ServerPhase::Ready),
        HostEvent::Exited { .. } | HostEvent::Stopped => None,
        HostEvent::RestartScheduled {
            attempt, reason, ..
        } => (!failed).then_some(ServerPhase::Restarting {
            attempt: *attempt,
            reason: reason.clone(),
        }),
        HostEvent::StartupFailure(failure) => Some(ServerPhase::Failed {
            reason: failure.reason.clone(),
            output: failure.output.clone(),
        }),
        HostEvent::StateDirOwned => Some(ServerPhase::Failed {
            reason: "another T3 server already owns this home".into(),
            output: String::new(),
        }),
        HostEvent::AuthFailed { reason } => Some(ServerPhase::Failed {
            reason: format!("could not sign in to the server: {reason}"),
            output: String::new(),
        }),
    }
}

fn send(tx: &UnboundedSender<BackendMsg>, phase: ServerPhase) {
    let _ = tx.unbounded_send(BackendMsg::Server(phase));
}

fn ready(
    tx: &UnboundedSender<BackendMsg>,
    link: &Mutex<Option<Link>>,
    connection: &t3_server_host::Connection,
) {
    send(tx, ServerPhase::Ready);
    let mut slot = link.lock().unwrap();
    if slot.is_some() {
        // A restarted server keeps its port and the cached token; the supervisor reconnects.
        return;
    }
    let http_base: Url = match connection.http_base_url.parse() {
        Ok(url) => url,
        Err(e) => {
            send(
                tx,
                ServerPhase::Failed {
                    reason: format!("server reported a bad address: {e}"),
                    output: String::new(),
                },
            );
            return;
        }
    };
    let credential = Credential::from(connection.bearer_token.as_str());
    let supervisor = Arc::new(Supervisor::start(SupervisorConfig::new(
        SessionConfig::new(http_base.clone(), Auth::Bearer(credential.clone())),
    )));
    let linked = Link {
        http_base,
        credential,
        supervisor: supervisor.clone(),
    };
    *slot = Some(linked.clone());
    let _ = tx.unbounded_send(BackendMsg::Connected(linked));

    let tx = tx.clone();
    std::thread::Builder::new()
        .name("t3-connection-state".into())
        .spawn(move || {
            async_io::block_on(async move {
                let mut states = supervisor.watch_state();
                let _ = tx.unbounded_send(BackendMsg::Connection(states.get()));
                while let Some(state) = states.changed().await {
                    if tx.unbounded_send(BackendMsg::Connection(state)).is_err() {
                        break;
                    }
                }
            })
        })
        .expect("spawn connection watcher");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use t3_server_host::{Connection, DatabaseMigrationProgress};

    fn failed() -> ServerPhase {
        ServerPhase::Failed {
            reason: "startup failed".into(),
            output: "output tail".into(),
        }
    }

    #[test]
    fn startup_failure_is_sticky_until_ready() {
        let failed = failed();
        assert_eq!(next_phase(&failed, &HostEvent::Started { pid: 1 }), None);
        assert_eq!(
            next_phase(
                &failed,
                &HostEvent::Exited {
                    pid: 1,
                    reason: "code=1".into(),
                    code: Some(1),
                },
            ),
            None
        );
        assert_eq!(
            next_phase(
                &failed,
                &HostEvent::RestartScheduled {
                    attempt: 2,
                    delay: Duration::from_millis(500),
                    reason: "code=1".into(),
                },
            ),
            None
        );
        assert_eq!(
            next_phase(
                &failed,
                &HostEvent::DatabaseMigrationProgress(Some(DatabaseMigrationProgress {
                    current: 1,
                    total: 2,
                })),
            ),
            None
        );
        let ready = HostEvent::Ready(Connection {
            http_base_url: "http://127.0.0.1:3773".into(),
            ws_url: "ws://127.0.0.1:3773/ws".into(),
            bearer_token: "token".into(),
            pid: 1,
        });
        assert_eq!(next_phase(&failed, &ready), Some(ServerPhase::Ready));
    }

    #[test]
    fn migration_completion_returns_to_starting_and_exit_has_no_attempt_zero() {
        let migration_done = HostEvent::DatabaseMigrationProgress(None);
        assert_eq!(
            next_phase(&ServerPhase::Migrating(Some((1, 2))), &migration_done),
            Some(ServerPhase::Starting)
        );
        assert_eq!(
            next_phase(&ServerPhase::Ready, &migration_done),
            None,
            "a stale migration completion does not pull a ready server backwards"
        );
        let exited = HostEvent::Exited {
            pid: 1,
            reason: "signal".into(),
            code: None,
        };
        assert_eq!(next_phase(&ServerPhase::Ready, &exited), None);
    }

    #[test]
    fn restart_schedule_reports_the_supervisor_attempt() {
        let event = HostEvent::RestartScheduled {
            attempt: 2,
            delay: Duration::from_millis(500),
            reason: "server exited".into(),
        };
        assert_eq!(
            next_phase(&ServerPhase::Ready, &event),
            Some(ServerPhase::Restarting {
                attempt: 2,
                reason: "server exited".into(),
            })
        );
    }
}
