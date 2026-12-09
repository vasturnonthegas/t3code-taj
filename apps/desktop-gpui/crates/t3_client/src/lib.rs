//! Async T3 client on tokio: auth exchange, `/ws` transport with per-chunk Ack, reconnect,
//! shell/thread sync (lane P2, R2). No GPUI dependency.

// W0 placeholder: keeps planned dependencies compiled and locked. Delete each line once used.
use anyhow as _;
use async_channel as _;
use futures as _;
use hex as _;
use hmac as _;
use reqwest as _;
use sha2 as _;
use t3_protocol as _;
use tokio_tungstenite as _;
use uuid as _;
