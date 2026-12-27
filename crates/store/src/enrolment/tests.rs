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
/// The clock most tests replay at: after every entry they write, so that
/// replay's clock checks pass and the test is about something else.
const CLOCK: u64 = u64::MAX;
const DID_A: &str = "did:plc:abcdefghijklmnopqrstuvwx";
const DID_B: &str = "did:plc:zyxwvutsrqponmlkjihgfedc";

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dir(tag: &str) -> Dir {
    let d = std::env::temp_dir().join(format!(
        "dd-enrol-{tag}-{}",
        downdelving_scratch::process_tag()
    ));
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
        Enrolment::start(opened.ledger, &opened.entries, CLOCK).unwrap()
    }

    /// As [`Dir::start`], with the server's clock at `now`.
    fn start_at(&self, now: u64) -> Enrolment {
        let opened = self.opened();
        Enrolment::start(opened.ledger, &opened.entries, now).unwrap()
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
        let mut e = Enrolment::start(opened.ledger, &opened.entries, CLOCK).unwrap();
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
        Err(AdmitError::Known)
    ));
    e.revoke_pass(1_200, &hash(1)).unwrap();
    assert!(matches!(
        e.admit(1_300, DID_A, Some("1"), "1", &hash(1)),
        Err(AdmitError::Known)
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
        let err = Enrolment::start(opened.ledger, &opened.entries, CLOCK).expect_err("shut");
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

// --- RFD 0023: the marker and project accounts ---------------------------------

const INSTANCE: &str = "inst-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ACCT_A: &str = "acct-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const ACCT_B: &str = "acct-cccccccccccccccccccccccccccccccc";
const ACCT_C: &str = "acct-dddddddddddddddddddddddddddddddd";
const ACCT_D: &str = "acct-gggggggggggggggggggggggggggggggg";

fn genesis() -> Record {
    Record::Genesis {
        instance: INSTANCE.into(),
        test_instance: crate::ledger::TEST_INSTANCE_MARK.into(),
    }
}

fn account(id: &str, label: &str) -> Record {
    Record::Account {
        account: id.into(),
        label: label.into(),
        anchor: crate::ledger::ANCHOR_LOCAL.into(),
        for_: crate::ledger::FOR_PROJECT_SESSIONS.into(),
        terms: "1".into(),
    }
}

fn a_binding(id: &str) -> Record {
    Record::Binding {
        account: id.into(),
        did: "did:plc:qqqqqqqqqqqqqqqqqqqqqqqq".into(),
    }
}

impl Dir {
    /// Writes `entries` as they stand, through the ledger, which checks no
    /// values: a ledger forged by hand, with a correct chain.
    fn forge(&self, entries: Vec<Vec<Record>>) {
        let mut opened = self.opened();
        for (i, records) in entries.into_iter().enumerate() {
            opened.ledger.append(100 + i as u64, records).unwrap();
        }
    }

    /// Opens and replays the ledger, as a start does.
    fn replay(&self) -> Result<Enrolment, LedgerError> {
        let opened = self.opened();
        Enrolment::start(opened.ledger, &opened.entries, CLOCK)
    }

    /// Replays a forged ledger, which must keep the server shut, and checks
    /// that the error holds no identifier from it.
    fn shut(&self, entries: Vec<Vec<Record>>) -> String {
        self.forge(entries);
        let err = self.replay().expect_err("the server must stay shut").0;
        assert!(err.contains("stays shut"), "{err}");
        for value in [INSTANCE, ACCT_A, ACCT_B, ACCT_C, ACCT_D, "did:plc:"] {
            assert!(!err.contains(value), "{err}");
        }
        err
    }
}

#[test]
fn instance_identifiers_are_random() {
    let a = new_instance().unwrap();
    let b = new_instance().unwrap();
    assert_ne!(a, b);
    for id in [&a, &b] {
        assert!(is_instance_id(id), "{id}");
        let rest = id.strip_prefix("inst-").expect("prefix");
        assert_eq!(rest.len(), 32, "{id}");
    }
    for bad in [
        "",
        "inst-",
        "inst-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "inst-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "inst-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "acct-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "inst-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1",
    ] {
        assert!(!is_instance_id(bad), "{bad}");
    }
}

#[test]
fn labels_are_short_lowercase_names() {
    for good in ["a", "b", "z9", "walker"] {
        assert!(is_label(good), "{good}");
    }
    for bad in ["", "A", "9a", "a b", "a-b", "a_b", "abcdefghijklmnopq", "а"] {
        assert!(!is_label(bad), "{bad}");
    }
}

#[test]
fn a_new_ledger_is_marked_and_its_accounts_created() {
    let d = dir("mark");
    let (instance, created) = {
        let mut e = d.start();
        assert_eq!(e.instance(), None);
        let instance = e.mark(1_000).unwrap();
        assert!(is_instance_id(&instance), "{instance}");
        assert_eq!(e.instance(), Some(instance.as_str()));
        let created = e.create_project_accounts(1_001, &["a", "b"], "1").unwrap();
        assert_eq!(created.len(), 2);
        (instance, created)
    };
    // Entry 0 is the genesis alone; entry 1 creates both accounts.
    let entries = d.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[0].records,
        vec![Record::Genesis {
            instance: instance.clone(),
            test_instance: "project-sessions".into(),
        }]
    );
    assert_eq!(
        entries[1].records,
        vec![
            Record::Account {
                account: created[0].clone(),
                label: "a".into(),
                anchor: "local".into(),
                for_: "project-sessions".into(),
                terms: "1".into(),
            },
            Record::Account {
                account: created[1].clone(),
                label: "b".into(),
                anchor: "local".into(),
                for_: "project-sessions".into(),
                terms: "1".into(),
            },
        ]
    );
    // A restart replays both, in ledger order.
    let e = d.start();
    assert_eq!(e.instance(), Some(instance.as_str()));
    let accounts: Vec<(&str, &str, &str)> = e
        .project_accounts()
        .iter()
        .map(|a| (a.account.as_str(), a.label.as_str(), a.terms.as_str()))
        .collect();
    assert_eq!(
        accounts,
        [
            (created[0].as_str(), "a", "1"),
            (created[1].as_str(), "b", "1")
        ]
    );
}

#[test]
fn accounts_already_created_are_not_created_again() {
    let d = dir("create-again");
    let mut e = d.start();
    e.mark(1_000).unwrap();
    let a = e.create_project_accounts(1_001, &["a"], "1").unwrap();
    assert_eq!(a.len(), 1);
    // "a" exists: only "b" is created.
    let b = e.create_project_accounts(1_002, &["a", "b"], "1").unwrap();
    assert_eq!(b.len(), 1);
    assert_ne!(a, b);
    // Both exist: nothing is written.
    assert!(
        e.create_project_accounts(1_003, &["b", "a"], "1")
            .unwrap()
            .is_empty()
    );
    assert_eq!(d.entries().len(), 3);
}

#[test]
fn mark_is_refused_on_a_ledger_with_entries() {
    // On an unmarked ledger with entries.
    let d = dir("mark-full");
    d.forge(vec![vec![Record::Revocation {
        hash_fn: "sha-256".into(),
        hash: hash(1),
    }]]);
    let mut e = d.start();
    assert!(e.mark(1_000).is_err());
    assert_eq!(e.instance(), None);
    assert_eq!(d.entries().len(), 1);
    // And on one already marked.
    let d = dir("mark-twice");
    let mut e = d.start();
    let first = e.mark(1_000).unwrap();
    assert!(e.mark(1_001).is_err());
    assert_eq!(e.instance(), Some(first.as_str()));
    assert_eq!(d.entries().len(), 1);
}

#[test]
fn creating_more_than_two_accounts_is_refused_and_writes_nothing() {
    assert_eq!(MAX_PROJECT_ACCOUNTS, 2);
    let d = dir("three");
    let mut e = d.start();
    e.mark(1_000).unwrap();
    let err = e
        .create_project_accounts(1_001, &["a", "b", "c"], "1")
        .unwrap_err();
    assert!(err.0.contains("two"), "{err}");
    assert!(e.project_accounts().is_empty());
    assert_eq!(d.entries().len(), 1);
    // Nor two now and a third later.
    e.create_project_accounts(1_002, &["a", "b"], "1").unwrap();
    assert!(
        e.create_project_accounts(1_003, &["a", "b", "c"], "1")
            .is_err()
    );
    assert_eq!(e.project_accounts().len(), 2);
    assert_eq!(d.entries().len(), 2);
}

#[test]
fn creating_accounts_is_refused_when_malformed() {
    // Bad labels, a label twice, and no terms.
    let d = dir("create-bad");
    let mut e = d.start();
    e.mark(1_000).unwrap();
    for (labels, terms) in [
        (&["A"][..], "1"),
        (&[""][..], "1"),
        (&["a", "a"][..], "1"),
        (&["a"][..], ""),
    ] {
        assert!(
            e.create_project_accounts(1_001, labels, terms).is_err(),
            "{labels:?} {terms:?}"
        );
    }
    // Another terms version than the accounts' takes a new instance
    // (RFD 0023, its I9 reading).
    e.create_project_accounts(1_002, &["a"], "1").unwrap();
    assert!(e.create_project_accounts(1_003, &["a", "b"], "2").is_err());
    assert_eq!(d.entries().len(), 2);
}

#[test]
fn admit_on_a_marked_ledger_is_refused_and_writes_nothing() {
    // J2, J5: no DID is ever bound in a test instance's ledger.
    let d = dir("admit-marked");
    let mut e = d.start();
    e.mark(1_000).unwrap();
    let err = e.admit(1_001, DID_A, Some("1"), "1", &hash(1)).unwrap_err();
    assert!(
        matches!(err, AdmitError::Invalid("a test instance")),
        "{err}"
    );
    holds_no_did_or_hash(&format!("{err:?} {err}"));
    assert_eq!(d.entries().len(), 1);
    assert!(e.passes(DID_A, 1_002).is_empty());
}

// Replay: where each record may stand. Every case keeps the server shut.

#[test]
fn a_genesis_anywhere_but_alone_in_entry_0_keeps_the_server_shut() {
    let revocation = || Record::Revocation {
        hash_fn: "sha-256".into(),
        hash: hash(1),
    };
    for (tag, entries) in [
        // At entry 1.
        ("g-at-1", vec![vec![revocation()], vec![genesis()]]),
        // At record 1 of entry 0.
        ("g-at-0-1", vec![vec![revocation(), genesis()]]),
        // Not alone in entry 0.
        ("g-not-alone", vec![vec![genesis(), account(ACCT_A, "a")]]),
        // Twice: in one entry, and in two.
        ("g-twice-0", vec![vec![genesis(), genesis()]]),
        ("g-twice-1", vec![vec![genesis()], vec![genesis()]]),
    ] {
        dir(tag).shut(entries);
    }
}

#[test]
fn a_genesis_without_the_mark_or_its_form_keeps_the_server_shut() {
    for (tag, instance, mark) in [
        ("g-mark", INSTANCE, "project-session"),
        ("g-mark-empty", INSTANCE, ""),
        ("g-id", "inst-1", "project-sessions"),
        ("g-id-empty", "", "project-sessions"),
    ] {
        dir(tag).shut(vec![vec![Record::Genesis {
            instance: instance.into(),
            test_instance: mark.into(),
        }]]);
    }
}

#[test]
fn an_account_in_an_unmarked_ledger_replays_beside_another_s_binding() {
    // RFD 0022 S6, J1 narrowed: a served world may hold project accounts
    // (0025 K6), beside the DID bindings of other accounts.
    let d = dir("acct-unmarked");
    d.forge(vec![
        vec![a_binding(ACCT_C)],
        vec![account(ACCT_A, "a")],
        vec![account(ACCT_B, "b")],
    ]);
    let e = d.replay().unwrap();
    assert_eq!(e.instance(), None);
    let labels: Vec<&str> = e
        .project_accounts()
        .iter()
        .map(|p| p.label.as_str())
        .collect();
    assert_eq!(labels, ["a", "b"]);
    assert_eq!(
        e.project_account_of(ACCT_A).map(|p| p.label.as_str()),
        Some("a")
    );
    assert_eq!(
        e.project_account_of(ACCT_B).map(|p| p.label.as_str()),
        Some("b")
    );
    assert!(e.project_account_of(ACCT_C).is_none());
    assert!(e.project_account_of("acct-").is_none());
}

#[test]
fn a_third_account_keeps_the_server_shut() {
    dir("acct-third").shut(vec![
        vec![genesis()],
        vec![account(ACCT_A, "a"), account(ACCT_B, "b")],
        vec![account(ACCT_C, "c")],
    ]);
    dir("acct-third-one").shut(vec![
        vec![genesis()],
        vec![
            account(ACCT_A, "a"),
            account(ACCT_B, "b"),
            account(ACCT_C, "c"),
        ],
    ]);
}

#[test]
fn an_account_with_another_anchor_or_purpose_keeps_the_server_shut() {
    let with = |anchor: &str, for_: &str| Record::Account {
        account: ACCT_A.into(),
        label: "a".into(),
        anchor: anchor.into(),
        for_: for_.into(),
        terms: "1".into(),
    };
    for (tag, record) in [
        ("acct-anchor", with("atproto", "project-sessions")),
        ("acct-anchor-empty", with("", "project-sessions")),
        ("acct-for", with("local", "owner")),
        ("acct-for-case", with("local", "Project-Sessions")),
    ] {
        dir(tag).shut(vec![vec![genesis()], vec![record]]);
    }
}

#[test]
fn an_account_repeated_or_malformed_keeps_the_server_shut() {
    for (tag, records) in [
        // One account created twice, in one entry or two.
        (
            "acct-twice",
            vec![vec![account(ACCT_A, "a"), account(ACCT_A, "b")]],
        ),
        (
            "acct-twice-2",
            vec![vec![account(ACCT_A, "a")], vec![account(ACCT_A, "b")]],
        ),
        // One label for two accounts.
        (
            "acct-label-twice",
            vec![vec![account(ACCT_A, "a"), account(ACCT_B, "a")]],
        ),
        // An identifier or a label not in its form.
        ("acct-id", vec![vec![account("acct-1", "a")]]),
        ("acct-label", vec![vec![account(ACCT_A, "A")]]),
        // No terms.
        (
            "acct-terms",
            vec![vec![Record::Account {
                account: ACCT_A.into(),
                label: "a".into(),
                anchor: "local".into(),
                for_: "project-sessions".into(),
                terms: String::new(),
            }]],
        ),
    ] {
        let mut entries = vec![vec![genesis()]];
        entries.extend(records);
        dir(tag).shut(entries);
    }
}

#[test]
fn a_binding_in_a_marked_ledger_keeps_the_server_shut() {
    // J2, J5, J6: before the accounts, after them, in their entry, and for
    // one of their identifiers.
    for (tag, entries) in [
        (
            "bind-before",
            vec![
                vec![genesis()],
                vec![a_binding(ACCT_C)],
                vec![account(ACCT_A, "a")],
            ],
        ),
        (
            "bind-after",
            vec![
                vec![genesis()],
                vec![account(ACCT_A, "a")],
                vec![a_binding(ACCT_C)],
            ],
        ),
        (
            "bind-same-entry",
            vec![
                vec![genesis()],
                vec![account(ACCT_A, "a"), a_binding(ACCT_C)],
            ],
        ),
        (
            "bind-project-account",
            vec![
                vec![genesis()],
                vec![account(ACCT_A, "a")],
                vec![a_binding(ACCT_A)],
            ],
        ),
    ] {
        dir(tag).shut(entries);
    }
}

#[test]
fn a_pass_for_anyone_but_a_project_account_keeps_a_marked_ledger_shut() {
    let pass_for = |account: &str| Record::Pass {
        account: account.into(),
        hash_fn: "sha-256".into(),
        hash: hash(1),
        terms: "1".into(),
        expires: 5_000,
    };
    dir("pass-stranger").shut(vec![
        vec![genesis()],
        vec![account(ACCT_A, "a")],
        vec![pass_for(ACCT_B)],
    ]);
    // Nor before its account is created.
    dir("pass-early").shut(vec![
        vec![genesis()],
        vec![pass_for(ACCT_A)],
        vec![account(ACCT_A, "a")],
    ]);
    // A project account's own pass replays.
    let d = dir("pass-own");
    d.forge(vec![
        vec![genesis()],
        vec![account(ACCT_A, "a")],
        vec![pass_for(ACCT_A)],
    ]);
    let e = d.replay().unwrap();
    assert!(matches!(
        e.lookup(&pass(1), 200),
        crate::passes::Lookup::Live(_)
    ));
}

#[test]
fn a_project_account_s_debug_shows_its_identifier_and_label_only() {
    let a = ProjectAccount {
        account: ACCT_A.into(),
        label: "a".into(),
        terms: "1".into(),
    };
    let shown = format!("{a:?}");
    assert!(shown.contains(ACCT_A), "{shown}");
    let d = dir("debug-marked");
    let mut e = d.start();
    let instance = e.mark(1_000).unwrap();
    e.create_project_accounts(1_001, &["a", "b"], "1").unwrap();
    let shown = format!("{e:?}");
    assert!(!shown.contains(&instance), "{shown}");
    assert!(!shown.contains("acct-"), "{shown}");
}

// --- RFD 0023: declared passes settled at start ----------------------------------

const NOW: u64 = 100_000;
const LIFE: u64 = 24 * 60 * 60;

/// A marked ledger with accounts `a` and `b`, made at 1_000; its instance
/// identifier and the two account identifiers.
fn marked(d: &Dir) -> (String, String, String) {
    let mut e = d.start();
    let instance = e.mark(1_000).unwrap();
    let ids = e.create_project_accounts(1_001, &["a", "b"], "1").unwrap();
    (instance, ids[0].clone(), ids[1].clone())
}

fn declare(label: &str, n: u32, genesis: &str, not_after: u64) -> DeclaredPass {
    DeclaredPass {
        label: label.into(),
        hash: hash(n),
        genesis: Some(genesis.into()),
        issued: None,
        not_after,
    }
}

/// The ledger's bytes in both copies, to show a refusal changed nothing.
fn bytes(d: &Dir) -> (Vec<u8>, Vec<u8>) {
    (
        fs::read(d.0.join("data/ledger")).unwrap(),
        fs::read(d.0.join("second/ledger")).unwrap(),
    )
}

fn live_account(e: &Enrolment, n: u32, now: u64) -> Option<String> {
    match e.lookup(&pass(n), now) {
        crate::passes::Lookup::Live(p) => Some(p.account),
        crate::passes::Lookup::Refused(_) => None,
    }
}

#[test]
fn the_project_pass_lifetime_is_a_day() {
    assert_eq!(PROJECT_PASS_LIFETIME, 24 * 60 * 60);
}

#[test]
fn a_declared_pass_is_issued_once_with_the_account_s_terms() {
    let d = dir("settle-issue");
    let (g, a, b) = marked(&d);
    let mut e = d.start();
    let settled = e
        .settle_project_passes(
            NOW,
            &[
                declare("a", 1, &g, NOW + LIFE),
                declare("b", 2, &g, NOW + 11 * 3_600),
            ],
            LIFE,
        )
        .unwrap();
    assert_eq!(settled.issued, vec![a.clone(), b.clone()]);
    assert_eq!(settled.revoked, 0);
    let entries = d.entries();
    assert_eq!(entries.len(), 4, "one entry per account");
    assert_eq!(entries[2].time, NOW);
    assert_eq!(
        entries[2].records,
        vec![Record::Pass {
            account: a.clone(),
            hash_fn: "sha-256".into(),
            hash: hash(1),
            terms: "1".into(),
            expires: NOW + LIFE,
        }]
    );
    assert_eq!(
        entries[3].records,
        vec![Record::Pass {
            account: b.clone(),
            hash_fn: "sha-256".into(),
            hash: hash(2),
            terms: "1".into(),
            expires: NOW + 11 * 3_600,
        }]
    );
    assert_eq!(live_account(&e, 1, NOW + 1), Some(a.clone()));
    assert_eq!(live_account(&e, 2, NOW + 1), Some(b));
    // Ten hours later, the same declarations write nothing.
    drop(e);
    let mut e = d.start();
    let later = NOW + 10 * 3_600;
    let settled = e
        .settle_project_passes(
            later,
            &[
                declare("a", 1, &g, NOW + LIFE),
                declare("b", 2, &g, NOW + 11 * 3_600),
            ],
            LIFE,
        )
        .unwrap();
    assert_eq!(settled, Settled::default());
    assert_eq!(d.entries().len(), 4);
    assert_eq!(live_account(&e, 1, later), Some(a));
}

#[test]
fn the_expiry_is_capped_by_the_server_s_clock() {
    // U3 step 2, ruling 5: on a test instance, refused more than a day
    // ahead, with no skew (RFD 0023 U3.2's "more than 24 hours off"; the
    // controller's ruling after #60 merged), refused at or before now, and
    // capped at the earlier of `not_after` and a day on.
    for (not_after, expires) in [
        (NOW + LIFE, Some(NOW + LIFE)),
        (NOW + LIFE - 1, Some(NOW + LIFE - 1)),
        (NOW + 3_600, Some(NOW + 3_600)),
        (NOW + 1, Some(NOW + 1)),
        (NOW + LIFE + 1, None),
        (NOW + LIFE + 120, None),
        (NOW + LIFE + SKEW, None),
        (u64::MAX, None),
        (NOW, None),
        (NOW - 1, None),
        (0, None),
    ] {
        let d = dir("settle-cap");
        let (g, a, _) = marked(&d);
        let mut e = d.start();
        let before = bytes(&d);
        let got = e.settle_project_passes(NOW, &[declare("a", 1, &g, not_after)], LIFE);
        match expires {
            Some(expires) => {
                got.unwrap();
                assert_eq!(
                    d.entries()[2].records[0],
                    Record::Pass {
                        account: a,
                        hash_fn: "sha-256".into(),
                        hash: hash(1),
                        terms: "1".into(),
                        expires,
                    },
                    "{not_after}"
                );
            }
            None => {
                let err = got.expect_err("refused");
                let want = if not_after > NOW {
                    ProjectPassError::TooLong {
                        label: "a".into(),
                        lifetime: LIFE,
                        from: CappedFrom::Now,
                    }
                } else {
                    ProjectPassError::Expired { label: "a".into() }
                };
                assert_eq!(err, want, "{not_after}");
                assert_eq!(bytes(&d), before);
            }
        }
    }
}

#[test]
fn the_cap_holds_at_the_end_of_the_clock() {
    // `now + LIFETIME` saturates instead of wrapping.
    let d = dir("settle-max");
    let (g, _, _) = marked(&d);
    let mut e = d.start();
    e.settle_project_passes(u64::MAX - 10, &[declare("a", 1, &g, u64::MAX)], LIFE)
        .unwrap();
    assert!(matches!(
        &d.entries()[2].records[0],
        Record::Pass { expires, .. } if *expires == u64::MAX
    ));
}

#[test]
fn each_refusal_writes_nothing_even_for_good_declarations() {
    // Every declaration is checked before anything is written: a good one
    // for `a` beside a bad one for `b` is not issued either.
    let d = dir("settle-refusals");
    let (g, _, _) = marked(&d);
    // A pass of `a`'s, to be revoked, and so refused when declared again.
    {
        let mut e = d.start();
        e.settle_project_passes(NOW, &[declare("a", 7, &g, NOW + 60)], LIFE)
            .unwrap();
        e.revoke_pass(NOW + 1, &hash(7)).unwrap();
    }
    let good = declare("a", 1, &g, NOW + 3_600);
    let other_instance = "inst-zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
    let cases: Vec<(Vec<DeclaredPass>, ProjectPassError)> = vec![
        (
            vec![good.clone(), declare("b", 7, &g, NOW + 60)],
            ProjectPassError::Revoked { label: "b".into() },
        ),
        (
            vec![good.clone(), declare("b", 2, other_instance, NOW + 60)],
            ProjectPassError::ForeignGenesis { label: "b".into() },
        ),
        (
            vec![good.clone(), declare("b", 2, &g, NOW)],
            ProjectPassError::Expired { label: "b".into() },
        ),
        (
            vec![good.clone(), declare("b", 2, &g, NOW + 2 + LIFE + 1)],
            ProjectPassError::TooLong {
                label: "b".into(),
                lifetime: LIFE,
                from: CappedFrom::Now,
            },
        ),
        (
            vec![good.clone(), declare("c", 2, &g, NOW + 60)],
            ProjectPassError::NotAProjectAccount { label: "c".into() },
        ),
        (
            vec![good.clone(), declare("a", 2, &g, NOW + 60)],
            ProjectPassError::Repeated,
        ),
        (
            vec![good.clone(), declare("b", 1, &g, NOW + 60)],
            ProjectPassError::Repeated,
        ),
        (
            vec![
                good.clone(),
                DeclaredPass {
                    hash: hash(2).to_uppercase(),
                    ..declare("b", 2, &g, NOW + 60)
                },
            ],
            ProjectPassError::Invalid { label: "b".into() },
        ),
    ];
    for (declared, want) in cases {
        let before = bytes(&d);
        let mut e = d.start();
        let err = e
            .settle_project_passes(NOW + 2, &declared, LIFE)
            .unwrap_err();
        assert_eq!(err, want);
        assert_eq!(bytes(&d), before, "{want:?}");
        assert_eq!(live_account(&e, 1, NOW + 3), None);
        let shown = format!("{err} {err:?}");
        for n in 0..10 {
            assert!(!shown.contains(&hash(n)), "{shown}");
            assert!(!shown.contains(&hash(n).to_uppercase()), "{shown}");
        }
        assert!(!shown.contains(&g), "{shown}");
    }
}

#[test]
fn another_account_s_hash_is_refused() {
    let d = dir("settle-known");
    let (g, _, _) = marked(&d);
    let mut e = d.start();
    e.settle_project_passes(NOW, &[declare("a", 1, &g, NOW + 60)], LIFE)
        .unwrap();
    // `a` drops it, and `b` declares it.
    let before = bytes(&d);
    let err = e
        .settle_project_passes(NOW + 1, &[declare("b", 1, &g, NOW + 60)], LIFE)
        .unwrap_err();
    assert_eq!(err, ProjectPassError::Known { label: "b".into() });
    assert_eq!(bytes(&d), before);
}

#[test]
fn a_label_not_in_its_form_is_not_echoed() {
    // A label is shown only in its form: a hash pasted into the label's
    // place, or a look-alike, does not reach an error.
    let d = dir("settle-label");
    let (g, _, _) = marked(&d);
    let mut e = d.start();
    for label in [hash(3), "а".to_string(), "Walker".to_string()] {
        let err = e
            .settle_project_passes(
                NOW,
                &[DeclaredPass {
                    label: label.clone(),
                    ..declare("a", 1, &g, NOW + 60)
                }],
                LIFE,
            )
            .unwrap_err();
        assert!(
            matches!(err, ProjectPassError::NotAProjectAccount { .. }),
            "{err:?}"
        );
        let shown = format!("{err} {err:?}");
        assert!(!shown.contains(&label), "{shown}");
        assert!(shown.contains("not in its form"), "{shown}");
    }
    assert_eq!(d.entries().len(), 2);
}

#[test]
fn settling_an_unmarked_ledger_with_no_accounts_writes_nothing() {
    let d = dir("settle-unmarked");
    let mut e = d.start();
    assert_eq!(
        e.settle_project_passes(NOW, &[], LIFE),
        Ok(Settled::default())
    );
    assert!(d.entries().is_empty());
}

#[test]
fn rotation_issues_the_new_pass_and_revokes_the_old_in_one_entry() {
    let d = dir("settle-rotate");
    let (g, a, _) = marked(&d);
    let mut e = d.start();
    e.settle_project_passes(NOW, &[declare("a", 1, &g, NOW + 3_600)], LIFE)
        .unwrap();
    drop(e);
    let mut e = d.start();
    let settled = e
        .settle_project_passes(NOW + 60, &[declare("a", 2, &g, NOW + 7_200)], LIFE)
        .unwrap();
    assert_eq!(settled.issued, vec![a.clone()]);
    assert_eq!(settled.revoked, 1);
    let entries = d.entries();
    assert_eq!(entries.len(), 4);
    assert_eq!(
        entries[3].records,
        vec![
            Record::Pass {
                account: a.clone(),
                hash_fn: "sha-256".into(),
                hash: hash(2),
                terms: "1".into(),
                expires: NOW + 7_200,
            },
            Record::Revocation {
                hash_fn: "sha-256".into(),
                hash: hash(1),
            },
        ]
    );
    assert_eq!(live_account(&e, 1, NOW + 61), None);
    assert_eq!(live_account(&e, 2, NOW + 61), Some(a.clone()));
    // And after a restart.
    drop(e);
    let e = d.start();
    assert_eq!(live_account(&e, 1, NOW + 61), None);
    assert_eq!(live_account(&e, 2, NOW + 61), Some(a));
}

#[test]
fn a_removed_declaration_revokes_the_live_pass() {
    // U4 and ruling 10: removing the account's declaration revokes its
    // pass at the next start. The other account's stays.
    let d = dir("settle-remove");
    let (g, _, b) = marked(&d);
    let mut e = d.start();
    e.settle_project_passes(
        NOW,
        &[
            declare("a", 1, &g, NOW + 3_600),
            declare("b", 2, &g, NOW + 3_600),
        ],
        LIFE,
    )
    .unwrap();
    drop(e);
    let mut e = d.start();
    let settled = e
        .settle_project_passes(NOW + 60, &[declare("b", 2, &g, NOW + 3_600)], LIFE)
        .unwrap();
    assert_eq!(settled.issued, Vec::<String>::new());
    assert_eq!(settled.revoked, 1);
    assert_eq!(
        d.entries()[4].records,
        vec![Record::Revocation {
            hash_fn: "sha-256".into(),
            hash: hash(1),
        }]
    );
    assert_eq!(live_account(&e, 1, NOW + 61), None);
    assert_eq!(live_account(&e, 2, NOW + 61), Some(b));
    // Nothing more to revoke the next time.
    drop(e);
    let mut e = d.start();
    assert_eq!(
        e.settle_project_passes(NOW + 120, &[declare("b", 2, &g, NOW + 3_600)], LIFE)
            .unwrap(),
        Settled::default()
    );
    assert_eq!(d.entries().len(), 5);
}

#[test]
fn a_pass_revoked_at_the_door_keeps_the_next_start_shut_until_replaced() {
    // W12 revokes a pass found in the clear; the declaration then names a
    // revoked hash, and the start is refused until it is rotated or removed.
    let d = dir("settle-w12");
    let (g, a, _) = marked(&d);
    let mut e = d.start();
    e.settle_project_passes(NOW, &[declare("a", 1, &g, NOW + 3_600)], LIFE)
        .unwrap();
    e.revoke_pass(NOW + 10, &hash(1)).unwrap();
    drop(e);
    let before = bytes(&d);
    let mut e = d.start();
    assert_eq!(
        e.settle_project_passes(NOW + 60, &[declare("a", 1, &g, NOW + 3_600)], LIFE),
        Err(ProjectPassError::Revoked { label: "a".into() })
    );
    assert_eq!(bytes(&d), before);
    // Removed: the start goes on, with nothing to revoke.
    assert_eq!(
        e.settle_project_passes(NOW + 60, &[], LIFE).unwrap(),
        Settled::default()
    );
    // Rotated: the new pass is issued.
    let settled = e
        .settle_project_passes(NOW + 60, &[declare("a", 2, &g, NOW + 3_600)], LIFE)
        .unwrap();
    assert_eq!(settled.issued, vec![a.clone()]);
    assert_eq!(settled.revoked, 0);
    assert_eq!(live_account(&e, 2, NOW + 61), Some(a));
}

#[test]
fn a_revocation_held_in_memory_refuses_its_hash_too() {
    let d = dir("settle-held");
    let (g, _, _) = marked(&d);
    let mut e = d.start();
    e.settle_project_passes(NOW, &[declare("a", 1, &g, NOW + 3_600)], LIFE)
        .unwrap();
    e.ledger.set_sink(1, Box::new(Failing));
    assert!(e.revoke_pass(NOW + 10, &hash(1)).is_err());
    assert_eq!(
        e.settle_project_passes(NOW + 20, &[declare("a", 1, &g, NOW + 3_600)], LIFE),
        Err(ProjectPassError::Revoked { label: "a".into() })
    );
}

#[test]
fn a_pass_already_expired_in_the_ledger_is_refused() {
    // Its `not_after` was moved later after issue; the record's expiry
    // stands, and the start says the pass is dead instead of serving it.
    let d = dir("settle-dead");
    let (g, _, _) = marked(&d);
    let mut e = d.start();
    e.settle_project_passes(NOW, &[declare("a", 1, &g, NOW + 60)], LIFE)
        .unwrap();
    assert_eq!(
        e.settle_project_passes(NOW + 60, &[declare("a", 1, &g, NOW + 3_600)], LIFE),
        Err(ProjectPassError::Expired { label: "a".into() })
    );
}

#[test]
fn an_account_never_holds_two_live_passes() {
    // U3.3, across issue, rotation, a restart and a repeat.
    let d = dir("settle-one");
    let (g, a, b) = marked(&d);
    let mut e = d.start();
    let mut now = NOW;
    for n in [1, 2, 2, 3, 4] {
        if n == 3 {
            drop(e);
            e = d.start();
        }
        e.settle_project_passes(
            now,
            &[
                declare("a", n, &g, now + 3_600),
                declare("b", n + 10, &g, now + 3_600),
            ],
            LIFE,
        )
        .unwrap();
        for account in [&a, &b] {
            let live = (0..20)
                .filter(|&k| live_account(&e, k, now).as_ref() == Some(account))
                .count();
            assert_eq!(live, 1, "{n}");
        }
        now += 60;
    }
}

#[test]
fn a_ledger_refusing_part_way_says_so() {
    let d = dir("settle-part");
    let (g, _, _) = marked(&d);
    let mut e = d.start();
    e.settle_project_passes(NOW, &[declare("b", 2, &g, NOW + 3_600)], LIFE)
        .unwrap();
    // `a`'s entry is written; then the ledger refuses `b`'s revocation.
    struct OneMore(Option<fs::File>);
    impl Sink for OneMore {
        fn append(&mut self, line: &[u8]) -> io::Result<()> {
            match self.0.take() {
                Some(mut f) => Sink::append(&mut f, line),
                None => Err(io::Error::other("device gone")),
            }
        }
        fn truncate(&mut self, _len: u64) -> io::Result<()> {
            Ok(())
        }
    }
    let second = fs::OpenOptions::new()
        .append(true)
        .open(d.0.join("second/ledger"))
        .unwrap();
    e.ledger.set_sink(1, Box::new(OneMore(Some(second))));
    let err = e
        .settle_project_passes(NOW + 60, &[declare("a", 1, &g, NOW + 3_600)], LIFE)
        .unwrap_err();
    assert!(matches!(err, ProjectPassError::Ledger(_)), "{err:?}");
    let shown = err.to_string();
    assert!(shown.contains("1 of 2"), "{shown}");
    assert!(shown.contains("stays shut"), "{shown}");
    for n in [1, 2] {
        assert!(!shown.contains(&hash(n)), "{shown}");
    }
    // `b`'s revocation is held in memory meanwhile.
    assert_eq!(live_account(&e, 2, NOW + 61), None);
}

#[test]
fn declared_passes_and_their_errors_show_no_hash() {
    let p = declare("a", 1, INSTANCE, NOW + 60);
    let shown = format!("{p:?}");
    assert!(shown.contains("\"a\""), "{shown}");
    assert!(!shown.contains(&hash(1)), "{shown}");
    assert!(!shown.contains(INSTANCE), "{shown}");
    let settled = Settled {
        issued: vec![ACCT_A.into()],
        revoked: 1,
        revoked_from: vec![ACCT_A.into()],
    };
    holds_no_did_or_hash(&format!("{settled:?}"));
}

// --- RFD 0023, after B1's review: replay, the cap, a lowered not_after ---------

fn a_pass(account: &str, n: u32, terms: &str, expires: u64) -> Record {
    Record::Pass {
        account: account.into(),
        hash_fn: "sha-256".into(),
        hash: hash(n),
        terms: terms.into(),
        expires,
    }
}

#[test]
fn a_forged_pass_beyond_the_day_keeps_a_marked_ledger_shut() {
    // B1 review point 3: the 24 h cap is fixed in reviewed code, so replay
    // holds a marked ledger's pass records to it. `forge` writes entry k at
    // time 100 + k, so the pass entry below is written at 102.
    let d = dir("replay-cap");
    let err = d.shut(vec![
        vec![genesis()],
        vec![account(ACCT_A, "a")],
        vec![a_pass(ACCT_A, 1, "1", 102 + LIFE + 1)],
    ]);
    assert!(err.contains("a day"), "{err}");
    // At the cap it replays.
    let d = dir("replay-cap-ok");
    d.forge(vec![
        vec![genesis()],
        vec![account(ACCT_A, "a")],
        vec![a_pass(ACCT_A, 1, "1", 102 + LIFE)],
    ]);
    assert!(d.replay().is_ok());
    // An ordinary ledger's passes are not held to it: 30 days stand there.
    let d = dir("replay-cap-unmarked");
    d.forge(vec![
        vec![a_binding(ACCT_A)],
        vec![a_pass(ACCT_A, 1, "1", 101 + PASS_LIFETIME)],
    ]);
    assert!(d.replay().is_ok());
}

#[test]
fn a_forged_pass_with_other_terms_keeps_a_marked_ledger_shut() {
    let d = dir("replay-terms");
    let err = d.shut(vec![
        vec![genesis()],
        vec![account(ACCT_A, "a")],
        vec![a_pass(ACCT_A, 1, "2", 102 + 60)],
    ]);
    assert!(err.contains("terms"), "{err}");
}

#[test]
fn an_acceptance_keeps_a_marked_ledger_shut() {
    // This code never writes one there: `admit` is refused on a marked
    // ledger, and a project account's terms are in its creation record.
    let d = dir("replay-acceptance");
    let err = d.shut(vec![
        vec![genesis()],
        vec![account(ACCT_A, "a")],
        vec![Record::Acceptance {
            account: ACCT_A.into(),
            terms: "1".into(),
        }],
    ]);
    assert!(err.contains("acceptance"), "{err}");
}

#[test]
fn the_expiry_is_the_earlier_of_not_after_and_a_day_on() {
    // B1 review point 4: the second, independent cap, tested on its own,
    // where the refusal of a `not_after` more than a day ahead cannot hide
    // it.
    assert_eq!(project_pass_expiry(NOW, NOW + 60, LIFE), NOW + 60);
    assert_eq!(project_pass_expiry(NOW, NOW + LIFE, LIFE), NOW + LIFE);
    assert_eq!(project_pass_expiry(NOW, NOW + LIFE + 1, LIFE), NOW + LIFE);
    assert_eq!(project_pass_expiry(NOW, u64::MAX, LIFE), NOW + LIFE);
    assert_eq!(project_pass_expiry(u64::MAX - 1, u64::MAX, LIFE), u64::MAX);
}

#[test]
fn a_lowered_not_after_is_refused_by_name() {
    // B1 review point 5: an issued pass's expiry is set at first sight and
    // stands. A declaration lowered below it is refused, naming the way to
    // end the pass sooner, rather than ignored. Raising it changes nothing.
    let d = dir("settle-lowered");
    let (g, _, _) = marked(&d);
    let mut e = d.start();
    e.settle_project_passes(NOW, &[declare("a", 1, &g, NOW + LIFE)], LIFE)
        .unwrap();
    drop(e);
    let before = bytes(&d);
    let mut e = d.start();
    let err = e
        .settle_project_passes(NOW + 60, &[declare("a", 1, &g, NOW + 120)], LIFE)
        .unwrap_err();
    assert_eq!(err, ProjectPassError::Lowered { label: "a".into() });
    let shown = err.to_string();
    assert!(
        shown.contains("rotate") && shown.contains("remove"),
        "{shown}"
    );
    assert!(!shown.contains(&hash(1)), "{shown}");
    assert_eq!(bytes(&d), before);
    // Equal, or raised within the day: nothing is written.
    for not_after in [NOW + LIFE, NOW + 60 + LIFE] {
        assert_eq!(
            e.settle_project_passes(NOW + 60, &[declare("a", 1, &g, not_after)], LIFE)
                .unwrap(),
            Settled::default()
        );
    }
    assert_eq!(bytes(&d), before);
}

#[test]
fn a_clock_stepped_back_after_issue_keeps_the_start_shut() {
    // B1 review point 6: issued at NOW for a day; the clock is then an hour
    // behind, so the same declaration is more than a day ahead of it. The
    // start fails closed, says why, and writes nothing.
    let d = dir("settle-back");
    let (g, _, _) = marked(&d);
    let mut e = d.start();
    e.settle_project_passes(NOW, &[declare("a", 1, &g, NOW + LIFE)], LIFE)
        .unwrap();
    drop(e);
    let before = bytes(&d);
    let mut e = d.start();
    let err = e
        .settle_project_passes(NOW - 3_600, &[declare("a", 1, &g, NOW + LIFE)], LIFE)
        .unwrap_err();
    assert_eq!(
        err,
        ProjectPassError::TooLong {
            label: "a".into(),
            lifetime: LIFE,
            from: CappedFrom::Now,
        }
    );
    assert!(err.to_string().contains("this server's clock"), "{err}");
    assert_eq!(bytes(&d), before);
}

#[test]
fn a_settling_entry_left_behind_is_replayed_and_not_repeated() {
    // B1 review point 7: the ledger's residual for `settle`. The data
    // directory's copy takes the entry, the second copy refuses it, and the
    // cut back of the first fails, so the entry stays in one copy. The next
    // start catches the other copy up, replays the entry, and settling
    // again writes nothing.
    struct KeepsIt(fs::File);
    impl Sink for KeepsIt {
        fn append(&mut self, line: &[u8]) -> io::Result<()> {
            Sink::append(&mut self.0, line)
        }
        fn truncate(&mut self, _len: u64) -> io::Result<()> {
            Err(io::Error::other("device gone"))
        }
    }
    let d = dir("settle-left");
    let (g, a, _) = marked(&d);
    let mut e = d.start();
    let first = fs::OpenOptions::new()
        .append(true)
        .open(d.0.join("data/ledger"))
        .unwrap();
    e.ledger.set_sink(0, Box::new(KeepsIt(first)));
    e.ledger.set_sink(1, Box::new(Failing));
    let err = e
        .settle_project_passes(NOW, &[declare("a", 1, &g, NOW + 3_600)], LIFE)
        .unwrap_err();
    assert!(err.to_string().contains("may be replayed"), "{err}");
    drop(e);
    let opened = d.opened();
    assert!(
        opened.notes.iter().any(|n| n.contains("caught up")),
        "{:?}",
        opened.notes
    );
    let mut e = Enrolment::start(opened.ledger, &opened.entries, CLOCK).unwrap();
    assert_eq!(live_account(&e, 1, NOW + 1), Some(a));
    let len = d.entries().len();
    assert_eq!(
        e.settle_project_passes(NOW + 60, &[declare("a", 1, &g, NOW + 3_600)], LIFE)
            .unwrap(),
        Settled::default()
    );
    assert_eq!(d.entries().len(), len);
}

#[test]
fn passes_for_accounts_still_to_be_created_are_checked_first() {
    // `serve` checks every declaration before it creates an account, so a
    // refused one leaves the ledger as it was.
    let d = dir("check-pending");
    let mut e = d.start();
    let g = e.mark(1_000).unwrap();
    e.create_project_accounts(1_001, &["a"], "1").unwrap();
    e.settle_project_passes(NOW, &[declare("a", 1, &g, NOW + 3_600)], LIFE)
        .unwrap();
    let before = bytes(&d);
    // For `b`, still to be created: a new hash is fine, `a`'s is not.
    e.check_project_passes(NOW + 1, &[declare("b", 2, &g, NOW + 3_600)], &["b"], LIFE)
        .unwrap();
    assert_eq!(
        e.check_project_passes(NOW + 1, &[declare("b", 1, &g, NOW + 3_600)], &["b"], LIFE),
        Err(ProjectPassError::Known { label: "b".into() })
    );
    // Not pending and not created.
    assert_eq!(
        e.check_project_passes(NOW + 1, &[declare("b", 2, &g, NOW + 3_600)], &[], LIFE),
        Err(ProjectPassError::NotAProjectAccount { label: "b".into() })
    );
    // Another genesis, for either.
    for pending in [&["b"][..], &[]] {
        assert_eq!(
            e.check_project_passes(
                NOW + 1,
                &[declare("a", 1, INSTANCE, NOW + 3_600)],
                pending,
                LIFE
            ),
            Err(ProjectPassError::ForeignGenesis { label: "a".into() })
        );
    }
    assert_eq!(bytes(&d), before);
}

#[test]
fn mark_with_takes_only_an_identifier_in_its_form() {
    let d = dir("mark-with");
    let mut e = d.start();
    for bad in ["inst-1", "../x", "acct-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"] {
        assert!(e.mark_with(1_000, bad).is_err());
    }
    assert!(d.entries().is_empty());
    e.mark_with(1_000, INSTANCE).unwrap();
    assert_eq!(e.instance(), Some(INSTANCE));
    assert!(e.mark_with(1_001, INSTANCE).is_err());
}

// --- RFD 0022 S6, 0025 K6: project accounts on a served world's ledger ---------

const CEILING: u64 = 7 * 24 * 60 * 60;

/// An unmarked ledger, as a served world's, with the fake `DID_A` enrolled
/// at 1_000 with pass 9, and project accounts `a` and `b` created at 1_001;
/// the two project account identifiers.
fn served(d: &Dir) -> (String, String) {
    let mut e = d.start();
    e.admit(1_000, DID_A, Some("1"), "1", &hash(9)).unwrap();
    let ids = e.create_project_accounts(1_001, &["a", "b"], "1").unwrap();
    (ids[0].clone(), ids[1].clone())
}

/// A served world's declaration, made at `NOW`: no genesis (Ambiguity
/// 3), and an `issued` time.
fn declare_served(label: &str, n: u32, not_after: u64) -> DeclaredPass {
    declare_served_at(label, n, NOW, not_after)
}

/// As [`declare_served`], made at `issued`.
fn declare_served_at(label: &str, n: u32, issued: u64, not_after: u64) -> DeclaredPass {
    DeclaredPass {
        genesis: None,
        issued: Some(issued),
        ..declare(label, n, INSTANCE, not_after)
    }
}

#[test]
fn the_project_pass_ceiling_is_seven_days() {
    assert_eq!(PROJECT_PASS_CEILING, CEILING);
}

#[test]
fn project_accounts_are_created_on_an_unmarked_ledger_beside_a_did() {
    let d = dir("served-create");
    let (a, b) = served(&d);
    let mut e = d.start();
    assert_eq!(e.instance(), None);
    assert_eq!(
        e.project_account_of(&a).map(|p| p.label.as_str()),
        Some("a")
    );
    assert_eq!(
        e.project_account_of(&b).map(|p| p.label.as_str()),
        Some("b")
    );
    let did_account = e.account(DID_A).unwrap().to_string();
    assert!(e.project_account_of(&did_account).is_none());
    assert_eq!(live_account(&e, 9, 1_002), Some(did_account));
    // Another DID still enrols beside them, and is no project account.
    e.admit(1_002, DID_B, Some("1"), "1", &hash(8)).unwrap();
    let other = e.account(DID_B).unwrap();
    assert!(e.project_account_of(other).is_none());
    // A third project account is made on a served world (RFD 0041); a
    // fourth is refused, and writes nothing.
    e.create_project_accounts(1_003, &["a", "b", "c"], "1")
        .unwrap();
    assert_eq!(e.project_accounts().len(), 3);
    let len = d.entries().len();
    let err = e
        .create_project_accounts(1_004, &["a", "b", "c", "d"], "1")
        .unwrap_err();
    assert!(err.0.contains("three on a served world"), "{err}");
    assert_eq!(d.entries().len(), len);
    assert_eq!(e.project_accounts().len(), 3);
}

#[test]
fn a_fourth_account_keeps_an_unmarked_ledger_shut() {
    // A served world holds three (RFD 0041); a fourth keeps it shut.
    dir("served-fourth").shut(vec![
        vec![account(ACCT_A, "a"), account(ACCT_B, "b")],
        vec![account(ACCT_C, "c")],
        vec![account(ACCT_D, "d")],
    ]);
    dir("served-fourth-one").shut(vec![vec![
        account(ACCT_A, "a"),
        account(ACCT_B, "b"),
        account(ACCT_C, "c"),
        account(ACCT_D, "d"),
    ]]);
}

#[test]
fn an_unmarked_account_is_held_to_the_rest_of_its_form() {
    // As on a marked ledger: anchor, purpose, identifier, label, terms,
    // and no identifier or label created twice.
    let with = |anchor: &str, for_: &str| Record::Account {
        account: ACCT_A.into(),
        label: "a".into(),
        anchor: anchor.into(),
        for_: for_.into(),
        terms: "1".into(),
    };
    for (tag, entries) in [
        (
            "served-anchor",
            vec![vec![with("atproto", "project-sessions")]],
        ),
        ("served-for", vec![vec![with("local", "owner")]]),
        ("served-id", vec![vec![account("acct-1", "a")]]),
        ("served-label", vec![vec![account(ACCT_A, "A")]]),
        (
            "served-twice",
            vec![vec![account(ACCT_A, "a")], vec![account(ACCT_A, "b")]],
        ),
        (
            "served-label-twice",
            vec![vec![account(ACCT_A, "a"), account(ACCT_B, "a")]],
        ),
    ] {
        dir(tag).shut(entries);
    }
}

#[test]
fn a_did_bound_project_account_keeps_the_server_shut_in_any_order() {
    // RFD 0022 Q4 at replay: no account is both bound to a DID and for
    // project sessions, whichever record comes first, in one entry or two.
    for (tag, entries) in [
        (
            "q4-account-first",
            vec![vec![account(ACCT_A, "a")], vec![a_binding(ACCT_A)]],
        ),
        (
            "q4-binding-first",
            vec![vec![a_binding(ACCT_A)], vec![account(ACCT_A, "a")]],
        ),
        (
            "q4-one-entry-account-first",
            vec![vec![account(ACCT_A, "a"), a_binding(ACCT_A)]],
        ),
        (
            "q4-one-entry-binding-first",
            vec![vec![a_binding(ACCT_A), account(ACCT_A, "a")]],
        ),
    ] {
        let err = dir(tag).shut(entries);
        assert!(err.contains("Q4"), "{tag}: {err}");
    }
}

#[test]
fn a_project_pass_beyond_seven_days_keeps_an_unmarked_ledger_shut() {
    // RFD 0025 K6.3 at replay. `forge` writes entry k at 100 + k.
    let err = dir("served-ceiling").shut(vec![
        vec![account(ACCT_A, "a")],
        vec![a_pass(ACCT_A, 1, "1", 101 + CEILING + 1)],
    ]);
    assert!(err.contains("seven days"), "{err}");
    dir("served-ceiling-max").shut(vec![
        vec![account(ACCT_A, "a")],
        vec![a_pass(ACCT_A, 1, "1", u64::MAX)],
    ]);
    // In the account's own entry too.
    dir("served-ceiling-same").shut(vec![vec![
        account(ACCT_A, "a"),
        a_pass(ACCT_A, 1, "1", 100 + CEILING + 1),
    ]]);
    // Seven days exactly replays, and the pass is live.
    let d = dir("served-ceiling-ok");
    d.forge(vec![
        vec![account(ACCT_A, "a")],
        vec![a_pass(ACCT_A, 1, "1", 101 + CEILING)],
    ]);
    let e = d.replay().unwrap();
    assert_eq!(live_account(&e, 1, 101 + CEILING - 1), Some(ACCT_A.into()));
    // A DID account's pass beside it is not held to the ceiling.
    let d = dir("served-ceiling-did");
    d.forge(vec![
        vec![a_binding(ACCT_C)],
        vec![account(ACCT_A, "a")],
        vec![a_pass(ACCT_C, 2, "1", 102 + PASS_LIFETIME)],
    ]);
    assert!(d.replay().is_ok());
}

#[test]
fn a_pass_record_before_its_project_account_keeps_the_server_shut() {
    // Else a pass record written while the account was nobody's could
    // carry any expiry past the ceiling.
    dir("served-pass-early").shut(vec![
        vec![a_pass(ACCT_A, 1, "1", 100 + PASS_LIFETIME)],
        vec![account(ACCT_A, "a")],
    ]);
    dir("served-pass-early-one").shut(vec![vec![
        a_pass(ACCT_A, 1, "1", 100 + 60),
        account(ACCT_A, "a"),
    ]]);
}

#[test]
fn a_declaration_names_a_genesis_only_on_a_marked_ledger() {
    // Ambiguity 3: none on a served world, and one required on a test
    // instance. Each refusal writes nothing.
    let d = dir("served-genesis");
    served(&d);
    let mut e = d.start();
    let before = bytes(&d);
    let with = declare("a", 1, INSTANCE, NOW + 60);
    assert_eq!(
        e.settle_project_passes(NOW, std::slice::from_ref(&with), LIFE),
        Err(ProjectPassError::Genesis { label: "a".into() })
    );
    assert_eq!(
        e.check_project_passes(NOW, &[with], &[], LIFE),
        Err(ProjectPassError::Genesis { label: "a".into() })
    );
    assert_eq!(bytes(&d), before);
    let d = dir("marked-no-genesis");
    marked(&d);
    let mut e = d.start();
    let before = bytes(&d);
    let without = declare_served("a", 1, NOW + 60);
    assert_eq!(
        e.settle_project_passes(NOW, std::slice::from_ref(&without), LIFE),
        Err(ProjectPassError::NoGenesis { label: "a".into() })
    );
    assert_eq!(
        e.check_project_passes(NOW, &[without], &[], LIFE),
        Err(ProjectPassError::NoGenesis { label: "a".into() })
    );
    assert_eq!(bytes(&d), before);
}

#[test]
fn a_served_world_s_pass_is_issued_within_the_configured_lifetime() {
    let d = dir("served-settle");
    let (a, b) = served(&d);
    let mut e = d.start();
    let settled = e
        .settle_project_passes(
            NOW,
            &[
                declare_served("a", 1, NOW + CEILING),
                declare_served("b", 2, NOW + LIFE),
            ],
            CEILING,
        )
        .unwrap();
    assert_eq!(settled.issued, vec![a.clone(), b.clone()]);
    let entries = d.entries();
    assert_eq!(
        entries[entries.len() - 2].records,
        vec![a_pass(&a, 1, "1", NOW + CEILING)]
    );
    // A restart replays them, the one at the ceiling included, and the
    // DID's pass stays live.
    drop(e);
    let e = d.start();
    assert_eq!(live_account(&e, 1, NOW + 1), Some(a));
    assert_eq!(live_account(&e, 2, NOW + 1), Some(b));
    assert!(live_account(&e, 9, NOW + 1).is_some());
    // With a day configured, a `not_after` beyond it is refused by name.
    let d = dir("served-settle-day");
    served(&d);
    let mut e = d.start();
    let before = bytes(&d);
    let err = e
        .settle_project_passes(NOW, &[declare_served("a", 1, NOW + LIFE + 1)], LIFE)
        .unwrap_err();
    assert_eq!(
        err,
        ProjectPassError::TooLong {
            label: "a".into(),
            lifetime: LIFE,
            from: CappedFrom::Issued,
        }
    );
    assert!(err.to_string().contains("24 hours"), "{err}");
    assert_eq!(bytes(&d), before);
}

#[test]
fn a_lifetime_beyond_the_ledger_s_cap_is_refused() {
    // Ambiguity 4: seven days at most on a served world (K6.3), a day on
    // a test instance (U3), and never none.
    let d = dir("served-lifetime");
    served(&d);
    let mut e = d.start();
    let before = bytes(&d);
    for lifetime in [0, CEILING + 1, u64::MAX] {
        assert_eq!(
            e.settle_project_passes(NOW, &[], lifetime),
            Err(ProjectPassError::Lifetime),
            "{lifetime}"
        );
        assert_eq!(
            e.check_project_passes(NOW, &[], &[], lifetime),
            Err(ProjectPassError::Lifetime),
            "{lifetime}"
        );
    }
    assert_eq!(bytes(&d), before);
    let d = dir("marked-lifetime");
    marked(&d);
    let mut e = d.start();
    for lifetime in [0, LIFE + 1, CEILING] {
        assert_eq!(
            e.settle_project_passes(NOW, &[], lifetime),
            Err(ProjectPassError::Lifetime),
            "{lifetime}"
        );
    }
}

/// An unmarked ledger with project accounts `ACCT_A` and `ACCT_B`, a DID
/// account `ACCT_C` with live pass 9, and, of `ACCT_A`'s, pass 3 expired at
/// 150, pass 4 revoked and pass 1 live; `ACCT_B` holds live pass 2.
fn served_with_passes(d: &Dir) {
    d.forge(vec![
        vec![account(ACCT_A, "a"), account(ACCT_B, "b")],
        vec![a_binding(ACCT_C)],
        vec![a_pass(ACCT_C, 9, "1", NOW + PASS_LIFETIME)],
        vec![a_pass(ACCT_A, 3, "1", 150)],
        vec![a_pass(ACCT_A, 4, "1", NOW + 3_600)],
        vec![Record::Revocation {
            hash_fn: "sha-256".into(),
            hash: hash(4),
        }],
        vec![a_pass(ACCT_A, 1, "1", NOW + 3_600)],
        vec![a_pass(ACCT_B, 2, "1", NOW + 3_600)],
    ]);
}

#[test]
fn revoke_project_passes_takes_every_unrevoked_project_pass_in_one_entry() {
    // RFD 0025 K7 off: every project pass not yet revoked is revoked at
    // start, the expired one included, as `settle` does, so that none is
    // live again whatever the clock does later (review of #59, point 3).
    let d = dir("served-revoke");
    served_with_passes(&d);
    let mut e = d.start();
    let len = d.entries().len();
    assert_eq!(e.revoke_project_passes(NOW), Ok(3));
    let entries = d.entries();
    assert_eq!(entries.len(), len + 1);
    let last = entries.last().unwrap();
    assert_eq!(last.time, NOW);
    let mut want: Vec<Record> = [hash(1), hash(2), hash(3)]
        .into_iter()
        .map(|hash| Record::Revocation {
            hash_fn: "sha-256".into(),
            hash,
        })
        .collect();
    want.sort_by_key(|r| match r {
        Record::Revocation { hash, .. } => hash.clone(),
        _ => unreachable!(),
    });
    assert_eq!(last.records, want);
    let check = |e: &Enrolment| {
        assert_eq!(live_account(e, 1, NOW + 1), None);
        assert_eq!(live_account(e, 2, NOW + 1), None);
        // The DID's pass stays live.
        assert_eq!(live_account(e, 9, NOW + 1), Some(ACCT_C.into()));
    };
    check(&e);
    drop(e);
    let mut e = d.start();
    check(&e);
    // None is left unrevoked now: nothing is written.
    assert_eq!(e.revoke_project_passes(NOW + 2), Ok(0));
    assert_eq!(d.entries().len(), len + 1);
}

#[test]
fn revoke_project_passes_writes_nothing_with_no_project_account() {
    let d = dir("served-revoke-none");
    let mut e = d.start();
    e.admit(1_000, DID_A, Some("1"), "1", &hash(9)).unwrap();
    let len = d.entries().len();
    assert_eq!(e.revoke_project_passes(1_001), Ok(0));
    assert_eq!(d.entries().len(), len);
    assert!(live_account(&e, 9, 1_001).is_some());
}

#[test]
fn revoke_project_passes_refused_by_the_ledger_holds_them_in_memory() {
    let d = dir("served-revoke-refused");
    served_with_passes(&d);
    let mut e = d.start();
    let before = bytes(&d);
    e.ledger.set_sink(1, Box::new(Failing));
    let err = e.revoke_project_passes(NOW).unwrap_err();
    holds_no_did_or_hash(&format!("{err} {err:?}"));
    assert!(!err.0.contains("acct-"), "{err}");
    assert_eq!(bytes(&d).1, before.1);
    assert_eq!(live_account(&e, 1, NOW + 1), None);
    assert_eq!(live_account(&e, 2, NOW + 1), None);
    assert_eq!(live_account(&e, 9, NOW + 1), Some(ACCT_C.into()));
}

#[test]
fn the_new_errors_show_no_hash_or_genesis() {
    let errors = [
        ProjectPassError::Genesis { label: "a".into() },
        ProjectPassError::NoGenesis { label: "a".into() },
        ProjectPassError::Lifetime,
        ProjectPassError::TooLong {
            label: "a".into(),
            lifetime: CEILING,
            from: CappedFrom::Issued,
        },
        ProjectPassError::TooLong {
            label: "a".into(),
            lifetime: 90,
            from: CappedFrom::Now,
        },
        ProjectPassError::NoIssued { label: "a".into() },
        ProjectPassError::Issued { label: "a".into() },
    ];
    for err in errors {
        let shown = format!("{err} {err:?}");
        holds_no_did_or_hash(&shown);
        assert!(!shown.contains(INSTANCE), "{shown}");
    }
    let p = declare("a", 1, INSTANCE, NOW + 60);
    let shown = format!("{p:?} {:?}", declare_served("a", 1, NOW + 60));
    holds_no_did_or_hash(&shown);
    assert!(!shown.contains(INSTANCE), "{shown}");
}

// --- Review of #59: replay against the server's clock ---------------------------

impl Dir {
    /// Writes each entry at the time given, through the ledger, which
    /// checks no values: a forged ledger with a correct chain.
    fn forge_at(&self, entries: Vec<(u64, Vec<Record>)>) {
        let mut opened = self.opened();
        for (time, records) in entries {
            opened.ledger.append(time, records).unwrap();
        }
    }

    /// Replays the ledger with the server's clock at `now`.
    fn replay_at(&self, now: u64) -> Result<Enrolment, LedgerError> {
        let opened = self.opened();
        Enrolment::start(opened.ledger, &opened.entries, now)
    }

    /// As [`Dir::replay_at`], which must keep the server shut; the error,
    /// checked to name no identifier.
    fn shut_at(&self, now: u64) -> String {
        let err = self
            .replay_at(now)
            .expect_err("the server must stay shut")
            .0;
        assert!(err.contains("stays shut"), "{err}");
        for value in [INSTANCE, ACCT_A, ACCT_B, ACCT_C, ACCT_D, "did:plc:"] {
            assert!(!err.contains(value), "{err}");
        }
        holds_no_did_or_hash(&err);
        err
    }
}

const SKEW: u64 = 5 * 60;

#[test]
fn the_clock_skew_replay_allows_is_five_minutes() {
    assert_eq!(CLOCK_SKEW, SKEW);
}

#[test]
fn a_project_pass_dated_in_the_future_keeps_the_server_shut() {
    // The review's probe: one appended entry, dated ten years on, whose
    // pass sits within the ceiling of its own entry's time. Marked and
    // unmarked ledgers alike.
    let far = 100 + 10 * 365 * DAY;
    let d = dir("clock-far-served");
    d.forge_at(vec![
        (100, vec![account(ACCT_A, "a")]),
        (far, vec![a_pass(ACCT_A, 1, "1", far + CEILING)]),
    ]);
    let err = d.shut_at(200);
    assert!(err.contains("ledger entry 1"), "{err}");
    let d = dir("clock-far-marked");
    d.forge_at(vec![
        (100, vec![genesis()]),
        (100, vec![account(ACCT_A, "a")]),
        (far, vec![a_pass(ACCT_A, 1, "1", far + LIFE)]),
    ]);
    d.shut_at(200);
    // At the end of the clock too.
    let d = dir("clock-max");
    d.forge_at(vec![
        (100, vec![account(ACCT_A, "a")]),
        (u64::MAX - 10, vec![a_pass(ACCT_A, 1, "1", u64::MAX)]),
    ]);
    d.shut_at(200);
}

#[test]
fn an_entry_beyond_the_skew_keeps_any_ledger_shut() {
    // Ruling (b): any entry more than five minutes ahead of the server's
    // clock, a DID account's included, refuses the start by name.
    let now = 10_000;
    let d = dir("clock-skew-did");
    d.forge_at(vec![
        (100, vec![a_binding(ACCT_C)]),
        (now + SKEW + 1, vec![a_pass(ACCT_C, 1, "1", now + DAY)]),
    ]);
    let err = d.shut_at(now);
    assert!(err.contains("ledger entry 1"), "{err}");
    assert!(err.contains("five minutes"), "{err}");
    // Five minutes ahead exactly replays.
    let d = dir("clock-skew-did-ok");
    d.forge_at(vec![
        (100, vec![a_binding(ACCT_C)]),
        (now + SKEW, vec![a_pass(ACCT_C, 1, "1", now + DAY)]),
    ]);
    assert!(d.replay_at(now).is_ok());
}

#[test]
fn a_served_world_s_pass_record_is_capped_from_its_own_entry_time() {
    // The controller's ruling superseding the skew rulings for project
    // passes: on a served world a project pass record expires neither
    // before its entry's time, its issue time, nor more than seven days
    // after it (RFD 0025 K6.3), strictly, whatever the server's clock.
    // `forge_at` writes each entry at the time given.
    let issued = 10_000;
    let forged = |tag: &str, expires: u64| {
        let d = dir(tag);
        d.forge_at(vec![
            (100, vec![account(ACCT_A, "a")]),
            (issued, vec![a_pass(ACCT_A, 1, "1", expires)]),
        ]);
        d
    };
    // The cap exactly replays, and the pass is live, at the issue time and
    // with the clock ten seconds behind it (the #59 reviewer's case).
    for now in [issued, issued - 10] {
        let d = forged(&format!("rec-cap-{now}"), issued + CEILING);
        let e = d.replay_at(now).unwrap();
        assert_eq!(live_account(&e, 1, now), Some(ACCT_A.into()));
    }
    // The cap and a second, a time before the issue time, and the end of
    // the clock keep the server shut, by name, with no pass or hash shown
    // (`shut_at` checks), whatever the clock.
    for (tag, expires, says) in [
        ("rec-cap-plus", issued + CEILING + 1, "more than seven days"),
        ("rec-before", issued - 1, "before it was issued"),
        ("rec-zero", 0, "before it was issued"),
        ("rec-max", u64::MAX, "more than seven days"),
    ] {
        for now in [issued, issued - 10, issued + 10 * 365 * DAY] {
            let err = forged(&format!("{tag}-{now}"), expires).shut_at(now);
            assert!(err.contains("ledger entry 1"), "{tag}: {err}");
            assert!(err.contains(says), "{tag}: {err}");
            assert!(err.contains("RFD 0025 K6"), "{tag}: {err}");
        }
    }
    // A restart whose clock is ten minutes behind real time, but not
    // behind the entry, replays; one ten minutes behind the entry itself
    // is kept shut by #59's check on entry times, unchanged, which bounds
    // the issue time a forged entry may claim.
    let d = forged("rec-behind", issued + CEILING);
    let e = d.replay_at(issued + 3_600 - 600).unwrap();
    assert_eq!(live_account(&e, 1, issued + 3_000), Some(ACCT_A.into()));
    drop(e);
    let err = d.shut_at(issued - 600);
    assert!(err.contains("more than five minutes ahead"), "{err}");
    // A DID account's pass is not held to it.
    let d = dir("rec-did");
    d.forge_at(vec![
        (100, vec![a_binding(ACCT_C)]),
        (issued, vec![a_pass(ACCT_C, 2, "1", issued - 1)]),
    ]);
    assert!(d.replay_at(issued).is_ok());
}

#[test]
fn a_test_instance_s_pass_record_has_no_skew_at_start() {
    // The controller's ruling on #62: RFD 0023 U3.2's "more than 24 hours
    // off" holds a scratch pass record's expiry at start too, replayed from
    // the ledger as declared: 24 hours after the server's clock is taken,
    // 24 hours and a second is refused. The #59 reviewer's case, a pass
    // issued at the full day replayed with the clock ten seconds behind,
    // so keeps a test instance shut, as before #59's ruling.
    let now = 10_000;
    let d = dir("expiry-strict-marked");
    d.forge_at(vec![
        (100, vec![genesis()]),
        (100, vec![account(ACCT_A, "a")]),
        (now, vec![a_pass(ACCT_A, 1, "1", now + LIFE)]),
    ]);
    let e = d.replay_at(now).unwrap();
    assert_eq!(live_account(&e, 1, now), Some(ACCT_A.into()));
    let forged = |expires: u64| crate::ledger::Entry {
        seq: 9,
        time: now,
        records: vec![a_pass(ACCT_A, 2, "1", expires)],
        sum: String::new(),
    };
    assert!(e.check_project_expiries(&[forged(now + LIFE)], now).is_ok());
    let err = e
        .check_project_expiries(&[forged(now + LIFE + 1)], now)
        .unwrap_err()
        .0;
    assert!(err.contains("ledger entry 9"), "{err}");
    assert!(err.contains("24 hours (RFD 0023 U3)"), "{err}");
    assert!(!err.contains("five minutes"), "{err}");
    // Through replay, with the entry a second ahead of the clock, within
    // the entry check's skew and the replay ceiling, so that only the
    // start's expiry check can refuse: 24 h accepted, 24 h + 1 s refused.
    for (expires, ok) in [(now + LIFE, true), (now + LIFE + 1, false)] {
        let d = dir(&format!("expiry-strict-marked-replay-{ok}"));
        d.forge_at(vec![
            (100, vec![genesis()]),
            (100, vec![account(ACCT_A, "a")]),
            (now + 1, vec![a_pass(ACCT_A, 2, "1", expires)]),
        ]);
        if ok {
            d.replay_at(now).unwrap();
        } else {
            let err = d.shut_at(now);
            assert!(err.contains("24 hours (RFD 0023 U3)"), "{err}");
        }
    }
    // The #59 case on a test instance: shut, by name.
    let d = dir("expiry-strict-marked-behind");
    d.forge_at(vec![
        (100, vec![genesis()]),
        (100, vec![account(ACCT_A, "a")]),
        (now, vec![a_pass(ACCT_A, 1, "1", now + LIFE)]),
    ]);
    let err = d.shut_at(now - 10);
    assert!(err.contains("stays shut"), "{err}");
}

#[test]
fn a_refusal_for_the_clock_shows_the_clock_the_entry_s_time_and_the_gap_in_utc() {
    // The #59 reviewer's request, adopted: a boot with a lagging clock is
    // told from a forgery by the gap. 2025-12-06T05:46:40Z, and an entry
    // 401 seconds after it.
    let now = 1_765_000_000;
    let d = dir("clock-shown");
    d.forge_at(vec![
        (100, vec![a_binding(ACCT_C)]),
        (now + SKEW + 101, vec![a_pass(ACCT_C, 1, "1", now + DAY)]),
    ]);
    let err = d.shut_at(now);
    assert!(err.contains("ledger entry 1"), "{err}");
    assert!(err.contains("2025-12-06T05:46:40Z"), "{err}");
    assert!(err.contains("2025-12-06T05:53:21Z"), "{err}");
    assert!(err.contains("0d 00h 06m 41s"), "{err}");
    assert!(err.contains("UTC"), "{err}");
    // Ten years on, and the largest time an entry can hold, are shown too.
    let d = dir("clock-shown-max");
    d.forge_at(vec![
        (100, vec![a_binding(ACCT_C)]),
        (u64::MAX, vec![a_pass(ACCT_C, 1, "1", now + DAY)]),
    ]);
    let err = d.shut_at(now);
    assert!(err.contains("2025-12-06T05:46:40Z"), "{err}");
    assert!(err.contains("ledger entry 1"), "{err}");
}

#[test]
fn utc_shows_seconds_as_a_date() {
    assert_eq!(utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
    assert_eq!(utc(1_796_169_599), "2026-12-01T23:59:59Z");
    assert_eq!(gap(0), "0d 00h 00m 00s");
    assert_eq!(gap(DAY + 3_661), "1d 01h 01m 01s");
    // Never a panic, at the largest time an entry can hold.
    assert!(!utc(u64::MAX).is_empty());
}

#[test]
fn entry_times_going_backwards_still_replay() {
    // Ruling (b), its second half, kept as a finding: this code writes
    // each entry at the server's clock as it reads it, so a clock stepped
    // back between two writes, at a run or across a restart within the
    // skew, writes an entry earlier than the one before. Refusing that
    // would shut a world on records this code wrote. Pinned as it stands.
    let d = dir("clock-backwards");
    d.forge_at(vec![
        (500, vec![a_binding(ACCT_C)]),
        (400, vec![a_pass(ACCT_C, 1, "1", 400 + DAY)]),
    ]);
    assert!(d.replay_at(1_000).is_ok());
    // And this code writes one so, given such a clock.
    let d = dir("clock-backwards-written");
    let mut e = d.start_at(1_000);
    e.admit(1_000, DID_A, Some("1"), "1", &hash(1)).unwrap();
    e.admit(900, DID_A, None, "1", &hash(2)).unwrap();
    drop(e);
    let times: Vec<u64> = d.entries().iter().map(|e| e.time).collect();
    assert_eq!(times, [1_000, 900]);
    assert!(d.replay_at(1_000).is_ok());
}

#[test]
fn a_revoked_pass_stays_revoked_however_the_clock_moves() {
    // Review of #59, point 3: K7 off at 400 finds pass 3 expired at 150 and
    // revokes it all the same; a restart with the clock back at 140, within
    // the skew of every entry, does not bring it back.
    let d = dir("clock-revoked");
    d.forge_at(vec![
        (100, vec![account(ACCT_A, "a")]),
        (101, vec![a_pass(ACCT_A, 3, "1", 150)]),
    ]);
    let mut e = d.start_at(400);
    assert_eq!(e.revoke_project_passes(400), Ok(1));
    drop(e);
    let e = d.start_at(140);
    assert_eq!(live_account(&e, 3, 140), None);
}

#[test]
fn a_project_pass_with_other_terms_keeps_an_unmarked_ledger_shut() {
    // Review of #59, point 2: as on a marked ledger.
    let err = dir("served-terms").shut(vec![
        vec![account(ACCT_A, "a")],
        vec![a_pass(ACCT_A, 1, "zzz", 101 + 60)],
    ]);
    assert!(err.contains("terms"), "{err}");
}

#[test]
fn a_label_for_no_project_account_is_not_said_to_be_a_test_instance_s() {
    let shown = ProjectPassError::NotAProjectAccount { label: "c".into() }.to_string();
    assert!(!shown.contains("test instance"), "{shown}");
}

#[test]
fn a_served_world_s_declared_not_after_is_capped_from_its_issued_time() {
    // The controller's ruling superseding the skew rulings for project
    // passes: on a served world a declaration's `not_after` is held to its
    // own `issued` time, strictly, with no skew: the lifetime exactly is
    // taken, and issued at the lifetime after now; a second more, a
    // `not_after` before `issued`, and the ends of the clock are refused,
    // writing nothing, and naming no pass or hash.
    for (tag, lifetime) in [("decl-issued", LIFE), ("decl-issued-week", CEILING)] {
        let cases = [
            (NOW, NOW + lifetime, true),
            (NOW, NOW + lifetime + 1, false),
            // Before its issued time, though after now.
            (NOW + 600, NOW + 599, false),
            (NOW, u64::MAX, false),
            (u64::MAX, u64::MAX - 1, false),
        ];
        for (n, (issued, not_after, ok)) in cases.into_iter().enumerate() {
            let d = dir(&format!("{tag}-{n}"));
            served(&d);
            let decl = declare_served_at("a", 1, issued, not_after);
            let checked = check_declared_time(NOW, &decl, lifetime, false);
            assert_eq!(checked.is_ok(), ok, "{tag} {n}");
            if let Err(err) = checked {
                holds_no_did_or_hash(&format!("{err} {err:?} {decl:?}"));
            }
            let e = d.start();
            assert_eq!(
                e.check_project_passes(NOW, std::slice::from_ref(&decl), &[], lifetime)
                    .is_ok(),
                ok,
                "{tag} {n}"
            );
            drop(e);
            settles_or_refuses(&d, &decl, lifetime, ok, CappedFrom::Issued, tag);
        }
    }
}

#[test]
fn a_served_world_s_declaration_without_an_issued_time_is_refused() {
    // Every pass `world-issue` writes names when it was made; one that does
    // not is refused by a fixed message, writing nothing. Nothing has been
    // issued before this rule, so nothing needs to be moved to it.
    let d = dir("decl-no-issued");
    served(&d);
    let decl = DeclaredPass {
        issued: None,
        ..declare_served("a", 1, NOW + 60)
    };
    let want = ProjectPassError::NoIssued { label: "a".into() };
    // The script refuses such a file too, so the way out is by hand (issue
    // #67).
    assert!(want.to_string().contains("by hand"), "{want}");
    assert_eq!(
        check_declared_time(NOW, &decl, LIFE, false),
        Err(ProjectPassError::NoIssued { label: "a".into() })
    );
    let mut e = d.start();
    let before = bytes(&d);
    assert_eq!(
        e.check_project_passes(NOW, std::slice::from_ref(&decl), &[], LIFE),
        Err(ProjectPassError::NoIssued { label: "a".into() })
    );
    let err = e
        .settle_project_passes(NOW, std::slice::from_ref(&decl), LIFE)
        .unwrap_err();
    assert_eq!(err, want);
    assert!(err.to_string().contains("world-issue"), "{err}");
    holds_no_did_or_hash(&format!("{err} {err:?}"));
    assert_eq!(bytes(&d), before);
}

#[test]
fn a_test_instance_s_declared_not_after_has_no_skew() {
    // The controller's ruling after #60 merged: RFD 0023 U3.2 refuses a
    // `not_after` "more than 24 hours off" at start, so on a test instance
    // (a marked ledger) it is held to now: 24 hours is taken and 24 hours
    // and a second is refused, by `check_project_passes` and
    // `settle_project_passes` alike. Its declaration carries no issue time
    // (U3 step 1); one that does is refused.
    for (not_after, ok) in [(NOW + LIFE, true), (NOW + LIFE + 1, false)] {
        let d = dir(&format!("decl-strict-marked-{ok}"));
        let (g, _, _) = marked(&d);
        let decl = declare("a", 1, &g, not_after);
        assert_eq!(
            check_declared_time(NOW, &decl, LIFE, true).is_ok(),
            ok,
            "{not_after}"
        );
        let e = d.start();
        assert_eq!(
            e.check_project_passes(NOW, std::slice::from_ref(&decl), &[], LIFE)
                .is_ok(),
            ok
        );
        drop(e);
        settles_or_refuses(&d, &decl, LIFE, ok, CappedFrom::Now, "marked");
    }
    let d = dir("decl-marked-issued");
    let (g, _, _) = marked(&d);
    let decl = DeclaredPass {
        issued: Some(NOW),
        ..declare("a", 1, &g, NOW + 60)
    };
    let mut e = d.start();
    let before = bytes(&d);
    let err = e
        .settle_project_passes(NOW, std::slice::from_ref(&decl), LIFE)
        .unwrap_err();
    assert_eq!(err, ProjectPassError::Issued { label: "a".into() });
    holds_no_did_or_hash(&format!("{err} {err:?}"));
    assert_eq!(bytes(&d), before);
}

/// Settles `decl` at `NOW`: issued at exactly `NOW + lifetime` if `ok`,
/// else refused as too long, capped `from`, writing nothing.
fn settles_or_refuses(
    d: &Dir,
    decl: &DeclaredPass,
    lifetime: u64,
    ok: bool,
    from: CappedFrom,
    tag: &str,
) {
    let mut e = d.start();
    let before = bytes(d);
    let got = e.settle_project_passes(NOW, std::slice::from_ref(decl), lifetime);
    if ok {
        got.unwrap();
        let entries = d.entries();
        let Record::Pass { expires, .. } = &entries.last().unwrap().records[0] else {
            panic!("no pass issued: {tag}");
        };
        assert_eq!(*expires, NOW + lifetime, "{tag}");
    } else {
        let err = got.unwrap_err();
        assert_eq!(
            err,
            ProjectPassError::TooLong {
                label: "a".into(),
                lifetime,
                from,
            },
            "{tag}"
        );
        assert!(!err.to_string().contains("five minutes"), "{err}");
        holds_no_did_or_hash(&format!("{err} {err:?}"));
        assert_eq!(bytes(d), before, "{tag}");
    }
}

#[test]
fn a_restart_with_the_clock_ten_seconds_behind_keeps_a_full_lifetime_pass() {
    // The #59 reviewer's case, at the pass file: a pass declared and
    // issued at its full lifetime at NOW, and the next start's clock ten
    // seconds behind. On a served world its `not_after` is held to its own
    // `issued` time, not the clock: the start checks, settles nothing new
    // and keeps the pass live. On a test instance it is held to now (RFD
    // 0023 U3.2), so the start is refused, writing nothing, as before #60:
    // the cost the controller's ruling accepts.
    let behind = NOW - 10;
    for (tag, is_served) in [("behind-served", true), ("behind-marked", false)] {
        let d = dir(tag);
        let decl = if is_served {
            served(&d);
            declare_served("a", 1, NOW + LIFE)
        } else {
            let (g, _, _) = marked(&d);
            declare("a", 1, &g, NOW + LIFE)
        };
        let mut e = d.start();
        e.settle_project_passes(NOW, std::slice::from_ref(&decl), LIFE)
            .unwrap();
        drop(e);
        let entries = d.entries().len();
        if !is_served {
            // The replayed record is the day and ten seconds ahead too, so
            // the start is shut at replay, before the declaration is read.
            let err = d.shut_at(behind);
            assert!(err.contains("24 hours (RFD 0023 U3)"), "{err}");
            assert_eq!(
                check_declared_time(behind, &decl, LIFE, true),
                Err(ProjectPassError::TooLong {
                    label: "a".into(),
                    lifetime: LIFE,
                    from: CappedFrom::Now,
                }),
                "{tag}"
            );
            assert_eq!(d.entries().len(), entries, "{tag}");
            continue;
        }
        let mut e = d.start_at(behind);
        e.check_project_passes(behind, std::slice::from_ref(&decl), &[], LIFE)
            .unwrap();
        let settled = e.settle_project_passes(behind, std::slice::from_ref(&decl), LIFE);
        assert_eq!(settled.unwrap(), Settled::default(), "{tag}");
        assert_eq!(d.entries().len(), entries, "{tag}");
        assert!(live_account(&e, 1, behind).is_some(), "{tag}");
    }
}

#[test]
fn a_restart_with_the_clock_ten_minutes_behind_takes_a_rotated_pass() {
    // A rotation, then a restart before time sync: pass 1 was issued two
    // hours ago; `world-issue` makes pass 2 at NOW, for the full lifetime,
    // and the server restarts with its clock ten minutes behind the
    // script's, twice the five minutes' skew the withdrawn rulings gave.
    // Held to its `issued` time, the declaration is taken: pass 2 is issued
    // capped at the lifetime after the server's own clock, pass 1 revoked,
    // and a second restart, still behind, writes nothing and keeps it live.
    // A day and the seven-day ceiling alike. On a test instance, held to
    // now, the same declaration is refused (RFD 0023 U3.2).
    let behind = NOW - 600;
    let earlier = NOW - 7_200;
    for (tag, lifetime) in [("behind10-day", LIFE), ("behind10-week", CEILING)] {
        let d = dir(tag);
        let (a, _) = served(&d);
        let mut e = d.start_at(earlier);
        e.settle_project_passes(
            earlier,
            &[declare_served_at("a", 1, earlier, earlier + lifetime)],
            lifetime,
        )
        .unwrap();
        drop(e);
        let rotated = declare_served_at("a", 2, NOW, NOW + lifetime);
        let mut e = d.start_at(behind);
        e.check_project_passes(behind, std::slice::from_ref(&rotated), &[], lifetime)
            .unwrap();
        let settled = e
            .settle_project_passes(behind, std::slice::from_ref(&rotated), lifetime)
            .unwrap();
        assert_eq!(settled.issued, vec![a.clone()], "{tag}");
        assert_eq!(settled.revoked, 1, "{tag}");
        let entries = d.entries();
        assert_eq!(entries.last().unwrap().time, behind, "{tag}");
        assert_eq!(
            entries.last().unwrap().records[0],
            a_pass(&a, 2, "1", behind + lifetime),
            "{tag}"
        );
        drop(e);
        let count = d.entries().len();
        let mut e = d.start_at(behind + 10);
        let settled = e
            .settle_project_passes(behind + 10, std::slice::from_ref(&rotated), lifetime)
            .unwrap();
        assert_eq!(settled, Settled::default(), "{tag}");
        assert_eq!(d.entries().len(), count, "{tag}");
        assert_eq!(live_account(&e, 2, behind + 10), Some(a.clone()), "{tag}");
        assert_eq!(live_account(&e, 1, behind + 10), None, "{tag}");
    }
    let d = dir("behind10-marked");
    let (g, _, _) = marked(&d);
    let mut e = d.start_at(behind);
    let before = bytes(&d);
    let err = e
        .settle_project_passes(behind, &[declare("a", 2, &g, NOW + LIFE)], LIFE)
        .unwrap_err();
    assert!(matches!(
        err,
        ProjectPassError::TooLong {
            from: CappedFrom::Now,
            ..
        }
    ));
    holds_no_did_or_hash(&format!("{err} {err:?}"));
    assert_eq!(bytes(&d), before);
}
