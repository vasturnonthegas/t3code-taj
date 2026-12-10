//! Sync drivers: keep a reducer fed from its durable subscription across sessions.
//!
//! Ports `subscribeEnvironmentRpcStream` (`packages/client-runtime/src/rpc/client.ts:315-523`)
//! together with the shell's and thread's own callbacks. Each driver is a runtime-agnostic
//! future that runs until the supervisor is dropped; spawn it on any executor.

use crate::Store;
use crate::shell::{self, ShellState};
use crate::thread::{self, ThreadState};
use futures::future::{Either, select};
use futures::{FutureExt, StreamExt};
use serde_json::Value;
use std::pin::pin;
use std::time::Duration;
use t3_client::{Credential, RpcError, Session, TransportError, WatchReceiver};
use url::Url;

/// `retryExpectedFailureAfter` for both subscriptions (`shell.ts:1242`, `threads.ts:83`).
const RETRY_BASE_MS: u64 = 250;
/// `SHELL_SYNC_COMPLETION_TIMEOUT` (`shell.ts:148`).
const SHELL_SYNC_TIMEOUT: Duration = Duration::from_secs(30);
const SHELL_SYNC_ERROR: &str = "Could not synchronize environment data.";
const THREAD_SYNC_ERROR: &str = "Could not synchronize the thread.";
const HISTORY_LOAD_ERROR: &str = "Could not load earlier activity.";
/// Items already buffered on the socket are applied as one batch, like `runForEachArray`.
const MAX_BATCH: usize = 1024;

fn delay(base_ms: u64, retries: u32) -> Duration {
    Duration::from_millis(thread::retry_delay_ms(base_ms, retries))
}

/// What one subscription does with its stream; the loop around it is shared.
trait Subscription {
    const TAG: &'static str;
    const SYNC_TIMEOUT: Option<Duration>;

    /// The next attempt's input, and whether state changed.
    fn begin(&mut self) -> (Value, bool);
    fn disconnected(&mut self) -> bool;
    fn failed(&mut self, message: String) -> bool;
    fn awaiting_completion(&self) -> bool;
    fn receive(&mut self, items: Vec<Value>) -> (Next, bool);
    /// A defect or undecodable item. Returns how long to wait before resubscribing.
    fn on_defect(&mut self, defect_retries: &mut u32) -> (Duration, bool);
    /// A clean end of stream. `Some` resubscribes after that long; `None` parks.
    fn on_complete(&mut self, defect_retries: &mut u32) -> (Option<Duration>, bool);
    /// The sync watchdog fired while still waiting for the completion marker.
    fn on_sync_timeout(&mut self, defect_retries: &mut u32) -> (Duration, bool);
}

enum Next {
    Continue,
    Resubscribe(Duration),
    Defect,
}

enum End {
    Resubscribe(Duration),
    Defect,
    Complete,
    Failure(Value),
    Transport,
    Interrupted,
    SessionChanged,
    SyncTimeout,
}

impl Subscription for ShellState {
    const TAG: &'static str = "orchestration.subscribeShell";
    const SYNC_TIMEOUT: Option<Duration> = Some(SHELL_SYNC_TIMEOUT);

    fn begin(&mut self) -> (Value, bool) {
        let (input, changed) = self.begin_attempt();
        (serde_json::to_value(input).unwrap_or(Value::Null), changed)
    }
    fn disconnected(&mut self) -> bool {
        ShellState::disconnected(self)
    }
    fn failed(&mut self, _message: String) -> bool {
        self.stream_error(SHELL_SYNC_ERROR.into())
    }
    fn awaiting_completion(&self) -> bool {
        ShellState::awaiting_completion(self)
    }
    fn receive(&mut self, items: Vec<Value>) -> (Next, bool) {
        let mut decoded = Vec::with_capacity(items.len());
        for item in items {
            match shell::decode_item(item) {
                Ok(Some(item)) => decoded.push(item),
                Ok(None) => {}
                Err(_) => return (Next::Defect, false),
            }
        }
        let outcome = self.apply(decoded);
        let next = if outcome.reload {
            Next::Resubscribe(Duration::ZERO)
        } else {
            Next::Continue
        };
        (next, outcome.changed)
    }
    /// `shell.ts:1203-1207`: error, back off, reload.
    fn on_defect(&mut self, defect_retries: &mut u32) -> (Duration, bool) {
        self.invalidate_cursor();
        let changed = self.stream_error(SHELL_SYNC_ERROR.into());
        let wait = delay(RETRY_BASE_MS, *defect_retries);
        *defect_retries += 1;
        (wait, changed)
    }
    /// `shell.ts:1211-1240`: an EOF before `synchronized` reloads with an error.
    fn on_complete(&mut self, defect_retries: &mut u32) -> (Option<Duration>, bool) {
        if !self.awaiting_completion() {
            return (None, self.disconnected());
        }
        let wait = delay(RETRY_BASE_MS, *defect_retries);
        *defect_retries += 1;
        self.invalidate_cursor();
        let changed =
            self.stream_error("Environment shell subscription ended before synchronizing.".into());
        (Some(wait), changed)
    }
    /// `shell.ts:440-480`.
    fn on_sync_timeout(&mut self, defect_retries: &mut u32) -> (Duration, bool) {
        self.invalidate_cursor();
        let changed = self.stream_error("Environment shell synchronization timed out.".into());
        let wait = delay(RETRY_BASE_MS, *defect_retries);
        *defect_retries += 1;
        (wait, changed)
    }
}

impl Subscription for ThreadState {
    const TAG: &'static str = "orchestration.subscribeThread";
    const SYNC_TIMEOUT: Option<Duration> = None;

    fn begin(&mut self) -> (Value, bool) {
        let (input, changed) = self.begin_attempt();
        (serde_json::to_value(input).unwrap_or(Value::Null), changed)
    }
    fn disconnected(&mut self) -> bool {
        ThreadState::disconnected(self)
    }
    fn failed(&mut self, message: String) -> bool {
        self.stream_error(message)
    }
    fn awaiting_completion(&self) -> bool {
        ThreadState::awaiting_completion(self)
    }
    fn receive(&mut self, items: Vec<Value>) -> (Next, bool) {
        let mut decoded = Vec::with_capacity(items.len());
        for item in items {
            match thread::decode_item(item) {
                Ok(Some(item)) => decoded.push(item),
                Ok(None) => {}
                Err(_) => return (Next::Defect, false),
            }
        }
        let outcome = ThreadState::receive(self, decoded);
        let next = match outcome.resync {
            Some(ms) => Next::Resubscribe(Duration::from_millis(ms)),
            None => Next::Continue,
        };
        (next, outcome.changed)
    }
    /// `threads.ts:1608-1622`: force a snapshot; resume attempts retry at once.
    fn on_defect(&mut self, defect_retries: &mut u32) -> (Duration, bool) {
        let was_resuming = self.resuming();
        self.force_snapshot();
        if was_resuming {
            return (Duration::ZERO, false);
        }
        let wait = delay(RETRY_BASE_MS, *defect_retries);
        *defect_retries += 1;
        (wait, self.stream_error(THREAD_SYNC_ERROR.into()))
    }
    /// The thread subscription has no `onComplete`: a clean end parks until the next session.
    fn on_complete(&mut self, _: &mut u32) -> (Option<Duration>, bool) {
        (None, self.disconnected())
    }
    fn on_sync_timeout(&mut self, _: &mut u32) -> (Duration, bool) {
        (Duration::ZERO, false)
    }
}

/// Keeps `store` in sync with `orchestration.subscribeShell` until the supervisor is dropped.
pub async fn shell(sessions: WatchReceiver<Option<Session>>, store: &Store<ShellState>) {
    drive(sessions, store).await
}

/// Keeps `store` in sync with `orchestration.subscribeThread` for its thread until the
/// supervisor is dropped. Drop the future to unsubscribe.
pub async fn thread(sessions: WatchReceiver<Option<Session>>, store: &Store<ThreadState>) {
    drive(sessions, store).await
}

/// Loads one page of older history into `store` (`loadEarlier`, `threads.ts:1009-1307`).
/// Returns false when there is nothing older or a load is already running.
pub async fn load_earlier(
    store: &Store<ThreadState>,
    http_base: &Url,
    bearer: &Credential,
) -> bool {
    let Some((thread_id, cursor, generation)) = store.update(|s| {
        let started = s
            .begin_history_load()
            .map(|(cursor, generation)| (s.thread_id.clone(), cursor, generation));
        let changed = started.is_some();
        (started, changed)
    }) else {
        return false;
    };
    match crate::fetch_history_page(http_base, bearer, &thread_id, &cursor).await {
        Ok(page) => store.update(|s| {
            let applied = s.apply_history_page(&cursor, generation, page);
            (applied, applied)
        }),
        Err(_) => {
            store.update(|s| {
                let changed = s.history_load_failed(&cursor, generation, HISTORY_LOAD_ERROR.into());
                ((), changed)
            });
            false
        }
    }
}

fn is_authorization_failure(failure: &Value) -> bool {
    failure.get("_tag").and_then(Value::as_str) == Some("EnvironmentAuthorizationError")
}

fn failure_message(failure: &Value) -> String {
    failure
        .get("message")
        .and_then(Value::as_str)
        .filter(|m| !m.trim().is_empty())
        .unwrap_or(THREAD_SYNC_ERROR)
        .to_owned()
}

enum Wait {
    Elapsed,
    SessionChanged,
    Gone,
}

/// Sleeps for `duration` (forever when `None`) unless the session changes first.
async fn wait(sessions: &mut WatchReceiver<Option<Session>>, duration: Option<Duration>) -> Wait {
    let changed = pin!(sessions.changed());
    let timer = pin!(async {
        match duration {
            Some(d) if d.is_zero() => {}
            Some(d) => {
                async_io::Timer::after(d).await;
            }
            None => futures::future::pending::<()>().await,
        }
    });
    match select(changed, timer).await {
        Either::Left((Some(_), _)) => Wait::SessionChanged,
        Either::Left((None, _)) => Wait::Gone,
        Either::Right(_) => Wait::Elapsed,
    }
}

async fn drive<S: Subscription>(mut sessions: WatchReceiver<Option<Session>>, store: &Store<S>) {
    let mut defect_retries = 0u32;
    'session: loop {
        let Some(session) = sessions.get() else {
            store.update(|s| ((), s.disconnected()));
            match sessions.changed().await {
                Some(_) => continue,
                None => return,
            }
        };
        // Both counters belong to one session's attempts; neither resets on a retry
        // (`client.ts:366-372`). The expected-failure count resets on a stream's first item.
        let mut transport_retries = 0u32;
        let mut expected_retries = 0u32;
        loop {
            let input = store.update(|s| s.begin());
            let end = attempt(
                &session,
                &input,
                &mut sessions,
                store,
                &mut defect_retries,
                &mut expected_retries,
            )
            .await;
            let pause = match end {
                End::Resubscribe(wait) => Some(wait),
                End::Defect => Some(store.update(|s| s.on_defect(&mut defect_retries))),
                End::Complete => store.update(|s| s.on_complete(&mut defect_retries)),
                End::SyncTimeout => Some(store.update(|s| s.on_sync_timeout(&mut defect_retries))),
                End::Failure(failure) => {
                    store.update(|s| ((), s.failed(failure_message(&failure))));
                    // `client.ts:487-489`: an authorization failure is never retried on its own.
                    (!is_authorization_failure(&failure)).then(|| {
                        let wait = delay(RETRY_BASE_MS, expected_retries);
                        expected_retries += 1;
                        wait
                    })
                }
                End::Transport => {
                    store.update(|s| ((), s.disconnected()));
                    let wait = delay(RETRY_BASE_MS, transport_retries);
                    transport_retries += 1;
                    Some(wait)
                }
                End::Interrupted => {
                    store.update(|s| ((), s.disconnected()));
                    None
                }
                End::SessionChanged => {
                    store.update(|s| ((), s.disconnected()));
                    continue 'session;
                }
            };
            match wait(&mut sessions, pause).await {
                Wait::Elapsed => {}
                Wait::SessionChanged => {
                    store.update(|s| ((), s.disconnected()));
                    continue 'session;
                }
                Wait::Gone => return,
            }
        }
    }
}

async fn attempt<S: Subscription>(
    session: &Session,
    input: &Value,
    sessions: &mut WatchReceiver<Option<Session>>,
    store: &Store<S>,
    defect_retries: &mut u32,
    expected_retries: &mut u32,
) -> End {
    let mut stream = session.stream_raw(S::TAG, input);
    let mut watchdog = S::SYNC_TIMEOUT.map(async_io::Timer::after);
    let mut first = true;
    loop {
        let next = pin!(stream.next());
        let changed = pin!(sessions.changed());
        let timer = pin!(async {
            match watchdog.as_mut() {
                Some(timer) => {
                    timer.await;
                }
                None => futures::future::pending::<()>().await,
            }
        });
        let item = match select(next, select(changed, timer)).await {
            Either::Left((item, _)) => item,
            Either::Right((Either::Left(_), _)) => return End::SessionChanged,
            Either::Right((Either::Right(_), _)) => {
                if store.read(S::awaiting_completion) {
                    return End::SyncTimeout;
                }
                watchdog = None;
                continue;
            }
        };
        let mut batch = Vec::new();
        let mut end = None;
        let mut pending = Some(item);
        while let Some(item) = pending.take() {
            match item {
                Some(Ok(value)) => {
                    batch.push(value);
                    if batch.len() < MAX_BATCH {
                        pending = stream.next().now_or_never();
                    }
                }
                Some(Err(error)) => end = Some(classify(error)),
                None => end = Some(End::Complete),
            }
        }
        if !batch.is_empty() {
            if first {
                first = false;
                *expected_retries = 0;
            }
            match store.update(|s| s.receive(batch)) {
                Next::Continue => *defect_retries = 0,
                Next::Resubscribe(wait) => return End::Resubscribe(wait),
                Next::Defect => return End::Defect,
            }
        }
        if let Some(end) = end {
            return end;
        }
    }
}

fn classify(error: RpcError<Value>) -> End {
    match error {
        RpcError::Failure(failure) => End::Failure(failure),
        RpcError::Defect(_)
        | RpcError::Codec { .. }
        | RpcError::Transport(TransportError::ProtocolDefect(_)) => End::Defect,
        RpcError::Interrupted => End::Interrupted,
        RpcError::Transport(_) => End::Transport,
    }
}
