//! Connects the app to a server: the bundled sidecar by default, or an existing server.
//!
//! - `TERN_SERVER_URL` + `TERN_SERVER_TOKEN` (bearer): attach to that server, start no sidecar.
//! - `--no-server`: stay disconnected (UI-only runs).
//! - Otherwise start the sidecar (`t3_server`; `TERN_SERVER_CMD`, `TERN_T3_HOME` override the
//!   runtime and home) and connect once it is ready. Quitting the app stops it.

use gpui_kit::{App, Entity};
use std::cell::RefCell;
use std::rc::Rc;
use t3_client::Credentials;
use t3_server::{ServerConfig, ServerHandle, ServerStatus};
use t3_state::{AppState, ConnectionStatus};

pub fn start(state: Entity<AppState>, no_server: bool, cx: &mut App) {
    if no_server {
        return;
    }
    if let Some(credentials) = attach_credentials() {
        state.update(cx, |state, cx| state.connect(credentials, cx));
        return;
    }

    let handle = match ServerConfig::from_env().and_then(ServerHandle::start) {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("server sidecar: {error}");
            state.update(cx, |state, cx| {
                state.set_connection(ConnectionStatus::Failed(format!("server: {error}")), cx)
            });
            return;
        }
    };
    tracing::info!(http_base = %handle.http_base, pid = ?handle.pid(), "server sidecar starting");
    state.update(cx, |state, cx| {
        state.set_connection(ConnectionStatus::StartingServer, cx)
    });

    let status = handle.status.clone();
    let handle = Rc::new(RefCell::new(Some(handle)));
    cx.on_app_quit({
        let handle = handle.clone();
        move |_| {
            let handle = handle.borrow_mut().take();
            async move {
                if let Some(handle) = handle {
                    handle.shutdown().await;
                }
            }
        }
    })
    .detach();

    cx.spawn(async move |cx| {
        let mut connected = false;
        while let Ok(update) = status.recv().await {
            let token = handle
                .borrow()
                .as_ref()
                .map(ServerHandle::bootstrap_token_now);
            cx.update(|cx| {
                state.update(cx, |state, cx| match update {
                    ServerStatus::Ready { http_base } if !connected => {
                        if let Some(token) = token {
                            connected = true;
                            state.connect(Credentials::bootstrap(http_base, token), cx);
                        }
                    }
                    ServerStatus::Ready { .. } => state.reconnect(),
                    ServerStatus::Starting | ServerStatus::Restarting { .. } if !connected => {
                        state.set_connection(ConnectionStatus::StartingServer, cx)
                    }
                    ServerStatus::Starting | ServerStatus::Restarting { .. } => {}
                    ServerStatus::Failed { reason, log_tail } => {
                        tracing::error!("server sidecar failed: {reason:?}\n{log_tail}");
                        state.set_connection(
                            ConnectionStatus::Failed(format!("server: {reason:?}")),
                            cx,
                        );
                    }
                    ServerStatus::Stopped => {}
                })
            });
        }
    })
    .detach();
}

fn attach_credentials() -> Option<Credentials> {
    let url = std::env::var("TERN_SERVER_URL")
        .ok()
        .filter(|url| !url.is_empty())?;
    let token = std::env::var("TERN_SERVER_TOKEN")
        .ok()
        .filter(|token| !token.is_empty())?;
    match url::Url::parse(&url) {
        Ok(url) => Some(Credentials::bearer(url, token)),
        Err(error) => {
            tracing::error!("TERN_SERVER_URL: {error}");
            None
        }
    }
}
