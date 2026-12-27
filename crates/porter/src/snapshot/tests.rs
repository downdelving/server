//! The server's reader's cases (`crates/downdelving/src/allowlist.rs`), case
//! for case, so this reader refuses wherever that one does; and what the
//! porter takes besides, the terms text.

use super::*;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

pub const DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";
pub const OTHER: &str = "did:plc:zyxwvutsrqponmlkjihgfedc";
pub const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const NOW: u64 = 1_765_000_000;

fn allowlist_with(did: &str) -> String {
    format!(
        "[[entry]]\ndid = \"{did}\"\nquote = \"This is my DID.\"\nwhere = \"owner record\"\nwhen = 2026-12-07\n"
    )
}

/// Writes a snapshot as the script does, and points `current` at it.
fn write(data: &Path, name: &str, fetched: u64, files: &[(&str, &str, &str)]) {
    let dir = data.join(DIR);
    let snap = dir.join(name);
    fs::create_dir_all(&snap).unwrap();
    let mut manifest = format!("format = 1\ncommit = \"{COMMIT}\"\nfetched = {fetched}\n");
    for (file, commit, text) in files {
        fs::write(snap.join(file), text).unwrap();
        manifest.push_str(&format!(
            "\n[[file]]\nname = \"{file}\"\ncommit = \"{commit}\"\nsha256 = \"{}\"\n",
            sha256_hex(text.as_bytes())
        ));
    }
    fs::write(snap.join(MANIFEST), manifest).unwrap();
    let link = dir.join(format!(".{name}.link"));
    let _ = fs::remove_file(&link);
    symlink(name, &link).unwrap();
    fs::rename(&link, dir.join(CURRENT)).unwrap();
}

fn good(data: &Path, name: &str, did: &str, fetched: u64) {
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
        "dd-porter-snap-{tag}-{}",
        downdelving_scratch::process_tag()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    Data(d)
}

fn refused(d: &Path) -> String {
    let err = read(d, "1", NOW).unwrap_err();
    assert!(!err.contains(DID), "{err}");
    err
}

#[test]
fn sha256_matches_the_server_and_a_known_answer() {
    // `printf 'ddpass1_example' | shasum -a 256`, the value the store's
    // known-answer test pins (crates/store/src/passes/tests.rs).
    assert_eq!(
        sha256_hex(b"ddpass1_example"),
        "2d368b680825dd172da0a8800536bbed9281241d89dfd11e33d33913859e63ef"
    );
}

#[test]
fn did_plc_in_its_one_form() {
    assert!(is_did_plc(DID));
    for bad in [
        "did:plc:abcdefghijklmnopqrstuvw",
        "did:plc:abcdefghijklmnopqrstuvwxy",
        "did:plc:ABCDEFGHIJKLMNOPQRSTUVWX",
        "did:plc:abcdefghijklmnopqrstuvw1",
        "did:web:example.com",
        "alice.bsky.social",
        "",
    ] {
        assert!(!is_did_plc(bad), "{bad}");
    }
}

#[test]
fn a_good_snapshot_backs_its_dids_and_no_others_and_carries_the_terms() {
    let d = data("good");
    good(&d.0, "a", DID, NOW - 10);
    let snap = read(&d.0, "1", NOW).unwrap();
    assert!(snap.backs(DID));
    assert!(!snap.backs(OTHER));
    assert_eq!(snap.commit, COMMIT);
    assert_eq!(snap.terms, "The terms, version 1.\n");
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
    assert_eq!(
        read(&d.0, "2", NOW).unwrap().terms,
        "The terms, version 2.\n"
    );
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

    // A manifest that is not format 1, has an unknown key or no commit id.
    good(&d.0, "c", DID, NOW);
    let m = d.0.join(DIR).join("c").join(MANIFEST);
    let text = fs::read_to_string(&m).unwrap();
    fs::write(&m, text.replace("format = 1", "format = 2")).unwrap();
    assert!(refused(&d.0).contains("format 1"));
    fs::write(&m, format!("extra = true\n{text}")).unwrap();
    refused(&d.0);
    fs::write(&m, text.replace(COMMIT, "main")).unwrap();
    refused(&d.0);

    // A file the format does not name, or one listed twice.
    let list = allowlist_with(DID);
    write(
        &d.0,
        "f",
        NOW,
        &[
            (ALLOWLIST, COMMIT, &list),
            terms,
            ("notes.txt", COMMIT, "x"),
        ],
    );
    refused(&d.0);
    write(&d.0, "g", NOW, &[(ALLOWLIST, COMMIT, &list), terms, terms]);
    assert!(refused(&d.0).contains("twice"));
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

/// The fixtures shared with the server's reader (`cases.rs`): this reader
/// makes of each what the case says, as the server's must.
#[test]
fn the_shared_cases() {
    let d = data("cases");
    let now = 1_765_000_000;
    for case in super::cases::cases() {
        super::cases::write(&d.0, &case, now, &sha256_hex);
        let got = match read(&d.0, "1", now) {
            Ok(snap) => super::cases::Want::Backs(snap.backs(super::cases::DID)),
            Err(_) => super::cases::Want::Refused,
        };
        assert_eq!(got, case.want, "{}", case.name);
    }
}
