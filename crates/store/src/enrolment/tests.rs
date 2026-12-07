//! Enrolment's tests: the store's side of RFD 0019 M17 step 3's list. Each
//! operation; a refused ledger write gives no pass; no answer holds a DID or
//! a hash. The allowlist, the socket and the setting are the interface's,
//! and are tested in `downdelving`.

use super::*;
use crate::ledger::{Opened, Record, Sink, open_copies};
use crate::passes::pass_hash;
use std::fs;
use std::io;
use std::path::PathBuf;

const DAY: u64 = 86_400;
const DID_A: &str = "did:plc:abcdefghijklmnopqrstuvwx";
const DID_B: &str = "did:plc:zyxwvutsrqponmlkjihgfedc";

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dir(tag: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("dd-enrol-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("data")).unwrap();
    fs::create_dir_all(d.join("second")).unwrap();
    Dir(d)
}

impl Dir {
    fn opened(&self) -> Opened {
        open_copies(&self.0.join("data/ledger"), &self.0.join("second/ledger")).unwrap()
    }

    /// Opens the ledger and replays it, as a start does.
    fn start(&self) -> Enrolment {
        let opened = self.opened();
        Enrolment::start(opened.ledger, &opened.entries).unwrap()
    }

    /// The data directory's copy, read as it stands, without the lock an
    /// open ledger holds.
    fn entries(&self) -> Vec<crate::ledger::Entry> {
        fs::read_to_string(self.0.join("data/ledger"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

fn pass(n: u32) -> String {
    format!("ddpass1_{n:052}")
}

fn hash(n: u32) -> String {
    pass_hash(&pass(n))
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

/// `text` holds none of the DIDs and none of the hashes of passes 0 to 9.
fn holds_no_did_or_hash(text: &str) {
    for did in [DID_A, DID_B] {
        assert!(!text.contains(did), "{text}");
    }
    for n in 0..10 {
        assert!(!text.contains(&hash(n)), "{text}");
        assert!(!text.contains(&pass(n)), "{text}");
    }
}

// --- Forms ------------------------------------------------------------------

#[test]
fn a_tag_is_eight_base32_characters_of_a_second_hash() {
    // Computed outside this code, with Python's hashlib and base64:
    // b32encode(sha256(b"ddtag1:" + hex)).lower()[:8], where hex is the
    // SHA-256 of "ddpass1_example". Not a prefix of the pass's hash, so a
    // listing holds no part of one (M3, M11).
    let hex = pass_hash("ddpass1_example");
    assert_eq!(pass_tag(&hex), "f5p5oy2h");
    assert!(!hex.contains(&pass_tag(&hex)));
}

#[test]
fn account_identifiers_are_random_and_say_nothing_of_their_holder() {
    let a = new_account().unwrap();
    let b = new_account().unwrap();
    assert_ne!(a, b);
    for id in [&a, &b] {
        let rest = id.strip_prefix("acct-").expect("prefix");
        assert_eq!(rest.len(), 32, "{id}");
        assert!(rest.bytes().all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7')));
    }
}

#[test]
fn only_a_did_plc_and_a_well_formed_hash_are_taken() {
    let d = dir("forms");
    let mut e = d.start();
    for did in [
        "did:web:example.com",
        "alice.bsky.social",
        "did:plc:ABCDEFGHIJKLMNOPQRSTUVWX",
        "did:plc:abcdefghijklmnopqrstuvw",
        "did:plc:abcdefghijklmnopqrstuvwxy",
        "did:plc:abcdefghijklmnopqrstuvw1",
        "",
    ] {
        assert!(
            matches!(
                e.admit(100, did, Some("1"), "1", &hash(1)),
                Err(AdmitError::Invalid(_))
            ),
            "{did}"
        );
    }
    for h in [
        String::new(),
        hash(1).to_uppercase(),
        hash(1)[..63].to_string(),
        pass(1),
    ] {
        assert!(
            matches!(
                e.admit(100, DID_A, Some("1"), "1", &h),
                Err(AdmitError::Invalid(_))
            ),
            "{h}"
        );
    }
    assert!(d.entries().is_empty());
}

// --- admit --------------------------------------------------------------------

#[test]
fn a_first_enrolment_writes_one_entry_and_the_server_sets_the_expiry() {
    let d = dir("first");
    let mut e = d.start();
    let admitted = e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap();
    assert_eq!(admitted.expires, 1_000 + 30 * DAY);
    assert_eq!(admitted.terms, "1");
    assert!(admitted.account.starts_with("acct-"));

    let entries = d.entries();
    assert_eq!(entries.len(), 1, "one entry");
    assert_eq!(entries[0].time, 1_000);
    assert_eq!(
        entries[0].records,
        vec![
            Record::Binding {
                account: admitted.account.clone(),
                did: DID_A.into()
            },
            Record::Acceptance {
                account: admitted.account.clone(),
                terms: "1".into()
            },
            Record::Pass {
                account: admitted.account.clone(),
                hash_fn: "sha-256".into(),
                hash: hash(1),
                terms: "1".into(),
                expires: 1_000 + 30 * DAY,
            },
        ]
    );
    // The pass is live in the table at once.
    assert!(matches!(
        e.lookup(&pass(1), 2_000),
        crate::passes::Lookup::Live(_)
    ));
}

#[test]
fn a_first_enrolment_needs_an_acceptance() {
    let d = dir("no-accept");
    let mut e = d.start();
    assert!(matches!(
        e.admit(1_000, DID_A, None, "1", &hash(1)),
        Err(AdmitError::Terms)
    ));
    assert!(d.entries().is_empty());
}

#[test]
fn only_the_version_in_force_is_accepted() {
    let d = dir("in-force");
    let mut e = d.start();
    for v in ["2", "0", "", "1 "] {
        assert!(
            matches!(
                e.admit(1_000, DID_A, Some(v), "1", &hash(1)),
                Err(AdmitError::Terms)
            ),
            "{v:?}"
        );
    }
    assert!(d.entries().is_empty());
}

#[test]
fn a_returning_did_keeps_its_account() {
    let d = dir("return");
    let mut e = d.start();
    let first = e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap();
    let second = e.admit(2_000, DID_A, Some("1"), "1", &hash(2)).unwrap();
    assert_eq!(first.account, second.account);
    let other = e.admit(2_000, DID_B, Some("1"), "1", &hash(3)).unwrap();
    assert_ne!(other.account, first.account);
    // No second binding for A: an acceptance and a pass.
    let records = &d.entries()[1].records;
    assert_eq!(records.len(), 2);
    assert!(matches!(records[0], Record::Acceptance { .. }));
    assert!(matches!(records[1], Record::Pass { .. }));
}

#[test]
fn renewal_without_accepting_carries_the_version_already_accepted() {
    // RFD 0008 I10 step 4: the old version is renewed, and nothing is
    // accepted. Here "1" was accepted and "2" is in force.
    let d = dir("renew");
    let mut e = d.start();
    let first = e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap();
    let renewed = e.admit(2_000, DID_A, None, "2", &hash(2)).unwrap();
    assert_eq!(renewed.account, first.account);
    assert_eq!(renewed.terms, "1");
    let records = &d.entries()[1].records;
    assert_eq!(records.len(), 1);
    assert!(matches!(&records[0], Record::Pass { terms, .. } if terms == "1"));
}

#[test]
fn bindings_and_acceptances_survive_a_restart() {
    let d = dir("restart");
    let account = {
        let mut e = d.start();
        e.admit(1_000, DID_A, Some("1"), "1", &hash(1))
            .unwrap()
            .account
    };
    let mut e = d.start();
    let renewed = e.admit(2_000, DID_A, None, "1", &hash(2)).unwrap();
    assert_eq!(renewed.account, account);
    assert_eq!(renewed.terms, "1");
}

#[test]
fn a_refused_ledger_write_gives_no_pass() {
    // M4, M17 step 3: the ledger refuses, so admit fails, and nothing of the
    // enrolment exists: no pass in the table, no binding, no record.
    let d = dir("refused");
    {
        let mut opened = d.opened();
        opened.ledger.set_sink(1, Box::new(Failing));
        let mut e = Enrolment::start(opened.ledger, &opened.entries).unwrap();
        let err = e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap_err();
        assert!(matches!(err, AdmitError::Ledger(_)));
        holds_no_did_or_hash(&format!("{err:?} {err}"));
        assert_eq!(
            e.lookup(&pass(1), 1_500),
            crate::passes::Lookup::Refused(crate::passes::Refusal::Unknown)
        );
        assert!(e.passes(DID_A, 1_500).is_empty());
        // And every later write is refused until restart.
        assert!(matches!(
            e.admit(1_100, DID_A, Some("1"), "1", &hash(2)),
            Err(AdmitError::Ledger(_))
        ));
    }
    assert!(d.entries().is_empty());
    // After a restart the DID enrols afresh, as a first enrolment.
    let mut e = d.start();
    assert!(matches!(
        e.admit(2_000, DID_A, None, "1", &hash(3)),
        Err(AdmitError::Terms)
    ));
    e.admit(2_000, DID_A, Some("1"), "1", &hash(3)).unwrap();
}

#[test]
fn a_hash_already_known_is_refused_and_writes_nothing() {
    let d = dir("dup");
    let mut e = d.start();
    e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap();
    assert!(matches!(
        e.admit(1_100, DID_B, Some("1"), "1", &hash(1)),
        Err(AdmitError::Invalid(_))
    ));
    e.revoke_pass(1_200, &hash(1)).unwrap();
    assert!(matches!(
        e.admit(1_300, DID_A, Some("1"), "1", &hash(1)),
        Err(AdmitError::Invalid(_))
    ));
    // One enrolment and one revocation, and nothing for B.
    assert_eq!(d.entries().len(), 2);
    assert!(e.passes(DID_B, 1_400).is_empty());
}

// --- passes -------------------------------------------------------------------

#[test]
fn passes_lists_the_account_s_live_passes_by_tag() {
    let d = dir("list");
    let mut e = d.start();
    e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap();
    e.admit(2_000, DID_A, None, "1", &hash(2)).unwrap();
    e.admit(3_000, DID_A, None, "1", &hash(3)).unwrap();
    e.admit(3_000, DID_B, Some("1"), "1", &hash(4)).unwrap();
    e.revoke_pass(3_500, &hash(2)).unwrap();

    let listed = e.passes(DID_A, 4_000);
    assert_eq!(
        listed,
        vec![
            ListedPass {
                tag: pass_tag(&hash(1)),
                issued: 1_000,
                expires: 1_000 + 30 * DAY,
                terms: "1".into(),
            },
            ListedPass {
                tag: pass_tag(&hash(3)),
                issued: 3_000,
                expires: 3_000 + 30 * DAY,
                terms: "1".into(),
            },
        ]
    );
    holds_no_did_or_hash(&format!("{listed:?}"));
    // Expired ones are not listed.
    let later = e.passes(DID_A, 1_000 + 30 * DAY);
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].tag, pass_tag(&hash(3)));
    // A DID with no account has none.
    assert!(
        e.passes("did:plc:aaaaaaaaaaaaaaaaaaaaaaaa", 4_000)
            .is_empty()
    );
}

// --- revoke -------------------------------------------------------------------

#[test]
fn revoke_takes_the_passes_named_and_no_others() {
    let d = dir("revoke");
    let mut e = d.start();
    e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap();
    e.admit(1_000, DID_A, None, "1", &hash(2)).unwrap();
    e.admit(1_000, DID_A, None, "1", &hash(3)).unwrap();
    e.admit(1_000, DID_B, Some("1"), "1", &hash(4)).unwrap();

    // B's tag, named by A, takes nothing of B's.
    let named = Which::Tags(vec![
        pass_tag(&hash(1)),
        pass_tag(&hash(4)),
        "zzzzzzzz".into(),
    ]);
    assert_eq!(e.revoke(2_000, DID_A, &named), Ok(1));
    assert_eq!(e.passes(DID_A, 2_100).len(), 2);
    assert_eq!(e.passes(DID_B, 2_100).len(), 1);
    // Repeated, it changes nothing.
    assert_eq!(e.revoke(2_000, DID_A, &named), Ok(0));

    assert_eq!(e.revoke(2_200, DID_A, &Which::All), Ok(2));
    assert!(e.passes(DID_A, 2_300).is_empty());
    assert_eq!(e.passes(DID_B, 2_300).len(), 1);
    // A DID with no account revokes nothing.
    assert_eq!(
        e.revoke(2_400, "did:plc:aaaaaaaaaaaaaaaaaaaaaaaa", &Which::All),
        Ok(0)
    );

    // Recorded: after a restart they stay revoked.
    drop(e);
    let e = d.start();
    assert!(e.passes(DID_A, 2_500).is_empty());
    assert_eq!(e.passes(DID_B, 2_500).len(), 1);
}

#[test]
fn a_revoke_the_ledger_refuses_is_held_and_said() {
    let d = dir("revoke-held");
    let mut e = d.start();
    e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap();
    e.admit(1_000, DID_A, None, "1", &hash(2)).unwrap();
    e.ledger.set_sink(1, Box::new(Failing));
    let err = e.revoke(2_000, DID_A, &Which::All).unwrap_err();
    holds_no_did_or_hash(&format!("{err:?} {err}"));
    assert!(err.to_string().contains("repeat"), "{err}");
    // Both are refused in memory until restart, the second too, though the
    // ledger was already refusing when it came to it.
    assert!(e.passes(DID_A, 2_100).is_empty());
}

// --- revoke-pass ----------------------------------------------------------------

#[test]
fn revoke_pass_answers_alike_for_live_unknown_and_revoked() {
    let d = dir("revoke-pass");
    let mut e = d.start();
    e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap();
    assert_eq!(e.revoke_pass(2_000, &hash(1)), Ok(()));
    assert_eq!(e.revoke_pass(2_000, &hash(1)), Ok(()));
    assert_eq!(e.revoke_pass(2_000, &hash(9)), Ok(()));
    assert!(e.passes(DID_A, 2_100).is_empty());
    // One enrolment and one revocation: an unknown or repeated hash writes
    // nothing.
    assert_eq!(d.entries().len(), 2);
}

#[test]
fn revoke_pass_on_a_refusing_ledger_answers_by_the_ledger_not_the_hash() {
    // Once the ledger refuses, every revoke-pass says so, whether its hash
    // is live, unknown or revoked: the answer tells the presenter to come
    // back after a restart, and nothing about the pass.
    let d = dir("revoke-pass-held");
    let mut e = d.start();
    e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap();
    e.admit(1_000, DID_A, None, "1", &hash(2)).unwrap();
    e.revoke_pass(1_500, &hash(2)).unwrap();
    e.ledger.set_sink(1, Box::new(Failing));
    let live = e.revoke_pass(2_000, &hash(1)).unwrap_err();
    let unknown = e.revoke_pass(2_000, &hash(9)).unwrap_err();
    let revoked = e.revoke_pass(2_000, &hash(2)).unwrap_err();
    assert_eq!(unknown.to_string(), revoked.to_string());
    for err in [&live, &unknown, &revoked] {
        holds_no_did_or_hash(&format!("{err:?} {err}"));
    }
    // The live one is refused in memory until restart.
    assert!(e.passes(DID_A, 2_100).is_empty());
}

// --- replay -------------------------------------------------------------------

#[test]
fn one_did_bound_twice_keeps_the_server_shut() {
    // G6: one DID, one account. This server never writes two bindings for
    // one DID, or two DIDs for one account; a ledger that holds either is
    // not one it can read with certainty.
    for (second_account, second_did) in [("acct-2", DID_A), ("acct-1", DID_B)] {
        let d = dir("twice");
        {
            let mut opened = d.opened();
            opened
                .ledger
                .append(
                    1,
                    vec![Record::Binding {
                        account: "acct-1".into(),
                        did: DID_A.into(),
                    }],
                )
                .unwrap();
            opened
                .ledger
                .append(
                    2,
                    vec![Record::Binding {
                        account: second_account.into(),
                        did: second_did.into(),
                    }],
                )
                .unwrap();
        }
        let opened = d.opened();
        let err = Enrolment::start(opened.ledger, &opened.entries)
            .err()
            .expect("shut");
        assert!(err.0.contains("stays shut"), "{err}");
        holds_no_did_or_hash(&err.0);
        assert!(!err.0.contains("acct-"), "{err}");
    }
}

#[test]
fn debug_never_shows_a_did_or_hash() {
    let d = dir("debug");
    let mut e = d.start();
    e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap();
    holds_no_did_or_hash(&format!("{e:?}"));
}
