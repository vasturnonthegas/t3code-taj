//! HTTP side-channel: credential exchange, wsTicket minting and environment discovery.
//!
//! Requests run on `blocking`'s thread pool, so each function returns a runtime-agnostic
//! future. Redirects are refused: a credential must never follow one to another origin.

use crate::{Credential, error::ConnectError};
use serde::Deserialize;
use serde_json::Value;
use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;
use url::Url;

fn agent() -> ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT
        .get_or_init(|| {
            ureq::AgentBuilder::new()
                .redirects(0)
                .timeout(Duration::from_secs(15))
                .build()
        })
        .clone()
}

fn endpoint(base: &Url, path: &str) -> Result<Url, ConnectError> {
    base.join(path)
        .map_err(|e| ConnectError::Transport(format!("bad url: {e}")))
}

fn http_error(error: ureq::Error) -> ConnectError {
    match error {
        ureq::Error::Status(status, response) => {
            let body = response.into_string().ok();
            match status {
                401 | 403 => ConnectError::Unauthorized {
                    status,
                    body: body.as_deref().and_then(|b| serde_json::from_str(b).ok()),
                },
                _ => ConnectError::Http { status, body },
            }
        }
        // Transport's Display includes the entire request URL.
        ureq::Error::Transport(t) => ConnectError::Transport(t.kind().to_string()),
    }
}

fn json<T: serde::de::DeserializeOwned>(response: ureq::Response) -> Result<T, ConnectError> {
    response
        .into_json()
        .map_err(|_| ConnectError::Transport("invalid HTTP response body".into()))
}

/// `AuthAccessTokenResult` (packages/contracts/src/auth.ts:244-251).
#[derive(Debug, Clone, Deserialize)]
pub struct AccessToken {
    pub access_token: Credential,
    pub token_type: String,
    #[serde(default)]
    pub expires_in: Option<u64>,
    #[serde(default)]
    pub scope: Option<String>,
}

/// Exchanges a one-time pairing code, or a derived desktop bootstrap token, for a Bearer
/// access token: `POST /oauth/token` (wire-protocol.md §2.2, both paths share this body).
pub async fn exchange_credential(
    http_base: &Url,
    credential: &str,
    client_label: &str,
) -> Result<AccessToken, ConnectError> {
    let url = endpoint(http_base, "/oauth/token")?;
    let credential = credential.to_owned();
    let label = client_label.to_owned();
    let os = crate::ClientInfo::default().os;
    blocking::unblock(move || {
        let response = agent()
            .post(url.as_str())
            .send_form(&[
                (
                    "grant_type",
                    "urn:ietf:params:oauth:grant-type:token-exchange",
                ),
                ("subject_token", &credential),
                (
                    "subject_token_type",
                    "urn:t3:params:oauth:token-type:environment-bootstrap",
                ),
                (
                    "requested_token_type",
                    "urn:ietf:params:oauth:token-type:access_token",
                ),
                ("client_label", &label),
                ("client_device_type", "desktop"),
                ("client_os", os),
            ])
            .map_err(http_error)?;
        json(response)
    })
    .await
}

/// Mints a short-lived `rpc` wsTicket. Servers that predate ticket audiences answer 404 on
/// `/rpc`; their bare route issues the same unbound ticket
/// (packages/client-runtime/src/authorization/remote.ts:196-215).
pub async fn mint_ws_ticket(http_base: &Url, bearer: &str) -> Result<Credential, ConnectError> {
    #[derive(Deserialize)]
    struct Ticket {
        ticket: Credential,
    }
    let scoped = endpoint(http_base, "/api/auth/websocket-ticket/rpc")?;
    let bare = endpoint(http_base, "/api/auth/websocket-ticket")?;
    let auth = format!("Bearer {bearer}");
    blocking::unblock(move || {
        let post = |url: &Url| {
            agent()
                .post(url.as_str())
                .set("Authorization", &auth)
                .call()
                .map_err(http_error)
        };
        let response = match post(&scoped) {
            Err(ConnectError::Http { status: 404, .. }) => post(&bare),
            other => other,
        }?;
        Ok(json::<Ticket>(response)?.ticket)
    })
    .await
}

/// The parts of `ExecutionEnvironmentDescriptor` the transport needs.
#[derive(Clone)]
pub struct Descriptor {
    pub environment_id: String,
    pub orchestration_protocol_version: u64,
    pub ws_ack_window: Option<u32>,
    pub raw: Value,
}

impl fmt::Debug for Descriptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Descriptor")
            .field("environment_id", &self.environment_id)
            .field(
                "orchestration_protocol_version",
                &self.orchestration_protocol_version,
            )
            .field("ws_ack_window", &self.ws_ack_window)
            .finish_non_exhaustive()
    }
}

/// `GET /.well-known/t3/environment` (unauthenticated discovery).
pub async fn fetch_descriptor(http_base: &Url) -> Result<Descriptor, ConnectError> {
    let url = endpoint(http_base, "/.well-known/t3/environment")?;
    blocking::unblock(move || {
        let raw: Value = json(agent().get(url.as_str()).call().map_err(http_error)?)?;
        Ok(Descriptor {
            environment_id: raw["environmentId"].as_str().unwrap_or_default().to_owned(),
            orchestration_protocol_version: raw["orchestrationProtocolVersion"]
                .as_u64()
                .unwrap_or_default(),
            ws_ack_window: raw["capabilities"]["wsAckWindow"]
                .as_u64()
                .map(|n| n.min(u32::MAX as u64) as u32),
            raw,
        })
    })
    .await
}
