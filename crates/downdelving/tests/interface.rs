//! The porter's interface, end to end through the real binary (RFD 0019
//! M11, M17 step 3): off unless set; each operation over the socket; an
//! unlisted or stale allowlist refused by the server; no reply holds a DID
//! or hash; the socket's modes. And the ledger wired into `serve` (server
//! issues #12 and #14): a ledger that is not whole keeps the server shut,
//! with nothing listening.
//!
//! *A second device.* The ledger's second copy must be on a different device
//! from the data directory (RFD 0006 P32), and `serve` refuses otherwise, on
//! a test instance too (M17). Tests that open the ledger therefore need a
//! directory on another device: `$DD_TEST_SECOND_DEVICE` if set, else
//! `/dev/shm`, a tmpfs on Linux, so on CI (`common::second_device`). Where
//! there is none (macOS, by default) they print that they were skipped and
//! pass, except in CI (`$CI` set), where they fail, so that a test that
//! never ran is not taken for one that passed; what they check
//! below the socket is also tested on one device in `downdelving_store`'s
//! and the interface's unit tests. That a refused ledger write gives no pass
//! is tested there, since a real device cannot be made to fail here.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use common::{Scratch, Second, Server, second_device, snapshot, wait_exit};
use downdelving_store::passes::pass_hash;
use serde_json::{Value, json};

const DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";
const OTHER: &str = "did:plc:zyxwvutsrqponmlkjihgfedc";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn pass(n: u32) -> String {
    format!("ddpass1_{n:052}")
}

/// Writes `text` as the configuration file in the scratch root.
fn config(s: &Scratch, text: &str) -> PathBuf {
    let path = s.root.join("config.toml");
    fs::write(&path, text).unwrap();
    path
}

fn config_on(s: &Scratch, second: &Second) -> PathBuf {
    config(
        s,
        &format!(
            "[ledger]\nsecond = \"{}\"\n\n[porter]\ninterface = true\nterms = \"1\"\n",
            second.0.join("ledger").display()
        ),
    )
}

fn porter_socket(s: &Scratch) -> PathBuf {
    s.data().join("porter/porter.sock")
}

/// A connection to the porter's interface, as the porter makes one.
struct Porter {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
}

impl Porter {
    fn connect(s: &Scratch) -> Porter {
        let stream = UnixStream::connect(porter_socket(s)).unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        Porter { stream, reader }
    }

    /// Sends `request` and returns the reply, checking that it holds no DID
    /// or hash (M3).
    fn ask(&mut self, request: Value) -> Value {
        writeln!(self.stream, "{request}").unwrap();
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        no_did_or_hash(&line);
        serde_json::from_str(&line).unwrap()
    }
}

fn no_did_or_hash(text: &str) {
    for did in [DID, OTHER] {
        assert!(!text.contains(did), "{text}");
        assert!(!text.contains(&did[8..]), "{text}");
    }
    for n in 0..6 {
        let h = pass_hash(&pass(n));
        assert!(!text.contains(&pass(n)), "{text}");
        for i in 0..=56 {
            assert!(!text.contains(&h[i..i + 8]), "{text}");
        }
    }
}

// --- Off unless set ---------------------------------------------------------

#[test]
fn the_interface_is_off_unless_set() {
    for text in [
        None,
        Some(""),
        Some("[porter]\ninterface = false\nterms = \"1\"\n"),
    ] {
        let s = Scratch::new("iface-off");
        let path = text.map(|t| config(&s, t));
        let mut server = match &path {
            Some(p) => Server::start_with(&s, p),
            None => Server::start(&s),
        };
        assert!(!s.data().join("porter").exists(), "{text:?}");
        assert!(s.server_log().contains("the porter's interface is off"));
        server.signal("TERM");
        assert!(server.wait_exit());
    }
}

#[test]
fn the_interface_on_without_the_ledger_keeps_serve_shut() {
    let s = Scratch::new("iface-noledger");
    let path = config(&s, "[porter]\ninterface = true\nterms = \"1\"\n");
    let mut child = Server::spawn_with(&s, Some(&path));
    assert!(!wait_exit(&mut child));
    assert!(s.server_log().contains("no ledger"), "{}", s.server_log());
    assert!(!s.socket().exists());
    assert!(!porter_socket(&s).exists());
}

#[test]
fn an_unknown_setting_keeps_serve_shut() {
    let s = Scratch::new("iface-unknown");
    let path = config(&s, "[porter]\nlisten = \"127.0.0.1:80\"\n");
    let mut child = Server::spawn_with(&s, Some(&path));
    assert!(!wait_exit(&mut child));
    assert!(!s.socket().exists());
}

// --- On, over the socket ----------------------------------------------------

#[test]
fn each_operation_over_the_socket() {
    let Some(second) = second_device("ops") else {
        return;
    };
    let s = Scratch::new("iface-ops");
    let path = config_on(&s, &second);
    snapshot(&s, "a", DID, now() - 60);
    let mut server = Server::start_with(&s, &path);

    // The socket's modes (M11).
    let sock = fs::metadata(porter_socket(&s)).unwrap();
    assert_eq!(sock.permissions().mode() & 0o777, 0o600);
    let dir = fs::metadata(s.data().join("porter")).unwrap();
    assert_eq!(dir.permissions().mode() & 0o777, 0o700);

    let mut p = Porter::connect(&s);
    let h1 = pass_hash(&pass(1));
    let h2 = pass_hash(&pass(2));

    // admit: a first enrolment, then a renewal without accepting.
    let t = now();
    let a = p.ask(json!({"op":"admit","did":DID,"accepted":"1","hash":h1}));
    assert_eq!(a["ok"], true, "{a}");
    let account = a["account"].as_str().unwrap().to_string();
    assert!(account.starts_with("acct-"));
    let expires = a["expires"].as_u64().unwrap();
    assert!((t + 30 * 86_400..=now() + 30 * 86_400).contains(&expires));
    assert_eq!(a["terms"], "1");
    let b = p.ask(json!({"op":"admit","did":DID,"hash":h2}));
    assert_eq!(b["account"], account.as_str(), "{b}");

    // passes: both, by tag.
    let listed = p.ask(json!({"op":"passes","did":DID}));
    let tags: Vec<String> = listed["passes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["tag"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(tags.len(), 2, "{listed}");

    // revoke one by tag; revoke-pass the other, then again, then unknown:
    // the same answer each time.
    let r = p.ask(json!({"op":"revoke","did":DID,"tags":[tags[0]]}));
    assert_eq!(r, json!({"ok":true,"revoked":1}));
    // Each takes at least the floor, live or not, so its time says nothing
    // of the pass (M11).
    let mut rp = Vec::new();
    for h in [&h2, &h2, &pass_hash(&pass(5))] {
        let started = std::time::Instant::now();
        rp.push(p.ask(json!({"op":"revoke-pass","hash":h})));
        assert!(started.elapsed() >= std::time::Duration::from_secs(1));
    }
    assert!(rp.iter().all(|r| r == &json!({"ok":true})), "{rp:?}");
    let listed = p.ask(json!({"op":"passes","did":DID}));
    assert_eq!(listed, json!({"ok":true,"passes":[]}));

    // An unlisted DID is refused by the server, at admit, passes and
    // revoke (M3), and nothing is written (the count at restart, below).
    let r = p.ask(json!({"op":"admit","did":OTHER,"accepted":"1","hash":pass_hash(&pass(3))}));
    assert_eq!(r["error"], "not-listed", "{r}");
    let r = p.ask(json!({"op":"passes","did":OTHER}));
    assert_eq!(r["error"], "not-listed", "{r}");
    let r = p.ask(json!({"op":"revoke","did":OTHER,"tags":"all"}));
    assert_eq!(r["error"], "not-listed", "{r}");

    // A stale snapshot is refused by the server, read at this call with no
    // restart; a fresh one is taken at the next.
    snapshot(&s, "b", DID, now() - 25 * 3600);
    let r = p.ask(json!({"op":"admit","did":DID,"accepted":"1","hash":pass_hash(&pass(3))}));
    assert_eq!(r["error"], "allowlist", "{r}");
    let r = p.ask(json!({"op":"revoke","did":DID,"tags":"all"}));
    assert_eq!(r["error"], "allowlist", "{r}");
    snapshot(&s, "c", DID, now());
    let r = p.ask(json!({"op":"admit","did":DID,"accepted":"1","hash":pass_hash(&pass(3))}));
    assert_eq!(r["ok"], true, "{r}");

    // Anything else is invalid.
    let r = p.ask(json!({"op":"grant","did":DID}));
    assert_eq!(r["error"], "invalid");

    // The log: owner-only, and no DID or hash.
    let log_path = s.data().join("porter/interface.log");
    let log = fs::read_to_string(&log_path).unwrap();
    no_did_or_hash(&log);
    assert!(log.contains(&account));
    assert_eq!(
        fs::metadata(&log_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // A restart replays the ledger: the account and its live pass stand,
    // and the revoked ones stay revoked.
    drop(p);
    server.signal("TERM");
    assert!(server.wait_exit());
    assert!(!porter_socket(&s).exists());
    let mut server = Server::start_with(&s, &path);
    let mut p = Porter::connect(&s);
    let listed = p.ask(json!({"op":"passes","did":DID}));
    assert_eq!(listed["passes"].as_array().unwrap().len(), 1, "{listed}");
    let r = p.ask(json!({"op":"admit","did":DID,"hash":pass_hash(&pass(4))}));
    assert_eq!(r["account"], account.as_str(), "{r}");
    server.signal("TERM");
    assert!(server.wait_exit());
    // Two admits, a revoke, a revoke-pass and a third admit before the
    // restart; the unknown and repeated revoke-pass, and every refusal,
    // wrote nothing.
    assert!(
        s.server_log().contains("ledger: 5 entries replayed"),
        "{}",
        s.server_log()
    );
}

// --- A ledger that is not whole keeps the server shut (#14) ------------------

/// Runs a server with the interface on, admits one pass for `did` with pass
/// number `n`, and stops it.
fn enrol_once(s: &Scratch, path: &Path, did: &str, n: u32) {
    snapshot(s, &format!("s{n}"), did, now());
    let mut server = Server::start_with(s, path);
    let mut p = Porter::connect(s);
    let r = p.ask(json!({"op":"admit","did":did,"accepted":"1","hash":pass_hash(&pass(n))}));
    assert_eq!(r["ok"], true, "{r}");
    drop(p);
    server.signal("TERM");
    assert!(server.wait_exit());
}

/// `serve` exits non-zero, with nothing listening, and says why.
fn stays_shut(s: &Scratch, path: &Path, why: &str) {
    let before = s.server_log().len();
    let mut child = Server::spawn_with(s, Some(path));
    assert!(!wait_exit(&mut child), "serve should have refused to start");
    let log = &s.server_log()[before..];
    assert!(log.contains(why), "{log}");
    assert!(log.contains("stays shut"), "{log}");
    assert!(!s.socket().exists(), "the door is listening");
    assert!(!porter_socket(s).exists(), "the interface is listening");
}

#[test]
fn a_gap_in_the_ledger_keeps_serve_shut() {
    let Some(second) = second_device("gap") else {
        return;
    };
    let s = Scratch::new("iface-gap");
    let path = config_on(&s, &second);
    enrol_once(&s, &path, DID, 1);
    enrol_once(&s, &path, DID, 2);
    for copy in [s.data().join("ledger"), second.0.join("ledger")] {
        let text = fs::read_to_string(&copy).unwrap();
        let rest: String = text.lines().skip(1).map(|l| format!("{l}\n")).collect();
        fs::write(&copy, rest).unwrap();
    }
    stays_shut(&s, &path, "a gap");
}

#[test]
fn copies_that_disagree_keep_serve_shut() {
    let Some(second) = second_device("disagree") else {
        return;
    };
    let s = Scratch::new("iface-disagree");
    let path = config_on(&s, &second);
    enrol_once(&s, &path, DID, 1);
    let kept = fs::read(second.0.join("ledger")).unwrap();
    fs::remove_file(s.data().join("ledger")).unwrap();
    fs::remove_file(second.0.join("ledger")).unwrap();
    enrol_once(&s, &path, OTHER, 2);
    fs::write(second.0.join("ledger"), kept).unwrap();
    stays_shut(&s, &path, "disagree");
}

#[test]
fn a_missing_second_copy_keeps_serve_shut() {
    let Some(second) = second_device("missing") else {
        return;
    };
    let s = Scratch::new("iface-missing");
    let path = config_on(&s, &second);
    enrol_once(&s, &path, DID, 1);
    fs::remove_file(second.0.join("ledger")).unwrap();
    stays_shut(&s, &path, "is missing");
}

#[test]
fn an_empty_second_copy_beside_a_one_entry_ledger_keeps_serve_shut() {
    // Server issue #64: a slip of `--data` naming a one-entry ledger beside
    // an empty file at `[ledger] second`. The file is not filled from the
    // ledger, and neither copy is changed. The entry is forged with a
    // correct chain, so that no interface is opened to write it.
    use downdelving_store::ledger::{Entry, GENESIS, Record, checksum};
    let Some(second) = second_device("empty-second") else {
        return;
    };
    let s = Scratch::new("iface-empty-second");
    let records = vec![Record::Binding {
        account: "acct-1".into(),
        did: DID.into(),
    }];
    let entry = Entry {
        seq: 0,
        time: 1_765_000_000,
        sum: checksum(GENESIS, 0, 1_765_000_000, &records),
        records,
    };
    let line = format!("{}\n", serde_json::to_string(&entry).unwrap());
    let primary = s.data().join("ledger");
    let copy = second.0.join("ledger");
    fs::write(&primary, &line).unwrap();
    fs::write(&copy, b"").unwrap();
    for f in [&primary, &copy] {
        fs::set_permissions(f, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let path = config(&s, &format!("[ledger]\nsecond = \"{}\"\n", copy.display()));
    stays_shut(&s, &path, "holds no entry while");
    assert!(!s.server_log().contains(DID), "{}", s.server_log());
    assert_eq!(fs::read_to_string(&primary).unwrap(), line);
    assert_eq!(fs::read(&copy).unwrap(), b"");
}

#[test]
fn a_marked_ledger_keeps_plain_serve_shut() {
    // RFD 0023 J1, U2: a scratch test instance's ledger, marked by its
    // genesis record, is never served by plain `serve`, with or without the
    // interface. The ledger is forged with a correct chain, as only a hand
    // edit could make one today. Both copies are left as they were.
    use downdelving_store::ledger::{Entry, GENESIS, Record, checksum};
    let Some(second) = second_device("marked") else {
        return;
    };
    let s = Scratch::new("iface-marked");
    let records = vec![Record::Genesis {
        instance: "inst-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        test_instance: "project-sessions".into(),
    }];
    let entry = Entry {
        seq: 0,
        time: 1_765_000_000,
        sum: checksum(GENESIS, 0, 1_765_000_000, &records),
        records,
    };
    let line = format!("{}\n", serde_json::to_string(&entry).unwrap());
    for copy in [s.data().join("ledger"), second.0.join("ledger")] {
        fs::write(&copy, &line).unwrap();
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let ledger_only = config(
        &s,
        &format!(
            "[ledger]\nsecond = \"{}\"\n",
            second.0.join("ledger").display()
        ),
    );
    stays_shut(&s, &ledger_only, "test instance");
    let with_interface = config_on(&s, &second);
    stays_shut(&s, &with_interface, "test instance");
    for copy in [s.data().join("ledger"), second.0.join("ledger")] {
        assert_eq!(fs::read_to_string(&copy).unwrap(), line);
    }
}

#[test]
fn a_second_copy_on_the_data_directory_s_device_keeps_serve_shut() {
    // P32's device check, which needs no second device to test.
    let s = Scratch::new("iface-samedev");
    fs::create_dir_all(s.root.join("second")).unwrap();
    let path = config(
        &s,
        &format!(
            "[ledger]\nsecond = \"{}\"\n",
            s.root.join("second/ledger").display()
        ),
    );
    stays_shut(&s, &path, "same device");
}
