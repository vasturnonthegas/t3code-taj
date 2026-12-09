//! Tern: native desktop client for a T3 server.
//!
//! Usage: `tern [tern://…]`. A `tern://` argument opens that link (see `t3_shell::link`).
//! Flags: `--hidden` opens windows without showing them or taking focus (QA instances).
//! `--theme light|dark|system` overrides the appearance (default: follow the system).
//! `--no-server` skips the server; see `server.rs` for attaching to an existing one.
//! Env: `T3_DRIVE_DIR`, `T3_DRIVE_PORT` start the automation driver (builds with `--features drive`).
//! `TERN_CLIENT_DIR` moves the client files (`shell.json`, `appearance.json`, `tern.sock`).
//!
//! One instance runs per client dir: a second launch hands its links to the first and exits.
//! A `--hidden` launch without `TERN_CLIENT_DIR` stays out of that and of the saved window
//! placement, so QA instances never touch the owner's.

mod keymap;
mod menus;
mod root;
mod server;
mod shell;

use gpui_kit::{App, AppContext as _};
use t3_shell::instance::{self, Claim, Message};
use t3_shell::link::{self, Target};

const BUNDLE_ID: &str = "dev.vasturnonthegas.tern";

/// Every crate's `init`, in dependency order.
pub(crate) fn init_crates(cx: &mut App) {
    // App shortcuts go first: gpui breaks ties for the later binding, so a focused view's own
    // keys (the terminal's cmd-n / cmd-w, like web's `terminalFocus`) win over app ones.
    keymap::bind(cx);
    t3_ui::init(cx);
    t3_shell::init(cx);
    t3_threads::init(cx);
    t3_chat::init(cx);
    t3_orchestrator::init(cx);
    t3_settings::init(cx);
    t3_diff::init(cx);
    t3_terminal::init(cx);
}

enum Incoming {
    Url(String),
    Activate,
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("TERN_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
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
    let links: Vec<String> = args
        .iter()
        .filter(|arg| link::parse(arg).is_some())
        .cloned()
        .collect();
    let isolated = std::env::var_os("TERN_CLIENT_DIR").is_some_and(|dir| !dir.is_empty());
    let shared = !hidden || isolated;

    let (instance_label, from_instance) = match t3_shell::prefs::client_dir() {
        Some(dir) if shared => match instance::claim(&dir, &links) {
            Claim::Primary(messages) => ("primary".to_owned(), Some(messages)),
            Claim::Forwarded => {
                eprintln!("{} is already running; handed over.", t3_ui::PRODUCT_NAME);
                return;
            }
            Claim::Unavailable(reason) => {
                tracing::warn!("single instance off: {reason}");
                (format!("unavailable: {reason}"), None)
            }
        },
        _ => ("off".to_owned(), None),
    };

    let (incoming, incoming_rx) = async_channel::unbounded::<Incoming>();
    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    app.on_open_urls({
        let incoming = incoming.clone();
        move |urls| {
            for url in urls {
                incoming.send_blocking(Incoming::Url(url)).ok();
            }
        }
    });
    app.on_reopen(|cx| {
        if cx.has_global::<shell::Shell>() {
            shell::open_main(cx, |window, _, cx| shell::activate(window, cx));
        }
    });
    if let Some(messages) = from_instance {
        let incoming = incoming.clone();
        std::thread::spawn(move || {
            while let Ok(message) = messages.recv_blocking() {
                let message = match message {
                    Message::Activate => Incoming::Activate,
                    Message::Open(url) => Incoming::Url(url),
                };
                if incoming.send_blocking(message).is_err() {
                    break;
                }
            }
        });
    }

    app.run(move |cx: &mut App| {
        cx.set_app_identity(BUNDLE_ID, t3_ui::PRODUCT_NAME);
        init_crates(cx);
        if let Some(theme) = theme {
            t3_ui::set_theme_mode(theme, cx);
        }
        shell::register_actions(cx);
        t3_shell::set_router(shell::route, cx);

        let state = t3_state::new_app_state(cx);
        server::start(state.clone(), no_server, cx);
        let alerts = cx.new(|cx| t3_shell::alerts::Alerts::new(state.clone(), true, cx));
        let notifications = alerts.read(cx).enabled();
        cx.set_global(shell::Shell::new(
            state.clone(),
            alerts,
            hidden,
            shared,
            instance_label,
        ));
        cx.set_menus(menus::menus(notifications));

        shell::open_main(cx, move |window, root, cx| {
            if !hidden {
                shell::activate(window, cx);
            }
            let driver_state = state.clone();
            t3_drive::start_from_env(
                window,
                Box::new(move |cx: &mut App| {
                    let mut json = driver_state.read(cx).to_json();
                    json["layout"] = root.read(cx).layout_json(cx);
                    let terminal = root.read(cx).terminal().clone();
                    json["terminal"] = terminal.update(cx, |t, cx| t.to_json(cx));
                    json["shell"] = shell::to_json(cx);
                    json
                }),
                cx,
            );
            for url in links {
                t3_shell::open_url(&url, cx);
            }
        });

        cx.spawn(async move |cx| {
            while let Ok(message) = incoming_rx.recv().await {
                cx.update(|cx| match message {
                    Incoming::Url(url) => match link::classify(&url) {
                        Target::App(link) => shell::route(link, cx),
                        // The OS and other launches may only route inside the app.
                        Target::External(_) | Target::Refused => {
                            tracing::warn!(url, "ignored non-tern link")
                        }
                    },
                    Incoming::Activate => {
                        shell::open_main(cx, |window, _, cx| shell::activate(window, cx))
                    }
                });
            }
        })
        .detach();
    });
}
