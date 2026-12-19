//! Enrolment: the store's side of the porter's interface (RFD 0019 M11 and
//! M17 step 3; RFD 0008 I1, I2, I4, I6 step 5, I9, I10).
//!
//! The interface's four operations, `admit`, `passes`, `revoke` and
//! `revoke-pass` (M11), each come here as one method of [`Enrolment`], which
//! holds the ledger, the live-pass table ([`crate::passes`]) and the
//! bindings and acceptances replayed from the ledger. The socket, the wire
//! format, the allowlist and the setting that turns the interface on are
//! `downdelving`'s (`crates/downdelving/src/interface.rs`); what is decided
//! here is what each operation writes and answers.
//!
//! *Nothing here checks the allowlist.* M3 has the server refuse any DID the
//! merged allowlist does not back, and the interface does that, from the
//! snapshot, before it calls [`Enrolment::admit`]. The store does not read
//! files outside its own.
//!
//! *Accounts* (RFD 0008 I1, I2). An account is a random identifier,
//! `acct-` and 32 base32 characters of 160 bits from the operating system,
//! derived from nothing about its holder, made at a DID's first enrolment
//! and bound to it by a permanent [`Record::Binding`]. One DID has at most
//! one account and a binding is never moved (G6). Only a `did:plc` is taken
//! (I2), in its one form: `did:plc:` and 24 lowercase base32 characters.
//!
//! *Admit* writes one ledger entry: the binding if the DID has none, an
//! acceptance if one was given, and the pass record, whose expiry the
//! server sets, [`PASS_LIFETIME`] after the time it is given, by its own
//! clock (M14; RFD 0006 P22). A first enrolment needs an acceptance, of the
//! version in force (I6 step 5). A later one either accepts the version in
//! force, or accepts nothing and renews under the version the account last
//! accepted (I10 step 4). The pass carries the version accepted. Only once
//! the ledger has taken the entry does anything change in memory, so a
//! refused write leaves no binding and no pass, and the interface shows no
//! pass (M4; I3: "issues nothing if the ledger refuses").
//!
//! *Passes are named by tag* (M11): eight base32 characters of a second
//! SHA-256, over `ddtag1:` and the pass's hash. A tag is not a part of the
//! hash, so a listing carries none (M3), and it leads back to no pass. Two
//! of one account's passes could share a tag (one chance in 2^40 for any
//! pair); `revoke` then takes both, which only narrows.
//!
//! *Revocation.* `revoke` takes the account's passes whose tags are named,
//! or all of them, by [`PassTable::revoke`], which revokes any known pass
//! not already revoked, expired or not. `revoke-pass` does the same for one
//! hash, and answers alike whether the hash was live, unknown or revoked
//! (M11): its answer depends only on whether the ledger is refusing writes,
//! which is the server's state, not the pass's. One case differs: the call
//! whose write first breaks the ledger answers that it was refused, where a
//! call with an unknown hash a moment before was answered as done. Only a
//! caller holding a live pass can make that call, so it tells nobody
//! anything about a pass they do not hold.
//!
//! A revocation the ledger refuses is refused in memory until the server
//! restarts, and the answer says to repeat it after the restart (see
//! [`crate::passes`]). The interface's caller, the porter, holds no pass,
//! so only the person presenting it can repeat it; the answer is for them.
//!
//! *Replay.* At start, bindings and acceptances are read from every entry,
//! as passes are. A ledger in which one DID is bound twice, or one account
//! twice, keeps the server shut (A6): this server never writes either, and
//! could not tell which binding holds. An acceptance or pass naming an
//! account with no binding is dead data, and accepted: no DID reaches it.
//!
//! *Test instances* (RFD 0023 U1, U2; J2, J5, J6). A scratch test
//! instance's ledger is *marked*: [`Enrolment::mark`] writes, on an empty
//! ledger only, entry 0 holding one [`Record::Genesis`] with a random
//! instance identifier, `inst-` and 32 base32 characters. Its *project
//! accounts* are created by [`Enrolment::create_project_accounts`], at most
//! [`MAX_PROJECT_ACCOUNTS`], each a [`Record::Account`] with the anchor
//! `local`, the purpose `project-sessions`, the terms version in force and a
//! short label by which the instance's configuration names it. Replay holds
//! a marked ledger to what this code writes, and keeps the server shut
//! otherwise (A6):
//!
//! - a genesis stands only alone in entry 0, carries the mark
//!   `project-sessions` and an identifier in its form, and appears once;
//! - an account has exactly that anchor and purpose, an identifier, label
//!   and terms in their forms, an identifier and a label not used before,
//!   and there are at most two in all on a test instance, three on a
//!   served world (RFD 0041);
//! - a marked ledger holds no binding, so no DID, before the accounts,
//!   after them or beside them (J2, J5, J6);
//! - a pass record in a marked ledger names a project account created
//!   before it, carries that account's creation terms, and expires no more
//!   than [`PROJECT_PASS_LIFETIME`] after its entry's time, as
//!   [`Enrolment::settle_project_passes`] writes it;
//! - a marked ledger holds no acceptance: `admit` is refused there, and a
//!   project account's terms are in its creation record.
//!
//! *Served worlds* (RFD 0022 S6, J1 narrowed; RFD 0025 K6). An unmarked
//! ledger may hold project accounts too, created by
//! [`Enrolment::create_project_accounts`] in the same form and to the same
//! limit of [`MAX_PROJECT_ACCOUNTS`], beside the DID bindings of other
//! accounts. Whether a start may create them is `serve`'s to decide, from
//! its settings (RFD 0025 K7). Replay holds every ledger, marked or not, to
//! three rules more, and keeps the server shut otherwise (A6):
//!
//! - no account is both bound to a DID and for project sessions (RFD 0022
//!   Q4), whichever record comes first, in one entry or in two;
//! - no project account is created after a pass record naming its
//!   identifier, which could otherwise carry any expiry;
//! - on an unmarked ledger, a project account's pass record carries the
//!   account's creation terms and expires neither before its entry's time,
//!   its issue time, nor more than [`PROJECT_PASS_CEILING`], seven days,
//!   after it (RFD 0025 K6.3), strictly, with no skew. A DID account's
//!   passes are not held to it.
//!
//! *The server's clock at replay* (the review of #59). An entry's time is
//! only what was written: a chain-valid entry appended by hand may carry
//! any time, and a cap measured from it alone caps nothing. So
//! [`Enrolment::start`] takes the server's clock, and keeps the server shut,
//! by name:
//!
//! - on any entry, of any account, dated more than [`CLOCK_SKEW`], five
//!   minutes, after that clock. This bounds the issue time a forged entry
//!   may claim, and so, with the cap above, its pass's expiry;
//! - on a test instance only, on any project account's pass record
//!   expiring more than [`PROJECT_PASS_LIFETIME`] after that clock, with no
//!   skew (RFD 0023 U3 step 2, "more than 24 hours off"; the controller's
//!   ruling on #62). A pass issued at its full day so keeps a restart shut
//!   whose clock has gone back since, as before #59's ruling.
//!
//! A served world's pass records are not checked against the clock: the
//! cap from their own issue time does not depend on it, so a restart whose
//! clock is behind is not refused for a pass this code issued. (The five
//! minutes' skew that #59 to #62 gave a cap from now let a forged record
//! live the cap and five minutes after its claimed issue; the controller's
//! ruling superseding the skew rulings for project passes withdrew it.)
//!
//! Each refusal names, in UTC, the server's clock, the entry's time or the
//! pass's expiry, and the gap, so that a boot before time sync (a gap of
//! minutes) is told from a forgery (a gap of years) (the review of #59).
//!
//! The cost: a clock set back further than the skew from the last entry
//! keeps the start shut until the clock is right. Entry times going
//! backwards are *not* refused: this code writes each entry at the clock as
//! it reads it, so a clock stepped back between two writes writes one
//! earlier than the last, and refusing that would shut a world on records
//! this code wrote. An earlier time gains a forger nothing: every cap is
//! measured from the record's own time, which only shortens its life.
//!
//! `admit` on a marked ledger is refused before anything is written, as
//! defence in depth: on a test instance the porter's interface is refused
//! anyway (U2). No genesis can be added to a ledger with entries, so a
//! served world's ledger can be marked only by rewriting its chain (0011
//! Z2). Whether to start on a marked or unmarked ledger is `serve`'s to
//! decide, from [`Enrolment::instance`].
//!
//! *Project passes* (RFD 0023 U3 step 2 and 3, U4; J3; RFD 0022 S6). A
//! test instance's configuration, or a served world's pass file, declares,
//! for each project account it gives a pass, the pass's hash, a
//! `not_after` time and, on a test instance only, the genesis identifier,
//! or, on a served world only, the `issued` time the pass was made at,
//! naming the account by its label. A served world's declaration names no
//! genesis: it has none, and its pass file lives in its data directory, so
//! it is not copied to another world without that world's ledger (RFD 0022,
//! Ambiguity 3). The caller gives the pass lifetime: [`PROJECT_PASS_LIFETIME`]
//! on a test instance, the configured one on a served world, which may be
//! no longer than [`PROJECT_PASS_CEILING`] (Ambiguity 4); a lifetime of
//! none, or longer than the ledger's replay allows, is refused. At every
//! start [`Enrolment::settle_project_passes`] takes the declarations and
//! checks every one before it writes anything, by the server's own clock
//! (M14; controller's ruling 5). It refuses, so that the server stays shut,
//! a declaration whose hash is revoked, in the ledger or in memory; whose
//! `not_after` is at or before now, or more than the lifetime after now on
//! a test instance (RFD 0023 U3 step 2), or before its `issued` time or
//! more than the lifetime after it on a served world, strictly, with no
//! skew (see [`check_declared_time`]; the pass issued is capped at the
//! lifetime after now on both); whose `issued` time is missing on a served
//! world or given on a test instance; whose genesis is not this ledger's, or is given on an unmarked ledger,
//! or missing on a marked one; whose label names no project account; which
//! shares an account or hash with another; whose hash is another account's
//! pass; or
//! whose pass is already issued and has expired, or whose `not_after` has
//! been lowered below the expiry it was issued with (that expiry stands, so
//! rotation or removal is how a pass is ended sooner). Then, for each project
//! account in ledger order, one entry: a hash seen for the first time is
//! issued, expiring at the earlier of `not_after` and the lifetime on, a
//! second, independent cap; and every other pass of the account not yet
//! revoked is revoked, so that an account holds at most one live pass (U3.3). An
//! account with no declaration has every pass revoked (U4: removing the
//! hash and restarting revokes; ruling 10). A hash already issued to its
//! own account writes nothing. The pass record carries the terms version
//! the account was created with.
//!
//! *Ending them* (RFD 0025 K7 off). [`Enrolment::revoke_project_passes`]
//! writes one entry revoking every pass of every project account not yet
//! revoked, expired or not, and nothing when there is none. A DID account's passes are untouched.
//!
//! No error or `Debug` here holds a DID or a hash. Account identifiers
//! appear in answers and in the interface's log (M7, M11).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io::Read;

use sha2::{Digest, Sha256};

use crate::ledger::{
    ANCHOR_LOCAL, Entry, FOR_PROJECT_SESSIONS, Ledger, LedgerError, PASS_HASH_FN, Record,
    TEST_INSTANCE_MARK,
};
use crate::passes::{Lookup, PassTable, Refusal, Revoked};

/// How far ahead of the server's clock a ledger entry may be dated at
/// replay: five minutes, for a clock stepped back a little since the entry
/// was written (see the module's documentation).
pub const CLOCK_SKEW: u64 = 5 * 60;

/// `secs`, seconds since the Unix epoch, as an RFC 3339 UTC time to the
/// second, for a refusal that names the server's clock (the review of #59).
/// Any `u64` is shown, never a panic.
pub fn utc(secs: u64) -> String {
    let (days, rem) = (i128::from(secs / 86_400), secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i128::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// A gap of `secs` seconds, in days, hours, minutes and seconds.
pub fn gap(secs: u64) -> String {
    format!(
        "{}d {:02}h {:02}m {:02}s",
        secs / 86_400,
        secs % 86_400 / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// How long a pass lives: 30 days, RFD 0008 I4's guess, which M14 keeps.
pub const PASS_LIFETIME: u64 = 30 * 24 * 60 * 60;

/// RFC 4648's base32 alphabet, in lowercase.
const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// `bytes` in base32, lowercase, without padding.
fn base32(bytes: &[u8]) -> String {
    let mut out = String::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(BASE32[((acc >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(BASE32[((acc << (5 - bits)) & 31) as usize]));
    }
    out
}

/// A pass's tag: eight base32 characters of SHA-256 over `ddtag1:` and its
/// hash (see the module's documentation).
pub fn pass_tag(hash: &str) -> String {
    let digest = Sha256::digest(format!("ddtag1:{hash}").as_bytes());
    base32(&digest)[..8].to_string()
}

/// A new account identifier: `acct-` and 160 random bits from the operating
/// system, in base32 (RFD 0008 I1).
pub fn new_account() -> std::io::Result<String> {
    let mut bytes = [0u8; 20];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("acct-{}", base32(&bytes)))
}

/// A new project pass: `ddpass1_` and 256 random bits from the operating
/// system in lowercase base32 without padding, 52 characters (RFD 0019
/// M14; RFD 0023 U3), as `scripts/project-pass` makes one. Returned as
/// bytes so the caller can zero them once written.
pub fn new_project_pass() -> std::io::Result<Vec<u8>> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut pass = b"ddpass1_".to_vec();
    pass.extend_from_slice(base32(&bytes).as_bytes());
    bytes.fill(0);
    Ok(pass)
}

/// How many project accounts a test instance may hold: two, as the project
/// owner answered RFD 0023's O2, so that an attack can check that one cannot
/// see or act for the other (U1). A third takes his recorded word.
pub const MAX_PROJECT_ACCOUNTS: usize = 2;

/// How many project accounts a served world's (unmarked) ledger may hold:
/// three, by RFD 0025 K6.2 ("at most two on one world without his recorded
/// word") and Z17 as RFD 0041 amends it, which records his word.
pub const MAX_SERVED_PROJECT_ACCOUNTS: usize = 3;

/// A new test instance identifier: `inst-` and 160 random bits from the
/// operating system, in base32 (RFD 0023 U2).
pub fn new_instance() -> std::io::Result<String> {
    let mut bytes = [0u8; 20];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("inst-{}", base32(&bytes)))
}

/// `prefix` and 32 lowercase base32 characters.
fn is_random_id(s: &str, prefix: &str) -> bool {
    s.strip_prefix(prefix).is_some_and(|id| {
        id.len() == 32 && id.bytes().all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7'))
    })
}

/// Whether `id` is a test instance identifier in its form, as
/// [`new_instance`] makes it.
pub fn is_instance_id(id: &str) -> bool {
    is_random_id(id, "inst-")
}

/// Whether `id` is an account identifier in its form, as [`new_account`]
/// makes it.
pub fn is_account_id(id: &str) -> bool {
    is_random_id(id, "acct-")
}

/// Whether `label` is a project account's label: one to sixteen lowercase
/// ASCII letters and digits, starting with a letter, such as `a` or `b`.
pub fn is_label(label: &str) -> bool {
    (1..=16).contains(&label.len())
        && label.bytes().next().is_some_and(|c| c.is_ascii_lowercase())
        && label
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// How long a project pass lives at most: a day (RFD 0023 U3), fixed in
/// reviewed code. The server caps every declared pass's expiry at this
/// after its own now, whatever the configuration says.
pub const PROJECT_PASS_LIFETIME: u64 = 24 * 60 * 60;

/// A project pass's expiry when it is issued at `now` for a declaration
/// whose `not_after` is `not_after`: the earlier of the two and `lifetime`
/// after `now`, by the server's clock (RFD 0023 U3 step 2). This cap is
/// independent of the refusal of an over-long `not_after`, which comes
/// first in [`Enrolment::settle_project_passes`]: on a served world that
/// refusal is measured from the declaration's `issued` time, which this
/// cuts back to now, so that a pass issued now never lives longer than the
/// lifetime, and it stands on its own should that refusal ever change
/// (controller's ruling 5).
pub fn project_pass_expiry(now: u64, not_after: u64, lifetime: u64) -> u64 {
    not_after.min(now.saturating_add(lifetime))
}

/// How long a project pass on a served world lives at most: seven days (RFD
/// 0025 K6.3), fixed in reviewed code. Replay keeps an unmarked ledger shut
/// on a project account's pass record that expires more than this after its
/// entry's time, and a configured lifetime longer than this is refused (RFD
/// 0022, Ambiguity 4).
pub const PROJECT_PASS_CEILING: u64 = 7 * 24 * 60 * 60;

/// A project pass as a test instance's configuration (RFD 0023 U3 step 1)
/// or a served world's pass file (RFD 0022 S6) declares it. Its `Debug`
/// shows the label and `not_after`, never the hash or the genesis
/// identifier.
#[derive(Clone, PartialEq, Eq)]
pub struct DeclaredPass {
    /// The label of the project account it is for.
    pub label: String,
    /// The pass's SHA-256, in lowercase hex.
    pub hash: String,
    /// The instance identifier of the genesis it was made for: required on
    /// a test instance, and refused on a served world, which has none.
    pub genesis: Option<String>,
    /// When the pass was made, in seconds since the Unix epoch, by the
    /// clock of whoever made it: required on a served world, whose
    /// `not_after` is capped from it, and refused on a test instance, whose
    /// `not_after` is capped from now (see [`check_declared_time`]).
    pub issued: Option<u64>,
    /// The latest expiry asked for, in seconds since the Unix epoch.
    pub not_after: u64,
}

impl fmt::Debug for DeclaredPass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeclaredPass")
            .field("label", &shown_label(&self.label))
            .field("issued", &self.issued)
            .field("not_after", &self.not_after)
            .finish_non_exhaustive()
    }
}

/// What a declared `not_after` is capped from (see [`check_declared_time`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CappedFrom {
    /// The server's clock at start: a test instance's (RFD 0023 U3 step 2).
    Now,
    /// The declaration's own `issued` time: a served world's.
    Issued,
}

/// A label as an error or `Debug` may show it: only in its form, so that a
/// hash or anything else put in its place never reaches a log.
fn shown_label(label: &str) -> String {
    if is_label(label) {
        label.to_string()
    } else {
        "(a label not in its form)".to_string()
    }
}

/// Why declared passes were refused, so that the server does not start.
/// Names a declaration by its label at most, and only a label in its form;
/// never a hash or pass.
#[derive(Debug, PartialEq, Eq)]
pub enum ProjectPassError {
    /// The configured lifetime is none, or longer than the ledger's replay
    /// allows: [`PROJECT_PASS_LIFETIME`] on a test instance,
    /// [`PROJECT_PASS_CEILING`] on a served world.
    Lifetime,
    /// The label names no project account of this ledger.
    NotAProjectAccount { label: String },
    /// The hash is not a SHA-256 in lowercase hex.
    Invalid { label: String },
    /// Two declarations share an account or a hash.
    Repeated,
    /// The declaration was made for another instance's genesis: a copied
    /// configuration (U4).
    ForeignGenesis { label: String },
    /// It names a genesis, and the ledger is a served world's, which has
    /// none (RFD 0022, Ambiguity 3).
    Genesis { label: String },
    /// It names no genesis, and the ledger is a test instance's.
    NoGenesis { label: String },
    /// Its `not_after` is at or before now, or its pass, already issued,
    /// has expired.
    Expired { label: String },
    /// Its `not_after` is more than `lifetime` seconds, the configured pass
    /// lifetime, after now on a test instance, or before its `issued` time
    /// or more than `lifetime` after it on a served world (see
    /// [`check_declared_time`]).
    TooLong {
        label: String,
        lifetime: u64,
        from: CappedFrom,
    },
    /// It names no `issued` time, and the ledger is a served world's.
    NoIssued { label: String },
    /// It names an `issued` time, and the ledger is a test instance's.
    Issued { label: String },
    /// The hash is revoked, in the ledger or in memory.
    Revoked { label: String },
    /// The hash is already another account's pass.
    Known { label: String },
    /// Its pass is issued already, and its `not_after` is now earlier than
    /// the expiry issued: an issued expiry stands, so only rotation or
    /// removal ends the pass sooner.
    Lowered { label: String },
    /// The ledger refused an entry; the error says how many were written.
    Ledger(LedgerError),
}

impl ProjectPassError {
    fn label(&self) -> Option<&str> {
        match self {
            ProjectPassError::NotAProjectAccount { label }
            | ProjectPassError::Invalid { label }
            | ProjectPassError::ForeignGenesis { label }
            | ProjectPassError::Genesis { label }
            | ProjectPassError::NoGenesis { label }
            | ProjectPassError::Expired { label }
            | ProjectPassError::TooLong { label, .. }
            | ProjectPassError::NoIssued { label }
            | ProjectPassError::Issued { label }
            | ProjectPassError::Revoked { label }
            | ProjectPassError::Known { label }
            | ProjectPassError::Lowered { label } => Some(label),
            ProjectPassError::Lifetime
            | ProjectPassError::Repeated
            | ProjectPassError::Ledger(_) => None,
        }
    }
}

impl fmt::Display for ProjectPassError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(label) = self.label() {
            write!(f, "the pass declared for project account {label} ")?;
        }
        match self {
            ProjectPassError::Lifetime => f.write_str(
                "the project pass lifetime is none, or longer than this ledger allows: seven days on a served world (RFD 0025 K6), 24 hours on a test instance (RFD 0023 U3)",
            ),
            ProjectPassError::NotAProjectAccount { .. } => {
                f.write_str("names no project account of this ledger")
            }
            ProjectPassError::Invalid { .. } => {
                f.write_str("has a hash that is not a SHA-256 in lowercase hex")
            }
            ProjectPassError::Repeated => {
                f.write_str("two declared passes share an account or a hash")
            }
            ProjectPassError::ForeignGenesis { .. } => f.write_str(
                "was made for another instance's genesis; a copied configuration is refused",
            ),
            ProjectPassError::Genesis { .. } => f.write_str(
                "names a genesis, and this ledger is a served world's, which has none (RFD 0022 S6)",
            ),
            ProjectPassError::NoGenesis { .. } => {
                f.write_str("names no genesis, and this ledger is a test instance's (RFD 0023 U4)")
            }
            ProjectPassError::Expired { .. } => {
                f.write_str("has expired, or its not_after is not after now by this server's clock")
            }
            ProjectPassError::TooLong { lifetime, from, .. } => {
                let span = if lifetime % 3_600 == 0 {
                    format!("{} hours", lifetime / 3_600)
                } else {
                    format!("{lifetime} seconds")
                };
                match from {
                    CappedFrom::Now => write!(
                        f,
                        "has a not_after more than {span} after now by this server's clock"
                    ),
                    CappedFrom::Issued => write!(
                        f,
                        "has a not_after before its issued time, or more than {span} after it (RFD 0025 K6.3)"
                    ),
                }
            }
            ProjectPassError::NoIssued { .. } => f.write_str(
                "names no issued time, and this ledger is a served world's, whose passes are capped from the time they were made; scripts/project-pass refuses such a pass file too, so remove its declaration from the pass file by hand, then make the pass again with scripts/project-pass world-issue",
            ),
            ProjectPassError::Issued { .. } => f.write_str(
                "names an issued time, and this ledger is a test instance's, whose passes are capped from now (RFD 0023 U3)",
            ),
            ProjectPassError::Revoked { .. } => {
                f.write_str("is revoked; make a new one, or remove the declaration")
            }
            ProjectPassError::Known { .. } => f.write_str("is already another account's pass"),
            ProjectPassError::Lowered { .. } => f.write_str(
                "is already issued, and its not_after is now earlier than the expiry it was issued with, which stands; to end the pass sooner, rotate it or remove the declaration",
            ),
            ProjectPassError::Ledger(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ProjectPassError {}

/// The checks of a declared pass that need only the server's clock and
/// the declaration: its `not_after` is after `now`, and within `lifetime`
/// of what it is capped from, strictly, with no skew.
///
/// - On a test instance (`marked`), it is capped from now: RFD 0023 U3
///   step 2 refuses a `not_after` "more than 24 hours off" at start, and
///   its declaration carries no issue time (U3 step 1), so `issued` is
///   refused. A pass made at its full day so keeps a start shut whose
///   clock has gone back since (the controller's ruling after #60 merged).
/// - On a served world, it is capped from its own `issued` time, which
///   `scripts/project-pass world-issue` writes, and which it must name: a
///   `not_after` before `issued`, or more than `lifetime` after it, is
///   refused. This does not depend on the server's clock, so a restart
///   whose clock lags the script's is not refused (the controller's ruling
///   superseding the skew rulings for project passes, which withdrew the
///   five minutes' skew #60 gave this check).
///
/// The pass issued is capped at `lifetime` after `now` either way
/// ([`project_pass_expiry`]), so an `issued` time set ahead gains nothing.
/// `serve` runs this on a served world's pass file before anything is
/// created, and [`Enrolment::check_project_passes`] runs it again, with
/// the checks that need the ledger.
pub fn check_declared_time(
    now: u64,
    d: &DeclaredPass,
    lifetime: u64,
    marked: bool,
) -> Result<(), ProjectPassError> {
    let label = || shown_label(&d.label);
    if d.not_after <= now {
        return Err(ProjectPassError::Expired { label: label() });
    }
    let (start, from) = match (marked, d.issued) {
        (true, None) => (now, CappedFrom::Now),
        (true, Some(_)) => return Err(ProjectPassError::Issued { label: label() }),
        (false, Some(issued)) => (issued, CappedFrom::Issued),
        (false, None) => return Err(ProjectPassError::NoIssued { label: label() }),
    };
    if d.not_after
        .checked_sub(start)
        .is_none_or(|span| span > lifetime)
    {
        return Err(ProjectPassError::TooLong {
            label: label(),
            lifetime,
            from,
        });
    }
    Ok(())
}

/// What settling the declared passes wrote. Its `Debug` shows account
/// identifiers and a count only.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Settled {
    /// The accounts given a new pass, in ledger order.
    pub issued: Vec<String>,
    /// How many passes were revoked.
    pub revoked: usize,
    /// The accounts that had a pass revoked, in ledger order.
    pub revoked_from: Vec<String>,
}

/// Whether `did` is a `did:plc` in its one form (RFD 0008 I2).
pub fn is_did_plc(did: &str) -> bool {
    did.strip_prefix("did:plc:").is_some_and(|id| {
        id.len() == 24 && id.bytes().all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7'))
    })
}

/// Whether `hash` is a pass hash in the form pass records hold it.
pub fn is_pass_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What `admit` answers: no DID and no hash (M3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admitted {
    /// The account the DID is bound to.
    pub account: String,
    /// The pass's expiry, in seconds since the Unix epoch.
    pub expires: u64,
    /// The terms version the pass carries.
    pub terms: String,
}

/// Why `admit` gave no pass. Holds no DID or hash.
#[derive(Debug)]
pub enum AdmitError {
    /// The request is not one this server takes: a DID that is not a
    /// `did:plc`, or a hash not in its form.
    Invalid(&'static str),
    /// A pass with this hash is already known, live or revoked. The
    /// interface does not tell its caller so: it answers as it does when it
    /// cannot carry a request out (see `crates/downdelving/src/interface.rs`).
    Known,
    /// The acceptance is not of the version in force, or there is none on a
    /// first enrolment.
    Terms,
    /// The ledger refused the entry: nothing was enrolled (M4).
    Ledger(LedgerError),
}

impl fmt::Display for AdmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AdmitError::Invalid(why) => write!(f, "invalid: {why}"),
            AdmitError::Known => f.write_str("a pass with this hash is already known"),
            AdmitError::Terms => f.write_str(
                "terms: the acceptance is not of the version in force, or a first enrolment has none",
            ),
            AdmitError::Ledger(e) => write!(f, "the ledger refused the enrolment: {e}"),
        }
    }
}

/// One live pass as `passes` lists it: its tag, never its hash (M11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedPass {
    pub tag: String,
    /// When it was issued, in seconds since the Unix epoch.
    pub issued: u64,
    /// When it expires, in seconds since the Unix epoch.
    pub expires: u64,
    /// The terms version it carries.
    pub terms: String,
}

/// Which of an account's passes `revoke` takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Which {
    All,
    Tags(Vec<String>),
}

/// A revocation the ledger refused: held in memory until the server
/// restarts, and to be repeated after it. Holds no DID or hash.
#[derive(Debug, PartialEq, Eq)]
pub struct Unrecorded(pub LedgerError);

impl fmt::Display for Unrecorded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A project account (RFD 0023 U1), as its creation record holds it. Its
/// `Debug` shows the identifier and label, which reports may name (U7).
#[derive(Clone, PartialEq, Eq)]
pub struct ProjectAccount {
    pub account: String,
    /// The label the instance's configuration names it by.
    pub label: String,
    /// The terms version in force at its creation, which its passes carry.
    pub terms: String,
}

impl fmt::Debug for ProjectAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectAccount")
            .field("account", &self.account)
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

/// The ledger, the live-pass table, and the bindings and acceptances,
/// replayed. Its `Debug` shows counts only.
pub struct Enrolment {
    pub(crate) ledger: Ledger,
    passes: PassTable,
    /// DID to account.
    accounts: HashMap<String, String>,
    /// Accounts bound, to refuse a second binding of one.
    bound: HashSet<String>,
    /// Account to the terms version it last accepted.
    accepted: HashMap<String, String>,
    /// The genesis record's instance identifier, if the ledger is marked
    /// (RFD 0023 U2).
    instance: Option<String>,
    /// The project accounts, in ledger order (RFD 0023 U1; RFD 0022 S6).
    project: Vec<ProjectAccount>,
    /// Accounts named by a pass record so far, so that no project account
    /// is created after one (see the module's documentation).
    passed: HashSet<String>,
}

impl fmt::Debug for Enrolment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Enrolment")
            .field("accounts", &self.accounts.len())
            .field("marked", &self.instance.is_some())
            .field("project_accounts", &self.project.len())
            .field("passes", &self.passes)
            .finish()
    }
}

impl Enrolment {
    /// Replays every entry the ledger opened with, at `now` by the server's
    /// clock. An error means the ledger holds records this server cannot
    /// read with certainty, or dated beyond that clock (see the module's
    /// documentation), and the server stays shut (A6).
    pub fn start(ledger: Ledger, entries: &[Entry], now: u64) -> Result<Enrolment, LedgerError> {
        if let Some(entry) = entries
            .iter()
            .find(|entry| entry.time > now.saturating_add(CLOCK_SKEW))
        {
            return Err(LedgerError(format!(
                "ledger entry {} is dated {} (UTC), {} after this server's clock, {} (UTC): more than five minutes ahead. The clock is behind, as at a boot before time sync, or the ledger is forged; the server stays shut",
                entry.seq,
                utc(entry.time),
                gap(entry.time - now),
                utc(now)
            )));
        }
        let mut e = Enrolment {
            ledger,
            passes: PassTable::replay(entries)?,
            accounts: HashMap::new(),
            bound: HashSet::new(),
            accepted: HashMap::new(),
            instance: None,
            project: Vec::new(),
            passed: HashSet::new(),
        };
        for entry in entries {
            e.apply_project(entry)?;
            e.apply_accounts(entry)?;
        }
        e.check_project_expiries(entries, now)?;
        Ok(e)
    }

    /// On a test instance, keeps the server shut on a project account's
    /// pass record expiring more than [`PROJECT_PASS_LIFETIME`] after `now`,
    /// with no skew: RFD 0023 U3 step 2 refuses a `not_after` "more than 24
    /// hours off", replayed as declared (the controller's ruling on #62). A
    /// served world's records are capped from their own entry's time
    /// instead, in [`Enrolment::apply_project`] (see the module's
    /// documentation).
    fn check_project_expiries(&self, entries: &[Entry], now: u64) -> Result<(), LedgerError> {
        if self.instance.is_none() {
            return Ok(());
        }
        let latest = now.saturating_add(PROJECT_PASS_LIFETIME);
        for entry in entries {
            for record in &entry.records {
                if let Record::Pass {
                    account, expires, ..
                } = record
                    && *expires > latest
                    && self.project_account_of(account).is_some()
                {
                    return Err(LedgerError(format!(
                        "ledger entry {}: a project account's pass record expires at {} (UTC), more than 24 hours (RFD 0023 U3) after this server's clock, {} (UTC), by {}: the clock is behind, or the ledger is forged; the server stays shut",
                        entry.seq,
                        utc(*expires),
                        utc(now),
                        gap(*expires - latest)
                    )));
                }
            }
        }
        Ok(())
    }

    /// Takes in an entry's genesis and project accounts, holding a marked
    /// ledger to what this code writes, and any ledger to RFD 0022 Q4 and
    /// RFD 0025 K6.3 (see the module's documentation). Checks the whole
    /// entry first, its bindings included, then changes. Errors name no
    /// identifier.
    fn apply_project(&mut self, entry: &Entry) -> Result<(), LedgerError> {
        let shut = |why: &str| {
            Err(LedgerError(format!(
                "ledger entry {}: {why}; the server stays shut",
                entry.seq
            )))
        };
        // RFD 0022 Q4: the accounts this entry binds, whatever their place
        // in it, so that a binding beside its account's creation is caught
        // before either is taken in.
        let bound_here: HashSet<&String> = entry
            .records
            .iter()
            .filter_map(|r| match r {
                Record::Binding { account, .. } => Some(account),
                _ => None,
            })
            .collect();
        let mut instance = self.instance.clone();
        let mut project = self.project.clone();
        // Accounts this entry's pass records name, so far.
        let mut passed_here: HashSet<&String> = HashSet::new();
        for (i, record) in entry.records.iter().enumerate() {
            match record {
                Record::Genesis {
                    instance: id,
                    test_instance,
                } => {
                    if entry.seq != 0 || i != 0 || entry.records.len() != 1 {
                        return shut(
                            "a genesis record stands anywhere but alone in the first entry",
                        );
                    }
                    if test_instance != TEST_INSTANCE_MARK {
                        return shut("a genesis record does not carry the test instance's mark");
                    }
                    if !is_instance_id(id) {
                        return shut("a genesis record's instance identifier is not in its form");
                    }
                    instance = Some(id.clone());
                }
                Record::Account {
                    account,
                    label,
                    anchor,
                    for_,
                    terms,
                } => {
                    if anchor != ANCHOR_LOCAL || for_ != FOR_PROJECT_SESSIONS {
                        return shut("a project account's anchor or purpose is not RFD 0023's");
                    }
                    if !is_account_id(account) || !is_label(label) || terms.is_empty() {
                        return shut(
                            "a project account's identifier, label or terms is not in its form",
                        );
                    }
                    if self.bound.contains(account) || bound_here.contains(account) {
                        return shut(
                            "an account is both bound to a DID and for project sessions (RFD 0022 Q4)",
                        );
                    }
                    if project
                        .iter()
                        .any(|p| &p.account == account || &p.label == label)
                    {
                        return shut("a project account or its label is created a second time");
                    }
                    if self.passed.contains(account) || passed_here.contains(account) {
                        return shut(
                            "a project account is created after a pass record naming its identifier",
                        );
                    }
                    let max = if instance.is_some() {
                        MAX_PROJECT_ACCOUNTS
                    } else {
                        MAX_SERVED_PROJECT_ACCOUNTS
                    };
                    if project.len() >= max {
                        return shut(
                            "a ledger holds more project accounts than it may: two on a test instance (RFD 0023 U1), three on a served world (RFD 0025 K6, Z17 as RFD 0041 amends it)",
                        );
                    }
                    project.push(ProjectAccount {
                        account: account.clone(),
                        label: label.clone(),
                        terms: terms.clone(),
                    });
                }
                Record::Binding { .. } if instance.is_some() => {
                    return shut("a test instance's ledger holds a DID binding");
                }
                Record::Pass {
                    account,
                    terms,
                    expires,
                    ..
                } if instance.is_some() => {
                    let Some(p) = project.iter().find(|p| &p.account == account) else {
                        return shut(
                            "a test instance's ledger holds a pass record for an account that is not one of its project accounts",
                        );
                    };
                    if *terms != p.terms {
                        return shut(
                            "a test instance's pass record carries terms other than its account's creation terms",
                        );
                    }
                    if *expires > entry.time.saturating_add(PROJECT_PASS_LIFETIME) {
                        return shut(
                            "a test instance's pass record expires more than a day after it was issued (RFD 0023 U3)",
                        );
                    }
                    passed_here.insert(account);
                }
                Record::Pass {
                    account,
                    terms,
                    expires,
                    ..
                } => {
                    let p = project.iter().find(|p| &p.account == account);
                    if p.is_some_and(|p| *terms != p.terms) {
                        return shut(
                            "a project account's pass record carries terms other than its creation terms",
                        );
                    }
                    // RFD 0025 K6.3, from the record's own issue time, its
                    // entry's, strictly: not before it, and not more than
                    // seven days after it. The entry's time is bounded by
                    // the server's clock in `start` (see the module's
                    // documentation).
                    if p.is_some()
                        && expires
                            .checked_sub(entry.time)
                            .is_none_or(|span| span > PROJECT_PASS_CEILING)
                    {
                        return shut(
                            "a project account's pass record expires before it was issued, or more than seven days after it (RFD 0025 K6)",
                        );
                    }
                    passed_here.insert(account);
                }
                Record::Acceptance { .. } if instance.is_some() => {
                    return shut(
                        "a test instance's ledger holds an acceptance, which this code never writes there",
                    );
                }
                _ => {}
            }
        }
        self.instance = instance;
        self.project = project;
        self.passed.extend(passed_here.into_iter().cloned());
        Ok(())
    }

    /// The project account whose identifier is `account`, if it is one (RFD
    /// 0023 U1; RFD 0022 S6), for the front door's gate (RFD 0022 Q4).
    pub fn project_account_of(&self, account: &str) -> Option<&ProjectAccount> {
        self.project.iter().find(|p| p.account == account)
    }

    /// The instance identifier of the ledger's genesis record, if the
    /// ledger is a test instance's (RFD 0023 U2).
    pub fn instance(&self) -> Option<&str> {
        self.instance.as_deref()
    }

    /// The project accounts, in ledger order (RFD 0023 U1).
    pub fn project_accounts(&self) -> &[ProjectAccount] {
        &self.project
    }

    /// RFD 0023 U2: marks a new ledger as a scratch test instance's, at
    /// `now`, by writing entry 0 holding one genesis record with a new
    /// instance identifier, which it returns. Refused on a ledger with any
    /// entry, so no ledger already in use can gain the mark this way.
    pub fn mark(&mut self, now: u64) -> Result<String, LedgerError> {
        let id = new_instance().map_err(|e| {
            LedgerError(format!(
                "cannot draw an instance identifier from the operating system: {e}"
            ))
        })?;
        self.mark_with(now, &id)?;
        Ok(id)
    }

    /// [`Enrolment::mark`], with an identifier the caller drew with
    /// [`new_instance`] beforehand, as `serve` does to name the second
    /// copy's directory after it. Refused, writing nothing, for an
    /// identifier not in its form, and on a ledger with any entry.
    pub fn mark_with(&mut self, now: u64, id: &str) -> Result<(), LedgerError> {
        if !is_instance_id(id) {
            return Err(LedgerError(
                "an instance identifier not in its form is refused".into(),
            ));
        }
        if self.instance.is_some() || !self.ledger.is_empty() {
            return Err(LedgerError(
                "only a new, empty ledger is marked as a test instance's (RFD 0023 U2)".into(),
            ));
        }
        let id = id.to_string();
        let entry = self.ledger.append(
            now,
            vec![Record::Genesis {
                instance: id.clone(),
                test_instance: TEST_INSTANCE_MARK.to_string(),
            }],
        )?;
        self.apply_project(&entry)?;
        Ok(())
    }

    /// RFD 0023 U1, RFD 0022 S6: creates, at `now`, a project account for
    /// each of `labels` the ledger does not already hold, with the terms
    /// version `terms`, in one entry, and returns the new identifiers in the
    /// order of `labels`. Writes nothing when every label has its account.
    /// A marked or an unmarked ledger takes them alike: whether this start
    /// may create them is `serve`'s to decide (RFD 0025 K7).
    ///
    /// Refused, with nothing written, for a label not in its form or given
    /// twice, for empty terms, for terms other than the
    /// existing accounts' (a new terms version takes a new instance, RFD
    /// 0023's I9 reading), and when more than [`MAX_PROJECT_ACCOUNTS`] would
    /// result. Accounts are permanent: a label left out is not removed.
    pub fn create_project_accounts(
        &mut self,
        now: u64,
        labels: &[&str],
        terms: &str,
    ) -> Result<Vec<String>, LedgerError> {
        let refuse = |why: &str| Err(LedgerError(format!("project accounts refused: {why}")));
        if terms.is_empty() {
            return refuse("no terms version is given");
        }
        if self.project.iter().any(|p| p.terms != terms) {
            return refuse(
                "the terms version differs from the one the accounts were created with; a new terms version takes a new instance",
            );
        }
        let mut seen = HashSet::new();
        for label in labels {
            if !is_label(label) {
                return refuse("a label is not one to sixteen lowercase letters and digits");
            }
            if !seen.insert(*label) {
                return refuse("a label is given twice");
            }
        }
        let new: Vec<&str> = labels
            .iter()
            .copied()
            .filter(|l| !self.project.iter().any(|p| p.label == *l))
            .collect();
        let max = if self.instance().is_some() {
            MAX_PROJECT_ACCOUNTS
        } else {
            MAX_SERVED_PROJECT_ACCOUNTS
        };
        if self.project.len() + new.len() > max {
            return refuse(
                "a ledger holds at most two project accounts on a test instance (RFD 0023 U1) and three on a served world (RFD 0025 K6, Z17 as RFD 0041 amends it)",
            );
        }
        if new.is_empty() {
            return Ok(Vec::new());
        }
        let mut ids: Vec<String> = Vec::with_capacity(new.len());
        while ids.len() < new.len() {
            let id = new_account().map_err(|e| {
                LedgerError(format!(
                    "cannot draw an account identifier from the operating system: {e}"
                ))
            })?;
            if !ids.contains(&id)
                && self.project_account_of(&id).is_none()
                && !self.bound.contains(&id)
                && !self.passed.contains(&id)
            {
                ids.push(id);
            }
        }
        let records = new
            .iter()
            .zip(&ids)
            .map(|(label, account)| Record::Account {
                account: account.clone(),
                label: (*label).to_string(),
                anchor: ANCHOR_LOCAL.to_string(),
                for_: FOR_PROJECT_SESSIONS.to_string(),
                terms: terms.to_string(),
            })
            .collect();
        let entry = self.ledger.append(now, records)?;
        self.apply_project(&entry)?;
        Ok(ids)
    }

    /// Takes in an entry's bindings and acceptances. Checks first, then
    /// changes. A binding of a project account keeps the server shut (RFD
    /// 0022 Q4); [`Enrolment::apply_project`] catches it first when both
    /// records are in one entry.
    fn apply_accounts(&mut self, entry: &Entry) -> Result<(), LedgerError> {
        let mut dids = HashSet::new();
        let mut accounts = HashSet::new();
        for record in &entry.records {
            if let Record::Binding { account, .. } = record
                && self.project_account_of(account).is_some()
            {
                return Err(LedgerError(format!(
                    "ledger entry {}: an account is both bound to a DID and for project sessions (RFD 0022 Q4); the server stays shut",
                    entry.seq
                )));
            }
            if let Record::Binding { account, did } = record
                && (self.accounts.contains_key(did)
                    || self.bound.contains(account)
                    || !dids.insert(did)
                    || !accounts.insert(account))
            {
                return Err(LedgerError(format!(
                    "ledger entry {}: a DID or an account is bound a second time; the server stays shut",
                    entry.seq
                )));
            }
        }
        for record in &entry.records {
            match record {
                Record::Binding { account, did } => {
                    self.accounts.insert(did.clone(), account.clone());
                    self.bound.insert(account.clone());
                }
                Record::Acceptance { account, terms } => {
                    self.accepted.insert(account.clone(), terms.clone());
                }
                Record::Pass { .. }
                | Record::Revocation { .. }
                | Record::Genesis { .. }
                | Record::Account { .. } => {}
            }
        }
        Ok(())
    }

    /// Checks, at `now`, the declared passes as
    /// [`Enrolment::settle_project_passes`] would, and writes nothing.
    /// `pending` names labels whose accounts are still to be created at
    /// this start: a declaration for one is checked as for an account with
    /// no pass yet. `lifetime` is as for
    /// [`Enrolment::settle_project_passes`]. `serve` calls this before it
    /// creates any account, so that a refused declaration leaves the ledger
    /// as it was.
    pub fn check_project_passes(
        &self,
        now: u64,
        declared: &[DeclaredPass],
        pending: &[&str],
        lifetime: u64,
    ) -> Result<(), ProjectPassError> {
        self.check_declared(now, declared, pending, lifetime)
            .map(drop)
    }

    /// The checks of [`Enrolment::settle_project_passes`]: for each project
    /// account, by index, its declaration and whether its hash is new.
    fn check_declared<'a>(
        &self,
        now: u64,
        declared: &'a [DeclaredPass],
        pending: &[&str],
        lifetime: u64,
    ) -> Result<Vec<Option<(&'a DeclaredPass, bool)>>, ProjectPassError> {
        let instance = self.instance.as_deref();
        // The longest lifetime this ledger's replay takes back (RFD 0023
        // U3; RFD 0025 K6.3).
        let cap = match instance {
            Some(_) => PROJECT_PASS_LIFETIME,
            None => PROJECT_PASS_CEILING,
        };
        if lifetime == 0 || lifetime > cap {
            return Err(ProjectPassError::Lifetime);
        }
        let mut labels = HashSet::new();
        let mut hashes = HashSet::new();
        // For each account index, its declaration and whether it is new.
        let mut wanted: Vec<Option<(&DeclaredPass, bool)>> = vec![None; self.project.len()];
        for d in declared {
            let label = || shown_label(&d.label);
            let at = self.project.iter().position(|p| p.label == d.label);
            if at.is_none() && !pending.contains(&d.label.as_str()) {
                return Err(ProjectPassError::NotAProjectAccount { label: label() });
            }
            if !is_pass_hash(&d.hash) {
                return Err(ProjectPassError::Invalid { label: label() });
            }
            if !labels.insert(&d.label) || !hashes.insert(&d.hash) {
                return Err(ProjectPassError::Repeated);
            }
            match (instance, d.genesis.as_deref()) {
                (Some(instance), Some(genesis)) if genesis != instance => {
                    return Err(ProjectPassError::ForeignGenesis { label: label() });
                }
                (Some(_), None) => return Err(ProjectPassError::NoGenesis { label: label() }),
                (None, Some(_)) => return Err(ProjectPassError::Genesis { label: label() }),
                _ => {}
            }
            check_declared_time(now, d, lifetime, instance.is_some())?;
            let account = at.map(|at| self.project[at].account.as_str());
            let new = match self.passes.lookup_hash(&d.hash, now) {
                Lookup::Refused(Refusal::Revoked) => {
                    return Err(ProjectPassError::Revoked { label: label() });
                }
                Lookup::Refused(Refusal::Unknown) => true,
                _ if account.is_none() || self.passes.account_of(&d.hash) != account => {
                    return Err(ProjectPassError::Known { label: label() });
                }
                Lookup::Refused(Refusal::Expired) => {
                    return Err(ProjectPassError::Expired { label: label() });
                }
                Lookup::Live(p) if d.not_after < p.expires => {
                    return Err(ProjectPassError::Lowered { label: label() });
                }
                Lookup::Live(_) => false,
            };
            if let Some(at) = at {
                wanted[at] = Some((d, new));
            }
        }
        Ok(wanted)
    }

    /// RFD 0023 U3 step 2 and 3, U4; RFD 0022 S6: settles the declared
    /// project passes at `now`, by the server's clock, at start, before
    /// anything listens. `lifetime` is the longest a pass issued now may
    /// live: [`PROJECT_PASS_LIFETIME`] on a test instance, the configured
    /// one on a served world, at most [`PROJECT_PASS_CEILING`]. Checks every
    /// declaration first and writes nothing if any fails; then writes one
    /// entry per project account that needs one, in ledger order (see the
    /// module's documentation).
    ///
    /// If the ledger refuses an entry partway, the entries before it stay
    /// written, the error says how many, and the server does not start; any
    /// revocation in the refused entry is held in memory meanwhile. The
    /// next start settles again from what was written, so it repeats
    /// nothing already done.
    pub fn settle_project_passes(
        &mut self,
        now: u64,
        declared: &[DeclaredPass],
        lifetime: u64,
    ) -> Result<Settled, ProjectPassError> {
        // --- Check every declaration. ---
        let wanted = self.check_declared(now, declared, &[], lifetime)?;
        // --- Write, one entry per account. ---
        let mut plans: Vec<Vec<Record>> = Vec::new();
        let mut issued_by: Vec<Option<String>> = Vec::new();
        let mut owners: Vec<String> = Vec::new();
        for (p, want) in self.project.iter().zip(&wanted) {
            let mut records = Vec::new();
            let keep = match want {
                Some((d, true)) => {
                    records.push(Record::Pass {
                        account: p.account.clone(),
                        hash_fn: PASS_HASH_FN.to_string(),
                        hash: d.hash.clone(),
                        terms: p.terms.clone(),
                        expires: project_pass_expiry(now, d.not_after, lifetime),
                    });
                    Some(d.hash.as_str())
                }
                Some((d, false)) => Some(d.hash.as_str()),
                None => None,
            };
            let mut others: Vec<&str> = self
                .passes
                .hashes_of(&p.account)
                .into_iter()
                .filter(|h| Some(*h) != keep && !self.passes.revoked_in_ledger(h))
                .collect();
            others.sort_unstable();
            records.extend(others.into_iter().map(|h| Record::Revocation {
                hash_fn: PASS_HASH_FN.to_string(),
                hash: h.to_string(),
            }));
            if !records.is_empty() {
                issued_by.push(matches!(want, Some((_, true))).then(|| p.account.clone()));
                owners.push(p.account.clone());
                plans.push(records);
            }
        }
        let total = plans.len();
        let mut settled = Settled::default();
        for (done, ((records, issued), owner)) in
            plans.into_iter().zip(issued_by).zip(owners).enumerate()
        {
            let revoking: Vec<String> = records
                .iter()
                .filter_map(|r| match r {
                    Record::Revocation { hash, .. } => Some(hash.clone()),
                    _ => None,
                })
                .collect();
            match self.ledger.append(now, records) {
                Ok(entry) => {
                    // Checked above as the table and replay check it.
                    self.passes
                        .apply(&entry)
                        .map_err(ProjectPassError::Ledger)?;
                    self.apply_project(&entry)
                        .map_err(ProjectPassError::Ledger)?;
                    settled.issued.extend(issued);
                    settled.revoked += revoking.len();
                    if !revoking.is_empty() {
                        settled.revoked_from.push(owner);
                    }
                }
                Err(LedgerError(why)) => {
                    for hash in &revoking {
                        self.passes.hold(hash);
                    }
                    return Err(ProjectPassError::Ledger(LedgerError(format!(
                        "the ledger refused the project passes' entry after {done} of {total} were written ({why}); the server stays shut, and the next start settles the passes again"
                    ))));
                }
            }
        }
        Ok(settled)
    }

    /// RFD 0025 K7 off: revokes, at `now`, every pass of every project
    /// account not yet revoked in the ledger, expired or not, as
    /// [`Enrolment::settle_project_passes`] does, in one entry, and returns
    /// how many; so none is live again however the clock moves. Writes
    /// nothing when every one is revoked already. A DID account's passes are
    /// untouched.
    ///
    /// If the ledger refuses the entry, each pass is held revoked in memory
    /// until the server restarts, and the error says so; the caller keeps
    /// the server shut, and the next start revokes them again.
    pub fn revoke_project_passes(&mut self, now: u64) -> Result<usize, LedgerError> {
        let mut hashes: Vec<String> = self
            .project
            .iter()
            .flat_map(|p| self.passes.hashes_of(&p.account))
            .filter(|h| !self.passes.revoked_in_ledger(h))
            .map(str::to_string)
            .collect();
        hashes.sort_unstable();
        hashes.dedup();
        if hashes.is_empty() {
            return Ok(0);
        }
        let records = hashes
            .iter()
            .map(|h| Record::Revocation {
                hash_fn: PASS_HASH_FN.to_string(),
                hash: h.clone(),
            })
            .collect();
        match self.ledger.append(now, records) {
            Ok(entry) => {
                // Revocations of known passes: the table takes them.
                self.passes.apply(&entry)?;
                self.apply_project(&entry)?;
                Ok(hashes.len())
            }
            Err(LedgerError(why)) => {
                for hash in &hashes {
                    self.passes.hold(hash);
                }
                Err(LedgerError(format!(
                    "the ledger refused the entry revoking the project passes ({why}); they are refused in memory until the server restarts, and the next start revokes them again"
                )))
            }
        }
    }

    /// `admit` (M11): enrols `did`, at `now` by the server's clock, with a
    /// pass whose hash is `hash`. `accepted` is the terms version accepted,
    /// or `None` to renew under the one already accepted; `in_force` is the
    /// configured version (M13). The caller has checked the allowlist (M3,
    /// M12).
    pub fn admit(
        &mut self,
        now: u64,
        did: &str,
        accepted: Option<&str>,
        in_force: &str,
        hash: &str,
    ) -> Result<Admitted, AdmitError> {
        // RFD 0023 J2, J5: no DID is bound in a test instance's ledger.
        if self.instance.is_some() {
            return Err(AdmitError::Invalid("a test instance"));
        }
        if !is_did_plc(did) {
            return Err(AdmitError::Invalid("not a did:plc"));
        }
        if !is_pass_hash(hash) {
            return Err(AdmitError::Invalid("not a pass hash"));
        }
        if self.passes.knows(hash) {
            return Err(AdmitError::Known);
        }
        let existing = self.accounts.get(did).cloned();
        let terms = match (accepted, &existing) {
            (Some(v), _) if v == in_force => v.to_string(),
            (Some(_), _) => return Err(AdmitError::Terms),
            (None, Some(account)) => match self.accepted.get(account) {
                Some(v) => v.clone(),
                None => return Err(AdmitError::Terms),
            },
            (None, None) => return Err(AdmitError::Terms),
        };
        let account = match existing {
            Some(account) => account,
            None => loop {
                let id = new_account().map_err(|e| {
                    AdmitError::Ledger(LedgerError(format!(
                        "cannot draw an account identifier from the operating system: {e}"
                    )))
                })?;
                if !self.bound.contains(&id)
                    && self.project_account_of(&id).is_none()
                    && !self.passed.contains(&id)
                {
                    break id;
                }
            },
        };
        let expires = now.saturating_add(PASS_LIFETIME);
        let mut records = Vec::with_capacity(3);
        if !self.accounts.contains_key(did) {
            records.push(Record::Binding {
                account: account.clone(),
                did: did.to_string(),
            });
        }
        if accepted.is_some() {
            records.push(Record::Acceptance {
                account: account.clone(),
                terms: terms.clone(),
            });
        }
        records.push(Record::Pass {
            account: account.clone(),
            hash_fn: PASS_HASH_FN.to_string(),
            hash: hash.to_string(),
            terms: terms.clone(),
            expires,
        });
        let entry = self
            .ledger
            .append(now, records)
            .map_err(AdmitError::Ledger)?;
        // The entry was checked above as the table, replay and the bindings
        // check it, so none refuses it now.
        self.passes.apply(&entry).map_err(AdmitError::Ledger)?;
        self.apply_project(&entry).map_err(AdmitError::Ledger)?;
        self.apply_accounts(&entry).map_err(AdmitError::Ledger)?;
        Ok(Admitted {
            account,
            expires,
            terms,
        })
    }

    /// `passes` (M11): the live passes of the account bound to `did` at
    /// `now`, in order of issue. None for a DID with no account.
    pub fn passes(&self, did: &str, now: u64) -> Vec<ListedPass> {
        let Some(account) = self.accounts.get(did) else {
            return Vec::new();
        };
        let mut listed: Vec<ListedPass> = self
            .passes
            .hashes_of(account)
            .into_iter()
            .filter_map(|hash| match self.passes.lookup_hash(hash, now) {
                Lookup::Live(p) => Some(ListedPass {
                    tag: pass_tag(hash),
                    issued: p.issued,
                    expires: p.expires,
                    terms: p.terms,
                }),
                Lookup::Refused(_) => None,
            })
            .collect();
        listed.sort_by(|a, b| (a.issued, &a.tag).cmp(&(b.issued, &b.tag)));
        listed
    }

    /// `revoke` (M11): revokes the passes of the account bound to `did`
    /// that `which` names, at `now`. Returns how many revocations were
    /// recorded. An error means the ledger refused at least one: each
    /// refused one is held in memory until restart, and is to be repeated.
    pub fn revoke(&mut self, now: u64, did: &str, which: &Which) -> Result<usize, Unrecorded> {
        let Some(account) = self.accounts.get(did) else {
            return Ok(0);
        };
        let hashes: Vec<String> = self
            .passes
            .hashes_of(account)
            .into_iter()
            .filter(|hash| match which {
                Which::All => true,
                Which::Tags(tags) => tags.contains(&pass_tag(hash)),
            })
            .map(str::to_string)
            .collect();
        let mut recorded = 0;
        let mut refused = None;
        // Every one is tried, so that each is at least held in memory.
        for hash in hashes {
            match self.passes.revoke(&mut self.ledger, now, &hash) {
                Ok(Revoked::Recorded) => recorded += 1,
                Ok(Revoked::Unchanged) => {}
                Err(e) => refused = Some(e),
            }
        }
        match refused {
            Some(e) => Err(Unrecorded(e)),
            None => Ok(recorded),
        }
    }

    /// `revoke-pass` (M11): revokes the pass whose hash is `hash`, if it is
    /// known and not already revoked, at `now`. Answers `Ok` alike for a
    /// live, unknown or revoked hash; an error says only that the ledger is
    /// refusing writes, the same for any hash (see the module's
    /// documentation for the one call that differs).
    pub fn revoke_pass(&mut self, now: u64, hash: &str) -> Result<(), Unrecorded> {
        let held = self.passes.revoke(&mut self.ledger, now, hash).is_err();
        if held || self.ledger.refuses_writes() {
            let after = if self.ledger.refused_entry_may_remain() {
                "after it, a revocation may take effect or the pass may be live again"
            } else {
                "after it, the pass may be live again"
            };
            return Err(Unrecorded(LedgerError(format!(
                "the ledger is refusing writes until the server restarts, so a revocation cannot be recorded; if the pass was live it is refused until the restart; {after}; repeat the revocation after the restart"
            ))));
        }
        Ok(())
    }

    /// The account bound to `did`, if any, for the interface's log (M7).
    pub fn account(&self, did: &str) -> Option<&str> {
        self.accounts.get(did).map(String::as_str)
    }

    /// The account of the pass record whose hash is `hash`, whatever its
    /// state (see [`PassTable::account_of`]).
    pub fn account_of_hash(&self, hash: &str) -> Option<&str> {
        self.passes.account_of(hash)
    }

    /// Looks up a presented pass at `now` (see [`PassTable::lookup`]).
    pub fn lookup(&self, pass: &str, now: u64) -> Lookup {
        self.passes.lookup(pass, now)
    }

    /// Looks up a pass by its hash at `now` (see [`PassTable::lookup_hash`]).
    pub fn lookup_hash(&self, hash: &str, now: u64) -> Lookup {
        self.passes.lookup_hash(hash, now)
    }
}

#[cfg(test)]
mod tests;
