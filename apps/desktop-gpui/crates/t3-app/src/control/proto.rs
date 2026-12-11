//! Wire shapes of the control socket: error codes and response lines.

use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    BadRequest,
    UnknownCommand,
    NotFound,
    NotActionable,
    Timeout,
    Busy,
    PathNotAllowed,
    Unsupported,
    Internal,
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Code::BadRequest => "bad_request",
            Code::UnknownCommand => "unknown_command",
            Code::NotFound => "not_found",
            Code::NotActionable => "not_actionable",
            Code::Timeout => "timeout",
            Code::Busy => "busy",
            Code::PathNotAllowed => "path_not_allowed",
            Code::Unsupported => "unsupported",
            Code::Internal => "internal",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ControlError {
    pub code: Code,
    pub message: String,
    pub details: Option<Value>,
}

impl ControlError {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        ControlError {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn bad(message: impl Into<String>) -> Self {
        Self::new(Code::BadRequest, message)
    }

    pub fn not_found(id: &str) -> Self {
        Self::new(Code::NotFound, format!("no node with id \"{id}\""))
            .with_details(json!({ "id": id }))
    }
}

pub type Reply = Result<Value, ControlError>;

/// Every command, in the order the spec lists them.
pub const COMMANDS: &[&str] = &[
    "ping",
    "ready",
    "tree",
    "act",
    "scroll",
    "type",
    "screenshot",
    "wait",
];

pub fn line(id: &Value, reply: &Reply) -> String {
    let value = match reply {
        Ok(result) => json!({ "id": id, "ok": true, "result": result }),
        Err(error) => {
            let mut body = json!({ "code": error.code.as_str(), "message": error.message });
            if let Some(details) = &error.details {
                body["details"] = details.clone();
            }
            json!({ "id": id, "ok": false, "error": body })
        }
    };
    let mut text = value.to_string();
    text.push('\n');
    text
}

pub fn unknown_command(cmd: &str) -> ControlError {
    ControlError::new(Code::UnknownCommand, format!("unknown command `{cmd}`"))
        .with_details(json!({ "known": COMMANDS }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_lines_carry_code_message_and_details() {
        let text = line(&json!(7), &Err(ControlError::not_found("thread-row:abc")));
        let parsed: Value = serde_json::from_str(text.trim_end()).unwrap();
        assert_eq!(parsed["id"], 7);
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["error"]["code"], "not_found");
        assert_eq!(parsed["error"]["details"]["id"], "thread-row:abc");
        assert!(text.ends_with('\n') && text.matches('\n').count() == 1);
    }

    #[test]
    fn unknown_commands_list_the_known_ones() {
        let error = unknown_command("nope");
        assert_eq!(error.code, Code::UnknownCommand);
        assert_eq!(error.details.unwrap()["known"][0], "ping");
    }
}
