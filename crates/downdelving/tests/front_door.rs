//! The MCP front door's listener, switch and pass, through the real binary
//! (RFD 0012 W2, W5, W7, W12, W15, W21): off unless set; on without the
//! ledger, or with a policy it cannot read, the server stays shut; on, the
//! milestone's door is not bound, the socket has its modes, a pass admitted
//! through the porter's interface opens a session, which is told its opening
//! with its first call and plays through the table's tools; a wrong pass is
//! answered with the fixed line after the fixed delay; a live pass sent in a
//! message is revoked in the ledger and its account told at its next
//! opening; and a revocation through the interface ends the live session;
//! and no log holds a pass, a piece of its hash, a DID, a request's words or
//! an argument. And `connect --pass-file`, as an agent's harness starts it,
//! plays through the door end to end (RFD 0012 W5; RFD 0008 I6, step 6).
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

use common::{
    Client, Scratch, Second, Server, bin, second_device, snapshot, snapshot_of, wait_exit, wait_for,
};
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
    admit_for(s, DID, pass)
}

/// Admits `pass` for `did`, as [`admit`] does.
fn admit_for(s: &Scratch, did: &str, pass: &str) -> String {
    let mut stream = UnixStream::connect(s.data().join("porter/porter.sock")).unwrap();
    let request = json!({"op":"admit","did":did,"accepted":"1","hash":pass_hash(pass)});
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

/// A raw connection to the front door, as `connect --pass-file` makes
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

    /// A `tools/call`, sent again a moment later if it was past the rate
    /// (W22); the whole reply.
    fn call(&mut self, id: u64, tool: &str, arguments: Value) -> Value {
        loop {
            let msg = json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                "params":{"name":tool,"arguments":arguments.clone()}});
            self.send(&msg.to_string());
            let r: Value = serde_json::from_str(&self.line()).unwrap();
            let past_rate = r["error"]["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("Too many requests"));
            if !past_rate {
                return r;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// The text of a call's result, and its outcome.
    fn play(&mut self, id: u64, tool: &str, arguments: Value) -> (String, String) {
        let r = self.call(id, tool, arguments);
        let result = &r["result"];
        let text = result["content"]
            .as_array()
            .unwrap_or_else(|| panic!("{r}"))
            .iter()
            .map(|c| c["text"].as_str().unwrap().to_string())
            .collect();
        let outcome = result["structuredContent"]["outcome"]
            .as_str()
            .unwrap()
            .to_string();
        (text, outcome)
    }

    /// The server has closed the connection.
    fn closed(&mut self) -> bool {
        let mut rest = Vec::new();
        matches!(self.reader.read_to_end(&mut rest), Ok(0))
    }
}

/// No pass, piece of a pass's hash, DID (of either account) or `words` in
/// `text`.
fn holds_none(text: &str, passes: &[String], words: &[&str]) {
    for did in [DID, DID_2] {
        assert!(!text.contains(did) && !text.contains(&did[8..]), "{text}");
    }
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
    // W15: the table's tools.
    let tools = door.request(2, "tools/list");
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["look", "go", "attach", "detach", "wait"]);

    // W7 step 4 with the first call; then play, W17's state first.
    let (told, outcome) = door.play(3, "wait", json!({"timeout": 0}));
    assert_eq!(outcome, "done");
    assert!(
        told.contains("server out: This session is unattached"),
        "{told}"
    );
    assert!(told.contains("The commands are look, go, attach, detach, wait and quit."));
    let (text, outcome) = door.play(4, "look", json!({}));
    assert_eq!(outcome, "refused");
    assert!(text.contains("unattached"), "{text}");
    let (text, outcome) = door.play(5, "attach", json!({}));
    assert_eq!(outcome, "refused");
    assert!(text.contains("characters/walker"), "{text}");
    for (id, tool, args, want) in [
        (
            6,
            "attach",
            json!({"character": "characters/walker"}),
            "First Room",
        ),
        (7, "look", json!({}), "First Room"),
        (8, "go", json!({"exit": "east"}), "Second Room"),
        (9, "look", json!({}), "Second Room"),
    ] {
        let (text, outcome) = door.play(id, tool, args);
        assert_eq!(outcome, "done", "{tool}: {text}");
        assert!(text.contains(want), "{tool}: {text}");
    }

    // W12: another live pass of the account, sent in a message: refused,
    // revoked in the ledger, and the account told at its next opening.
    admit(&s, &pass(3));
    let r = door.call(10, "go", json!({"exit": pass(3)}));
    assert_eq!(r["id"], 10, "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("That message held the beginning of a pass"),
        "{r}"
    );
    let mut found = Door::connect(&s);
    found.send(&pass(3));
    assert_eq!(found.line(), REFUSED);
    drop(found);
    let mut next = Door::connect(&s);
    next.send(&pass(1));
    let (told, _) = next.play(1, "wait", json!({"timeout": 0}));
    assert!(
        told.starts_with("server out: A pass of this account was found in the clear"),
        "{told}"
    );
    drop(next);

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
    assert!(log.contains("\"command\":\"go\""), "{log}");
    // W21: no argument in the door's log (the server's own start-up lines
    // name the played character, as ever), and nothing it forbids in any log
    // the server writes.
    holds_none(&log, &[], &["characters/walker", "east"]);
    for text in [
        log,
        s.server_log(),
        fs::read_to_string(s.data().join("use.log")).unwrap_or_default(),
        fs::read_to_string(s.data().join("porter/interface.log")).unwrap(),
    ] {
        holds_none(&text, &[pass(1), pass(2), pass(3)], &["ddpass1"]);
    }
}

// --- connect --pass-file, end to end (W5; RFD 0008 I6, step 6) -------------------

/// A second fake DID, for a second account.
const DID_2: &str = "did:plc:bcdefghijklmnopqrstuvwxy";

/// Writes `pass` to `<root>/<name>` with `mode`, as the operator keeps it
/// (W5: "a file only they can read").
fn pass_file(s: &Scratch, name: &str, pass: &str, mode: u32) -> PathBuf {
    let path = s.root.join(name);
    let _ = fs::remove_file(&path);
    fs::write(&path, format!("{pass}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

/// A request through `connect`, sent again a moment later if it was past
/// the door's rate (W22); the whole reply.
fn ask(c: &mut Client, method: &str, params: Value) -> Value {
    loop {
        let r = c.request(method, params.clone());
        let past_rate = r["error"]["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("Too many requests"));
        if !past_rate {
            return r;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// A tool through `connect`: the text of its result, and its outcome.
fn play(c: &mut Client, tool: &str, arguments: Value) -> (String, String) {
    let r = ask(
        c,
        "tools/call",
        json!({ "name": tool, "arguments": arguments }),
    );
    let result = &r["result"];
    let text = result["content"]
        .as_array()
        .unwrap_or_else(|| panic!("{tool}: {r}"))
        .iter()
        .map(|c| c["text"].as_str().unwrap().to_string())
        .collect();
    let outcome = result["structuredContent"]["outcome"]
        .as_str()
        .unwrap()
        .to_string();
    (text, outcome)
}

/// The error message of a reply, which must be an error.
fn refused(r: &Value) -> String {
    r["error"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error: {r}"))
        .to_string()
}

/// How many connections the door has logged.
fn connections(s: &Scratch) -> usize {
    fs::read_to_string(s.data().join("door.log"))
        .unwrap_or_default()
        .matches("\"event\":\"connection\"")
        .count()
}

#[test]
fn connect_refuses_a_pass_file_others_may_read() {
    let s = Scratch::new("connect-mode");
    for mode in [0o644, 0o640, 0o604] {
        let file = pass_file(&s, "pass", &pass(1), mode);
        let out = Command::new(bin())
            .arg("connect")
            .arg("--data")
            .arg(s.data())
            .arg("--pass-file")
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{mode:o}");
        assert!(out.stdout.is_empty());
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains(&format!("mode {mode:04o}")), "{err}");
        assert!(
            !err.contains(&pass(1)) && !err.contains("ddpass1_0"),
            "{err}"
        );
    }
    // Nothing was dialled: there is no server, and no error says so.
    assert!(!s.data().join("mcp").exists());
}

#[test]
fn connect_with_a_pass_file_plays_through_the_front_door() {
    let Some(second) = second_device("connect") else {
        return;
    };
    let s = Scratch::new("connect-on");
    // A second pooled character, in this test's copy of the world only.
    fs::write(
        s.world().join("characters/wren.md"),
        "+++\nname = \"Wren\"\n+++\n\nA second test character.\n",
    )
    .unwrap();
    let path = config_on(&s, &second);
    snapshot_of(&s, "a", &[DID, DID_2], now() - 60);
    let mut server = start_front(&s, &path);
    let account = admit(&s, &pass(1));
    admit_for(&s, DID_2, &pass(20));
    let file = pass_file(&s, "agent.pass", &pass(1), 0o600);
    let stderr = s.root.join("connect.err");
    let mut c = Client::start_front(&s, &file, &stderr);

    // The pass first, then initialize: connect sends it; the harness never
    // sees it.
    c.initialize();
    let tools = ask(&mut c, "tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{tools}"))
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["look", "go", "attach", "detach", "wait"]);

    // W7 step 4, with the first call; then W17's state.
    let (told, outcome) = play(&mut c, "wait", json!({"timeout": 0}));
    assert_eq!(outcome, "done");
    assert!(told.contains("This session is unattached"), "{told}");
    let (text, outcome) = play(&mut c, "look", json!({}));
    assert_eq!(outcome, "refused");
    assert!(text.contains("unattached"), "{text}");
    let (text, outcome) = play(&mut c, "attach", json!({}));
    assert_eq!(outcome, "refused");
    assert!(text.contains("characters/walker"), "{text}");

    // A second account, on the door directly, waits in the second room.
    let mut other = Door::connect(&s);
    other.send(&pass(20));
    let (text, outcome) = other.play(1, "attach", json!({"character": "characters/wren"}));
    assert_eq!(outcome, "done", "{text}");
    let (text, outcome) = other.play(2, "go", json!({"exit": "east"}));
    assert_eq!(outcome, "done", "{text}");

    for (tool, args, want) in [
        (
            "attach",
            json!({"character": "characters/walker"}),
            "First Room",
        ),
        ("look", json!({}), "First Room"),
        ("go", json!({"exit": "east"}), "Second Room"),
        ("look", json!({}), "Second Room"),
    ] {
        let (text, outcome) = play(&mut c, tool, args);
        assert_eq!(outcome, "done", "{tool}: {text}");
        assert!(text.contains(want), "{tool}: {text}");
    }
    // W16: the second account's wait sees the arrival.
    let (seen, _) = other.play(3, "wait", json!({"timeout": 0}));
    assert!(seen.contains("Walker is here."), "{seen}");
    // And a wait through connect that times out with nothing.
    let started = Instant::now();
    let (text, outcome) = play(&mut c, "wait", json!({"timeout": 1}));
    assert_eq!(outcome, "done");
    assert!(text.is_empty(), "{text}");
    assert!(started.elapsed() >= Duration::from_secs(1));
    drop(other);

    // A restart: connect connects again at the next request, presents the
    // pass again, and the new session opens unattached (W9); the character,
    // away and held, is attached again.
    server.signal("TERM");
    assert!(server.wait_exit());
    let mut server = start_front(&s, &path);
    let (told, outcome) = play(&mut c, "wait", json!({"timeout": 0}));
    assert_eq!(outcome, "done");
    assert!(told.contains("This session is unattached"), "{told}");
    let (text, outcome) = play(&mut c, "attach", json!({"character": "characters/walker"}));
    assert_eq!(outcome, "done", "{text}");
    let (text, outcome) = play(&mut c, "detach", json!({}));
    assert_eq!(outcome, "done", "{text}");

    // A wrong pass, through a second connect: refused, as an error for the
    // waiting request, and not presented again.
    let wrong = pass_file(&s, "wrong.pass", &pass(2), 0o600);
    let mut w = Client::start_front(&s, &wrong, &s.root.join("wrong.err"));
    let r = w.request("initialize", json!({}));
    assert!(
        refused(&r).starts_with("The door refused the pass in"),
        "{r}"
    );
    let before = connections(&s);
    let r = w.request("tools/list", json!({}));
    assert!(refused(&r).contains("does not present it again"), "{r}");
    assert_eq!(
        connections(&s),
        before,
        "a refused pass was presented again"
    );
    assert!(w.is_running());
    drop(w);

    // RFD 0008 I4: a revocation through the interface ends the session at
    // its next request, which connect answers with the door's words.
    revoke_pass(&s, &pass(1));
    let r = c.request("tools/call", json!({"name": "look", "arguments": {}}));
    let message = refused(&r);
    assert!(message.starts_with("This session has ended"), "{r}");
    assert!(message.contains("does not present that pass again"), "{r}");
    let before = connections(&s);
    let r = c.request("ping", json!({}));
    assert!(refused(&r).contains("does not present it again"), "{r}");
    assert_eq!(connections(&s), before);
    assert!(c.is_running());
    drop(c);

    server.signal("TERM");
    assert!(server.wait_exit());

    // W21, W5: no pass, piece of a hash, DID or argument in the door's log,
    // nor a pass in any other log or in connect's standard error.
    let log = fs::read_to_string(s.data().join("door.log")).unwrap();
    assert!(log.contains(&account), "{log}");
    assert!(log.contains("\"event\":\"ended\""), "{log}");
    let passes = [pass(1), pass(2), pass(20)];
    holds_none(&log, &passes, &["characters/walker", "east", "ddpass1"]);
    for text in [
        s.server_log(),
        fs::read_to_string(s.data().join("use.log")).unwrap_or_default(),
        fs::read_to_string(s.data().join("porter/interface.log")).unwrap(),
        fs::read_to_string(&stderr).unwrap(),
        fs::read_to_string(s.root.join("wrong.err")).unwrap(),
    ] {
        holds_none(&text, &passes, &["ddpass1"]);
    }
}
