//! L3 scenarios: t3-server-host + t3-client against a real server. Run with `T3_L3=1`
//! (`vp run --filter @t3tools/desktop-gpui l3`); otherwise each test returns at once.
//!
//! Every scenario owns its harness: its own temp home, port and server process, so they run in
//! parallel.

use std::os::unix::ffi::OsStringExt;
use std::sync::mpsc;
use std::time::Duration;

use futures::StreamExt;
use serde_json::{Value, json};
use t3_client::methods::{
    FilesystemBrowse, OrchestrationSubscribeThread, ProjectsListEntries, ProjectsMutate,
    ServerGetConfig, ServerGetSettings, ServerProbe, SubscribeServerLifecycle,
};
use t3_client::{ConnectionState, RpcError, TransportError, empty_payload};
use t3_contracts::types::ServerLifecycleStreamEvent;
use t3_l3::{Harness, group_exists, within};
use t3_server_host::HostEvent;

fn as_json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("encode")
}

/// Typed lifecycle stream: the first item is the server's welcome.
async fn first_lifecycle_item(session: &t3_client::Session) -> ServerLifecycleStreamEvent {
    let mut stream = session.stream::<SubscribeServerLifecycle>(&empty_payload());
    within("a lifecycle item", 30, stream.next())
        .await
        .expect("lifecycle stream ended")
        .expect("lifecycle item")
}

/// Reads a stream until it fails or ends, skipping the items it still had buffered.
async fn until_end<S, T, E>(stream: &mut S) -> Option<RpcError<E>>
where
    S: futures::Stream<Item = Result<T, RpcError<E>>> + Unpin,
{
    loop {
        match within("the stream to end", 30, stream.next()).await {
            Some(Ok(_)) => {}
            Some(Err(error)) => return Some(error),
            None => return None,
        }
    }
}

fn assert_clean_stop(h: Harness) {
    let report = h.stop();
    assert!(
        report.leftover.is_empty(),
        "server group survived stop: {:?}",
        report.leftover
    );
    assert!(
        report.inspection_errors.is_empty(),
        "process inspection failed during stop: {:?}",
        report.inspection_errors
    );
}

/// 1. boot, ready, authenticated session, `server.probe`, clean stop.
#[test]
fn boot_probe_and_clean_stop() {
    let Some(h) = Harness::start() else { return };
    let pid = h.connection().pid;
    assert!(pid > 1);
    assert!(
        group_exists(pid).expect("inspect the server group"),
        "the server group runs after boot"
    );
    // The host proved readiness and exchanged the bootstrap token before publishing this.
    assert!(!h.connection().bearer_token.is_empty());
    assert_eq!(h.host().snapshot().active_pid, Some(pid));

    h.block_on(async {
        let session = h.session().await;
        assert!(session.is_open());
        let probe = within("probe", 30, session.call::<ServerProbe>(&empty_payload()))
            .await
            .expect("server.probe");
        assert!(
            probe.server_time.is_some(),
            "server.probe carries serverTime"
        );
    });
    assert!(matches!(
        h.client().state(),
        ConnectionState::Connected { .. }
    ));

    let report = h.stop();
    // More than one pid only when boot retried a taken port.
    assert!(report.pids.contains(&pid), "{:?}", report.pids);
    assert!(
        report.leftover.is_empty(),
        "server group survived stop: {:?}",
        report.leftover
    );
    assert!(
        report.inspection_errors.is_empty(),
        "process inspection failed during stop: {:?}",
        report.inspection_errors
    );
    assert!(
        !group_exists(pid).expect("inspect the captured group"),
        "the captured group is gone"
    );
}

/// 2. typed unary round trips (config, settings, filesystem, projects) and a typed stream.
#[test]
fn typed_unary_and_stream_round_trips() {
    let Some(h) = Harness::start() else { return };
    h.block_on(async {
        let session = h.session().await;

        let config = session
            .call::<ServerGetConfig>(&empty_payload())
            .await
            .expect("server.getConfig");
        let config = as_json(&config);
        assert_eq!(
            config["environment"]["environmentId"].as_str(),
            Some(h.environment_id())
        );

        // The settings the harness seeded come back through the typed RPC.
        let settings = session
            .call::<ServerGetSettings>(&empty_payload())
            .await
            .expect("server.getSettings");
        let settings = as_json(&settings);
        assert_eq!(
            settings["defaultModelSelection"]["instanceId"], "devReplay",
            "{settings}"
        );

        let browse = session
            .call::<FilesystemBrowse>(
                &serde_json::from_value(json!({"partialPath": format!("{}/", h.home().display())}))
                    .unwrap(),
            )
            .await
            .expect("filesystem.browse");
        assert!(
            browse.entries.iter().any(|entry| entry.name == "userdata"),
            "{:?}",
            browse.entries.iter().map(|e| &e.name).collect::<Vec<_>>()
        );

        // Projects: create one, then read it back through unary and shell-stream views.
        let (project_id, workspace) = h.create_project(&session, "typed-unary").await;
        let entries = session
            .call::<ProjectsListEntries>(
                &serde_json::from_value(json!({"cwd": workspace.to_string_lossy()})).unwrap(),
            )
            .await
            .expect("projects.listEntries");
        let paths: Vec<_> = as_json(&entries)["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["path"].as_str().map(str::to_owned))
            .collect();
        assert!(paths.contains(&"README.md".to_owned()), "{paths:?}");
        let snapshot = h.shell_snapshot(&session).await;
        let projects = snapshot["projects"].as_array().expect("projects");
        let ours: Vec<_> = projects
            .iter()
            .filter(|p| p["id"] == project_id.as_str())
            .collect();
        assert_eq!(ours.len(), 1, "exactly one project in the shell snapshot");
        assert_eq!(ours[0]["title"], "typed-unary");

        // A typed stream delivers at least one item.
        match first_lifecycle_item(&session).await {
            ServerLifecycleStreamEvent::Welcome { payload, .. } => {
                assert_eq!(payload.environment.environment_id, h.environment_id());
            }
            other => panic!("first lifecycle item is not a welcome: {}", as_json(&other)),
        }
    });
    assert_clean_stop(h);
}

/// 3. a `Replay (dev)` turn on an idle, already-subscribed thread streams its own events — a run
///    for that message reaching `completed` and an assistant message with text — through a typed
///    stream.
#[test]
fn replay_turn_streams_to_completion() {
    let Some(h) = Harness::start() else { return };
    h.block_on(async {
        let session = h.session().await;
        let (project_id, _) = h.create_project(&session, "replay").await;
        let thread_id = h
            .create_replay_thread(&session, &project_id, "Replay turn", "showcase")
            .await;

        let payload = serde_json::from_value(json!({"threadId": thread_id})).unwrap();
        let mut stream = session.stream::<OrchestrationSubscribeThread>(&payload);
        let snapshot = thread_item(&mut stream).await;
        assert_eq!(
            snapshot["kind"], "snapshot",
            "the stream starts with a snapshot"
        );
        let projection = &snapshot["projection"];
        assert_eq!(
            projection["thread"]["id"],
            thread_id.as_str(),
            "{projection}"
        );
        for idle in ["runs", "messages"] {
            assert_eq!(
                projection[idle].as_array().map(Vec::len),
                Some(0),
                "the thread is idle before the turn: {idle} in {projection}"
            );
        }

        // Only now start the turn, so every event below is streamed, not replayed in a snapshot.
        let message_id = h.send_message(&session, &thread_id, "hello").await;
        let mut sequences = Vec::new();
        let mut run_id: Option<String> = None;
        let mut assistant_text = String::new();
        loop {
            let item = thread_item(&mut stream).await;
            assert_eq!(
                item["kind"], "event",
                "only events after the snapshot: {item}"
            );
            sequences.push(item["sequence"].as_u64().expect("sequence"));
            let event = &item["event"];
            let payload = &event["payload"];
            match event["type"].as_str() {
                Some("run.created" | "run.updated")
                    if payload["userMessageId"] == message_id.as_str() =>
                {
                    run_id = payload["id"].as_str().map(str::to_owned);
                    match payload["status"].as_str() {
                        Some("completed") => break,
                        Some("failed" | "interrupted" | "cancelled" | "rolled_back") => {
                            panic!("the replay run ended badly: {payload}")
                        }
                        _ => {}
                    }
                }
                Some("message.updated")
                    if payload["role"] == "assistant"
                        && run_id.is_some()
                        && payload["runId"].as_str() == run_id.as_deref() =>
                {
                    assistant_text = payload["text"].as_str().unwrap_or_default().to_owned();
                }
                _ => {}
            }
        }
        assert!(run_id.is_some());
        assert!(
            !assistant_text.trim().is_empty(),
            "the run streamed an assistant message with text"
        );
        assert!(
            sequences.windows(2).all(|w| w[0] < w[1]),
            "events arrive in order: {sequences:?}"
        );
        // The shell stream sees the thread too.
        let snapshot = h.shell_snapshot(&session).await;
        assert!(
            snapshot["threads"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["id"] == thread_id.as_str()),
            "thread {thread_id} listed in the shell snapshot"
        );
    });
    assert_clean_stop(h);
}

async fn thread_item<S, T, E>(stream: &mut S) -> Value
where
    S: futures::Stream<Item = Result<T, E>> + Unpin,
    T: serde::Serialize,
    E: std::fmt::Debug,
{
    let item = within("a thread stream item", 90, stream.next())
        .await
        .expect("thread stream ended before the turn completed")
        .expect("thread stream item");
    as_json(&item)
}

/// 4. the socket drops mid-request and mid-stream. In-flight work resolves Lost and is never
///    resent, a new session replaces the old one, and the stream resubscribes.
#[test]
fn dropped_socket_reconnects_and_resubscribes() {
    let Some(h) = Harness::start() else { return };
    let index = h.add_proxied_client();
    h.block_on(async {
        let direct = h.session().await;
        let session = h.proxied_session_after(index, 0, 30).await;
        let first_generation = session.generation();
        let connections_before = h.proxied(index, |_, proxy| proxy.accepted());

        // A live stream on the first session.
        let mut stream = session.stream::<SubscribeServerLifecycle>(&empty_payload());
        within("first lifecycle item", 30, stream.next())
            .await
            .expect("stream open")
            .expect("item");

        // The server applies this request, but its reply is held back, then the socket drops.
        let workspace = h.fixture_dir();
        let project_id = t3_l3::uuid();
        let command_id = t3_l3::uuid();
        let create = serde_json::from_value(json!({
            "type": "project.create",
            "commandId": command_id,
            "projectId": project_id,
            "title": "inflight",
            "workspaceRoot": workspace.to_string_lossy(),
        }))
        .unwrap();
        h.proxied(index, |_, proxy| proxy.hold_replies(true));
        let (settled, outcome) = mpsc::channel();
        let writer = session.clone();
        std::thread::spawn(move || {
            let _ = settled
                .send(async_io::block_on(writer.call::<ProjectsMutate>(&create)).map(|_| ()));
        });
        // The server really applied it: the direct client's shell subscription lists it.
        h.await_project(&direct, &project_id, 30).await;

        h.proxied(index, |_, proxy| {
            proxy.sever();
            proxy.hold_replies(false);
        });
        let outcome = outcome
            .recv_timeout(Duration::from_secs(30))
            .expect("the in-flight call settles");
        assert!(
            matches!(outcome, Err(RpcError::Transport(TransportError::Lost))),
            "the in-flight call resolves Lost, got {outcome:?}"
        );
        match until_end(&mut stream).await {
            Some(RpcError::Transport(TransportError::Lost)) => {}
            other => panic!("the live stream must end Lost, got {other:?}"),
        }

        // A new session replaces the old one; the old one never serves a request again.
        let replacement = h.proxied_session_after(index, first_generation, 30).await;
        assert!(replacement.generation() > first_generation);
        assert!(!session.is_open());
        assert!(
            session.call::<ServerProbe>(&empty_payload()).await.is_err(),
            "the lost session does not move to its replacement"
        );
        replacement
            .call::<ServerProbe>(&empty_payload())
            .await
            .expect("probe on the new session");

        // Resubscribe: the stream works again on the new session. Its answer is also the barrier:
        // the proxy records client messages before forwarding them, so anything the client sent
        // on the new socket before this subscription is already recorded.
        first_lifecycle_item(&replacement).await;

        // Never resent: across both sockets the client sent this command exactly once.
        let sent = h.proxied(index, |_, proxy| {
            let errors = proxy.decode_errors();
            assert!(errors.is_empty(), "undecodable client frames: {errors:?}");
            proxy.client_messages()
        });
        let creates: Vec<_> = sent
            .iter()
            .filter(|m| {
                m.envelope["tag"] == "projects.mutate"
                    && m.envelope["payload"]["commandId"] == command_id.as_str()
            })
            .collect();
        assert_eq!(creates.len(), 1, "sent once, never resent: {creates:?}");
        let first_socket = creates[0].connection;
        assert!(
            sent.iter()
                .any(|m| m.connection > first_socket
                    && m.envelope["tag"] == "subscribeServerLifecycle"),
            "the decoder saw the replacement socket's traffic"
        );
        let snapshot = h.shell_snapshot(&replacement).await;
        let count = snapshot["projects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["id"] == project_id.as_str())
            .count();
        assert_eq!(count, 1);
        // One reconnect: a discovery request and one socket.
        assert_eq!(
            h.proxied(index, |_, proxy| proxy.accepted()),
            connections_before + 2
        );
    });
    assert_clean_stop(h);
}

/// 5. the server dies: the host reports the exit, backs off, restarts it, and the client comes back.
#[test]
fn server_crash_restarts_and_client_reconnects() {
    let Some(h) = Harness::start() else { return };
    let original_token = h.connection().bearer_token.clone();
    h.block_on(async {
        let session = h.session().await;
        let (project_id, _) = h.create_project(&session, "survivor").await;
        let first_generation = session.generation();
        let mut stream = session.stream::<SubscribeServerLifecycle>(&empty_payload());
        within("first lifecycle item", 30, stream.next())
            .await
            .expect("stream open")
            .expect("item");

        let old_pid = h.crash_server();
        let exited = h.wait_host_event(
            Duration::from_secs(30),
            |e| matches!(e, HostEvent::Exited { pid, .. } if *pid == old_pid),
        );
        let HostEvent::Exited { code, reason, .. } = exited else {
            unreachable!()
        };
        assert_eq!(code, None, "killed by a signal: {reason}");
        assert!(reason.contains("SIGKILL"), "{reason}");
        let scheduled = h.wait_host_event(Duration::from_secs(10), |e| {
            matches!(e, HostEvent::RestartScheduled { .. })
        });
        let HostEvent::RestartScheduled { attempt, delay, .. } = scheduled else {
            unreachable!()
        };
        assert_eq!((attempt, delay), (1, Duration::from_millis(500)));
        let ready = h.wait_host_event(Duration::from_secs(240), |e| {
            matches!(e, HostEvent::Ready(_))
        });
        let HostEvent::Ready(connection) = ready else {
            unreachable!()
        };
        assert_ne!(connection.pid, old_pid, "a new server process");
        assert_eq!(
            connection.bearer_token, original_token,
            "the session token survives a restart"
        );
        assert!(
            !group_exists(old_pid).expect("inspect the crashed group"),
            "the crashed group is gone"
        );

        match until_end(&mut stream).await {
            Some(RpcError::Transport(TransportError::Lost)) => {}
            other => panic!("the live stream must end Lost with the server, got {other:?}"),
        }

        let replacement = h.session_after(first_generation, 120).await;
        replacement
            .call::<ServerProbe>(&empty_payload())
            .await
            .expect("probe after restart");
        // State persisted in the home's database across the crash.
        let snapshot = h.shell_snapshot(&replacement).await;
        assert!(
            snapshot["projects"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["id"] == project_id.as_str()),
            "the project survives a crash"
        );
        first_lifecycle_item(&replacement).await;
    });
    assert_clean_stop(h);
}

/// 6. teardown treats a process-table inspection failure as a stop failure, not as a clean stop,
///    and dropping the unwinding harness cannot panic a second time.
#[test]
fn teardown_inspection_failure_is_reported_once() {
    if !t3_l3::enabled() {
        eprintln!("skipped: set T3_L3=1 to run against a real server");
        return;
    }
    let scratch = std::env::temp_dir().join(format!(
        "t3-l3-teardown-child-{}-{}",
        std::process::id(),
        t3_l3::uuid()
    ));
    let bin = scratch.join("bin");
    std::fs::create_dir_all(&bin).expect("create ps shim dir");
    let shim = bin.join("ps");
    std::fs::write(&shim, "#!/bin/sh\nexit 42\n").expect("write ps shim");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&shim).unwrap().permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&shim, permissions).unwrap();
    }

    let original_path = std::env::var_os("PATH").unwrap_or_default();
    let mut child_path = bin.clone().into_os_string().into_vec();
    child_path.push(b':');
    child_path.extend(original_path.into_vec());
    let child_path = std::ffi::OsString::from_vec(child_path);
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("teardown_inspection_failure_child_entry")
        .arg("--nocapture")
        .env("T3_L3", "1")
        .env("T3_L3_TEARDOWN_CHILD", "1")
        .env("PATH", child_path)
        .output()
        .expect("run teardown child");
    let _ = std::fs::remove_dir_all(&scratch);
    assert!(
        output.status.success(),
        "teardown child failed with {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn teardown_inspection_failure_child_entry() {
    if std::env::var_os("T3_L3_TEARDOWN_CHILD").is_none() {
        return;
    }
    let Some(h) = Harness::start() else {
        panic!("teardown child could not start its harness");
    };
    let home = h.home().to_path_buf();
    let report = h.stop();
    assert!(
        !report.inspection_errors.is_empty(),
        "the failing ps must be reported as data: {report:?}"
    );
    assert!(
        report.leftover.is_empty(),
        "server group survived stop: {:?}",
        report.leftover
    );
    assert!(
        home.is_dir(),
        "the fixture home is preserved after an inspection failure"
    );
    std::fs::remove_dir_all(&home).expect("remove the preserved fixture home");

    // An unrelated panic unwinds through Harness::drop. Drop must not retry the failing
    // inspection and panic again; when it is caught here, the fixture is still preserved.
    let Some(unrelated) = Harness::start() else {
        panic!("teardown child could not start its second harness");
    };
    let unrelated_home = unrelated.home().to_path_buf();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _harness = unrelated;
        panic!("intentional unrelated panic");
    }));
    assert!(panic.is_err(), "the intentional panic was caught");
    assert!(
        unrelated_home.is_dir(),
        "the fixture home is preserved after an unwinding panic"
    );
    std::fs::remove_dir_all(&unrelated_home).expect("remove the unwinding fixture home");
}
