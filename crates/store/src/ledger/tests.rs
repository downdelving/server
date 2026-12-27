//! The ledger's tests. RFD 0019 M17 step 1 names four: the chained checksum,
//! refusal when either copy fails, replay, and a gap keeping the server shut.
//! The rest pin what those rest on: a known answer for the exact bytes, the
//! device check, torn lines, undoing a refused write, the catch-up after a
//! crash between the two writes, and the files' modes.
//!
//! Every test but the device check's opens both copies in one temporary
//! directory, which is one device, through `open_copies`; [`super::open`]
//! would refuse them, as it must.

use super::*;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A fresh directory with `data/` and `second/` in it, standing for the data
/// directory and the second location.
fn dir(tag: &str) -> Dir {
    let d = std::env::temp_dir().join(format!(
        "dd-ledger-{tag}-{}",
        downdelving_scratch::process_tag()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("data")).unwrap();
    fs::create_dir_all(d.join("second")).unwrap();
    Dir(d)
}

impl Dir {
    fn primary(&self) -> PathBuf {
        self.0.join("data/ledger")
    }
    fn second(&self) -> PathBuf {
        self.0.join("second/ledger")
    }
    fn open(&self) -> Result<Opened, LedgerError> {
        open_copies(&self.primary(), &self.second())
    }
}

fn binding(n: u32) -> Record {
    Record::Binding {
        account: format!("acct-{n}"),
        did: format!("did:plc:test{n}"),
    }
}

/// An enrolment as M11's `admit` would write it: one entry, three records.
fn enrolment(n: u32) -> Vec<Record> {
    vec![
        binding(n),
        Record::Acceptance {
            account: format!("acct-{n}"),
            terms: "1".into(),
        },
        Record::Pass {
            account: format!("acct-{n}"),
            hash_fn: PASS_HASH_FN.into(),
            hash: format!("{n:064x}"),
            terms: "1".into(),
            expires: 1_000 + u64::from(n),
        },
    ]
}

fn lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

fn write_lines(path: &Path, lines: &[String]) {
    let mut text = lines.join("\n");
    text.push('\n');
    fs::write(path, text).unwrap();
}

/// Writes `n` entries through a ledger, and closes it.
fn written(d: &Dir, n: u32) -> Vec<Entry> {
    let mut opened = d.open().unwrap();
    (0..n)
        .map(|i| {
            opened
                .ledger
                .append(100 + u64::from(i), enrolment(i))
                .unwrap()
        })
        .collect()
}

/// A copy whose writes all fail, and which has nothing to cut back.
struct Failing;

impl Sink for Failing {
    fn append(&mut self, _line: &[u8]) -> io::Result<()> {
        Err(io::Error::other("device gone"))
    }
    fn truncate(&mut self, _len: u64) -> io::Result<()> {
        Ok(())
    }
}

/// A copy that takes the bytes and then fails, as a failed `fsync` does.
struct WritesThenFails(File);

impl Sink for WritesThenFails {
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        self.0.write_all(line)?;
        Err(io::Error::other("sync failed"))
    }
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        Sink::truncate(&mut self.0, len)
    }
}

/// A copy that takes the bytes and can never be cut back.
struct CannotCut(File);

impl Sink for CannotCut {
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        Sink::append(&mut self.0, line)
    }
    fn truncate(&mut self, _len: u64) -> io::Result<()> {
        Err(io::Error::other("device gone"))
    }
}

/// A copy that takes the bytes, fails its sync, and then cannot be cut back:
/// a failing device, whose truncate fails with it (issue #12).
struct WritesThenCannotCut(File);

impl Sink for WritesThenCannotCut {
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        self.0.write_all(line)?;
        Err(io::Error::other("sync failed"))
    }
    fn truncate(&mut self, _len: u64) -> io::Result<()> {
        Err(io::Error::other("device gone"))
    }
}

fn appender(path: &Path) -> File {
    fs::OpenOptions::new().append(true).open(path).unwrap()
}

// --- The chained checksum ---------------------------------------------------

#[test]
fn each_checksum_is_chained_to_the_one_before() {
    let d = dir("chain");
    let entries = written(&d, 3);
    assert_eq!(
        entries[0].sum,
        checksum(GENESIS, 0, 100, &entries[0].records)
    );
    for i in 1..entries.len() {
        assert_eq!(entries[i].seq, i as u64);
        assert_eq!(
            entries[i].sum,
            checksum(
                &entries[i - 1].sum,
                entries[i].seq,
                entries[i].time,
                &entries[i].records
            )
        );
    }
    // The same entry after a different predecessor has a different sum.
    assert_ne!(
        checksum(&entries[0].sum, 2, 102, &entries[2].records),
        entries[2].sum
    );
    // SHA-256, in lowercase hex.
    assert_eq!(entries[0].sum.len(), 64);
    assert!(
        entries[0]
            .sum
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );
}

#[test]
fn a_known_entry_has_its_known_line_and_sum() {
    // Fixed bytes, and a sum computed outside this code (`shasum -a 256` of
    // the 64 zeros, a newline and the body). A dependency that changed how
    // the JSON is written would fail here, not on a real ledger.
    let records = vec![Record::Binding {
        account: "acct-1".into(),
        did: "did:plc:example".into(),
    }];
    let sum = checksum(GENESIS, 0, 1_765_000_000, &records);
    assert_eq!(
        sum,
        "b9024675d6d68dbef28409c45219e9806c3e8e88760d9ac0c0ed0bd06c968c9a"
    );
    let entry = Entry {
        seq: 0,
        time: 1_765_000_000,
        records,
        sum,
    };
    assert_eq!(
        line(&entry),
        r#"{"seq":0,"time":1765000000,"records":[{"kind":"binding","account":"acct-1","did":"did:plc:example"}],"sum":"b9024675d6d68dbef28409c45219e9806c3e8e88760d9ac0c0ed0bd06c968c9a"}"#
    );
    let d = dir("known");
    write_lines(&d.primary(), &[line(&entry)]);
    write_lines(&d.second(), &[line(&entry)]);
    assert_eq!(d.open().unwrap().entries, vec![entry]);
}

#[test]
fn an_edited_entry_breaks_the_chain() {
    let d = dir("edited");
    written(&d, 3);
    let mut ls = lines(&d.primary());
    ls[1] = ls[1].replace("did:plc:test1", "did:plc:other");
    write_lines(&d.primary(), &ls);
    let err = d.open().err().expect("an edited ledger must not open");
    assert!(err.0.contains("checksum"), "{err}");
    assert!(err.0.contains("data directory"), "{err}");
}

#[test]
fn an_entry_rewritten_with_a_fresh_checksum_breaks_the_next_link() {
    // Recomputing the edited entry's own sum is not enough: the next entry
    // was chained to the old one.
    let d = dir("resummed");
    let entries = written(&d, 3);
    let mut records = entries[1].records.clone();
    records[0] = binding(99);
    let forged = Entry {
        sum: checksum(&entries[0].sum, 1, entries[1].time, &records),
        records,
        ..entries[1].clone()
    };
    let mut ls = lines(&d.second());
    ls[1] = line(&forged);
    write_lines(&d.second(), &ls);
    let err = d.open().err().expect("a re-summed entry must not open");
    assert!(err.0.contains("second copy"), "{err}");
    assert!(err.0.contains("entry 2"), "{err}");
}

#[test]
fn a_line_not_in_canonical_form_is_refused() {
    // Same values, different bytes: the file is not what this server wrote.
    let d = dir("canonical");
    written(&d, 1);
    let ls = lines(&d.primary());
    write_lines(&d.primary(), &[ls[0].replacen(':', ": ", 1)]);
    assert!(d.open().is_err());
}

#[test]
fn an_unknown_record_kind_or_field_is_refused() {
    let d = dir("unknown");
    written(&d, 1);
    let ls = lines(&d.primary());
    write_lines(
        &d.primary(),
        &[ls[0].replacen("\"kind\":\"binding\"", "\"kind\":\"deed\"", 1)],
    );
    assert!(d.open().is_err());
    assert!(
        serde_json::from_str::<Record>(r#"{"kind":"binding","account":"a","did":"d","x":1}"#)
            .is_err()
    );
}

#[test]
fn an_entry_with_no_records_is_refused() {
    // `append` never writes one, so a copy holding one is not whole.
    let d = dir("no-records");
    let entry = Entry {
        seq: 0,
        time: 1,
        records: vec![],
        sum: checksum(GENESIS, 0, 1, &[]),
    };
    write_lines(&d.primary(), &[line(&entry)]);
    write_lines(&d.second(), &[line(&entry)]);
    let err = d.open().err().expect("an empty entry must not open");
    assert!(err.0.contains("no records"), "{err}");
}

#[test]
fn errors_never_quote_the_ledger_s_contents() {
    // serde_json's own message would quote the rejected value.
    let d = dir("quiet");
    written(&d, 2);
    let mut ls = lines(&d.primary());
    ls[1] = ls[1].replacen("\"seq\":1", "\"seq\":\"did:plc:secret\"", 1);
    write_lines(&d.primary(), &ls);
    let err = d.open().err().expect("a bad line must not open");
    assert!(err.0.contains("line 2"), "{err}");
    assert!(!err.0.contains("did:plc"), "{err}");
    assert!(!err.0.contains("acct-"), "{err}");
}

// --- Refusal when either copy fails -----------------------------------------

#[test]
fn refused_when_the_data_directory_copy_fails() {
    let d = dir("fail-primary");
    let mut opened = d.open().unwrap();
    opened.ledger.set_sink(0, Box::new(Failing));
    let err = opened.ledger.append(1, enrolment(0)).unwrap_err();
    assert!(err.0.contains("data directory"), "{err}");
    // Nothing reached the second copy: it is written only after the first.
    assert_eq!(fs::read(d.second()).unwrap().len(), 0);
}

#[test]
fn refused_when_the_second_copy_fails() {
    let d = dir("fail-second");
    let mut opened = d.open().unwrap();
    opened.ledger.set_sink(1, Box::new(Failing));
    let err = opened.ledger.append(1, enrolment(0)).unwrap_err();
    assert!(err.0.contains("second copy"), "{err}");
}

#[test]
fn after_a_refusal_every_append_is_refused_until_reopened() {
    let d = dir("broken");
    let mut opened = d.open().unwrap();
    opened.ledger.set_sink(1, Box::new(Failing));
    opened.ledger.append(1, enrolment(0)).unwrap_err();
    let err = opened.ledger.append(2, enrolment(1)).unwrap_err();
    assert!(err.0.contains("restart"), "{err}");
}

#[test]
fn a_refused_entry_is_not_present_after_a_reopen() {
    // P32: refused "until it can be". The data directory's copy took the
    // entry and the second did not; the ledger cuts the first back before it
    // refuses, so the entry is in neither copy and is never replayed.
    let d = dir("refused-gone");
    let first = {
        let mut opened = d.open().unwrap();
        let first = opened.ledger.append(1, enrolment(0)).unwrap();
        opened.ledger.set_sink(1, Box::new(Failing));
        opened.ledger.append(2, enrolment(1)).unwrap_err();
        assert!(!opened.ledger.refused_entry_may_remain());
        first
    };
    assert_eq!(lines(&d.primary()).len(), 1);
    assert_eq!(lines(&d.second()).len(), 1);
    let opened = d.open().unwrap();
    assert_eq!(opened.entries, vec![first]);
    assert!(opened.notes.is_empty(), "{:?}", opened.notes);
}

#[test]
fn a_copy_that_took_the_bytes_and_failed_is_cut_back_too() {
    // A failed sync on the second copy: its bytes may be there. Both copies
    // are cut back.
    let d = dir("refused-synced");
    {
        let mut opened = d.open().unwrap();
        opened.ledger.append(1, enrolment(0)).unwrap();
        opened
            .ledger
            .set_sink(1, Box::new(WritesThenFails(appender(&d.second()))));
        opened.ledger.append(2, enrolment(1)).unwrap_err();
    }
    assert_eq!(lines(&d.primary()).len(), 1);
    assert_eq!(lines(&d.second()).len(), 1);
    assert_eq!(d.open().unwrap().entries.len(), 1);
}

#[test]
fn a_refused_entry_that_cannot_be_cut_back_says_so() {
    // The residual: a second failure, while cutting back, leaves the entry
    // in the data directory's copy, and the error says it may be replayed.
    let d = dir("refused-stuck");
    let mut opened = d.open().unwrap();
    opened
        .ledger
        .set_sink(0, Box::new(CannotCut(appender(&d.primary()))));
    opened.ledger.set_sink(1, Box::new(Failing));
    let err = opened.ledger.append(1, enrolment(0)).unwrap_err();
    assert!(err.0.contains("may be replayed"), "{err}");
    assert!(opened.ledger.refused_entry_may_remain());
    // The next append is refused outright and writes nothing, but the
    // entry left behind is still there until the restart, so the flag stays
    // set (server issue #15).
    let err = opened.ledger.append(2, enrolment(1)).unwrap_err();
    assert!(err.0.contains("may be replayed"), "{err}");
    assert!(opened.ledger.refused_entry_may_remain());
}

#[test]
fn a_refused_entry_left_in_the_second_copy_is_replayed_and_said() {
    // The residual's likelier half (issue #12): the second copy takes the
    // line, fails its sync and cannot be cut back; the data directory's copy
    // is cut back. At the next start the data directory's copy is one behind
    // and is caught up, so the refused entry takes effect. The note must not
    // blame a crash between the two writes, which never leaves the data
    // directory's copy behind.
    let d = dir("refused-second-stuck");
    {
        let mut opened = d.open().unwrap();
        opened.ledger.append(1, enrolment(0)).unwrap();
        opened
            .ledger
            .set_sink(1, Box::new(WritesThenCannotCut(appender(&d.second()))));
        let err = opened.ledger.append(2, enrolment(1)).unwrap_err();
        assert!(err.0.contains("second copy could not be cut back"), "{err}");
        assert!(err.0.contains("may be replayed"), "{err}");
    }
    assert_eq!(lines(&d.primary()).len(), 1);
    assert_eq!(lines(&d.second()).len(), 2);
    let opened = d.open().unwrap();
    assert_eq!(opened.entries.len(), 2);
    assert_eq!(lines(&d.primary()), lines(&d.second()));
    let note = opened
        .notes
        .iter()
        .find(|n| n.contains("data directory's copy was one entry behind"))
        .expect("a note on the catch-up");
    assert!(!note.contains("left by a crash between"), "{note}");
    assert!(note.contains("lost its last entry"), "{note}");
    assert!(note.contains("could not be cut back"), "{note}");
}

#[test]
fn a_crash_between_the_two_writes_is_caught_up() {
    // The data directory's copy holds an entry the second lacks, and nothing
    // was refused: a crash, with no reply sent. The second copy is brought
    // level from the first, chain checked.
    let d = dir("catch-up");
    written(&d, 2);
    let ls = lines(&d.second());
    write_lines(&d.second(), &ls[..1]);
    let opened = d.open().unwrap();
    assert_eq!(opened.entries.len(), 2);
    assert_eq!(lines(&d.second()), lines(&d.primary()));
    assert!(
        opened.notes.iter().any(|n| n.contains("second copy")),
        "{:?}",
        opened.notes
    );
}

#[test]
fn the_data_directory_copy_is_caught_up_too() {
    let d = dir("catch-up-primary");
    written(&d, 2);
    let ls = lines(&d.primary());
    write_lines(&d.primary(), &ls[..1]);
    let opened = d.open().unwrap();
    assert_eq!(opened.entries.len(), 2);
    assert_eq!(lines(&d.primary()), lines(&d.second()));
}

// --- Replay -----------------------------------------------------------------

#[test]
fn every_entry_is_replayed_in_order_at_every_start() {
    let d = dir("replay");
    let mut expected = written(&d, 3);
    {
        let mut opened = d.open().unwrap();
        assert_eq!(opened.entries, expected);
        assert_eq!(opened.ledger.len(), 3);
        // Appending after a start continues the chain.
        let revocation = vec![Record::Revocation {
            hash_fn: PASS_HASH_FN.into(),
            hash: format!("{:064x}", 1),
        }];
        let e = opened.ledger.append(200, revocation).unwrap();
        assert_eq!(e.seq, 3);
        assert_eq!(e.sum, checksum(&expected[2].sum, 3, 200, &e.records));
        expected.push(e);
    }
    let opened = d.open().unwrap();
    assert_eq!(opened.entries, expected);
    assert!(opened.notes.is_empty(), "{:?}", opened.notes);
}

#[test]
fn a_new_ledger_is_empty_and_both_copies_exist() {
    let d = dir("new");
    let opened = d.open().unwrap();
    assert!(opened.entries.is_empty());
    assert_eq!(opened.ledger.len(), 0);
    assert!(d.primary().is_file());
    assert!(d.second().is_file());
}

#[test]
fn an_empty_entry_is_refused() {
    let d = dir("empty-entry");
    let mut opened = d.open().unwrap();
    assert!(opened.ledger.append(1, vec![]).is_err());
}

// --- A gap keeps the server shut --------------------------------------------

#[test]
fn a_gap_in_either_copy_keeps_the_server_shut() {
    for (copy, name) in [(0, "data directory"), (1, "second copy")] {
        let d = dir(&format!("gap-{copy}"));
        written(&d, 3);
        let path = if copy == 0 { d.primary() } else { d.second() };
        let mut ls = lines(&path);
        ls.remove(1);
        write_lines(&path, &ls);
        let err = d.open().err().expect("a gap must keep the ledger shut");
        assert!(err.0.contains("gap"), "{err}");
        assert!(err.0.contains(name), "{err}");
    }
}

#[test]
fn a_gap_at_the_start_keeps_the_server_shut() {
    let d = dir("gap-start");
    written(&d, 2);
    for path in [d.primary(), d.second()] {
        let ls = lines(&path);
        write_lines(&path, &ls[1..]);
    }
    assert!(d.open().is_err());
}

#[test]
fn copies_more_than_one_entry_apart_keep_the_server_shut() {
    // One entry apart is what a crash or refusal between the two writes
    // leaves; more is not something this server does, so it is not mended.
    let d = dir("far-apart");
    written(&d, 3);
    let ls = lines(&d.second());
    write_lines(&d.second(), &ls[..1]);
    let before = fs::read(d.second()).unwrap();
    let err = d.open().err().expect("copies 2 apart must keep it shut");
    assert!(err.0.contains("2 entries"), "{err}");
    // Left as found.
    assert_eq!(fs::read(d.second()).unwrap(), before);
}

#[test]
fn copies_that_disagree_keep_the_server_shut() {
    let d = dir("disagree");
    written(&d, 1);
    // A second ledger's first entry, whole in itself, in the second copy.
    let other = dir("disagree-other");
    {
        let mut opened = other.open().unwrap();
        opened.ledger.append(999, vec![binding(7)]).unwrap();
    }
    fs::copy(other.second(), d.second()).unwrap();
    let err = d
        .open()
        .err()
        .expect("disagreeing copies must keep it shut");
    assert!(err.0.contains("disagree"), "{err}");
}

#[test]
fn a_missing_copy_beside_a_non_empty_one_keeps_the_server_shut() {
    // The second device not mounted, or the wrong one: it is not silently
    // started afresh.
    let d = dir("missing");
    written(&d, 1);
    fs::remove_file(d.second()).unwrap();
    let err = d.open().err().expect("a missing copy must keep it shut");
    assert!(err.0.contains("second copy"), "{err}");
    assert!(!d.second().exists());
}

#[test]
fn a_lagging_copy_that_shares_an_entry_is_still_caught_up() {
    // What stays mended (server issue #64): a copy that is a strict prefix
    // of the other, one entry short and sharing at least one entry, whose
    // chain the other is checked against. A crash between the two writes of
    // a later entry leaves this.
    for copy in [1, 0] {
        let d = dir(&format!("prefix-{copy}"));
        written(&d, 3);
        let path = if copy == 1 { d.second() } else { d.primary() };
        let ls = lines(&path);
        write_lines(&path, &ls[..2]);
        let opened = d.open().unwrap();
        assert_eq!(opened.entries.len(), 3);
        assert_eq!(lines(&d.primary()), lines(&d.second()));
        assert!(
            opened.notes.iter().any(|n| n.contains("caught up")),
            "{:?}",
            opened.notes
        );
    }
}

/// The fixed refusal of an empty copy beside one with entries (issue #64).
const EMPTY_BESIDE_ENTRIES: &str = "holds no entry while";

#[test]
fn an_empty_copy_beside_one_with_entries_is_refused_and_left_as_found() {
    // A slip of `--data` (or of `[ledger] second`): a ledger with entries
    // named beside an empty file that already exists. Nothing chains the
    // empty file to the other, so it is not filled from it (server issue
    // #64; RFD 0006 A6: where the server cannot show the ledger is whole, it
    // stays shut). Either copy may be the empty one. One entry is the case
    // the issue found; two is pinned too.
    for (n, copy, name) in [
        (1, 1, "second copy"),
        (2, 1, "second copy"),
        (1, 0, "data directory"),
        (2, 0, "data directory"),
    ] {
        let d = dir(&format!("empty-beside-{n}-{copy}"));
        written(&d, n);
        let path = if copy == 1 { d.second() } else { d.primary() };
        let other = if copy == 1 { d.primary() } else { d.second() };
        fs::write(&path, b"").unwrap();
        let other_before = fs::read(&other).unwrap();
        // Refused at the look, before anything is changed.
        let err = look_copies(&d.primary(), &d.second())
            .err()
            .expect("an empty copy beside entries must be refused at the look");
        assert!(err.0.contains(EMPTY_BESIDE_ENTRIES), "{err}");
        assert!(err.0.contains(name), "{err}");
        assert!(err.0.contains("stays shut"), "{err}");
        // Both causes named: a slip, and a crash while writing entry 0
        // (issue #67).
        assert!(err.0.contains("right data directory"), "{err}");
        assert!(err.0.contains("a crash while writing entry 0"), "{err}");
        // No ledger content: no account, DID, hash or sum.
        assert!(!err.0.contains("acct-"), "{err}");
        assert!(!err.0.contains("did:"), "{err}");
        assert!(!err.0.contains("sum"), "{err}");
        let err = d.open().err().expect("and by open");
        assert!(err.0.contains(EMPTY_BESIDE_ENTRIES), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"");
        assert_eq!(fs::read(&other).unwrap(), other_before);
    }
}

#[test]
fn a_copy_holding_only_a_torn_line_beside_entries_is_refused() {
    // A torn line is no entry: such a copy shares nothing with the other
    // that its chain could be checked against, as an empty one does not.
    let d = dir("torn-only-beside");
    written(&d, 1);
    let full = fs::read(d.primary()).unwrap();
    fs::write(d.second(), &full[..10]).unwrap();
    let err = d.open().err().expect("a torn-only copy must be refused");
    assert!(err.0.contains(EMPTY_BESIDE_ENTRIES), "{err}");
    assert_eq!(fs::read(d.second()).unwrap(), &full[..10]);
}

#[test]
fn a_new_ledger_s_first_start_still_opens() {
    // Both copies absent (a_new_ledger_is_empty_and_both_copies_exist), one
    // absent beside an empty one (a_missing_copy_beside_an_empty_one_is_created),
    // and both existing and empty, as a first start that stopped before its
    // first entry leaves: each opens empty, and the first append goes on.
    let d = dir("first-start");
    fs::write(d.primary(), b"").unwrap();
    fs::write(d.second(), b"").unwrap();
    let mut opened = d.open().unwrap();
    assert!(opened.entries.is_empty());
    assert!(opened.notes.is_empty(), "{:?}", opened.notes);
    opened.ledger.append(1, enrolment(0)).unwrap();
    drop(opened);
    let opened = d.open().unwrap();
    assert_eq!(opened.entries.len(), 1);
    assert_eq!(lines(&d.primary()), lines(&d.second()));
}

#[test]
fn a_ledger_that_stays_shut_is_left_as_it_was_found() {
    // A torn line, a loose mode, and a gap that keeps it shut: nothing is cut
    // and no mode is changed.
    let d = dir("untouched");
    written(&d, 3);
    let mut ls = lines(&d.primary());
    ls.remove(1);
    let mut text = ls.join("\n");
    text.push_str("\n{\"seq\":3,");
    fs::write(d.primary(), &text).unwrap();
    fs::set_permissions(d.second(), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(d.open().is_err());
    assert_eq!(fs::read_to_string(d.primary()).unwrap(), text);
    let mode = fs::metadata(d.second()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o644);
}

#[test]
fn a_missing_copy_beside_an_empty_one_is_created() {
    let d = dir("recreate");
    drop(d.open().unwrap());
    fs::remove_file(d.second()).unwrap();
    d.open().unwrap();
    assert!(d.second().is_file());
}

#[test]
fn a_torn_last_line_is_cut_and_said() {
    // A crash mid-write: the line never ended, so no reply was sent for it.
    let d = dir("torn");
    written(&d, 2);
    let full = fs::read(d.primary()).unwrap();
    let ls = lines(&d.primary());
    let cut = ls[0].len() + 1 + 10;
    fs::write(d.primary(), &full[..cut]).unwrap();
    fs::write(d.second(), &full[..ls[0].len() + 1]).unwrap();
    let opened = d.open().unwrap();
    assert_eq!(opened.entries.len(), 1);
    assert_eq!(lines(&d.primary()), lines(&d.second()));
    assert!(
        opened.notes.iter().any(|n| n.contains("torn")),
        "{:?}",
        opened.notes
    );
}

// --- The two locations ------------------------------------------------------

#[test]
fn two_copies_on_one_device_are_refused() {
    let d = dir("one-device");
    let err = open(&d.primary(), &d.second())
        .err()
        .expect("one device must be refused");
    assert!(err.0.contains("same device"), "{err}");
    assert!(!d.primary().exists() && !d.second().exists());
}

#[test]
fn a_location_that_does_not_exist_is_refused() {
    let d = dir("no-dir");
    let err = open(&d.primary(), &d.0.join("absent/ledger"))
        .err()
        .expect("a missing location must be refused");
    assert!(err.0.contains("absent"), "{err}");
}

#[test]
fn a_link_in_place_of_a_copy_is_refused() {
    let d = dir("link");
    fs::write(d.0.join("elsewhere"), "").unwrap();
    std::os::unix::fs::symlink(d.0.join("elsewhere"), d.second()).unwrap();
    assert!(d.open().is_err());
}

#[test]
fn both_copies_are_owner_only() {
    // Set at every start, and read back after setting (see `owner_only`;
    // a filesystem that ignores modes cannot be made here to test the
    // refusal).
    let d = dir("modes");
    written(&d, 1);
    fs::set_permissions(d.second(), fs::Permissions::from_mode(0o644)).unwrap();
    drop(d.open().unwrap());
    for p in [d.primary(), d.second()] {
        let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{}", p.display());
    }
}

#[test]
fn a_second_opener_is_refused() {
    let d = dir("lock");
    let _first = d.open().unwrap();
    let err = d.open().err().expect("a second opener must be refused");
    assert!(err.0.contains("in use"), "{err}");
}

// --- Logs -------------------------------------------------------------------

#[test]
fn debug_never_shows_a_record_s_contents() {
    // `{:?}` of a record or entry may reach a log; it shows kinds only.
    let d = dir("debug");
    let entry = written(&d, 1).remove(0);
    let shown = format!("{entry:?} {:?}", entry.records);
    for kind in ["Binding", "Acceptance", "Pass"] {
        assert!(shown.contains(kind), "{shown}");
    }
    for secret in ["did:plc", "acct-", &format!("{:064x}", 0)] {
        assert!(!shown.contains(secret), "{shown}");
    }
}

// --- RFD 0023: the genesis and account records ------------------------------

const INSTANCE: &str = "inst-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ACCOUNT: &str = "acct-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn genesis_record() -> Record {
    Record::Genesis {
        instance: INSTANCE.into(),
        test_instance: TEST_INSTANCE_MARK.into(),
    }
}

fn account_record() -> Record {
    Record::Account {
        account: ACCOUNT.into(),
        label: "a".into(),
        anchor: ANCHOR_LOCAL.into(),
        for_: FOR_PROJECT_SESSIONS.into(),
        terms: "1".into(),
    }
}

#[test]
fn the_marks_are_as_rfd_0023_names_them() {
    // U1, U2, U7: the words the ledger carries.
    assert_eq!(TEST_INSTANCE_MARK, "project-sessions");
    assert_eq!(ANCHOR_LOCAL, "local");
    assert_eq!(FOR_PROJECT_SESSIONS, "project-sessions");
}

#[test]
fn a_known_genesis_and_account_have_their_known_lines_and_sums() {
    // Fixed bytes, and sums computed outside this code (`shasum -a 256` of
    // the previous sum, a newline and the body), as for a binding above. A
    // renamed or reordered field changes the bytes, and fails here.
    let genesis = Entry {
        seq: 0,
        time: 1_765_000_000,
        records: vec![genesis_record()],
        sum: checksum(GENESIS, 0, 1_765_000_000, &[genesis_record()]),
    };
    assert_eq!(
        genesis.sum,
        "8386ac8a862ce8ad8fda6cbcb4823eb2c341609869d76913cb14c81be3470ae5"
    );
    assert_eq!(
        line(&genesis),
        r#"{"seq":0,"time":1765000000,"records":[{"kind":"genesis","instance":"inst-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","test_instance":"project-sessions"}],"sum":"8386ac8a862ce8ad8fda6cbcb4823eb2c341609869d76913cb14c81be3470ae5"}"#
    );
    let account = Entry {
        seq: 1,
        time: 1_765_000_001,
        records: vec![account_record()],
        sum: checksum(&genesis.sum, 1, 1_765_000_001, &[account_record()]),
    };
    assert_eq!(
        account.sum,
        "e2a512774b513e7121c897ca159c226369abec48af265c1c17cba43af4fdd99a"
    );
    assert_eq!(
        line(&account),
        r#"{"seq":1,"time":1765000001,"records":[{"kind":"account","account":"acct-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","label":"a","anchor":"local","for":"project-sessions","terms":"1"}],"sum":"e2a512774b513e7121c897ca159c226369abec48af265c1c17cba43af4fdd99a"}"#
    );
    // And a ledger holding them opens, entry for entry.
    let d = dir("known-0023");
    write_lines(&d.primary(), &[line(&genesis), line(&account)]);
    write_lines(&d.second(), &[line(&genesis), line(&account)]);
    assert_eq!(d.open().unwrap().entries, vec![genesis, account]);
}

#[test]
fn for_is_written_as_for() {
    let json = serde_json::to_string(&account_record()).unwrap();
    assert!(json.contains(r#""for":"project-sessions""#), "{json}");
    assert!(!json.contains("for_"), "{json}");
    // And read back from it.
    let back: Record = serde_json::from_str(&json).unwrap();
    assert_eq!(back, account_record());
    assert!(
        serde_json::from_str::<Record>(
            r#"{"kind":"account","account":"a","label":"a","anchor":"local","for_":"project-sessions","terms":"1"}"#
        )
        .is_err()
    );
}

#[test]
fn an_unknown_field_in_a_genesis_or_account_is_refused() {
    for json in [
        r#"{"kind":"genesis","instance":"i","test_instance":"project-sessions","did":"x"}"#,
        r#"{"kind":"account","account":"a","label":"a","anchor":"local","for":"project-sessions","terms":"1","did":"x"}"#,
        // And a missing one.
        r#"{"kind":"genesis","instance":"i"}"#,
        r#"{"kind":"account","account":"a","label":"a","anchor":"local","terms":"1"}"#,
    ] {
        assert!(serde_json::from_str::<Record>(json).is_err(), "{json}");
    }
}

#[test]
fn debug_of_a_genesis_or_account_shows_the_kind_only() {
    let shown = format!("{:?} {:?}", genesis_record(), account_record());
    assert_eq!(shown, "Genesis { .. } Account { .. }");
    for value in [INSTANCE, ACCOUNT, "project-sessions", "local"] {
        assert!(!shown.contains(value), "{shown}");
    }
}

// --- A marked ledger as `main`'s tests write it (#46, adapted) --------------
//
// Before RFD 0023's code reached `main`, these tests pinned that a build
// without it refuses `genesis` and `account` as unknown kinds. Now both are
// kinds, so a marked ledger opens and replays, and it is `serve` that refuses it
// by name without `--test-instance` (`crates/downdelving/tests/marked.rs`).
// What stays pinned here: the wire form an older build refuses is the one
// this build writes, a marked ledger is shown as marked before anything is
// changed, and a torn genesis is never cut away.

/// The genesis record a scratch test instance's ledger begins with (RFD
/// 0023 U2), in its wire form. The instance id is made up.
const GENESIS_RECORD: &str = r#"{"kind":"genesis","instance":"inst-abcdefghijklmnopqrstuvwxyz234567","test_instance":"project-sessions"}"#;

/// A project account's creation record (RFD 0023 U1), in its wire form,
/// with the label of the controller's ruling 3. The account id is made up.
const ACCOUNT_RECORD: &str = r#"{"kind":"account","account":"acct-abcdefghijklmnopqrstuvwxyz234567","label":"a","anchor":"local","for":"project-sessions","terms":"1"}"#;

/// A second project account, with its own id and label.
const ACCOUNT_RECORD_B: &str = r#"{"kind":"account","account":"acct-bbcdefghijklmnopqrstuvwxyz234567","label":"b","anchor":"local","for":"project-sessions","terms":"1"}"#;

/// Lines for entries holding `records`, each a list of records' JSON as
/// written, numbered from `seq` and chained by hand from `prev` exactly as
/// [`checksum`] chains them. On `main` this builds a ledger holding a kind
/// that `Record` cannot represent; here it builds one exactly as `main`'s
/// tests do, so the two branches are pinned on the same bytes.
fn chained_by_hand(prev: &str, seq: usize, records: &[&[&str]]) -> Vec<String> {
    let mut prev = prev.to_string();
    let mut out = Vec::new();
    for (i, recs) in records.iter().enumerate() {
        let seq = seq + i;
        let body = format!(
            r#"{{"seq":{seq},"time":{},"records":[{}]"#,
            1_765_000_000 + seq,
            recs.join(",")
        );
        let sum: String = Sha256::digest(format!("{prev}\n{body}}}").as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        out.push(format!(r#"{body},"sum":"{sum}"}}"#));
        prev = sum;
    }
    out
}

#[test]
fn chaining_by_hand_matches_what_the_ledger_writes() {
    // `chained_by_hand` must build exactly what `append` writes, or a marked
    // ledger's refusal below could come from its form or chain, not its kind.
    let d = dir("by-hand");
    let mut opened = d.open().unwrap();
    for seq in 0..2u64 {
        opened
            .ledger
            .append(1_765_000_000 + seq, vec![binding(seq as u32)])
            .unwrap();
    }
    drop(opened);
    let json: Vec<String> = (0..2)
        .map(|n| String::from_utf8(to_json(&binding(n))).unwrap())
        .collect();
    let by_hand = chained_by_hand(GENESIS, 0, &[&[json[0].as_str()], &[json[1].as_str()]]);
    assert_eq!(by_hand, lines(&d.primary()));
}

#[test]
fn a_marked_ledger_opens_unchanged_and_shows_its_mark() {
    // The bytes an older build refuses as unknown kinds are this build's
    // records, byte for byte.
    for record in [GENESIS_RECORD, ACCOUNT_RECORD, ACCOUNT_RECORD_B] {
        let parsed: Record = serde_json::from_str(record).unwrap();
        assert_eq!(to_json(&parsed), record.as_bytes());
    }
    let ledger = chained_by_hand(
        GENESIS,
        0,
        &[&[GENESIS_RECORD], &[ACCOUNT_RECORD, ACCOUNT_RECORD_B]],
    );
    let d = dir("marked");
    write_lines(&d.primary(), &ledger);
    write_lines(&d.second(), &ledger);
    let before = [
        fs::read(d.primary()).unwrap(),
        fs::read(d.second()).unwrap(),
    ];
    // Shown as marked by the look that changes nothing.
    let looked = check_unopened(&d.primary()).unwrap();
    assert!(looked.is_marked() && !looked.torn_genesis);
    // It opens with nothing to mend, and replays as a test instance's.
    let opened = d.open().unwrap();
    assert!(opened.notes.is_empty());
    assert!(is_marked(&opened.entries));
    let e =
        crate::enrolment::Enrolment::start(opened.ledger, &opened.entries, 1_766_000_000).unwrap();
    assert_eq!(e.instance(), Some("inst-abcdefghijklmnopqrstuvwxyz234567"));
    assert_eq!(e.project_accounts().len(), 2);
    drop(e);
    assert_eq!(
        [
            fs::read(d.primary()).unwrap(),
            fs::read(d.second()).unwrap()
        ],
        before
    );
    // An ordinary ledger is not marked.
    let d = dir("unmarked");
    let entries = written(&d, 2);
    assert!(!is_marked(&entries));
}

#[test]
fn a_project_account_in_an_unmarked_ledger_replays_unmarked() {
    // RFD 0022 S6: an `account` record after an ordinary entry opens as a
    // ledger entry and replays, as a served world's project account; the
    // ledger stays unmarked.
    let d = dir("account-later");
    let first = written(&d, 1).remove(0);
    let mut ls = lines(&d.primary());
    ls.extend(chained_by_hand(&first.sum, 1, &[&[ACCOUNT_RECORD]]));
    write_lines(&d.primary(), &ls);
    write_lines(&d.second(), &ls);
    let opened = d.open().unwrap();
    assert!(!is_marked(&opened.entries));
    let e =
        crate::enrolment::Enrolment::start(opened.ledger, &opened.entries, 1_766_000_000).unwrap();
    assert_eq!(e.instance(), None);
    assert_eq!(e.project_accounts().len(), 1);
}

// --- A ledger `serve` does not open (RFD 0023 J1) ---------------------------

#[test]
fn an_unopened_ledger_is_checked_and_left_alone() {
    let d = dir("unopened");
    // Nothing there: nothing to refuse.
    assert_eq!(check_unopened(&d.primary()), Ok(Look::default()));
    // A whole ledger of known kinds passes, unchanged and unlocked.
    let entries = written(&d, 2);
    let before = fs::read(d.primary()).unwrap();
    let look = check_unopened(&d.primary()).unwrap();
    assert_eq!(look.entries, entries);
    assert!(!look.is_marked());
    assert_eq!(fs::read(d.primary()).unwrap(), before);
    drop(d.open().unwrap());
}

#[test]
fn an_unopened_ledger_that_is_not_whole_is_refused() {
    // On `main` a marked ledger is among these. Here it is whole, and
    // `a_marked_ledger_opens_unchanged_and_shows_its_mark` shows it marked;
    // a torn one is shown as marked in
    // `a_marked_ledger_with_no_final_newline_is_not_cut_away`.
    let d = dir("unopened-bad");
    let ordinary = {
        written(&d, 2);
        lines(&d.primary())
    };
    let torn = format!("{}\n{}", ordinary[0], &ordinary[1][..20]);
    let gap = format!("{}\n", ordinary[1]);
    let cases: [(&str, Vec<u8>, &str); 4] = [
        (
            "garbage",
            b"not json\n".to_vec(),
            "line 1 is not a ledger entry",
        ),
        ("torn", torn.into_bytes(), "torn line"),
        ("gap", gap.into_bytes(), "a gap"),
        (
            "binary",
            vec![0xff, 0xfe, b'\n'],
            "line 1 is not a ledger entry",
        ),
    ];
    for (what, bytes, why) in cases {
        fs::write(d.primary(), &bytes).unwrap();
        let err = check_unopened(&d.primary())
            .err()
            .unwrap_or_else(|| panic!("{what} must be refused"));
        assert!(err.0.contains(why), "{what}: {err}");
        assert!(err.0.contains("stays shut"), "{what}: {err}");
        assert!(!err.0.contains("inst-"), "{what}: {err}");
        assert_eq!(fs::read(d.primary()).unwrap(), bytes, "{what}");
    }
    // A link, even to a whole ledger, and a directory.
    fs::remove_file(d.primary()).unwrap();
    std::os::unix::fs::symlink(d.second(), d.primary()).unwrap();
    assert!(check_unopened(&d.primary()).is_err());
    fs::remove_file(d.primary()).unwrap();
    fs::create_dir(d.primary()).unwrap();
    assert!(check_unopened(&d.primary()).is_err());
}

// --- A torn line is not cut if it may be a mark (RFD 0023 J1) ---------------

#[test]
fn the_known_kinds_are_record_s_kinds() {
    // Adding a `Record` kind fails to build here until it is listed.
    fn kind_of(r: &Record) -> &'static str {
        match r {
            Record::Binding { .. } => "binding",
            Record::Acceptance { .. } => "acceptance",
            Record::Pass { .. } => "pass",
            Record::Revocation { .. } => "revocation",
            Record::Genesis { .. } => "genesis",
            Record::Account { .. } => "account",
        }
    }
    let mut records = enrolment(0);
    records.push(Record::Revocation {
        hash_fn: PASS_HASH_FN.into(),
        hash: format!("{:064x}", 0),
    });
    records.push(serde_json::from_str(GENESIS_RECORD).unwrap());
    records.push(serde_json::from_str(ACCOUNT_RECORD).unwrap());
    let mut kinds: Vec<&str> = records.iter().map(kind_of).collect();
    for r in &records {
        let json: serde_json::Value = serde_json::from_slice(&to_json(r)).unwrap();
        assert_eq!(json["kind"], kind_of(r));
    }
    kinds.sort_unstable();
    let mut known = KNOWN_KINDS.to_vec();
    known.sort_unstable();
    assert_eq!(kinds, known);
}

#[test]
fn a_marked_ledger_with_no_final_newline_is_not_cut_away() {
    // The adversarial review's case on #46: a marked ledger whose only entry
    // is the genesis record, complete but for its newline in both copies.
    // Cutting it as torn would leave an empty, unmarked ledger, and serve.
    // `genesis` is a kind here, and a torn genesis is still never cut.
    let marked = chained_by_hand(GENESIS, 0, &[&[GENESIS_RECORD]]);
    let d = dir("marked-unended");
    for torn in [&marked[0][..], &marked[0][..marked[0].len() - 30]] {
        fs::write(d.primary(), torn.as_bytes()).unwrap();
        fs::write(d.second(), torn.as_bytes()).unwrap();
        let err = d.open().err().expect("a marked ledger must not open");
        assert!(err.0.contains("test instance"), "{err}");
        assert!(err.0.contains("is not cut"), "{err}");
        assert!(err.0.contains("stays shut"), "{err}");
        assert!(!err.0.contains("inst-"), "{err}");
        for copy in [d.primary(), d.second()] {
            assert_eq!(fs::read(&copy).unwrap(), torn.as_bytes());
        }
        // The look that changes nothing shows it as a marked ledger, so
        // that plain `serve` refuses it by name.
        let look = check_unopened(&d.primary()).unwrap();
        assert!(look.torn_genesis && look.is_marked());
        assert!(look.entries.is_empty());
    }
}

#[test]
fn a_torn_line_showing_a_kind_this_server_does_not_know_is_not_cut() {
    // After one ordinary entry, a last line torn at points that show an
    // unknown kind, or a kind not in the form this module writes.
    let d = dir("torn-kinds");
    let first = written(&d, 1).remove(0);
    let whole = fs::read(d.primary()).unwrap();
    let marked = chained_by_hand(&first.sum, 1, &[&[GENESIS_RECORD]]).remove(0);
    let at = marked.find(r#""kind":"#).unwrap();
    let tails = [
        marked.clone(),                                         // complete, no newline
        marked[..at + 14].to_string(),                          // `"kind":"genes`
        marked[..at + 9].to_string(),                           // `"kind":"g`
        format!("{}\"kind\": \"genesis\"", &marked[..at]),      // a space
        format!("{}\"kind\":\"gen\\u0065sis\"", &marked[..at]), // an escape
        format!("{}\"kind\":\"pass\"}},{{\"kind\":\"deed\"", &marked[..at]),
    ];
    for tail in tails {
        let mut bytes = whole.clone();
        bytes.extend_from_slice(tail.as_bytes());
        fs::write(d.primary(), &bytes).unwrap();
        fs::write(d.second(), &whole).unwrap();
        let err = d
            .open()
            .err()
            .unwrap_or_else(|| panic!("must not cut {tail:?}"));
        assert!(err.0.contains("is not cut"), "{tail}: {err}");
        assert_eq!(fs::read(d.primary()).unwrap(), bytes, "{tail}");
        assert_eq!(fs::read(d.second()).unwrap(), whole, "{tail}");
    }
    // Torn where it shows only known kinds, or none yet, it is cut as before;
    // so is one torn right after `"kind":"`, at `at + 8`, which after a
    // whole entry is no mark (the review of #79).
    let ordinary = line(&Entry {
        seq: 1,
        time: 2,
        records: enrolment(1),
        sum: checksum(&first.sum, 1, 2, &enrolment(1)),
    });
    let at = ordinary.find(r#""kind":"#).unwrap();
    for cut in [
        at - 3,
        at + 2,
        at + 7,
        at + 8,
        at + 10,
        at + 17,
        ordinary.len(),
    ] {
        let mut bytes = whole.clone();
        bytes.extend_from_slice(&ordinary.as_bytes()[..cut]);
        fs::write(d.primary(), &bytes).unwrap();
        fs::write(d.second(), &whole).unwrap();
        let opened = d.open().unwrap_or_else(|e| panic!("cut at {cut}: {e}"));
        assert_eq!(opened.entries.len(), 1);
        drop(opened);
        assert_eq!(fs::read(d.primary()).unwrap(), whole);
    }
}

#[test]
fn an_ordinary_entry_torn_at_any_byte_after_entry_0_is_cut() {
    // The review of #79: a line torn right after `"kind":"` shows an empty
    // kind, the start of every kind, `genesis` among them. After a whole
    // entry it cannot be a test instance's mark, which stands alone in
    // entry 0, so it is cut as any torn line is; it used to keep the server
    // shut, and plain `serve` called the directory a test instance's.
    //
    // The review of #80, I1: an account labelled `kind` shows the string
    // `"kind"` as a value; it used to be taken for a record's kind not in
    // the form this server writes, and kept the server shut at every cut
    // after the label. It is cut as any torn line is.
    let d = dir("torn-every-byte");
    let first = written(&d, 1).remove(0);
    let whole = fs::read(d.primary()).unwrap();
    let labelled_kind = vec![Record::Account {
        account: ACCOUNT.into(),
        label: "kind".into(),
        anchor: ANCHOR_LOCAL.into(),
        for_: FOR_PROJECT_SESSIONS.into(),
        terms: "1".into(),
    }];
    for records in [enrolment(1), labelled_kind] {
        let ordinary = line(&Entry {
            seq: 1,
            time: 2,
            sum: checksum(&first.sum, 1, 2, &records),
            records,
        });
        assert!(ordinary.matches(r#""kind""#).count() > 1);
        every_cut_is_cut(&d, &first, &whole, &ordinary);
    }
}

/// Appends `ordinary` to the whole ledger `whole`, torn at every byte, and
/// checks that each is cut back to `first`.
fn every_cut_is_cut(d: &Dir, first: &Entry, whole: &[u8], ordinary: &str) {
    for cut in 1..=ordinary.len() {
        let mut bytes = whole.to_vec();
        bytes.extend_from_slice(&ordinary.as_bytes()[..cut]);
        fs::write(d.primary(), &bytes).unwrap();
        fs::write(d.second(), whole).unwrap();
        let looked = look_copies(&d.primary(), &d.second())
            .unwrap_or_else(|e| panic!("look, cut at {cut}: {e}"));
        assert!(!looked.look.is_marked(), "cut at {cut}");
        drop(looked);
        let opened = d.open().unwrap_or_else(|e| panic!("cut at {cut}: {e}"));
        assert_eq!(opened.entries, vec![first.clone()], "cut at {cut}");
        drop(opened);
        assert_eq!(fs::read(d.primary()).unwrap(), whole, "cut at {cut}");
        assert_eq!(fs::read(d.second()).unwrap(), whole, "cut at {cut}");
    }
}

#[test]
fn an_ordinary_entry_0_torn_right_after_a_kind_key_is_not_cut() {
    // As designed (RFD 0023 J1): a torn entry 0 whose first record shows an
    // empty kind may be a genesis record, so it is shown as one and never
    // cut. A mark stands alone in entry 0 (U2), so once a whole kind has
    // been seen, an empty kind after it is no mark (the review of #80, I2).
    // Torn anywhere else, an ordinary entry 0 is cut.
    let d = dir("torn-entry-0");
    let ordinary = line(&Entry {
        seq: 0,
        time: 1,
        records: enrolment(0),
        sum: checksum(GENESIS, 0, 1, &enrolment(0)),
    });
    assert!(ordinary.matches(r#""kind":""#).count() > 1);
    let only = ordinary.find(r#""kind":""#).unwrap() + r#""kind":""#.len();
    for cut in 1..=ordinary.len() {
        let torn = &ordinary.as_bytes()[..cut];
        fs::write(d.primary(), torn).unwrap();
        fs::write(d.second(), b"").unwrap();
        let looked = look_copies(&d.primary(), &d.second())
            .unwrap_or_else(|e| panic!("look, cut at {cut}: {e}"));
        if cut == only {
            assert!(looked.look.torn_genesis, "cut at {cut}");
            let err = looked
                .open()
                .err()
                .expect("a possible genesis is never cut");
            assert!(err.0.contains("is not cut"), "cut at {cut}: {err}");
            assert_eq!(fs::read(d.primary()).unwrap(), torn, "cut at {cut}");
        } else {
            assert!(!looked.look.is_marked(), "cut at {cut}");
            let opened = looked
                .open()
                .unwrap_or_else(|e| panic!("cut at {cut}: {e}"));
            assert!(opened.entries.is_empty(), "cut at {cut}");
            drop(opened);
            assert_eq!(fs::read(d.primary()).unwrap(), b"", "cut at {cut}");
        }
    }
}

#[test]
fn a_forged_kind_key_is_refused_in_entry_0_and_after_it() {
    // Server issues #82 M-a and #84 W1: a `"kind"` key with whitespace
    // before or after its colon, or spelled with an escape, is in no form
    // this server writes, whole or torn, so a torn line showing one is not
    // cut: whatever kind it names, known or not, `genesis` or not, and
    // whether the line would be entry 0 or come after a whole entry.
    let keys = [
        r#""kind"	:"#,          // a tab before the colon
        r#""kind" :"#,          // a space before the colon
        r#""kind": "#,          // a space after it
        r#""kind"	 	:"#,        // several
        r#""\u006bind":"#,      // an escaped key
        r#""\u006Bind":"#,      // with an uppercase hex digit
        r#""k\u0069n\u0064":"#, // escapes in the middle
        r#""\u006bind" :"#,     // both
        r#""kind\q":"#,         // an escape JSON does not allow
    ];
    let values = [
        "",
        r#"""#,
        r#""g"#,
        r#""genesis""#,
        r#""binding""#,
        r#""bind"#,
        r#""zzz-new""#,
        r#""zzz"#,
    ];
    let d = dir("forged-kind");
    written(&d, 1);
    let whole = fs::read(d.primary()).unwrap();
    let mut forged = Vec::new();
    for key in keys {
        for value in values {
            forged.push(format!("{key}{value}"));
        }
        // The key alone, with nothing after it, where the line may be torn
        // before its colon.
        forged.push(key.trim_end_matches([':', ' ', '\t']).to_string());
    }
    // The plain key alone is no forgery and passes; drop it.
    forged.retain(|f| f != r#""kind""#);
    for form in &forged {
        for (prefix, entry_0) in [
            (r#"{"seq":0,"time":1,"records":[{"#, true),
            (r#"{"seq":1,"time":2,"records":[{"#, false),
            // After a whole kind in the same entry, where an empty kind is
            // no mark (I2), a forged key is still refused.
            (
                r#"{"seq":0,"time":1,"records":[{"kind":"binding","account":"a"},{"#,
                true,
            ),
        ] {
            let tail = format!("{prefix}{form}");
            let mut bytes = if entry_0 { Vec::new() } else { whole.clone() };
            bytes.extend_from_slice(tail.as_bytes());
            let other = if entry_0 { Vec::new() } else { whole.clone() };
            fs::write(d.primary(), &bytes).unwrap();
            fs::write(d.second(), &other).unwrap();
            let err = d
                .open()
                .err()
                .unwrap_or_else(|| panic!("must not cut {tail:?}"));
            assert!(err.0.contains("is not cut"), "{tail}: {err}");
            assert!(err.0.contains("stays shut"), "{tail}: {err}");
            assert_eq!(fs::read(d.primary()).unwrap(), bytes, "{tail}");
            assert_eq!(fs::read(d.second()).unwrap(), other, "{tail}");
            // In entry 0 the look that changes nothing never shows it as a
            // mark: it is refused as a forged form, not as a torn genesis.
            if entry_0 {
                let err = look_copies(&d.primary(), &d.second())
                    .err()
                    .unwrap_or_else(|| panic!("look must refuse {tail}"));
                assert!(err.0.contains("not in the form"), "{tail}: {err}");
            }
        }
    }
    // The same forms in the second copy, after a whole entry, are refused
    // too.
    let tail = format!(r#"{{"seq":1,"time":2,"records":[{{{}"#, r#""kind" :"pass""#);
    let mut bytes = whole.clone();
    bytes.extend_from_slice(tail.as_bytes());
    fs::write(d.primary(), &whole).unwrap();
    fs::write(d.second(), &bytes).unwrap();
    let err = d.open().err().expect("a forged key in the second copy");
    assert!(err.0.contains("the second copy"), "{err}");
    assert!(err.0.contains("not in the form"), "{err}");
}

#[test]
fn a_kind_value_or_a_kind_in_a_string_still_passes() {
    // What W1's refusal must not reach (the review of #80, I1): `"kind"` as
    // a value, followed by `,`, `}` or `]`, whitespace before it included,
    // and `kind` inside a string, escaped quotes and all. The plain key
    // torn before or right after its colon shows nothing yet, and passes.
    let d = dir("kind-value");
    let first = written(&d, 1).remove(0);
    let whole = fs::read(d.primary()).unwrap();
    for tail in [
        r#"{"seq":1,"time":2,"records":[{"kind":"account","label":"kind","#,
        r#"{"seq":1,"time":2,"records":[{"kind":"account","label":"kind"}"#,
        r#"{"seq":1,"time":2,"records":[{"kind":"account","label":"kind" ,"#,
        r#"{"seq":1,"time":2,"records":[{"kind":"account","label":"kind"]"#,
        r#"{"seq":1,"time":2,"records":[{"kind":"account","label":"\u006bind","#,
        r#"{"seq":1,"time":2,"records":[{"kind":"account","label":"a\"kind\" :\"zzz\"","#,
        r#"{"seq":1,"time":2,"records":[{"kind":"account","label":"kind"#,
        r#"{"seq":1,"time":2,"records":[{"kind":"account","label":"kind""#,
        r#"{"seq":1,"time":2,"records":[{"kind""#,
        r#"{"seq":1,"time":2,"records":[{"kind":"#,
    ] {
        let mut bytes = whole.clone();
        bytes.extend_from_slice(tail.as_bytes());
        fs::write(d.primary(), &bytes).unwrap();
        fs::write(d.second(), &whole).unwrap();
        let opened = d.open().unwrap_or_else(|e| panic!("{tail}: {e}"));
        assert_eq!(opened.entries, vec![first.clone()], "{tail}");
        drop(opened);
        assert_eq!(fs::read(d.primary()).unwrap(), whole, "{tail}");
    }
}

#[test]
fn an_entry_with_escaped_labels_torn_at_any_byte_is_cut() {
    // The liveness half of W1: this server's writer escapes `"`, `\` and
    // control characters in a value, and nothing in a key, and puts no
    // whitespace outside a string. A label that makes it write each of
    // those escapes, `kind` spelled among them, is cut wherever its entry
    // is torn, as any line a crash leaves is.
    let d = dir("escaped-labels");
    let first = written(&d, 1).remove(0);
    let whole = fs::read(d.primary()).unwrap();
    for label in [
        "kind\"",
        "\"kind\"",
        "\"kind\":\"zzz\"",
        "k\\ind",
        "kind\u{1}\t\n",
        "\\\"kind\\\" :",
        "kínd ",
    ] {
        let records = vec![Record::Account {
            account: ACCOUNT.into(),
            label: label.into(),
            anchor: ANCHOR_LOCAL.into(),
            for_: FOR_PROJECT_SESSIONS.into(),
            terms: "1".into(),
        }];
        let ordinary = line(&Entry {
            seq: 1,
            time: 2,
            sum: checksum(&first.sum, 1, 2, &records),
            records,
        });
        assert!(!ordinary.contains(' ') || label.contains(' '), "{ordinary}");
        every_cut_is_cut(&d, &first, &whole, &ordinary);
    }
}

#[test]
fn an_unopened_torn_ledger_says_how_to_mend_it() {
    let d = dir("unopened-torn");
    written(&d, 1);
    let mut bytes = fs::read(d.primary()).unwrap();
    bytes.extend_from_slice(br#"{"seq":1,"ti"#);
    fs::write(d.primary(), &bytes).unwrap();
    let err = check_unopened(&d.primary()).unwrap_err();
    assert!(err.0.contains("torn line"), "{err}");
    assert!(err.0.contains("ledger.second"), "{err}");
}

// --- Looking before opening (RFD 0023 B2: decide before change) -------------

#[test]
fn a_look_changes_nothing_and_shows_what_open_would_replay() {
    let d = dir("look");
    written(&d, 2);
    // The second copy one entry behind, its mode wide, and a torn line in
    // the first: everything `open` would mend.
    let full = lines(&d.second());
    write_lines(&d.second(), &full[..1]);
    fs::set_permissions(d.second(), fs::Permissions::from_mode(0o644)).unwrap();
    let mut first = fs::read(d.primary()).unwrap();
    first.extend_from_slice(br#"{"seq":2,"ti"#);
    fs::write(d.primary(), &first).unwrap();
    let before = (
        fs::read(d.primary()).unwrap(),
        fs::read(d.second()).unwrap(),
    );

    let looked = look_copies(&d.primary(), &d.second()).unwrap();
    assert_eq!(looked.look.entries.len(), 2);
    assert!(!looked.look.is_marked());
    assert_eq!(looked.look.instance(), None);
    assert_eq!(
        (
            fs::read(d.primary()).unwrap(),
            fs::read(d.second()).unwrap()
        ),
        before
    );
    // While looked at, the copies are held: a second server stops here.
    assert!(look_copies(&d.primary(), &d.second()).is_err());
    // Opening what was looked at mends it, as `open` would.
    let opened = looked.open().unwrap();
    assert_eq!(opened.entries.len(), 2);
    assert_eq!(opened.notes.len(), 2, "{:?}", opened.notes);
}

#[test]
fn a_look_finds_nothing_where_there_is_nothing_and_creates_nothing() {
    let d = dir("look-none");
    let looked = look_copies(&d.primary(), &d.second()).unwrap();
    assert_eq!(looked.look, Look::default());
    assert!(!d.primary().exists() && !d.second().exists());
    drop(looked.open().unwrap());
    assert!(d.primary().exists() && d.second().exists());
}

#[test]
fn a_look_shows_a_marked_ledger_and_its_instance() {
    let ledger = chained_by_hand(
        GENESIS,
        0,
        &[&[GENESIS_RECORD], &[ACCOUNT_RECORD, ACCOUNT_RECORD_B]],
    );
    let d = dir("look-marked");
    write_lines(&d.primary(), &ledger);
    write_lines(&d.second(), &ledger[..1]);
    let looked = look_copies(&d.primary(), &d.second()).unwrap();
    assert!(looked.look.is_marked());
    assert_eq!(
        looked.look.instance(),
        Some("inst-abcdefghijklmnopqrstuvwxyz234567")
    );
    assert_eq!(looked.look.entries.len(), 2, "the longer copy's");
}

#[test]
fn a_look_shows_a_torn_genesis_which_open_never_cuts() {
    let marked = chained_by_hand(GENESIS, 0, &[&[GENESIS_RECORD]]);
    let d = dir("look-torn");
    // In the first copy only: the second never got it.
    fs::write(d.primary(), &marked[0].as_bytes()[..60]).unwrap();
    fs::write(d.second(), b"").unwrap();
    let looked = look_copies(&d.primary(), &d.second()).unwrap();
    assert!(looked.look.torn_genesis && looked.look.is_marked());
    assert_eq!(looked.look.instance(), None);
    let err = looked.open().err().expect("a torn genesis is never cut");
    assert!(err.0.contains("test instance"), "{err}");
    assert_eq!(fs::read(d.primary()).unwrap(), &marked[0].as_bytes()[..60]);
    assert_eq!(fs::read(d.second()).unwrap(), b"");
}

#[test]
fn a_genesis_anywhere_marks_a_look() {
    // Replay holds a genesis to entry 0; the look that refuses plain
    // `serve` fails closed and counts one anywhere.
    let d = dir("look-later");
    let first = written(&d, 1).remove(0);
    let mut ls = lines(&d.primary());
    ls.extend(chained_by_hand(&first.sum, 1, &[&[GENESIS_RECORD]]));
    write_lines(&d.primary(), &ls);
    write_lines(&d.second(), &ls);
    let looked = look_copies(&d.primary(), &d.second()).unwrap();
    assert!(looked.look.is_marked());
    assert_eq!(looked.look.instance(), None, "not alone in entry 0");
}

#[test]
fn the_first_entry_is_read_without_change() {
    let d = dir("first");
    assert_eq!(first_entry(&d.primary()), Ok(FirstEntry::None));
    fs::write(d.primary(), b"").unwrap();
    assert_eq!(first_entry(&d.primary()), Ok(FirstEntry::None));
    let marked = chained_by_hand(GENESIS, 0, &[&[GENESIS_RECORD], &[ACCOUNT_RECORD]]);
    write_lines(&d.primary(), &marked);
    assert_eq!(
        first_entry(&d.primary()),
        Ok(FirstEntry::Genesis(
            "inst-abcdefghijklmnopqrstuvwxyz234567".into()
        ))
    );
    fs::write(d.primary(), &marked[0].as_bytes()[..50]).unwrap();
    assert_eq!(first_entry(&d.primary()), Ok(FirstEntry::TornGenesis));
    let before = fs::read(d.primary()).unwrap();
    assert_eq!(fs::read(d.primary()).unwrap(), before);
    fs::remove_file(d.primary()).unwrap();
    written(&d, 2);
    assert_eq!(first_entry(&d.primary()), Ok(FirstEntry::Other));
    // A first line not chained from the start, and a link, are refused.
    write_lines(&d.primary(), &marked[1..]);
    assert!(first_entry(&d.primary()).is_err());
    fs::remove_file(d.primary()).unwrap();
    std::os::unix::fs::symlink(d.second(), d.primary()).unwrap();
    assert!(first_entry(&d.primary()).is_err());
}
