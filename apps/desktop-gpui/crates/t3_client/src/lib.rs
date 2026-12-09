//! Async T3 client on tokio: auth exchange, `/ws` transport with per-chunk Ack, reconnect,
//! shell/thread sync (lane P2, R2). No GPUI dependency.
//!
//! Payloads and stream items are `serde_json::Value` until `t3_protocol`'s generated types land;
//! the typed helpers on [`Client`] are where they will switch over.

pub mod auth;
pub mod backoff;
mod client;
pub mod cursor;
pub mod envelope;

pub use auth::{Credentials, Secret, desktop_bootstrap_token};
pub use client::{Client, StreamItem, Subscription};
pub use cursor::Resume;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Connected,
    Reconnecting {
        attempt: u32,
        error: String,
    },
    /// Retrying cannot help (credentials refused); waits for [`Client::reconnect`].
    Failed(String),
    Closed,
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("not authorized: {0}")]
    Unauthorized(String),
    #[error("{0}")]
    Http(String),
    #[error("socket: {0}")]
    Socket(String),
    #[error("{message}")]
    Rpc {
        message: String,
        cause: Vec<envelope::Cause>,
    },
    #[error("the connection dropped before the server answered")]
    Disconnected,
    #[error("client closed")]
    Closed,
}
