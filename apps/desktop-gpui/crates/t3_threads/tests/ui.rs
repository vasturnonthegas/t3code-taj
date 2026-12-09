//! T1 pattern for every UI lane: simulated platform, no GPU, runs inside the agent sandbox.

use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext as _, TestAppContext, base::Root, px, size};
use t3_state::{AppState, Route};
use t3_threads::ThreadSidebar;

#[gpui_kit::test]
fn sidebar_buttons_navigate(cx: &mut TestAppContext) {
    cx.update(t3_ui::init);
    let state = cx.update(t3_state::new_app_state);
    let handle = cx.open_window(size(px(320.), px(480.)), {
        let state = state.clone();
        move |window, cx| {
            let view = cx.new(|cx| ThreadSidebar::new(state, window, cx));
            Root::new(view, window, cx)
        }
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("sidebar.settings", cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(state.read(cx).route, Route::Settings));

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("sidebar.orchestrator", cx);
    })
    .unwrap();
    cx.update(|cx| {
        let app: &AppState = state.read(cx);
        assert_eq!(app.route, Route::Orchestrator);
    });
}
