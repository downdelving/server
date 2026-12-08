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
//! No error or `Debug` here holds a DID or a hash. Account identifiers
//! appear in answers and in the interface's log (M7, M11).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io::Read;

use sha2::{Digest, Sha256};

use crate::ledger::{Entry, Ledger, LedgerError, PASS_HASH_FN, Record};
use crate::passes::{Lookup, PassTable, Revoked};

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
}

impl fmt::Debug for Enrolment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Enrolment")
            .field("accounts", &self.accounts.len())
            .field("passes", &self.passes)
            .finish()
    }
}

impl Enrolment {
    /// Replays every entry the ledger opened with. An error means the
    /// ledger holds records this server cannot read with certainty, and the
    /// server stays shut (A6).
    pub fn start(ledger: Ledger, entries: &[Entry]) -> Result<Enrolment, LedgerError> {
        let mut e = Enrolment {
            ledger,
            passes: PassTable::replay(entries)?,
            accounts: HashMap::new(),
            bound: HashSet::new(),
            accepted: HashMap::new(),
        };
        for entry in entries {
            e.apply_accounts(entry)?;
        }
        Ok(e)
    }

    /// Takes in an entry's bindings and acceptances. Checks first, then
    /// changes.
    fn apply_accounts(&mut self, entry: &Entry) -> Result<(), LedgerError> {
        let mut dids = HashSet::new();
        let mut accounts = HashSet::new();
        for record in &entry.records {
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
                if !self.bound.contains(&id) {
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
        // The entry was checked above as the table and the bindings check
        // it, so neither refuses it now.
        self.passes.apply(&entry).map_err(AdmitError::Ledger)?;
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
