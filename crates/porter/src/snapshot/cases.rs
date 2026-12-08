//! Shared fixtures for the two readers of the allowlist snapshot, format 1:
//! the server's (`crates/downdelving/src/allowlist.rs`) and the porter's
//! (`crates/porter/src/snapshot.rs`). Each crate's tests include this one
//! file and run every case through its own reader, so the two must accept
//! and refuse the same snapshots (review of server #28). The porter keeps
//! its own reader because it links neither the store nor the server (RFD
//! 0019 M6); this file is how the copies are held together.
//!
//! Plain `std`: no crate's types, so both can include it. Each caller
//! passes its own SHA-256, so neither crate gains a dependency.

#![allow(dead_code)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

pub const DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";
pub const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const OTHER_COMMIT: &str = "fedcba9876543210fedcba9876543210fedcba98";
pub const MAX_AGE: u64 = 24 * 60 * 60;

/// What a reader must make of a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    /// Taken, and backing [`DID`] or not.
    Backs(bool),
    /// Refused.
    Refused,
}

/// One snapshot.
pub struct Case {
    pub name: &'static str,
    /// Each file: its name, the commit the manifest gives it, its bytes,
    /// and whether it is written to disk.
    pub files: Vec<(&'static str, &'static str, Vec<u8>, bool)>,
    /// Seconds before now that it was fetched; negative is in the future.
    pub age: i64,
    /// Changes the manifest's text after it is made.
    pub manifest: fn(String) -> String,
    pub want: Want,
}

fn entry(did: &str) -> String {
    format!(
        "[[entry]]\ndid = \"{did}\"\nquote = \"This is my DID.\"\nwhere = \"owner record\"\nwhen = 2026-12-07\n"
    )
}

fn same(m: String) -> String {
    m
}

fn case(name: &'static str, allowlist: &str, want: Want) -> Case {
    Case {
        name,
        files: vec![
            (
                "allowlist.toml",
                COMMIT,
                allowlist.as_bytes().to_vec(),
                true,
            ),
            (
                "terms-1.md",
                COMMIT,
                b"The terms, version 1.\n".to_vec(),
                true,
            ),
        ],
        age: 10,
        manifest: same,
        want,
    }
}

/// Every case.
pub fn cases() -> Vec<Case> {
    let good = entry(DID);
    let mut v = vec![
        case("good", &good, Want::Backs(true)),
        case("an empty allowlist backs nobody", "", Want::Backs(false)),
        case("does not parse", "[[entry]\n", Want::Refused),
        case(
            "an unknown key in an entry",
            &format!("{good}extra = 1\n"),
            Want::Refused,
        ),
        case(
            "an entry without quote",
            &good.replace("quote", "said"),
            Want::Refused,
        ),
        case(
            "an entry without when",
            &good.replace("when = 2026-12-07\n", ""),
            Want::Refused,
        ),
        case("a did:web", &entry("did:web:example.com"), Want::Refused),
        case("entry is not a list", "entry = 3\n", Want::Refused),
        case("an unknown table", "[other]\n", Want::Refused),
    ];
    let mut c = case("exactly 24 hours old", &good, Want::Backs(true));
    c.age = MAX_AGE as i64;
    v.push(c);
    let mut c = case("stale", &good, Want::Refused);
    c.age = MAX_AGE as i64 + 1;
    v.push(c);
    let mut c = case("fetched in the future", &good, Want::Refused);
    c.age = -1;
    v.push(c);
    let mut c = case("files from different commits", &good, Want::Refused);
    c.files[0].1 = OTHER_COMMIT;
    v.push(c);
    let mut c = case("no terms file for the version", &good, Want::Refused);
    c.files[1].0 = "terms-2.md";
    v.push(c);
    let mut c = case("a blank terms file", &good, Want::Refused);
    c.files[1].2 = b" \n".to_vec();
    v.push(c);
    let mut c = case("no allowlist", &good, Want::Refused);
    c.files.remove(0);
    v.push(c);
    let mut c = case("a listed file missing on disk", &good, Want::Refused);
    c.files[0].3 = false;
    v.push(c);
    let mut c = case("a file the format does not name", &good, Want::Refused);
    c.files.push(("notes.txt", COMMIT, b"x".to_vec(), true));
    v.push(c);
    let mut c = case("a file listed twice", &good, Want::Refused);
    c.files.push((
        "terms-1.md",
        COMMIT,
        b"The terms, version 1.\n".to_vec(),
        false,
    ));
    v.push(c);
    let mut c = case("an allowlist that is not UTF-8", &good, Want::Refused);
    c.files[0].2 = vec![0xff, 0xfe];
    v.push(c);
    let mut c = case("a file changed after the manifest", &good, Want::Refused);
    c.manifest = |m| {
        // The first file's sha256 replaced by zeros.
        let i = m.find("sha256 = \"").unwrap() + "sha256 = \"".len();
        format!("{}{}{}", &m[..i], "0".repeat(64), &m[i + 64..])
    };
    v.push(c);
    let mut c = case("format 2", &good, Want::Refused);
    c.manifest = |m| m.replace("format = 1", "format = 2");
    v.push(c);
    let mut c = case("an unknown key in the manifest", &good, Want::Refused);
    c.manifest = |m| format!("extra = true\n{m}");
    v.push(c);
    let mut c = case("a commit that is not an id", &good, Want::Refused);
    c.manifest = |m| m.replace(COMMIT, "main");
    v.push(c);
    v
}

/// Writes `case` as a snapshot under `data` at `now`, hashing with `sha`
/// (SHA-256 in lowercase hex), and points `current` at it.
pub fn write(data: &Path, case: &Case, now: u64, sha: &dyn Fn(&[u8]) -> String) {
    let dir = data.join("allowlist");
    let snap = dir.join("snap");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&snap).unwrap();
    let fetched = (now as i64 - case.age) as u64;
    let mut manifest = format!("format = 1\ncommit = \"{COMMIT}\"\nfetched = {fetched}\n");
    for (name, commit, bytes, on_disk) in &case.files {
        if *on_disk {
            fs::write(snap.join(name), bytes).unwrap();
        }
        manifest.push_str(&format!(
            "\n[[file]]\nname = \"{name}\"\ncommit = \"{commit}\"\nsha256 = \"{}\"\n",
            sha(bytes)
        ));
    }
    fs::write(snap.join("snapshot.toml"), (case.manifest)(manifest)).unwrap();
    symlink("snap", dir.join("current")).unwrap();
}
