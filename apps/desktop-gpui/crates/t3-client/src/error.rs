use serde_json::Value;
use std::fmt;

/// Why a request ended without a server answer.
#[derive(Clone)]
pub enum TransportError {
    /// Never written to a socket: no live session, or the session ended first. Safe to retry.
    NotSent,
    /// Written, then the socket dropped. The server may or may not have applied it.
    Lost,
    /// This client closed the session (or dropped the call) before the answer.
    Closed,
    /// The server sent a connection-level `Defect` frame, which fails every in-flight request.
    ProtocolDefect(Value),
}

impl fmt::Debug for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotSent => "NotSent",
            Self::Lost => "Lost",
            Self::Closed => "Closed",
            Self::ProtocolDefect(_) => "ProtocolDefect(<redacted>)",
        })
    }
}

/// How one RPC failed. `E` is the method's declared error union.
pub enum RpcError<E> {
    /// A `Fail` reason: one of the method's declared errors.
    Failure(E),
    /// A request-scoped `Die` reason, e.g. a payload decode failure on the server.
    Defect(Value),
    /// The server ended the request with only an `Interrupt` reason.
    Interrupted,
    Transport(TransportError),
    /// A body did not match its generated type. `raw` is the offending JSON.
    Codec {
        message: String,
        raw: String,
    },
}

impl<E> RpcError<E> {
    pub(crate) fn codec(error: serde_json::Error, raw: &str) -> Self {
        RpcError::Codec {
            message: error.to_string(),
            raw: raw.to_owned(),
        }
    }
}

// Raw peer data is available by matching the variants, never implicitly in logs.
impl<E> fmt::Debug for RpcError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl<E> fmt::Display for RpcError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RpcError::Failure(_) => write!(f, "rpc failed"),
            RpcError::Defect(_) => write!(f, "rpc defect"),
            RpcError::Interrupted => write!(f, "rpc interrupted by the server"),
            RpcError::Transport(TransportError::NotSent) => {
                write!(f, "rpc not sent: not connected")
            }
            RpcError::Transport(TransportError::Lost) => {
                write!(
                    f,
                    "connection lost before the reply; the outcome is unknown"
                )
            }
            RpcError::Transport(TransportError::Closed) => write!(f, "session closed"),
            RpcError::Transport(TransportError::ProtocolDefect(_)) => {
                write!(f, "server protocol defect")
            }
            RpcError::Codec { .. } => write!(f, "rpc body did not decode"),
        }
    }
}

impl<E: fmt::Debug> std::error::Error for RpcError<E> {}

/// Why an established socket ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disconnect {
    /// No inbound frame answered our idle pings in time.
    PingTimeout,
    /// The peer closed the socket.
    Closed,
    Socket(String),
}

/// Why a connection attempt failed or a live session ended.
#[derive(Clone)]
pub enum ConnectError {
    /// 401/403 on upgrade or token exchange. Retrying with the same credential cannot help.
    Unauthorized {
        status: u16,
        body: Option<Value>,
    },
    /// 426 on upgrade, or a descriptor advertising a different orchestration protocol.
    ProtocolIncompatible {
        detail: String,
    },
    /// The server is a different environment than the one this client was configured for.
    EnvironmentMismatch {
        expected: String,
        actual: String,
    },
    /// The session's token lacks a scope the readiness probe needs.
    Permission {
        detail: String,
    },
    /// Any other HTTP status from discovery, ticket minting or the upgrade.
    Http {
        status: u16,
        body: Option<String>,
    },
    Timeout(&'static str),
    Transport(String),
    /// An established session ended.
    Disconnected(Disconnect),
}

impl fmt::Debug for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl ConnectError {
    /// A blocked failure parks the supervisor in `Failed` until `retry()`; it does not back off.
    pub fn is_blocked(&self) -> bool {
        matches!(
            self,
            ConnectError::Unauthorized { .. }
                | ConnectError::ProtocolIncompatible { .. }
                | ConnectError::EnvironmentMismatch { .. }
                | ConnectError::Permission { .. }
        )
    }
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectError::Unauthorized { status, .. } => write!(f, "unauthorized (HTTP {status})"),
            ConnectError::ProtocolIncompatible { .. } => {
                write!(f, "incompatible orchestration protocol")
            }
            ConnectError::EnvironmentMismatch { expected, actual } => {
                write!(f, "expected environment {expected}, server is {actual}")
            }
            ConnectError::Permission { .. } => write!(f, "permission denied"),
            ConnectError::Http { status, .. } => write!(f, "unexpected HTTP {status}"),
            ConnectError::Timeout(what) => write!(f, "{what} timed out"),
            ConnectError::Transport(detail) => write!(f, "transport error: {detail}"),
            ConnectError::Disconnected(d) => write!(f, "disconnected: {d:?}"),
        }
    }
}

impl std::error::Error for ConnectError {}
