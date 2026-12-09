//! In-app automation driver (`t3-drive`). Compiled to a no-op unless feature `enabled` is on.
//!
//! The app calls [`start_from_env`] once its main window is open. With the feature off, or with
//! `T3_DRIVE_DIR` unset, nothing listens.
#![allow(unsafe_code)] // AccessKit tree reads go through objc2 `msg_send!`.

#[cfg(feature = "enabled")]
mod driver;

use gpui_kit::{AnyWindowHandle, App};

/// Returns app state as JSON for `t3-drive state` and `wait-for --state`.
pub type StateFn = Box<dyn Fn(&mut App) -> serde_json::Value>;

/// Whether this build carries the driver.
pub const ENABLED: bool = cfg!(feature = "enabled");

/// Start the driver if this build has it and `T3_DRIVE_DIR` is set.
///
/// `T3_DRIVE_PORT`: loopback TCP port (`0` = any free port, written to `endpoint.json`).
/// `T3_DRIVE_INSTANCE`: label echoed in replies (default `tern`).
pub fn start_from_env(window: AnyWindowHandle, state: StateFn, cx: &mut App) -> bool {
    let Some(dir) = std::env::var("T3_DRIVE_DIR")
        .ok()
        .filter(|dir| !dir.is_empty())
    else {
        return false;
    };
    #[cfg(feature = "enabled")]
    {
        let tcp_port = std::env::var("T3_DRIVE_PORT")
            .ok()
            .and_then(|port| port.parse::<u16>().ok());
        let instance = std::env::var("T3_DRIVE_INSTANCE").unwrap_or_else(|_| "tern".into());
        driver::start(
            window,
            driver::Config {
                dir: dir.into(),
                tcp_port,
                instance,
            },
            state,
            cx,
        );
        true
    }
    #[cfg(not(feature = "enabled"))]
    {
        let _ = (window, state, cx, dir);
        eprintln!("[tern] T3_DRIVE_DIR is set but this build lacks the `drive` feature");
        false
    }
}
