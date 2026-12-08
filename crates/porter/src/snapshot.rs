//! The porter's own read of the allowlist snapshot (RFD 0019 M8 step 1,
//! M12, M13; RFD 0008 I5).
//!
//! `scripts/allowlist-snapshot` writes a snapshot of `rfd`'s merged
//! `registry/allowlist.toml` and terms files into `<data>/allowlist/`, in
//! format 1, which `crates/downdelving/src/allowlist.rs` defines. The server
//! reads it at every `admit`, `passes` and `revoke`; the porter reads it here
//! at every sign-in, before any outbound call (M8 step 1), and takes from it
//! the terms text that page `/` shows (M13). Neither needs a restart or a
//! signal to see a new one.
//!
//! *Why a second reader.* The porter links neither the store nor the server
//! (M6; RFD 0008 I3), so it cannot call the server's; it reads the same
//! documented format, as it speaks the interface's documented wire format.
//! It refuses in every case the server's reader refuses, so a snapshot this
//! reader takes, the server takes too (the tests below are the server's,
//! case for case). The two cannot drift into the porter letting anyone
//! through: the server refuses a DID its own read does not back (M3), so the
//! porter's check only spares the outbound calls and the visitor's time.
//!
//! # Failing closed (M4, M12)
//!
//! [`read`] refuses when:
//!
//! - `<data>/allowlist` is not a directory (a link is refused); `current` is
//!   not a link naming a directory beside it by name alone; a file the
//!   manifest lists is missing, is not a regular file (a link or FIFO is
//!   refused, without blocking), is larger than 1 MiB, is not UTF-8, or does
//!   not match its `sha256`;
//! - the manifest or the allowlist does not parse as format 1 says, or has a
//!   key format 1 does not name;
//! - a file names a commit other than the manifest's;
//! - there is no `allowlist.toml`, or no `terms-<v>.md` for the configured
//!   version, or that file is blank;
//! - its fetch time is more than 24 hours before now, or after now.
//!
//! No error quotes a file's contents: the allowlist holds DIDs, and the
//! porter's log holds none (M7; RFD 0012 W21). `Debug` on a [`Snapshot`]
//! shows how many entries it has, not which.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path};

use downdelving_content::nofollow;
use sha2::{Digest, Sha256};
use toml::{Table, Value};

/// The snapshot's directory under the server's data directory.
pub const DIR: &str = "allowlist";

/// The link naming the snapshot in force.
pub const CURRENT: &str = "current";

/// The manifest's name in a snapshot.
pub const MANIFEST: &str = "snapshot.toml";

/// The allowlist's name in a snapshot.
pub const ALLOWLIST: &str = "allowlist.toml";

/// How old a snapshot may be: 24 hours, M12's guess.
pub const MAX_AGE: u64 = 24 * 60 * 60;

/// The largest file a snapshot may hold, as the server's reader has it.
pub const MAX_FILE: u64 = 1 << 20;

/// The terms file's name for version `v`.
pub fn terms_file(v: &str) -> String {
    format!("terms-{v}.md")
}

/// Whether `v` is a terms version: digits.
pub fn is_terms_version(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
}

/// Whether `did` is a `did:plc` in its one form, `did:plc:` and 24
/// characters of `a` to `z` and `2` to `7` (RFD 0008 I2), as the server's
/// `downdelving_store::enrolment::is_did_plc` has it.
pub fn is_did_plc(did: &str) -> bool {
    did.strip_prefix("did:plc:").is_some_and(|id| {
        id.len() == 24 && id.bytes().all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7'))
    })
}

/// SHA-256 of `bytes`, in lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A snapshot that passed every check.
#[derive(Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// The commit of `rfd` it was read from, for the log (M7).
    pub commit: String,
    /// The terms text of the configured version, shown in full (M13).
    pub terms: String,
    dids: HashSet<String>,
}

impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot")
            .field("commit", &self.commit)
            .field("entries", &self.dids.len())
            .finish()
    }
}

impl Snapshot {
    /// Whether the allowlist backs `did` (M8 step 1).
    pub fn backs(&self, did: &str) -> bool {
        self.dids.contains(did)
    }
}

fn is_hex(s: &str, lens: &[usize]) -> bool {
    lens.contains(&s.len()) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `ELOOP`, which an open without following a link fails with on a link.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
const LOOP: i32 = 62;
#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "freebsd")))]
const LOOP: i32 = 40;

/// Reads a regular file, opened once without following a link as its last
/// component and without blocking on a FIFO, no larger than [`MAX_FILE`].
fn read_file(path: &Path, what: &str) -> Result<Vec<u8>, String> {
    let file = match nofollow::open_read(path, false) {
        Ok(f) => f,
        Err(e) if e.raw_os_error() == Some(LOOP) => {
            return Err(format!("{what} is not a regular file"));
        }
        Err(e) => return Err(format!("{what} cannot be read: {e}")),
    };
    let m = file
        .metadata()
        .map_err(|e| format!("{what} cannot be read: {e}"))?;
    if !m.is_file() {
        return Err(format!("{what} is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{what} cannot be read: {e}"))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(format!("{what} is too large"));
    }
    Ok(bytes)
}

fn only(table: &Table, known: &[&str], what: &str) -> Result<(), String> {
    match table.keys().find(|k| !known.contains(&k.as_str())) {
        Some(_) => Err(format!("{what} has a key format 1 does not name")),
        None => Ok(()),
    }
}

fn string<'a>(table: &'a Table, key: &str, what: &str) -> Result<&'a str, String> {
    table
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{what} has no string `{key}`"))
}

/// Reads and checks the snapshot in force under the server's data
/// directory `data`, for the terms version `terms`, at `now` (seconds since
/// the Unix epoch, this machine's clock). An error says why, without
/// quoting the snapshot.
pub fn read(data: &Path, terms: &str, now: u64) -> Result<Snapshot, String> {
    let dir = data.join(DIR);
    match fs::symlink_metadata(&dir) {
        Ok(m) if m.file_type().is_dir() => {}
        Ok(_) => return Err(format!("`{DIR}` in the data directory is not a directory")),
        Err(e) => return Err(format!("the allowlist snapshot cannot be read: {e}")),
    }
    let target = fs::read_link(dir.join(CURRENT))
        .map_err(|e| format!("the allowlist snapshot's link `{CURRENT}` cannot be read: {e}"))?;
    let mut parts = target.components();
    let name = match (parts.next(), parts.next()) {
        (Some(Component::Normal(name)), None) => name,
        _ => {
            return Err(format!(
                "`{CURRENT}` does not name a snapshot beside it by name alone"
            ));
        }
    };
    let snap = dir.join(name);
    match fs::symlink_metadata(&snap) {
        Ok(m) if m.file_type().is_dir() => {}
        Ok(_) => return Err("the snapshot `current` names is not a directory".into()),
        Err(e) => return Err(format!("the snapshot `current` names cannot be read: {e}")),
    }

    let manifest = read_file(&snap.join(MANIFEST), "the snapshot's manifest")?;
    let manifest: Table = std::str::from_utf8(&manifest)
        .ok()
        .and_then(|t| t.parse().ok())
        .ok_or("the snapshot's manifest does not parse")?;
    only(
        &manifest,
        &["format", "commit", "fetched", "file"],
        "the snapshot's manifest",
    )?;
    if manifest.get("format").and_then(Value::as_integer) != Some(1) {
        return Err("the snapshot's manifest is not format 1".into());
    }
    let commit = string(&manifest, "commit", "the snapshot's manifest")?;
    if !is_hex(commit, &[40, 64]) {
        return Err("the snapshot's commit is not a commit id".into());
    }
    let fetched = manifest
        .get("fetched")
        .and_then(Value::as_integer)
        .and_then(|t| u64::try_from(t).ok())
        .ok_or("the snapshot's manifest has no fetch time")?;
    if fetched > now {
        return Err("the snapshot's fetch time is after now by this machine's clock".into());
    }
    if now - fetched > MAX_AGE {
        return Err(format!(
            "the snapshot is stale: fetched {}s ago, more than {MAX_AGE}s",
            now - fetched
        ));
    }

    let want_terms = terms_file(terms);
    let files = manifest
        .get("file")
        .and_then(Value::as_array)
        .ok_or("the snapshot's manifest lists no files")?;
    let mut seen = HashSet::new();
    let mut allowlist = None;
    let mut terms_text = None;
    for file in files {
        let file = file
            .as_table()
            .ok_or("a file in the snapshot's manifest is not a table")?;
        only(
            file,
            &["name", "commit", "sha256"],
            "a file in the manifest",
        )?;
        let name = string(file, "name", "a file in the manifest")?;
        let is_terms = name
            .strip_prefix("terms-")
            .and_then(|r| r.strip_suffix(".md"))
            .is_some_and(is_terms_version);
        if name != ALLOWLIST && !is_terms {
            return Err("the snapshot's manifest lists a file format 1 does not name".into());
        }
        if !seen.insert(name) {
            return Err("the snapshot's manifest lists a file twice".into());
        }
        if string(file, "commit", "a file in the manifest")? != commit {
            return Err(format!(
                "the snapshot's files name different commits: {name} is not from the snapshot's commit"
            ));
        }
        let sum = string(file, "sha256", "a file in the manifest")?;
        let bytes = read_file(&snap.join(name), name)?;
        if sha256_hex(&bytes) != sum {
            return Err(format!("{name} does not match its sha256 in the manifest"));
        }
        let text = String::from_utf8(bytes).map_err(|_| format!("{name} is not UTF-8"))?;
        if name == ALLOWLIST {
            allowlist = Some(text);
        } else if name == want_terms {
            if text.trim().is_empty() {
                return Err(format!("{name} is empty"));
            }
            terms_text = Some(text);
        }
    }
    let allowlist = allowlist.ok_or("the snapshot has no allowlist.toml")?;
    let terms_text = terms_text.ok_or(format!(
        "the snapshot has no {want_terms}, for the configured terms version"
    ))?;

    let parsed: Table = allowlist
        .parse()
        .map_err(|_| "allowlist.toml does not parse".to_string())?;
    only(&parsed, &["entry"], "allowlist.toml")?;
    let mut dids = HashSet::new();
    let entries = match parsed.get("entry") {
        None => &Vec::new(),
        Some(Value::Array(a)) => a,
        Some(_) => return Err("allowlist.toml's `entry` is not a list of tables".into()),
    };
    for entry in entries {
        let entry = entry
            .as_table()
            .ok_or("allowlist.toml's `entry` is not a list of tables")?;
        only(
            entry,
            &["did", "quote", "where", "when"],
            "an allowlist entry",
        )?;
        let did = string(entry, "did", "an allowlist entry")?;
        string(entry, "quote", "an allowlist entry")?;
        string(entry, "where", "an allowlist entry")?;
        match entry.get("when") {
            Some(Value::String(_) | Value::Datetime(_)) => {}
            _ => return Err("an allowlist entry has no `when`".into()),
        }
        if !is_did_plc(did) {
            return Err("an allowlist entry's did is not a did:plc".into());
        }
        dids.insert(did.to_string());
    }
    Ok(Snapshot {
        commit: commit.to_string(),
        terms: terms_text,
        dids,
    })
}

#[cfg(test)]
mod cases;
#[cfg(test)]
mod tests;
