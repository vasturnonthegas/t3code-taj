//! Tern: native desktop client for a T3 server.
//!
//! Flags: `--hidden` opens the window without showing it or taking focus (QA instances).
//! `--theme light|dark|system` overrides the appearance (default: follow the system).
//! `--no-server` skips the server; see `server.rs` for attaching to an existing one.
//! Env: `T3_DRIVE_DIR`, `T3_DRIVE_PORT` start the automation driver (builds with `--features drive`).

mod root;
mod server;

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
    let args: Vec<String> = std::env::args().collect();
    let hidden = args.iter().any(|arg| arg == "--hidden");
    let no_server = args.iter().any(|arg| arg == "--no-server");
    let theme = args
        .iter()
        .position(|arg| arg == "--theme")
        .and_then(|index| args.get(index + 1))
        .map(|mode| match mode.as_str() {
            "light" => t3_ui::ThemeMode::Light,
            "dark" => t3_ui::ThemeMode::Dark,
            _ => t3_ui::ThemeMode::System,
        });

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            t3_ui::init(cx);
            if let Some(theme) = theme {
                t3_ui::set_theme_mode(theme, cx);
            }
            t3_shell::init(cx);
            t3_threads::init(cx);
            t3_chat::init(cx);
            t3_orchestrator::init(cx);
            t3_settings::init(cx);
            t3_diff::init(cx);
            t3_terminal::init(cx);

            let state = t3_state::new_app_state(cx);
            server::start(state.clone(), no_server, cx);
            let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                show: !hidden,
                focus: !hidden,
                ..t3_ui::layout::window_options()
            };
            let opening = gpui_kit::open_window(options, cx, {
                let state = state.clone();
                move |window, cx| cx.new(|cx| RootView::new(state, window, cx))
            });
            if !hidden {
                cx.activate(true);
            }
            cx.spawn(async move |cx| {
                let (window, root) = match opening.await {
                    Ok(opened) => opened,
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
                        Box::new(move |cx: &mut App| {
                            let mut json = driver_state.read(cx).to_json();
                            json["layout"] = root.read(cx).layout_json(cx);
                            let terminal = root.read(cx).terminal().clone();
                            json["terminal"] = terminal.update(cx, |t, cx| t.to_json(cx));
                            json
                        }),
                        cx,
                    );
                });
            })
            .detach();
        });
}
