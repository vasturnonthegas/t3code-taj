//! T1: ChatView follows the route and draws the thread chrome without overlapping parts.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, WindowHandle, base::Root, px, size};
use serde_json::json;
use t3_chat::ChatView;
use t3_state::{AppState, ProjectId, ProjectSummary, Route, ThreadId, ThreadSummary};

fn open(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<AppState>, Entity<ChatView>) {
    cx.update(|cx| {
        t3_ui::init(cx);
        t3_chat::init(cx);
    });
    let state = cx.update(t3_state::new_app_state);
    state.update(cx, |state, _| {
        state.projects.push(ProjectSummary {
            id: ProjectId("p1".into()),
            title: "Tern".into(),
            row: json!({}),
        });
        state.threads.push(ThreadSummary {
            id: ThreadId("t1".into()),
            project_id: Some(ProjectId("p1".into())),
            title: "Fix the timeline".into(),
            row: json!({"id": "t1", "projectId": "p1", "title": "Fix the timeline",
                "status": "running", "lastError": "Provider overloaded",
                "goal": {"objective": "Ship lane CT", "status": "active"}}),
        });
    });
    let mut chat = None;
    let window = cx.open_window(size(px(1000.), px(700.)), {
        let state = state.clone();
        |window, cx| {
            let view = cx.new(|cx| ChatView::new(state, window, cx));
            chat = Some(view.clone());
            Root::new(view, window, cx)
        }
    });
    (window, state, chat.expect("chat"))
}

#[gpui_kit::test]
fn thread_route_opens_the_timeline_and_leaving_closes_it(cx: &mut TestAppContext) {
    let (window, state, chat) = open(cx);
    state.update(cx, |state, cx| {
        state.navigate(Route::Thread(ThreadId("t1".into())), cx)
    });
    let timeline = chat.read_with(cx, |chat, _| chat.timeline.clone());
    let opened = timeline.read_with(cx, |timeline, _| timeline.thread().cloned());
    assert_eq!(opened, Some(ThreadId("t1".into())));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("chat.title").label(),
            Some("Fix the timeline. Rename thread")
        );
        assert!(window.try_find("chat.banner.error").is_some());
        assert!(window.try_find("chat.now.goal").is_some());
        let timeline = window.find("timeline.root").bounds();
        let inbox = window.find("chat.inbox-slot").bounds();
        let composer = window.find("composer.send").bounds();
        let header = window.find("chat.title").bounds();
        assert!(header.bottom() <= timeline.top(), "{header:?} {timeline:?}");
        assert!(timeline.bottom() <= inbox.top(), "{timeline:?} {inbox:?}");
        assert!(inbox.bottom() <= composer.top(), "{inbox:?} {composer:?}");
        assert!(timeline.size.height > px(200.), "{timeline:?}");
        window.click("chat.banner.error.dismiss", cx);
        window.render_frame(cx);
        assert!(window.try_find("chat.banner.error").is_none());
    })
    .unwrap();

    state.update(cx, |state, cx| state.navigate(Route::Settings, cx));
    let opened = timeline.read_with(cx, |timeline, _| timeline.thread().cloned());
    assert_eq!(opened, None);
}

#[gpui_kit::test]
fn renaming_sends_the_title_and_reports_a_failed_send(cx: &mut TestAppContext) {
    let (window, state, _chat) = open(cx);
    state.update(cx, |state, cx| {
        state.navigate(Route::Thread(ThreadId("t1".into())), cx)
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("chat.title", cx);
        window.render_frame(cx);
        assert!(window.try_find("chat.rename-input").is_some());
        window.input("Renamed", cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("chat.rename-input").is_none());
        // No server in T1: the dispatch fails and says so instead of dropping the edit silently.
        assert!(window.try_find("chat.banner.rename").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn opening_a_thread_puts_the_keyboard_in_its_composer(cx: &mut TestAppContext) {
    let (window, state, chat) = open(cx);
    state.update(cx, |state, cx| {
        state.navigate(Route::Thread(ThreadId("t1".into())), cx)
    });
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
        .unwrap();
    cx.simulate_input(window.into(), "hi");
    let composer = chat.read_with(cx, |chat, _| chat.composer.clone());
    assert_eq!(cx.update(|cx| composer.read(cx).text(cx)), "hi");
}
