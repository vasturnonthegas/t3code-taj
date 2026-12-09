//! Local desktop auth (R2 §2, R4 §3(c)): bootstrap token → bearer → short-lived socket ticket.

use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use reqwest::StatusCode;
use serde::Deserialize;
use sha2::Sha256;
use url::Url;

use crate::Error;

pub const ORCHESTRATION_PROTOCOL: &str = "2";
const PROTOCOL_HEADER: &str = "x-t3-orchestration-protocol";
const BOOTSTRAP_TOKEN_WINDOW_MS: u64 = 12 * 60 * 60 * 1000;
const EXCHANGE_RETRY_FOR: Duration = Duration::from_secs(60);
const EXCHANGE_RETRY_EVERY: Duration = Duration::from_millis(500);
/// Shown in the server's list of signed-in clients.
const CLIENT_LABEL: &str = "Tern";

/// How to reach and sign in to one server.
#[derive(Clone, Debug)]
pub struct Credentials {
    pub http_base: Url,
    pub secret: Secret,
}

#[derive(Clone)]
pub enum Secret {
    /// A desktop bootstrap token (the local sidecar); exchanged for a bearer at `/oauth/token`.
    BootstrapToken(String),
    /// An already-issued bearer, e.g. for a remote server.
    Bearer(String),
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::BootstrapToken(_) => "BootstrapToken(..)",
            Self::Bearer(_) => "Bearer(..)",
        })
    }
}

impl Credentials {
    pub fn bootstrap(http_base: Url, bootstrap_token: impl Into<String>) -> Self {
        Self {
            http_base,
            secret: Secret::BootstrapToken(bootstrap_token.into()),
        }
    }

    pub fn bearer(http_base: Url, token: impl Into<String>) -> Self {
        Self {
            http_base,
            secret: Secret::Bearer(token.into()),
        }
    }
}

/// `hex(HMAC-SHA256(secret, "t3-desktop-bootstrap:" + floor(now / 12h)))`, as the server checks it
/// (`packages/shared/src/desktopBootstrapToken.ts`).
pub fn desktop_bootstrap_token(secret: &str, now_ms: u64) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes keys of any length");
    mac.update(
        format!(
            "t3-desktop-bootstrap:{}",
            now_ms / BOOTSTRAP_TOKEN_WINDOW_MS
        )
        .as_bytes(),
    );
    hex::encode(mac.finalize().into_bytes())
}

/// `ws(s)://host/ws?wsTicket=…&orchestrationProtocol=2`.
pub fn socket_url(http_base: &Url, ticket: &str) -> Result<Url, Error> {
    let mut url = http_base
        .join("/ws")
        .map_err(|e| Error::Http(e.to_string()))?;
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|()| Error::Http(format!("cannot make a socket URL from {http_base}")))?;
    url.query_pairs_mut()
        .clear()
        .append_pair("wsTicket", ticket)
        .append_pair("orchestrationProtocol", ORCHESTRATION_PROTOCOL);
    Ok(url)
}

#[derive(Deserialize)]
struct TokenResult {
    access_token: String,
}

#[derive(Deserialize)]
struct TicketResult {
    ticket: String,
}

/// Exchanges a bootstrap token for a bearer, retrying while the server is still starting.
pub(crate) async fn exchange_bootstrap_token(
    http: &reqwest::Client,
    http_base: &Url,
    token: &str,
) -> Result<String, Error> {
    let url = http_base
        .join("/oauth/token")
        .map_err(|e| Error::Http(e.to_string()))?;
    let form = [
        (
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        ),
        ("subject_token", token),
        (
            "subject_token_type",
            "urn:t3:params:oauth:token-type:environment-bootstrap",
        ),
        (
            "requested_token_type",
            "urn:ietf:params:oauth:token-type:access_token",
        ),
        ("client_label", CLIENT_LABEL),
        ("client_device_type", "desktop"),
    ];
    let deadline = Instant::now() + EXCHANGE_RETRY_FOR;
    loop {
        let response = http
            .post(url.clone())
            .header(PROTOCOL_HEADER, ORCHESTRATION_PROTOCOL)
            .form(&form)
            .send()
            .await;
        let retry = match response {
            Ok(response) if response.status().is_success() => {
                let body: TokenResult = response
                    .json()
                    .await
                    .map_err(|e| Error::Http(format!("token exchange: {e}")))?;
                return Ok(body.access_token);
            }
            Ok(response) if is_transient(response.status()) => {
                format!("token exchange: HTTP {}", response.status())
            }
            Ok(response) => return Err(status_error("token exchange", response).await),
            Err(error) if error.is_connect() || error.is_timeout() => {
                format!("token exchange: {error}")
            }
            Err(error) => return Err(Error::Http(format!("token exchange: {error}"))),
        };
        if Instant::now() >= deadline {
            return Err(Error::Http(retry));
        }
        tokio::time::sleep(EXCHANGE_RETRY_EVERY).await;
    }
}

pub(crate) async fn websocket_ticket(
    http: &reqwest::Client,
    http_base: &Url,
    bearer: &str,
) -> Result<String, Error> {
    let url = http_base
        .join("/api/auth/websocket-ticket")
        .map_err(|e| Error::Http(e.to_string()))?;
    let response = http
        .post(url)
        .header(PROTOCOL_HEADER, ORCHESTRATION_PROTOCOL)
        .bearer_auth(bearer)
        .send()
        .await
        .map_err(|e| Error::Http(format!("socket ticket: {e}")))?;
    if !response.status().is_success() {
        return Err(status_error("socket ticket", response).await);
    }
    let body: TicketResult = response
        .json()
        .await
        .map_err(|e| Error::Http(format!("socket ticket: {e}")))?;
    Ok(body.ticket)
}

fn is_transient(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT
    )
}

async fn status_error(what: &str, response: reqwest::Response) -> Error {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    describe_status(what, status, &body)
}

/// Server errors are JSON (`{_tag, message?, reason?, traceId}`); keep the readable part.
fn describe_status(what: &str, status: StatusCode, body: &str) -> Error {
    let json = serde_json::from_str::<serde_json::Value>(body).ok();
    let field = |key: &str| {
        json.as_ref()
            .and_then(|json| json.get(key))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let detail = field("message")
        .or_else(|| field("reason").map(|reason| reason.replace('_', " ")))
        .unwrap_or_else(|| body.trim().to_owned());
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        Error::Unauthorized(format!(
            "The server refused this app's credentials ({detail})"
        ))
    } else {
        Error::Http(format!("{what}: HTTP {status} {detail}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_token_matches_the_server_derivation() {
        // node: hex(hmac_sha256(utf8("secret"), utf8("t3-desktop-bootstrap:1"))), see desktopBootstrapToken.ts
        assert_eq!(
            desktop_bootstrap_token("secret", BOOTSTRAP_TOKEN_WINDOW_MS + 5),
            "cafc7bd90664460949f40741d82c4b67a23963ccde52f4da8e32c3b31cdc923e"
        );
        assert_eq!(
            desktop_bootstrap_token("secret", 0),
            desktop_bootstrap_token("secret", BOOTSTRAP_TOKEN_WINDOW_MS - 1)
        );
    }

    #[test]
    fn status_errors_keep_the_readable_part() {
        let body = r#"{"_tag":"EnvironmentAuthInvalidError","code":"auth_invalid","reason":"invalid_credential","traceId":"222b"}"#;
        let error = describe_status("socket ticket", StatusCode::UNAUTHORIZED, body);
        assert!(
            matches!(&error, Error::Unauthorized(message) if message == "The server refused this app's credentials (invalid credential)"),
            "{error:?}"
        );
        let error = describe_status("socket ticket", StatusCode::BAD_REQUEST, "plain text ");
        assert!(
            matches!(&error, Error::Http(message) if message == "socket ticket: HTTP 400 Bad Request plain text"),
            "{error:?}"
        );
    }

    #[test]
    fn socket_url_carries_ticket_and_protocol() {
        let base = Url::parse("http://127.0.0.1:14110").unwrap();
        assert_eq!(
            socket_url(&base, "t k").unwrap().as_str(),
            "ws://127.0.0.1:14110/ws?wsTicket=t+k&orchestrationProtocol=2"
        );
        let base = Url::parse("https://example.test/").unwrap();
        assert!(
            socket_url(&base, "x")
                .unwrap()
                .as_str()
                .starts_with("wss://example.test/ws?")
        );
    }
}
