//! Effect RPC envelopes on `/ws` (R2 §1). JSON text frames; a frame may carry one message or an
//! array of messages.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// Client-chosen request id. Sent as a string; the server may echo it as a string or a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(pub u64);

impl Serialize for RequestId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for RequestId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Number(u64),
            Text(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Number(id) => Ok(Self(id)),
            Raw::Text(text) => text.parse().map(Self).map_err(serde::de::Error::custom),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "_tag")]
pub enum FromClient {
    Request {
        id: RequestId,
        tag: String,
        payload: Value,
        headers: Vec<(String, String)>,
    },
    Ack {
        #[serde(rename = "requestId")]
        request_id: RequestId,
    },
    Interrupt {
        #[serde(rename = "requestId")]
        request_id: RequestId,
        interruptors: Vec<u64>,
    },
    Ping,
    Eof,
}

impl FromClient {
    pub fn request(id: RequestId, tag: impl Into<String>, payload: Value) -> Self {
        Self::Request {
            id,
            tag: tag.into(),
            payload,
            headers: Vec::new(),
        }
    }

    pub fn interrupt(request_id: RequestId) -> Self {
        Self::Interrupt {
            request_id,
            interruptors: Vec::new(),
        }
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string(self).expect("envelopes always serialize")
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "_tag")]
pub enum FromServer {
    Chunk {
        #[serde(rename = "requestId")]
        request_id: RequestId,
        values: Vec<Value>,
    },
    Exit {
        #[serde(rename = "requestId")]
        request_id: RequestId,
        exit: Exit,
    },
    /// The whole connection failed.
    Defect {
        defect: Value,
    },
    Pong,
}

impl FromServer {
    /// Decodes one text frame, which holds a single message or an array of them.
    pub fn decode_frame(text: &str) -> serde_json::Result<Vec<Self>> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Frame {
            Many(Vec<FromServer>),
            One(FromServer),
        }
        Ok(match serde_json::from_str(text)? {
            Frame::Many(messages) => messages,
            Frame::One(message) => vec![message],
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "_tag")]
pub enum Exit {
    Success { value: Value },
    Failure { cause: Vec<Cause> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "_tag")]
pub enum Cause {
    /// A typed error from the RPC's error schema (`{_tag: "...Error", ...}`).
    Fail {
        error: Value,
    },
    Die {
        defect: Value,
    },
    Interrupt {
        #[serde(rename = "fiberId", default)]
        fiber_id: Option<Value>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn encodes_client_messages_like_effect() {
        let request = FromClient::request(RequestId(7), "orchestration.subscribeShell", json!({}));
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({"_tag": "Request", "id": "7", "tag": "orchestration.subscribeShell", "payload": {}, "headers": []})
        );
        assert_eq!(
            serde_json::to_value(FromClient::Ack {
                request_id: RequestId(7)
            })
            .unwrap(),
            json!({"_tag": "Ack", "requestId": "7"})
        );
        assert_eq!(
            serde_json::to_value(FromClient::interrupt(RequestId(3))).unwrap(),
            json!({"_tag": "Interrupt", "requestId": "3", "interruptors": []})
        );
        assert_eq!(FromClient::Ping.to_text(), r#"{"_tag":"Ping"}"#);
        assert_eq!(FromClient::Eof.to_text(), r#"{"_tag":"Eof"}"#);
    }

    #[test]
    fn decodes_server_messages_with_string_or_number_ids() {
        let frames = FromServer::decode_frame(
            r#"[{"_tag":"Chunk","requestId":0,"values":[{"kind":"synchronized"}]},{"_tag":"Pong"}]"#,
        )
        .unwrap();
        assert_eq!(
            frames,
            vec![
                FromServer::Chunk {
                    request_id: RequestId(0),
                    values: vec![json!({"kind": "synchronized"})]
                },
                FromServer::Pong
            ]
        );
        let exit = FromServer::decode_frame(
            r#"{"_tag":"Exit","requestId":"12","exit":{"_tag":"Success","value":{"sequence":4}}}"#,
        )
        .unwrap();
        assert_eq!(
            exit,
            vec![FromServer::Exit {
                request_id: RequestId(12),
                exit: Exit::Success {
                    value: json!({"sequence": 4})
                }
            }]
        );
    }

    #[test]
    fn decodes_every_failure_cause() {
        let text = r#"{"_tag":"Exit","requestId":"1","exit":{"_tag":"Failure","cause":[
            {"_tag":"Fail","error":{"_tag":"OrchestrationV2DispatchCommandError","message":"no"}},
            {"_tag":"Die","defect":"boom"},
            {"_tag":"Interrupt","fiberId":null},
            {"_tag":"Interrupt"}]}}"#;
        let Some(FromServer::Exit { exit, .. }) = FromServer::decode_frame(text).unwrap().pop()
        else {
            panic!("expected one exit");
        };
        assert_eq!(
            exit,
            Exit::Failure {
                cause: vec![
                    Cause::Fail {
                        error: json!({"_tag": "OrchestrationV2DispatchCommandError", "message": "no"})
                    },
                    Cause::Die {
                        defect: json!("boom")
                    },
                    Cause::Interrupt { fiber_id: None },
                    Cause::Interrupt { fiber_id: None },
                ]
            }
        );
        assert_eq!(
            FromServer::decode_frame(r#"{"_tag":"Defect","defect":{"message":"x"}}"#).unwrap(),
            vec![FromServer::Defect {
                defect: json!({"message": "x"})
            }]
        );
    }
}
