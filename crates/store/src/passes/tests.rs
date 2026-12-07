//! The pass table's tests. RFD 0019 M17 step 2 names two: expired, revoked
//! and unknown hashes are refused; a revocation survives a restore. The rest
//! pin what those rest on: a known answer for the hash, a revocation the
//! ledger refuses (held until restart, and not after), revoking only what is
//! live, and a ledger the table cannot read keeping the server shut.
//!
//! A *restore* here is what every start does (M14): the ledger reopened and
//! the table rebuilt from it alone. Nothing else holds a pass record (M2), so
//! a store restored from an older snapshot (P25) cannot bring one back.

use super::*;
use crate::ledger::{Opened, PASS_HASH_FN, Record, Sink, open_copies};
use std::fs;
use std::io;
use std::path::PathBuf;

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dir(tag: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("dd-passes-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("data")).unwrap();
    fs::create_dir_all(d.join("second")).unwrap();
    Dir(d)
}

impl Dir {
    /// Opens the ledger (both copies on one device, which `open_copies`
    /// allows for tests) and rebuilds the table from it, as a start does.
    fn start(&self) -> (Opened, PassTable) {
        let opened =
            open_copies(&self.0.join("data/ledger"), &self.0.join("second/ledger")).unwrap();
        let table = PassTable::replay(&opened.entries).unwrap();
        (opened, table)
    }
}

/// A pass as the porter would show it, by number.
fn pass(n: u32) -> String {
    format!("ddpass1_{n:052}")
}

fn pass_record(n: u32, expires: u64) -> Record {
    Record::Pass {
        account: format!("acct-{n}"),
        hash_fn: PASS_HASH_FN.into(),
        hash: pass_hash(&pass(n)),
        terms: "1".into(),
        expires,
    }
}

/// Issues pass `n` at `time`, as `admit` will: appended, then applied.
fn issue(opened: &mut Opened, table: &mut PassTable, n: u32, time: u64, expires: u64) {
    let entry = opened
        .ledger
        .append(time, vec![pass_record(n, expires)])
        .unwrap();
    table.apply(&entry).unwrap();
}

/// A copy whose writes all fail.
struct Failing;

impl Sink for Failing {
    fn append(&mut self, _line: &[u8]) -> io::Result<()> {
        Err(io::Error::other("device gone"))
    }
    fn truncate(&mut self, _len: u64) -> io::Result<()> {
        Ok(())
    }
}

// --- The hash ---------------------------------------------------------------

#[test]
fn a_pass_is_hashed_whole_with_sha_256_in_lowercase_hex() {
    // Computed outside this code: `printf 'ddpass1_example' | shasum -a 256`.
    // The porter hashes the same way (M14), in its own crate; this pins it.
    assert_eq!(
        pass_hash("ddpass1_example"),
        "2d368b680825dd172da0a8800536bbed9281241d89dfd11e33d33913859e63ef"
    );
}

// --- Live, and the three refusals -------------------------------------------

#[test]
fn a_live_pass_is_found_with_its_record() {
    let d = dir("live");
    let (mut opened, mut table) = d.start();
    issue(&mut opened, &mut table, 1, 100, 1_000);
    assert_eq!(
        table.lookup(&pass(1), 500),
        Lookup::Live(LivePass {
            account: "acct-1".into(),
            terms: "1".into(),
            issued: 100,
            expires: 1_000,
        })
    );
}

#[test]
fn an_unknown_pass_is_refused() {
    let d = dir("unknown");
    let (mut opened, mut table) = d.start();
    issue(&mut opened, &mut table, 1, 100, 1_000);
    for presented in [
        pass(2),
        String::new(),
        "ddpass1_".into(),
        pass_hash(&pass(1)),
    ] {
        assert_eq!(
            table.lookup(&presented, 500),
            Lookup::Refused(Refusal::Unknown),
            "{presented}"
        );
    }
}

#[test]
fn an_expired_pass_is_refused() {
    // Live up to the second before its expiry, by the server's clock (P22).
    let d = dir("expired");
    let (mut opened, mut table) = d.start();
    issue(&mut opened, &mut table, 1, 100, 1_000);
    assert!(matches!(table.lookup(&pass(1), 999), Lookup::Live(_)));
    for now in [1_000, 1_001, u64::MAX] {
        assert_eq!(
            table.lookup(&pass(1), now),
            Lookup::Refused(Refusal::Expired),
            "{now}"
        );
    }
}

#[test]
fn a_revoked_pass_is_refused() {
    let d = dir("revoked");
    let (mut opened, mut table) = d.start();
    issue(&mut opened, &mut table, 1, 100, 1_000);
    issue(&mut opened, &mut table, 2, 100, 1_000);
    assert_eq!(
        table.revoke(&mut opened.ledger, 200, &pass_hash(&pass(1))),
        Ok(Revoked::Recorded)
    );
    assert_eq!(
        table.lookup(&pass(1), 300),
        Lookup::Refused(Refusal::Revoked)
    );
    // Revoked stays revoked after it would have expired too.
    assert_eq!(
        table.lookup(&pass(1), 5_000),
        Lookup::Refused(Refusal::Revoked)
    );
    // Only that pass.
    assert!(matches!(table.lookup(&pass(2), 300), Lookup::Live(_)));
}

// --- A revocation survives a restore ----------------------------------------

#[test]
fn a_revocation_survives_a_restore() {
    let d = dir("restore");
    {
        let (mut opened, mut table) = d.start();
        issue(&mut opened, &mut table, 1, 100, 1_000);
        issue(&mut opened, &mut table, 2, 100, 1_000);
        table
            .revoke(&mut opened.ledger, 200, &pass_hash(&pass(1)))
            .unwrap();
    }
    let (_opened, table) = d.start();
    assert_eq!(
        table.lookup(&pass(1), 300),
        Lookup::Refused(Refusal::Revoked)
    );
    assert!(matches!(table.lookup(&pass(2), 300), Lookup::Live(_)));
}

#[test]
fn a_revocation_is_honoured_wherever_it_falls_in_the_ledger() {
    // Order does not matter at replay: a hash once revoked is refused even if
    // a pass record with it comes later (which this server never writes).
    let d = dir("order");
    {
        let (mut opened, _) = d.start();
        let hash = pass_hash(&pass(1));
        opened
            .ledger
            .append(
                90,
                vec![Record::Revocation {
                    hash_fn: PASS_HASH_FN.into(),
                    hash,
                }],
            )
            .unwrap();
        opened
            .ledger
            .append(100, vec![pass_record(1, 1_000)])
            .unwrap();
    }
    let (_opened, table) = d.start();
    assert_eq!(
        table.lookup(&pass(1), 300),
        Lookup::Refused(Refusal::Revoked)
    );
}

// --- Revoking ---------------------------------------------------------------

#[test]
fn only_a_live_pass_is_revoked_and_nothing_else_is_written() {
    // `revoke-pass` "Revokes it if live. Replies the same either way" (M11):
    // an unknown, expired or already revoked hash writes nothing, so a
    // stranger cannot fill the permanent ledger with revocations.
    let d = dir("not-live");
    let (mut opened, mut table) = d.start();
    issue(&mut opened, &mut table, 1, 100, 1_000);
    issue(&mut opened, &mut table, 2, 100, 150);
    table
        .revoke(&mut opened.ledger, 200, &pass_hash(&pass(1)))
        .unwrap();
    let before = opened.ledger.len();
    for hash in [
        pass_hash(&pass(1)), // already revoked
        pass_hash(&pass(2)), // expired at 150
        pass_hash(&pass(3)), // unknown
        "not a hash".into(),
    ] {
        assert_eq!(
            table.revoke(&mut opened.ledger, 200, &hash),
            Ok(Revoked::NotLive),
            "{hash}"
        );
    }
    assert_eq!(opened.ledger.len(), before);
}

#[test]
fn a_revocation_the_ledger_refuses_is_honoured_until_restart() {
    // The choice this step makes (see the module documentation): the ledger
    // refuses, the caller is told so, and the pass is refused in memory for
    // the life of the process. It is not a permanent record, so after a
    // restart the pass is live again and the revocation must be repeated.
    let d = dir("held");
    {
        let (mut opened, mut table) = d.start();
        issue(&mut opened, &mut table, 1, 100, 1_000);
        opened.ledger.set_sink(1, Box::new(Failing));
        let err = table
            .revoke(&mut opened.ledger, 200, &pass_hash(&pass(1)))
            .unwrap_err();
        assert!(err.0.contains("refused"), "{err}");
        assert!(err.0.contains("until the server restarts"), "{err}");
        assert!(!err.0.contains(&pass_hash(&pass(1))), "{err}");
        assert_eq!(
            table.lookup(&pass(1), 300),
            Lookup::Refused(Refusal::Revoked)
        );
        assert_eq!(table.unrecorded(), 1);
        // Asked again while the ledger refuses: still held, still an error.
        assert!(
            table
                .revoke(&mut opened.ledger, 201, &pass_hash(&pass(1)))
                .is_err()
        );
        assert_eq!(table.unrecorded(), 1);
    }
    let (_opened, table) = d.start();
    assert!(matches!(table.lookup(&pass(1), 300), Lookup::Live(_)));
    assert_eq!(table.unrecorded(), 0);
}

#[test]
fn a_held_revocation_is_recorded_when_repeated_after_restart() {
    let d = dir("held-repeat");
    {
        let (mut opened, mut table) = d.start();
        issue(&mut opened, &mut table, 1, 100, 1_000);
        opened.ledger.set_sink(1, Box::new(Failing));
        table
            .revoke(&mut opened.ledger, 200, &pass_hash(&pass(1)))
            .unwrap_err();
    }
    {
        let (mut opened, mut table) = d.start();
        assert_eq!(
            table.revoke(&mut opened.ledger, 300, &pass_hash(&pass(1))),
            Ok(Revoked::Recorded)
        );
    }
    let (_opened, table) = d.start();
    assert_eq!(
        table.lookup(&pass(1), 400),
        Lookup::Refused(Refusal::Revoked)
    );
}

// --- A ledger the table cannot read keeps the server shut -------------------

fn replay_err(tag: &str, records: Vec<Vec<Record>>) -> LedgerError {
    let d = dir(tag);
    let mut opened = d.start().0;
    for (i, r) in records.into_iter().enumerate() {
        opened.ledger.append(i as u64, r).unwrap();
    }
    drop(opened);
    let opened = open_copies(&d.0.join("data/ledger"), &d.0.join("second/ledger")).unwrap();
    PassTable::replay(&opened.entries).expect_err("replay must refuse")
}

#[test]
fn an_unknown_hash_function_keeps_the_server_shut() {
    for record in [
        Record::Pass {
            account: "acct-1".into(),
            hash_fn: "md5".into(),
            hash: pass_hash(&pass(1)),
            terms: "1".into(),
            expires: 1_000,
        },
        Record::Revocation {
            hash_fn: "md5".into(),
            hash: pass_hash(&pass(1)),
        },
    ]
    .into_iter()
    .enumerate()
    {
        let (i, record) = record;
        let err = replay_err(&format!("hash-fn-{i}"), vec![vec![record]]);
        assert!(err.0.contains("entry 0"), "{err}");
        assert!(err.0.contains("hash function"), "{err}");
        assert!(!err.0.contains("md5"), "{err}");
    }
}

#[test]
fn a_malformed_hash_keeps_the_server_shut() {
    let upper = pass_hash(&pass(1)).to_uppercase();
    for (i, hash) in ["did:plc:secret".to_string(), upper, String::new()]
        .into_iter()
        .enumerate()
    {
        let err = replay_err(
            &format!("malformed-{i}"),
            vec![vec![Record::Revocation {
                hash_fn: PASS_HASH_FN.into(),
                hash,
            }]],
        );
        assert!(err.0.contains("entry 0"), "{err}");
        assert!(!err.0.contains("did:plc"), "{err}");
    }
}

#[test]
fn two_passes_with_one_hash_keep_the_server_shut() {
    // The table could not say whose pass it is.
    let err = replay_err(
        "duplicate",
        vec![
            vec![pass_record(1, 1_000)],
            vec![Record::Pass {
                account: "acct-2".into(),
                hash_fn: PASS_HASH_FN.into(),
                hash: pass_hash(&pass(1)),
                terms: "1".into(),
                expires: 2_000,
            }],
        ],
    );
    assert!(err.0.contains("entry 1"), "{err}");
    assert!(!err.0.contains(&pass_hash(&pass(1))), "{err}");
    assert!(!err.0.contains("acct-"), "{err}");
}

#[test]
fn bindings_and_acceptances_are_not_the_table_s() {
    let d = dir("others");
    {
        let (mut opened, _) = d.start();
        opened
            .ledger
            .append(
                100,
                vec![
                    Record::Binding {
                        account: "acct-1".into(),
                        did: "did:plc:test1".into(),
                    },
                    Record::Acceptance {
                        account: "acct-1".into(),
                        terms: "1".into(),
                    },
                    pass_record(1, 1_000),
                ],
            )
            .unwrap();
    }
    let (_opened, table) = d.start();
    assert!(matches!(table.lookup(&pass(1), 300), Lookup::Live(_)));
}
