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
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use view::AppView;

actions!(t3_app, [Quit, SelectPreviousThread, SelectNextThread]);

static SIGNAL_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

/// `Backend::shutdown` serializes its callers, so quit, panic and signal paths may race and each
/// returns only once the server is stopped. Panics chain to the previous hook after cleanup;
/// POSIX signals only write to a self-pipe in the handler and a plain thread performs the
/// non-async-signal-safe shutdown.
fn install_shutdown_hooks(backend: Arc<Backend>) {
    static IN_PANIC_HOOK: AtomicBool = AtomicBool::new(false);
    let previous_hook = std::panic::take_hook();
    let hook_backend = backend.clone();
    std::panic::set_hook(Box::new(move |panic| {
        if !IN_PANIC_HOOK.swap(true, Ordering::AcqRel) {
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| hook_backend.shutdown()));
            IN_PANIC_HOOK.store(false, Ordering::Release);
        }
        previous_hook(panic);
    }));
    install_signal_shutdown(backend);
}

extern "C" fn forward_signal(signal: libc::c_int) {
    let fd = SIGNAL_WRITE_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let byte = signal as u8;
        // SAFETY: write(2) is async-signal-safe; `byte` lives for the call and `fd` is the
        // non-blocking write end of a pipe this process owns for its whole life, so a full pipe
        // drops the byte instead of blocking the handler.
        unsafe {
            libc::write(fd, (&byte as *const u8).cast(), 1);
        }
    }
}

fn set_fd_flags(fd: libc::c_int, nonblocking: bool) -> bool {
    // SAFETY: fcntl on a descriptor this process just created; no memory is passed.
    unsafe {
        let fd_flags = libc::fcntl(fd, libc::F_GETFD);
        if fd_flags < 0 || libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC) < 0 {
            return false;
        }
        if nonblocking {
            let status = libc::fcntl(fd, libc::F_GETFL);
            if status < 0 || libc::fcntl(fd, libc::F_SETFL, status | libc::O_NONBLOCK) < 0 {
                return false;
            }
        }
    }
    true
}

fn install_signal_shutdown(backend: Arc<Backend>) {
    let mut pipe = [-1; 2];
    // SAFETY: `pipe` is a live two-element array, as pipe(2) requires.
    if unsafe { libc::pipe(pipe.as_mut_ptr()) } != 0 {
        eprintln!("t3-gpui: could not install signal shutdown pipe");
        return;
    }
    // Close-on-exec keeps the server child from inheriting either end.
    if !set_fd_flags(pipe[0], false) || !set_fd_flags(pipe[1], true) {
        eprintln!("t3-gpui: could not configure signal shutdown pipe");
        // SAFETY: both descriptors were just created by pipe(2) and are not shared yet.
        unsafe {
            libc::close(pipe[0]);
            libc::close(pipe[1]);
        }
        return;
    }
    SIGNAL_WRITE_FD.store(pipe[1], Ordering::Release);
    for signal in [libc::SIGINT, libc::SIGTERM] {
        // SAFETY: `action` is fully initialised before sigaction(2) reads it; the handler only
        // performs an atomic load and write(2), both async-signal-safe.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = forward_signal as extern "C" fn(libc::c_int) as usize;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
                eprintln!("t3-gpui: could not install handler for signal {signal}");
            }
        }
    }
    std::thread::Builder::new()
        .name("t3-signal-shutdown".into())
        .spawn(move || {
            let mut byte = [0u8; 1];
            loop {
                // SAFETY: reads at most one byte into the live `byte` buffer from our pipe.
                let read = unsafe { libc::read(pipe[0], byte.as_mut_ptr().cast(), 1) };
                if read == 0 {
                    break;
                }
                if read < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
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
