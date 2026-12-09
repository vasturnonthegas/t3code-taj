//! T1: the main window's placement is saved once, after moves settle.

use std::time::Duration;

use gpui_kit::{AppContext as _, TestAppContext, base::Root, div, px, size};
use t3_shell::prefs;
use t3_shell::window_state::WindowTracker;

struct Blank(#[allow(dead_code)] gpui_kit::Entity<WindowTracker>);

impl gpui_kit::Render for Blank {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        div()
    }
}

#[gpui_kit::test]
fn saves_bounds_after_the_debounce(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shell.json");
    let handle = cx.open_window(size(px(900.), px(600.)), {
        let path = path.clone();
        move |window, cx| {
            let tracker = cx.new(|cx| WindowTracker::new(path, window, cx));
            let view = cx.new(|_| Blank(tracker));
            Root::new(view, window, cx)
        }
    });
    cx.simulate_window_resize(handle.into(), size(px(1000.), px(700.)));
    cx.simulate_window_resize(handle.into(), size(px(1040.), px(720.)));
    cx.run_until_parked();
    assert!(!path.exists(), "saved before the debounce");
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    let saved = prefs::load(&path).window.expect("window saved");
    assert_eq!((saved.width, saved.height), (1040., 720.));
    assert!(prefs::load(&path).notifications, "other prefs kept");
}
