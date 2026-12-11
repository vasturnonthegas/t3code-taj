//! T3 Code native desktop shell (Phase 1): a read-only view of projects and threads.

mod backend;
mod config;
mod probe;
mod sidebar;
mod theme;
mod timeline;
mod view;

#[cfg(test)]
mod testing;

use backend::Backend;
use config::AppConfig;
use gpui::{
    App, Bounds, KeyBinding, Menu, MenuItem, WindowBounds, WindowOptions, actions, prelude::*, px,
    size,
};
use gpui_platform::application;
use std::sync::Arc;
use view::AppView;

actions!(t3_app, [Quit, SelectPreviousThread, SelectNextThread]);

fn main() {
    let config = match AppConfig::from_process() {
        Ok(config) => Arc::new(config),
        Err(message) => {
            eprintln!("t3-gpui: {message}");
            std::process::exit(2);
        }
    };
    application().run(move |cx: &mut App| {
        let (backend, messages) = Backend::start(&config);
        let backend = Arc::new(backend);
        view::shutdown_on_quit(backend.clone(), cx);

        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("alt-up", SelectPreviousThread, None),
            KeyBinding::new("alt-down", SelectNextThread, None),
        ]);
        cx.set_menus(vec![Menu {
            name: "T3 Code".into(),
            items: vec![MenuItem::action("Quit T3 Code", Quit)],
            disabled: false,
        }]);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let (width, height) = config.window;
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let view = cx.new(|cx| AppView::new(config.clone(), messages, cx));
        let previous = view.clone();
        cx.on_action(move |_: &SelectPreviousThread, cx| {
            previous.update(cx, |this, cx| this.select_previous(cx));
        });
        let next = view.clone();
        cx.on_action(move |_: &SelectNextThread, cx| {
            next.update(cx, |this, cx| this.select_next(cx));
        });
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |_, _| view,
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
