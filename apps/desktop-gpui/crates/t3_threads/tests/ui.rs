//! T1 pattern for every UI lane: simulated platform, no GPU, runs inside the agent sandbox.

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, ScrollDelta, TestAppContext, base::Root, point, px,
    size,
};
use serde_json::{Value, json};
use t3_state::{AppState, Route, ThreadId, apply_shell_item};
use t3_threads::ThreadSidebar;

fn open(cx: &mut TestAppContext) -> (Entity<AppState>, AnyWindowHandle) {
    cx.update(|cx| {
        t3_ui::init(cx);
        t3_threads::init(cx);
    });
    let state = cx.update(t3_state::new_app_state);
    let handle = cx.open_window(size(px(320.), px(640.)), {
        let state = state.clone();
        move |window, cx| {
            let view = cx.new(|cx| ThreadSidebar::new(state, window, cx));
            Root::new(view, window, cx)
        }
    });
    (state, handle.into())
}

fn thread(id: &str, project: &str, title: &str, minute: u32, extra: Value) -> Value {
    let at = format!(
        "2026-12-{:02}T{:02}:{:02}:00.000Z",
        1 + minute / 1440,
        minute / 60 % 24,
        minute % 60
    );
    let mut row = json!({
        "id": id, "projectId": project, "title": title, "status": "idle", "latestRunId": null,
        "pendingRuntimeRequest": null, "hasActionableProposedPlan": false,
        "interactionMode": "default", "createdAt": at, "updatedAt": at,
        "latestUserMessageAt": at, "lineage": {"rootThreadId": id}, "archivedAt": null,
        "settledOverride": null, "settledAt": null, "deletedAt": null,
    });
    for (key, value) in extra.as_object().into_iter().flatten() {
        row[key] = value.clone();
    }
    row
}

fn seed(cx: &mut TestAppContext, state: &Entity<AppState>, projects: Value, threads: Vec<Value>) {
    state.update(cx, |state, cx| {
        let snapshot = json!({"kind": "snapshot", "snapshot": {
            "snapshotSequence": 1, "projects": projects, "threads": threads, "archivedThreads": [],
        }});
        apply_shell_item(&mut state.projects, &mut state.threads, &snapshot);
        cx.notify();
    });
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

fn route(cx: &mut TestAppContext, state: &Entity<AppState>) -> Route {
    cx.update(|cx| state.read(cx).route.clone())
}

#[gpui_kit::test]
fn sidebar_buttons_navigate(cx: &mut TestAppContext) {
    let (state, handle) = open(cx);
    frame(cx, handle, |window, cx| {
        window.click("sidebar.settings", cx)
    });
    assert_eq!(route(cx, &state), Route::Settings);
    frame(cx, handle, |window, cx| {
        window.click("sidebar.orchestrator", cx)
    });
    assert_eq!(route(cx, &state), Route::Orchestrator);
    frame(cx, handle, |window, cx| {
        window.click("sidebar.new-thread", cx)
    });
    assert_eq!(route(cx, &state), Route::Empty);
}

/// The list is virtualized: 2 000 threads render only the visible rows and still scroll to the end.
#[gpui_kit::test]
fn two_thousand_threads_render_virtualized(cx: &mut TestAppContext) {
    let (state, handle) = open(cx);
    let threads = (0..2000)
        .map(|i| {
            thread(
                &format!("t{i:04}"),
                "p",
                &format!("Thread {i}"),
                2000 - i,
                json!({}),
            )
        })
        .collect();
    seed(
        cx,
        &state,
        json!([{"id": "p", "title": "Big", "workspaceRoot": "/big"}]),
        threads,
    );
    frame(cx, handle, |window, _| {
        assert!(window.try_find("sidebar.thread.t0000").is_some());
        assert!(window.try_find("sidebar.thread.t1000").is_none());
        assert!(window.try_find("sidebar.thread.t1999").is_none());
    });
    for _ in 0..40 {
        frame(cx, handle, |window, cx| {
            let delta = ScrollDelta::Pixels(point(px(0.), px(-3000.)));
            window.scroll("sidebar.root", delta, cx);
        });
        let done = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("sidebar.thread.t1999").is_some()
            })
            .unwrap();
        if done {
            return;
        }
    }
    panic!("never scrolled to the last thread");
}

#[gpui_kit::test]
fn projects_collapse_and_search_filters(cx: &mut TestAppContext) {
    let (state, handle) = open(cx);
    seed(
        cx,
        &state,
        json!([{"id": "a", "title": "Alpha"}, {"id": "b", "title": "Beta"}]),
        vec![
            thread("one", "a", "Fix login", 3, json!({})),
            thread("two", "b", "Write docs", 2, json!({})),
            thread("three", "gone", "Orphan", 1, json!({})),
        ],
    );
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("sidebar.project.none").is_some());
        window.click("sidebar.project.a", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("sidebar.thread.one").is_none());
        assert!(window.try_find("sidebar.thread.two").is_some());
        window.click("sidebar.search", cx);
        window.input("LOGIN", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("sidebar.thread.one").is_some());
        assert!(window.try_find("sidebar.thread.two").is_none());
        window.press("escape", cx);
    });
    frame(cx, handle, |window, _| {
        assert!(window.try_find("sidebar.thread.two").is_some());
        assert!(
            window.try_find("sidebar.thread.one").is_none(),
            "Alpha stays collapsed"
        );
    });
}

#[gpui_kit::test]
fn context_menu_offers_the_reverse_action(cx: &mut TestAppContext) {
    let (state, handle) = open(cx);
    seed(
        cx,
        &state,
        json!([{"id": "a", "title": "Alpha"}]),
        vec![
            thread(
                "pinned",
                "a",
                "Pinned",
                1,
                json!({"pinnedAt": "2026-12-09T09:00:00.000Z"}),
            ),
            thread(
                "settled",
                "a",
                "Settled",
                2,
                json!({"settledOverride": "settled", "settledAt": "2026-12-09T09:00:00.000Z",
                    "snoozedUntil": "2999-01-01T00:00:00.000Z"}),
            ),
        ],
    );
    frame(cx, handle, |window, cx| {
        window.right_click("sidebar.thread.pinned", cx)
    });
    frame(cx, handle, |window, cx| {
        assert!(
            window
                .try_find("sidebar.thread.pinned.menu.unpin")
                .is_some()
        );
        assert!(window.try_find("sidebar.thread.pinned.menu.pin").is_none());
        assert!(
            window
                .try_find("sidebar.thread.pinned.menu.settle")
                .is_some()
        );
        assert!(
            window
                .try_find("sidebar.thread.pinned.menu.snooze-hour")
                .is_some()
        );
        window.press("escape", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("sidebar.thread.pinned.menu").is_none());
        window.right_click("sidebar.thread.settled", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(
            window
                .try_find("sidebar.thread.settled.menu.unsettle")
                .is_some()
        );
        assert!(
            window
                .try_find("sidebar.thread.settled.menu.unsnooze")
                .is_some()
        );
        window.click("sidebar.thread.settled.menu.delete", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("sidebar.thread.settled.menu").is_none());
        window.click("sidebar.delete.confirm", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        // No server here: the delete fails visibly instead of silently.
        assert!(window.try_find("sidebar.delete").is_none());
        assert!(window.try_find("sidebar.error").is_some());
    });
}

#[gpui_kit::test]
fn thread_keys_follow_list_order(cx: &mut TestAppContext) {
    let (state, handle) = open(cx);
    seed(
        cx,
        &state,
        json!([{"id": "a", "title": "Alpha"}]),
        vec![
            thread("newest", "a", "Newest", 3, json!({})),
            thread("middle", "a", "Middle", 2, json!({})),
            thread("oldest", "a", "Oldest", 1, json!({})),
        ],
    );
    let open = |id: &str| Route::Thread(ThreadId(id.into()));
    frame(cx, handle, |window, cx| window.press("cmd-shift-]", cx));
    assert_eq!(route(cx, &state), open("newest"));
    frame(cx, handle, |window, cx| window.press("cmd-shift-]", cx));
    assert_eq!(route(cx, &state), open("middle"));
    frame(cx, handle, |window, cx| window.press("cmd-shift-[", cx));
    assert_eq!(route(cx, &state), open("newest"));
    frame(cx, handle, |window, cx| window.press("cmd-3", cx));
    assert_eq!(route(cx, &state), open("oldest"));
    frame(cx, handle, |window, cx| {
        window.click("sidebar.thread.middle", cx)
    });
    assert_eq!(route(cx, &state), open("middle"));
}
