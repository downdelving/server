//! The ledger (RFD 0006, P32 and A6; RFD 0019, M14 and M17 step 1).
//!
//! Permanent records are kept in an append-only file, the *ledger*, written in
//! two places before the caller replies: a copy in the data directory, and a
//! *second copy* at the second location, which must be on a different device
//! so that one failure does not take the tail of both (P32). The server
//! replays the ledger at every start, not only after a restore, and where it
//! cannot show the ledger is whole it stays shut (A6): [`open`] returns every
//! entry or an error, and an error means the server does not start.
//!
//! *What it holds now.* RFD 0019 M14's records: account bindings to a DID,
//! terms acceptances, pass records and revocations (RFD 0008 I1, I2, I4, I6
//! step 5, I9). P32's other permanent records (deaths, crossings,
//! submissions, quarantines, redactions) are added as [`Record`] kinds by the
//! work that first writes them; nothing writes any record yet. Only the hash
//! of a pass is ever recorded, never the pass (RFD 0019 M2, M14). DIDs are
//! recorded, and the ledger is permanent (RFD 0008 I1), so both copies are
//! owner-only, and neither is ever written to a repository or a log.
//!
//! *Format.* One entry per line, a JSON object in exactly this form:
//!
//! ```text
//! {"seq":0,"time":1765000000,"records":[{"kind":"binding",...}],"sum":"<64 hex>"}
//! ```
//!
//! `seq` counts from 0 with no gaps. `time` is seconds since the Unix epoch by
//! the server's clock, which may be wrong (P22); the caller supplies it, as it
//! sets a pass's expiry by the same clock (M14). An entry holds one or more
//! records written together or not at all: M11's `admit` writes the binding,
//! any acceptance and the pass record as one entry. `sum` is the *chained
//! checksum* (P32): SHA-256, in lowercase hex, of the previous entry's `sum`
//! (64 zeros, [`GENESIS`], for the first), a newline, and the entry's JSON
//! without `sum`, as this module writes it. An entry therefore cannot be
//! changed, removed or moved without breaking every link after it, in the
//! copy where that happened. The chain detects accident; it is no defence
//! against a process of the server's own user, which can rewrite it whole
//! (RFD 0019 M16, M18). SHA-256 is the upstream `sha2` crate (RFD 0014 H6).
//!
//! *Whole* means, for each copy: every line parses as an entry of a known
//! kind, with no field unknown to this server; is byte for byte the form this
//! module writes; has the next `seq` (otherwise there is a *gap*); and has the
//! right checksum. The two copies must then agree entry for entry.
//!
//! *What a start mends, and what it does not.* An append writes the data
//! directory's copy, then the second, each synced, and fails if either
//! fails; after a failure the ledger refuses every write until the server is
//! restarted. So a crash or a failed write can leave only two things, and
//! [`open`] mends just these, saying so in [`Opened::notes`]:
//!
//! - a last line with no newline, torn mid-write; no reply went out for it,
//!   so it is cut off;
//! - one copy one entry behind the other; the missing entry, already checked
//!   against the chain the two copies share, is copied across. An entry
//!   refused because the second copy failed therefore takes effect at the
//!   next start. Its caller was told it failed (no pass was shown), and what
//!   it records was true when it was written, so this undoes nothing (A6).
//!
//! Anything else stays shut: a gap, a bad checksum, an unreadable line,
//! copies that disagree, copies more than one entry apart, or a missing copy
//! beside one that has entries (perhaps the second device is not mounted).
//! Mending those is for a person; this module offers no command to do it
//! (RFD 0011).
//!
//! P32 also has each snapshot record the ledger's length, and a copy shorter
//! than the snapshot beside it is not whole. There are no snapshots yet
//! (P23); the work that adds them adds that check to [`open`].
//!
//! Not yet decided here: P32 lets a quarantine or redaction proceed when only
//! the second copy fails. No such record exists yet, so every write is
//! refused when either copy fails, which is P32's rule for bindings and the
//! one M17 tests.

use std::fmt;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The `sum` the first entry is chained to.
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The hash function pass records name (RFD 0019 M14): SHA-256, the hash
/// in lowercase hex.
pub const PASS_HASH_FN: &str = "sha-256";

/// Both copies' mode.
const MODE: u32 = 0o600;

/// The copies, in the order each append writes them.
const NAMES: [&str; 2] = ["the data directory's copy", "the second copy"];

/// A failure of the ledger. Its text is for an operator's log, and holds no
/// record's contents: no DID, account or hash.
#[derive(Debug)]
pub struct LedgerError(pub String);

impl fmt::Display for LedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LedgerError {}

fn err<T>(why: impl Into<String>) -> Result<T, LedgerError> {
    Err(LedgerError(why.into()))
}

/// A permanent record (P12, P32). Accounts are the server's random
/// identifiers (RFD 0008 I1); hashes are a pass's SHA-256 in lowercase hex;
/// terms versions are as `AGENTS.md` names them, such as `"1"`. The ledger
/// checks none of these values: the caller does, before writing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Record {
    /// An account bound to a DID, at its first enrolment (RFD 0008 I2, I6
    /// step 5). One DID has at most one account and a binding is never moved
    /// (G6); the caller holds to that, from the replayed records.
    Binding { account: String, did: String },
    /// The account accepted a terms version (RFD 0008 I6 step 5, I9, I10).
    Acceptance { account: String, terms: String },
    /// A pass issued to the account (RFD 0008 I4; RFD 0019 M14): its hash,
    /// the function that made it, the terms version it carries, and its
    /// expiry in seconds since the Unix epoch, by the server's clock. Issued
    /// at the entry's `time`.
    Pass {
        account: String,
        hash_fn: String,
        hash: String,
        terms: String,
        expires: u64,
    },
    /// A pass revoked, by its hash (RFD 0008 I4; RFD 0019 M14).
    Revocation { hash_fn: String, hash: String },
}

/// One entry: records written together, with their place in the chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub seq: u64,
    pub time: u64,
    pub records: Vec<Record>,
    pub sum: String,
}

/// What the checksum covers: an entry without its `sum`.
#[derive(Serialize)]
struct Body<'a> {
    seq: u64,
    time: u64,
    records: &'a [Record],
}

fn to_json<T: Serialize>(value: &T) -> Vec<u8> {
    // These types have only string keys and plain values, which serde_json
    // always serializes.
    serde_json::to_vec(value).expect("ledger entries always serialize")
}

/// The chained checksum of an entry `seq` written at `time` with `records`,
/// after an entry whose sum is `prev` ([`GENESIS`] for the first).
pub fn checksum(prev: &str, seq: u64, time: u64, records: &[Record]) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update(b"\n");
    h.update(to_json(&Body { seq, time, records }));
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// An entry as one line of the ledger, without the newline.
fn line(entry: &Entry) -> String {
    String::from_utf8(to_json(entry)).expect("serde_json writes UTF-8")
}

/// Checks one copy's lines and returns its entries, or why it is not whole.
fn parse(text: &[u8]) -> Result<Vec<Entry>, String> {
    let mut entries: Vec<Entry> = Vec::new();
    if text.is_empty() {
        return Ok(entries);
    }
    let body = text.strip_suffix(b"\n").unwrap_or(text);
    for (n, raw) in body.split(|&b| b == b'\n').enumerate() {
        let at = format!("line {}", n + 1);
        let entry: Entry = serde_json::from_slice(raw)
            .map_err(|e| format!("{at} is not a ledger entry this server knows ({e})"))?;
        if line(&entry).as_bytes() != raw {
            return Err(format!("{at} is not in the form this server writes"));
        }
        let want = entries.len() as u64;
        if entry.seq != want {
            return Err(format!(
                "a gap: {at} should hold entry {want} and holds entry {}",
                entry.seq
            ));
        }
        let prev = entries.last().map_or(GENESIS, |e| &e.sum);
        if entry.sum != checksum(prev, entry.seq, entry.time, &entry.records) {
            return Err(format!(
                "{at}, entry {}: its checksum does not chain to the entry before",
                entry.seq
            ));
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// Where an append goes: a copy's file, or something else in tests.
pub trait Sink: Send {
    /// Appends `line` and makes it durable before returning.
    fn append(&mut self, line: &[u8]) -> io::Result<()>;
}

impl Sink for File {
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        self.write_all(line)?;
        self.sync_data()
    }
}

/// The open ledger. Appending is the only write.
pub struct Ledger {
    copies: [Box<dyn Sink>; 2],
    next_seq: u64,
    last_sum: String,
    /// Why the ledger refuses every write, once a write has failed.
    broken: Option<String>,
}

/// An opened ledger, with every entry for the caller to replay.
pub struct Opened {
    pub ledger: Ledger,
    /// Every entry, in order.
    pub entries: Vec<Entry>,
    /// What opening mended (a torn line cut, a copy caught up), for the
    /// operator's log. Holds no record's contents.
    pub notes: Vec<String>,
}

impl Ledger {
    /// Writes one entry holding `records` to both copies, the data
    /// directory's first, each synced before the next. When this returns
    /// `Ok` the entry is durable in both, as far as their storage honours a
    /// flush (P20 b), and the caller may reply. An error means the caller
    /// must act as if nothing was written (no pass shown, no binding made);
    /// the ledger then refuses every write until the server is restarted,
    /// and [`open`] decides at the next start what the copies hold.
    pub fn append(&mut self, time: u64, records: Vec<Record>) -> Result<Entry, LedgerError> {
        if let Some(why) = &self.broken {
            return err(format!(
                "the ledger refuses every write until the server is restarted: {why}"
            ));
        }
        if records.is_empty() {
            return err("a ledger entry needs at least one record");
        }
        let seq = self.next_seq;
        let sum = checksum(&self.last_sum, seq, time, &records);
        let entry = Entry {
            seq,
            time,
            records,
            sum,
        };
        let mut text = line(&entry);
        text.push('\n');
        for (name, copy) in NAMES.iter().zip(self.copies.iter_mut()) {
            if let Err(e) = copy.append(text.as_bytes()) {
                let why = format!("{name} could not be written ({e})");
                self.broken = Some(why.clone());
                return err(format!("ledger entry {seq} refused: {why}"));
            }
        }
        self.next_seq = seq + 1;
        self.last_sum.clone_from(&entry.sum);
        Ok(entry)
    }

    /// The number of entries.
    pub fn len(&self) -> u64 {
        self.next_seq
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.next_seq == 0
    }

    #[cfg(test)]
    fn set_sink(&mut self, copy: usize, sink: Box<dyn Sink>) {
        self.copies[copy] = sink;
    }
}

/// Opens the ledger: `primary` in the data directory, `second` at the second
/// location, each a file path whose directory exists. Creates both if
/// neither exists. Returns every entry, or an error, after which the server
/// must not start (A6).
///
/// The two must be on different devices (P32, which RFD 0019 M17 holds to on
/// a test instance too). This compares the `st_dev` of their directories
/// and refuses them if equal, before touching either. That catches the
/// common mistakes: both under one directory tree, or a mount point whose
/// drive is not mounted, so that the path falls through to the disk beneath.
/// It cannot prove the converse. Different `st_dev` values may still be one
/// physical disk: two partitions, two APFS volumes in one container, or
/// logical volumes on one drive. Whether the second location really is
/// another device stays a deployment fact, for whoever reviews the
/// deployment files to check (RFD 0008 I18).
pub fn open(primary: &Path, second: &Path) -> Result<Opened, LedgerError> {
    let a = location(primary)?;
    let b = location(second)?;
    if a.dev() == b.dev() {
        return err(format!(
            "the ledger's two copies, {} and {}, are on the same device; RFD 0006 P32 requires the second copy on a different device",
            primary.display(),
            second.display()
        ));
    }
    open_copies(primary, second)
}

/// The directory a copy lives in, which must exist.
fn location(path: &Path) -> Result<Metadata, LedgerError> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    match fs::metadata(dir) {
        Ok(m) if m.is_dir() => Ok(m),
        Ok(_) => err(format!(
            "the ledger's location {} is not a directory",
            dir.display()
        )),
        Err(e) => err(format!(
            "the ledger's location {} cannot be used: {e}",
            dir.display()
        )),
    }
}

/// One copy as found at start.
struct Found {
    file: File,
    text: Vec<u8>,
}

/// Opens an existing copy, without taking a link or anything but a regular
/// file, holds it locked, and reads it. `None` if there is nothing there.
fn find(path: &Path, name: &str) -> Result<Option<Found>, LedgerError> {
    let shown = path.display();
    let looked = match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() => m,
        Ok(_) => {
            return err(format!(
                "{name} of the ledger, {shown}, is not a regular file"
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return err(format!("cannot inspect {shown}: {e}")),
    };
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .open(path)
        .map_err(|e| LedgerError(format!("cannot open {shown}: {e}")))?;
    // What was opened must be what was looked at: a link put in its place
    // between the two is refused.
    let opened = file
        .metadata()
        .map_err(|e| LedgerError(format!("cannot inspect {shown}: {e}")))?;
    if (opened.dev(), opened.ino()) != (looked.dev(), looked.ino()) {
        return err(format!("{shown} changed while it was being opened"));
    }
    lock(&file, path)?;
    file.set_permissions(fs::Permissions::from_mode(MODE))
        .map_err(|e| LedgerError(format!("cannot set the mode of {shown}: {e}")))?;
    let mut text = Vec::new();
    file.read_to_end(&mut text)
        .map_err(|e| LedgerError(format!("cannot read {shown}: {e}")))?;
    Ok(Some(Found { file, text }))
}

/// Creates a missing copy, empty, and makes its name durable.
fn create(path: &Path) -> Result<Found, LedgerError> {
    let shown = path.display();
    let file = OpenOptions::new()
        .read(true)
        .append(true)
        .create_new(true)
        .mode(MODE)
        .open(path)
        .map_err(|e| LedgerError(format!("cannot create {shown}: {e}")))?;
    lock(&file, path)?;
    file.set_permissions(fs::Permissions::from_mode(MODE))
        .map_err(|e| LedgerError(format!("cannot set the mode of {shown}: {e}")))?;
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| LedgerError(format!("cannot sync {}: {e}", dir.display())))?;
    Ok(Found {
        file,
        text: Vec::new(),
    })
}

/// Holds `file` exclusively, so that two servers never append to one copy.
fn lock(file: &File, path: &Path) -> Result<(), LedgerError> {
    file.try_lock().map_err(|e| {
        LedgerError(format!(
            "{} is in use by another process (is a server already running with this ledger?): {e}",
            path.display()
        ))
    })
}

/// [`open`] without the device check, for tests on one device.
fn open_copies(primary: &Path, second: &Path) -> Result<Opened, LedgerError> {
    let paths: [PathBuf; 2] = [primary.to_path_buf(), second.to_path_buf()];
    let mut found = [find(&paths[0], NAMES[0])?, find(&paths[1], NAMES[1])?];
    for i in 0..2 {
        if found[i].is_none() {
            if found[1 - i].as_ref().is_some_and(|f| !f.text.is_empty()) {
                return err(format!(
                    "{} of the ledger, {}, is missing while {} has entries; is the right device mounted there?",
                    NAMES[i],
                    paths[i].display(),
                    NAMES[1 - i]
                ));
            }
            found[i] = Some(create(&paths[i])?);
        }
    }
    let [Some(a), Some(b)] = found else {
        unreachable!("both copies were found or created above")
    };
    let mut copies = [a, b];
    let mut notes = Vec::new();

    // A torn last line: an append that never finished, and was never
    // answered. Cut it off, so the next append starts a line.
    for (i, copy) in copies.iter_mut().enumerate() {
        if copy.text.last().is_some_and(|&b| b != b'\n') {
            let keep = copy
                .text
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |p| p + 1);
            copy.file
                .set_len(keep as u64)
                .and_then(|()| copy.file.sync_all())
                .map_err(|e| {
                    LedgerError(format!("cannot cut the torn line of {}: {e}", NAMES[i]))
                })?;
            notes.push(format!(
                "{} ended in a torn line ({} bytes), left by a write that never finished; it was cut off",
                NAMES[i],
                copy.text.len() - keep
            ));
            copy.text.truncate(keep);
        }
    }

    let mut entries = [Vec::new(), Vec::new()];
    for i in 0..2 {
        entries[i] = parse(&copies[i].text).map_err(|why| {
            LedgerError(format!(
                "{} of the ledger, {}, is not whole: {why}; the server stays shut",
                NAMES[i],
                paths[i].display()
            ))
        })?;
    }

    let common = entries[0].len().min(entries[1].len());
    if let Some(at) = (0..common).find(|&k| entries[0][k].sum != entries[1][k].sum) {
        return err(format!(
            "the ledger's two copies disagree at entry {at}; the server stays shut"
        ));
    }
    let (short, long) = if entries[0].len() < entries[1].len() {
        (0, 1)
    } else {
        (1, 0)
    };
    match entries[long].len() - entries[short].len() {
        0 => {}
        1 => {
            // A crash, or a refused write, between the two copies' writes.
            let missing = entries[long][common].clone();
            let mut text = line(&missing);
            text.push('\n');
            copies[short]
                .file
                .append(text.as_bytes())
                .map_err(|e| LedgerError(format!("cannot catch up {}: {e}", NAMES[short])))?;
            notes.push(format!(
                "{} was one entry behind {} (entry {}), left by a write to one copy only; it was caught up",
                NAMES[short], NAMES[long], missing.seq
            ));
            entries[short].push(missing);
        }
        n => {
            return err(format!(
                "{} of the ledger is {n} entries behind {}; only one, as a crash between the two writes leaves, is caught up; the server stays shut",
                NAMES[short], NAMES[long]
            ));
        }
    }

    let [entries, _] = entries;
    let [a, b] = copies;
    let ledger = Ledger {
        copies: [Box::new(a.file), Box::new(b.file)],
        next_seq: entries.len() as u64,
        last_sum: entries.last().map_or(GENESIS, |e| &e.sum).to_string(),
        broken: None,
    };
    Ok(Opened {
        ledger,
        entries,
        notes,
    })
}

#[cfg(test)]
mod tests;
