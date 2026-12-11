//! The debug control socket (`docs/control-socket.md`). Compiled only with the `control-socket`
//! feature, started only when `T3_GPUI_CONTROL_SOCKET` names a path, and never shipped: the
//! crate refuses to build this feature together with `distribution`.
//!
//! Threads read and write the socket ([`transport`]); every command runs on the main thread,
//! where GPUI lives. Commands that take more than one frame (`scroll`, `type`, `wait`, `act`)
//! register a state machine on the view and await its one-shot reply here.

pub mod proto;
mod transport;
pub mod tree;

use crate::view::AppView;
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use futures::channel::oneshot;
use futures::future::{Either, select};
use gpui::{App, AsyncApp, WindowHandle};
use proto::{Code, ControlError, Reply};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use transport::Job;

pub use transport::{child_of_socket_dir, cleanup};

pub const GPUI_REV: &str = "531fd5df";
const DEFAULT_READY_TIMEOUT_MS: u64 = 120_000;
const DEFAULT_WAIT_TIMEOUT_MS: u64 = 10_000;

static START: OnceLock<Instant> = OnceLock::new();

/// Marks process start for every `timeMs`/`interactiveMs`; call first thing in `main`.
pub fn init_clock() {
    START.get_or_init(Instant::now);
}

/// Monotonic milliseconds since [`init_clock`].
pub fn ms_since_start(at: Instant) -> f64 {
    let start = START.get().copied().unwrap_or(at);
    at.saturating_duration_since(start).as_secs_f64() * 1000.0
}

pub fn now_ms() -> f64 {
    ms_since_start(Instant::now())
}

fn os_version() -> String {
    #[cfg(target_os = "macos")]
    {
        let mut buffer = [0u8; 64];
        let mut len = buffer.len();
        // SAFETY: the name is NUL-terminated and `buffer`/`len` describe a live writable buffer.
        let status = unsafe {
            libc::sysctlbyname(
                c"kern.osproductversion".as_ptr(),
                buffer.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if status == 0 {
            let text = String::from_utf8_lossy(&buffer[..len]);
            return format!("macOS {}", text.trim_end_matches('\0'));
        }
    }
    std::env::consts::OS.to_owned()
}

fn hello() -> Value {
    json!({
        "event": "hello",
        "protocol": 1,
        "app": "t3-gpui",
        "version": env!("CARGO_PKG_VERSION"),
        "build": format!(
            "{}+control-socket",
            if cfg!(debug_assertions) { "debug" } else { "release" }
        ),
        "pid": std::process::id(),
        "gpui": GPUI_REV,
        "os": os_version(),
    })
}

/// Binds the socket. Must run before the process starts any other thread (the umask is
/// process-wide while the socket is created); returns the stream of requests for
/// [`spawn_dispatcher`].
pub fn start(path: &Path) -> Result<UnboundedReceiver<Job>, String> {
    let (jobs, requests) = unbounded();
    transport::bind(path, jobs, hello())?;
    Ok(requests)
}

/// Only one measuring command (`scroll`, `type`) runs at a time, across connections.
static MEASURING: AtomicBool = AtomicBool::new(false);

pub struct MeasureLock(());

impl MeasureLock {
    pub fn acquire() -> Result<Self, ControlError> {
        MEASURING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| MeasureLock(()))
            .map_err(|_| ControlError::new(Code::Busy, "another measuring command is running"))
    }
}

impl Drop for MeasureLock {
    fn drop(&mut self) {
        MEASURING.store(false, Ordering::Release);
    }
}

pub fn spawn_dispatcher(
    window: WindowHandle<AppView>,
    mut requests: UnboundedReceiver<Job>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        while let Some(job) = requests.next().await {
            cx.spawn(async move |cx| {
                let command = Box::pin(execute(window, &job.cmd, job.params, cx));
                if let Either::Right((reply, _)) = select(job.cancel, command).await {
                    let _ = job.reply.send(proto::line(&job.id, &reply));
                }
            })
            .detach();
        }
    })
    .detach();
}

fn gone() -> ControlError {
    ControlError::new(Code::Internal, "the window is gone")
}

async fn within<T>(cx: &AsyncApp, rx: oneshot::Receiver<T>, ms: u64) -> Option<Option<T>> {
    let timer = cx.background_executor().timer(Duration::from_millis(ms));
    match select(Box::pin(rx), Box::pin(timer)).await {
        Either::Left((value, _)) => Some(value.ok()),
        Either::Right(_) => None,
    }
}

fn timeout_ms(params: &Value, default: u64) -> Result<u64, ControlError> {
    match params.get("timeoutMs") {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .ok_or_else(|| ControlError::bad("`timeoutMs` must be a non-negative integer")),
    }
}

async fn execute(
    window: WindowHandle<AppView>,
    cmd: &str,
    params: Value,
    cx: &mut AsyncApp,
) -> Reply {
    match cmd {
        "ping" => Ok(json!({ "timeMs": now_ms() })),
        "tree" => window
            .update(cx, |view, window, cx| {
                view.control_tree(&params, window, cx)
            })
            .map_err(|_| gone())?,
        "screenshot" => window
            .update(cx, |view, window, cx| {
                view.control_screenshot(&params, window, cx)
            })
            .map_err(|_| gone())?,
        "ready" => {
            let timeout = timeout_ms(&params, DEFAULT_READY_TIMEOUT_MS)?;
            let waiting = window
                .update(cx, |view, window, cx| view.control_ready(window, cx))
                .map_err(|_| gone())?;
            let Some(rx) = waiting else {
                return window
                    .update(cx, |view, window, cx| view.control_ready_result(window, cx))
                    .map_err(|_| gone());
            };
            match within(cx, rx, timeout).await {
                Some(Some(())) => window
                    .update(cx, |view, window, cx| view.control_ready_result(window, cx))
                    .map_err(|_| gone()),
                Some(None) => Err(gone()),
                None => {
                    let state = window
                        .update(cx, |view, _, _| view.control_ready_state())
                        .unwrap_or(Value::Null);
                    Err(ControlError::new(
                        Code::Timeout,
                        format!("the app was not interactive within {timeout} ms"),
                    )
                    .with_details(state))
                }
            }
        }
        "act" | "scroll" | "type" => {
            let started = window
                .update(cx, |view, window, cx| match cmd {
                    "act" => view.control_act(&params, window, cx),
                    "scroll" => view.control_scroll(&params, window, cx),
                    _ => view.control_type(&params, window, cx),
                })
                .map_err(|_| gone())?;
            let rx = started?;
            rx.await.map_err(|_| gone())?
        }
        "wait" => {
            let timeout = timeout_ms(&params, DEFAULT_WAIT_TIMEOUT_MS)?;
            let started = window
                .update(cx, |view, window, cx| {
                    view.control_wait(&params, window, cx)
                })
                .map_err(|_| gone())?;
            let rx = started?;
            match within(cx, rx, timeout).await {
                Some(Some(reply)) => reply,
                Some(None) => Err(gone()),
                None => {
                    let revision = window.update(cx, |view, _, _| view.control_revision());
                    Err(ControlError::new(
                        Code::Timeout,
                        format!("the predicate did not hold within {timeout} ms"),
                    )
                    .with_details(json!({ "lastTreeRevision": revision.unwrap_or(0) })))
                }
            }
        }
        other => Err(proto::unknown_command(other)),
    }
}
