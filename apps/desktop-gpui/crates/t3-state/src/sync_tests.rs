use super::*;
use crate::SyncStatus;
use futures::channel::{mpsc, oneshot};
use serde_json::json;

#[path = "../tests/support/mod.rs"]
mod fixtures;
use fixtures::{Snap, THREAD, shell_snapshot, synchronized};

#[test]
fn snapshot_decode_does_not_lock_out_readers() {
    let store = Store::new(ThreadState::new(THREAD));
    let result = apply_batch(
        &store,
        vec![Snap::new(10).build(), synchronized()],
        |items| {
            assert!(store.readable(), "snapshot decode holds the store lock");
            ThreadState::decode(items)
        },
    );
    assert!(matches!(result, Next::Continue));
    assert_eq!(store.read(|s| s.status), SyncStatus::Live);
}

#[test]
fn dropping_a_pending_history_fetch_notifies_and_allows_retry() {
    let store = Store::new(ThreadState::new(THREAD));
    let mut snap = Snap::new(10);
    snap.history = Some((Some("older"), true, 5));
    apply_batch(
        &store,
        vec![snap.build(), synchronized()],
        ThreadState::decode,
    );
    let mut load = Box::pin(load_earlier_with(&store, async |id, cursor| {
        assert_eq!((id, cursor), (THREAD, "older"));
        futures::future::pending().await
    }));
    assert!(load.as_mut().now_or_never().is_none());
    assert!(store.read(|s| s.history.loading));
    let seen = store.version();
    drop(load);
    assert!(
        !store.read(|s| s.history.loading),
        "cancel left history loading"
    );
    assert_eq!(store.version(), seen + 1);
    assert!(store.update(|s| (s.begin_history_load().is_some(), true)));
}

#[test]
fn dropping_an_obsolete_fetch_leaves_the_new_load_alone() {
    let store = Store::new(ThreadState::new(THREAD));
    let snapshot = |sequence| {
        let mut snap = Snap::new(sequence);
        snap.history = Some((Some("same-cursor"), true, 5));
        apply_batch(
            &store,
            vec![snap.build(), synchronized()],
            ThreadState::decode,
        );
    };
    snapshot(10);
    let mut old = Box::pin(load_earlier_with(&store, async |_, _| {
        futures::future::pending().await
    }));
    assert!(old.as_mut().now_or_never().is_none());
    snapshot(11);
    let mut current = Box::pin(load_earlier_with(&store, async |_, _| {
        futures::future::pending().await
    }));
    assert!(current.as_mut().now_or_never().is_none());
    let seen = store.version();
    drop(old);
    assert_eq!(store.version(), seen);
    assert!(store.read(|s| s.history.loading));
    drop(current);
    assert!(!store.read(|s| s.history.loading));
}

struct Request {
    session: u8,
    tag: &'static str,
    input: Value,
    stream: mpsc::UnboundedSender<Result<Value, RpcError<Value>>>,
}

struct Fake {
    sessions: mpsc::UnboundedSender<Option<u8>>,
    requests: mpsc::UnboundedReceiver<Request>,
    sleeps: mpsc::UnboundedReceiver<(Option<Duration>, oneshot::Sender<()>)>,
}

/// Each poll drains the driver to its next input. No executor, network, or advancing clock.
fn fake_driver<S: Subscription>(store: &Store<S>) -> (Fake, impl Future<Output = ()> + '_) {
    let (sessions, updates) = mpsc::unbounded();
    let (open, requests) = mpsc::unbounded();
    let (pause, sleeps) = mpsc::unbounded();
    let driver = drive_sessions(
        updates,
        store,
        move |&session, tag, input| {
            let (stream, rx) = mpsc::unbounded();
            open.unbounded_send(Request {
                session,
                tag,
                input: input.clone(),
                stream,
            })
            .unwrap();
            rx
        },
        move |duration| {
            let (release, wait) = oneshot::channel();
            pause.unbounded_send((duration, release)).unwrap();
            async move { wait.await.unwrap() }
        },
    );
    (
        Fake {
            sessions,
            requests,
            sleeps,
        },
        driver,
    )
}

#[test]
fn shell_resubscribes_from_its_cursor_and_stops_when_sessions_close() {
    let store = Store::new(ShellState::default());
    let (mut fake, driver) = fake_driver(&store);
    fake.sessions.unbounded_send(Some(1)).unwrap();
    let mut driver = pin!(driver);
    assert!(driver.as_mut().now_or_never().is_none());
    let first = fake.requests.try_recv().unwrap();
    assert_eq!(
        (first.session, first.tag),
        (1, "orchestration.subscribeShell")
    );
    assert!(first.input.get("afterSequence").is_none());
    first
        .stream
        .unbounded_send(Ok(shell_snapshot(7, vec![])))
        .unwrap();
    first.stream.unbounded_send(Ok(synchronized())).unwrap();
    assert!(driver.as_mut().now_or_never().is_none());
    assert_eq!(store.read(|s| s.status), SyncStatus::Live);

    fake.sessions.unbounded_send(Some(2)).unwrap();
    assert!(driver.as_mut().now_or_never().is_none());
    assert!(first.stream.is_closed());
    let second = fake.requests.try_recv().unwrap();
    assert_eq!(
        (second.session, second.input["afterSequence"].as_i64()),
        (2, Some(7))
    );
    second
        .stream
        .unbounded_send(Ok(json!({"kind":"synchronized","throughSequence":9})))
        .unwrap();
    assert!(driver.as_mut().now_or_never().is_none());
    assert_eq!(store.read(|s| s.snapshot_sequence()), Some(9));
    drop(fake.sessions);
    assert_eq!(driver.now_or_never(), Some(()));
    assert!(second.stream.is_closed());
    assert_eq!(store.read(|s| s.status), SyncStatus::Stale);
}

#[test]
fn thread_resets_failure_backoff_on_first_item_and_resumes_on_new_session() {
    let store = Store::new(ThreadState::new(THREAD));
    let (mut fake, driver) = fake_driver(&store);
    let mut driver = pin!(driver);
    fake.sessions.unbounded_send(Some(1)).unwrap();
    for (ms, send_snapshot) in [(250, false), (500, false), (250, true)] {
        assert!(driver.as_mut().now_or_never().is_none());
        let request = fake.requests.try_recv().unwrap();
        assert_eq!(
            (request.session, request.tag),
            (1, "orchestration.subscribeThread")
        );
        assert_eq!(request.input["threadId"], THREAD);
        if send_snapshot {
            request
                .stream
                .unbounded_send(Ok(Snap::new(8).build()))
                .unwrap();
            request.stream.unbounded_send(Ok(synchronized())).unwrap();
        }
        request
            .stream
            .unbounded_send(Err(RpcError::Failure(json!({"message":"retry"}))))
            .unwrap();
        assert!(driver.as_mut().now_or_never().is_none());
        let (duration, release) = fake.sleeps.try_recv().unwrap();
        assert_eq!(duration, Some(Duration::from_millis(ms)));
        if send_snapshot {
            // A replacement session interrupts even a pending retry sleep.
            fake.sessions.unbounded_send(Some(2)).unwrap();
            assert!(driver.as_mut().now_or_never().is_none());
            assert!(release.is_canceled());
        } else {
            release.send(()).unwrap();
        }
    }
    let resumed = fake.requests.try_recv().unwrap();
    assert_eq!(
        (resumed.session, resumed.input["afterSequence"].as_i64()),
        (2, Some(8))
    );
    resumed.stream.unbounded_send(Ok(synchronized())).unwrap();
    assert!(driver.as_mut().now_or_never().is_none());
    assert_eq!(store.read(|s| s.status), SyncStatus::Live);
}
