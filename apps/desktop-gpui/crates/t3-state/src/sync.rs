//! Sync drivers: keep a reducer fed from its durable subscription across sessions.
//!
//! Ports `subscribeEnvironmentRpcStream` (`packages/client-runtime/src/rpc/client.ts:315-523`)
//! together with the shell's and thread's own callbacks. Each driver is a runtime-agnostic
//! future that runs until the supervisor is dropped; spawn it on any executor.

use crate::Store;
use crate::shell::{self, ShellState};
use crate::thread::{self, ThreadState};
use futures::future::{Either, select};
use futures::{FutureExt, Stream, StreamExt, stream};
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
    type Item;
    const TAG: &'static str;
    const SYNC_TIMEOUT: Option<Duration>;

    /// The next attempt's input, and whether state changed.
    fn begin(&mut self) -> (Value, bool);
    fn disconnected(&mut self) -> bool;
    fn failed(&mut self, message: String) -> bool;
    fn awaiting_completion(&self) -> bool;
    fn decode(items: Vec<Value>) -> Result<Vec<Self::Item>, ()>;
    fn receive(&mut self, items: Vec<Self::Item>) -> (Next, bool);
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
    Gone,
    SyncTimeout,
}

impl Subscription for ShellState {
    type Item = shell::PreparedItem;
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
    fn decode(items: Vec<Value>) -> Result<Vec<Self::Item>, ()> {
        items
            .into_iter()
            .filter_map(|item| shell::decode_item(item).transpose())
            .map(|item| item.map(Self::Item::from))
            .collect::<Result<_, _>>()
            .map_err(|_| ())
    }
    fn receive(&mut self, items: Vec<Self::Item>) -> (Next, bool) {
        let outcome = self.apply_prepared(items);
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
    type Item = thread::ThreadItem;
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
    fn decode(items: Vec<Value>) -> Result<Vec<Self::Item>, ()> {
        items
            .into_iter()
            .filter_map(|item| thread::decode_item(item).transpose())
            .collect::<Result<_, _>>()
            .map_err(|_| ())
    }
    fn receive(&mut self, items: Vec<Self::Item>) -> (Next, bool) {
        let outcome = ThreadState::receive(self, items);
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
    load_earlier_with(store, async |thread_id: &str, cursor: &str| {
        crate::fetch_history_page(http_base, bearer, thread_id, cursor).await
    })
    .await
}

async fn load_earlier_with(
    store: &Store<ThreadState>,
    fetch: impl AsyncFnOnce(&str, &str) -> Result<thread::HistoryPage, String>,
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
    let mut guard = HistoryLoad {
        store,
        cursor: &cursor,
        generation,
        armed: true,
    };
    let result = fetch(&thread_id, &cursor).await;
    guard.armed = false;
    match result {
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

struct HistoryLoad<'a> {
    store: &'a Store<ThreadState>,
    cursor: &'a str,
    generation: u64,
    armed: bool,
}

impl Drop for HistoryLoad<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.store
                .update(|s| ((), s.cancel_history_load(self.cursor, self.generation)));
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

async fn wait(duration: Option<Duration>) {
    match duration {
        Some(d) if d.is_zero() => {}
        Some(d) => {
            async_io::Timer::after(d).await;
        }
        None => futures::future::pending().await,
    }
}

async fn drive<S: Subscription>(mut sessions: WatchReceiver<Option<Session>>, store: &Store<S>) {
    // Unlike get(), wait_for observes the current value and marks its version seen atomically.
    let first = sessions.wait_for(|_| true).await;
    let updates = stream::unfold(
        sessions,
        |mut rx| async move { Some((rx.changed().await?, rx)) },
    );
    drive_sessions(
        stream::iter(first).chain(updates),
        store,
        Session::stream_raw,
        wait,
    )
    .await;
}

async fn drive_sessions<S: Subscription, T, R, F>(
    sessions: impl Stream<Item = Option<T>>,
    store: &Store<S>,
    subscribe: impl Fn(&T, &'static str, &Value) -> R,
    sleep: impl Fn(Option<Duration>) -> F,
) where
    R: Stream<Item = Result<Value, RpcError<Value>>> + Unpin,
    F: Future<Output = ()>,
{
    let mut sessions = pin!(sessions.peekable());
    let mut defect_retries = 0u32;
    'session: while let Some(session) = sessions.next().await {
        let Some(session) = session else {
            store.update(|s| ((), s.disconnected()));
            continue;
        };
        // Both counters belong to one session's attempts; neither resets on a retry
        // (`client.ts:366-372`). The expected-failure count resets on a stream's first item.
        let mut transport_retries = 0u32;
        let mut expected_retries = 0u32;
        loop {
            let input = store.update(|s| s.begin());
            let end = attempt(
                subscribe(&session, S::TAG, &input),
                sessions.as_mut().peek().map(|update| update.is_some()),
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
                End::Gone => break 'session,
            };
            match select(sessions.as_mut().peek(), pin!(sleep(pause))).await {
                Either::Right(_) => {}
                Either::Left((Some(_), _)) => {
                    store.update(|s| ((), s.disconnected()));
                    continue 'session;
                }
                Either::Left((None, _)) => break 'session,
            }
        }
    }
    store.update(|s| ((), s.disconnected()));
}

async fn attempt<S: Subscription>(
    mut stream: impl Stream<Item = Result<Value, RpcError<Value>>> + Unpin,
    session_changed: impl Future<Output = bool>,
    store: &Store<S>,
    defect_retries: &mut u32,
    expected_retries: &mut u32,
) -> End {
    let mut changed = pin!(session_changed);
    let mut watchdog = S::SYNC_TIMEOUT.map(async_io::Timer::after);
    let mut first = true;
    loop {
        let next = pin!(stream.next());
        let timer = pin!(async {
            match watchdog.as_mut() {
                Some(timer) => {
                    timer.await;
                }
                None => futures::future::pending::<()>().await,
            }
        });
        let item = match select(changed.as_mut(), select(next, timer)).await {
            Either::Left((true, _)) => return End::SessionChanged,
            Either::Left((false, _)) => return End::Gone,
            Either::Right((Either::Left((item, _)), _)) => item,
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
            match apply_batch(store, batch, S::decode) {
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

fn apply_batch<S: Subscription>(
    store: &Store<S>,
    items: Vec<Value>,
    decode: impl FnOnce(Vec<Value>) -> Result<Vec<S::Item>, ()>,
) -> Next {
    match decode(items) {
        Ok(items) => store.update(|s| s.receive(items)),
        Err(()) => Next::Defect,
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

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;
