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

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fmt;

/// An access token or ticket. Only expose its contents at the wire boundary.
#[derive(Clone, Deserialize)]
#[serde(transparent)]
pub struct Credential(String);

impl Credential {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl From<String> for Credential {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for Credential {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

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
    fn credential_diagnostics_are_redacted() {
        const SECRET: &str = "sentinel-credential";
        let base = format!("https://user:{SECRET}@example.com/?credential={SECRET}");
        let mut config = SessionConfig::new(base.parse().unwrap(), Auth::Bearer(SECRET.into()));
        config.ws_url = Some(
            format!("wss://example.com/ws?wsTicket={SECRET}")
                .parse()
                .unwrap(),
        );
        let token: http::AccessToken = serde_json::from_value(serde_json::json!({
            "access_token": SECRET, "token_type": "Bearer"
        }))
        .unwrap();
        let diagnostics = [
            ("Bearer", format!("{:?}", config.auth)),
            ("Ticket", format!("{:?}", Auth::Ticket(SECRET.into()))),
            (
                "TicketFromBearer",
                format!("{:?}", Auth::TicketFromBearer(SECRET.into())),
            ),
            ("SessionConfig", format!("{config:?}")),
            (
                "SupervisorConfig",
                format!("{:?}", SupervisorConfig::new(config)),
            ),
            ("AccessToken", format!("{token:?}")),
            ("access_token", format!("{:?}", token.access_token)),
        ];
        let leaking: Vec<_> = diagnostics
            .iter()
            .filter_map(|(name, text)| {
                (text.contains(SECRET) || !text.contains("<redacted>")).then_some(name)
            })
            .collect();
        assert!(leaking.is_empty(), "unredacted diagnostics: {leaking:?}");
    }

    #[test]
    fn error_diagnostics_do_not_echo_response_bodies() {
        let secret = "sentinel-credential";
        let value = serde_json::json!({"access_token": secret});
        for err in [
            ConnectError::Unauthorized {
                status: 401,
                body: Some(value.clone()),
            },
            ConnectError::Http {
                status: 500,
                body: Some(value.to_string()),
            },
            ConnectError::ProtocolIncompatible {
                detail: value.to_string(),
            },
            ConnectError::Permission {
                detail: value.to_string(),
            },
        ] {
            assert!(!format!("{err:?} {err}").contains(secret));
        }
        for err in [
            RpcError::Failure(value.clone()),
            RpcError::Defect(value.clone()),
            RpcError::Transport(TransportError::ProtocolDefect(value.clone())),
            RpcError::Codec {
                message: secret.into(),
                raw: value.to_string(),
            },
        ] {
            assert!(!format!("{err:?} {err}").contains(secret));
        }
    }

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
