//! The MCP front door's listener, switch and pass, through the real binary
//! (RFD 0012 W2, W5, W7, W12, W15, W21): off unless set; on without the
//! ledger, or with a policy it cannot read, the server stays shut; on, the
//! milestone's door is not bound, the socket has its modes, a project pass
//! opens a session, which is told its opening with its first call and plays
//! through the table's tools; a wrong pass is answered with the fixed line
//! after the fixed delay; a live pass sent in a message is revoked in the
//! ledger and its account told at its next opening, and a session's own
//! pass so sent ends the session; and no log holds a pass, a piece of its
//! hash, a DID, a request's words or an argument. And `connect
//! --pass-file`, as an agent's harness starts it, plays through the door
//! end to end (RFD 0012 W5; RFD 0008 I6, step 6).
//!
//! On plain `serve` the door is on only with RFD 0025 K7's setting, which
//! refuses the porter's interface (RFD 0022 S5, Q4), so the passes here are
//! project passes, declared in the pass file as the reviewed script writes
//! it and issued by the server at start (S6). A revocation through the
//! interface reaching a second holder of the table is pinned by
//! `interface/tests.rs`. Every pass is fake; no porter runs. Tests that
//! open the ledger need a second device (`common::second_device`): skipped
//! where there is none, and failing in CI if there is none there.
//!
//! *Q4 at the door* (RFD 0022 S7.1). A fake DID's account and its pass,
//! written into the throwaway ledger as the porter would after a sign-in,
//! with no porter (the owner's O3 answer), a local account's pass with no
//! account record, and chain-valid forged pass records of each, are all
//! live in the ledger and all refused at the door as an unknown pass is.
//! And K7's restart, the way back, ends a `wait` in flight.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{
    Client, Scratch, Second, Server, bin, declare_passes, ledger_records, open_ledger_when_free,
    project_account, second_device, second_device_with, wait_exit, wait_for,
};
use downdelving_store::enrolment::Enrolment;
use downdelving_store::ledger::{self, PASS_HASH_FN, Record};
use downdelving_store::passes::pass_hash;
use serde_json::{Value, json};

const DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";

/// What every failed pass line is answered with (`crate::front::REFUSED`).
const REFUSED: &str = "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32001,\"message\":\"That was not a live pass, and nothing was done. Send a live pass alone on the first line; a new pass comes only from whoever issued this one.\"}}\n";

/// Y4's whole base set, as a deployment's policy would state it.
const POLICY: &str = "commands play look go attach detach say wait
commands talk chat
base play character own
base play character free
base talk account own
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

/// The configuration with the front door and RFD 0025 K7's setting on,
/// for accounts `a` and `b`, and the porter's interface off.
fn config_on(s: &Scratch, second: &Second) -> PathBuf {
    let policy = policy(s, POLICY);
    config(
        s,
        &format!(
            "[ledger]\nsecond = \"{}\"\n\n[porter]\nterms = \"1\"\n\n[policy]\nfile = \"{}\"\n\n[mcp]\ndoor = true\n\n[project_accounts]\non = true\nlabels = [\"a\", \"b\"]\nlifetime_hours = 24\n",
            second.0.join("ledger").display(),
            policy.display()
        ),
    )
}

/// Declares `(label, pass)` in the pass file, each for an hour.
fn declare(s: &Scratch, passes: &[(&str, &str)]) {
    let until = now() + 3600;
    let passes: Vec<(&str, &str, u64)> = passes.iter().map(|(l, p)| (*l, *p, until)).collect();
    declare_passes(&s.data(), &passes);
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
fn a_project_pass_opens_a_session_and_a_pass_in_the_clear_is_revoked() {
    let Some(second) = second_device("front") else {
        return;
    };
    let s = Scratch::new("front-on");
    let path = config_on(&s, &second);
    declare(&s, &[("a", &pass(1)), ("b", &pass(3))]);
    let mut server = start_front(&s, &path);

    // W2: the milestone's door is not bound in this run. W5: the socket's
    // modes. W21: the log, owner-only.
    assert!(!s.socket().exists(), "the milestone's door is bound");
    let sock = fs::metadata(front_socket(&s)).unwrap();
    assert_eq!(sock.permissions().mode() & 0o777, 0o600);
    let dir = fs::metadata(s.data().join("mcp")).unwrap();
    assert_eq!(dir.permissions().mode() & 0o777, 0o700);

    let account = project_account(&s.data(), "a");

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
    assert_eq!(
        names,
        [
            "look",
            "go",
            "attach",
            "detach",
            "say",
            "chat",
            "board",
            "read",
            "post",
            "comment",
            "vote",
            "withdraw",
            "examine",
            "mark",
            "keepsakes",
            "wait"
        ]
    );

    // W7 step 4 with the first call; then play, W17's state first.
    let (told, outcome) = door.play(3, "wait", json!({"timeout": 0}));
    assert_eq!(outcome, "done");
    assert!(
        told.contains("server out: This session is unattached"),
        "{told}"
    );
    assert!(
        told.contains("The commands are look, go, attach, detach, say, chat, board,\n.. read, post, comment, vote, withdraw, examine, mark, keepsakes and wait;\n.. closing the connection is quit.")
    );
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

    // W12: another account's live pass, sent in a message: refused, and
    // revoked in the ledger.
    let r = door.call(10, "go", json!({"exit": pass(3)}));
    assert_eq!(r["id"], 10, "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("That message held the beginning of a pass"),
        "{r}"
    );
    // The session that sent it is still live (the review of #60).
    assert_eq!(door.request(12, "ping")["result"], json!({}));
    let mut found = Door::connect(&s);
    found.send(&pass(3));
    assert_eq!(found.line(), REFUSED);
    drop(found);

    // RFD 0008 I4: the session's own pass, sent in a message, is revoked,
    // and the live session ends at once.
    let r = door.call(11, "go", json!({"exit": pass(1)}));
    assert_eq!(r["id"], 11, "{r}");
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

    // New passes, by the pass file and a restart (RFD 0025 Z18): each
    // account is told at its next opening that a pass of it was found in
    // the clear (W12; G4).
    declare(&s, &[("a", &pass(4)), ("b", &pass(5))]);
    let mut server = start_front(&s, &path);
    for p in [pass(4), pass(5)] {
        let mut next = Door::connect(&s);
        next.send(&p);
        let (told, _) = next.play(1, "wait", json!({"timeout": 0}));
        assert!(
            told.starts_with("server out: A pass of this account was found in the clear"),
            "{told}"
        );
    }
    server.signal("TERM");
    assert!(server.wait_exit());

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
    // The porter's interface is off with K7 on (RFD 0022 Q4).
    assert!(!s.data().join("porter").exists());
    // W21: no argument in the door's log (the server's own start-up lines
    // name the played character, as ever), and nothing it forbids in any log
    // the server writes.
    holds_none(&log, &[], &["characters/walker", "east"]);
    for text in [
        log,
        s.server_log(),
        fs::read_to_string(s.data().join("use.log")).unwrap_or_default(),
    ] {
        holds_none(
            &text,
            &[pass(1), pass(2), pass(3), pass(4), pass(5)],
            &["ddpass1"],
        );
    }
}

// --- RFD 0027: `say`, through the real binary (S7.1) ---------------------------

/// A phrase no fixture holds, to look for wherever speech must not be.
const SENTINEL: &str = "quartz-heron-sentinel-4417";

/// Every regular file under `dir`, with its bytes.
fn every_file(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            out.extend(every_file(&path));
        } else if meta.is_file() {
            out.push((path.clone(), fs::read(&path).unwrap()));
        }
    }
    out
}

/// RFD 0027 SP1, SP2, W21, S7.1: two project accounts in one place hear
/// each other through the door; after the run, the sentinel they said is in
/// no file of the data directory (the store, the ledger, the door's log,
/// the use log, the pass file), in neither copy of the ledger, and not in
/// what the server wrote to standard error; and the door's log names each
/// `say` by its command and outcome.
#[test]
fn say_is_heard_by_those_present_and_kept_by_the_server_nowhere() {
    let Some(second) = second_device("say") else {
        return;
    };
    let s = Scratch::new("front-say");
    fs::write(
        s.world().join("characters/wren.md"),
        "+++\nname = \"Wren\"\n+++\n\nA second test character.\n",
    )
    .unwrap();
    let path = config_on(&s, &second);
    declare(&s, &[("a", &pass(1)), ("b", &pass(2))]);
    let mut server = start_front(&s, &path);

    let mut a = Door::connect(&s);
    a.send(&pass(1));
    let mut b = Door::connect(&s);
    b.send(&pass(2));
    for d in [&mut a, &mut b] {
        assert_eq!(d.play(1, "wait", json!({"timeout": 0})).1, "done");
    }
    assert_eq!(
        a.play(2, "attach", json!({"character": "characters/walker"}))
            .1,
        "done"
    );
    assert_eq!(
        b.play(2, "attach", json!({"character": "characters/wren"}))
            .1,
        "done"
    );
    b.play(3, "wait", json!({"timeout": 0}));

    let (said, outcome) = a.play(4, "say", json!({"text": format!("hello {SENTINEL}")}));
    assert_eq!(outcome, "done", "{said}");
    assert!(
        said.contains(&format!("character in: Walker: > hello {SENTINEL}")),
        "{said}"
    );
    let heard = b.call(5, "wait", json!({"timeout": 5}));
    let events = heard["result"]["structuredContent"]["events"]
        .as_array()
        .unwrap_or_else(|| panic!("{heard}"));
    assert_eq!(events.len(), 1, "{heard}");
    assert_eq!(events[0]["kind"], "speech");
    assert_eq!(events[0]["name"], "Walker");
    assert_eq!(events[0]["parts"][0]["quoted"], true);
    let (said, outcome) = b.play(6, "say", json!({"text": format!("and {SENTINEL} back")}));
    assert_eq!(outcome, "done", "{said}");
    let (heard, _) = a.play(7, "wait", json!({"timeout": 5}));
    assert!(
        heard.contains(&format!("character in: Wren: > and {SENTINEL} back")),
        "{heard}"
    );
    // Refused text is kept nowhere either.
    let (refused, outcome) = a.play(8, "say", json!({"text": format!("{SENTINEL} caf\u{e9}")}));
    assert_eq!(outcome, "refused", "{refused}");
    assert!(!refused.contains(SENTINEL), "{refused}");
    drop((a, b));

    server.signal("TERM");
    assert!(server.wait_exit());

    let log = fs::read_to_string(s.data().join("door.log")).unwrap();
    let says: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|r| r["command"] == "say")
        .collect();
    let outcomes: Vec<&str> = says
        .iter()
        .map(|r| r["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, ["done", "done", "refused"], "{log}");
    let wide: Vec<u8> = SENTINEL.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut files = every_file(&s.data());
    files.extend(every_file(&second.0));
    assert!(files.iter().any(|(p, _)| p.ends_with("door.log")));
    files.push((s.root.join("server.log"), s.server_log().into_bytes()));
    for (path, bytes) in files {
        for needle in [SENTINEL.as_bytes(), &wide[..]] {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle),
                "the sentinel in {}",
                path.display()
            );
        }
    }
}

// --- RFD 0032: `chat`, through the real binary (CH6 step 1) ---------------------

/// RFD 0032 CH1, CH3, W18, W21, CH6: two project accounts, neither playing,
/// hear each other on a channel through the door, each under the label the
/// configuration declares; after the run, the sentinel they said is in no
/// file of the data directory (the store, the ledger, the door's log, the
/// use log, the pass file), in neither copy of the ledger, and not in what
/// the server wrote to standard error; and the door's log names each `chat`
/// by its command and outcome.
#[test]
fn chat_is_heard_by_the_unattached_and_kept_by_the_server_nowhere() {
    let Some(second) = second_device("chat") else {
        return;
    };
    let s = Scratch::new("front-chat");
    let path = config_on(&s, &second);
    declare(&s, &[("a", &pass(1)), ("b", &pass(2))]);
    let mut server = start_front(&s, &path);

    let mut a = Door::connect(&s);
    a.send(&pass(1));
    let mut b = Door::connect(&s);
    b.send(&pass(2));
    for d in [&mut a, &mut b] {
        assert_eq!(d.play(1, "wait", json!({"timeout": 0})).1, "done");
    }

    let (said, outcome) = a.play(
        2,
        "chat",
        json!({"channel": "ooc", "text": format!("hello {SENTINEL}")}),
    );
    assert_eq!(outcome, "done", "{said}");
    assert!(
        said.contains(&format!("account out: a on ooc: > hello {SENTINEL}")),
        "{said}"
    );
    let heard = b.call(3, "wait", json!({"timeout": 5}));
    let events = heard["result"]["structuredContent"]["events"]
        .as_array()
        .unwrap_or_else(|| panic!("{heard}"));
    assert_eq!(events.len(), 1, "{heard}");
    assert_eq!(events[0]["kind"], "chat");
    assert_eq!(events[0]["voice"], "account");
    assert_eq!(events[0]["name"], "a");
    assert_eq!(events[0]["channel"], "ooc");
    assert_eq!(events[0]["parts"][0]["quoted"], true);
    let (said, outcome) = b.play(
        4,
        "chat",
        json!({"channel": "outside", "text": format!("and {SENTINEL} back")}),
    );
    assert_eq!(outcome, "done", "{said}");
    let (heard, _) = a.play(5, "wait", json!({"timeout": 5}));
    assert!(
        heard.contains(&format!("account out: b on outside: > and {SENTINEL} back")),
        "{heard}"
    );
    // Refused text is kept nowhere either; and an attached session is
    // refused under strict.
    let (refused, outcome) = a.play(
        6,
        "chat",
        json!({"channel": "ooc", "text": format!("{SENTINEL} caf\u{e9}")}),
    );
    assert_eq!(outcome, "refused", "{refused}");
    assert!(!refused.contains(SENTINEL), "{refused}");
    assert_eq!(
        b.play(7, "attach", json!({"character": "characters/walker"}))
            .1,
        "done"
    );
    let (refused, outcome) = b.play(8, "chat", json!({"channel": "ooc", "text": SENTINEL}));
    assert_eq!(outcome, "refused", "{refused}");
    assert!(refused.contains("This session is attached to"), "{refused}");
    drop((a, b));

    server.signal("TERM");
    assert!(server.wait_exit());

    let log = fs::read_to_string(s.data().join("door.log")).unwrap();
    let chats: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|r| r["command"] == "chat")
        .collect();
    let outcomes: Vec<&str> = chats
        .iter()
        .map(|r| r["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, ["done", "done", "refused", "refused"], "{log}");
    let wide: Vec<u8> = SENTINEL.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut files = every_file(&s.data());
    files.extend(every_file(&second.0));
    assert!(files.iter().any(|(p, _)| p.ends_with("door.log")));
    files.push((s.root.join("server.log"), s.server_log().into_bytes()));
    for (path, bytes) in files {
        for needle in [SENTINEL.as_bytes(), &wide[..]] {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle),
                "the sentinel in {}",
                path.display()
            );
        }
    }
}

// --- RFD 0036: the boards, through the real binary (BD9 step 1) -----------------

/// RFD 0036 BD4, BD5, BD8, W21, BF5: with `[boards] on = true`, two project
/// accounts post, comment, vote and withdraw through the door; once the
/// author withdraws, the sentinel its post held is in neither the live
/// store nor its write-ahead log while the server runs, and after it stops
/// in no file of the data directory, in neither copy of the ledger and not
/// in what the server wrote; the door's log names each command and its
/// outcome. Without the setting the boards are closed.
#[test]
fn a_withdrawn_post_is_in_no_live_file_through_the_real_binary() {
    let Some(second) = second_device("boards") else {
        return;
    };
    let s = Scratch::new("front-boards");
    let path = config_on(&s, &second);
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{text}\n[boards]\non = true\n")).unwrap();
    let policy = s.root.join("policy");
    let p = fs::read_to_string(&policy).unwrap().replace(
        "commands talk chat\n",
        "commands talk chat board read post comment vote withdraw\n",
    );
    fs::write(&policy, p).unwrap();
    declare(&s, &[("a", &pass(1)), ("b", &pass(2))]);
    let mut server = start_front(&s, &path);
    assert!(
        s.server_log().contains("the boards are on"),
        "{}",
        s.server_log()
    );

    let mut a = Door::connect(&s);
    a.send(&pass(1));
    let mut b = Door::connect(&s);
    b.send(&pass(2));
    for d in [&mut a, &mut b] {
        assert_eq!(d.play(1, "wait", json!({"timeout": 0})).1, "done");
    }
    let post = json!({"board": "outside", "title": format!("{SENTINEL} t"), "text": format!("{SENTINEL} {}", "x".repeat(1500))});
    let (notice, outcome) = a.play(2, "post", post.clone());
    assert_eq!(outcome, "refused", "{notice}");
    assert!(notice.contains("Board notice, version 3."), "{notice}");
    let (kept, outcome) = a.play(3, "post", post);
    assert_eq!(outcome, "done", "{kept}");
    assert!(kept.contains("Kept as #1"), "{kept}");
    assert_eq!(
        b.play(2, "comment", json!({"post": 1, "text": "x"})).1,
        "refused"
    );
    assert_eq!(
        b.play(3, "comment", json!({"post": 1, "text": "nice"})).1,
        "done"
    );
    assert_eq!(b.play(4, "vote", json!({"post": 1})).1, "done");
    let (read, _) = b.play(5, "read", json!({"item": 1}));
    assert!(read.contains(SENTINEL), "{read}");
    assert_eq!(b.play(6, "withdraw", json!({"item": 1})).1, "refused");
    assert_eq!(a.play(4, "withdraw", json!({"item": 1})).1, "done");
    let (read, _) = b.play(7, "read", json!({"item": 1}));
    assert!(read.contains("withdrawn by its author"), "{read}");
    assert!(!read.contains(SENTINEL), "{read}");
    // While the server runs: the live store and its log.
    let wide: Vec<u8> = SENTINEL.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let holds = |bytes: &[u8]| {
        [SENTINEL.as_bytes(), &wide[..]]
            .iter()
            .any(|n| bytes.windows(n.len()).any(|w| w == *n))
    };
    for name in ["live.sqlite", "live.sqlite-wal"] {
        let bytes = fs::read(s.data().join(name)).unwrap_or_default();
        assert!(!holds(&bytes), "the sentinel in {name} while serving");
    }
    drop((a, b));
    server.signal("TERM");
    assert!(server.wait_exit());

    let log = fs::read_to_string(s.data().join("door.log")).unwrap();
    let calls: Vec<(String, String)> = log
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|r| r["method"] == "tools/call" && r["command"] != "wait")
        .map(|r| {
            (
                r["command"].as_str().unwrap().to_string(),
                r["outcome"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let want = [
        ("post", "refused"),
        ("post", "done"),
        ("comment", "refused"),
        ("comment", "done"),
        ("vote", "done"),
        ("read", "done"),
        ("withdraw", "refused"),
        ("withdraw", "done"),
        ("read", "done"),
    ];
    let mut got = calls.clone();
    got.sort();
    let mut want: Vec<(String, String)> = want
        .iter()
        .map(|(c, o)| (c.to_string(), o.to_string()))
        .collect();
    want.sort();
    assert_eq!(got, want, "{log}");
    let mut files = every_file(&s.data());
    files.extend(every_file(&second.0));
    files.push((s.root.join("server.log"), s.server_log().into_bytes()));
    for (path, bytes) in files {
        assert!(!holds(&bytes), "the sentinel in {}", path.display());
    }

    // Without `[boards]`, the boards are closed, and withdraw still works.
    fs::write(&path, text).unwrap();
    declare(&s, &[("a", &pass(3))]);
    let server = start_front(&s, &path);
    let mut a = Door::connect(&s);
    a.send(&pass(3));
    a.play(1, "wait", json!({"timeout": 0}));
    let (closed, outcome) = a.play(2, "board", json!({"board": "outside"}));
    assert_eq!(outcome, "refused");
    assert!(closed.contains("The boards are closed"), "{closed}");
    let (again, outcome) = a.play(3, "withdraw", json!({"item": 1}));
    assert_eq!(outcome, "refused");
    assert!(again.contains("#1 is withdrawn already"), "{again}");
    drop(a);
    stop(server);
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
    declare(&s, &[("a", &pass(1)), ("b", &pass(20))]);
    let mut server = start_front(&s, &path);
    let account = project_account(&s.data(), "a");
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
    assert_eq!(
        names,
        [
            "look",
            "go",
            "attach",
            "detach",
            "say",
            "chat",
            "board",
            "read",
            "post",
            "comment",
            "vote",
            "withdraw",
            "examine",
            "mark",
            "keepsakes",
            "wait"
        ]
    );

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
    assert!(
        seen.contains("Walker is here, a character played by another session."),
        "{seen}"
    );
    // And a wait through connect that times out with nothing to take hears
    // the second room's one sound.
    let started = Instant::now();
    let (text, outcome) = play(&mut c, "wait", json!({"timeout": 1}));
    assert_eq!(outcome, "done");
    assert_eq!(
        text,
        "world in: A draught comes in from the west, and goes.\n"
    );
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

    // RFD 0008 I4: the session's own pass, sent in a message, is revoked
    // and ends the session at once, which connect answers with the door's
    // words.
    let r = c.request(
        "tools/call",
        json!({"name": "go", "arguments": {"exit": pass(1)}}),
    );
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
        fs::read_to_string(&stderr).unwrap(),
        fs::read_to_string(s.root.join("wrong.err")).unwrap(),
    ] {
        holds_none(&text, &passes, &["ddpass1"]);
    }
}

// --- RFD 0022 S7.1: Q4 at the door, end to end -----------------------------------

/// A local account with neither an `Account` nor a `Binding` record (RFD
/// 0022, Ambiguity 6).
const ORPHAN: &str = "acct-cccccccccccccccccccccccccccccccc";

fn stop(mut server: Server) {
    server.signal("TERM");
    assert!(server.wait_exit());
}

/// The ledger's two copies, opened with no server running.
fn open_ledger(s: &Scratch, second: &Second) -> ledger::Opened {
    open_ledger_when_free(&s.data().join("ledger"), &second.0.join("ledger")).unwrap()
}

fn forged(account: &str, n: u32, expires: u64) -> Record {
    Record::Pass {
        account: account.to_string(),
        hash_fn: PASS_HASH_FN.to_string(),
        hash: pass_hash(&pass(n)),
        terms: "1".to_string(),
        expires,
    }
}

/// RFD 0022 S7.1 and Q4 through the binary, on plain `serve` with K7 on:
/// the fake DID's pass, written by `Enrolment::admit` as the porter would
/// (O3), a local account's pass with no account record, and a chain-valid
/// forged pass record of each within 24 hours, appended to both copies with
/// the server down, are each refused byte for byte as an unknown pass,
/// after the same delay, logged `failed` with the class `not-project` and
/// no account. The project pass beside them opens.
#[test]
fn a_did_pass_and_a_local_one_are_refused_at_the_door_as_an_unknown_one() {
    let Some(second) = second_device("front-q4") else {
        return;
    };
    let s = Scratch::new("front-q4");
    let path = config_on(&s, &second);
    declare(&s, &[("a", &pass(1))]);
    stop(start_front(&s, &path));

    let at = now();
    let opened = open_ledger(&s, &second);
    let mut e = Enrolment::start(opened.ledger, &opened.entries, at).unwrap();
    e.admit(at, DID, Some("1"), "1", &pass_hash(&pass(3)))
        .unwrap();
    let did_account = e.account(DID).unwrap().to_string();
    drop(e);
    let mut l = open_ledger(&s, &second).ledger;
    l.append(
        at,
        vec![
            forged(ORPHAN, 4, at + 3_600),
            forged(&did_account, 5, at + 23 * 3_600),
            forged(ORPHAN, 6, at + 23 * 3_600),
        ],
    )
    .unwrap();
    drop(l);

    let server = start_front(&s, &path);
    let mut took_all = Vec::new();
    for n in [2, 3, 4, 5, 6, 2] {
        let mut door = Door::connect(&s);
        let started = Instant::now();
        door.send(&pass(n));
        assert_eq!(door.line(), REFUSED, "pass {n}");
        let took = started.elapsed();
        assert!(
            took >= Duration::from_secs(1) && took < Duration::from_secs(3),
            "pass {n} took {took:?}"
        );
        took_all.push(took);
    }
    let spread = took_all
        .iter()
        .max()
        .unwrap()
        .saturating_sub(*took_all.iter().min().unwrap());
    assert!(spread < Duration::from_secs(1), "{took_all:?}");
    let mut door = Door::connect(&s);
    door.send(&pass(1));
    assert_eq!(door.request(1, "ping")["result"], json!({}));
    drop(door);
    stop(server);

    // Each was live in the ledger: nothing revoked them.
    let revoked: Vec<String> = ledger_records(&s.data())
        .into_iter()
        .filter_map(|r| match r {
            Record::Revocation { hash, .. } => Some(hash),
            _ => None,
        })
        .collect();
    for n in 3..=6 {
        assert!(!revoked.contains(&pass_hash(&pass(n))), "pass {n}");
    }
    let log = fs::read_to_string(s.data().join("door.log")).unwrap();
    let classes: Vec<String> = log
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|r| r["event"] == "failed")
        .map(|r| r["class"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        classes,
        [
            "unknown",
            "not-project",
            "not-project",
            "not-project",
            "not-project",
            "unknown"
        ]
    );
    assert_eq!(log.matches("\"event\":\"opened\"").count(), 1, "{log}");
    for account in [did_account.as_str(), ORPHAN] {
        assert!(!log.contains(account), "{account} in:\n{log}");
    }
    for text in [log, s.server_log()] {
        holds_none(&text, &(2..=6).map(pass).collect::<Vec<_>>(), &["ddpass1"]);
    }
}

/// RFD 0022 S7.1: an in-flight `wait` ended by K7's restart. With K7 on, a
/// project session waits 120 seconds; the stop ends it with the server's
/// words within the drain; the restart without `[project_accounts]` and
/// `[mcp]` revokes its pass, leaves no front door, and binds the
/// milestone's door, which answers `look`.
#[test]
fn k7_s_restart_ends_a_wait_in_flight_and_revokes_its_pass() {
    let Some(second) = second_device("front-k7-wait") else {
        return;
    };
    let s = Scratch::new("front-k7-wait");
    let path = config_on(&s, &second);
    declare(&s, &[("a", &pass(1)), ("b", &pass(2))]);
    let server = start_front(&s, &path);
    let mut door = Door::connect(&s);
    door.send(&pass(1));
    let (_, outcome) = door.play(1, "wait", json!({"timeout": 0}));
    assert_eq!(outcome, "done");
    door.send(
        &json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"wait","arguments":{"timeout":120}}})
        .to_string(),
    );
    std::thread::sleep(Duration::from_millis(300));
    let started = Instant::now();
    server.signal("TERM");
    let r: Value = serde_json::from_str(&door.line()).unwrap();
    // `serve`'s drain is five seconds (`crate::serve::DRAIN`).
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(r["id"], 2, "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("The server is stopping, so this session has ended."),
        "{r}"
    );
    assert!(door.closed());
    stop(server);
    assert!(!front_socket(&s).exists());

    // The way back: neither K7's setting nor the door.
    let back = config(
        &s,
        &format!(
            "[ledger]\nsecond = \"{}\"\n\n[porter]\nterms = \"1\"\n",
            second.0.join("ledger").display()
        ),
    );
    let server = Server::start_with(&s, &back);
    let mut c = Client::start(&s);
    assert!(c.look().contains("First Room"));
    drop(c);
    assert!(!front_socket(&s).exists());
    let revoked: Vec<String> = ledger_records(&s.data())
        .into_iter()
        .filter_map(|r| match r {
            Record::Revocation { hash, .. } => Some(hash),
            _ => None,
        })
        .collect();
    for p in [pass(1), pass(2)] {
        assert!(revoked.contains(&pass_hash(&p)), "not revoked");
    }
    stop(server);
}

// --- RFD 0022 S7.1: second-device tests fail, not skip, in CI ----------------------

/// `common::second_device` panics in CI when there is no second device, so
/// a test that could not run there fails (the unit tests' twin is
/// `crate::test_support`).
#[test]
#[should_panic(expected = "no directory on a second device in CI")]
fn in_ci_a_missing_second_device_fails_the_test() {
    let _ = second_device_with("front-ci", |key| match key {
        "CI" => Some("1".into()),
        "DD_TEST_SECOND_DEVICE" => Some(std::env::temp_dir().into_os_string()),
        _ => None,
    });
}
