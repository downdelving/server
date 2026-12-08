//! The MCP front door's listener, switch and pass, through the real binary
//! (RFD 0012 W2, W5, W7 steps 1 to 3, W21): off unless set; on without the
//! ledger, or with a policy it cannot read, the server stays shut; on, the
//! milestone's door is not bound, the socket has its modes, a pass admitted
//! through the porter's interface opens a session, a wrong one is answered
//! with the fixed line after the fixed delay, and a revocation through the
//! interface ends the live session; and no log holds a pass, a piece of its
//! hash, a DID or a request's words.
//!
//! Every pass and DID here is fake, admitted through the interface exactly
//! as `tests/interface.rs` does it; no porter runs. Tests that open the
//! ledger need a second device (`common::second_device`): skipped where
//! there is none, and failing in CI if there is none there.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{Scratch, Second, Server, bin, second_device, snapshot, wait_exit, wait_for};
use downdelving_store::passes::pass_hash;
use serde_json::{Value, json};

const DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";

/// What every failed pass line is answered with (`crate::front::REFUSED`).
const REFUSED: &str = "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32001,\"message\":\"That was not a live pass, and nothing was done. Send a live pass alone on the first line; a new pass comes only from a new sign-in.\"}}\n";

/// Y4's whole base set, as a deployment's policy would state it.
const POLICY: &str = "commands play look go attach detach wait
base play character own
base play character free
base release personal-character own
base keep draft own
";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn pass(n: u32) -> String {
    format!("ddpass1_{n:052}")
}

fn config(s: &Scratch, text: &str) -> PathBuf {
    let path = s.root.join("config.toml");
    fs::write(&path, text).unwrap();
    path
}

fn policy(s: &Scratch, text: &str) -> PathBuf {
    let path = s.root.join("policy");
    fs::write(&path, text).unwrap();
    path
}

/// The configuration with the porter's interface and the front door on.
fn config_on(s: &Scratch, second: &Second) -> PathBuf {
    let policy = policy(s, POLICY);
    config(
        s,
        &format!(
            "[ledger]\nsecond = \"{}\"\n\n[porter]\ninterface = true\nterms = \"1\"\n\n[policy]\nfile = \"{}\"\n\n[mcp]\ndoor = true\n",
            second.0.join("ledger").display(),
            policy.display()
        ),
    )
}

fn front_socket(s: &Scratch) -> PathBuf {
    s.data().join("mcp/mcp.sock")
}

/// Starts a server with `config` and waits until the front door accepts.
fn start_front(s: &Scratch, config: &Path) -> Server {
    let mut child = Server::spawn_with(s, Some(config));
    wait_for("the front door", || {
        if let Ok(Some(status)) = child.try_wait() {
            panic!("server exited with {status}:\n{}", s.server_log());
        }
        UnixStream::connect(front_socket(s)).is_ok()
    });
    Server { child }
}

/// Admits `pass` for [`DID`] through the porter's interface, as the porter
/// does after a sign-in, and returns the account.
fn admit(s: &Scratch, pass: &str) -> String {
    let mut stream = UnixStream::connect(s.data().join("porter/porter.sock")).unwrap();
    let request = json!({"op":"admit","did":DID,"accepted":"1","hash":pass_hash(pass)});
    writeln!(stream, "{request}").unwrap();
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    reply["account"].as_str().unwrap().to_string()
}

fn revoke_pass(s: &Scratch, pass: &str) {
    let mut stream = UnixStream::connect(s.data().join("porter/porter.sock")).unwrap();
    writeln!(
        stream,
        "{}",
        json!({"op":"revoke-pass","hash":pass_hash(pass)})
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).unwrap();
    assert_eq!(line.trim(), r#"{"ok":true}"#);
}

/// A raw connection to the front door, as `connect --pass-file` will make
/// one.
struct Door {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
}

impl Door {
    fn connect(s: &Scratch) -> Door {
        let stream = UnixStream::connect(front_socket(s)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        Door { stream, reader }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.stream, "{line}").unwrap();
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        line
    }

    fn request(&mut self, id: u64, method: &str) -> Value {
        self.send(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":{}}).to_string());
        serde_json::from_str(&self.line()).unwrap()
    }

    /// The server has closed the connection.
    fn closed(&mut self) -> bool {
        let mut rest = Vec::new();
        matches!(self.reader.read_to_end(&mut rest), Ok(0))
    }
}

/// No pass, piece of a pass's hash, DID or `words` in `text`.
fn holds_none(text: &str, passes: &[String], words: &[&str]) {
    assert!(!text.contains(DID) && !text.contains(&DID[8..]), "{text}");
    for p in passes {
        assert!(!text.contains(p.as_str()), "a pass in:\n{text}");
        let h = pass_hash(p);
        for i in 0..=56 {
            assert!(!text.contains(&h[i..i + 8]), "a hash fragment in:\n{text}");
        }
    }
    for w in words {
        assert!(!text.contains(w), "{w:?} in:\n{text}");
    }
}

// --- W2: the switch --------------------------------------------------------------

#[test]
fn the_front_door_is_off_unless_set() {
    for text in [None, Some(""), Some("[mcp]\ndoor = false\n")] {
        let s = Scratch::new("front-off");
        let path = text.map(|t| config(&s, t));
        let mut server = match &path {
            Some(p) => Server::start_with(&s, p),
            None => Server::start(&s),
        };
        assert!(!s.data().join("mcp").exists(), "{text:?}");
        assert!(!s.data().join("door.log").exists(), "{text:?}");
        assert!(s.socket().exists(), "the milestone's door is bound");
        server.signal("TERM");
        assert!(server.wait_exit());
    }
}

#[test]
fn the_front_door_on_without_the_ledger_keeps_serve_shut() {
    let s = Scratch::new("front-noledger");
    let policy = policy(&s, POLICY);
    let path = config(
        &s,
        &format!(
            "[porter]\nterms = \"1\"\n[policy]\nfile = \"{}\"\n[mcp]\ndoor = true\n",
            policy.display()
        ),
    );
    let mut child = Server::spawn_with(&s, Some(&path));
    assert!(!wait_exit(&mut child));
    assert!(s.server_log().contains("no ledger"), "{}", s.server_log());
    assert!(!front_socket(&s).exists());
    assert!(!s.socket().exists());
}

#[test]
fn a_policy_that_cannot_be_read_keeps_serve_shut() {
    for (tag, text) in [
        ("front-badpolicy", Some("base build character own\n")),
        ("front-nopolicy", None),
    ] {
        let s = Scratch::new(tag);
        let file = match text {
            Some(t) => policy(&s, t),
            None => s.root.join("no-such-policy"),
        };
        let path = config(&s, &format!("[policy]\nfile = \"{}\"\n", file.display()));
        let mut child = Server::spawn_with(&s, Some(&path));
        assert!(!wait_exit(&mut child));
        assert!(s.server_log().contains("stays shut"), "{}", s.server_log());
        assert!(!s.socket().exists());
    }
}

#[test]
fn doors_prints_the_front_door_with_its_setting() {
    let out = Command::new(bin()).arg("doors").output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("id = \"mcp-front-door\"\nkind = \"front\""),
        "{text}"
    );
    assert!(
        text.contains("setting = \"[mcp] door = true, in the configuration read at start\""),
        "{text}"
    );
    assert!(text.contains("authentication = \"pass\""), "{text}");
}

// --- On: the pass, end to end ----------------------------------------------------

#[test]
fn a_pass_admitted_through_the_interface_opens_and_its_revocation_ends_a_session() {
    let Some(second) = second_device("front") else {
        return;
    };
    let s = Scratch::new("front-on");
    let path = config_on(&s, &second);
    snapshot(&s, "a", DID, now() - 60);
    let mut server = start_front(&s, &path);

    // W2: the milestone's door is not bound in this run. W5: the socket's
    // modes. W21: the log, owner-only.
    assert!(!s.socket().exists(), "the milestone's door is bound");
    let sock = fs::metadata(front_socket(&s)).unwrap();
    assert_eq!(sock.permissions().mode() & 0o777, 0o600);
    let dir = fs::metadata(s.data().join("mcp")).unwrap();
    assert_eq!(dir.permissions().mode() & 0o777, 0o700);

    let account = admit(&s, &pass(1));

    // A wrong pass: the fixed line, after the fixed delay.
    let mut wrong = Door::connect(&s);
    let started = Instant::now();
    wrong.send(&pass(2));
    assert_eq!(wrong.line(), REFUSED);
    assert!(started.elapsed() >= Duration::from_secs(1));
    // Then the right one on the same connection.
    wrong.send(&pass(1));
    assert_eq!(wrong.request(1, "ping")["result"], json!({}));
    drop(wrong);

    // The pass, then initialize at once.
    let mut door = Door::connect(&s);
    door.send(&pass(1));
    let init = door.request(1, "initialize");
    assert_eq!(
        init["result"]["serverInfo"]["name"], "downdelving",
        "{init}"
    );
    assert_eq!(
        door.request(2, "tools/list")["result"],
        json!({"tools": []})
    );
    let r = door.request(3, "tools/call");
    assert!(r["error"].is_object(), "{r}");

    // RFD 0008 I4: a revocation through the interface ends the live
    // session at its next request.
    revoke_pass(&s, &pass(1));
    let r = door.request(4, "ping");
    assert_eq!(r["id"], 4, "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("This session has ended"),
        "{r}"
    );
    assert!(door.closed());
    // And the revoked pass opens nothing now, answered as any wrong one.
    let mut again = Door::connect(&s);
    again.send(&pass(1));
    assert_eq!(again.line(), REFUSED);
    drop(again);

    server.signal("TERM");
    assert!(server.wait_exit());
    assert!(!front_socket(&s).exists());

    let log = fs::read_to_string(s.data().join("door.log")).unwrap();
    assert_eq!(
        fs::metadata(s.data().join("door.log"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(log.contains(&account), "{log}");
    assert!(log.contains("\"event\":\"ended\""), "{log}");
    assert!(log.contains("\"event\":\"failed\""), "{log}");
    // W21: nothing it forbids, in any log the server writes.
    for text in [
        log,
        s.server_log(),
        fs::read_to_string(s.data().join("use.log")).unwrap_or_default(),
        fs::read_to_string(s.data().join("porter/interface.log")).unwrap(),
    ] {
        holds_none(&text, &[pass(1), pass(2)], &["tools/call"]);
    }
}
