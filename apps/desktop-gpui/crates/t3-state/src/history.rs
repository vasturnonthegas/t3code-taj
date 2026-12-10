//! `GET /api/orchestration/threads/:threadId/history`: older turns above a bounded snapshot.

use crate::thread::{HistoryPage, decode_history_page};
use std::sync::OnceLock;
use std::time::Duration;
use t3_client::Credential;
use url::Url;

/// `DEFAULT_THREAD_HISTORY_TIMEOUT_MS` (`threadHistoryHttp.ts:14`).
const TIMEOUT: Duration = Duration::from_secs(6);

fn agent() -> ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT
        .get_or_init(|| {
            ureq::AgentBuilder::new()
                .redirects(0)
                .timeout(TIMEOUT)
                .build()
        })
        .clone()
}

/// Fetches one page of older history (`fetchEnvironmentThreadHistoryPage`,
/// `threadHistoryHttp.ts:16-54`) in expanded form: none of `dedupeBodies`, `compactIds`,
/// `compactItemBodies`, `deferWork` or `deferTurns` is sent (D14).
pub async fn fetch_history_page(
    http_base: &Url,
    bearer: &Credential,
    thread_id: &str,
    cursor: &str,
) -> Result<HistoryPage, String> {
    let mut url = http_base.clone();
    url.path_segments_mut()
        .map_err(|_| "http base cannot be a base URL".to_owned())?
        .clear()
        .extend(["api", "orchestration", "threads", thread_id, "history"]);
    url.query_pairs_mut().clear().append_pair("cursor", cursor);
    let authorization = format!("Bearer {}", bearer.expose());
    blocking::unblock(move || {
        let response = agent()
            .get(url.as_str())
            .set("authorization", &authorization)
            .set("x-t3-orchestration-protocol", "2")
            .call()
            .map_err(|error| match error {
                ureq::Error::Status(status, _) => {
                    format!("history request failed with HTTP {status}")
                }
                // Transport's Display includes the request URL; keep only the kind.
                ureq::Error::Transport(t) => format!("history request failed: {}", t.kind()),
            })?;
        let body: serde_json::Value = response
            .into_json()
            .map_err(|_| "invalid history response body".to_owned())?;
        decode_history_page(body)
    })
    .await
}
