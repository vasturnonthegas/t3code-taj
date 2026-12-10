//! L3 scenarios: t3-server-host + t3-client against a real server. Run with `T3_L3=1`
//! (`vp run --filter @t3tools/desktop-gpui l3`); otherwise each test returns at once.
//!
//! Every scenario owns its harness: its own temp home, port and server process, so they run in
//! parallel.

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

/// 1. boot, ready, authenticated session, `server.probe`, clean stop.
#[test]
fn boot_probe_and_clean_stop() {
    let Some(h) = Harness::start() else { return };
    let pid = h.connection().pid;
    assert!(pid > 1);
    assert!(group_exists(pid), "the server group runs after boot");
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
    assert_eq!(report.pids, vec![pid]);
    assert!(
        report.leftover.is_empty(),
        "server group survived stop: {:?}",
        report.leftover
    );
    assert!(!group_exists(pid), "the captured group is gone");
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
}

/// 3. a `Replay (dev)` turn streams its thread events to completion through a typed stream.
#[test]
fn replay_turn_streams_to_completion() {
    let Some(h) = Harness::start() else { return };
    h.block_on(async {
        let session = h.session().await;
        let (project_id, _) = h.create_project(&session, "replay").await;
        let thread_id = h
            .launch_replay_thread(&session, &project_id, "Replay turn", "hello", "showcase")
            .await;

        let payload = serde_json::from_value(json!({"threadId": thread_id})).unwrap();
        let mut stream = session.stream::<OrchestrationSubscribeThread>(&payload);
        let mut saw_snapshot = false;
        let mut sequences = Vec::new();
        let mut statuses = Vec::new();
        let mut assistant_text = String::new();
        let mut completed = false;
        while !completed {
            let item = within("a thread stream item", 90, stream.next())
                .await
                .expect("thread stream ended before the turn completed")
                .expect("thread stream item");
            let item = as_json(&item);
            match item["kind"].as_str() {
                Some("snapshot") => {
                    saw_snapshot = true;
                    // The turn can finish before we subscribe.
                    completed = item["projection"]["runs"]
                        .as_array()
                        .is_some_and(|runs| runs.iter().any(|r| r["status"] == "completed"));
                    assistant_text.push_str("(snapshot)");
                }
                Some("event") => {
                    sequences.push(item["sequence"].as_u64().expect("sequence"));
                    let event = &item["event"];
                    let payload = &event["payload"];
                    match event["type"].as_str() {
                        Some("run.updated") => {
                            let status = payload["status"].as_str().unwrap_or_default().to_owned();
                            completed = status == "completed";
                            statuses.push(status);
                        }
                        Some("message.updated") if payload["role"] == "assistant" => {
                            assistant_text =
                                payload["text"].as_str().unwrap_or_default().to_owned();
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        assert!(saw_snapshot, "the stream starts with a snapshot");
        assert!(
            sequences.windows(2).all(|w| w[0] < w[1]),
            "events arrive in order: {sequences:?}"
        );
        if !sequences.is_empty() {
            assert!(
                sequences.len() >= 5,
                "a replayed turn streams many events, got {}",
                sequences.len()
            );
            assert_eq!(statuses.last().map(String::as_str), Some("completed"));
            assert!(
                !assistant_text.is_empty(),
                "the assistant message streamed text"
            );
        }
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
        let workspace = h.home().join("workspaces").join("inflight");
        std::fs::create_dir_all(&workspace).unwrap();
        let project_id = format!("inflight-{}", h.connection().pid);
        let create = serde_json::from_value(json!({
            "type": "project.create",
            "commandId": format!("cmd-{project_id}"),
            "projectId": project_id,
            "title": "inflight",
            "workspaceRoot": workspace.to_string_lossy(),
        }))
        .unwrap();
        h.proxied(index, |_, proxy| proxy.hold_replies(true));
        let writer = session.clone();
        let call = std::thread::spawn(move || {
            async_io::block_on(writer.call::<ProjectsMutate>(&create)).map(|_| ())
        });
        // Wait until the server has really applied the request (seen through the direct client).
        let applied = async {
            loop {
                let snapshot = h.shell_snapshot(&direct).await;
                if snapshot["projects"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["id"] == project_id.as_str())
                {
                    break;
                }
                async_io::Timer::after(Duration::from_millis(100)).await;
            }
        };
        within("the server applies the held request", 30, applied).await;

        h.proxied(index, |_, proxy| {
            proxy.sever();
            proxy.hold_replies(false);
        });
        let outcome = call.join().expect("call thread");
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

        // Resubscribe: the stream works again on the new session.
        first_lifecycle_item(&replacement).await;

        // Never resent: the project exists exactly once and the client reconnected once.
        async_io::Timer::after(Duration::from_millis(500)).await;
        let snapshot = h.shell_snapshot(&replacement).await;
        let count = snapshot["projects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["title"] == "inflight")
            .count();
        assert_eq!(count, 1, "the lost request was applied once, not resent");
        // One reconnect: a discovery request and one socket, nothing resent on its own.
        assert_eq!(
            h.proxied(index, |_, proxy| proxy.accepted()),
            connections_before + 2
        );
    });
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
        h.capture_pid(connection.pid);
        assert_eq!(
            connection.bearer_token, original_token,
            "the session token survives a restart"
        );
        assert!(!group_exists(old_pid), "the crashed group is gone");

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
}
