//! Headless WebSocket RPC client for a T3 Code server.
//!
//! All socket work happens on one dedicated I/O thread per [`Supervisor`]. Every public
//! future and stream is a plain `futures` type, so callers can await them from any
//! executor (GPUI's, a test's `block_on`, or a thread pool) without a runtime context.
//! See `README.md` for the protocol behaviors this crate ports and why.

mod error;
pub mod http;
mod session;
mod supervisor;
mod watch;
mod wire;

pub use error::{ConnectError, Disconnect, RpcError, TransportError};
pub use session::{Auth, CallFuture, ClientInfo, IdKind, RpcStream, Session, SessionConfig};
pub use supervisor::{ConnectionState, Deps, Supervisor, SupervisorConfig};
pub use watch::WatchReceiver;
pub use wire::RequestId;

use serde::{Serialize, de::DeserializeOwned};

/// One registered RPC: its wire tag and the generated t3-contracts slot types.
pub trait RpcMethod: 'static {
    const TAG: &'static str;
    type Payload: Serialize;
    /// Unary result, or the item type of a streaming RPC.
    type Success: DeserializeOwned + Send + 'static;
    type Error: DeserializeOwned + Send + 'static;
}

/// A method answered by exactly one `Exit`.
pub trait UnaryMethod: RpcMethod {}

/// A method answered by `Chunk`s followed by one `Exit`.
pub trait StreamMethod: RpcMethod {}

/// Marker types for all registered RPCs, e.g. `methods::ServerProbe`.
pub mod methods {
    include!(concat!(env!("OUT_DIR"), "/methods.rs"));
}

/// The encoded empty-struct payload (`{}`) most parameterless RPCs take.
pub fn empty_payload() -> t3_contracts::types::NonNullJson {
    t3_contracts::types::NonNullJson::Object(Default::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_cover_the_contracts_method_table() {
        let markers: Vec<_> = methods::MARKERS.to_vec();
        let table: Vec<_> = t3_contracts::METHODS
            .iter()
            .map(|m| (m.tag, m.is_stream))
            .collect();
        assert_eq!(markers, table);
        assert_eq!(methods::ServerProbe::TAG, "server.probe");
        fn stream<M: StreamMethod>() {}
        fn unary<M: UnaryMethod>() {}
        stream::<methods::TerminalAttach>();
        stream::<methods::OrchestrationSubscribeShell>();
        unary::<methods::ServerGetSettings>();
    }
}
