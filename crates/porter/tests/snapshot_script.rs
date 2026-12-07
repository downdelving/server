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
        let root =
            std::env::temp_dir().join(format!("dd-porter-script-{tag}-{}", std::process::id()));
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

    fn run(&self, terms: &[&str]) -> Output {
        let mut cmd = Command::new(script());
        cmd.arg("--rfd")
            .arg(self.rfd())
            .arg("--data")
            .arg(self.data())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        for t in terms {
            cmd.args(["--terms", t]);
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

#[test]
fn what_cannot_be_snapshotted_leaves_current_as_it_was() {
    let w = World::new("refuse");
    w.snap();
    let (before, entries) = (w.current(), w.entries());

    // No terms file for a version asked for.
    assert!(!w.run(&["1", "2"]).status.success());
    // Not a terms version, or none at all.
    assert!(!w.run(&["one"]).status.success());
    assert!(!w.run(&[]).status.success());
    // A terms version found twice.
    w.commit(
        Some(&allowlist_with(&[DID])),
        &[("rfd/0099-later/terms-1.md", "Another.\n")],
    );
    assert!(!w.run(&["1"]).status.success());
    // No allowlist in rfd at all.
    fs::remove_file(w.up().join("rfd/0099-later/terms-1.md")).unwrap();
    w.commit(None, &[]);
    let out = w.run(&["1"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("registry/allowlist.toml"));
    // An allowlist that is not UTF-8.
    fs::create_dir_all(w.up().join("registry")).unwrap();
    fs::write(w.up().join("registry/allowlist.toml"), [0xff, 0xfe]).unwrap();
    git(&w.up(), &["add", "-A"]);
    git(&w.up(), &["commit", "-q", "-m", "bad"]);
    assert!(!w.run(&["1"]).status.success());

    assert_eq!(w.current(), before);
    assert_eq!(w.entries(), entries);
    assert!(snapshot::read(&w.data(), "1", now()).unwrap().backs(DID));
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
