//! The small subset of MCP the door speaks, by hand.
//!
//! Messages are JSON-RPC 2.0 objects, one per line, each line ended by `\n`.
//! Methods: `initialize`, `ping`, `tools/list` and `tools/call`; the
//! protocol's notifications (`notifications/...`, such as
//! `notifications/initialized`) are accepted and ignored. Batches are not
//! supported. The milestone's door has exactly two tools, [`TOOLS`], and logs
//! every other method before refusing it (see `door::respond`). The front
//! door (`crate::front`) speaks the same subset after its pass line, with
//! tools made from `core`'s one table instead ([`table_tool_definitions`],
//! [`parse_table_call`]; RFD 0012 W10, W15).
//!
//! [`Method`] and [`TOOLS`] are what a row of the table of doors
//! (`crate::doors`) is made of: the dispatcher answers only the methods its
//! row lists, `tools/list` and `tools/call` read the row's tools and their
//! arguments, and `doors` prints the same row.
//!
//! The rule for replies, which [`Incoming::expects_reply`] states and
//! `connect` relies on: every non-blank line that is not a notification or a
//! response gets exactly one reply line, in order. A line that is not valid
//! JSON, or not a valid request, gets an error reply with `id` null (or its
//! own id, where it has a usable one).

use downdelving_content::format::is_identifier;
use downdelving_core::session::Request;
use downdelving_core::table::{self, Row};
use serde_json::{Map, Value, json};

/// Protocol versions this door accepts, newest first. A client asking for
/// another is offered the newest.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// A JSON-RPC method a door can answer. A door answers only those its row
/// lists; any other is logged and refused (RFD 0011, Z5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Initialize,
    Ping,
    ToolsList,
    ToolsCall,
    /// MCP's notifications, every message without an id whose method is
    /// under `notifications/`: accepted, and none acted on. Printed as the
    /// one token `notifications/*` (format 1 allows no other name there).
    Notifications,
}

impl Method {
    /// The method's name as `doors` prints it.
    pub fn name(self) -> &'static str {
        match self {
            Method::Initialize => "initialize",
            Method::Ping => "ping",
            Method::ToolsList => "tools/list",
            Method::ToolsCall => "tools/call",
            Method::Notifications => "notifications/*",
        }
    }

    /// Whether a request (a message with an id) named `method` is this one.
    /// A request is never a notification, whatever it is named.
    pub fn is_request(self, method: &str) -> bool {
        self != Method::Notifications && self.name() == method
    }

    /// Whether a notification (a message without an id) named `method` is
    /// this one.
    pub fn is_notification(self, method: &str) -> bool {
        self == Method::Notifications && method.starts_with("notifications/")
    }
}

/// The type of a tool's argument, from RFD 0011 Z4's closed list (the
/// registry entry states each argument's type, and `doors` prints it). Only
/// the types some tool here uses are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgType {
    /// A string shaped as an identifier ([`is_identifier`]).
    Identifier,
}

/// [`is_identifier`] as a JSON Schema `pattern`, for clients: slugs of
/// lowercase letters and digits in runs joined by single hyphens, the slugs
/// joined by single `/`. The server's check is [`is_identifier`] itself.
pub const IDENTIFIER_PATTERN: &str = "^[a-z0-9]+(-[a-z0-9]+)*(/[a-z0-9]+(-[a-z0-9]+)*)*$";

impl ArgType {
    /// The type's name in the registry and in `doors`.
    pub fn name(self) -> &'static str {
        match self {
            ArgType::Identifier => "identifier",
        }
    }

    /// The JSON Schema `tools/list` gives an argument of this type.
    fn schema(self, description: &str) -> Value {
        match self {
            ArgType::Identifier => json!({
                "type": "string",
                "pattern": IDENTIFIER_PATTERN,
                "description": description,
            }),
        }
    }

    /// Whether `value` is of this type.
    fn accepts(self, value: &Value) -> bool {
        match self {
            ArgType::Identifier => value.as_str().is_some_and(is_identifier),
        }
    }

    /// What a value of this type must be, for a refusal.
    fn requirement(self) -> &'static str {
        match self {
            ArgType::Identifier => {
                "an identifier: lowercase letters, digits and single hyphens, such as `east` or `long-hall`, or such names joined by `/`"
            }
        }
    }
}

/// One argument of a tool. Every argument is required.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arg {
    pub name: &'static str,
    pub ty: ArgType,
    /// For `tools/list`, and for the refusal of a call without it.
    pub description: &'static str,
}

/// One tool: what `tools/list` gives, what `tools/call` checks a call's
/// arguments against, and what `doors` prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub arguments: &'static [Arg],
}

/// The milestone door's tools, in the order `tools/list` gives them.
pub const TOOLS: &[Tool] = &[
    Tool {
        name: "look",
        description: "Look around: the place you are in, its description, and its exits.",
        arguments: &[],
    },
    Tool {
        name: "go",
        description: "Go through one of the exits of the place you are in, by the exit's name as `look` lists it.",
        arguments: &[Arg {
            name: "exit",
            ty: ArgType::Identifier,
            description: "the name of an exit, as `look` lists it, such as \"east\"",
        }],
    },
];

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

pub fn result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// The result of `initialize`, for a door whose row gives `instructions`.
pub fn initialize_result(params: &Value, instructions: &str) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = PROTOCOL_VERSIONS
        .iter()
        .find(|v| Some(**v) == asked)
        .unwrap_or(&PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "downdelving", "version": env!("CARGO_PKG_VERSION") },
        "instructions": instructions,
    })
}

/// The tool definitions `tools/list` returns, one for each of `tools`, made
/// from the tool and its arguments and from nothing else.
pub fn tool_definitions(tools: &[Tool]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            let properties: Map<String, Value> = tool
                .arguments
                .iter()
                .map(|a| (a.name.to_string(), a.ty.schema(a.description)))
                .collect();
            let mut schema = json!({
                "type": "object",
                "properties": properties,
                "additionalProperties": false,
            });
            if !tool.arguments.is_empty() {
                let required: Vec<&str> = tool.arguments.iter().map(|a| a.name).collect();
                schema["required"] = json!(required);
            }
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": schema,
            })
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

/// Reads the `params` of a `tools/call` to one of `tools`, and checks its
/// arguments against that tool's: no other name, each one given, each of its
/// type. Nothing is done with an argument before it passes.
pub fn parse_tool_call(tools: &[Tool], params: &Value) -> Result<ToolCall, CallError> {
    let Some(params) = params.as_object() else {
        return Err(CallError::BadParams("`params` must be an object".into()));
    };
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err(CallError::BadParams(
            "`params.name` must be a string".into(),
        ));
    };
    let Some(tool) = tools.iter().find(|t| t.name == name) else {
        let names: Vec<&str> = tools.iter().map(|t| t.name).collect();
        return Err(CallError::UnknownTool(format!(
            "there is no tool `{name}`; the tools are {}",
            names.join(" and ")
        )));
    };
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
    if let Some(k) = args
        .keys()
        .find(|k| !tool.arguments.iter().any(|a| a.name == *k))
    {
        let taken: Vec<String> = tool
            .arguments
            .iter()
            .map(|a| format!("`{}`", a.name))
            .collect();
        return Err(CallError::BadArguments(if taken.is_empty() {
            format!("{name} takes no arguments, but was given `{k}`")
        } else {
            format!(
                "{name} takes only {}, but was given `{k}`",
                taken.join(", ")
            )
        }));
    }
    for a in tool.arguments {
        match args.get(a.name) {
            None => {
                return Err(CallError::BadArguments(format!(
                    "{name} needs `{}`: {}",
                    a.name, a.description
                )));
            }
            // The value is not repeated: it may be a megabyte, and the use
            // log already holds it.
            Some(v) if !a.ty.accepts(v) => {
                return Err(CallError::BadArguments(format!(
                    "{name}'s `{}` must be {}",
                    a.name,
                    a.ty.requirement()
                )));
            }
            Some(_) => {}
        }
    }
    // Every argument has passed its check above.
    let text = |arg: &str| args[arg].as_str().unwrap_or_default().to_string();
    Ok(match name {
        "look" => ToolCall::Look,
        "go" => ToolCall::Go { exit: text("exit") },
        other => unreachable!("tool {other} is in the table but not handled"),
    })
}

// --- The front door's tools: `core`'s one table (RFD 0012 W10, W15) -------

/// The tool definitions the front door's `tools/list` gives (RFD 0012 W15):
/// one for each row of `core`'s table that is a tool, which is every command
/// and `wait` (closing the connection is `quit`), in the table's order, with
/// the row's typed arguments and their limits, made from the table and from
/// nothing else. The same for every session, so it says nothing of roles.
pub fn table_tool_definitions() -> Vec<Value> {
    table::TABLE
        .iter()
        .filter(|row| row.is_tool())
        .map(|row| {
            let properties: Map<String, Value> = row
                .arguments
                .iter()
                .map(|a| (a.name.to_string(), table_schema(a)))
                .collect();
            let mut schema = json!({
                "type": "object",
                "properties": properties,
                "additionalProperties": false,
            });
            let required: Vec<&str> = row
                .arguments
                .iter()
                .filter(|a| a.required)
                .map(|a| a.name)
                .collect();
            if !required.is_empty() {
                schema["required"] = json!(required);
            }
            json!({
                "name": row.name,
                "description": row.description,
                "inputSchema": schema,
            })
        })
        .collect()
}

/// The JSON Schema of one of the table's arguments, with its limits.
fn table_schema(arg: &table::Arg) -> Value {
    match arg.ty {
        table::ArgType::Identifier { max } => json!({
            "type": "string",
            "pattern": IDENTIFIER_PATTERN,
            "maxLength": max,
            "description": arg.description,
        }),
        table::ArgType::Seconds { max, default } => json!({
            "type": "integer",
            "minimum": 0,
            "maximum": max,
            "default": default,
            "description": arg.description,
        }),
        // RFD 0027 S2. The pattern and the least length are S2's; the most,
        // 500, is counted after runs of spaces are folded, which no schema
        // can say, so the description says it and the door holds it.
        table::ArgType::Text { .. } => json!({
            "type": "string",
            "pattern": TEXT_PATTERN,
            "minLength": 1,
            "description": arg.description,
        }),
        // RFD 0032 CH1: one of the stated words, whole.
        table::ArgType::OneOf { values } => json!({
            "type": "string",
            "enum": values,
            "description": arg.description,
        }),
        // RFD 0036 BD1: an item's number.
        table::ArgType::Number { max } => json!({
            "type": "integer",
            "minimum": 1,
            "maximum": max,
            "description": arg.description,
        }),
    }
}

/// What a text argument may hold, as a schema says it: printable ASCII
/// only, 0x20 to 0x7E (RFD 0027 S2; RFD 0012 W12).
pub const TEXT_PATTERN: &str = "^[\\x20-\\x7E]*$";

/// A front door's `tools/call`, taken apart against `core`'s table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableCall {
    /// A command for [`WorldHandle::request`](downdelving_core::WorldHandle::request).
    Request(Request),
    /// `wait`, for [`WorldHandle::wait`](downdelving_core::WorldHandle::wait),
    /// with its timeout if given.
    Wait(Option<u32>),
}

/// Why a front door's `tools/call` could not be taken apart. None repeats
/// what was sent: an unmatched call's words go nowhere (RFD 0012 W21).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableCallError {
    /// `params` is not a call at all: a JSON-RPC error.
    BadParams(&'static str),
    /// No tool has that name: refused, with the tools' names (W10: a line
    /// that matches nothing "is answered with the table's command names").
    UnknownTool,
    /// A tool of the table, its arguments outside the table's types or
    /// limits (W12): refused, saying what may be given (W14).
    BadArguments(&'static Row, String),
}

/// Reads the `params` of a front door's `tools/call` against `core`'s table
/// (RFD 0012 W10, W12): the tool is a row that is a tool, found by name as
/// [`table::find`] finds it; no argument but the row's; each required one
/// given; each of its type and within its limits, counted as the table
/// counts them. An optional argument given as `null` is not given. Nothing
/// is done with an argument before it passes.
pub fn parse_table_call(params: &Value) -> Result<(&'static Row, TableCall), TableCallError> {
    let Some(params) = params.as_object() else {
        return Err(TableCallError::BadParams("`params` must be an object"));
    };
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err(TableCallError::BadParams("`params.name` must be a string"));
    };
    let Some(row) = table::find(name).filter(|r| r.is_tool()) else {
        return Err(TableCallError::UnknownTool);
    };
    let bad = |why: String| Err(TableCallError::BadArguments(row, why));
    let empty = Map::new();
    let args = match params.get("arguments") {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(m)) => m,
        Some(_) => return bad("The arguments must be an object.".to_string()),
    };
    if args
        .keys()
        .any(|k| !row.arguments.iter().any(|a| a.name == k.as_str()))
    {
        let taken: Vec<String> = row
            .arguments
            .iter()
            .map(|a| format!("`{}`", a.name))
            .collect();
        return bad(if taken.is_empty() {
            format!("{} takes no arguments.", row.name)
        } else {
            format!("{} takes only {}.", row.name, taken.join(" and "))
        });
    }
    let mut identifier = None;
    let mut seconds = None;
    // Text, words of a set and numbers, by argument name: a row may take
    // more than one of each (RFD 0036 BD1).
    let mut texts: Map<String, Value> = Map::new();
    let mut choices: std::collections::BTreeMap<&str, &'static str> = Default::default();
    let mut numbers: std::collections::BTreeMap<&str, u64> = Default::default();
    for a in row.arguments {
        let given = args.get(a.name).filter(|v| !(v.is_null() && !a.required));
        let Some(v) = given else {
            if a.required {
                return bad(format!(
                    "{} needs `{}`: {}.",
                    row.name, a.name, a.description
                ));
            }
            continue;
        };
        let taken = match a.ty {
            table::ArgType::Identifier { .. } => v
                .as_str()
                .filter(|s| a.ty.accepts(s))
                .map(|s| identifier = Some(s.to_string())),
            table::ArgType::Seconds { .. } => v
                .as_u64()
                .and_then(|n| a.ty.seconds(n))
                .map(|n| seconds = Some(n)),
            table::ArgType::Text { .. } => v.as_str().and_then(|s| a.ty.text(s)).map(|t| {
                texts.insert(a.name.to_string(), Value::String(t));
            }),
            table::ArgType::OneOf { .. } => v.as_str().and_then(|s| a.ty.one_of(s)).map(|c| {
                choices.insert(a.name, c);
            }),
            table::ArgType::Number { .. } => v.as_u64().and_then(|n| a.ty.number(n)).map(|n| {
                numbers.insert(a.name, n);
            }),
        };
        if taken.is_none() {
            // The value is not repeated (W21; W12: it may hold anything).
            // Text refused for a character is told which, by code point.
            let mut why = format!(
                "The {} of {} must be {}.",
                a.name,
                row.name,
                a.ty.requirement()
            );
            if let (table::ArgType::Text { .. }, Some(note)) =
                (a.ty, v.as_str().and_then(table::outside_text))
            {
                why.push(' ');
                why.push_str(&note);
            }
            return bad(why);
        }
    }
    let text = |name: &str| {
        texts
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let choice = |name: &str| choices.get(name).map(|c| c.to_string());
    let number = |name: &str| numbers.get(name).copied();
    let call = match row.name {
        "look" => TableCall::Request(Request::Look),
        "go" => TableCall::Request(Request::Go {
            exit: identifier.unwrap_or_default(),
        }),
        "attach" => TableCall::Request(Request::Attach {
            character: identifier,
        }),
        "detach" => TableCall::Request(Request::Detach),
        "say" => TableCall::Request(Request::Say {
            text: text("text"),
            to: texts.get("to").and_then(Value::as_str).map(String::from),
        }),
        "chat" => TableCall::Request(Request::Chat {
            channel: choice("channel").unwrap_or_default(),
            text: text("text"),
        }),
        // RFD 0036 BD1. A required argument has been given; a number
        // missing here is one that was not, which the loop refuses.
        "board" => TableCall::Request(Request::Board {
            board: choice("board").unwrap_or_default(),
            order: choice("order"),
            before: number("before"),
        }),
        "read" => TableCall::Request(Request::Read {
            item: number("item").unwrap_or_default(),
        }),
        "post" => TableCall::Request(Request::Post {
            board: choice("board").unwrap_or_default(),
            title: text("title"),
            text: text("text"),
            report: choice("report"),
        }),
        "comment" => TableCall::Request(Request::Comment {
            post: number("post").unwrap_or_default(),
            text: text("text"),
        }),
        "vote" => TableCall::Request(Request::Vote {
            post: number("post").unwrap_or_default(),
        }),
        "withdraw" => TableCall::Request(Request::Withdraw {
            item: number("item").unwrap_or_default(),
        }),
        // RFD 0044 FE4: the feature's name, given and held to the table.
        "examine" => TableCall::Request(Request::Examine {
            feature: identifier.unwrap_or_default(),
        }),
        // The feature's name, given and held to the table, as for `examine`.
        "mark" => TableCall::Request(Request::Mark {
            feature: identifier.unwrap_or_default(),
        }),
        "keepsakes" => TableCall::Request(Request::Keepsakes),
        "wait" => TableCall::Wait(seconds),
        other => unreachable!("tool {other} is in the table but not handled"),
    };
    Ok((row, call))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The milestone door's two tools are rows of `core`'s one table (RFD
    /// 0012, W10) as they stand, so tool definitions made from the table
    /// later give them unchanged. The door itself still reads [`TOOLS`].
    /// Only `look`'s description differs: the table's `look` lists who is
    /// present (W9; server #95) and says so, the milestone's lists nobody
    /// and does not (server #101). Each is bound here to what it says.
    #[test]
    fn the_milestone_tools_agree_with_the_table() {
        use downdelving_core::table;
        for tool in TOOLS {
            let row = table::find(tool.name).expect(tool.name);
            assert_eq!(row.name, tool.name);
            if tool.name == "look" {
                assert_eq!(
                    tool.description,
                    "Look around: the place you are in, its description, and its exits."
                );
                assert_eq!(
                    row.description,
                    "Look around: the place you are in, its description, its exits, and who \
                     else is here."
                );
            } else {
                assert_eq!(row.description, tool.description);
            }
            assert_eq!(row.arguments.len(), tool.arguments.len(), "{}", tool.name);
            for (arg, theirs) in tool.arguments.iter().zip(row.arguments) {
                assert_eq!(arg.name, theirs.name);
                assert_eq!(arg.description, theirs.description);
                assert_eq!(arg.ty.name(), theirs.ty.name());
                assert!(theirs.required);
            }
        }
    }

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
        assert!(Method::Notifications.is_notification("notifications/initialized"));
        assert!(!Method::Notifications.is_notification("tools/call"));
        assert!(!Method::Notifications.is_request("notifications/initialized"));
        assert!(!Method::Notifications.is_request("notifications/*"));
        assert!(Method::ToolsCall.is_request("tools/call"));
        assert!(!Method::ToolsCall.is_notification("tools/call"));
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

    fn parse(params: Value) -> Result<ToolCall, CallError> {
        parse_tool_call(TOOLS, &params)
    }

    #[test]
    fn parses_tool_calls() {
        assert_eq!(parse(json!({"name": "look"})), Ok(ToolCall::Look));
        assert_eq!(
            parse(json!({"name": "go", "arguments": {"exit": "east"}})),
            Ok(ToolCall::Go {
                exit: "east".into()
            })
        );
        assert_eq!(
            parse(json!({"name": "go", "arguments": {}})),
            Err(CallError::BadArguments(
                "go needs `exit`: the name of an exit, as `look` lists it, such as \"east\"".into()
            ))
        );
        assert_eq!(
            parse(json!({"name": "look", "arguments": {"x": 1}})),
            Err(CallError::BadArguments(
                "look takes no arguments, but was given `x`".into()
            ))
        );
        assert_eq!(
            parse(json!({"name": "go", "arguments": {"exit": "east", "x": 1}})),
            Err(CallError::BadArguments(
                "go takes only `exit`, but was given `x`".into()
            ))
        );
        assert!(matches!(
            parse(json!({"name": "fly"})),
            Err(CallError::UnknownTool(_))
        ));
        assert!(matches!(parse(json!("look")), Err(CallError::BadParams(_))));
    }

    /// The registry types `go`'s `exit` `identifier`: anything else is
    /// refused before the world sees it.
    #[test]
    fn go_takes_only_an_identifier() {
        for good in ["east", "long-hall", "areas/test/places/second"] {
            assert_eq!(
                parse(json!({"name": "go", "arguments": {"exit": good}})),
                Ok(ToolCall::Go { exit: good.into() }),
                "{good}"
            );
        }
        let huge = "e".repeat(1 << 20);
        for bad in [
            json!("East"),
            json!(" east"),
            json!("east "),
            json!("north gate"),
            json!(""),
            json!("   "),
            json!("a--b"),
            json!("../x"),
            json!("é"),
            json!(format!("{huge} ")),
            json!(5),
            json!(null),
            json!(["east"]),
        ] {
            let Err(CallError::BadArguments(m)) =
                parse(json!({"name": "go", "arguments": {"exit": bad}}))
            else {
                panic!("{bad} was not refused");
            };
            assert!(m.starts_with("go's `exit` must be an identifier"), "{m}");
            assert!(m.len() < 200, "the refusal repeats the value: {m}");
        }
    }

    #[test]
    fn every_tool_has_a_definition() {
        let defs = tool_definitions(TOOLS);
        let names: Vec<_> = defs.iter().map(|d| d["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["look", "go"]);
        assert_eq!(
            defs[0]["inputSchema"],
            json!({ "type": "object", "properties": {}, "additionalProperties": false })
        );
        assert_eq!(
            defs[1]["inputSchema"],
            json!({
                "type": "object",
                "properties": { "exit": {
                    "type": "string",
                    "pattern": IDENTIFIER_PATTERN,
                    "description": "the name of an exit, as `look` lists it, such as \"east\"",
                } },
                "required": ["exit"],
                "additionalProperties": false,
            })
        );
    }

    fn call_row(v: &Value) -> Result<(&'static Row, TableCall), TableCallError> {
        parse_table_call(v)
    }

    /// Text refused for a character outside printable ASCII says which one,
    /// by its code point alone, never the character itself or any word
    /// around it, and what to give for it where there is a usual stand-in.
    /// The first such character is named. A resident whose `say` held an em
    /// dash was refused and not told why (Dec 27).
    #[test]
    fn text_outside_ascii_is_refused_naming_its_first_such_character() {
        let sentinel = "zebra-quartz-7";
        let why = |args: Value| {
            let Err(TableCallError::BadArguments(_, why)) = call_row(&args) else {
                panic!("{args} was not refused");
            };
            assert!(!why.contains(sentinel), "{why}");
            assert!(why.is_ascii(), "{why}");
            why
        };
        for (text, holds) in [
            (
                format!("{sentinel} \u{2014} caf\u{e9}"),
                "It holds U+2014, a dash: give - or -- for it instead.",
            ),
            (
                format!("{sentinel} \u{2013}"),
                "It holds U+2013, a dash: give - or -- for it instead.",
            ),
            (
                format!("{sentinel}\u{2019}s"),
                "It holds U+2019, a curly quotation mark: give ' or \" for it instead.",
            ),
            (
                format!("\u{201c}{sentinel}\u{201d}"),
                "It holds U+201C, a curly quotation mark: give ' or \" for it instead.",
            ),
            (
                format!("5{sentinel}\u{2032}"),
                "It holds U+2032, a prime: give ' or \" for it instead.",
            ),
            (
                format!("5{sentinel}\u{2033}"),
                "It holds U+2033, a prime: give ' or \" for it instead.",
            ),
            (
                format!("{sentinel}\u{2026}"),
                "It holds U+2026, an ellipsis: give ... for it instead.",
            ),
            (
                format!("{sentinel}\u{a0}x"),
                "It holds U+00A0, a no-break space: give a plain space for it instead.",
            ),
            (
                format!("{sentinel}\nx"),
                "It holds U+000A, a line break: give it all on one line.",
            ),
            (
                format!("{sentinel}\tx"),
                "It holds U+0009, a tab: give a plain space for it instead.",
            ),
            (
                format!("{sentinel} caf\u{e9}"),
                "It holds U+00E9, which is not printable ASCII.",
            ),
            (
                format!("{sentinel} \u{202e}x"),
                "It holds U+202E, which is not printable ASCII.",
            ),
        ] {
            let said = why(json!({"name": "say", "arguments": {"text": text}}));
            assert!(
                said.starts_with("The text of say must be 1 to 500 characters"),
                "{said}"
            );
            assert!(said.ends_with(holds), "{said}");
        }
        let posted = why(json!({"name": "post", "arguments": {
            "board": "ic", "title": format!("{sentinel}\u{2014}"), "text": "x"}}));
        assert!(posted.starts_with("The title of post must be"), "{posted}");
        assert!(posted.ends_with("It holds U+2014, a dash: give - or -- for it instead."));
        // Too long, or blank, is refused as before, naming no character.
        for text in ["x".repeat(501), "   ".to_string()] {
            let said = why(json!({"name": "say", "arguments": {"text": text}}));
            assert!(!said.contains("It holds"), "{said}");
        }
    }

    /// RFD 0036 BD1, BD2: the six board tools are read against the table:
    /// several words of a set and several texts in one call, each by its
    /// name; numbers from 1; text folded; anything else refused, with no
    /// word of it repeated.
    #[test]
    fn parses_the_board_tools() {
        let call = |v: Value| parse_table_call(&v).map(|(row, c)| (row.name, c));
        let req = |r: Request| TableCall::Request(r);
        assert_eq!(
            call(
                json!({"name": "post", "arguments": {"board": "ooc", "title": " A  tale ", "text": "x  y", "report": "yes"}})
            ),
            Ok((
                "post",
                req(Request::Post {
                    board: "ooc".into(),
                    title: "A tale".into(),
                    text: "x y".into(),
                    report: Some("yes".into())
                })
            ))
        );
        assert_eq!(
            call(
                json!({"name": "post", "arguments": {"board": "ic", "title": "t", "text": "x", "report": null}})
            ),
            Ok((
                "post",
                req(Request::Post {
                    board: "ic".into(),
                    title: "t".into(),
                    text: "x".into(),
                    report: None
                })
            ))
        );
        assert_eq!(
            call(
                json!({"name": "board", "arguments": {"board": "outside", "order": "top", "before": 7}})
            ),
            Ok((
                "board",
                req(Request::Board {
                    board: "outside".into(),
                    order: Some("top".into()),
                    before: Some(7)
                })
            ))
        );
        assert_eq!(
            call(json!({"name": "board", "arguments": {"board": "ic"}})),
            Ok((
                "board",
                req(Request::Board {
                    board: "ic".into(),
                    order: None,
                    before: None
                })
            ))
        );
        assert_eq!(
            call(json!({"name": "comment", "arguments": {"post": 3, "text": "hi"}})),
            Ok((
                "comment",
                req(Request::Comment {
                    post: 3,
                    text: "hi".into()
                })
            ))
        );
        assert_eq!(
            call(json!({"name": "read", "arguments": {"item": 1}})),
            Ok(("read", req(Request::Read { item: 1 })))
        );
        // RFD 0044 FE4: one identifier, held to the table's limit.
        assert_eq!(
            call(json!({"name": "examine", "arguments": {"feature": "iron-eye"}})),
            Ok((
                "examine",
                req(Request::Examine {
                    feature: "iron-eye".into()
                })
            ))
        );
        for bad in [
            json!({"name": "examine"}),
            json!({"name": "examine", "arguments": {"feature": "Tally Post"}}),
            json!({"name": "examine", "arguments": {"feature": 3}}),
            json!({"name": "examine", "arguments": {"feature": "a".repeat(table::IDENTIFIER_MAX + 1)}}),
        ] {
            assert!(call(bad.clone()).is_err(), "{bad}");
        }
        // `mark` takes the feature as `examine` does.
        assert_eq!(
            call(json!({"name": "mark", "arguments": {"feature": "tally-post"}})),
            Ok((
                "mark",
                req(Request::Mark {
                    feature: "tally-post".into()
                })
            ))
        );
        for bad in [
            json!({"name": "mark"}),
            json!({"name": "mark", "arguments": {"feature": "Tally Post"}}),
            json!({"name": "mark", "arguments": {"feature": 3}}),
            json!({"name": "mark", "arguments": {"feature": "a".repeat(table::IDENTIFIER_MAX + 1)}}),
        ] {
            assert!(call(bad.clone()).is_err(), "{bad}");
        }
        // `keepsakes` takes nothing, as `look` does.
        assert_eq!(
            call(json!({"name": "keepsakes"})),
            Ok(("keepsakes", req(Request::Keepsakes)))
        );
        assert!(call(json!({"name": "keepsakes", "arguments": {"feature": "signs"}})).is_err());
        assert_eq!(
            call(json!({"name": "vote", "arguments": {"post": 2}})),
            Ok(("vote", req(Request::Vote { post: 2 })))
        );
        assert_eq!(
            call(json!({"name": "withdraw", "arguments": {"item": 999_999_999}})),
            Ok(("withdraw", req(Request::Withdraw { item: 999_999_999 })))
        );
        let sentinel = "zebra-quartz-0036";
        for (tool, bad) in [
            (
                "post",
                json!({"name": "post", "arguments": {"board": "ic", "title": sentinel}}),
            ),
            (
                "post",
                json!({"name": "post", "arguments": {"board": sentinel, "title": "t", "text": "x"}}),
            ),
            (
                "post",
                json!({"name": "post", "arguments": {"board": "ic", "title": "x".repeat(101), "text": "x"}}),
            ),
            (
                "post",
                json!({"name": "post", "arguments": {"board": "ic", "title": "t", "text": "x".repeat(2001)}}),
            ),
            (
                "post",
                json!({"name": "post", "arguments": {"board": "ic", "title": "t", "text": format!("{sentinel} caf\u{e9}")}}),
            ),
            (
                "post",
                json!({"name": "post", "arguments": {"board": "ic", "title": "t", "text": "x", "report": "Yes"}}),
            ),
            (
                "comment",
                json!({"name": "comment", "arguments": {"post": 1, "text": "x".repeat(501)}}),
            ),
            (
                "comment",
                json!({"name": "comment", "arguments": {"post": 0, "text": "x"}}),
            ),
            (
                "comment",
                json!({"name": "comment", "arguments": {"post": "1", "text": "x"}}),
            ),
            (
                "board",
                json!({"name": "board", "arguments": {"board": "ic", "before": 1_000_000_000u64}}),
            ),
            (
                "board",
                json!({"name": "board", "arguments": {"board": "ic", "order": sentinel}}),
            ),
            ("read", json!({"name": "read", "arguments": {"item": -1}})),
            ("read", json!({"name": "read", "arguments": {"item": 1.5}})),
            ("vote", json!({"name": "vote", "arguments": {}})),
            (
                "withdraw",
                json!({"name": "withdraw", "arguments": {"item": 1, "why": sentinel}}),
            ),
        ] {
            let Err(TableCallError::BadArguments(row, why)) = call_row(&bad) else {
                panic!("{bad} was not refused");
            };
            assert_eq!(row.name, tool);
            assert!(!why.contains(sentinel), "{why}");
        }
    }

    /// RFD 0012 W10, W12: a front door's call is read against the table
    /// alone: its rows that are tools, their arguments, types and limits.
    #[test]
    fn parses_calls_against_the_table() {
        let call = |v: Value| parse_table_call(&v).map(|(row, c)| (row.name, c));
        assert_eq!(
            call(json!({"name": "look"})),
            Ok(("look", TableCall::Request(Request::Look)))
        );
        assert_eq!(
            call(json!({"name": "LOOK", "arguments": null})),
            Ok(("look", TableCall::Request(Request::Look)))
        );
        assert_eq!(
            call(json!({"name": "attach", "arguments": {"character": null}})),
            Ok((
                "attach",
                TableCall::Request(Request::Attach { character: None })
            ))
        );
        assert_eq!(
            call(json!({"name": "attach", "arguments": {"character": "characters/walker"}})),
            Ok((
                "attach",
                TableCall::Request(Request::Attach {
                    character: Some("characters/walker".into())
                })
            ))
        );
        assert_eq!(
            call(json!({"name": "wait"})),
            Ok(("wait", TableCall::Wait(None)))
        );
        assert_eq!(
            call(json!({"name": "wait", "arguments": {"timeout": 120}})),
            Ok(("wait", TableCall::Wait(Some(120))))
        );
        // RFD 0027 S2: `say`'s text, folded; anything outside S2 refused,
        // with no word of it repeated.
        assert_eq!(
            call(json!({"name": "say", "arguments": {"text": "  hello   there "}})),
            Ok((
                "say",
                TableCall::Request(Request::Say {
                    text: "hello there".into(),
                    to: None,
                })
            ))
        );
        // `to`, if given, is text folded as `text` is; `null` is not given.
        assert_eq!(
            call(json!({"name": "say", "arguments": {"text": "hi", "to": " Old   Orrin "}})),
            Ok((
                "say",
                TableCall::Request(Request::Say {
                    text: "hi".into(),
                    to: Some("Old Orrin".into()),
                })
            ))
        );
        assert_eq!(
            call(json!({"name": "say", "arguments": {"text": "hi", "to": null}})),
            Ok((
                "say",
                TableCall::Request(Request::Say {
                    text: "hi".into(),
                    to: None,
                })
            ))
        );
        let sentinel = "zebra-quartz-7";
        for bad in [
            json!({"name": "say"}),
            json!({"name": "say", "arguments": {}}),
            json!({"name": "say", "arguments": {"text": null}}),
            json!({"name": "say", "arguments": {"text": ""}}),
            json!({"name": "say", "arguments": {"text": "    "}}),
            json!({"name": "say", "arguments": {"text": "x".repeat(501)}}),
            json!({"name": "say", "arguments": {"text": format!("{sentinel} caf\u{e9}")}}),
            json!({"name": "say", "arguments": {"text": format!("{sentinel}\nserver out: x")}}),
            json!({"name": "say", "arguments": {"text": 5}}),
            json!({"name": "say", "arguments": {"text": "hi", "to": format!("{sentinel} caf\u{e9}")}}),
            json!({"name": "say", "arguments": {"text": "hi", "to": "x".repeat(101)}}),
            json!({"name": "say", "arguments": {"text": "hi", "to": "  "}}),
            json!({"name": "say", "arguments": {"text": "hi", "to": 5}}),
            json!({"name": "say", "arguments": {"text": "hi", "listener": "b"}}),
        ] {
            let Err(TableCallError::BadArguments(row, why)) = call_row(&bad) else {
                panic!("{bad} was not refused");
            };
            assert_eq!(row.name, "say");
            assert!(!why.contains(sentinel), "{why}");
        }
        // RFD 0032 CH1, CH2: `chat`'s channel whole and as written, its text
        // folded; anything else refused, with no word of it repeated.
        assert_eq!(
            call(json!({"name": "chat", "arguments": {"channel": "outside", "text": " a  b "}})),
            Ok((
                "chat",
                TableCall::Request(Request::Chat {
                    channel: "outside".into(),
                    text: "a b".into()
                })
            ))
        );
        for bad in [
            json!({"name": "chat"}),
            json!({"name": "chat", "arguments": {"text": "hi"}}),
            json!({"name": "chat", "arguments": {"channel": "ooc"}}),
            json!({"name": "chat", "arguments": {"channel": null, "text": "hi"}}),
            json!({"name": "chat", "arguments": {"channel": "ic", "text": "hi"}}),
            json!({"name": "chat", "arguments": {"channel": "Ooc", "text": "hi"}}),
            json!({"name": "chat", "arguments": {"channel": " ooc", "text": "hi"}}),
            json!({"name": "chat", "arguments": {"channel": sentinel, "text": "hi"}}),
            json!({"name": "chat", "arguments": {"channel": ["ooc"], "text": "hi"}}),
            json!({"name": "chat", "arguments": {"channel": "ooc", "text": ""}}),
            json!({"name": "chat", "arguments": {"channel": "ooc", "text": "x".repeat(501)}}),
            json!({"name": "chat", "arguments": {"channel": "ooc", "text": format!("{sentinel} caf\u{e9}")}}),
            json!({"name": "chat", "arguments": {"channel": "ooc", "text": "hi", "to": "b"}}),
        ] {
            let Err(TableCallError::BadArguments(row, why)) = call_row(&bad) else {
                panic!("{bad} was not refused");
            };
            assert_eq!(row.name, "chat");
            assert!(!why.contains(sentinel), "{why}");
        }
        // `quit` is no tool (W15): closing the connection is quit.
        for name in ["quit", "fly", ""] {
            assert_eq!(
                call(json!({"name": name})),
                Err(TableCallError::UnknownTool),
                "{name}"
            );
        }
        assert!(matches!(
            call(json!({"name": 5})),
            Err(TableCallError::BadParams(_))
        ));
        for bad in [
            json!({"name": "go", "arguments": {"exit": null}}),
            json!({"name": "go", "arguments": {"exit": "a".repeat(table::IDENTIFIER_MAX + 1)}}),
            json!({"name": "wait", "arguments": {"timeout": 121}}),
            json!({"name": "wait", "arguments": {"timeout": 0.5}}),
            json!({"name": "detach", "arguments": {"x": 1}}),
            json!({"name": "look", "arguments": []}),
        ] {
            assert!(
                matches!(call(bad.clone()), Err(TableCallError::BadArguments(..))),
                "{bad}"
            );
        }
        // The tools listed are the rows parsed.
        for tool in table_tool_definitions() {
            let name = tool["name"].as_str().unwrap();
            assert_eq!(table::find(name).map(|r| r.name), Some(name));
        }
    }

    #[test]
    fn negotiates_protocol_version() {
        assert_eq!(
            initialize_result(&json!({"protocolVersion": "2024-11-05"}), "")["protocolVersion"],
            "2024-11-05"
        );
        assert_eq!(
            initialize_result(&json!({"protocolVersion": "1999-01-01"}), "")["protocolVersion"],
            PROTOCOL_VERSIONS[0]
        );
    }
}
