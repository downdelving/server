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
    let d = std::env::temp_dir().join(format!(
        "dd-passes-{tag}-{}",
        downdelving_scratch::process_tag()
    ));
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
fn an_unknown_or_already_revoked_hash_writes_nothing() {
    // `revoke-pass` "Replies the same either way" (M11): a hash that names
    // no pass, or one already revoked, writes nothing, so a stranger cannot
    // fill the permanent ledger with revocations.
    let d = dir("unchanged");
    let (mut opened, mut table) = d.start();
    issue(&mut opened, &mut table, 1, 100, 1_000);
    table
        .revoke(&mut opened.ledger, 200, &pass_hash(&pass(1)))
        .unwrap();
    let before = opened.ledger.len();
    for hash in [
        pass_hash(&pass(1)), // already revoked
        pass_hash(&pass(3)), // unknown
        "not a hash".into(),
    ] {
        assert_eq!(
            table.revoke(&mut opened.ledger, 200, &hash),
            Ok(Revoked::Unchanged),
            "{hash}"
        );
    }
    assert_eq!(opened.ledger.len(), before);
}

#[test]
fn an_expired_pass_is_still_revoked() {
    // A clock running fast makes a found pass look expired; once the clock
    // is put right it would be live again, unrevoked (P22, G4).
    let d = dir("expired-revoked");
    {
        let (mut opened, mut table) = d.start();
        issue(&mut opened, &mut table, 1, 100, 1_000);
        assert_eq!(
            table.revoke(&mut opened.ledger, 5_000, &pass_hash(&pass(1))),
            Ok(Revoked::Recorded)
        );
    }
    let (_opened, table) = d.start();
    // The clock put back: still refused, as revoked.
    assert_eq!(
        table.lookup(&pass(1), 300),
        Lookup::Refused(Refusal::Revoked)
    );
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
        assert!(err.0.contains("the pass is live again"), "{err}");
        assert!(!err.0.contains("may take effect"), "{err}");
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

/// A copy that takes the line, fails its sync and cannot be cut back: the
/// ledger's residual.
struct WritesThenCannotCut(std::fs::File);

impl Sink for WritesThenCannotCut {
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.0.write_all(line)?;
        Err(io::Error::other("sync failed"))
    }
    fn truncate(&mut self, _len: u64) -> io::Result<()> {
        Err(io::Error::other("device gone"))
    }
}

#[test]
fn a_refused_revocation_left_in_a_copy_says_it_may_take_effect() {
    // The ledger's residual: the second copy keeps the refused revocation,
    // and the next start replays it. The error must not promise the pass is
    // live again, and repeating it after the restart writes nothing more.
    let d = dir("held-left");
    {
        let (mut opened, mut table) = d.start();
        issue(&mut opened, &mut table, 1, 100, 1_000);
        let second = std::fs::OpenOptions::new()
            .append(true)
            .open(d.0.join("second/ledger"))
            .unwrap();
        opened
            .ledger
            .set_sink(1, Box::new(WritesThenCannotCut(second)));
        let err = table
            .revoke(&mut opened.ledger, 200, &pass_hash(&pass(1)))
            .unwrap_err();
        assert!(err.0.contains("may take effect"), "{err}");
        assert!(!err.0.contains("the pass is live again"), "{err}");
        assert!(err.0.contains("repeat the revocation"), "{err}");
        assert!(!err.0.contains(&pass_hash(&pass(1))), "{err}");
        // Repeated before the restart, it is refused again, and still must
        // not promise the pass is live again: the left entry is still there
        // (server issue #15).
        let again = table
            .revoke(&mut opened.ledger, 250, &pass_hash(&pass(1)))
            .unwrap_err();
        assert!(again.0.contains("may take effect"), "{again}");
        assert!(!again.0.contains("the pass is live again"), "{again}");
        assert!(again.0.contains("repeat the revocation"), "{again}");
    }
    let (mut opened, mut table) = d.start();
    assert_eq!(
        table.lookup(&pass(1), 300),
        Lookup::Refused(Refusal::Revoked)
    );
    assert_eq!(
        table.revoke(&mut opened.ledger, 300, &pass_hash(&pass(1))),
        Ok(Revoked::Unchanged)
    );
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
    match PassTable::replay(&opened.entries) {
        Ok(_) => panic!("replay must refuse"),
        Err(e) => e,
    }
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

#[test]
fn an_entry_the_table_refuses_changes_nothing() {
    // A good pass and an unreadable revocation in one entry: neither is
    // taken in.
    let d = dir("atomic");
    let (mut opened, mut table) = d.start();
    let entry = opened
        .ledger
        .append(
            100,
            vec![
                pass_record(1, 1_000),
                Record::Revocation {
                    hash_fn: "md5".into(),
                    hash: pass_hash(&pass(2)),
                },
            ],
        )
        .unwrap();
    assert!(table.apply(&entry).is_err());
    assert_eq!(
        table.lookup(&pass(1), 300),
        Lookup::Refused(Refusal::Unknown)
    );
}

#[test]
fn records_that_can_only_refuse_are_accepted_at_replay() {
    // See the module's documentation for why these do not shut the server:
    // a revocation of an unknown hash, a repeated revocation, and a pass
    // that expires before it was issued.
    let d = dir("accepted");
    let revocation = |n: u32| Record::Revocation {
        hash_fn: PASS_HASH_FN.into(),
        hash: pass_hash(&pass(n)),
    };
    {
        let (mut opened, _) = d.start();
        opened.ledger.append(100, vec![revocation(9)]).unwrap();
        opened
            .ledger
            .append(100, vec![pass_record(1, 1_000)])
            .unwrap();
        opened.ledger.append(200, vec![revocation(1)]).unwrap();
        opened.ledger.append(201, vec![revocation(1)]).unwrap();
        opened
            .ledger
            .append(300, vec![pass_record(2, 250)])
            .unwrap();
    }
    let (_opened, table) = d.start();
    assert_eq!(
        table.lookup(&pass(9), 300),
        Lookup::Refused(Refusal::Revoked)
    );
    assert_eq!(
        table.lookup(&pass(1), 300),
        Lookup::Refused(Refusal::Revoked)
    );
    for now in [0, 250, 300] {
        assert_eq!(
            table.lookup(&pass(2), now),
            Lookup::Refused(Refusal::Expired),
            "{now}"
        );
    }
}

// --- Logs -------------------------------------------------------------------

#[test]
fn debug_never_shows_a_hash_or_account() {
    let d = dir("debug");
    let (mut opened, mut table) = d.start();
    issue(&mut opened, &mut table, 1, 100, 1_000);
    issue(&mut opened, &mut table, 2, 100, 1_000);
    table
        .revoke(&mut opened.ledger, 200, &pass_hash(&pass(2)))
        .unwrap();
    let shown = format!("{table:?}");
    assert_eq!(shown, "PassTable { passes: 2, revoked: 1, unrecorded: 0 }");
}

/// RFD 0008 G4 ("tells its account either way"; RFD 0012 W12): the account
/// of an issued pass is found whatever its state, and of no other.
#[test]
fn the_account_of_an_issued_pass_is_found_live_expired_or_revoked() {
    let d = dir("account-of");
    let (mut opened, mut table) = d.start();
    issue(&mut opened, &mut table, 1, 100, 1_000);
    issue(&mut opened, &mut table, 2, 100, 200);
    issue(&mut opened, &mut table, 3, 100, 1_000);
    table
        .revoke(&mut opened.ledger, 150, &pass_hash(&pass(3)))
        .unwrap();
    for n in 1..=3 {
        assert_eq!(
            table.account_of(&pass_hash(&pass(n))),
            Some(format!("acct-{n}").as_str())
        );
    }
    assert_eq!(table.account_of(&pass_hash(&pass(4))), None);
}
