//! Tern: native desktop client for a T3 server.
//!
//! Flags: `--hidden` opens the window without showing it or taking focus (QA instances).
//! Env: `T3_DRIVE_DIR`, `T3_DRIVE_PORT` start the automation driver (builds with `--features drive`).

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use t3_server as _;

mod root;

use gpui_kit::{App, AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use root::RootView;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("TERN_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    let hidden = std::env::args().any(|arg| arg == "--hidden");

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            t3_ui::init(cx);
            t3_shell::init(cx);
            t3_threads::init(cx);
            t3_chat::init(cx);
            t3_orchestrator::init(cx);
            t3_settings::init(cx);
            t3_diff::init(cx);
            t3_terminal::init(cx);

            let state = t3_state::new_app_state(cx);
            let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                show: !hidden,
                focus: !hidden,
                ..Default::default()
            };
            let opening = gpui_kit::open_window(options, cx, {
                let state = state.clone();
                move |window, cx| cx.new(|cx| RootView::new(state, window, cx))
            });
            if !hidden {
                cx.activate(true);
            }
            cx.spawn(async move |cx| {
                let window = match opening.await {
                    Ok((window, _root)) => window,
                    Err(error) => {
                        tracing::error!("open_window failed: {error:#}");
                        cx.update(|cx| cx.quit());
                        return;
                    }
                };
                cx.update(|cx| {
                    let driver_state = state.clone();
                    t3_drive::start_from_env(
                        window,
                        Box::new(move |cx: &mut App| driver_state.read(cx).to_json()),
                        cx,
                    );
                });
            })
            .detach();
        });
}
