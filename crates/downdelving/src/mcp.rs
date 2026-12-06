//! The small subset of MCP the door speaks, by hand.
//!
//! Messages are JSON-RPC 2.0 objects, one per line, each line ended by `\n`.
//! Methods: `initialize`, `ping`, `tools/list` and `tools/call`; the
//! protocol's notifications (`notifications/...`, such as
//! `notifications/initialized`) are accepted and ignored. Batches are not
//! supported. There are exactly two tools, [`TOOL_NAMES`]. The door logs
//! every other method before refusing it (see `door::respond`).
//!
//! The rule for replies, which [`Incoming::expects_reply`] states and
//! `connect` relies on: every non-blank line that is not a notification or a
//! response gets exactly one reply line, in order. A line that is not valid
//! JSON, or not a valid request, gets an error reply with `id` null (or its
//! own id, where it has a usable one).

use serde_json::{Map, Value, json};

/// Protocol versions this door accepts, newest first. A client asking for
/// another is offered the newest.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// The door's tools, in the order `tools/list` gives them. `doors` prints this
/// same list, so the two cannot drift apart.
pub const TOOL_NAMES: [&str; 2] = ["look", "go"];

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;

/// One line from a client, sorted by what must be done with it.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// Empty or whitespace only: ignored, no reply.
    Blank,
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// A request without an id: no reply.
    Notification { method: String, params: Value },
    /// A response from the client: the door asks nothing, so it is ignored.
    Response,
    /// Not a valid request: an error reply.
    Invalid {
        id: Value,
        code: i64,
        message: String,
    },
}

impl Incoming {
    /// Whether the door sends exactly one reply line for this one.
    pub fn expects_reply(&self) -> bool {
        matches!(self, Incoming::Request { .. } | Incoming::Invalid { .. })
    }

    /// The id a reply to this carries.
    pub fn reply_id(&self) -> Value {
        match self {
            Incoming::Request { id, .. } | Incoming::Invalid { id, .. } => id.clone(),
            _ => Value::Null,
        }
    }
}

fn usable_id(id: &Option<Value>) -> bool {
    matches!(id, Some(Value::String(_) | Value::Number(_)))
}

/// Sorts one line (without its `\n`).
pub fn classify(line: &str) -> Incoming {
    if line.trim().is_empty() {
        return Incoming::Blank;
    }
    let invalid = |id: Value, code, message: &str| Incoming::Invalid {
        id,
        code,
        message: message.to_string(),
    };
    let value: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return invalid(Value::Null, PARSE_ERROR, &format!("parse error: {e}")),
    };
    let Value::Object(mut obj) = value else {
        return invalid(
            Value::Null,
            INVALID_REQUEST,
            "a message must be one JSON object; batches are not supported",
        );
    };
    let id = obj.remove("id");
    let reply_id = if usable_id(&id) {
        id.clone().unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    match obj.remove("method") {
        Some(Value::String(method)) => match id {
            None => Incoming::Notification {
                method,
                params: obj.remove("params").unwrap_or(Value::Null),
            },
            Some(_) if usable_id(&id) => Incoming::Request {
                id: reply_id,
                method,
                params: obj.remove("params").unwrap_or(Value::Null),
            },
            Some(_) => invalid(
                Value::Null,
                INVALID_REQUEST,
                "`id` must be a string or a number",
            ),
        },
        Some(_) => invalid(reply_id, INVALID_REQUEST, "`method` must be a string"),
        None if obj.contains_key("result") || obj.contains_key("error") => Incoming::Response,
        None => invalid(reply_id, INVALID_REQUEST, "no `method`"),
    }
}

/// Whether a notification's method is one of the protocol's own, which
/// change nothing (RFD 0011, Z5: "the protocol's fixed methods are
/// `initialize`, `ping`, `tools/list` and its notifications").
///
/// These are deliberately not logged: they are fixed methods, and K3 asks a
/// record only of requests that are not. The door acts on no notification
/// at all, of any method; it only reads and drops it. The registry entry
/// `milestone-socket-door` records the door as accepting `notifications/*`
/// and acting on none, which is why the whole namespace is taken here rather
/// than a list of MCP's client notifications.
pub fn is_fixed_notification(method: &str) -> bool {
    method.starts_with("notifications/")
}

pub fn result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// The result of `initialize`.
pub fn initialize_result(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = PROTOCOL_VERSIONS
        .iter()
        .find(|v| Some(**v) == asked)
        .unwrap_or(&PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "downdelving", "version": env!("CARGO_PKG_VERSION") },
        "instructions": "You are a character in Downdelving, a text world. Use `look` to see where you are and `go` with an exit's name to move.",
    })
}

/// The tool definitions `tools/list` returns, one per name in [`TOOL_NAMES`].
pub fn tool_definitions() -> Vec<Value> {
    TOOL_NAMES
        .iter()
        .map(|name| match *name {
            "look" => json!({
                "name": "look",
                "description": "Look around: the place you are in, its description, and its exits.",
                "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            }),
            "go" => json!({
                "name": "go",
                "description": "Go through one of the exits of the place you are in, by the exit's name as `look` lists it.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "exit": { "type": "string", "description": "The exit's name, such as \"east\"." }
                    },
                    "required": ["exit"],
                    "additionalProperties": false,
                },
            }),
            other => unreachable!("no definition for tool {other}"),
        })
        .collect()
}

/// A `tools/call` result carrying text.
pub fn tool_text(text: &str, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

/// A tool call taken apart: the tool's name and its arguments, checked
/// against the tool's schema.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolCall {
    Look,
    Go { exit: String },
}

/// Why a `tools/call` could not be taken apart. `UnknownTool` and `BadParams`
/// are JSON-RPC errors; `BadArguments` is a tool result with `isError`, so the
/// agent reads the message.
#[derive(Debug, Clone, PartialEq)]
pub enum CallError {
    BadParams(String),
    UnknownTool(String),
    BadArguments(String),
}

/// Reads the `params` of a `tools/call`.
pub fn parse_tool_call(params: &Value) -> Result<ToolCall, CallError> {
    let Some(params) = params.as_object() else {
        return Err(CallError::BadParams("`params` must be an object".into()));
    };
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err(CallError::BadParams(
            "`params.name` must be a string".into(),
        ));
    };
    if !TOOL_NAMES.contains(&name) {
        return Err(CallError::UnknownTool(format!(
            "there is no tool `{name}`; the tools are {}",
            TOOL_NAMES.join(" and ")
        )));
    }
    let empty = Map::new();
    let args = match params.get("arguments") {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(m)) => m,
        Some(_) => {
            return Err(CallError::BadArguments(
                "`arguments` must be an object".into(),
            ));
        }
    };
    match name {
        "look" => {
            if let Some(k) = args.keys().next() {
                return Err(CallError::BadArguments(format!(
                    "look takes no arguments, but was given `{k}`"
                )));
            }
            Ok(ToolCall::Look)
        }
        "go" => {
            if let Some(k) = args.keys().find(|k| *k != "exit") {
                return Err(CallError::BadArguments(format!(
                    "go takes only `exit`, but was given `{k}`"
                )));
            }
            match args.get("exit") {
                Some(Value::String(exit)) if !exit.trim().is_empty() => {
                    Ok(ToolCall::Go { exit: exit.clone() })
                }
                _ => Err(CallError::BadArguments(
                    "go needs `exit`: the name of an exit, as `look` lists it".into(),
                )),
            }
        }
        other => unreachable!("tool {other} is in TOOL_NAMES but not handled"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_lines() {
        assert_eq!(classify("  "), Incoming::Blank);
        assert_eq!(
            classify(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            Incoming::Notification {
                method: "notifications/initialized".into(),
                params: Value::Null
            }
        );
        assert!(is_fixed_notification("notifications/initialized"));
        assert!(!is_fixed_notification("tools/call"));
        assert_eq!(
            classify(r#"{"jsonrpc":"2.0","id":3,"result":{}}"#),
            Incoming::Response
        );
        assert_eq!(
            classify(r#"{"jsonrpc":"2.0","id":"a","method":"ping"}"#),
            Incoming::Request {
                id: json!("a"),
                method: "ping".into(),
                params: Value::Null
            }
        );
        for (line, code, id) in [
            ("{not json", PARSE_ERROR, Value::Null),
            ("[1,2]", INVALID_REQUEST, Value::Null),
            (r#"{"id":7}"#, INVALID_REQUEST, json!(7)),
            (r#"{"id":7,"method":5}"#, INVALID_REQUEST, json!(7)),
            (r#"{"id":{},"method":"ping"}"#, INVALID_REQUEST, Value::Null),
        ] {
            let c = classify(line);
            assert!(c.expects_reply(), "{line}");
            assert_eq!(c.reply_id(), id, "{line}");
            assert!(
                matches!(c, Incoming::Invalid { code: c2, .. } if c2 == code),
                "{line}"
            );
        }
    }

    #[test]
    fn parses_tool_calls() {
        assert_eq!(
            parse_tool_call(&json!({"name": "look"})),
            Ok(ToolCall::Look)
        );
        assert_eq!(
            parse_tool_call(&json!({"name": "go", "arguments": {"exit": "east"}})),
            Ok(ToolCall::Go {
                exit: "east".into()
            })
        );
        assert!(matches!(
            parse_tool_call(&json!({"name": "go", "arguments": {}})),
            Err(CallError::BadArguments(_))
        ));
        assert!(matches!(
            parse_tool_call(&json!({"name": "look", "arguments": {"x": 1}})),
            Err(CallError::BadArguments(_))
        ));
        assert!(matches!(
            parse_tool_call(&json!({"name": "fly"})),
            Err(CallError::UnknownTool(_))
        ));
        assert!(matches!(
            parse_tool_call(&json!("look")),
            Err(CallError::BadParams(_))
        ));
    }

    #[test]
    fn every_tool_has_a_definition() {
        let names: Vec<_> = tool_definitions()
            .iter()
            .map(|d| d["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, TOOL_NAMES);
    }

    #[test]
    fn negotiates_protocol_version() {
        assert_eq!(
            initialize_result(&json!({"protocolVersion": "2024-11-05"}))["protocolVersion"],
            "2024-11-05"
        );
        assert_eq!(
            initialize_result(&json!({"protocolVersion": "1999-01-01"}))["protocolVersion"],
            PROTOCOL_VERSIONS[0]
        );
    }
}
