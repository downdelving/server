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
//! step 5, I9), which the porter's interface writes ([`crate::enrolment`]).
//! P32's other permanent records (deaths, crossings, submissions,
//! quarantines, redactions) are added as [`Record`] kinds by the work that
//! first writes them. RFD 0023 adds two, for a scratch test instance only
//! (U1, U2): the *genesis* record, which marks a ledger as a test instance's
//! from its first entry, and the *account* record, which creates a project
//! account. The ledger checks neither's values; replay does
//! ([`crate::enrolment`]), and a build without that code (`main`'s)
//! refuses both kinds as unknown, so it never serves a marked ledger. Only
//! the hash
//! of a pass is ever recorded, never the pass (RFD 0019 M2, M14). DIDs are
//! recorded, and the ledger is permanent (RFD 0008 I1), so both copies are
//! owner-only, and neither is ever written to a repository or a log; no
//! error this module returns quotes a record's contents.
//!
//! *RFD 0023's kinds.* In a build from before RFD 0023's code reached
//! `main`, `genesis` (U2) and `account` (U1) are not [`Record`] kinds, so it
//! finds a ledger holding either not whole and stays shut (A6), changing
//! neither copy. In this build they are kinds, so a marked ledger opens and
//! replays, and `serve` decides from what it finds: [`is_marked`] tells it, before
//! anything is changed, and plain `serve` refuses a marked ledger by name
//! (J1), whether its configuration names the second copy or not (it calls
//! [`check_unopened`], which changes nothing). A torn last line showing a `genesis`
//! record is never cut (see below), so mending never empties a marked
//! ledger.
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
//! A known-answer test pins the exact bytes, so that a dependency changing
//! how JSON is written fails here, not on a real ledger.
//!
//! *Whole* means, for each copy: every line parses as an entry of a known
//! kind, with no field unknown to this server and at least one record; is
//! byte for byte the form this module writes; has the next `seq` (otherwise
//! there is a *gap*); and has the right checksum. The two copies must then
//! agree entry for entry.
//!
//! *A refused write is undone* (P32: a binding "is refused until it can be").
//! An append writes the data directory's copy, then the second, each synced.
//! If either fails, it cuts every copy it wrote back to its length before the
//! append, and then refuses; after that the ledger refuses every write until
//! the server is restarted, never retrying a failed `fsync`. So a refused
//! entry is in neither copy, and is not replayed.
//!
//! *Residual:* if a cut back also fails, the refused entry may remain in
//! either copy, and the next start catches the other copy up from it, so it
//! takes effect then, unless the refused entry was entry 0, which keeps the
//! server shut (server issue #64; below). The error says so when this
//! happens. The likelier case is the second copy's: a device that fails its
//! sync is likely to fail the truncate that follows, so this is not an
//! independent second failure. The
//! data directory's copy is then cut back and the second copy keeps the
//! entry (server issue #12). Closing this would take a durable record of the
//! refusal; catching up a copy one behind is still needed, or an answered
//! entry is lost when a copy loses its tail (A6), so it stays a residual.
//!
//! *What a start mends, and what it does not.* A crash during an append, when
//! no reply went out, can leave only two things, and [`open`] mends just
//! these, saying so in [`Opened::notes`]:
//!
//! - a last line with no newline, torn mid-write; it is cut off, unless it
//!   shows a record kind this server does not know, or RFD 0023's
//!   `genesis`, complete but for its newline or torn part way (in entry 0
//!   only, where a mark stands, a line torn right after `"kind":"` too):
//!   then the ledger stays shut, so that a marked ledger is never emptied
//!   and served (J1), and a test instance whose genesis never became
//!   durable is never taken for an empty one;
//! - one copy one entry behind the other; the missing entry, already checked
//!   against the chain the two copies share, is copied across. Rolling
//!   forward is as faithful as rolling back when no reply went out, and it is
//!   the only choice that cannot lose an answered entry if one device has
//!   lost its tail. The note names the possible causes, which depend on
//!   which copy is behind. The second copy behind: a crash between the two
//!   writes, or the residual above in the data directory's copy. The data
//!   directory's copy behind, which a crash never leaves since it is written
//!   first: it lost its last entry, or the residual above in the second
//!   copy, in which case a refused entry now takes effect. The copy behind
//!   must hold at least one entry: an existing copy with none beside one with
//!   entries is refused, not filled (server issue #64). It shares no entry to
//!   check the other against, and a slip of `--data` naming a ledger beside
//!   an empty file looks just like it. So a crash between the two writes of
//!   entry 0 keeps the server shut, for a person, as such a slip does.
//!
//! [`open`] checks both copies whole and decides before it changes either:
//! creating a missing copy, setting modes, cutting a torn line and catching a
//! copy up happen only once it knows the ledger opens. So a ledger that keeps
//! the server shut is left as it was found, for a person to examine. Within
//! the mending, every existing copy's mode is set and read back before any
//! copy is created or cut, so a filesystem that does not keep modes refuses
//! the ledger before anything else has changed (server issue #12); a `chmod`
//! to 0600 only narrows access.
//!
//! *At start.* `serve` calls [`open`] when its configuration names the
//! second copy, before anything listens (RFD 0019 M17 step 3). Its tests
//! (`crates/downdelving/tests/interface.rs`) check what server issues #12 and
//! #14 ask: `serve` exits non-zero, with nothing listening, on a gap, on
//! copies that disagree, and on a missing second copy.
//!
//! Anything else stays shut: a gap, a bad checksum, an unreadable line,
//! copies that disagree, copies more than one entry apart, a missing copy
//! beside one that has entries (perhaps the second device is not mounted),
//! or an empty one, or one holding only a torn line, beside one that has
//! entries (perhaps `--data` names the wrong ledger, or a crash came while
//! entry 0 was written). Mending those is for a person; this module offers
//! no command to do it (RFD 0011).
//!
//! P32 also has each snapshot record the ledger's length, and a copy shorter
//! than the snapshot beside it is not whole. There are no snapshots yet
//! (P23); the work that adds them adds that check to [`open`]. P25's
//! unattended restore will also need to recreate a lost data directory copy
//! from a whole second copy; today that keeps the server shut.
//!
//! *Every kind is refused when either copy fails.* P32 lets a quarantine or
//! redaction proceed when only the second copy fails, as A6's one stated
//! exception (P25). No such record exists yet, and that exception names no
//! other kind, revocations included, so every write is refused when either
//! copy fails, which is P32's rule for bindings and the one M17 tests. A
//! revocation the ledger refuses is still honoured in memory by the pass
//! table until the server restarts; see [`crate::passes`].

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

/// The genesis record's `test_instance` value (RFD 0023 U2).
pub const TEST_INSTANCE_MARK: &str = "project-sessions";

/// A project account's `anchor` (RFD 0023 U1, U7; RFD 0008 I2).
pub const ANCHOR_LOCAL: &str = "local";

/// A project account's `for` (RFD 0023 U1, U7).
pub const FOR_PROJECT_SESSIONS: &str = "project-sessions";

/// Both copies' mode.
const MODE: u32 = 0o600;

/// The copies, in the order each append writes them.
const NAMES: [&str; 2] = ["the data directory's copy", "the second copy"];

/// A failure of the ledger. Its text is for an operator's log, and holds no
/// record's contents: no DID, account or hash.
#[derive(Debug, PartialEq, Eq)]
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
///
/// Its `Debug` shows the kind only, never a DID, account or hash, so that
/// `{:?}` in a log cannot leak one (RFD 0012 W21; RFD 0019 M7, M11).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// RFD 0023 U2: the first record of a scratch test instance's ledger,
    /// alone in entry 0. `instance` is a random identifier, `inst-` and 32
    /// base32 characters; `test_instance` is [`TEST_INSTANCE_MARK`].
    Genesis {
        instance: String,
        test_instance: String,
    },
    /// RFD 0023 U1: a project account, created at a test instance's first
    /// start. `anchor` is [`ANCHOR_LOCAL`], `for` is
    /// [`FOR_PROJECT_SESSIONS`], and `terms` is the version in force, which
    /// project sessions accept by `AGENTS.md`'s practice (RFD 0008 I9).
    /// `label` is the short name (`a`, `b`) by which the instance's
    /// configuration declares the account and its pass.
    Account {
        account: String,
        label: String,
        anchor: String,
        #[serde(rename = "for")]
        for_: String,
        terms: String,
    },
}

impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Record::Binding { .. } => "Binding { .. }",
            Record::Acceptance { .. } => "Acceptance { .. }",
            Record::Pass { .. } => "Pass { .. }",
            Record::Revocation { .. } => "Revocation { .. }",
            Record::Genesis { .. } => "Genesis { .. }",
            Record::Account { .. } => "Account { .. }",
        })
    }
}

/// One entry: records written together, with their place in the chain. Its
/// `Debug` shows the records' kinds only (see [`Record`]).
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
/// The reason names lines, entry numbers and columns only: never a value
/// from the file, which may be a DID.
fn parse(text: &[u8]) -> Result<Vec<Entry>, String> {
    let mut entries: Vec<Entry> = Vec::new();
    if text.is_empty() {
        return Ok(entries);
    }
    let body = text.strip_suffix(b"\n").unwrap_or(text);
    for (n, raw) in body.split(|&b| b == b'\n').enumerate() {
        let at = format!("line {}", n + 1);
        // serde_json's own message quotes the value it rejected, so only its
        // category and column are kept.
        let entry: Entry = serde_json::from_slice(raw).map_err(|e| {
            format!(
                "{at} is not a ledger entry this server knows ({:?} error at column {})",
                e.classify(),
                e.column()
            )
        })?;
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
        if entry.records.is_empty() {
            return Err(format!("{at}, entry {want}, holds no records"));
        }
        let prev = entries.last().map_or(GENESIS, |e| &e.sum);
        if entry.sum != checksum(prev, entry.seq, entry.time, &entry.records) {
            return Err(format!(
                "{at}, entry {want}: its checksum does not chain to the entry before"
            ));
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// Where an append goes: a copy's file, or something else in tests.
pub(crate) trait Sink: Send {
    /// Appends `line` and makes it durable before returning.
    fn append(&mut self, line: &[u8]) -> io::Result<()>;
    /// Cuts the copy back to `len` bytes, durably.
    fn truncate(&mut self, len: u64) -> io::Result<()>;
}

impl Sink for File {
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        self.write_all(line)?;
        self.sync_data()
    }

    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.set_len(len)?;
        self.sync_all()
    }
}

/// The open ledger. Appending is the only write.
pub struct Ledger {
    copies: [Box<dyn Sink>; 2],
    next_seq: u64,
    last_sum: String,
    /// Both copies' length in bytes, which a refused append cuts back to.
    bytes: u64,
    /// Why the ledger refuses every write, once a write has failed.
    broken: Option<String>,
    /// Whether a refused append could not be cut back from some copy, so
    /// that its entry may be replayed at the next start. Once set it stays
    /// set until restart, as the entry does (server issue #15).
    left: bool,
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
    /// flush (P20 b), and the caller may reply. An error means the entry was
    /// refused: the caller acts as if nothing was written (no pass shown, no
    /// binding made), and the copies written are cut back, so it is not
    /// replayed (see the module's documentation for the one residual). The
    /// ledger then refuses every write until the server is restarted.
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
        for (i, name) in NAMES.iter().enumerate() {
            if let Err(e) = self.copies[i].append(text.as_bytes()) {
                let mut why = format!("{name} could not be written ({e})");
                // Undo it in every copy that may hold any of it: this one,
                // and those written before it.
                for (copy, name) in self.copies[..=i].iter_mut().zip(NAMES) {
                    if let Err(e) = copy.truncate(self.bytes) {
                        self.left = true;
                        why.push_str(&format!(
                            "; and {name} could not be cut back ({e}), so the refused entry may be replayed at the next start"
                        ));
                    }
                }
                self.broken = Some(why.clone());
                return err(format!("ledger entry {seq} refused: {why}"));
            }
        }
        self.next_seq = seq + 1;
        self.last_sum.clone_from(&entry.sum);
        self.bytes += text.len() as u64;
        Ok(entry)
    }

    /// Whether a refused append's entry could not be cut back from every
    /// copy, so that the next start may replay it (the module's residual).
    /// Once true it stays true until the server restarts: the ledger refuses
    /// every later write, and the entry left behind stays where it is, so a
    /// later refusal, such as a revocation repeated before the restart, must
    /// still say so (server issue #15). False while no append has been
    /// refused that way.
    pub fn refused_entry_may_remain(&self) -> bool {
        self.left
    }

    /// Whether the ledger refuses every write until the server restarts,
    /// because a write has failed.
    pub fn refuses_writes(&self) -> bool {
        self.broken.is_some()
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
    pub(crate) fn set_sink(&mut self, copy: usize, sink: Box<dyn Sink>) {
        self.copies[copy] = sink;
    }
}

/// Opens the ledger: `primary` in the data directory, `second` at the second
/// location, each a file path whose directory exists. Creates both if
/// neither exists. Returns every entry, or an error, after which the server
/// must not start (A6).
///
/// The two must be on different devices (P32, which RFD 0019 M17 holds to on
/// a test instance too). This compares `st_dev`: of the two directories
/// before anything is opened, and of the two files once opened, since a
/// single-file bind mount (a Kubernetes `subPath`, say) can put a file on
/// another device from its directory. Equal values prove one filesystem, so
/// the check never refuses wrongly, and it catches the common mistakes: both
/// copies under one tree, or a mount point whose drive is not mounted, so
/// that the path falls through to the disk beneath (this last only when the
/// mount point's parent is on the data directory's device).
///
/// Different values prove nothing. One physical disk can show several:
/// partitions, APFS volumes in one container, logical volumes, btrfs
/// subvolumes, and loop, FUSE, overlay and network mounts. Different disks
/// can still share a failure: one USB enclosure or hub, one RAID set, one
/// host. Whether the second location really is another device stays a
/// deployment fact, for whoever reviews the deployment files (RFD 0008
/// I18).
pub fn open(primary: &Path, second: &Path) -> Result<Opened, LedgerError> {
    look(primary, second)?.open()
}

/// The first half of [`open`]: finds both copies, holds them locked, reads
/// and checks them, and changes nothing. The caller decides from
/// [`Looked::look`] whether to go on, and only then calls [`Looked::open`],
/// which mends and opens; dropping the [`Looked`] instead leaves both
/// copies as they were found. `serve` does this so that a ledger it refuses
/// (a scratch test instance's under plain `serve`, or an unmarked one under
/// `--test-instance`, RFD 0023 U2) is never changed. The device check and
/// every refusal of [`open`] happen here, but for a torn line showing a
/// genesis record, which is shown as [`Look::torn_genesis`] and refused by
/// [`Looked::open`].
pub fn look(primary: &Path, second: &Path) -> Result<Looked, LedgerError> {
    look_inner(primary, second, true)
}

/// Both copies, looked at and held, not yet changed (see [`look`]).
pub struct Looked {
    /// What [`Looked::open`] would replay: the longer copy's whole entries.
    pub look: Look,
    paths: [PathBuf; 2],
    found: [Option<Found>; 2],
    keep: [usize; 2],
    entries: [Vec<Entry>; 2],
    short: usize,
    long: usize,
}

/// Checks a data directory's copy that `serve` will not open, because no
/// second copy is configured, and changes nothing: no lock, no mode, no
/// mending. Returns what it found ([`Look`]; nothing, if there is nothing
/// at `primary`) if it is a regular file whose every line is an entry this
/// server knows, chained whole, but for a torn last line that shows a
/// genesis record. Anything else is an error, after which the server must
/// not start.
///
/// On `main`, which does not know RFD 0023's kinds, this is how a marked
/// ledger (its `genesis` record, U2) is kept from being served when
/// `[ledger]` is unset (RFD 0023 J1). Here `serve` asks
/// [`Look::is_marked`], and refuses by name. It fails closed: a link, an
/// unreadable file, an unknown kind or field, a gap, a bad checksum and a
/// torn last line are all refused, the last although [`open`] would mend
/// it, since nothing here may change the file; the error says how to let
/// [`open`] mend it. A torn entry 0 showing a genesis record is the one torn
/// line returned rather than refused, as [`Look::torn_genesis`], so that
/// `serve` refuses it by name; [`open`] never cuts it. A torn line after a
/// whole entry is no mark, and is refused as torn.
///
/// The file is looked at, opened and its opened handle compared with what
/// was looked at, as `find` does, so a link put in its place between the
/// two is refused, and what is read is what was checked. No lock is taken:
/// `serve` reads the ledger nowhere else when it is not configured, so
/// nothing may rely on this check having been made under a lock.
pub fn check_unopened(primary: &Path) -> Result<Look, LedgerError> {
    let shown = primary.display();
    let looked = match fs::symlink_metadata(primary) {
        Ok(m) if m.file_type().is_file() => m,
        Ok(_) => {
            return err(format!(
                "{shown} is not a regular file, so it cannot be shown to be a ledger this server knows; the server stays shut"
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Look::default()),
        Err(e) => {
            return err(format!(
                "cannot inspect {shown}: {e}; the server stays shut"
            ));
        }
    };
    let mut file = File::open(primary)
        .map_err(|e| LedgerError(format!("cannot open {shown}: {e}; the server stays shut")))?;
    let opened = file.metadata().map_err(|e| {
        LedgerError(format!(
            "cannot inspect {shown}: {e}; the server stays shut"
        ))
    })?;
    if !opened.file_type().is_file() || (opened.dev(), opened.ino()) != (looked.dev(), looked.ino())
    {
        return err(format!(
            "{shown} changed while it was being opened; the server stays shut"
        ));
    }
    let mut text = Vec::new();
    file.read_to_end(&mut text)
        .map_err(|e| LedgerError(format!("cannot read {shown}: {e}; the server stays shut")))?;
    let keep = text.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
    let torn_genesis = keep < text.len() && torn_shows_genesis(&text[keep..], keep == 0);
    if keep < text.len() && !torn_genesis {
        return err(format!(
            "{shown} ends in a torn line, as a crash during a write leaves, and no `[ledger]` setting opens it; the server stays shut. To have the torn line cut, start once with `ledger.second` set to the ledger's second copy"
        ));
    }
    let entries = parse(&text[..keep]).map_err(|why| {
        LedgerError(format!(
            "the ledger at {shown}, which no `[ledger]` setting opens, is not whole: {why}; the server stays shut"
        ))
    })?;
    Ok(Look {
        entries,
        torn_genesis,
    })
}

/// What the first line of a ledger copy shows, read without opening,
/// locking or changing it ([`first_entry`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirstEntry {
    /// Nothing there, or an empty file.
    None,
    /// Entry 0 is whole and holds a genesis record alone, with this
    /// instance identifier (unchecked: replay checks it).
    Genesis(String),
    /// The only line is torn, and shows a genesis record or its start.
    TornGenesis,
    /// Anything else: an ordinary first entry, or a torn first line that
    /// shows no genesis.
    Other,
}

/// Reads the first line of the copy at `path` and says what it shows,
/// changing nothing. `serve --test-instance` asks this of the data
/// directory's own copy, so that a test instance is known by its own copy
/// of the genesis, never by the second copy alone (RFD 0023 U2, J1). A link
/// or anything but a regular file, and a whole first line that is not an
/// entry this server writes, chained from [`GENESIS`], are errors.
pub fn first_entry(path: &Path) -> Result<FirstEntry, LedgerError> {
    let shown = path.display();
    let looked = match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() => m,
        Ok(_) => return err(format!("{shown} is not a regular file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(FirstEntry::None),
        Err(e) => return err(format!("cannot inspect {shown}: {e}")),
    };
    let mut file =
        File::open(path).map_err(|e| LedgerError(format!("cannot open {shown}: {e}")))?;
    let opened = file
        .metadata()
        .map_err(|e| LedgerError(format!("cannot inspect {shown}: {e}")))?;
    if (opened.dev(), opened.ino()) != (looked.dev(), looked.ino()) {
        return err(format!("{shown} changed while it was being opened"));
    }
    let mut text = Vec::new();
    file.read_to_end(&mut text)
        .map_err(|e| LedgerError(format!("cannot read {shown}: {e}")))?;
    if text.is_empty() {
        return Ok(FirstEntry::None);
    }
    let Some(nl) = text.iter().position(|&b| b == b'\n') else {
        return Ok(if torn_shows_genesis(&text, true) {
            FirstEntry::TornGenesis
        } else {
            FirstEntry::Other
        });
    };
    let entries = parse(&text[..=nl])
        .map_err(|why| LedgerError(format!("the ledger at {shown} is not whole: {why}")))?;
    Ok(match &entries[0].records[..] {
        [Record::Genesis { instance, .. }] => FirstEntry::Genesis(instance.clone()),
        _ => FirstEntry::Other,
    })
}

/// What a look at the ledger found, before anything was changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Look {
    /// Every whole entry, in order.
    pub entries: Vec<Entry>,
    /// Whether the ledger ends in a torn line showing a genesis record, or
    /// the start of one (RFD 0023 U2): a test instance's first start that
    /// crashed while writing its mark. Such a line is never cut. Only a torn
    /// entry 0, with no whole entry before it, is one: a mark stands alone
    /// in entry 0.
    pub torn_genesis: bool,
}

impl Look {
    /// Whether the ledger is, or was being made, a scratch test instance's:
    /// a genesis record among its entries, or in its torn last line.
    pub fn is_marked(&self) -> bool {
        self.torn_genesis || is_marked(&self.entries)
    }

    /// The instance identifier of a genesis record standing alone in entry
    /// 0, where [`crate::enrolment`]'s replay requires it, unchecked; `None`
    /// otherwise. For comparing with a store's mark before anything is
    /// changed; replay checks the record afterwards.
    pub fn instance(&self) -> Option<&str> {
        match self.entries.first().map(|e| &e.records[..]) {
            Some([Record::Genesis { instance, .. }]) => Some(instance),
            _ => None,
        }
    }
}

/// [`open`] without the device check, for tests on one device.
#[cfg(test)]
pub(crate) fn open_copies(primary: &Path, second: &Path) -> Result<Opened, LedgerError> {
    look_inner(primary, second, false)?.open()
}

/// [`look`] without the device check, for tests on one device.
#[cfg(test)]
pub(crate) fn look_copies(primary: &Path, second: &Path) -> Result<Looked, LedgerError> {
    look_inner(primary, second, false)
}

fn same_device(primary: &Path, second: &Path, what: &str) -> LedgerError {
    LedgerError(format!(
        "the ledger's two copies, {} and {}, are on the same device ({what}); RFD 0006 P32 requires the second copy on a different device",
        primary.display(),
        second.display()
    ))
}

/// The directory a copy lives in.
fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

/// The directory a copy lives in, which must exist.
fn location(path: &Path) -> Result<Metadata, LedgerError> {
    let dir = parent(path);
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

/// One existing copy as found at start: opened, locked and read, unchanged.
struct Found {
    file: File,
    dev: u64,
    text: Vec<u8>,
}

/// Opens an existing copy, without taking a link or anything but a regular
/// file, holds it locked, and reads it. Changes nothing. `None` if there is
/// nothing there.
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
    let mut text = Vec::new();
    file.read_to_end(&mut text)
        .map_err(|e| LedgerError(format!("cannot read {shown}: {e}")))?;
    Ok(Some(Found {
        file,
        dev: opened.dev(),
        text,
    }))
}

/// Creates a missing copy, empty, owner-only, and makes its name durable.
fn create(path: &Path) -> Result<File, LedgerError> {
    let shown = path.display();
    let file = OpenOptions::new()
        .read(true)
        .append(true)
        .create_new(true)
        .mode(MODE)
        .open(path)
        .map_err(|e| LedgerError(format!("cannot create {shown}: {e}")))?;
    lock(&file, path)?;
    owner_only(&file, path)?;
    let dir = parent(path);
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| LedgerError(format!("cannot sync {}: {e}", dir.display())))?;
    Ok(file)
}

/// Sets a copy to mode 0600, and reads the mode back: on some filesystems
/// (exFAT, or a drive mounted to ignore ownership, as external drives on
/// macOS often are) `chmod` succeeds and does nothing, which would leave the
/// DIDs in the ledger readable by everyone.
///
/// The owner is not checked against the server's user: std offers no way to
/// read the process's user id, and this workspace forbids `unsafe`, so the
/// `libc` call is out of reach. The mode is what this check can stand on.
fn owner_only(file: &File, path: &Path) -> Result<(), LedgerError> {
    let shown = path.display();
    file.set_permissions(fs::Permissions::from_mode(MODE))
        .map_err(|e| LedgerError(format!("cannot set the mode of {shown}: {e}")))?;
    let mode = file
        .metadata()
        .map_err(|e| LedgerError(format!("cannot inspect {shown}: {e}")))?
        .permissions()
        .mode()
        & 0o777;
    if mode != MODE {
        return err(format!(
            "{shown} is mode {mode:04o} after being set to {MODE:04o}; its filesystem does not keep modes, so it cannot hold the ledger"
        ));
    }
    Ok(())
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

/// Every record kind [`Record`] serializes to. A test checks that this
/// matches [`Record`].
const KNOWN_KINDS: [&str; 6] = [
    "binding",
    "acceptance",
    "pass",
    "revocation",
    "genesis",
    "account",
];

/// The kind of RFD 0023's genesis record, which a torn line never loses: a
/// torn line showing it, or the start of it, is not cut (J1).
const GENESIS_KIND: &str = "genesis";

/// Whether `entries` are a scratch test instance's: whether any record is a
/// genesis record (RFD 0023 U2). Replay holds a genesis to its one place
/// ([`crate::enrolment`]); this asks only whether one is there at all, so
/// that `serve` can refuse a marked ledger before anything is changed.
pub fn is_marked(entries: &[Entry]) -> bool {
    entries
        .iter()
        .flat_map(|e| &e.records)
        .any(|r| matches!(r, Record::Genesis { .. }))
}

/// Whether a torn line shows a genesis record, or the start of one, where
/// one may stand: `first` says the line would be entry 0, with no whole
/// entry before it. A torn line after a whole entry never shows a mark.
fn torn_shows_genesis(tail: &[u8], first: bool) -> bool {
    torn_kinds_known(tail, first).is_err_and(|why| why == TORN_GENESIS)
}

/// Why a torn line showing a genesis record is not cut.
const TORN_GENESIS: &str =
    "shows a scratch test instance's genesis record (RFD 0023 U2), which is never cut away";

/// Why a torn line after a whole entry that shows a genesis record, or
/// the start of one, is not cut. This server never writes one there, so
/// the line is not one of its own appends; and it is no test instance's
/// mark either, which stands alone in entry 0.
const GENESIS_PAST_ENTRY_0: &str =
    "shows a genesis record after entry 0, where this server never writes one";

/// Checks a torn last line, which [`open`] would cut, for every record kind
/// it shows, without parsing it (it is torn). It walks the line keeping
/// track of JSON strings, so that only a string that starts outside a
/// string is looked at; a `"kind"` inside one, such as `\"kind\"` in a
/// label, is no key and passes. A string `"kind"` outside a string that is
/// followed by `,`, `}` or `]` is a value, such as an account labelled
/// `kind`, and passes too (the review of #80, I1). Every other `"kind"` is
/// taken for a key: one followed by `:`, or by the end of the line. It
/// must be, as this module writes it, exactly `"kind"`, followed at once by
/// `:"`, a value of lowercase letters and hyphens, and a closing quote, and
/// the value must be a kind this server knows other than `genesis`; where
/// the line ends part way, what is there must be the start of that form and
/// of such a kind. Anything else is refused: the line may hold a kind this
/// server does not know, or a test instance's mark. That includes a key
/// spelled with an escape, such as `"\u006bind"`, and whitespace between
/// `"kind"` and its `:` or after the `:` (server issues #82 M-a and #84 W1).
/// The server's own writer, `serde_json`'s compact form of [`Entry`], puts
/// no whitespace outside strings and escapes only `"`, `\` and control
/// characters, none of which is in `kind`, so no line it writes, whole or
/// torn, shows either: refusing them never keeps the server shut after a
/// real crash. A line torn before its first record's kind, or inside a
/// string, shows nothing more and passes, as there is nothing to see.
///
/// `first` says the line would be entry 0, with no whole entry before it.
/// Only there may it be a mark ([`TORN_GENESIS`]), and a mark stands alone
/// in entry 0 (U2); so only a line torn right after entry 0's first
/// `"kind":"`, whose empty value starts `genesis` as it starts every kind,
/// is refused as one (J1). Once a whole kind has been seen, or after a
/// whole entry, such a line is an ordinary append's that never finished,
/// and passes (the reviews of #79 and #80, I2); a value that is `genesis`
/// or starts it, `g` and on, is still refused, as [`TORN_GENESIS`] in entry
/// 0 and as [`GENESIS_PAST_ENTRY_0`] after it.
fn torn_kinds_known(tail: &[u8], first: bool) -> Result<(), String> {
    let genesis = || {
        if first {
            TORN_GENESIS
        } else {
            GENESIS_PAST_ENTRY_0
        }
    };
    const FORM: &str = "holds a record kind not in the form this server writes";
    // Whether a whole kind has been seen earlier in the line.
    let mut seen = false;
    let mut at = 0;
    while at < tail.len() {
        if tail[at] != b'"' {
            at += 1;
            continue;
        }
        // A string starts here, outside any other: find its closing quote,
        // past escapes. A line torn inside it ends here.
        let after = &tail[at + 1..];
        let mut i = 0;
        let mut escaped = false;
        let close = loop {
            match after.get(i) {
                None => break None,
                Some(_) if escaped => escaped = false,
                Some(b'\\') => escaped = true,
                Some(b'"') => break Some(i),
                Some(_) => {}
            }
            i += 1;
        };
        let Some(close) = close else {
            return Ok(());
        };
        let content = &after[..close];
        let next = at + 1 + close + 1;
        if !spells_kind(content) {
            at = next;
            continue;
        }
        // `"kind"`, however spelled. What follows, past any whitespace,
        // says whether it is a key: a `:`, or the end of the line, which
        // may be torn before one.
        let rest = &tail[next..];
        let space = rest
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            .count();
        if rest.get(space).is_some_and(|&b| b != b':') {
            // A value, such as an account labelled `kind` (I1).
            at = next;
            continue;
        }
        if content != b"kind" || space > 0 {
            return Err(FORM.into());
        }
        if rest.len() < 2 {
            // `"kind"` or `"kind":`, then the end of the line.
            return Ok(());
        }
        if &rest[..2] != b":\"" {
            return Err(FORM.into());
        }
        let value = &rest[2..];
        let end = value
            .iter()
            .position(|&b| !(b.is_ascii_lowercase() || b == b'-'));
        match end {
            Some(n) if value[n] == b'"' => {
                if &value[..n] == GENESIS_KIND.as_bytes() {
                    return Err(genesis().into());
                }
                if !KNOWN_KINDS.iter().any(|k| k.as_bytes() == &value[..n]) {
                    return Err("holds a record kind this server does not know".into());
                }
                seen = true;
                at = next + 2 + n + 1;
            }
            Some(_) => return Err(FORM.into()),
            None => {
                let may_be_mark = first && !seen;
                if GENESIS_KIND.as_bytes().starts_with(value) && (may_be_mark || !value.is_empty())
                {
                    return Err(genesis().into());
                }
                if !KNOWN_KINDS.iter().any(|k| k.as_bytes().starts_with(value)) {
                    return Err("holds a record kind this server does not know".into());
                }
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Whether a JSON string's raw `content`, between its quotes, spells
/// `kind`: as is, or with escapes (`\u006bind`, say). An escape that is
/// not one JSON allows is taken to spell it, so that a line no JSON reader
/// would take is refused where it stands as a key, not cut ([`torn_kinds_known`]).
fn spells_kind(content: &[u8]) -> bool {
    if !content.contains(&b'\\') {
        return content == b"kind";
    }
    let mut decoded = Vec::new();
    let mut i = 0;
    while i < content.len() {
        if content[i] != b'\\' {
            decoded.push(content[i]);
            i += 1;
            continue;
        }
        match content.get(i + 1) {
            Some(b'u') => {
                let code = content
                    .get(i + 2..i + 6)
                    .and_then(|h| std::str::from_utf8(h).ok())
                    .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
                    .and_then(|h| u32::from_str_radix(h, 16).ok());
                let Some(code) = code else {
                    return true;
                };
                // Only ASCII can spell `kind`; anything else stands in as
                // a byte that is no letter of it.
                decoded.push(u8::try_from(code).ok().filter(u8::is_ascii).unwrap_or(0));
                i += 6;
            }
            Some(&c) if b"\"\\/bfnrt".contains(&c) => {
                decoded.push(if c == b'/' || c == b'"' || c == b'\\' {
                    c
                } else {
                    0
                });
                i += 2;
            }
            _ => return true,
        }
    }
    decoded == b"kind"
}

/// [`look`], with or without the device check: it looks and decides,
/// changing nothing. [`Looked::open`] mends once the caller goes on.
fn look_inner(primary: &Path, second: &Path, devices: bool) -> Result<Looked, LedgerError> {
    let paths: [PathBuf; 2] = [primary.to_path_buf(), second.to_path_buf()];

    // --- Look. ---
    let dirs = [location(&paths[0])?, location(&paths[1])?];
    if devices && dirs[0].dev() == dirs[1].dev() {
        return Err(same_device(primary, second, "their directories"));
    }
    let found = [find(&paths[0], NAMES[0])?, find(&paths[1], NAMES[1])?];
    if devices {
        // A copy not yet created will be on its directory's device.
        let dev = |i: usize| found[i].as_ref().map_or(dirs[i].dev(), |f| f.dev);
        if dev(0) == dev(1) {
            return Err(same_device(primary, second, "the files"));
        }
    }
    for i in 0..2 {
        if found[i].is_none() && found[1 - i].as_ref().is_some_and(|f| !f.text.is_empty()) {
            return err(format!(
                "{} of the ledger, {}, is missing while {} is not empty; is the right device mounted there?",
                NAMES[i],
                paths[i].display(),
                NAMES[1 - i]
            ));
        }
    }

    // A torn last line: an append that never finished, and was never
    // answered. It will be cut off; `keep` is the length without it.
    let text = |i: usize| found[i].as_ref().map_or(&[][..], |f| &f.text[..]);
    let keep = |i: usize| match text(i).last() {
        Some(&b) if b != b'\n' => text(i)
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |p| p + 1),
        _ => text(i).len(),
    };
    let keep = [keep(0), keep(1)];
    // A torn line is cut only if it shows no kind this server does not
    // know, and no genesis: a marked ledger's genesis record (RFD 0023 U2),
    // complete but for its newline or torn part way, is shown to the
    // caller, and refused by `Looked::open`, never cut away (J1). Only a
    // torn entry 0, `keep` 0, may be a mark; a torn line after a whole
    // entry is never shown as one (the review of #79).
    let mut torn_genesis = false;
    for i in 0..2 {
        let tail = &text(i)[keep[i]..];
        let first = keep[i] == 0;
        if torn_shows_genesis(tail, first) {
            torn_genesis = true;
            continue;
        }
        torn_kinds_known(tail, first).map_err(|why| {
            LedgerError(format!(
                "{} of the ledger, {}, ends in a torn line that {why}, so it is not cut; the server stays shut",
                NAMES[i],
                paths[i].display()
            ))
        })?;
    }

    let mut entries = [Vec::new(), Vec::new()];
    for i in 0..2 {
        entries[i] = parse(&text(i)[..keep[i]]).map_err(|why| {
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
    // Only a copy that shares an entry with the other is caught up: its
    // chain is what the other's is checked against. An existing copy with
    // no entry, beside one with entries, shows nothing of the ledger it
    // belongs to. A slip of `--data` or `[ledger] second` naming a ledger
    // beside an empty file looks so, and filling that file from the other
    // would copy the ledger where it was never meant to go (server issue
    // #64). A crash between the two writes of entry 0 leaves the same, and
    // is refused with it: the two cannot be told apart (RFD 0006 A6).
    if entries[short].is_empty() && !entries[long].is_empty() {
        return err(format!(
            "{} of the ledger, {}, holds no entry while {} has entries; an empty copy shares nothing to check the other against, so it is not filled from it. Is the right data directory or second copy named? If so, a crash while writing entry 0, which was never answered, leaves the same. The server stays shut",
            NAMES[short],
            paths[short].display(),
            NAMES[long]
        ));
    }
    let behind = entries[long].len() - entries[short].len();
    if behind > 1 {
        return err(format!(
            "{} of the ledger is {behind} entries behind {}; only one, as a crash or a refused write leaves, is caught up; the server stays shut",
            NAMES[short], NAMES[long]
        ));
    }
    let look = Look {
        entries: entries[long].clone(),
        torn_genesis,
    };
    Ok(Looked {
        look,
        paths,
        found,
        keep,
        entries,
        short,
        long,
    })
}

impl Looked {
    /// The second half of [`open`]: mends what [`look`] found, as the
    /// module's documentation says, and opens the ledger. Refuses, changing
    /// nothing, a ledger ending in a torn line that shows a genesis record.
    pub fn open(self) -> Result<Opened, LedgerError> {
        let Looked {
            look,
            paths,
            found,
            keep,
            mut entries,
            short,
            long,
        } = self;
        if look.torn_genesis {
            return err(format!(
                "a copy of the ledger, {} or {}, ends in a torn line that {TORN_GENESIS}, so it is not cut; the server stays shut",
                paths[0].display(),
                paths[1].display()
            ));
        }
        let common = entries[short].len();
        let behind = entries[long].len() - common;

        // --- Mend. The ledger opens. ---
        // Modes first, on every existing copy, before anything is created
        // or cut (server issue #12).
        for (i, f) in found.iter().enumerate() {
            if let Some(f) = f {
                owner_only(&f.file, &paths[i])?;
            }
        }
        let mut notes = Vec::new();
        let [a, b] = found;
        let mut files = Vec::with_capacity(2);
        for (i, f) in [a, b].into_iter().enumerate() {
            let file = match f {
                Some(f) => {
                    if keep[i] < f.text.len() {
                        f.file
                            .set_len(keep[i] as u64)
                            .and_then(|()| f.file.sync_all())
                            .map_err(|e| {
                                LedgerError(format!(
                                    "cannot cut the torn line of {}: {e}",
                                    NAMES[i]
                                ))
                            })?;
                        notes.push(format!(
                            "{} ended in a torn line ({} bytes), left by a write that never finished; it was cut off",
                            NAMES[i],
                            f.text.len() - keep[i]
                        ));
                    }
                    f.file
                }
                None => create(&paths[i])?,
            };
            files.push(file);
        }
        if behind == 1 {
            // A crash between the two copies' writes, or a refused write whose
            // cut back failed (see the module's documentation).
            let missing = entries[long][common].clone();
            let mut text = line(&missing);
            text.push('\n');
            files[short]
                .append(text.as_bytes())
                .map_err(|e| LedgerError(format!("cannot catch up {}: {e}", NAMES[short])))?;
            let cause = if short == 1 {
                "left by a crash between the two writes, or by a refused write that could not be cut back from the data directory's copy"
            } else {
                // The data directory's copy is written first, so a crash between
                // the writes never leaves it behind.
                "which a crash between the two writes never leaves: either it lost its last entry, or a refused write could not be cut back from the second copy, and that refused entry now takes effect"
            };
            notes.push(format!(
                "{} was one entry behind {} (entry {}), {cause}; it was caught up",
                NAMES[short], NAMES[long], missing.seq
            ));
            entries[short].push(missing);
        }

        let [entries, _] = entries;
        let bytes = entries.iter().map(|e| line(e).len() as u64 + 1).sum();
        let second_file = files.pop().expect("two copies");
        let first_file = files.pop().expect("two copies");
        let ledger = Ledger {
            copies: [Box::new(first_file), Box::new(second_file)],
            next_seq: entries.len() as u64,
            last_sum: entries.last().map_or(GENESIS, |e| &e.sum).to_string(),
            bytes,
            broken: None,
            left: false,
        };
        Ok(Opened {
            ledger,
            entries,
            notes,
        })
    }
}

#[cfg(test)]
mod tests;
