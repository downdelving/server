//! A scratch test instance's data, which RFD 0023 marks (U2), is never
//! served by plain `serve` (J1). On `main` these tests pin that a build
//! without RFD 0023's code refuses it as data it does not know. On this
//! branch, which knows RFD 0023's kinds, the same cases are refused by name:
//! plain `serve` finds the mark and says the data directory is a scratch
//! test instance's.
//!
//! Two marks are pinned:
//!
//! - *The ledger's.* A marked ledger's first record is of kind `genesis`.
//!   `serve` with `[ledger]`, and plain `serve` with none, which checks a
//!   data directory's `ledger` all the same, both stay shut on it, changing
//!   neither copy, whole or ending in a torn genesis line.
//! - *The store's.* In a build from before RFD 0023's code reached `main`, a
//!   marked instance's store has a schema version newer than that build
//!   knows, so it stays shut even with no `[ledger]`, changing nothing in
//!   the store. The same holds here for a store newer than this build
//!   knows.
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

/// The genesis record a scratch test instance's ledger begins with (RFD 0023
/// U2), in its wire form. The instance id is made up.
const GENESIS_RECORD: &str = r#"{"kind":"genesis","instance":"inst-abcdefghijklmnopqrstuvwxyz234567","test_instance":"project-sessions"}"#;

/// Two project accounts' creation records (RFD 0023 U1), in their wire
/// form, with the label of the controller's ruling 3. The account ids are
/// made up.
const ACCOUNT_RECORD: &str = r#"{"kind":"account","account":"acct-abcdefghijklmnopqrstuvwxyz234567","label":"a","anchor":"local","for":"project-sessions","terms":"1"}"#;
const ACCOUNT_RECORD_B: &str = r#"{"kind":"account","account":"acct-bbcdefghijklmnopqrstuvwxyz234567","label":"b","anchor":"local","for":"project-sessions","terms":"1"}"#;

/// What plain `serve`'s refusal of a test instance's data says.
const MARKED: &str = "plain `serve` never serves a test instance";

/// What only its refusal of a ledger holding a whole mark says.
const MARKED_WHOLE: &str = "its ledger is marked";

/// What only its refusal of a ledger whose only line is torn where a mark
/// would stand says: such a line may be a mark or an ordinary first entry,
/// so it is not called marked (the review of #80; #82 M-d).
const TORN_FIRST: &str =
    "the ledger's only line is torn where a scratch test instance's mark would stand";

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

/// A marked ledger: the genesis record, then two project accounts, whole.
fn marked_ledger() -> String {
    chained(&[
        GENESIS_RECORD,
        &[ACCOUNT_RECORD, ACCOUNT_RECORD_B].join(","),
    ])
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
    for text in [marked_ledger(), marked_ledger_unended()] {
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

        let log = stays_shut(&s, Some(&config), MARKED);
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
    let log = stays_shut(&s, None, MARKED);
    assert!(log.contains("stays shut"), "{log}");
    // A whole mark is called one, not a torn line (#82 M-d).
    assert!(log.contains(MARKED_WHOLE), "{log}");
    assert!(!log.contains(TORN_FIRST), "{log}");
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
    let log = stays_shut(&s, None, MARKED);
    for value in ["inst-", "acct-", "project-sessions"] {
        assert!(!log.contains(value), "{log}");
    }
    assert_eq!(
        fs::read_to_string(s.data().join("ledger")).unwrap(),
        marked_ledger_unended()
    );
    assert_eq!(data_names(&s), ["ledger"]);
}

#[test]
fn a_torn_first_line_is_not_called_a_marked_ledger() {
    // #82 M-d: plain `serve` with no `[ledger]` refuses a ledger whose only
    // line is torn where a mark would stand, and says so, in words of its
    // own; not as a marked ledger, which it may not be. Torn right after
    // the first `"kind":"`, and part way into `genesis`.
    let whole = marked_ledger();
    let at = whole.find(r#""kind":""#).unwrap() + r#""kind":""#.len();
    for torn in [&whole[..at], &whole[..at + 3]] {
        let s = Scratch::new("torn-first");
        fs::write(s.data().join("ledger"), torn).unwrap();
        let log = stays_shut(&s, None, MARKED);
        assert!(log.contains(TORN_FIRST), "{log}");
        assert!(!log.contains(MARKED_WHOLE), "{log}");
        for value in ["inst-", "acct-", "project-sessions"] {
            assert!(!log.contains(value), "{log}");
        }
        assert_eq!(fs::read_to_string(s.data().join("ledger")).unwrap(), torn);
        assert_eq!(data_names(&s), ["ledger"]);
    }
}

#[test]
fn plain_serve_with_no_ledger_configured_stays_shut_beside_an_empty_or_ordinary_ledger() {
    // The check refuses by name only what it cannot show is a ledger this
    // server knows, or a marked one. An empty ledger, and a whole one of
    // known kinds, such as a deployment that dropped `[ledger]` leaves, are
    // not refused as unreadable; but a start that opens no ledger beside
    // one could not revoke the project passes RFD 0025 K7 revokes at every
    // start with its setting off, so it stays shut too, naming the off
    // switch that works, and leaves the ledger unchanged (the S7.3
    // rulings; server issue #76, B1). (No ledger at all is the other
    // tests' case.) The ordinary entry is an acceptance by a made-up
    // account: no DID.
    let ordinary = chained(&[
        r#"{"kind":"acceptance","account":"acct-abcdefghijklmnopqrstuvwxyz234567","terms":"1"}"#,
    ]);
    for text in [String::new(), ordinary] {
        let s = Scratch::new("marked-ordinary");
        fs::write(s.data().join("ledger"), &text).unwrap();
        let log = stays_shut(&s, None, "keep `[ledger]`");
        assert!(!log.contains("cannot be checked"), "{log}");
        assert_eq!(fs::read_to_string(s.data().join("ledger")).unwrap(), text);
    }
}

#[test]
fn a_torn_genesis_in_the_data_directory_s_copy_alone_is_not_called_the_only_line() {
    // Server issue #84 W2: the data directory's copy holds only a torn
    // genesis line, and the second copy holds whole entries. No crash
    // leaves this, as the data directory's copy is written first. Plain
    // `serve` refuses it before looking at the second copy, and its
    // refusal no longer calls the torn line the ledger's only one, which
    // the second copy belies; nor does it say only to cut the torn line,
    // which would leave an empty copy beside entries (RFD 0006 A6). It is
    // told apart from the torn-first-line refusal by its own words (#82
    // M-d).
    let second = second_device_or_skip!("torn-own-copy");
    let s = Scratch::new("torn-own-copy");
    let copies = [s.data().join("ledger"), second.0.join("ledger")];
    let torn = &marked_ledger_unended()[..60];
    let production = chained(&[
        ACCOUNT_RECORD,
        ACCOUNT_RECORD_B,
        ACCOUNT_RECORD,
        ACCOUNT_RECORD_B,
    ]);
    fs::write(&copies[0], torn).unwrap();
    fs::write(&copies[1], &production).unwrap();
    let config = s.root.join("config.toml");
    fs::write(
        &config,
        format!("[ledger]\nsecond = \"{}\"\n", copies[1].display()),
    )
    .unwrap();
    let log = stays_shut(&s, Some(&config), MARKED);
    assert!(
        log.contains("the data directory's ledger copy holds only a torn line"),
        "{log}"
    );
    assert!(
        log.contains("If the second copy holds whole entries, no crash leaves this"),
        "{log}"
    );
    assert!(!log.contains("only line"), "{log}");
    for value in ["inst-", "acct-", "project-sessions"] {
        assert!(!log.contains(value), "{log}");
    }
    assert_eq!(fs::read_to_string(&copies[0]).unwrap(), torn);
    assert_eq!(fs::read_to_string(&copies[1]).unwrap(), production);
}
