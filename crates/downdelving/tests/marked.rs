//! A scratch test instance's data, which RFD 0023 marks (U2), is never
//! served by a build without RFD 0023's code: such a build is `main`'s
//! today. These tests pin that through the real binary, and add no
//! behaviour: they hold the Kind paragraph's claim for `main`'s builds, that
//! "no build serves a project pass unless started with `--test-instance` on
//! a ledger born marked".
//!
//! Two marks are pinned:
//!
//! - *The ledger's.* A marked ledger's first record is of kind `genesis`,
//!   which this server does not know, so `serve` with `[ledger]` finds the
//!   ledger not whole and stays shut (A6), changing neither copy. Plain
//!   `serve`, with no `[ledger]`, does not open the ledger, but it checks a
//!   data directory's `ledger` all the same, changing nothing, and stays
//!   shut on a marked one (J1), or on any it cannot read with certainty.
//! - *The store's.* A marked instance's store has a schema version newer
//!   than this server knows, so `serve` stays shut even with no `[ledger]`,
//!   changing nothing in the store.
//!
//! The values here (instance and account ids) are made up, and no DID
//! appears.
//!
//! *A second device.* Tests that open the ledger need a directory on
//! another device (`common::second_device`), and are skipped where there is
//! none.

mod common;

use std::fs;
use std::path::Path;

use common::{Scratch, Server, wait_exit};
use downdelving_store::passes::pass_hash;

/// The genesis record a scratch test instance's ledger would begin with (RFD
/// 0023 U2), in the wire form planned for it. The instance id is made up.
const GENESIS_RECORD: &str = r#"{"kind":"genesis","instance":"inst-abcdefghijklmnopqrstuvwxyz234567","test_instance":"project-sessions"}"#;

/// A project account's creation record (RFD 0023 U1), in the form planned
/// for it. The account id is made up.
const ACCOUNT_RECORD: &str = r#"{"kind":"account","account":"acct-abcdefghijklmnopqrstuvwxyz234567","anchor":"local","for":"project-sessions","terms":"1"}"#;

/// A ledger whose entries hold `entries`, each the records' JSON as
/// written, chained as `downdelving_store::ledger::checksum` chains them
/// (SHA-256 of the previous sum, a newline and the entry without its sum),
/// each line ending in a newline. The store's unit tests check that this
/// chaining matches the ledger's own.
fn chained(entries: &[&str]) -> String {
    let mut prev = "0".repeat(64);
    let mut text = String::new();
    for (seq, records) in entries.iter().enumerate() {
        let body = format!(
            r#"{{"seq":{seq},"time":{},"records":[{records}]"#,
            1_765_000_000 + seq
        );
        let sum = pass_hash(&format!("{prev}\n{body}}}"));
        text.push_str(&format!("{body},\"sum\":\"{sum}\"}}\n"));
        prev = sum;
    }
    text
}

/// A marked ledger: the genesis record, then two project accounts, so that
/// the only thing this server finds wrong with it is the kind.
fn marked_ledger() -> String {
    chained(&[GENESIS_RECORD, &[ACCOUNT_RECORD, ACCOUNT_RECORD].join(",")])
}

/// A marked ledger as a crash during its first write can leave it, or a
/// copy that drops the final newline: the genesis record alone, complete,
/// with no newline after it (the adversarial review of #46).
fn marked_ledger_unended() -> String {
    chained(&[GENESIS_RECORD])
        .trim_end_matches('\n')
        .to_string()
}

/// The names in the data directory, sorted.
fn data_names(s: &Scratch) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(s.data())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// `serve` exits non-zero with nothing listening, and its log says `why`.
/// Returns the log of this start.
fn stays_shut(s: &Scratch, config: Option<&Path>, why: &str) -> String {
    let before = s.server_log().len();
    let mut child = Server::spawn_with(s, config);
    assert!(!wait_exit(&mut child), "serve should have refused to start");
    let log = s.server_log()[before..].to_string();
    assert!(log.contains(why), "{log}");
    assert!(!s.socket().exists(), "the door is listening");
    assert!(
        !s.data().join("porter/porter.sock").exists(),
        "the interface is listening"
    );
    log
}

#[test]
fn a_marked_ledger_keeps_serve_shut() {
    let second = second_device_or_skip!("marked");
    for (text, why) in [
        (
            marked_ledger(),
            "line 1 is not a ledger entry this server knows",
        ),
        (marked_ledger_unended(), "does not know"),
    ] {
        let s = Scratch::new("marked-ledger");
        let copies = [s.data().join("ledger"), second.0.join("ledger")];
        for copy in &copies {
            fs::write(copy, &text).unwrap();
        }
        let config = s.root.join("config.toml");
        fs::write(
            &config,
            format!("[ledger]\nsecond = \"{}\"\n", copies[1].display()),
        )
        .unwrap();

        let log = stays_shut(&s, Some(&config), why);
        assert!(log.contains("stays shut"), "{log}");
        for value in ["inst-", "acct-", "project-sessions"] {
            assert!(!log.contains(value), "{log}");
        }
        // Both copies are as they were, and nothing else was written: the
        // ledger is refused before the store is made.
        for copy in &copies {
            assert_eq!(fs::read_to_string(copy).unwrap(), text);
        }
        assert_eq!(data_names(&s), ["ledger"]);
    }
}

/// The offset of SQLite's `user_version` in the database header: four bytes,
/// big-endian.
const USER_VERSION: usize = 60;

#[test]
fn a_store_newer_than_this_server_keeps_serve_shut_without_the_ledger() {
    // A store made by this server, stopped cleanly, then given a schema
    // version two past this server's, as a build with RFD 0023's migrations
    // leaves a marked instance's store. No `[ledger]`: the store alone keeps
    // the server shut.
    let s = Scratch::new("marked-store");
    let mut server = Server::start(&s);
    server.signal("TERM");
    assert!(server.wait_exit());
    let store = s.data().join("live.sqlite");
    assert!(
        !s.data().join("live.sqlite-wal").exists(),
        "a clean stop leaves no write-ahead log"
    );
    let mut bytes = fs::read(&store).unwrap();
    let at = USER_VERSION..USER_VERSION + 4;
    let known = u32::from_be_bytes(bytes[at.clone()].try_into().unwrap());
    assert!(known > 0, "a store this server made has a schema version");
    bytes[at].copy_from_slice(&(known + 2).to_be_bytes());
    fs::write(&store, &bytes).unwrap();
    let use_log = fs::read(s.data().join("use.log")).unwrap();

    stays_shut(&s, None, "newer than this server knows");
    assert_eq!(fs::read(&store).unwrap(), bytes);
    assert_eq!(fs::read(s.data().join("use.log")).unwrap(), use_log);
}

#[test]
fn a_marked_ledger_keeps_plain_serve_shut_without_the_ledger_configured() {
    // A data directory holding a marked ledger, and no `[ledger]`: before
    // RFD 0023's check, `main` served it.
    let s = Scratch::new("marked-plain");
    fs::write(s.data().join("ledger"), marked_ledger()).unwrap();
    let log = stays_shut(&s, None, "line 1 is not a ledger entry this server knows");
    assert!(log.contains("stays shut"), "{log}");
    for value in ["inst-", "acct-", "project-sessions"] {
        assert!(!log.contains(value), "{log}");
    }
    assert_eq!(
        fs::read_to_string(s.data().join("ledger")).unwrap(),
        marked_ledger()
    );
    // Refused before anything in the data directory was made.
    assert_eq!(data_names(&s), ["ledger"]);
}

#[test]
fn a_marked_ledger_with_no_final_newline_keeps_plain_serve_shut() {
    let s = Scratch::new("marked-unended");
    fs::write(s.data().join("ledger"), marked_ledger_unended()).unwrap();
    stays_shut(&s, None, "torn line");
    assert_eq!(
        fs::read_to_string(s.data().join("ledger")).unwrap(),
        marked_ledger_unended()
    );
    assert_eq!(data_names(&s), ["ledger"]);
}

#[test]
fn plain_serve_still_starts_beside_an_empty_or_ordinary_ledger() {
    // The check refuses only what it cannot show is a ledger this server
    // knows. An empty ledger, and a whole one of known kinds, such as a
    // deployment that dropped `[ledger]` leaves, start as before and are
    // left unchanged. (No ledger at all is the other tests' case.) The
    // ordinary entry is an acceptance by a made-up account: no DID.
    let ordinary = chained(&[
        r#"{"kind":"acceptance","account":"acct-abcdefghijklmnopqrstuvwxyz234567","terms":"1"}"#,
    ]);
    for text in [String::new(), ordinary] {
        let s = Scratch::new("marked-ordinary");
        fs::write(s.data().join("ledger"), &text).unwrap();
        let mut server = Server::start(&s);
        server.signal("TERM");
        assert!(server.wait_exit());
        assert_eq!(fs::read_to_string(s.data().join("ledger")).unwrap(), text);
    }
}
