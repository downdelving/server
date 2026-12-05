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

#[test]
fn doors_lists_what_the_door_serves() {
    let out = Command::new(bin()).arg("doors").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.matches("[[door]]").count(), 1, "{text}");
    for line in [
        "id = \"milestone-socket-door\"",
        "kind = \"tool\"",
        "protocol = \"mcp\"",
        "transport = \"unix-socket\"",
        "socket_mode = \"0600\"",
        "directory_mode = \"0700\"",
        "authentication = \"none\"",
        "tools = [\"go\", \"look\"]",
    ] {
        assert!(text.lines().any(|l| l == line), "missing {line}:\n{text}");
    }

    // The tools `doors` names are the tools the door lists.
    let s = Scratch::new("doors");
    let _server = Server::start(&s);
    let mut c = Client::start(&s);
    let r = c.request("tools/list", json!({}));
    let mut names: Vec<String> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| format!("\"{}\"", t["name"].as_str().unwrap()))
        .collect();
    names.sort();
    assert!(text.contains(&format!("tools = [{}]", names.join(", "))));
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
    let sessions: std::collections::BTreeSet<u64> = s
        .use_log()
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
