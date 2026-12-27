//! The snapshot script, `scripts/allowlist-snapshot` (RFD 0019 M12; M17
//! step 4: "the snapshot script, and its atomic rename; ... a removal taking
//! effect at the next snapshot; a fetch with nothing new renewing the fetch
//! time; a stale snapshot closing"). Each malformed or inconsistent snapshot
//! is refused in `snapshot`'s unit tests.
//!
//! No network: `rfd` here is a repository in a scratch directory, and the
//! checkout the script fetches is a clone of it by path.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use downdelving_porter::snapshot::{self, CURRENT, DIR, MANIFEST, MAX_AGE};

const DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";
const OTHER: &str = "did:plc:zyxwvutsrqponmlkjihgfedc";
const TERMS: &str = "rfd/0008-identity-and-gates/terms-1.md";
const TERMS_TEXT: &str = "# Terms, version 1\n\n4. **Operators, be warned**: a warning.\n";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/allowlist-snapshot")
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A scratch directory holding `up` (standing for `downdelving/rfd`), `rfd`
/// (the checkout the script fetches, a clone of `up`) and `data` (the
/// server's data directory).
struct World {
    s: Scratch,
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn allowlist_with(dids: &[&str]) -> String {
    dids.iter()
        .map(|d| {
            format!(
                "[[entry]]\ndid = \"{d}\"\nquote = \"This is my DID.\"\nwhere = \"owner record\"\nwhen = 2026-12-07\n"
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl World {
    fn new(tag: &str) -> World {
        let root = std::env::temp_dir().join(format!(
            "dd-porter-script-{tag}-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("up")).unwrap();
        fs::create_dir_all(root.join("data")).unwrap();
        let w = World { s: Scratch(root) };
        git(&w.up(), &["init", "-q", "-b", "main"]);
        w.commit(Some(&allowlist_with(&[DID])), &[(TERMS, TERMS_TEXT)]);
        let out = Command::new("git")
            .args(["clone", "-q"])
            .arg(w.up())
            .arg(w.rfd())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success());
        w
    }
    fn up(&self) -> PathBuf {
        self.s.0.join("up")
    }
    fn rfd(&self) -> PathBuf {
        self.s.0.join("rfd")
    }
    fn data(&self) -> PathBuf {
        self.s.0.join("data")
    }
    fn dir(&self) -> PathBuf {
        self.data().join(DIR)
    }

    /// Commits to `up`: the allowlist (or its removal) and other files.
    fn commit(&self, allowlist: Option<&str>, files: &[(&str, &str)]) {
        let up = self.up();
        let reg = up.join("registry/allowlist.toml");
        match allowlist {
            Some(text) => {
                fs::create_dir_all(reg.parent().unwrap()).unwrap();
                fs::write(&reg, text).unwrap();
            }
            None => {
                let _ = fs::remove_file(&reg);
            }
        }
        for (path, text) in files {
            let p = up.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        git(&up, &["add", "-A"]);
        git(&up, &["commit", "-q", "--allow-empty", "-m", "change"]);
    }

    fn head(&self) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(self.up())
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// Runs the script on this world's checkout, with `--any-origin`: its
    /// origin is a path, not downdelving/rfd.
    fn run(&self, terms: &[&str]) -> Output {
        self.run_with(&self.rfd(), terms, true, &[])
    }

    fn run_with(
        &self,
        rfd: &Path,
        terms: &[&str],
        any_origin: bool,
        env: &[(&str, &Path)],
    ) -> Output {
        let mut cmd = Command::new(script());
        cmd.arg("--rfd").arg(rfd).arg("--data").arg(self.data());
        if any_origin {
            cmd.arg("--any-origin");
        }
        for t in terms {
            cmd.args(["--terms", t]);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!said.contains(DID) && !said.contains(OTHER), "{said}");
        out
    }

    fn snap(&self) -> Output {
        let out = self.run(&["1"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn current(&self) -> PathBuf {
        fs::read_link(self.dir().join(CURRENT)).unwrap()
    }

    fn fetched(&self) -> u64 {
        let m = fs::read_to_string(self.dir().join(self.current()).join(MANIFEST)).unwrap();
        let t: toml::Table = m.parse().unwrap();
        t["fetched"].as_integer().unwrap() as u64
    }

    /// The entries of `<data>/allowlist`, sorted.
    fn entries(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(self.dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }
}

#[test]
fn the_script_writes_a_snapshot_the_porter_takes() {
    let w = World::new("good");
    let out = w.snap();
    let said = String::from_utf8(out.stdout).unwrap();
    assert!(said.contains(&w.head()), "it prints the commit: {said}");

    let snap = snapshot::read(&w.data(), "1", now()).unwrap();
    assert!(snap.backs(DID));
    assert!(!snap.backs(OTHER));
    assert_eq!(snap.commit, w.head());
    assert_eq!(snap.terms, TERMS_TEXT);

    // `current` is a link naming one snapshot beside it; nothing else is
    // left but the lock.
    let name = w.current();
    assert_eq!(name.components().count(), 1);
    assert_eq!(
        w.entries(),
        vec![
            ".lock".to_string(),
            CURRENT.to_string(),
            name.to_str().unwrap().to_string()
        ]
    );
    // Owner-only.
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&w.dir()), 0o700);
    assert_eq!(mode(&w.dir().join(&name)), 0o700);
    assert_eq!(mode(&w.dir().join(&name).join(MANIFEST)), 0o600);
}

#[test]
fn a_fetch_with_nothing_new_renews_the_fetch_time() {
    let w = World::new("renew");
    w.snap();
    let (first, at) = (w.current(), w.fetched());
    thread::sleep(Duration::from_millis(1100));
    w.snap();
    assert_ne!(w.current(), first, "a new snapshot");
    assert!(w.fetched() > at, "with a new fetch time");
    assert_eq!(
        snapshot::read(&w.data(), "1", now()).unwrap().commit,
        w.head()
    );
    // The one current named until then is kept, for a reader that read the
    // link just before the rename; the run after removes it.
    assert!(w.dir().join(&first).exists());
    thread::sleep(Duration::from_millis(1100));
    w.snap();
    assert!(
        !w.dir().join(&first).exists(),
        "removed once current no longer names it, nor did before this run"
    );
    assert_eq!(w.entries().len(), 4, "{:?}", w.entries());
}

#[test]
fn a_removal_takes_effect_at_the_next_snapshot() {
    let w = World::new("removal");
    w.snap();
    assert!(snapshot::read(&w.data(), "1", now()).unwrap().backs(DID));

    // Removed upstream: nothing changes until the next snapshot.
    w.commit(Some(&allowlist_with(&[OTHER])), &[]);
    assert!(snapshot::read(&w.data(), "1", now()).unwrap().backs(DID));

    w.snap();
    let snap = snapshot::read(&w.data(), "1", now()).unwrap();
    assert!(!snap.backs(DID));
    assert!(snap.backs(OTHER));
    assert_eq!(snap.commit, w.head());
}

#[test]
fn a_stale_snapshot_closes() {
    let w = World::new("stale");
    w.snap();
    let at = w.fetched();
    assert!(snapshot::read(&w.data(), "1", at + MAX_AGE).is_ok());
    let err = snapshot::read(&w.data(), "1", at + MAX_AGE + 1).unwrap_err();
    assert!(err.contains("stale"), "{err}");
}

#[test]
fn a_failed_fetch_writes_nothing() {
    let w = World::new("nofetch");
    w.snap();
    let (before, entries) = (w.current(), w.entries());
    // The repository the checkout fetches from is gone.
    fs::rename(w.up(), w.s.0.join("gone")).unwrap();
    let out = w.run(&["1"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("fetch"));
    assert_eq!(w.current(), before);
    assert_eq!(w.entries(), entries);
}

/// Asserts that a run closed: it failed, said that `current` is removed,
/// and both `current` and the porter's reader refuse.
fn closed(w: &World, out: &Output) {
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("`current` is removed"), "{said}");
    assert!(!w.dir().join(CURRENT).exists());
    assert!(snapshot::read(&w.data(), "1", now()).is_err());
}

/// Asserts that a run changed nothing: it failed, said so, and the snapshot
/// in force is the one before.
fn unchanged(w: &World, out: &Output, before: &Path, entries: &[String]) {
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("unchanged"), "{said}");
    assert_eq!(w.current(), before);
    assert_eq!(w.entries(), entries);
    assert!(snapshot::read(&w.data(), "1", now()).unwrap().backs(DID));
}

#[test]
fn refusals_before_the_fetch_change_nothing() {
    let w = World::new("before");
    w.snap();
    let (before, entries) = (w.current(), w.entries());
    // Not a terms version, or none at all.
    unchanged(&w, &w.run(&["one"]), &before, &entries);
    unchanged(&w, &w.run(&[]), &before, &entries);
    // `--rfd` not the top of a checkout.
    fs::create_dir_all(w.rfd().join("sub")).unwrap();
    let out = w.run_with(&w.rfd().join("sub"), &["1"], true, &[]);
    unchanged(&w, &out, &before, &entries);
}

/// The reviewer's third reproduction on #28: an origin that is a local
/// mirror, made before a removal, is refused unless `--any-origin` is given,
/// so it cannot renew the fetch time on stale state.
#[test]
fn an_origin_that_is_not_downdelving_rfd_over_https_is_refused() {
    let w = World::new("origin");
    w.snap();
    let (before, entries) = (w.current(), w.entries());
    let out = w.run_with(&w.rfd(), &["1"], false, &[]);
    unchanged(&w, &out, &before, &entries);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("not https://github.com/downdelving/rfd")
    );
    // A fork, or the right repository over SSH: refused before any fetch.
    for url in [
        "https://github.com/someone/rfd",
        "git@github.com:downdelving/rfd.git",
        "http://github.com/downdelving/rfd",
    ] {
        git(&w.rfd(), &["remote", "set-url", "origin", url]);
        let out = w.run_with(&w.rfd(), &["1"], false, &[]);
        unchanged(&w, &out, &before, &entries);
    }
}

/// git runs without the caller's `GIT_*` variables: a `GIT_DIR` naming
/// another repository does not change what is read.
#[test]
fn the_callers_git_environment_is_ignored() {
    let w = World::new("gitenv");
    let other = w.s.0.join("other");
    fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    git(&other, &["commit", "-q", "--allow-empty", "-m", "other"]);
    let out = w.run_with(
        &w.rfd(),
        &["1"],
        true,
        &[("GIT_DIR", &other.join(".git")), ("GIT_WORK_TREE", &other)],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let snap = snapshot::read(&w.data(), "1", now()).unwrap();
    assert_eq!(snap.commit, w.head());
    assert!(snap.backs(DID));
}

/// The reviewer's first reproduction on #28: upstream deletes the
/// allowlist, which is one way to remove its last entry. The fetch
/// succeeds; the earlier snapshot must not go on backing the DID.
#[test]
fn deleting_the_allowlist_upstream_closes() {
    let w = World::new("deleted");
    w.snap();
    w.commit(None, &[]);
    let out = w.run(&["1"]);
    closed(&w, &out);
    assert!(String::from_utf8_lossy(&out.stderr).contains("registry/allowlist.toml"));
    // A later good state opens again.
    w.commit(Some(&allowlist_with(&[OTHER])), &[]);
    w.snap();
    let snap = snapshot::read(&w.data(), "1", now()).unwrap();
    assert!(!snap.backs(DID) && snap.backs(OTHER));
}

/// The reviewer's second reproduction on #28: a removal whose commit also
/// moves or duplicates a terms file. The removed DID must not stay backed.
#[test]
fn a_removal_that_also_breaks_the_terms_closes() {
    let w = World::new("removebreak");
    w.snap();
    // Duplicated.
    w.commit(
        Some(&allowlist_with(&[OTHER])),
        &[("rfd/0099-later/terms-1.md", TERMS_TEXT)],
    );
    closed(&w, &w.run(&["1"]));
    // Moved out of any RFD's directory.
    fs::remove_file(w.up().join("rfd/0099-later/terms-1.md")).unwrap();
    fs::rename(w.up().join(TERMS), w.up().join("terms-1.md")).unwrap();
    w.commit(Some(&allowlist_with(&[OTHER])), &[]);
    closed(&w, &w.run(&["1"]));
}

#[test]
fn what_cannot_be_snapshotted_after_a_fetch_closes() {
    let w = World::new("closes");
    // What is wrong, how to make it so upstream, and the terms asked for.
    type Case<'a> = (&'a str, Box<dyn Fn(&World)>, Vec<&'a str>);
    let cases: Vec<Case> = vec![
        (
            "no terms file for a version asked for",
            Box::new(|_| {}),
            vec!["1", "2"],
        ),
        (
            "an empty terms file",
            Box::new(|w| w.commit(Some(&allowlist_with(&[DID])), &[(TERMS, " \n")])),
            vec!["1"],
        ),
        (
            "an allowlist that does not parse",
            Box::new(|w| w.commit(Some("[[entry]\n"), &[])),
            vec!["1"],
        ),
        (
            "an allowlist with a key format 1 does not name",
            Box::new(|w| w.commit(Some(&format!("{}extra = 1\n", allowlist_with(&[DID]))), &[])),
            vec!["1"],
        ),
        (
            "an entry that is not a did:plc",
            Box::new(|w| w.commit(Some(&allowlist_with(&["did:web:example.com"])), &[])),
            vec!["1"],
        ),
        (
            "an allowlist that is not UTF-8",
            Box::new(|w| {
                fs::write(w.up().join("registry/allowlist.toml"), [0xff, 0xfe]).unwrap();
                git(&w.up(), &["add", "-A"]);
                git(&w.up(), &["commit", "-q", "-m", "bad"]);
            }),
            vec!["1"],
        ),
        (
            "an allowlist that is a link in the tree",
            Box::new(|w| {
                let reg = w.up().join("registry/allowlist.toml");
                fs::write(w.up().join("registry/real.toml"), allowlist_with(&[DID])).unwrap();
                fs::remove_file(&reg).unwrap();
                symlink("real.toml", &reg).unwrap();
                git(&w.up(), &["add", "-A"]);
                git(&w.up(), &["commit", "-q", "-m", "link"]);
            }),
            vec!["1"],
        ),
    ];
    for (what, break_it, terms) in cases {
        // From a good state each time.
        let _ = fs::remove_file(w.up().join("registry/real.toml"));
        let _ = fs::remove_file(w.up().join("registry/allowlist.toml"));
        w.commit(Some(&allowlist_with(&[DID])), &[(TERMS, TERMS_TEXT)]);
        w.snap();
        assert!(
            snapshot::read(&w.data(), "1", now()).unwrap().backs(DID),
            "{what}"
        );
        break_it(&w);
        let out = w.run(&terms);
        let said = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(!said.contains("example.com"), "{what}: {said}");
        closed(&w, &out);
    }
}

/// The re-review of #28: an allowlist nested so deep that `tomllib` raises
/// `RecursionError`, which is no error the script foresaw, still closes.
#[test]
fn an_unforeseen_error_after_the_fetch_closes() {
    let w = World::new("recursion");
    w.snap();
    let deep = format!("a = {}{}\n", "[".repeat(100_000), "]".repeat(100_000));
    w.commit(Some(&deep), &[]);
    let out = w.run(&["1"]);
    closed(&w, &out);
    assert!(!String::from_utf8_lossy(&out.stderr).contains("Traceback"));
}

/// If `current` cannot be removed, the script says the fetch succeeded and
/// the earlier snapshot may still be live, not that nothing was fetched.
#[test]
fn a_close_that_fails_says_the_old_snapshot_may_be_live() {
    use std::os::unix::fs::PermissionsExt;
    // Root ignores the mode this test relies on.
    let uid = Command::new("id").arg("-u").output().unwrap();
    if String::from_utf8_lossy(&uid.stdout).trim() == "0" {
        eprintln!("skipped: run as root");
        return;
    }
    let w = World::new("closefails");
    w.snap();
    w.commit(None, &[]);
    fs::set_permissions(w.dir(), fs::Permissions::from_mode(0o500)).unwrap();
    let out = w.run(&["1"]);
    fs::set_permissions(w.dir(), fs::Permissions::from_mode(0o700)).unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(said.contains("the fetch succeeded"), "{said}");
    assert!(said.contains("may still be live"), "{said}");
    assert!(!said.contains("nothing was fetched"), "{said}");
}

#[test]
fn an_allowlist_directory_that_is_a_link_is_refused() {
    let w = World::new("dirlink");
    let elsewhere = w.s.0.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    symlink(&elsewhere, w.dir()).unwrap();
    assert!(!w.run(&["1"]).status.success());
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn leftovers_of_a_run_that_died_are_removed() {
    let w = World::new("leftover");
    w.snap();
    fs::create_dir(w.dir().join(".tmp-snap-1-000000000000")).unwrap();
    fs::create_dir(w.dir().join("snap-1-000000000000")).unwrap();
    symlink(
        "snap-1-000000000000",
        w.dir().join(".link-snap-1-000000000000"),
    )
    .unwrap();
    let first = w.current();
    w.snap();
    let mut want = vec![
        ".lock".to_string(),
        CURRENT.to_string(),
        first.to_str().unwrap().to_string(),
        w.current().to_str().unwrap().to_string(),
    ];
    want.sort();
    assert_eq!(w.entries(), want);
}

/// The rename is atomic: a reader that keeps reading while the script
/// replaces the snapshot again and again always finds a whole one, the old
/// or the new, and is never refused.
#[test]
fn readers_never_see_a_partial_snapshot() {
    let w = World::new("atomic");
    w.snap();
    let stop = Arc::new(AtomicBool::new(false));
    let data = w.data();
    let reader = {
        let stop = stop.clone();
        thread::spawn(move || {
            let mut reads = 0u32;
            while !stop.load(Ordering::SeqCst) {
                snapshot::read(&data, "1", now())?;
                reads += 1;
            }
            Ok::<u32, String>(reads)
        })
    };
    for i in 0..6 {
        w.commit(
            Some(&allowlist_with(if i % 2 == 0 { &[OTHER] } else { &[DID] })),
            &[],
        );
        w.snap();
    }
    stop.store(true, Ordering::SeqCst);
    let reads = reader.join().unwrap().expect("a reader was refused");
    assert!(reads > 0);
}
