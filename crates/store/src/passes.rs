//! The live-pass table and lookup (RFD 0019 M14 and M17 step 2; RFD 0008 I4).
//!
//! A pass proves an account at a door (RFD 0008 I13, I14). The server holds
//! no pass, only its hash (M2, M14), in the ledger's pass records, and
//! revocations name the same hash. This table is those records replayed: it
//! is rebuilt from the ledger at every start, and from nothing else, so a
//! restore never revives a revoked pass (M14). Nothing about passes is kept
//! in the SQLite store, so a store restored from an older snapshot (RFD 0006
//! P25) has no pass to bring back.
//!
//! *Lookup.* A presented pass is hashed whole, prefix included, with
//! SHA-256, the upstream `sha2` crate (RFD 0014 H6), into lowercase hex, as
//! the porter hashes it before `admit` (M14). The porter is its own crate and
//! links no store (M6), so it hashes the same way on its own; a known-answer
//! test here pins this side. The answer is live, with the pass record's
//! account, terms version, issue time and expiry, or refused: unknown,
//! expired or revoked. The refusal's class is for the operator's log; a door
//! answers every refusal alike (I13). A pass is live until the second of its
//! expiry, by the server's clock, which may be wrong (RFD 0006 P22; M18).
//! The table is found by hash, so the time a lookup takes depends on the
//! hash, never on the pass compared byte by byte; learning about a SHA-256
//! by timing does not lead back to the pass.
//!
//! *Revocation* writes a revocation record to the ledger, then applies it.
//! Any known pass not already revoked is revoked, expired ones included:
//! expiry is by the server's clock, which may be wrong (P22), and a pass
//! that looks expired to a clock running fast is live again once the clock
//! is put right, so a found pass is revoked whatever the clock says (G4).
//! This reads M11's "Revokes it if live" as "unless already dead for good".
//! An unknown or already revoked hash writes nothing, so that `revoke-pass`,
//! which "replies the same either way" (M11), cannot be used to fill the
//! permanent ledger: every revocation written names a real pass record. A
//! hash once revoked is refused however the ledger orders its records.
//!
//! *A revocation the ledger refuses is honoured in memory until restart.*
//! The reviewer of server #10 suggested this; this step adopts it, having
//! weighed it against RFD 0006 A6 and RFD 0019 M14:
//!
//! - It claims nothing durable. The caller is told the revocation was
//!   refused, and no record of it exists, so A6, which is about recovery
//!   undoing permanent records, is not engaged: there is none to undo. P32's
//!   "refused until it can be" still holds of the record, and the ledger's
//!   one stated exception (P25, for quarantines and redactions) is not
//!   widened, since nothing is written to one copy alone.
//! - It only narrows access. P32's refusal is safe because a refused
//!   crossing is "a threshold not crossed"; for a revocation the safe
//!   direction is the other way, a pass refused. A ledger that refuses one
//!   write refuses every write until a restart, so without this a pass that
//!   was found and must be revoked "at once" (RFD 0008 G4) would stay live
//!   for as long as the server ran.
//! - M14's "a restore never revives a revoked pass" speaks of revoked
//!   passes, and a revocation the ledger refused never became one. After a
//!   restart the pass is live again, as the record says, and the revocation
//!   has to be repeated; the error says so, and [`PassTable::unrecorded`]
//!   counts what would be lost, for the operator's log. In the ledger's one
//!   residual, a refused entry that could not be cut back from a copy, the
//!   revocation may instead take effect at the next start; the error then
//!   says that, and that repeating it is still safe
//!   ([`Ledger::refused_entry_may_remain`]).
//!
//! *A ledger the table cannot read keeps the server shut* (A6, M4). The
//! ledger checks no record's values (see [`Record`]), so the table does, at
//! replay. Its rule: it refuses a record whose effect it cannot be sure of
//! in the safe direction, and accepts one that this server would not write
//! but that can only refuse a pass. Refused, so the server stays shut:
//!
//! - a pass or revocation naming a hash function other than
//!   [`PASS_HASH_FN`], or a hash not in its form. A revocation in either
//!   could never match the pass it was meant for, so taking it in would
//!   leave that pass live; a pass record in either is held to the same
//!   reading, since both sides of a hash must be read alike;
//! - two pass records with one hash, whose owner the table could not tell:
//!   a session could be given the wrong account.
//!
//! Accepted, because each only refuses or is dead data, and shutting the
//! server for it would trade a harmless oddity for an outage:
//!
//! - a revocation of a hash no pass record has, or not yet has: it refuses
//!   that hash and nothing else (a 256-bit hash names no other pass);
//! - a revocation repeated: revoking twice is revoking once;
//! - a pass whose expiry is at or before its entry's time: it is refused as
//!   expired at every lookup, whatever the clock says.
//!
//! As with the ledger's own errors, no error here quotes a record's
//! contents, and no `Debug` here prints a hash or account.
//!
//! This module adds no door, interface, command or listener (RFD 0011). The
//! interface's operations (M11, step 3) reach it through
//! [`crate::enrolment`]; the world process's revocation of a pass it finds
//! (W12) will call it too.

use std::collections::{HashMap, HashSet};

use sha2::{Digest, Sha256};

use crate::ledger::{Entry, Ledger, LedgerError, PASS_HASH_FN, Record};

/// The hash of a presented pass, as pass records hold it: SHA-256 of the
/// whole pass, in lowercase hex (M14).
pub fn pass_hash(pass: &str) -> String {
    Sha256::digest(pass.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether `hash` is in the form [`pass_hash`] gives.
fn well_formed(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A pass record, as the table holds it.
#[derive(Clone, PartialEq, Eq)]
struct Issued {
    account: String,
    terms: String,
    issued: u64,
    expires: u64,
}

/// What a lookup found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// The pass is live.
    Live(LivePass),
    /// The pass is refused. A door answers each class alike (RFD 0008 I13).
    Refused(Refusal),
}

/// A live pass's record (RFD 0008 I4, I14): what a session opened with it
/// carries, and dies with. It holds no hash. Its `Debug` shows the account
/// identifier, which public records name (RFD 0008 I1) and the interface's
/// log holds (M7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivePass {
    /// The account it proves.
    pub account: String,
    /// The terms version it carries (RFD 0008 I9, I10).
    pub terms: String,
    /// When it was issued: its entry's time, in seconds since the Unix epoch.
    pub issued: u64,
    /// When it expires, in seconds since the Unix epoch.
    pub expires: u64,
}

/// Why a pass was refused, for the operator's log only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No pass record has its hash.
    Unknown,
    /// Its expiry has come.
    Expired,
    /// It was revoked, in the ledger or, if the ledger refused, in memory.
    Revoked,
}

/// What a revocation did, when it did not fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revoked {
    /// The pass was known and not revoked; its revocation is in the ledger.
    Recorded,
    /// The hash names no pass, or one already revoked; nothing was written.
    Unchanged,
}

/// The live-pass table: every pass record and revocation, replayed. Its
/// `Debug` shows counts only, never a hash or account.
#[derive(Default)]
pub struct PassTable {
    /// Pass records by hash.
    passes: HashMap<String, Issued>,
    /// Hashes revoked in the ledger.
    revoked: HashSet<String>,
    /// Hashes whose revocation the ledger refused, refused in memory until
    /// the server restarts (see the module's documentation).
    held: HashSet<String>,
}

impl std::fmt::Debug for PassTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PassTable")
            .field("passes", &self.passes.len())
            .field("revoked", &self.revoked.len())
            .field("unrecorded", &self.held.len())
            .finish()
    }
}

impl PassTable {
    /// Builds the table from every entry the ledger replayed at start
    /// ([`crate::ledger::Opened::entries`]). An error means the ledger holds
    /// pass records this server cannot read, and the server stays shut.
    pub fn replay(entries: &[Entry]) -> Result<PassTable, LedgerError> {
        let mut table = PassTable::default();
        for entry in entries {
            table.apply(entry)?;
        }
        Ok(table)
    }

    /// Takes in one entry's pass records and revocations, after the ledger
    /// has accepted it: at replay, and after each later append (such as
    /// `admit`'s, M11). Other records are not the table's. On an error
    /// nothing of the entry is applied.
    pub fn apply(&mut self, entry: &Entry) -> Result<(), LedgerError> {
        let refuse = |why: &str| {
            Err(LedgerError(format!(
                "ledger entry {}: {why}; the server stays shut",
                entry.seq
            )))
        };
        // Check the whole entry before changing anything.
        let mut new = HashSet::new();
        for record in &entry.records {
            let (hash_fn, hash) = match record {
                Record::Pass { hash_fn, hash, .. } | Record::Revocation { hash_fn, hash } => {
                    (hash_fn, hash)
                }
                Record::Binding { .. }
                | Record::Acceptance { .. }
                | Record::Genesis { .. }
                | Record::Account { .. } => continue,
            };
            if hash_fn != PASS_HASH_FN {
                return refuse(
                    "a pass record or revocation names a hash function this server does not know",
                );
            }
            if !well_formed(hash) {
                return refuse(
                    "a pass record or revocation holds a hash not in the form this server writes",
                );
            }
            if matches!(record, Record::Pass { .. })
                && (self.passes.contains_key(hash) || !new.insert(hash))
            {
                return refuse("a pass record repeats the hash of an earlier one");
            }
        }
        for record in &entry.records {
            match record {
                Record::Pass {
                    account,
                    hash,
                    terms,
                    expires,
                    ..
                } => {
                    self.passes.insert(
                        hash.clone(),
                        Issued {
                            account: account.clone(),
                            terms: terms.clone(),
                            issued: entry.time,
                            expires: *expires,
                        },
                    );
                }
                Record::Revocation { hash, .. } => {
                    self.held.remove(hash);
                    self.revoked.insert(hash.clone());
                }
                Record::Binding { .. }
                | Record::Acceptance { .. }
                | Record::Genesis { .. }
                | Record::Account { .. } => {}
            }
        }
        Ok(())
    }

    /// Looks up a presented pass at `now`, in seconds since the Unix epoch.
    pub fn lookup(&self, pass: &str, now: u64) -> Lookup {
        self.lookup_hash(&pass_hash(pass), now)
    }

    /// Looks up a pass by its hash at `now`, as [`PassTable::lookup`] does
    /// once it has hashed the pass. Public so that a holder of the table
    /// can hash a presented pass once, with [`pass_hash`], and keep only
    /// the hash from then on (RFD 0019 M2, M14).
    pub fn lookup_hash(&self, hash: &str, now: u64) -> Lookup {
        if self.revoked.contains(hash) || self.held.contains(hash) {
            return Lookup::Refused(Refusal::Revoked);
        }
        match self.passes.get(hash) {
            None => Lookup::Refused(Refusal::Unknown),
            // A record that expires at or before its issue is expired
            // whatever the clock says (see the module's documentation).
            Some(p) if now >= p.expires || p.expires <= p.issued => {
                Lookup::Refused(Refusal::Expired)
            }
            Some(p) => Lookup::Live(LivePass {
                account: p.account.clone(),
                terms: p.terms.clone(),
                issued: p.issued,
                expires: p.expires,
            }),
        }
    }

    /// The account of the pass record whose hash is `hash`, live, expired
    /// or revoked, if one has it: whom to tell when that pass is found in
    /// the clear (RFD 0008 G4, "tells its account either way"; RFD 0012
    /// W12; RFD 0019 M14).
    pub fn account_of(&self, hash: &str) -> Option<&str> {
        self.passes.get(hash).map(|p| p.account.as_str())
    }

    /// Revokes the pass whose hash is `hash`, if a pass record has it and it
    /// is not already revoked, expired or not, by writing a revocation to
    /// `ledger` at `time` and applying it.
    ///
    /// An error means the ledger refused the revocation. The pass is then
    /// refused in memory until the server restarts. After it, the pass is
    /// live again, unless the refused entry was left in a copy and replayed;
    /// the error says which, and in both the caller repeats the revocation
    /// after the restart, which is safe either way (see the module's
    /// documentation). The error holds no hash.
    pub fn revoke(
        &mut self,
        ledger: &mut Ledger,
        time: u64,
        hash: &str,
    ) -> Result<Revoked, LedgerError> {
        if !self.passes.contains_key(hash) || self.revoked.contains(hash) {
            return Ok(Revoked::Unchanged);
        }
        let record = Record::Revocation {
            hash_fn: PASS_HASH_FN.to_string(),
            hash: hash.to_string(),
        };
        match ledger.append(time, vec![record]) {
            Ok(entry) => {
                self.apply(&entry)?;
                Ok(Revoked::Recorded)
            }
            Err(LedgerError(why)) => {
                self.held.insert(hash.to_string());
                let after = if ledger.refused_entry_may_remain() {
                    "after it, the refused revocation may take effect or the pass may be live again"
                } else {
                    "after it, the pass is live again"
                };
                Err(LedgerError(format!(
                    "a revocation was refused ({why}); the pass is refused until the server restarts; {after}; repeat the revocation after the restart"
                )))
            }
        }
    }

    /// Whether `hash` is known at all: a pass record has it, or it is
    /// revoked, in the ledger or in memory. A new pass with such a hash is
    /// refused before anything is written (M11's `admit`), since the table
    /// would refuse its record at replay, or it would be born revoked.
    pub(crate) fn knows(&self, hash: &str) -> bool {
        self.passes.contains_key(hash) || self.revoked.contains(hash) || self.held.contains(hash)
    }

    /// The hashes of every pass record naming `account`, revoked or not,
    /// for enrolment's `passes` and `revoke` (M11). Only this crate sees
    /// them; they go into no answer.
    pub(crate) fn hashes_of(&self, account: &str) -> Vec<&str> {
        self.passes
            .iter()
            .filter(|(_, p)| p.account == account)
            .map(|(h, _)| h.as_str())
            .collect()
    }

    /// Whether the ledger holds a revocation of `hash`: once true, a new
    /// revocation of it would write nothing ([`PassTable::revoke`]).
    pub(crate) fn revoked_in_ledger(&self, hash: &str) -> bool {
        self.revoked.contains(hash)
    }

    /// Refuses `hash` in memory until the server restarts, as
    /// [`PassTable::revoke`] does when the ledger refuses its revocation:
    /// for a caller that wrote the revocation in a larger entry.
    pub(crate) fn hold(&mut self, hash: &str) {
        if !self.revoked.contains(hash) {
            self.held.insert(hash.to_string());
        }
    }

    /// How many revocations are held only in memory, because the ledger
    /// refused them: each is lost at the next restart unless repeated.
    pub fn unrecorded(&self) -> usize {
        self.held.len()
    }
}

#[cfg(test)]
mod tests;
