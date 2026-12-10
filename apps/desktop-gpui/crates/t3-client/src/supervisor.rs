//! Owns the single transport for one environment: connects, proves readiness, publishes the
//! live [`Session`], and replaces it on loss with packages/client-runtime's retry ladder.

use crate::error::{ConnectError, Disconnect, RpcError, TransportError};
use crate::session::{self, Auth, CallFuture, Driver, Session, SessionConfig, SessionEnd};
use crate::watch::{Watch, WatchReceiver};
use crate::{Credential, UnaryMethod, empty_payload, http, methods};
use futures::channel::mpsc;
use futures::future::BoxFuture;
use futures::{FutureExt, StreamExt};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

// packages/client-runtime/src/connection/supervisor.ts:53-96
const RETRY_BASE_DELAY_MS: f64 = 1_000.0;
const RETRY_MAX_DELAY_MS: f64 = 300_000.0;
const SESSION_LOSS_RETRY_DELAY_MS: f64 = 250.0;
const BACKOFF_RESET_AFTER: Duration = Duration::from_secs(30);
// Graceful writes are best effort. Shutdown must not inherit a long heartbeat timeout.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);

/// supervisor.ts:233-236: full jitter over the upper half of an exponential ceiling.
pub(crate) fn retry_delay(failures: u32, random: f64) -> Duration {
    let ceiling =
        (RETRY_BASE_DELAY_MS * 2f64.powi(failures.min(30) as i32 + 1)).min(RETRY_MAX_DELAY_MS);
    Duration::from_millis((ceiling / 2.0 + ceiling / 2.0 * random).round() as u64)
}

/// supervisor.ts:1784: the first loss of a live session retries within 125–250 ms.
pub(crate) fn session_loss_delay(random: f64) -> Duration {
    Duration::from_millis((SESSION_LOSS_RETRY_DELAY_MS * (0.5 + random / 2.0)).round() as u64)
}

#[derive(Debug, Clone)]
pub enum ConnectionState {
    Connecting {
        attempt: u32,
    },
    Connected {
        generation: u64,
    },
    /// Waiting `delay` before `attempt`.
    Reconnecting {
        attempt: u32,
        delay: Duration,
        last_error: ConnectError,
    },
    /// A blocked failure (auth, protocol, environment). Waits for [`Supervisor::retry`].
    Failed {
        error: ConnectError,
    },
    Closed,
}

#[derive(Debug, Clone)]
pub struct SupervisorConfig {
    pub session: SessionConfig,
    /// Fetch the environment descriptor before every attempt to verify protocol 2 and
    /// refresh `wsAckWindow` (a restarted server may be a different version).
    pub discover: bool,
    pub expected_environment_id: Option<String>,
    /// Socket open plus readiness probe (supervisor.ts:63).
    pub establish_timeout: Duration,
}

impl SupervisorConfig {
    pub fn new(session: SessionConfig) -> Self {
        SupervisorConfig {
            session,
            discover: true,
            expected_environment_id: None,
            establish_timeout: Duration::from_secs(15),
        }
    }
}

type Sleep = Arc<dyn Fn(Duration) -> BoxFuture<'static, ()> + Send + Sync>;

/// Injectable randomness and backoff sleeping, for deterministic tests.
pub struct Deps {
    pub random: Box<dyn FnMut() -> f64 + Send>,
    pub sleep: Sleep,
}

impl Default for Deps {
    fn default() -> Self {
        let mut seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64)
            | 1;
        Deps {
            random: Box::new(move || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 11) as f64 / (1u64 << 53) as f64
            }),
            sleep: Arc::new(|d| {
                async move {
                    async_io::Timer::after(d).await;
                }
                .boxed()
            }),
        }
    }
}

enum Control {
    Retry,
    Shutdown,
}

/// Handle to the I/O thread. Dropping it shuts the connection down gracefully.
pub struct Supervisor {
    state: WatchReceiver<ConnectionState>,
    session: WatchReceiver<Option<Session>>,
    control: mpsc::UnboundedSender<Control>,
}

impl Supervisor {
    pub fn start(config: SupervisorConfig) -> Self {
        Self::start_with(config, Deps::default())
    }

    pub fn start_with(config: SupervisorConfig, deps: Deps) -> Self {
        let state = Watch::new(ConnectionState::Connecting { attempt: 1 });
        let session = Watch::new(None);
        let (control, rx) = mpsc::unbounded();
        let handle = Supervisor {
            state: state.subscribe(),
            session: session.subscribe(),
            control,
        };
        std::thread::Builder::new()
            .name("t3-client-io".into())
            .spawn(move || async_io::block_on(run(config, deps, state, session, rx)))
            .expect("spawn t3-client I/O thread");
        handle
    }

    pub fn state(&self) -> ConnectionState {
        self.state.get()
    }

    pub fn watch_state(&self) -> WatchReceiver<ConnectionState> {
        self.state.clone()
    }

    /// The live session, if connected. Requests are bound to it: after a reconnect they fail
    /// rather than move to the replacement.
    pub fn session(&self) -> Option<Session> {
        self.session.get()
    }

    /// Emits each replacement session (and `None` while disconnected). Durable subscriptions
    /// resubscribe on every new session with resume input computed from their own state.
    pub fn watch_session(&self) -> WatchReceiver<Option<Session>> {
        self.session.clone()
    }

    /// Resolves with the next live session, or the blocking error that parked the supervisor.
    pub async fn connected(&self) -> Result<Session, ConnectError> {
        let mut states = self.state.clone();
        loop {
            let terminal = states
                .wait_for(|s| {
                    matches!(
                        s,
                        ConnectionState::Connected { .. }
                            | ConnectionState::Failed { .. }
                            | ConnectionState::Closed
                    )
                })
                .await;
            match terminal {
                Some(ConnectionState::Connected { .. }) => match self.session() {
                    Some(session) => return Ok(session),
                    None => {
                        states.changed().await;
                    }
                },
                Some(ConnectionState::Failed { error }) => return Err(error),
                _ => return Err(ConnectError::Transport("supervisor closed".into())),
            }
        }
    }

    /// A unary call on the current session, failing with `NotSent` while disconnected.
    pub fn call<M: UnaryMethod>(
        &self,
        payload: &M::Payload,
    ) -> impl Future<Output = Result<M::Success, RpcError<M::Error>>> + Send + 'static
    where
        CallFuture<M::Success, M::Error>: Send,
    {
        let call = self.session().map(|s| s.call::<M>(payload));
        async move {
            match call {
                Some(call) => call.await,
                None => Err(RpcError::Transport(TransportError::NotSent)),
            }
        }
    }

    /// Retry now: leaves `Failed`, or cuts a backoff wait short, and resets the ladder.
    pub fn retry(&self) {
        let _ = self.control.unbounded_send(Control::Retry);
    }

    /// Interrupts in-flight work, sends `Eof`, closes the socket, and ends the thread.
    pub fn shutdown(&self) {
        let _ = self.control.unbounded_send(Control::Shutdown);
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn establish(
    config: &SupervisorConfig,
    generation: u64,
) -> Result<(Session, Driver), ConnectError> {
    let base = &config.session.http_base;
    let mut ack_window = config.session.advertised_ack_window;
    if config.discover {
        let descriptor = http::fetch_descriptor(base).await?;
        if descriptor.orchestration_protocol_version != 2 {
            return Err(ConnectError::ProtocolIncompatible {
                detail: format!(
                    "server speaks orchestration protocol {}",
                    descriptor.orchestration_protocol_version
                ),
            });
        }
        if let Some(expected) = &config.expected_environment_id
            && *expected != descriptor.environment_id
        {
            return Err(ConnectError::EnvironmentMismatch {
                expected: expected.clone(),
                actual: descriptor.environment_id,
            });
        }
        ack_window = descriptor.ws_ack_window;
    }
    let ticket = match &config.session.auth {
        Auth::Bearer(_) => None,
        Auth::TicketFromBearer(bearer) => Some(http::mint_ws_ticket(base, bearer.expose()).await?),
        Auth::Ticket(ticket) => Some(ticket.clone()),
    };
    let (session, mut driver) = session::open(
        &config.session,
        ticket.as_ref().map(Credential::expose),
        ack_window,
        generation,
    )
    .await?;

    // Established means one RPC round trip answered, not just an open socket.
    let ready = {
        let mut probe = session
            .call::<methods::ServerProbe>(&empty_payload())
            .fuse();
        let mut socket = (&mut driver).fuse();
        let mut timeout = FutureExt::fuse(async_io::Timer::after(config.establish_timeout));
        futures::select_biased! {
            end = socket => Err(match end {
                SessionEnd::Lost(d) => ConnectError::Disconnected(d),
                SessionEnd::ClosedByClient => ConnectError::Disconnected(Disconnect::Closed),
            }),
            probed = probe => match probed {
                Ok(_) => Ok(()),
                Err(RpcError::Failure(e)) => Err(ConnectError::Permission { detail: e.message }),
                Err(e) => Err(ConnectError::Transport(format!("readiness probe: {e}"))),
            },
            _ = timeout => Err(ConnectError::Timeout("connection establishment")),
        }
    };
    ready.map(|()| (session, driver))
}

async fn run(
    config: SupervisorConfig,
    mut deps: Deps,
    state: Watch<ConnectionState>,
    live: Watch<Option<Session>>,
    mut control: mpsc::UnboundedReceiver<Control>,
) {
    let mut failures = 0u32;
    let mut backoff_failures = 0u32;
    let mut generation = 0u64;

    'supervise: loop {
        state.set(ConnectionState::Connecting {
            attempt: failures + 1,
        });
        let attempt = {
            let mut attempt = Box::pin(establish(&config, generation + 1)).fuse();
            loop {
                futures::select_biased! {
                    command = control.next() => match command {
                        Some(Control::Retry) => continue,
                        Some(Control::Shutdown) | None => break 'supervise,
                    },
                    result = attempt => break result,
                }
            }
        };

        let (error, first_loss) = match attempt {
            Ok((session, mut driver)) => {
                generation += 1;
                live.set(Some(session.clone()));
                state.set(ConnectionState::Connected { generation });
                let connected_at = Instant::now();
                let end = loop {
                    futures::select_biased! {
                        end = (&mut driver).fuse() => break end,
                        command = control.next() => match command {
                            Some(Control::Retry) => {}
                            Some(Control::Shutdown) | None => {
                                session.close();
                                futures::future::select(driver, async_io::Timer::after(SHUTDOWN_GRACE)).await;
                                break 'supervise;
                            }
                        },
                    }
                };
                live.set(None);
                drop(session);
                if connected_at.elapsed() >= BACKOFF_RESET_AFTER {
                    failures = 0;
                    backoff_failures = 0;
                }
                let disconnect = match end {
                    SessionEnd::Lost(d) => d,
                    // Someone closed the published session directly; keep the environment up.
                    SessionEnd::ClosedByClient => Disconnect::Closed,
                };
                (ConnectError::Disconnected(disconnect), failures == 0)
            }
            Err(error) if error.is_blocked() => {
                state.set(ConnectionState::Failed { error });
                match control.next().await {
                    Some(Control::Retry) => {
                        failures = 0;
                        backoff_failures = 0;
                        continue;
                    }
                    Some(Control::Shutdown) | None => break,
                }
            }
            Err(error) => (error, false),
        };

        failures += 1;
        backoff_failures += 1;
        let random = (deps.random)();
        let delay = if first_loss {
            session_loss_delay(random)
        } else {
            retry_delay(backoff_failures - 1, random)
        };
        state.set(ConnectionState::Reconnecting {
            attempt: failures + 1,
            delay,
            last_error: error,
        });
        let mut wait = (deps.sleep)(delay).fuse();
        futures::select_biased! {
            command = control.next() => match command {
                Some(Control::Retry) => {
                    failures = 0;
                    backoff_failures = 0;
                }
                Some(Control::Shutdown) | None => break 'supervise,
            },
            () = wait => {}
        }
    }
    live.set(None);
    state.set(ConnectionState::Closed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_ladder_matches_the_ts_supervisor() {
        let ms = |d: Duration| d.as_millis();
        assert_eq!(ms(session_loss_delay(0.0)), 125);
        assert_eq!(ms(session_loss_delay(1.0)), 250);
        assert_eq!(ms(retry_delay(0, 0.0)), 1_000);
        assert_eq!(ms(retry_delay(0, 1.0)), 2_000);
        assert_eq!(ms(retry_delay(1, 1.0)), 4_000);
        assert_eq!(ms(retry_delay(7, 1.0)), 256_000);
        assert_eq!(ms(retry_delay(8, 1.0)), 300_000);
        assert_eq!(ms(retry_delay(u32::MAX, 0.0)), 150_000);
    }
}
