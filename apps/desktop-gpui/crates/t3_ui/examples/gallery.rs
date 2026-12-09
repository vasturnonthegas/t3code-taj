//! Tern building-block gallery.
//!
//! `cargo run -p t3_ui --example gallery [-- --light|--dark] [--hidden]`
//! With `--features t3_drive/enabled` and `T3_DRIVE_DIR` set, `t3-drive` can drive it.

use gpui_kit::{App, AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use t3_ui::ThemeMode;
use t3_ui::gallery::Gallery;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    let hidden = has("--hidden");
    let mode = if has("--dark") {
        ThemeMode::Dark
    } else if has("--light") {
        ThemeMode::Light
    } else {
        ThemeMode::System
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            t3_ui::init(cx);
            t3_ui::set_theme_mode(mode, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1180.), px(860.)),
                    cx,
                ))),
                show: !hidden,
                focus: !hidden,
                ..Default::default()
            };
            let opening = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Gallery::new(window, cx))
            });
            if !hidden {
                cx.activate(true);
            }
            cx.spawn(async move |cx| {
                match opening.await {
                Ok((window, _)) => cx.update(|cx| {
                    let state = Box::new(|cx: &mut App| {
                        serde_json::json!({ "themeMode": t3_ui::theme_mode(cx).label() })
                    });
                    t3_drive::start_from_env(window, state, cx);
                }),
                Err(error) => {
                    eprintln!("open_window failed: {error:#}");
                    cx.update(|cx| cx.quit());
                }
            }
            })
            .detach();
        });
}
