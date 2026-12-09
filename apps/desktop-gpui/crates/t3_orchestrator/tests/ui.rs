//! T1: the orchestrator view's create and exists states, its sessions strip and wake rows.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, base::Root, px, size};
use serde_json::{Value, json};
use t3_orchestrator::{OrchestratorView, Phase};
use t3_state::{AppState, Route, ThreadId, apply_shell_item};

fn config(pointer: Value) -> Value {
    json!({
        "providers": [
            {"instanceId": "claude", "driver": "claudeAgent", "enabled": true, "status": "ready",
                "displayName": "Claude", "auth": {"status": "authenticated", "email": "me@example.dev"},
                "models": [{"slug": "opus", "name": "Opus"},
                    {"slug": "haiku", "name": "Haiku", "isDefault": true}]},
            {"instanceId": "codex", "driver": "codex", "enabled": true, "status": "ready",
                "displayName": "Codex", "models": [{"slug": "gpt", "name": "GPT", "isDefault": true}]},
            {"instanceId": "replay", "driver": "acpRegistry", "enabled": true, "status": "ready",
                "displayName": "Replay (dev)", "models": [{"slug": "showcase", "name": "Showcase"}]},
        ],
        "settings": {"orchestrator": {"threadId": pointer, "workerModelSelection":
            {"instanceId": "replay", "model": "showcase"}}},
    })
}

fn thread(id: &str, title: &str, extra: Value) -> Value {
    let mut row = json!({"id": id, "projectId": "p1", "title": title, "status": "idle",
        "latestRunId": null, "activeRunId": null, "pendingRuntimeRequest": null,
        "providerInstanceId": "replay", "lineage": {"rootThreadId": id},
        "updatedAt": "2026-12-09T10:00:00.000Z"});
    for (key, value) in extra.as_object().into_iter().flatten() {
        row[key] = value.clone();
    }
    row
}

fn open(
    cx: &mut TestAppContext,
    pointer: Value,
    threads: Vec<Value>,
) -> (Entity<AppState>, Entity<OrchestratorView>, AnyWindowHandle) {
    cx.update(|cx| {
        t3_ui::init(cx);
        t3_chat::init(cx);
        t3_orchestrator::init(cx);
    });
    let state = cx.update(t3_state::new_app_state);
    state.update(cx, |state, cx| {
        let snapshot = json!({"kind": "snapshot", "snapshot": {"snapshotSequence": 1,
            "projects": [{"id": "p1", "title": "Scratch"}], "threads": threads,
            "archivedThreads": []}});
        apply_shell_item(&mut state.projects, &mut state.threads, &snapshot);
        state.server_config = Some(config(pointer));
        state.navigate(Route::Orchestrator, cx);
    });
    let mut view = None;
    let handle = cx.open_window(size(px(1200.), px(800.)), {
        let state = state.clone();
        |window, cx| {
            let orchestrator = cx.new(|cx| OrchestratorView::new(state, window, cx));
            view = Some(orchestrator.clone());
            Root::new(orchestrator, window, cx)
        }
    });
    (state, view.expect("view"), handle.into())
}

fn frame(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    f: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App),
) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn no_orchestrator_offers_claude_and_codex_hosts_at_full_access(cx: &mut TestAppContext) {
    let (_state, view, handle) = open(cx, Value::Null, vec![]);
    let phase = cx.update(|cx| view.read(cx).phase(cx));
    assert_eq!(phase, Phase::Create { replaced: false });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("orchestrator.create-state").is_some());
        assert!(window.try_find("orchestrator.replaced").is_none());
        assert!(window.try_find("orchestrator.host-claude").is_some());
        assert!(window.try_find("orchestrator.host-codex").is_some());
        assert!(window.try_find("orchestrator.host-replay").is_none());
        assert!(window.find("orchestrator.mode-full-access").selected() == Some(true));
        assert!(window.find("orchestrator.model-haiku").selected() == Some(true));
        window.click("orchestrator.host-codex", cx);
        window.render_frame(cx);
        assert!(window.find("orchestrator.model-gpt").selected() == Some(true));
        assert!(window.try_find("orchestrator.model-haiku").is_none());
        // No server in T1: the ensure call says so inline instead of failing silently.
        window.click("orchestrator.create", cx);
        window.render_frame(cx);
        assert!(window.try_find("orchestrator.error").is_some());
    });
}

#[gpui_kit::test]
fn archived_pointer_reads_as_no_orchestrator(cx: &mut TestAppContext) {
    let (_state, view, handle) = open(cx, json!("orc"), vec![thread("w1", "Worker", json!({}))]);
    let phase = cx.update(|cx| view.read(cx).phase(cx));
    assert_eq!(phase, Phase::Create { replaced: true });
    frame(cx, handle, |window, _| {
        assert!(window.try_find("orchestrator.replaced").is_some());
    });
}

#[gpui_kit::test]
fn existing_orchestrator_embeds_its_chat_beside_watched_sessions(cx: &mut TestAppContext) {
    let watchers = json!([{"threadId": "orc", "since": "2026-12-09T09:00:00.000Z"}]);
    let (state, view, handle) = open(
        cx,
        json!("orc"),
        vec![
            thread("orc", "Orchestrator", json!({})),
            thread(
                "w1",
                "Say hello",
                json!({"watchers": watchers, "status": "running", "activeRunId": "r1"}),
            ),
            thread(
                "w2",
                "Fix the build",
                json!({"watchers": watchers, "status": "completed", "latestRunId": "r2"}),
            ),
            thread(
                "w3",
                "Answer me",
                json!({"watchers": watchers, "pendingRuntimeRequest": {"id": "q", "kind": "user_input"}}),
            ),
            thread("other", "Not watched", json!({"status": "running"})),
        ],
    );
    let chat = cx.update(|cx| view.read(cx).chat().cloned()).expect("chat");
    let timeline = chat.read_with(cx, |chat, _| chat.timeline.clone());
    let open_thread = timeline.read_with(cx, |timeline, _| timeline.thread().cloned());
    assert_eq!(open_thread, Some(ThreadId("orc".into())));
    frame(cx, handle, |window, cx| {
        assert_eq!(
            window.find("chat.title").label(),
            Some("Orchestrator. Rename thread")
        );
        assert_eq!(
            window.find("orchestrator.session-w1").label(),
            Some("Say hello, Running")
        );
        assert_eq!(
            window.find("orchestrator.session-w2").label(),
            Some("Fix the build, Done")
        );
        assert!(window.try_find("orchestrator.session-other").is_none());
        assert_eq!(
            window.find("orchestrator.needs-you").label(),
            Some("1 needs you")
        );
        assert_eq!(
            window.find("orchestrator.worker-hint").label(),
            Some("Workers default to Replay (dev) · Showcase")
        );
        let chat = window.find("timeline.root").bounds();
        let sessions = window.find("orchestrator.sessions").bounds();
        assert!(chat.right() <= sessions.left(), "{chat:?} {sessions:?}");
        let composer = window.find("composer.send").bounds();
        let hint = window.find("orchestrator.worker-hint").bounds();
        assert!(composer.bottom() <= hint.top(), "{composer:?} {hint:?}");
        window.click("orchestrator.session-w1", cx);
    });
    let route = cx.update(|cx| state.read(cx).route.clone());
    assert_eq!(route, Route::Thread(ThreadId("w1".into())));
    let open_thread = timeline.read_with(cx, |timeline, _| timeline.thread().cloned());
    assert_eq!(open_thread, None, "the pinned chat closes off its route");
}

#[gpui_kit::test]
fn remove_asks_first_and_reports_a_failed_call(cx: &mut TestAppContext) {
    let (_state, _view, handle) = open(
        cx,
        json!("orc"),
        vec![thread("orc", "Orchestrator", json!({}))],
    );
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("orchestrator.sessions-empty").is_some());
        window.click("orchestrator.menu", cx);
        window.render_frame(cx);
        window.click("orchestrator.menu.remove", cx);
        window.render_frame(cx);
        assert!(window.try_find("orchestrator.menu-list").is_none());
        window.click("orchestrator.remove-confirm", cx);
        window.render_frame(cx);
        assert!(window.try_find("orchestrator.error").is_some());
    });
}

#[gpui_kit::test]
fn thread_watch_wakes_render_as_one_line_that_opens_the_session(cx: &mut TestAppContext) {
    let (state, view, handle) = open(
        cx,
        json!("orc"),
        vec![
            thread("orc", "Orchestrator", json!({})),
            thread("w1", "Say hello", json!({})),
        ],
    );
    let chat = cx.update(|cx| view.read(cx).chat().cloned()).expect("chat");
    let timeline = chat.read_with(cx, |chat, _| chat.timeline.clone());
    let notification = |id: &str, ordinal: i64, source: Value, summary: &str| {
        t3_chat_rows::fixture::notification("orc", id, ordinal, source, summary)
    };
    timeline.update(cx, |timeline, cx| {
        timeline.apply_stream_item(
            &t3_chat_rows::fixture::snapshot(
                "orc",
                "Orchestrator",
                vec![
                    notification(
                        "n1",
                        1,
                        json!({"kind": "thread_watch", "threadId": "w1",
                        "runId": "r1", "status": "completed"}),
                        "\"Say hello\" finished its turn",
                    ),
                    notification(
                        "n2",
                        2,
                        json!({"kind": "thread_watch", "threadId": "gone",
                        "runId": "r2", "status": "failed"}),
                        "\"Old work\" failed",
                    ),
                    notification("n3", 3, json!({"kind": "monitor"}), "A monitor line"),
                ],
            ),
            cx,
        )
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(
            window.find("timeline.row-n1").label(),
            Some("Session “Say hello” finished. Completed")
        );
        assert_eq!(
            window.find("timeline.row-n2").label(),
            Some("Session “Old work” failed. Failed")
        );
        assert_eq!(
            window.find("timeline.row-n3").label(),
            Some("Activity, 1 step")
        );
        assert_eq!(
            window.find("timeline.entry-n3").label(),
            Some("A monitor line")
        );
        window.click("wake.open-n1", cx);
    });
    let route = cx.update(|cx| state.read(cx).route.clone());
    assert_eq!(route, Route::Thread(ThreadId("w1".into())));
}

#[gpui_kit::test]
fn open_action_navigates_to_the_orchestrator(cx: &mut TestAppContext) {
    let (state, _view, _handle) = open(cx, Value::Null, vec![]);
    state.update(cx, |state, cx| state.navigate(Route::Settings, cx));
    cx.update(|cx| cx.dispatch_action(&t3_orchestrator::Open));
    let route = cx.update(|cx| state.read(cx).route.clone());
    assert_eq!(route, Route::Orchestrator);
}
