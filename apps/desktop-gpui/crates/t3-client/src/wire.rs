//! Effect RPC envelopes (`RpcSerialization.layerJson`): one JSON object per text frame.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

/// A request id. The JSON type is part of the identity: `1` and `"1"` are different requests.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Number(u64),
    String(String),
}

impl std::fmt::Display for RequestId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RequestId::Number(n) => write!(f, "{n}"),
            RequestId::String(s) => write!(f, "{s:?}"),
        }
    }
}

const NO_HEADERS: &[(&str, &str); 0] = &[];

#[derive(Serialize)]
#[serde(tag = "_tag")]
pub(crate) enum Outbound<'a> {
    Request {
        id: &'a RequestId,
        tag: &'a str,
        payload: &'a RawValue,
        // Required: the server concatenates it onto the upgrade headers.
        headers: &'static [(&'static str, &'static str); 0],
    },
    Ack {
        #[serde(rename = "requestId")]
        request_id: &'a RequestId,
    },
    Interrupt {
        #[serde(rename = "requestId")]
        request_id: &'a RequestId,
    },
    Ping,
    Eof,
}

impl<'a> Outbound<'a> {
    pub(crate) fn request(id: &'a RequestId, tag: &'a str, payload: &'a RawValue) -> Self {
        Outbound::Request {
            id,
            tag,
            payload,
            headers: NO_HEADERS,
        }
    }

    pub(crate) fn encode(&self) -> String {
        serde_json::to_string(self).expect("envelopes always serialize")
    }
}

/// A server frame. Item and result bodies stay raw until the consumer decodes them.
#[derive(Debug, Deserialize)]
pub(crate) struct Inbound {
    #[serde(rename = "_tag")]
    pub tag: String,
    #[serde(rename = "requestId", default)]
    pub request_id: Option<RequestId>,
    #[serde(default)]
    pub values: Vec<Box<RawValue>>,
    #[serde(default)]
    pub exit: Option<WireExit>,
    #[serde(default)]
    pub defect: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct WireExit {
    #[serde(rename = "_tag")]
    pub tag: String,
    #[serde(default)]
    pub value: Option<Box<RawValue>>,
    #[serde(default)]
    pub cause: Vec<WireCause>,
}

/// Effect 4 encodes a `Cause` as a flat array of reasons.
#[derive(Debug, Deserialize)]
pub(crate) struct WireCause {
    #[serde(rename = "_tag")]
    pub tag: String,
    #[serde(default)]
    pub error: Option<Box<RawValue>>,
    #[serde(default)]
    pub defect: Option<Value>,
}

/// Reassembles `?frameParts=1` splits: every non-final part starts with U+001E.
#[derive(Default)]
pub(crate) struct FrameJoiner {
    pending: String,
}

impl FrameJoiner {
    pub(crate) fn push(&mut self, text: &str) -> Option<String> {
        if let Some(part) = text.strip_prefix('\u{1e}') {
            self.pending.push_str(part);
            return None;
        }
        if self.pending.is_empty() {
            return Some(text.to_owned());
        }
        let mut whole = std::mem::take(&mut self.pending);
        whole.push_str(text);
        Some(whole)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_keep_their_json_type() {
        let n: RequestId = serde_json::from_str("1").unwrap();
        let s: RequestId = serde_json::from_str("\"1\"").unwrap();
        assert_eq!(n, RequestId::Number(1));
        assert_eq!(s, RequestId::String("1".into()));
        assert_ne!(n, s);
        let ack = Outbound::Ack { request_id: &s }.encode();
        assert_eq!(ack, r#"{"_tag":"Ack","requestId":"1"}"#);
    }

    #[test]
    fn requests_always_carry_headers() {
        let payload = RawValue::from_string("{}".into()).unwrap();
        let id = RequestId::Number(0);
        assert_eq!(
            Outbound::request(&id, "server.probe", &payload).encode(),
            r#"{"_tag":"Request","id":0,"tag":"server.probe","payload":{},"headers":[]}"#
        );
    }

    #[test]
    fn frame_parts_join_on_the_unprefixed_part() {
        let mut j = FrameJoiner::default();
        assert_eq!(j.push("\u{1e}{\"_tag\":"), None);
        assert_eq!(j.push("\u{1e}\"Po"), None);
        assert_eq!(j.push("ng\"}").as_deref(), Some(r#"{"_tag":"Pong"}"#));
        assert_eq!(
            j.push(r#"{"_tag":"Pong"}"#).as_deref(),
            Some(r#"{"_tag":"Pong"}"#)
        );
    }

    #[test]
    fn success_exit_with_null_value_parses() {
        let f: Inbound = serde_json::from_str(
            r#"{"_tag":"Exit","requestId":3,"exit":{"_tag":"Success","value":null}}"#,
        )
        .unwrap();
        let exit = f.exit.unwrap();
        assert_eq!(exit.tag, "Success");
        assert!(exit.value.is_none());
    }
}
