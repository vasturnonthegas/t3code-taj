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
use std::sync::atomic::{AtomicI32, Ordering};
use view::AppView;

actions!(t3_app, [Quit, SelectPreviousThread, SelectNextThread]);

static SIGNAL_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

/// `Backend::shutdown` is idempotent, so quit, panic and signal paths may race. Panics chain to
/// the previous hook after cleanup; POSIX signals only write to a self-pipe in the handler and a
/// plain thread performs the non-async-signal-safe shutdown.
fn install_shutdown_hooks(backend: Arc<Backend>) {
    let previous_hook = std::panic::take_hook();
    let hook_backend = backend.clone();
    std::panic::set_hook(Box::new(move |panic| {
        hook_backend.shutdown();
        previous_hook(panic);
    }));
    install_signal_shutdown(backend);
}

unsafe extern "C" fn forward_signal(signal: libc::c_int) {
    let fd = SIGNAL_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte = signal as u8;
        unsafe {
            libc::write(fd, (&byte as *const u8).cast(), 1);
        }
    }
}

fn install_signal_shutdown(backend: Arc<Backend>) {
    let mut pipe = [-1; 2];
    if unsafe { libc::pipe(pipe.as_mut_ptr()) } != 0 {
        eprintln!("t3-gpui: could not install signal shutdown pipe");
        return;
    }
    SIGNAL_WRITE_FD.store(pipe[1], Ordering::Release);
    unsafe {
        libc::signal(
            libc::SIGINT,
            forward_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGTERM,
            forward_signal as *const () as libc::sighandler_t,
        );
    }
    std::thread::Builder::new()
        .name("t3-signal-shutdown".into())
        .spawn(move || {
            let mut byte = [0u8; 1];
            loop {
                let read = unsafe { libc::read(pipe[0], byte.as_mut_ptr().cast(), 1) };
                if read == 0 {
                    break;
                }
                if read < 0 {
                    continue;
                }
                backend.shutdown();
                std::process::exit(128 + i32::from(byte[0]));
            }
        })
        .expect("spawn signal shutdown thread");
}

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
        install_shutdown_hooks(backend.clone());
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
