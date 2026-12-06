//! The use log while the server runs (RFD 0011, K3 and Z12; issue 3): a log
//! removed, replaced, truncated or made unwritable, or a data directory opened up, shuts
//! the door before the next use; requests that are not the protocol's fixed
//! methods are logged; a torn line does not swallow the next record; and
//! `connect` says truthfully that nothing was done.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use common::{Client, Scratch, Server};
use downdelving_store::{SqliteStore, Store};
use serde_json::{Value, json};

fn stored_place(s: &Scratch) -> String {
    SqliteStore::open(&s.data().join("live.sqlite"))
        .unwrap()
        .load()
        .unwrap()
        .positions["characters/walker"]
        .clone()
}

fn says_nothing_was_done(r: &Value) -> bool {
    r["error"]["message"]
        .as_str()
        .is_some_and(|m| m.contains("nothing was done") && !m.contains("may or may not"))
}

/// Starts a server and a client, has the client look, does `tamper` to the
/// data directory, and checks that the door is shut from then on: the open
/// connection's `go` is refused and does nothing, and a new connection is
/// told that nothing was done.
fn tampering_shuts_the_door(tag: &str, tamper: impl FnOnce(&Scratch)) {
    let s = Scratch::new(tag);
    let mut server = Server::start(&s);
    let mut c = Client::start(&s);
    assert!(c.look().starts_with("First Room"));

    tamper(&s);

    let r = c.request(
        "tools/call",
        json!({ "name": "go", "arguments": { "exit": "east" } }),
    );
    assert!(says_nothing_was_done(&r), "{r}");

    let mut late = Client::start(&s);
    let r = late.request("tools/call", json!({ "name": "look" }));
    assert!(says_nothing_was_done(&r), "{r}");

    server.signal("TERM");
    server.wait_exit();
    assert_eq!(stored_place(&s), "areas/test/places/first");
}

#[test]
fn a_removed_use_log_shuts_the_door() {
    tampering_shuts_the_door("rmlog", |s| {
        fs::remove_file(s.data().join("use.log")).unwrap();
    });
}

#[test]
fn a_replaced_use_log_shuts_the_door() {
    tampering_shuts_the_door("swaplog", |s| {
        let log = s.data().join("use.log");
        fs::rename(&log, s.data().join("use.log.old")).unwrap();
        fs::write(&log, "").unwrap();
        fs::set_permissions(&log, fs::Permissions::from_mode(0o600)).unwrap();
    });
}

#[test]
fn a_use_log_made_unwritable_shuts_the_door() {
    tampering_shuts_the_door("rolog", |s| {
        let log = s.data().join("use.log");
        fs::set_permissions(log, fs::Permissions::from_mode(0o400)).unwrap();
    });
}

#[test]
fn a_use_log_truncated_in_place_shuts_the_door() {
    tampering_shuts_the_door("trunclog", |s| {
        fs::OpenOptions::new()
            .write(true)
            .open(s.data().join("use.log"))
            .unwrap()
            .set_len(0)
            .unwrap();
    });
}

#[test]
fn a_data_directory_opened_up_shuts_the_door() {
    tampering_shuts_the_door("opendata", |s| {
        fs::set_permissions(s.data(), fs::Permissions::from_mode(0o755)).unwrap();
    });
}

/// K3: every request that is not one of the protocol's fixed methods is
/// logged; it is answered (refused) only after.
#[test]
fn requests_other_than_the_fixed_methods_are_logged() {
    let s = Scratch::new("unknown");
    let _server = Server::start(&s);
    let mut c = Client::start(&s);
    c.initialize();

    let r = c.request("resources/list", json!({ "cursor": "x" }));
    assert_eq!(r["error"]["code"], -32601, "{r}");
    // A notification of a method that is not the protocol's.
    c.send_line(r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"go"}}"#);
    c.assert_silent();
    // Not a request at all.
    c.send_line("{not json");
    assert_eq!(c.recv()["error"]["code"], -32700);
    // The fixed methods are not logged.
    assert!(c.request("ping", json!({}))["result"].is_object());

    let requests: Vec<Value> = s
        .use_log()
        .into_iter()
        .filter(|e| e["event"] == "request")
        .collect();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert_eq!(requests[0]["method"], "resources/list");
    assert_eq!(requests[0]["params"], json!({ "cursor": "x" }));
    assert_eq!(requests[1]["method"], "tools/call");
    assert_eq!(requests[1]["params"], json!({ "name": "go" }));
    assert_eq!(requests[2]["line"], "{not json");
    for r in &requests {
        assert!(r["session"].is_u64(), "{r}");
    }
}

/// A torn last line (from a failed append, or a crash) is ended before the
/// next record, so every record after it can be read line by line.
#[test]
fn a_record_after_a_torn_line_starts_a_new_line() {
    let s = Scratch::new("torn");
    let log = s.data().join("use.log");
    fs::write(&log, "{\"event\":\"call\",\"ses").unwrap();
    fs::set_permissions(&log, fs::Permissions::from_mode(0o600)).unwrap();
    let _server = Server::start(&s);
    let text = fs::read_to_string(&log).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("{\"event\":\"call\",\"ses"));
    let start: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(start["event"], "start");
}
