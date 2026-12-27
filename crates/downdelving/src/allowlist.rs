//! The server's own read of the allowlist (RFD 0019 M3, M12; RFD 0008 I5).
//!
//! The allowlist is `registry/allowlist.toml` in `downdelving/rfd`, as
//! merged. Neither the server nor the porter runs or links git (RFD 0006
//! P3), so a reviewed script in this repository (M12; RFD 0019 M17 puts it,
//! and its tests, in step 4, beside the porter) fetches `rfd` and, only if
//! the fetch succeeds, writes a *snapshot* into `<data>/allowlist/`. The
//! server reads it at every `admit` and every `passes`, and needs no restart
//! or signal to see a new one. This module defines the snapshot's form,
//! which that script writes, and reads it.
//!
//! # The snapshot, format 1
//!
//! ```text
//! <data>/allowlist/
//!     current                 a symbolic link naming the snapshot in force:
//!                             one directory beside it, by name alone
//!     <name>/                 one snapshot, never changed once named
//!         snapshot.toml       its manifest, below
//!         allowlist.toml      registry/allowlist.toml at the commit
//!         terms-<v>.md        the terms text of version <v> at the commit
//! ```
//!
//! The script writes a new `<name>/` in full, then a new link beside
//! `current`, then renames the link over `current`: rename(2) replaces it in
//! one step, so a reader sees the old snapshot or the new one, never a mix
//! (M12: "writes into a new directory and renames it into place in one
//! step"). It removes an old snapshot only once `current` no longer names
//! it; a reader caught in between fails closed, and the next call reads the
//! new one.
//!
//! `snapshot.toml`:
//!
//! ```toml
//! format = 1
//! commit = "<40 or 64 lowercase hex>"   # the commit of rfd's origin/main read
//! fetched = 1765000000                  # when that fetch succeeded: seconds
//!                                       # since the Unix epoch, this machine's
//!                                       # clock. A fetch that brings nothing
//!                                       # new still writes a new snapshot
//!                                       # with a new time (M12).
//!
//! [[file]]                              # one for each file in the snapshot
//! name = "allowlist.toml"               # "allowlist.toml" or "terms-<v>.md"
//! commit = "<hex>"                      # the commit it was read from
//! sha256 = "<64 lowercase hex>"         # SHA-256 of its bytes
//! ```
//!
//! `allowlist.toml` is the registry file as M12 has it: `[[entry]]` tables,
//! each with exactly `did` (a `did:plc`), `quote`, `where` and `when`. An
//! allowlist with no entries backs no DID. Until `rfd` has the file (its
//! first entry's pull request creates it, M12) there is nothing to snapshot,
//! and every `admit` fails closed.
//!
//! # Failing closed (M4, M12)
//!
//! [`read`] refuses, so `admit` and `passes` refuse, when:
//!
//! - `<data>/allowlist` is not a directory (a link is refused); `current`
//!   or the snapshot it names cannot be read, or is not a link to a
//!   directory beside it; a file the manifest lists is missing, is not a
//!   regular file (a link is refused), or does not match its `sha256`. Each
//!   file is opened once, without following a link, and checked and read
//!   through that one handle;
//! - the manifest or the allowlist does not parse as format 1 says, or has a
//!   key this server does not know;
//! - a file names a commit other than the manifest's ("its files name
//!   different commits");
//! - there is no `allowlist.toml`, or no `terms-<v>.md` for the configured
//!   version `<v>` (M13);
//! - its fetch time is more than 24 hours ([`MAX_AGE`]) before now, or after
//!   now, by the server's clock (P22).
//!
//! No error quotes a file's contents: the allowlist holds DIDs, and the
//! server's log holds none (M11; RFD 0012 W21).
//!
//! *Not proved* (M12): the server's own user can write any snapshot it
//! likes. The checks catch a broken or stale one, not a forged one.
//!
//! *On a served world* reading on every call must first be squared with RFD
//! 0011 Z1's rule on configuration read at start (M12); this server serves
//! the interface on a test instance only (M11).

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path};

use downdelving_content::nofollow;

use downdelving_store::enrolment::is_did_plc;
use downdelving_store::passes::pass_hash;
use toml::{Table, Value};

/// The snapshot's directory under the data directory.
pub const DIR: &str = "allowlist";

/// The link naming the snapshot in force.
pub const CURRENT: &str = "current";

/// The manifest's name in a snapshot.
pub const MANIFEST: &str = "snapshot.toml";

/// The allowlist's name in a snapshot.
pub const ALLOWLIST: &str = "allowlist.toml";

/// How old a snapshot may be: 24 hours, M12's guess.
pub const MAX_AGE: u64 = 24 * 60 * 60;

/// The largest file a snapshot may hold, so that a bad one cannot fill
/// memory: 1 MiB, a guess well above the terms text.
const MAX_FILE: u64 = 1 << 20;

/// The terms file's name for version `v`.
pub fn terms_file(v: &str) -> String {
    format!("terms-{v}.md")
}

/// Whether `v` is a terms version this server names a file by: digits.
pub fn is_terms_version(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
}

/// A snapshot that passed every check.
#[derive(Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// The commit of `rfd` it was read from, for the log.
    pub commit: String,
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
    /// Whether the allowlist backs `did` (M3).
    pub fn backs(&self, did: &str) -> bool {
        self.dids.contains(did)
    }
}

fn is_hex(s: &str, lens: &[usize]) -> bool {
    lens.contains(&s.len()) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Reads a regular file, not through a link, no larger than [`MAX_FILE`].
/// The file is opened once, without following a link as its last component
/// and without blocking on a FIFO, and the checks are made on what was
/// opened, so nothing can be swapped in between the check and the read.
fn read_file(path: &Path, what: &str) -> Result<Vec<u8>, String> {
    let file = match nofollow::open_read(path, false) {
        Ok(f) => f,
        // ELOOP: the last component is a link.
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

/// `ELOOP`, which an open without following a link fails with on a link:
/// 62 on macOS and the BSDs, 40 on Linux.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
pub(crate) const LOOP: i32 = 62;
#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "freebsd")))]
pub(crate) const LOOP: i32 = 40;

/// The keys of `table`, refused if any is not in `known`.
fn only(table: &Table, known: &[&str], what: &str) -> Result<(), String> {
    match table.keys().find(|k| !known.contains(&k.as_str())) {
        Some(_) => Err(format!("{what} has a key this server does not know")),
        None => Ok(()),
    }
}

fn string<'a>(table: &'a Table, key: &str, what: &str) -> Result<&'a str, String> {
    table
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{what} has no string `{key}`"))
}

/// Reads and checks the snapshot in force under the data directory `data`,
/// for the terms version `terms`, at `now` by the server's clock. An error
/// says why it was refused, without quoting it.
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
        return Err("the snapshot's fetch time is after now by this server's clock".into());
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
    let mut has_terms = false;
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
            return Err("the snapshot's manifest lists a file this server does not know".into());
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
        // pass_hash is SHA-256 in lowercase hex of a string; the files are
        // checked as UTF-8 text, which both are.
        let text = String::from_utf8(bytes).map_err(|_| format!("{name} is not UTF-8"))?;
        if pass_hash(&text) != sum {
            return Err(format!("{name} does not match its sha256 in the manifest"));
        }
        if name == ALLOWLIST {
            allowlist = Some(text);
        } else if name == want_terms {
            if text.trim().is_empty() {
                return Err(format!("{name} is empty"));
            }
            has_terms = true;
        }
    }
    let allowlist = allowlist.ok_or("the snapshot has no allowlist.toml")?;
    if !has_terms {
        return Err(format!(
            "the snapshot has no {want_terms}, for the configured terms version"
        ));
    }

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
        dids,
    })
}

// The fixtures shared with the porter's copy of this reader, which it keeps
// because it links neither the store nor the server (RFD 0019 M6): both
// readers must make the same of each.
#[cfg(test)]
#[path = "../../porter/src/snapshot/cases.rs"]
mod cases;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    pub const DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";
    pub const OTHER: &str = "did:plc:zyxwvutsrqponmlkjihgfedc";
    pub const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    const NOW: u64 = 1_765_000_000;

    pub fn allowlist_with(did: &str) -> String {
        format!(
            "[[entry]]\ndid = \"{did}\"\nquote = \"This is my DID.\"\nwhere = \"owner record\"\nwhen = 2026-12-07\n"
        )
    }

    /// Writes a snapshot named `name` holding `files`, each from `commit`
    /// unless overridden, fetched at `fetched`, and points `current` at it,
    /// as the script will.
    pub fn write(data: &Path, name: &str, fetched: u64, files: &[(&str, &str, &str)]) {
        let dir = data.join(DIR);
        let snap = dir.join(name);
        fs::create_dir_all(&snap).unwrap();
        let mut manifest = format!("format = 1\ncommit = \"{COMMIT}\"\nfetched = {fetched}\n");
        for (file, commit, text) in files {
            fs::write(snap.join(file), text).unwrap();
            manifest.push_str(&format!(
                "\n[[file]]\nname = \"{file}\"\ncommit = \"{commit}\"\nsha256 = \"{}\"\n",
                pass_hash(text)
            ));
        }
        fs::write(snap.join(MANIFEST), manifest).unwrap();
        let link = dir.join(format!(".{name}.link"));
        let _ = fs::remove_file(&link);
        symlink(name, &link).unwrap();
        fs::rename(&link, dir.join(CURRENT)).unwrap();
    }

    /// A good snapshot listing `did`, fetched at `fetched`.
    pub fn good(data: &Path, name: &str, did: &str, fetched: u64) {
        let list = allowlist_with(did);
        write(
            data,
            name,
            fetched,
            &[
                (ALLOWLIST, COMMIT, &list),
                ("terms-1.md", COMMIT, "The terms, version 1.\n"),
            ],
        );
    }

    struct Data(PathBuf);
    impl Drop for Data {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn data(tag: &str) -> Data {
        let d = std::env::temp_dir().join(format!(
            "dd-allow-{tag}-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Data(d)
    }

    /// The fixtures shared with the porter's reader: this reader makes of
    /// each what the case says, as the porter's must. `pass_hash` hashes a
    /// string; a case's bytes that are not UTF-8 are refused before any
    /// hash is compared, so the lossy form never matters.
    #[test]
    fn the_shared_cases() {
        let d = data("cases");
        for case in super::cases::cases() {
            super::cases::write(&d.0, &case, NOW, &|b: &[u8]| {
                pass_hash(&String::from_utf8_lossy(b))
            });
            let got = match read(&d.0, "1", NOW) {
                Ok(snap) => super::cases::Want::Backs(snap.backs(super::cases::DID)),
                Err(_) => super::cases::Want::Refused,
            };
            assert_eq!(got, case.want, "{}", case.name);
        }
    }

    fn refused(d: &Path) -> String {
        let err = read(d, "1", NOW).unwrap_err();
        assert!(!err.contains(DID), "{err}");
        err
    }

    #[test]
    fn a_good_snapshot_backs_its_dids_and_no_others() {
        let d = data("good");
        good(&d.0, "a", DID, NOW - 10);
        let snap = read(&d.0, "1", NOW).unwrap();
        assert!(snap.backs(DID));
        assert!(!snap.backs(OTHER));
        assert_eq!(snap.commit, COMMIT);
        assert!(!format!("{snap:?}").contains(DID));
    }

    #[test]
    fn a_new_snapshot_is_read_without_a_restart_and_a_removal_takes_effect() {
        let d = data("swap");
        good(&d.0, "a", DID, NOW - 10);
        assert!(read(&d.0, "1", NOW).unwrap().backs(DID));
        good(&d.0, "b", OTHER, NOW - 5);
        let snap = read(&d.0, "1", NOW).unwrap();
        assert!(!snap.backs(DID));
        assert!(snap.backs(OTHER));
    }

    #[test]
    fn a_missing_snapshot_is_refused() {
        let d = data("missing");
        refused(&d.0);
        good(&d.0, "a", DID, NOW);
        fs::remove_file(d.0.join(DIR).join("a").join(ALLOWLIST)).unwrap();
        assert!(refused(&d.0).contains("allowlist.toml"));
        good(&d.0, "b", DID, NOW);
        fs::remove_file(d.0.join(DIR).join("b").join(MANIFEST)).unwrap();
        assert!(refused(&d.0).contains("manifest"));
        good(&d.0, "c", DID, NOW);
        fs::remove_dir_all(d.0.join(DIR).join("c")).unwrap();
        refused(&d.0);
    }

    #[test]
    fn a_stale_snapshot_is_refused() {
        let d = data("stale");
        good(&d.0, "a", DID, NOW - MAX_AGE);
        assert!(
            read(&d.0, "1", NOW).is_ok(),
            "exactly 24 hours is not stale"
        );
        good(&d.0, "b", DID, NOW - MAX_AGE - 1);
        assert!(refused(&d.0).contains("stale"));
        good(&d.0, "c", DID, NOW + 1);
        assert!(refused(&d.0).contains("after now"));
    }

    #[test]
    fn files_naming_different_commits_are_refused() {
        let d = data("commits");
        let list = allowlist_with(DID);
        let other = "fedcba9876543210fedcba9876543210fedcba98";
        write(
            &d.0,
            "a",
            NOW,
            &[
                (ALLOWLIST, other, &list),
                ("terms-1.md", COMMIT, "The terms.\n"),
            ],
        );
        assert!(refused(&d.0).contains("different commits"));
    }

    #[test]
    fn no_terms_file_for_the_configured_version_is_refused() {
        let d = data("terms");
        let list = allowlist_with(DID);
        write(
            &d.0,
            "a",
            NOW,
            &[
                (ALLOWLIST, COMMIT, &list),
                ("terms-2.md", COMMIT, "The terms, version 2.\n"),
            ],
        );
        assert!(refused(&d.0).contains("terms-1.md"));
        assert!(read(&d.0, "2", NOW).is_ok());
        write(
            &d.0,
            "b",
            NOW,
            &[(ALLOWLIST, COMMIT, &list), ("terms-1.md", COMMIT, " \n")],
        );
        assert!(refused(&d.0).contains("empty"));
    }

    #[test]
    fn unparseable_or_altered_files_are_refused() {
        let d = data("parse");
        let terms = ("terms-1.md", COMMIT, "The terms.\n");
        for list in [
            "[[entry]\n".to_string(),
            format!("{}extra = 1\n", allowlist_with(DID)),
            allowlist_with(DID).replace("quote", "said"),
            allowlist_with(DID).replace("when = 2026-12-07\n", ""),
            allowlist_with("did:web:example.com"),
            "entry = 3\n".to_string(),
            "[other]\n".to_string(),
        ] {
            write(&d.0, "a", NOW, &[(ALLOWLIST, COMMIT, &list), terms]);
            let err = refused(&d.0);
            assert!(!err.contains("example.com"), "{err}");
        }
        // An empty allowlist parses and backs nobody.
        write(&d.0, "e", NOW, &[(ALLOWLIST, COMMIT, ""), terms]);
        assert!(!read(&d.0, "1", NOW).unwrap().backs(DID));

        // A file changed after the manifest was written.
        good(&d.0, "b", DID, NOW);
        fs::write(
            d.0.join(DIR).join("b").join(ALLOWLIST),
            allowlist_with(OTHER),
        )
        .unwrap();
        assert!(refused(&d.0).contains("sha256"));

        // A manifest that is not format 1, or has an unknown key.
        good(&d.0, "c", DID, NOW);
        let m = d.0.join(DIR).join("c").join(MANIFEST);
        let text = fs::read_to_string(&m).unwrap();
        fs::write(&m, text.replace("format = 1", "format = 2")).unwrap();
        assert!(refused(&d.0).contains("format 1"));
        fs::write(&m, format!("extra = true\n{text}")).unwrap();
        refused(&d.0);
        fs::write(&m, text.replace(COMMIT, "main")).unwrap();
        refused(&d.0);
    }

    #[test]
    fn current_must_name_a_snapshot_beside_it() {
        let d = data("link");
        good(&d.0, "a", DID, NOW);
        let current = d.0.join(DIR).join(CURRENT);
        fs::remove_file(&current).unwrap();
        // Not a link.
        fs::create_dir(&current).unwrap();
        refused(&d.0);
        fs::remove_dir(&current).unwrap();
        // A link that leaves the directory.
        symlink(d.0.join(DIR).join("a"), &current).unwrap();
        refused(&d.0);
        fs::remove_file(&current).unwrap();
        symlink("../allowlist/a", &current).unwrap();
        refused(&d.0);
        // A file inside that is a link.
        fs::remove_file(&current).unwrap();
        symlink("a", &current).unwrap();
        let list = d.0.join(DIR).join("a").join(ALLOWLIST);
        let moved = d.0.join("elsewhere.toml");
        fs::rename(&list, &moved).unwrap();
        symlink(&moved, &list).unwrap();
        assert!(refused(&d.0).contains("not a regular file"));
    }

    #[test]
    fn the_allowlist_directory_must_not_be_a_link() {
        let d = data("dirlink");
        let elsewhere = d.0.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        good(&elsewhere, "a", DID, NOW);
        symlink(elsewhere.join(DIR), d.0.join(DIR)).unwrap();
        assert!(refused(&d.0).contains("not a directory"));
    }

    #[test]
    fn a_fifo_in_place_of_a_file_is_refused_without_blocking() {
        let d = data("fifo");
        good(&d.0, "a", DID, NOW);
        let list = d.0.join(DIR).join("a").join(ALLOWLIST);
        fs::remove_file(&list).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&list)
                .status()
                .unwrap()
                .success()
        );
        assert!(refused(&d.0).contains("not a regular file"));
    }

    /// The script that writes snapshots (`scripts/allowlist-snapshot`, RFD
    /// 0019 M12, M17 step 4) writes what this reads. `rfd` here is a
    /// repository in the scratch directory, fetched by path: no network.
    #[test]
    fn the_snapshot_script_writes_what_this_reads() {
        use std::process::Command;
        let d = data("script");
        let git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        let up = d.0.join("up");
        fs::create_dir_all(up.join("registry")).unwrap();
        fs::create_dir_all(up.join("rfd/0008-identity-and-gates")).unwrap();
        fs::write(up.join("registry/allowlist.toml"), allowlist_with(DID)).unwrap();
        fs::write(
            up.join("rfd/0008-identity-and-gates/terms-1.md"),
            "The terms, version 1.\n",
        )
        .unwrap();
        git(&up, &["init", "-q", "-b", "main"]);
        git(&up, &["add", "-A"]);
        git(&up, &["commit", "-q", "-m", "first"]);
        git(&d.0, &["clone", "-q", "up", "rfd"]);
        let data_dir = d.0.join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/allowlist-snapshot");
        let out = Command::new(script)
            .arg("--rfd")
            .arg(d.0.join("rfd"))
            .arg("--data")
            .arg(&data_dir)
            .args(["--terms", "1", "--any-origin"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let snap = read(&data_dir, "1", now).unwrap();
        assert!(snap.backs(DID));
        assert!(!snap.backs(OTHER));
    }
}
