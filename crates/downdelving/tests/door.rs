//! The door's safeguards and its behaviour on inputs the spec is silent on.

mod common;

use std::fs;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::process::Command;

use common::{Client, Scratch, Server, bin, wait_for};
use serde_json::json;

#[test]
fn socket_modes_and_use_log() {
    let s = Scratch::new("modes");
    let _server = Server::start(&s);

    let dir = fs::metadata(s.data().join("door")).unwrap();
    assert!(dir.is_dir());
    assert_eq!(dir.permissions().mode() & 0o777, 0o700);
    let sock = fs::symlink_metadata(s.socket()).unwrap();
    assert!(sock.file_type().is_socket());
    assert_eq!(sock.permissions().mode() & 0o777, 0o600);

    let mut c = Client::start(&s);
    c.initialize();
    // Before any tool call: the run's start, and connections (the harness's
    // probe and this client) as they open and close.
    let events: Vec<_> = s.use_log().iter().map(|e| e["event"].clone()).collect();
    assert_eq!(events[0], "start");
    assert!(
        events[1..].iter().all(|e| e == "open" || e == "close"),
        "{events:?}"
    );

    c.look();
    let (text, is_error) = c.call("go", json!({ "exit": "up" }));
    assert!(is_error);
    assert_eq!(
        text,
        "There is no exit called \"up\" here. The exits are: east."
    );
    let (_, is_error) = c.call("go", json!({ "exit": "east" }));
    assert!(!is_error);
    let (text, is_error) = c.call("go", json!({}));
    assert!(is_error && text.contains("go needs `exit`"), "{text}");
    let r = c.request("tools/call", json!({ "name": "fly", "arguments": {} }));
    assert_eq!(r["error"]["code"], -32602, "{r}");

    let log = s.use_log();
    // Each call is recorded, then its outcome, in that order.
    let calls: Vec<_> = log.iter().filter(|e| e["event"] == "call").collect();
    let outcomes: Vec<_> = log.iter().filter(|e| e["event"] == "outcome").collect();
    assert_eq!((calls.len(), outcomes.len()), (5, 5), "{log:?}");
    for (c, o) in calls.iter().zip(&outcomes) {
        assert_eq!(c["call"], o["call"]);
        let at = |e: &serde_json::Value| log.iter().position(|x| x == e).unwrap();
        assert!(at(c) < at(o));
    }
    let summary: Vec<_> = calls
        .iter()
        .zip(&outcomes)
        .map(|(c, o)| {
            (
                c["tool"].clone(),
                c["arguments"].clone(),
                o["outcome"].clone(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (json!("look"), json!({}), json!("done")),
            (json!("go"), json!({ "exit": "up" }), json!("refused")),
            (json!("go"), json!({ "exit": "east" }), json!("done")),
            (json!("go"), json!({}), json!("invalid")),
            (json!("fly"), json!({}), json!("invalid")),
        ]
    );
    for e in &log {
        let time = e["time"].as_str().unwrap();
        assert!(time.len() == 24 && time.ends_with('Z'), "{time}");
        assert!(e["run"].is_string());
    }
    let mode = fs::metadata(s.data().join("use.log"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// The JSON Schema the server gives an argument of each milestone-door type
/// (`mcp::ArgType`), restated here so the test does not read it from the
/// code it checks.
fn schema_of(ty: &str) -> serde_json::Value {
    match ty {
        "identifier" => json!({
            "type": "string",
            "pattern": "^[a-z0-9]+(-[a-z0-9]+)*(/[a-z0-9]+(-[a-z0-9]+)*)*$",
        }),
        other => panic!("doors prints an argument type this test does not know: {other}"),
    }
}

/// RFD 0011, Z5: what `doors` prints is what the door serves. The tools and
/// each tool's arguments, by name and type, against `tools/list` as served;
/// and the methods, against what the door answers.
#[test]
fn doors_prints_what_the_door_serves() {
    let out = Command::new(bin()).arg("doors").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let printed: toml::Table = text.parse().unwrap();
    assert_eq!(printed["format"].as_integer(), Some(2), "{text}");
    let doors = printed["door"].as_array().unwrap();
    // The milestone's door, and the MCP front door (RFD 0012 W5), whose
    // tools are `core`'s table's (W15), compared with what it serves in
    // `front::tests`.
    let ids: Vec<&str> = doors.iter().map(|d| d["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["milestone-socket-door", "mcp-front-door"], "{text}");
    let front: Vec<&str> = doors[1]["tool"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        front,
        [
            "attach",
            "board",
            "chat",
            "comment",
            "detach",
            "examine",
            "go",
            "keepsakes",
            "look",
            "mark",
            "post",
            "read",
            "say",
            "vote",
            "wait",
            "withdraw"
        ],
        "{text}"
    );
    // RFD 0027 S1, S7.1: `say`'s `text`, required, and `to`, not, are
    // printed as the registry's type `text`.
    let say = doors[1]["tool"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"].as_str() == Some("say"))
        .unwrap();
    let args = say["arguments"].as_array().unwrap();
    assert_eq!(args.len(), 2, "{text}");
    assert_eq!(args[0]["name"].as_str(), Some("text"), "{text}");
    assert_eq!(args[0]["type"].as_str(), Some("text"), "{text}");
    assert!(args[0].get("required").is_none(), "{text}");
    assert_eq!(args[1]["name"].as_str(), Some("to"), "{text}");
    assert_eq!(args[1]["type"].as_str(), Some("text"), "{text}");
    assert_eq!(args[1]["required"].as_bool(), Some(false), "{text}");
    // RFD 0032 CH1, CH6: `chat`'s `channel` is printed as `one-of`, with
    // CH1's three values, and its `text` as `text`, both required.
    let chat = doors[1]["tool"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"].as_str() == Some("chat"))
        .unwrap();
    let args = chat["arguments"].as_array().unwrap();
    assert_eq!(args.len(), 2, "{text}");
    assert_eq!(args[0]["name"].as_str(), Some("channel"), "{text}");
    assert_eq!(args[0]["type"].as_str(), Some("one-of"), "{text}");
    let values: Vec<&str> = args[0]["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(values, ["newbie", "ooc", "outside"], "{text}");
    assert_eq!(args[1]["name"].as_str(), Some("text"), "{text}");
    assert_eq!(args[1]["type"].as_str(), Some("text"), "{text}");
    assert!(args.iter().all(|a| a.get("required").is_none()), "{text}");
    let door = doors[0].as_table().unwrap();
    assert_eq!(door["id"].as_str(), Some("milestone-socket-door"));
    assert_eq!(door["transport"].as_str(), Some("unix-socket"));
    assert_eq!(door["socket_mode"].as_str(), Some("0600"));
    assert_eq!(door["directory_mode"].as_str(), Some("0700"));

    let s = Scratch::new("doors");
    let _server = Server::start(&s);
    let mut c = Client::start(&s);
    c.initialize();

    // Tools and arguments.
    let r = c.request("tools/list", json!({}));
    let served = r["result"]["tools"].as_array().unwrap();
    let printed_tools = door["tool"].as_array().unwrap();
    let mut served_names: Vec<&str> = served.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let mut printed_names: Vec<&str> = printed_tools
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    served_names.sort_unstable();
    printed_names.sort_unstable();
    assert_eq!(served_names, printed_names);
    assert_eq!(served_names, ["go", "look"], "tools/list keeps its tools");
    for tool in printed_tools {
        let name = tool["name"].as_str().unwrap();
        let schema = &served.iter().find(|t| t["name"] == name).unwrap()["inputSchema"];
        assert_eq!(schema["type"], "object", "{name}");
        assert_eq!(schema["additionalProperties"], false, "{name}");
        let properties = schema["properties"].as_object().unwrap();
        let arguments = tool["arguments"].as_array().unwrap();
        assert_eq!(properties.len(), arguments.len(), "{name}: {schema}");
        let mut required: Vec<&str> = Vec::new();
        for a in arguments {
            let (arg, ty) = (a["name"].as_str().unwrap(), a["type"].as_str().unwrap());
            let mut served_arg = properties
                .get(arg)
                .unwrap_or_else(|| panic!("{name}: `{arg}` is printed but not served"))
                .clone();
            served_arg.as_object_mut().unwrap().remove("description");
            assert_eq!(served_arg, schema_of(ty), "{name}: `{arg}`");
            required.push(arg);
        }
        let served_required: Vec<&str> = schema
            .get("required")
            .map(|r| {
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            served_required, required,
            "{name}: every argument is required"
        );
    }

    // Methods: each printed one is answered; one not printed is refused.
    let methods: Vec<&str> = door["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "notifications/*",
            "ping",
            "tools/call",
            "tools/list"
        ]
    );
    for m in ["initialize", "ping", "tools/list"] {
        assert!(c.request(m, json!({}))["result"].is_object(), "{m}");
    }
    let r = c.request("tools/call", json!({ "name": "look" }));
    assert_eq!(r["result"]["isError"], false, "{r}");
    c.send_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    c.assert_silent();
    for m in [
        "resources/list",
        "notifications/initialized",
        "notifications/*",
    ] {
        let r = c.request(m, json!({}));
        assert_eq!(r["error"]["code"], -32601, "{m}: {r}");
    }
}

#[test]
fn malformed_lines_are_answered_and_the_session_goes_on() {
    let s = Scratch::new("junk");
    let _server = Server::start(&s);
    let mut c = Client::start(&s);

    c.send_line("{not json");
    let r = c.recv();
    assert_eq!(r["error"]["code"], -32700, "{r}");
    assert_eq!(r["id"], json!(null));

    c.send_line("[1, 2]");
    assert_eq!(c.recv()["error"]["code"], -32600);

    c.send_line(r#"{"jsonrpc":"2.0","id":"x"}"#);
    let r = c.recv();
    assert_eq!(
        (r["id"].clone(), r["error"]["code"].clone()),
        (json!("x"), json!(-32600))
    );

    let r = c.request("resources/list", json!({}));
    assert_eq!(r["error"]["code"], -32601, "{r}");

    // A notification gets no reply.
    c.send_line(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{}}"#);
    c.assert_silent();

    assert!(c.look().starts_with("First Room"));
    assert!(c.request("ping", json!({}))["result"].is_object());
}

#[test]
fn two_connects_at_once_play_the_same_character() {
    let s = Scratch::new("two");
    let _server = Server::start(&s);
    let mut a = Client::start(&s);
    let mut b = Client::start(&s);
    a.initialize();
    b.initialize();
    assert!(a.look().starts_with("First Room"));
    assert!(b.look().starts_with("First Room"));
    let (_, is_error) = a.call("go", json!({ "exit": "east" }));
    assert!(!is_error);
    assert!(b.look().starts_with("Second Room"));
    drop(a);
    assert!(b.look().starts_with("Second Room"));
    // `a`'s close may be being written still.
    let sessions: std::collections::BTreeSet<u64> = s
        .use_log_so_far()
        .iter()
        .filter(|e| e["event"] == "call")
        .map(|e| e["session"].as_u64().unwrap())
        .collect();
    assert_eq!(sessions.len(), 2, "two sessions, one per connect");
}

#[test]
fn a_second_server_on_the_same_data_is_refused() {
    let s = Scratch::new("second");
    let _server = Server::start(&s);
    let out = Server::spawn(&s).wait_with_output().unwrap();
    assert!(!out.status.success());
    assert!(
        s.server_log().contains("in use by another process"),
        "{}",
        s.server_log()
    );
    // The first server's door is untouched.
    let mut c = Client::start(&s);
    assert!(c.look().starts_with("First Room"));
}

#[test]
fn connect_before_the_server_starts() {
    let s = Scratch::new("early");
    let mut c = Client::start(&s);
    let r = c.request("tools/call", json!({ "name": "look" }));
    let msg = r["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("not reachable") && msg.contains("nothing was done"),
        "{r}"
    );

    let _server = Server::start(&s);
    assert!(c.look().starts_with("First Room"));
}

#[test]
fn a_world_with_errors_does_not_serve() {
    let s = Scratch::new("bad");
    s.edit_world(
        "areas/test/places/second.md",
        "to = \"areas/test/places/first\"",
        "to = \"areas/test/places/gone\"",
    );
    let out = Server::spawn(&s).wait_with_output().unwrap();
    assert!(!out.status.success());
    let log = s.server_log();
    assert!(log.contains("leads to `areas/test/places/gone`"), "{log}");
    assert!(!s.socket().exists());
}

#[test]
fn sigterm_stops_and_removes_the_socket() {
    let s = Scratch::new("term");
    let mut server = Server::start(&s);
    server.signal("TERM");
    wait_for("the server to stop", || {
        server.child.try_wait().unwrap().is_some()
    });
    assert!(!s.socket().exists());
}
