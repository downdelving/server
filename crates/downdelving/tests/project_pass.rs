//! The pass script, `scripts/project-pass` (RFD 0023 U3 step 1, U4; J3;
//! controller's rulings 4, 9 and 10), run against the real binary.
//!
//! Each test makes a scratch instance under a scratch directory, with its
//! second copies' root on a second device (`common::second_device`), and is
//! skipped where there is none (but not in CI). No DID appears anywhere: a
//! test instance never holds one, and the script takes none.
//!
//! The pass is read back from its file only here, to check its form and
//! that the server's own `pass_hash` of it is the hash the script declared
//! and the ledger recorded: the shared known answer between the script's
//! SHA-256 and the server's.
//!
//! Its served-world modes, `world-issue` and `world-withdraw` (RFD 0022
//! S6, S7.2; RFD 0025 Z17, Z18), are tested below the scratch modes: the
//! same checks, and a run through plain `serve` with K7's setting and the
//! front door on that opens a session for the pass written. Only that run
//! needs a second device. The one DID that appears is a fake from the set
//! the tree uses, given to show it refused and never echoed.

mod common;

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use common::{Scratch, Second, Server, bin, wait_exit};
use downdelving_store::passes::pass_hash;
use serde_json::Value;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/project-pass")
}

/// A scratch directory with a world copy, a profile-like configuration
/// whose `[ledger] second` is the second device's root, and an instance
/// path not yet made.
struct Setup {
    s: Scratch,
    second: Second,
}

impl Setup {
    fn instance(&self) -> PathBuf {
        self.s.root.join("inst")
    }
    fn data(&self) -> PathBuf {
        self.instance().join("data")
    }
    fn pass_dir(&self) -> PathBuf {
        self.instance().join("pass")
    }
    fn pass_file(&self, label: &str) -> PathBuf {
        self.pass_dir().join(format!("{label}.pass"))
    }
    fn own_file(&self) -> PathBuf {
        self.data().join("test-instance.toml")
    }
    fn profile(&self) -> PathBuf {
        self.s.root.join("profile.toml")
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(script());
        cmd.args(args);
        let out = cmd.output().unwrap();
        // Whatever it said, it said no pass and no hash (U3, J3).
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        self.says_no_secret(&said);
        out
    }

    fn create(&self) -> Output {
        self.run(&[
            "create",
            "--instance",
            self.instance().to_str().unwrap(),
            "--profile",
            self.profile().to_str().unwrap(),
            "--world",
            self.s.world().to_str().unwrap(),
            "--server",
            bin(),
        ])
    }

    fn mode(&self, mode: &str, label: &str) -> Output {
        self.run(&[
            mode,
            "--instance",
            self.instance().to_str().unwrap(),
            "--label",
            label,
        ])
    }

    fn delete(&self) -> Output {
        self.run(&[
            "delete",
            "--instance",
            self.instance().to_str().unwrap(),
            "--profile",
            self.profile().to_str().unwrap(),
        ])
    }

    /// The pass in `label`'s file, if there is one.
    fn pass(&self, label: &str) -> Option<String> {
        fs::read_to_string(self.pass_file(label))
            .ok()
            .map(|t| t.trim_end_matches('\n').to_string())
    }

    /// `text` holds no pass in a file of this instance, no declared hash,
    /// and nothing a pass or hash starts with.
    fn says_no_secret(&self, text: &str) {
        assert!(!text.contains("ddpass1_"), "a pass was shown: {text}");
        for label in ["a", "b"] {
            if let Some(p) = self.pass(label) {
                assert!(!text.contains(&p), "a pass was shown: {text}");
                let h = pass_hash(&p);
                for i in 0..=56 {
                    assert!(!text.contains(&h[i..i + 8]), "a hash was shown: {text}");
                }
            }
        }
        for (_, h, _, _) in self.declared() {
            for i in 0..=56 {
                assert!(!text.contains(&h[i..i + 8]), "a hash was shown: {text}");
            }
        }
    }

    /// The instance's own file, parsed: `accounts`, and each pass as
    /// (label, hash, genesis, not_after).
    fn declared(&self) -> Vec<(String, String, String, u64)> {
        let Ok(text) = fs::read_to_string(self.own_file()) else {
            return Vec::new();
        };
        // Tolerant: the tests also write malformed files, and this runs on
        // every output.
        let Ok(t) = text.parse::<toml::Table>() else {
            return Vec::new();
        };
        let passes = t
            .get("test_instance")
            .and_then(|ti| ti.get("pass"))
            .and_then(|p| p.as_array());
        passes
            .into_iter()
            .flatten()
            .filter_map(|p| {
                Some((
                    p.get("label")?.as_str()?.to_string(),
                    p.get("hash")?.as_str()?.to_string(),
                    p.get("genesis")?.as_str()?.to_string(),
                    p.get("not_after")?.as_integer()? as u64,
                ))
            })
            .collect()
    }

    fn entries(&self) -> Vec<Value> {
        fs::read_to_string(self.data().join("ledger"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn genesis(&self) -> String {
        self.entries()[0]["records"][0]["instance"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// Starts `serve --test-instance` on the instance and stops it.
    fn restart(&self) {
        let sock = self.data().join("door/world.sock");
        let _ = fs::remove_file(&sock);
        let mut child = Command::new(bin())
            .args(["serve", "--world"])
            .arg(self.s.world())
            .arg("--data")
            .arg(self.data())
            .arg("--config")
            .arg(self.profile())
            .arg("--test-instance")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(fs::File::create(self.s.root.join("restart.log")).unwrap())
            .spawn()
            .unwrap();
        common::wait_for("the server's door", || {
            if let Ok(Some(status)) = child.try_wait() {
                panic!(
                    "server exited with {status}: {}",
                    fs::read_to_string(self.s.root.join("restart.log")).unwrap()
                );
            }
            std::os::unix::net::UnixStream::connect(&sock).is_ok()
        });
        let server = Server { child };
        server.signal("TERM");
        let mut server = server;
        assert!(server.wait_exit());
    }
}

fn setup(tag: &str) -> Option<Setup> {
    let second = common::second_device(tag)?;
    let s = Scratch::new(tag);
    fs::write(
        s.root.join("profile.toml"),
        format!(
            "[ledger]\nsecond = \"{}\"\n[porter]\nterms = \"1\"\n",
            second.0.display()
        ),
    )
    .unwrap();
    Some(Setup { s, second })
}

macro_rules! setup_or_skip {
    ($tag:expr) => {
        match setup($tag) {
            Some(s) => s,
            None => return,
        }
    };
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o777
}

#[track_caller]
fn ok(out: &Output) {
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The script refused, saying `why`.
#[track_caller]
fn refused(out: &Output, why: &str) {
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "it should have refused: {}{err}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(err.contains(why), "{err}");
    assert!(!err.contains("Traceback"), "{err}");
}

/// Every file under `dir`, by path relative to it, with its bytes, a
/// link's target, or a mark for a directory. Sockets are left out.
fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for e in entries {
            let e = e.unwrap();
            let path = e.path();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            let t = e.file_type().unwrap();
            if t.is_symlink() {
                let target = fs::read_link(&path).unwrap();
                out.insert(rel, target.into_os_string().into_encoded_bytes());
            } else if t.is_dir() {
                out.insert(rel, b"<dir>".to_vec());
                walk(root, &path, out);
            } else if t.is_file() {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn is_pass(p: &str) -> bool {
    p.strip_prefix("ddpass1_")
        .is_some_and(|b| b.len() == 52 && b.bytes().all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7')))
}

#[test]
fn create_makes_an_instance_in_two_phases_with_a_pass_per_account() {
    let t = setup_or_skip!("pp-create");
    let before = now();
    ok(&t.create());
    let g = t.genesis();
    // Phase one wrote the genesis alone; phase two the accounts, then
    // each pass, at a second start.
    let e = t.entries();
    assert_eq!(e.len(), 4, "{e:?}");
    assert_eq!(e[0]["records"][0]["kind"], "genesis");
    let accounts: Vec<&Value> = e[1]["records"].as_array().unwrap().iter().collect();
    assert_eq!(accounts.len(), 2);
    assert!(accounts.iter().all(|r| r["kind"] == "account"));
    // The directories and files, and their modes (U3).
    assert_eq!(mode_of(&t.instance()), 0o700);
    assert_eq!(mode_of(&t.pass_dir()), 0o700);
    assert_eq!(mode_of(&t.own_file()), 0o600);
    let declared = t.declared();
    assert_eq!(declared.len(), 2);
    for (n, label) in ["a", "b"].iter().enumerate() {
        assert_eq!(mode_of(&t.pass_file(label)), 0o600);
        let raw = fs::read_to_string(t.pass_file(label)).unwrap();
        assert!(raw.ends_with('\n') && raw.matches('\n').count() == 1);
        let p = t.pass(label).unwrap();
        assert!(is_pass(&p), "not in the porter's form");
        // The server's own hash of the pass is the declared one, and the
        // one the ledger recorded for this account.
        let (l, h, genesis, not_after) = &declared[n];
        assert_eq!(l, label);
        assert_eq!(&pass_hash(&p), h);
        assert_eq!(genesis, &g);
        assert!(*not_after >= before + 86_400 && *not_after <= now() + 86_400);
        let account = accounts[n]["account"].as_str().unwrap();
        let record = e[2..]
            .iter()
            .flat_map(|e| e["records"].as_array().unwrap())
            .find(|r| r["kind"] == "pass" && r["account"] == account)
            .unwrap();
        assert_eq!(record["hash"].as_str().unwrap(), h);
        assert_eq!(record["expires"].as_u64().unwrap(), *not_after);
    }
    assert_ne!(t.pass("a"), t.pass("b"));
    // No pass anywhere but its file (J3); no hash anywhere under the data
    // directory but the ledger and the instance's own file; no temporary
    // file left; the instance holds only `data` and `pass`.
    for (path, bytes) in tree(&t.instance()) {
        let text = String::from_utf8_lossy(&bytes);
        if path.starts_with("pass") {
            continue;
        }
        assert!(!text.contains("ddpass1_"), "{}", path.display());
        assert!(
            !path.to_string_lossy().contains(".tmp"),
            "{}",
            path.display()
        );
        if path != Path::new("data/ledger") && path != Path::new("data/test-instance.toml") {
            t.says_no_secret(&text);
        }
    }
    let mut top: Vec<_> = fs::read_dir(t.instance())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    top.sort();
    assert_eq!(top, ["data", "pass"]);
    // It serves.
    t.restart();
    // A second create on the same path is refused, and changes nothing.
    let was = tree(&t.instance());
    refused(&t.create(), "exists");
    assert_eq!(tree(&t.instance()), was);
}

#[test]
fn issue_rotates_and_withdraw_revokes_at_the_next_start() {
    let t = setup_or_skip!("pp-rotate");
    ok(&t.create());
    let old = t.pass("a").unwrap();
    let old_b = t.pass("b").unwrap();
    let was = t.declared();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let out = t.mode("issue", "a");
    ok(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("restart"));
    let new = t.pass("a").unwrap();
    assert!(is_pass(&new));
    assert_ne!(new, old);
    assert_eq!(mode_of(&t.pass_file("a")), 0o600);
    let now_declared = t.declared();
    assert_eq!(now_declared[0].1, pass_hash(&new));
    assert!(now_declared[0].3 > was[0].3, "not_after was renewed");
    // The other account's pass and declaration are as they were.
    assert_eq!(t.pass("b").unwrap(), old_b);
    assert_eq!(now_declared[1], was[1]);
    // The restart revokes the old pass and issues the new one.
    let n = t.entries().len();
    t.restart();
    let e = t.entries();
    assert_eq!(e.len(), n + 1);
    let records = e[n]["records"].as_array().unwrap();
    assert!(
        records
            .iter()
            .any(|r| r["kind"] == "revocation" && r["hash"] == pass_hash(&old).as_str())
    );
    assert!(
        records
            .iter()
            .any(|r| r["kind"] == "pass" && r["hash"] == pass_hash(&new).as_str())
    );
    // Withdrawn: the declaration goes, the file stays, and the restart
    // revokes it (ruling 10).
    ok(&t.mode("withdraw", "b"));
    assert!(t.declared().iter().all(|d| d.0 != "b"));
    assert_eq!(t.pass("b").unwrap(), old_b);
    let n = t.entries().len();
    t.restart();
    let e = t.entries();
    assert!(
        e[n]["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["kind"] == "revocation" && r["hash"] == pass_hash(&old_b).as_str())
    );
    // Nothing more to withdraw; an undeclared label cannot be issued.
    refused(&t.mode("withdraw", "b"), "no pass is declared");
    refused(&t.mode("issue", "c"), "no account labelled");
    // Issued again, it is declared again.
    ok(&t.mode("issue", "b"));
    assert_eq!(t.declared().len(), 2);
}

#[test]
fn unsafe_places_and_unknown_settings_are_refused_with_nothing_written() {
    let t = setup_or_skip!("pp-refuse");
    ok(&t.create());
    #[track_caller]
    fn check(t: &Setup, why: &str) {
        let before = tree(&t.instance());
        refused(&t.mode("issue", "a"), why);
        assert_eq!(tree(&t.instance()), before, "{why}");
    }
    // A pass directory open to others.
    fs::set_permissions(t.pass_dir(), fs::Permissions::from_mode(0o755)).unwrap();
    check(&t, "open to group or others");
    fs::set_permissions(t.pass_dir(), fs::Permissions::from_mode(0o700)).unwrap();
    // A link at the pass file: refused, and its target untouched.
    let target = t.s.root.join("elsewhere");
    fs::write(&target, b"keep").unwrap();
    let real = t.s.root.join("real-a.pass");
    fs::rename(t.pass_file("a"), &real).unwrap();
    symlink(&target, t.pass_file("a")).unwrap();
    check(&t, "a link there is refused");
    assert_eq!(fs::read(&target).unwrap(), b"keep");
    fs::remove_file(t.pass_file("a")).unwrap();
    fs::rename(&real, t.pass_file("a")).unwrap();
    // A link at the pass directory, even to a private directory.
    let moved = t.s.root.join("pass-moved");
    fs::rename(t.pass_dir(), &moved).unwrap();
    symlink(&moved, t.pass_dir()).unwrap();
    check(&t, "is a link");
    fs::remove_file(t.pass_dir()).unwrap();
    fs::rename(&moved, t.pass_dir()).unwrap();
    // The instance itself a link.
    let inst_moved = t.s.root.join("inst-moved");
    fs::rename(t.instance(), &inst_moved).unwrap();
    symlink(&inst_moved, t.instance()).unwrap();
    let before = tree(&inst_moved);
    refused(&t.mode("issue", "a"), "is a link");
    assert_eq!(tree(&inst_moved), before);
    fs::remove_file(t.instance()).unwrap();
    fs::rename(&inst_moved, t.instance()).unwrap();
    // The instance's own file: an unknown key, a `did`, a pass naming
    // another genesis, a link, a wide mode.
    let own = fs::read_to_string(t.own_file()).unwrap();
    let rewrite = |text: &str| {
        fs::remove_file(t.own_file()).unwrap();
        fs::write(t.own_file(), text).unwrap();
        fs::set_permissions(t.own_file(), fs::Permissions::from_mode(0o600)).unwrap();
    };
    rewrite(&format!("{own}\n[other]\nx = 1\n"));
    check(&t, "other than `test_instance`");
    rewrite(&own.replace(
        "[test_instance]\n",
        "[test_instance]\ndid = \"did:plc:abcdefghijklmnopqrstuvwx\"\n",
    ));
    check(&t, "does not know");
    rewrite(&own.replacen("not_after", "extra = 1\nnot_after", 1));
    check(&t, "exactly");
    let g = t.genesis();
    rewrite(&own.replace(&g, "inst-abcdefghijklmnopqrstuvwxyz234567"));
    check(&t, "another instance's genesis");
    rewrite(&own.replacen("not_after = ", "not_after = true #", 1));
    check(&t, "not_after");
    rewrite(&own);
    fs::set_permissions(t.own_file(), fs::Permissions::from_mode(0o644)).unwrap();
    check(&t, "mode 0600");
    fs::set_permissions(t.own_file(), fs::Permissions::from_mode(0o600)).unwrap();
    let saved = t.s.root.join("own-saved");
    fs::rename(t.own_file(), &saved).unwrap();
    symlink(&saved, t.own_file()).unwrap();
    check(&t, "a link there is refused");
    fs::remove_file(t.own_file()).unwrap();
    fs::rename(&saved, t.own_file()).unwrap();
    // Arguments: no pass, hash or DID is taken, nor an abbreviation, and
    // no value is echoed; hours over 24 are refused.
    let inst = t.instance();
    let inst = inst.to_str().unwrap();
    for extra in [
        &["--did", "did:plc:abcdefghijklmnopqrstuvwx"][..],
        &["--pass", "ddpass1_aaaa"],
        &["--hash", "0123456789abcdef"],
        &["--pas", "ddpass1_aaaa"],
    ] {
        let before = tree(&t.instance());
        let mut args = vec!["issue", "--instance", inst, "--label", "a"];
        args.extend_from_slice(extra);
        let out = t.run(&args);
        assert_eq!(out.status.code(), Some(2));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains(extra[1]), "{err}");
        assert!(!err.contains("did:plc:"), "{err}");
        assert_eq!(tree(&t.instance()), before);
    }
    let before = tree(&t.instance());
    refused(
        &t.run(&["issue", "--instance", inst, "--label", "a", "--hours", "25"]),
        "from 1 to 24",
    );
    assert_eq!(tree(&t.instance()), before);
    // After all that, it still works, and the instance still serves.
    ok(&t.mode("issue", "a"));
    t.restart();
}

#[test]
fn a_leftover_temporary_link_is_never_followed() {
    // T8's pre-placed link at the temporary name: the name is random, so a
    // link at any guessable name is not opened; and the file is opened
    // O_EXCL|O_NOFOLLOW anyway.
    let t = setup_or_skip!("pp-tmp");
    ok(&t.create());
    let target = t.s.root.join("elsewhere");
    fs::write(&target, b"keep").unwrap();
    for name in [".a.pass.tmp", "a.pass.tmp"] {
        symlink(&target, t.pass_dir().join(name)).unwrap();
    }
    ok(&t.mode("issue", "a"));
    assert_eq!(fs::read(&target).unwrap(), b"keep");
    assert!(is_pass(&t.pass("a").unwrap()));
}

#[test]
fn delete_removes_the_instance_and_its_own_second_directory_only() {
    let t = setup_or_skip!("pp-delete");
    // Something else on the share: another instance's directory, a file,
    // and a directory named like an instance.
    let other = Setup {
        s: Scratch::new("pp-delete-o"),
        second: Second(t.second.0.clone()),
    };
    fs::copy(t.profile(), other.profile()).unwrap();
    ok(&other.create());
    fs::write(t.second.0.join("unrelated"), b"keep").unwrap();
    fs::create_dir(t.second.0.join("inst-abcdefghijklmnopqrstuvwxyz234567")).unwrap();
    ok(&t.create());
    let g = t.genesis();
    let og = other.genesis();
    let share_before: BTreeMap<_, _> = tree(&t.second.0)
        .into_iter()
        .filter(|(p, _)| !p.starts_with(&g))
        .collect();
    let other_before = tree(&other.instance());
    let out = t.delete();
    ok(&out);
    assert!(!t.instance().exists());
    assert!(!t.second.0.join(&g).exists());
    assert_eq!(tree(&t.second.0), share_before);
    assert!(t.second.0.join(&og).join("ledger").exists());
    assert_eq!(tree(&other.instance()), other_before);
    // The other instance still serves.
    other.restart();
    // `other` shares `t`'s second device; let `t` remove it.
    std::mem::forget(other.second);
}

#[test]
fn delete_refuses_links_a_forged_id_and_a_running_server_removing_nothing() {
    let t = setup_or_skip!("pp-del-refuse");
    ok(&t.create());
    let g = t.genesis();
    let own = t.second.0.join(&g);
    fn both(t: &Setup) -> (BTreeMap<PathBuf, Vec<u8>>, BTreeMap<PathBuf, Vec<u8>>) {
        (tree(&t.s.root), tree(&t.second.0))
    }
    #[track_caller]
    fn check(t: &Setup, why: &str) {
        let before = both(t);
        refused(&t.delete(), why);
        assert_eq!(both(t), before, "{why}");
    }

    // `<root>/<id>` a link to a directory holding a ledger: refused, and
    // neither the link nor its target removed.
    let kept = t.second.0.join("kept");
    fs::rename(&own, &kept).unwrap();
    let victim = t.second.0.join("victim");
    fs::create_dir(&victim).unwrap();
    fs::write(victim.join("ledger"), b"keep").unwrap();
    symlink(&victim, &own).unwrap();
    check(&t, "is a link or not a directory");
    fs::remove_file(&own).unwrap();
    fs::rename(&kept, &own).unwrap();

    // `<root>/<id>/ledger` a link.
    let copy = own.join("ledger");
    let copy_kept = t.second.0.join("copy-kept");
    fs::rename(&copy, &copy_kept).unwrap();
    symlink(victim.join("ledger"), &copy).unwrap();
    check(&t, "is a link");
    fs::remove_file(&copy).unwrap();
    fs::rename(&copy_kept, &copy).unwrap();

    // Something else in `<root>/<id>`.
    fs::write(own.join("stray"), b"keep").unwrap();
    check(&t, "something other than its ledger copy");
    fs::remove_file(own.join("stray")).unwrap();

    // The root itself a link.
    let profile = fs::read_to_string(t.profile()).unwrap();
    let link_root = t.s.root.join("root-link");
    symlink(&t.second.0, &link_root).unwrap();
    fs::write(
        t.profile(),
        profile.replace(
            &t.second.0.display().to_string(),
            &link_root.display().to_string(),
        ),
    )
    .unwrap();
    check(&t, "is a link");
    fs::write(t.profile(), &profile).unwrap();
    fs::remove_file(&link_root).unwrap();

    // A link anywhere under the instance.
    let stray = t.data().join("stray-link");
    symlink(&victim, &stray).unwrap();
    check(&t, "is a link");
    fs::remove_file(&stray).unwrap();
    let stray = t.pass_dir().join("stray-link");
    symlink(victim.join("ledger"), &stray).unwrap();
    check(&t, "is a link");
    fs::remove_file(&stray).unwrap();

    // The data directory's ledger a link.
    let ledger = t.data().join("ledger");
    let ledger_kept = t.s.root.join("ledger-kept");
    fs::rename(&ledger, &ledger_kept).unwrap();
    symlink(&ledger_kept, &ledger).unwrap();
    check(&t, "is a link");
    fs::remove_file(&ledger).unwrap();
    fs::rename(&ledger_kept, &ledger).unwrap();

    // The id is taken from the genesis, and only one in the server's form
    // with its checksum: a genesis rewritten to name another directory,
    // `..` included, is refused.
    let text = fs::read_to_string(&ledger).unwrap();
    for forged in [
        text.replacen(&g, "inst-abcdefghijklmnopqrstuvwxyz234567", 1),
        text.replacen(&g, "..", 1),
        text.replacen(&g, &format!("{g}/../victim"), 1),
        text.replacen(&g, &g.to_uppercase(), 1),
        text.replacen("\n", " \n", 1),
    ] {
        fs::write(&ledger, &forged).unwrap();
        let before = both(&t);
        let out = t.delete();
        refused(&out, "entry 0");
        assert_eq!(both(&t), before);
    }
    fs::write(&ledger, &text).unwrap();
    // A second copy beginning with another genesis.
    let second_text = fs::read_to_string(&copy).unwrap();
    fs::write(&copy, "something else\n").unwrap();
    check(&t, "does not begin with this instance's genesis");
    fs::write(&copy, &second_text).unwrap();

    // Either copy held as a server holds it (`File::try_lock`, which is
    // `flock` or a POSIX lock by platform).
    for held in [t.data().join("ledger"), copy.clone()] {
        let f = fs::OpenOptions::new()
            .read(true)
            .append(true)
            .open(&held)
            .unwrap();
        f.try_lock().unwrap();
        check(&t, "a server holds");
        drop(f);
    }

    // A running server answers at its door.
    let sock = t.data().join("door/world.sock");
    let _ = fs::remove_file(&sock);
    let mut child = Command::new(bin())
        .args(["serve", "--world"])
        .arg(t.s.world())
        .arg("--data")
        .arg(t.data())
        .arg("--config")
        .arg(t.profile())
        .arg("--test-instance")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    common::wait_for("the server's door", || {
        std::os::unix::net::UnixStream::connect(&sock).is_ok()
    });
    let before = tree(&t.second.0);
    refused(&t.delete(), "a server is listening");
    assert_eq!(tree(&t.second.0), before);
    assert!(t.data().join("ledger").exists());
    let _ = Command::new("kill")
        .arg("-TERM")
        .arg(child.id().to_string())
        .status();
    assert!(wait_exit(&mut child));

    // The victim was never touched; with everything put back, it deletes.
    assert_eq!(fs::read(victim.join("ledger")).unwrap(), b"keep");
    ok(&t.delete());
    assert!(!t.instance().exists() && !own.exists());
    assert!(victim.join("ledger").exists());
}

#[test]
fn delete_refuses_an_instance_holding_anything_but_data_and_pass() {
    // The review of #49, blocking: `--instance` naming a directory that
    // holds a test instance's `data` beside other work never empties it.
    let t = setup_or_skip!("pp-del-stray");
    ok(&t.create());
    fs::write(t.instance().join("README"), b"keep").unwrap();
    fs::create_dir(t.instance().join("precious")).unwrap();
    fs::write(t.instance().join("precious/notes"), b"keep").unwrap();
    let before = (tree(&t.s.root), tree(&t.second.0));
    refused(&t.delete(), "something other than `data` and `pass`");
    assert_eq!((tree(&t.s.root), tree(&t.second.0)), before);
    fs::remove_file(t.instance().join("README")).unwrap();
    refused(&t.delete(), "something other than `data` and `pass`");
    fs::remove_dir_all(t.instance().join("precious")).unwrap();
    ok(&t.delete());
}

#[test]
fn a_served_world_s_ledger_is_refused_by_every_mode() {
    // Entry 0 a binding, as a served world's ledger may begin (K5, J1),
    // in the server's form with its checksum, and the fake DID the tree
    // keeps for showing a DID refused.
    use downdelving_store::ledger::{Entry, GENESIS, Record, checksum};
    let t = setup_or_skip!("pp-served");
    ok(&t.create());
    let records = vec![Record::Binding {
        account: "acct-abcdefghijklmnopqrstuvwxyz234567".into(),
        did: "did:plc:abcdefghijklmnopqrstuvwx".into(),
    }];
    let time = now();
    let entry = Entry {
        seq: 0,
        time,
        sum: checksum(GENESIS, 0, time, &records),
        records,
    };
    let line = format!("{}\n", serde_json::to_string(&entry).unwrap());
    fs::write(t.data().join("ledger"), &line).unwrap();
    let before = (tree(&t.s.root), tree(&t.second.0));
    for out in [t.mode("issue", "a"), t.mode("withdraw", "a"), t.delete()] {
        refused(&out, "is not a test instance's genesis record");
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!said.contains("did:plc:"), "{said}");
        assert_eq!((tree(&t.s.root), tree(&t.second.0)), before);
    }
}

#[test]
fn create_takes_no_pass_hash_or_did_and_makes_nothing() {
    let t = setup_or_skip!("pp-create-args");
    let inst = t.instance();
    let profile = t.profile();
    let world = t.s.world();
    for extra in [
        &["--did", "did:plc:abcdefghijklmnopqrstuvwx"][..],
        &["--pass", "ddpass1_aaaa"],
        &["--hash", "0123456789abcdef"],
        &["--label", "ddpass1_aaaa"],
    ] {
        let mut args = vec![
            "create",
            "--instance",
            inst.to_str().unwrap(),
            "--profile",
            profile.to_str().unwrap(),
            "--world",
            world.to_str().unwrap(),
            "--server",
            bin(),
        ];
        args.extend_from_slice(extra);
        let out = t.run(&args);
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains(extra[1]), "{err}");
        assert!(!inst.exists());
        assert_eq!(fs::read_dir(&t.second.0).unwrap().count(), 0);
    }
    // A mistaken `--label` on the other modes is not echoed either.
    ok(&t.create());
    for mode in ["issue", "withdraw"] {
        let out = t.mode(mode, "ddpass1_secretsecret");
        refused(&out, "the label is not");
        assert!(!String::from_utf8_lossy(&out.stderr).contains("secretsecret"));
    }
}

#[test]
fn a_rotation_that_cannot_declare_its_pass_keeps_the_old_one() {
    // The review of #49: the new pass takes the old one's place only once
    // its declaration is written.
    let t = setup_or_skip!("pp-rotate-fail");
    ok(&t.create());
    let before = tree(&t.instance());
    let old = t.pass("a").unwrap();
    // The data directory unwritable: the declaration cannot be written.
    fs::set_permissions(t.data(), fs::Permissions::from_mode(0o500)).unwrap();
    let out = t.mode("issue", "a");
    fs::set_permissions(t.data(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!out.status.success());
    assert_eq!(t.pass("a").unwrap(), old);
    assert_eq!(tree(&t.instance()), before);
    ok(&t.mode("issue", "a"));
    assert_ne!(t.pass("a").unwrap(), old);
}

#[test]
fn delete_checks_everything_before_removing_anything() {
    let t = setup_or_skip!("pp-del-check");
    ok(&t.create());
    let g = t.genesis();
    let both = |t: &Setup| (tree(&t.s.root), tree(&t.second.0));
    // A directory under the instance it cannot read: refused, and the
    // second copy is still there (the review of #49).
    let sub = t.pass_dir().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).unwrap();
    let before = both(&t);
    let out = t.delete();
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o700)).unwrap();
    refused(&out, "cannot be read");
    assert_eq!(both(&t), before);
    assert!(t.second.0.join(&g).join("ledger").exists());
    fs::remove_dir(&sub).unwrap();
    // A profile whose root is not the instance's: refused, not an orphaned
    // second copy and a success.
    let elsewhere = Second(t.second.0.with_file_name(format!(
        "{}-elsewhere",
        t.second.0.file_name().unwrap().to_string_lossy()
    )));
    fs::create_dir(&elsewhere.0).unwrap();
    let profile = fs::read_to_string(t.profile()).unwrap();
    fs::write(
        t.profile(),
        profile.replace(
            &t.second.0.display().to_string(),
            &elsewhere.0.display().to_string(),
        ),
    )
    .unwrap();
    let before = both(&t);
    refused(&t.delete(), "--second-copy-gone");
    assert_eq!(both(&t), before);
    // A root on the data directory's device is not the instance's either.
    let same = t.s.root.join("same-device-root");
    fs::create_dir(&same).unwrap();
    fs::write(
        t.profile(),
        profile.replace(
            &t.second.0.display().to_string(),
            &same.display().to_string(),
        ),
    )
    .unwrap();
    refused(&t.delete(), "P32");
    fs::remove_dir(&same).unwrap();
    // The right profile deletes; and a delete whose second copy is already
    // gone finishes only when told so.
    fs::write(t.profile(), &profile).unwrap();
    fs::remove_file(t.second.0.join(&g).join("ledger")).unwrap();
    fs::remove_dir(t.second.0.join(&g)).unwrap();
    refused(&t.delete(), "--second-copy-gone");
    assert!(t.instance().exists());
    let out = t.run(&[
        "delete",
        "--instance",
        t.instance().to_str().unwrap(),
        "--profile",
        t.profile().to_str().unwrap(),
        "--second-copy-gone",
    ]);
    ok(&out);
    assert!(!t.instance().exists());
}

// --- Served-world modes (RFD 0022 S6, S7.2; RFD 0025 Z17, Z18) ---------------
//
// `world-issue` and `world-withdraw` write a served world's pass file,
// `<data>/project-passes.toml`, and each pass into `<pass-dir>/<label>.pass`,
// beside the data directory, never in it. They read K7's setting from the
// reviewed configuration, and refuse a scratch instance's data directory.
// Only the run through `serve` needs a second device; the script itself
// never opens the ledger's second copy.

/// A served world's directories: `<root>/data`, `<root>/pass` (not yet
/// made), and `<root>/served.toml`, K7 on with `a` and `b` and the door on.
struct World {
    s: Scratch,
    second: Option<Second>,
}

/// K7's table, labels `a` and `b`, as `deploy/rehearsal.toml` has it.
const K7_TABLE: &str =
    "[project_accounts]\non = true\nlabels = [\"a\", \"b\"]\nlifetime_hours = 24\n";

impl World {
    fn new(tag: &str, second: Option<Second>) -> World {
        let w = World {
            s: Scratch::new(tag),
            second,
        };
        let policy = w.s.root.join("policy");
        fs::write(
            &policy,
            "commands play look go attach detach wait\nbase play character own\nbase play character free\n",
        )
        .unwrap();
        let copy = match &w.second {
            Some(second) => second.0.join("ledger"),
            None => w.s.root.join("no-second/ledger"),
        };
        w.write_config(&format!(
            "[ledger]\nsecond = \"{}\"\n\n[porter]\nterms = \"1\"\n\n[mcp]\ndoor = true\n\n[policy]\nfile = \"{}\"\n\n{K7_TABLE}",
            copy.display(),
            policy.display()
        ));
        w
    }

    fn write_config(&self, text: &str) {
        fs::write(self.config(), text).unwrap();
    }

    fn config(&self) -> PathBuf {
        self.s.root.join("served.toml")
    }
    fn data(&self) -> PathBuf {
        self.s.data()
    }
    fn pass_dir(&self) -> PathBuf {
        self.s.root.join("pass")
    }
    fn pass_file(&self, label: &str) -> PathBuf {
        self.pass_dir().join(format!("{label}.pass"))
    }
    fn passes_file(&self) -> PathBuf {
        self.data().join("project-passes.toml")
    }

    fn run(&self, args: &[&str]) -> Output {
        let out = Command::new(script()).args(args).output().unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        self.says_no_secret(&said);
        out
    }

    /// `world-issue` for `label`, with this world's configuration, data and
    /// pass directories, and `extra` arguments.
    fn issue_with(&self, config: &Path, pass_dir: &Path, label: &str, extra: &[&str]) -> Output {
        let data = self.data();
        let mut args = vec![
            "world-issue",
            "--config",
            config.to_str().unwrap(),
            "--data",
            data.to_str().unwrap(),
            "--pass-dir",
            pass_dir.to_str().unwrap(),
            "--label",
            label,
        ];
        args.extend_from_slice(extra);
        self.run(&args)
    }

    fn issue(&self, label: &str, extra: &[&str]) -> Output {
        self.issue_with(&self.config(), &self.pass_dir(), label, extra)
    }

    fn withdraw(&self, label: &str) -> Output {
        self.run(&[
            "world-withdraw",
            "--config",
            self.config().to_str().unwrap(),
            "--data",
            self.data().to_str().unwrap(),
            "--label",
            label,
        ])
    }

    fn pass(&self, label: &str) -> Option<String> {
        fs::read_to_string(self.pass_file(label))
            .ok()
            .map(|t| t.trim_end_matches('\n').to_string())
    }

    /// The pass file, parsed tolerantly: each `(label, hash, not_after,
    /// issued)`.
    fn declared(&self) -> Vec<(String, String, u64, u64)> {
        let Ok(text) = fs::read_to_string(self.passes_file()) else {
            return Vec::new();
        };
        let Ok(t) = text.parse::<toml::Table>() else {
            return Vec::new();
        };
        t.get("pass")
            .and_then(|p| p.as_array())
            .into_iter()
            .flatten()
            .filter_map(|p| {
                Some((
                    p.get("label")?.as_str()?.to_string(),
                    p.get("hash")?.as_str()?.to_string(),
                    p.get("not_after")?.as_integer()? as u64,
                    p.get("issued")?.as_integer()? as u64,
                ))
            })
            .collect()
    }

    fn says_no_secret(&self, text: &str) {
        assert!(!text.contains("ddpass1_"), "a pass was shown: {text}");
        let mut hashes: Vec<String> = self.declared().into_iter().map(|d| d.1).collect();
        hashes.extend(
            ["a", "b"]
                .iter()
                .filter_map(|l| self.pass(l))
                .map(|p| pass_hash(&p)),
        );
        for h in hashes {
            for i in 0..=56 {
                assert!(!text.contains(&h[i..i + 8]), "a hash was shown: {text}");
            }
        }
        assert!(!text.contains("did:plc:"), "a DID was shown: {text}");
    }
}

/// The reviewed rehearsal profile.
fn rehearsal_profile() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/rehearsal.toml")
}

/// RFD 0022 S6, S7.2: `world-issue` writes each pass into its own file and
/// only its hash, `issued` time and `not_after`, `issued` and the hours
/// after it, into the pass file, and plain `serve` with K7 and the door on
/// opens a session for it.
#[test]
fn world_issue_writes_a_pass_that_plain_serve_opens_a_session_for() {
    let Some(second) = common::second_device("pp-world") else {
        return;
    };
    let w = World::new("pp-world", Some(second));
    let before = now();
    ok(&w.issue("a", &[]));
    let out = w.issue("b", &["--hours", "1"]);
    ok(&out);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("restart"), "{said}");
    assert!(said.contains("Z18"), "{said}");
    // Rotation waits for no non-project session (Z18); a withdrawal does
    // not wait (the review of #63).
    assert!(
        said.contains("rotate only while no non-project session is open"),
        "{said}"
    );
    // The directories and files, and their modes (S6; U3).
    assert_eq!(mode_of(&w.pass_dir()), 0o700);
    assert_eq!(mode_of(&w.passes_file()), 0o600);
    let declared = w.declared();
    assert_eq!(declared.len(), 2);
    for (label, hours) in [("a", 24), ("b", 1)] {
        assert_eq!(mode_of(&w.pass_file(label)), 0o600);
        let p = w.pass(label).unwrap();
        assert!(is_pass(&p), "not in the porter's form");
        let (_, h, not_after, issued) = declared.iter().find(|d| d.0 == label).unwrap();
        assert_eq!(&pass_hash(&p), h);
        assert!(*issued >= before && *issued <= now());
        assert_eq!(*not_after, *issued + hours * 3600);
    }
    // Nothing but the pass file in the data directory: no ledger, no pass.
    let names: Vec<_> = fs::read_dir(w.data())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["project-passes.toml"]);
    let text = fs::read_to_string(w.passes_file()).unwrap();
    assert!(!text.contains("ddpass1_"));
    assert!(!text.contains("genesis"));

    // Plain `serve`: the passes are issued as declared, and `a` plays.
    let mut child = Server::spawn_with(&w.s, Some(&w.config()));
    let sock = w.data().join("mcp/mcp.sock");
    common::wait_for("the front door", || {
        if let Ok(Some(status)) = child.try_wait() {
            panic!("server exited with {status}:\n{}", w.s.server_log());
        }
        std::os::unix::net::UnixStream::connect(&sock).is_ok()
    });
    let server = Server { child };
    let mut c =
        common::Client::start_front_at(&w.data(), &w.pass_file("a"), &w.s.root.join("connect.err"));
    c.initialize();
    let (text, is_error) = c.call(
        "attach",
        serde_json::json!({"character": "characters/walker"}),
    );
    assert!(!is_error, "{text}");
    assert!(!c.look().is_empty());
    drop(c);
    server.signal("TERM");
    let mut server = server;
    assert!(server.wait_exit());
    let records = common::ledger_records(&w.data());
    for label in ["a", "b"] {
        let account = common::project_account(&w.data(), label);
        let (_, h, not_after, _) = declared.iter().find(|d| d.0 == label).unwrap();
        assert!(records.iter().any(|r| matches!(
            r,
            downdelving_store::ledger::Record::Pass { account: a, hash, expires, .. }
                if *a == account && hash == h && expires == not_after
        )));
    }
    w.says_no_secret(&w.s.server_log());
}

/// U4's rotation and ruling 10's withdrawal, on a served world: a new pass
/// takes the old one's place in its file and its hash in the pass file, the
/// other label's untouched; a withdrawal removes the declaration and keeps
/// the pass's file. The reviewed rehearsal profile is read as it is, and
/// its lifetime is the default (24 hours).
#[test]
fn world_issue_rotates_and_world_withdraw_removes_a_declaration() {
    let w = World::new("pp-world-rot", None);
    let profile = rehearsal_profile();
    let before = now();
    ok(&w.issue_with(&profile, &w.pass_dir(), "a", &[]));
    ok(&w.issue_with(&profile, &w.pass_dir(), "b", &[]));
    let (old_a, old_b, was) = (w.pass("a").unwrap(), w.pass("b").unwrap(), w.declared());
    assert!(
        was.iter()
            .all(|d| d.2 >= before + 86_400 && d.2 <= now() + 86_400)
    );
    ok(&w.issue_with(&profile, &w.pass_dir(), "a", &["--hours", "2"]));
    let new_a = w.pass("a").unwrap();
    assert_ne!(new_a, old_a);
    let now_declared = w.declared();
    assert_eq!(now_declared.len(), 2);
    let a = now_declared.iter().find(|d| d.0 == "a").unwrap();
    assert_eq!(a.1, pass_hash(&new_a));
    assert!(a.2 <= now() + 2 * 3600);
    assert_eq!(w.pass("b").unwrap(), old_b);
    assert_eq!(
        now_declared.iter().find(|d| d.0 == "b"),
        was.iter().find(|d| d.0 == "b")
    );
    // Withdrawn: the declaration goes, the pass's file stays.
    let out = w.withdraw("b");
    ok(&out);
    // Revoking a leaked pass does not wait (RFD 0025 Z18; RFD 0008 G4):
    // restart at once, with no word of waiting for sessions.
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("restart plain `serve` at once"), "{said}");
    assert!(said.contains("does not wait"), "{said}");
    assert!(!said.contains("only while"), "{said}");
    assert!(w.declared().iter().all(|d| d.0 != "b"));
    assert_eq!(w.pass("b").unwrap(), old_b);
    assert_eq!(mode_of(&w.passes_file()), 0o600);
    refused(&w.withdraw("b"), "no pass is declared");
    ok(&w.withdraw("a"));
    assert!(w.declared().is_empty());
    refused(&w.withdraw("a"), "no pass is declared");
    // Issued again, declared again.
    ok(&w.issue("a", &[]));
    assert_eq!(w.declared().len(), 1);
}

/// Each refusal names its cause and changes nothing under the world's root.
#[track_caller]
fn world_refused(w: &World, out: Output, why: &str, before: &BTreeMap<PathBuf, Vec<u8>>) {
    refused(&out, why);
    assert_eq!(&tree(&w.s.root), before, "{why}");
}

/// RFD 0023 U2, S6: a scratch instance's data directory is refused (its own
/// file, or a marked ledger), and so are unsafe places: the data directory
/// a link or missing, the pass directory inside it (by its path or through
/// a link), a link, or open to others.
#[test]
fn world_modes_refuse_a_scratch_instance_and_unsafe_places() {
    let w = World::new("pp-world-places", None);
    ok(&w.issue("a", &[]));
    let check = |why: &str, f: &dyn Fn() -> Output| {
        let before = tree(&w.s.root);
        world_refused(&w, f(), why, &before);
    };
    // A scratch instance's own file, in any form.
    fs::write(w.data().join("test-instance.toml"), b"").unwrap();
    check("test-instance.toml", &|| w.issue("a", &[]));
    check("test-instance.toml", &|| w.withdraw("a"));
    fs::remove_file(w.data().join("test-instance.toml")).unwrap();
    symlink(
        w.s.root.join("nowhere"),
        w.data().join("test-instance.toml"),
    )
    .unwrap();
    check("test-instance.toml", &|| w.issue("a", &[]));
    fs::remove_file(w.data().join("test-instance.toml")).unwrap();
    // A marked ledger: a genesis record, whole or torn.
    use downdelving_store::ledger::{Entry, GENESIS, Record, checksum};
    let records = vec![Record::Genesis {
        instance: "inst-abcdefghijklmnopqrstuvwxyz234567".into(),
        test_instance: "project-sessions".into(),
    }];
    let time = now();
    let entry = Entry {
        seq: 0,
        time,
        sum: checksum(GENESIS, 0, time, &records),
        records,
    };
    let line = format!("{}\n", serde_json::to_string(&entry).unwrap());
    fs::write(w.data().join("ledger"), &line).unwrap();
    check("marked", &|| w.issue("a", &[]));
    check("marked", &|| w.withdraw("a"));
    fs::write(w.data().join("ledger"), &line[..line.len() / 2]).unwrap();
    check("marked", &|| w.issue("a", &[]));
    fs::remove_file(w.data().join("ledger")).unwrap();
    // The data directory a link, or missing.
    let moved = w.s.root.join("data-moved");
    fs::rename(w.data(), &moved).unwrap();
    symlink(&moved, w.data()).unwrap();
    check("is a link", &|| w.issue("a", &[]));
    fs::remove_file(w.data()).unwrap();
    check("does not exist", &|| w.issue("a", &[]));
    fs::rename(&moved, w.data()).unwrap();
    // The pass directory inside the data directory: by its path, the data
    // directory itself, and through a link to it.
    let data = w.data();
    check("inside the data directory", &|| {
        w.issue_with(&w.config(), &data.join("pass"), "a", &[])
    });
    check("inside the data directory", &|| {
        w.issue_with(&w.config(), &data, "a", &[])
    });
    symlink(w.data(), w.s.root.join("alias")).unwrap();
    let alias = w.s.root.join("alias/pass");
    check("inside the data directory", &|| {
        w.issue_with(&w.config(), &alias, "a", &[])
    });
    // Through a link higher up: `<root>/up` is `<root>`.
    symlink(&w.s.root, w.s.root.join("up")).unwrap();
    let up = w.s.root.join("up/data/pass");
    check("inside the data directory", &|| {
        w.issue_with(&w.config(), &up, "a", &[])
    });
    // Letter case, where the file system folds it (macOS's default; the
    // review of #63): the same directory by another spelling is still
    // inside, whichever of the two paths is spelt differently. Compared by
    // identity, not by the paths' text.
    let folds = fs::metadata(w.s.root.join("DATA"))
        .is_ok_and(|m| m.ino() == fs::metadata(w.data()).unwrap().ino());
    if folds {
        for pass_dir in [
            w.s.root.join("DATA/pass"),
            w.s.root.join("DATA"),
            w.s.root.join("Data/a/b"),
            w.s.root.join("up/DATA/pass"),
        ] {
            check("inside the data directory", &|| {
                w.issue_with(&w.config(), &pass_dir, "a", &[])
            });
        }
        let upper = w.s.root.join("DATA");
        let inside = w.data().join("pass2");
        let before = tree(&w.s.root);
        let out = w.run(&[
            "world-issue",
            "--config",
            w.config().to_str().unwrap(),
            "--data",
            upper.to_str().unwrap(),
            "--pass-dir",
            inside.to_str().unwrap(),
            "--label",
            "a",
        ]);
        world_refused(&w, out, "inside the data directory", &before);
    } else {
        eprintln!(
            "this file system does not fold letter case; the case variants are not inside here"
        );
    }
    // The pass directory a link, even to a private directory outside.
    let pass_moved = w.s.root.join("pass-moved");
    fs::rename(w.pass_dir(), &pass_moved).unwrap();
    symlink(&pass_moved, w.pass_dir()).unwrap();
    check("is a link", &|| w.issue("a", &[]));
    fs::remove_file(w.pass_dir()).unwrap();
    fs::rename(&pass_moved, w.pass_dir()).unwrap();
    // Open to others.
    fs::set_permissions(w.pass_dir(), fs::Permissions::from_mode(0o755)).unwrap();
    check("open to group or others", &|| w.issue("a", &[]));
    fs::set_permissions(w.pass_dir(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(w.data(), fs::Permissions::from_mode(0o755)).unwrap();
    check("open to group or others", &|| w.issue("a", &[]));
    fs::set_permissions(w.data(), fs::Permissions::from_mode(0o700)).unwrap();
    // A link at the pass's own file.
    let target = w.s.root.join("elsewhere");
    fs::write(&target, b"keep").unwrap();
    fs::rename(w.pass_file("a"), w.s.root.join("real-a")).unwrap();
    symlink(&target, w.pass_file("a")).unwrap();
    check("a link there is refused", &|| w.issue("a", &[]));
    assert_eq!(fs::read(&target).unwrap(), b"keep");
    fs::remove_file(w.pass_file("a")).unwrap();
    fs::rename(w.s.root.join("real-a"), w.pass_file("a")).unwrap();
    // After all that, it still works.
    ok(&w.issue("a", &[]));
}

/// The configuration: K7's setting must be on and well formed (RFD 0025 K7,
/// Z17, Z18), never a scratch profile, never with the porter's interface
/// (Q4); `--hours` within its lifetime; the label among its labels.
#[test]
fn world_modes_read_k7_s_setting_and_refuse_anything_else() {
    let w = World::new("pp-world-config", None);
    let good = fs::read_to_string(w.config()).unwrap();
    let check = |why: &str, config: &str, label: &str, extra: &[&str]| {
        w.write_config(config);
        let before = tree(&w.s.root);
        world_refused(&w, w.issue(label, extra), why, &before);
    };
    let without_k7 = good.replace(K7_TABLE, "");
    check("K7", &without_k7, "a", &[]);
    check(
        "scratch-instance profile",
        &format!("{good}\n[test_instance]\nprofile = true\n"),
        "a",
        &[],
    );
    check(
        "interface",
        &good.replace("terms = \"1\"\n", "terms = \"1\"\ninterface = true\n"),
        "a",
        &[],
    );
    check(
        "`did`",
        &good.replace(
            "on = true\n",
            "on = true\ndid = \"did:plc:abcdefghijklmnopqrstuvwx\"\n",
        ),
        "a",
        &[],
    );
    // A key shaped as a pass: refused, never quoted.
    check(
        "not a setting",
        &good.replace(
            "on = true\n",
            "on = true\nddpass1_0000000000000000000000000000000000000000000000000007 = 1\n",
        ),
        "a",
        &[],
    );
    check("`on`", &good.replace("on = true", "on = false"), "a", &[]);
    check(
        "lifetime_hours",
        &good.replace("lifetime_hours = 24", "lifetime_hours = 169"),
        "a",
        &[],
    );
    check(
        "labels",
        &good.replace("[\"a\", \"b\"]", "[\"a\", \"b\", \"c\"]"),
        "a",
        &[],
    );
    check("does not parse", "not toml [", "a", &[]);
    check("not in", &good, "c", &[]);
    // `--hours` within the lifetime.
    let short = good.replace("lifetime_hours = 24", "lifetime_hours = 2");
    check("--hours", &short, "a", &["--hours", "3"]);
    check("--hours", &good, "a", &["--hours", "0"]);
    check("--hours", &good, "a", &["--hours", "25"]);
    w.write_config(&short);
    ok(&w.issue("a", &["--hours", "2"]));
    // The reviewed scratch profile is refused outright.
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/scratch-agent.toml");
    let before = tree(&w.s.root);
    world_refused(
        &w,
        w.issue_with(&scratch, &w.pass_dir(), "a", &[]),
        "scratch-instance profile",
        &before,
    );
}

/// RFD 0036 BD8's switch, `[boards] on = true`, is a table the server
/// knows, so the world modes read a configuration that has it, as BD10's
/// deployment file will (rehearsal #117, W1); a table the server does not
/// know is still refused.
#[test]
fn world_modes_read_a_configuration_with_the_boards_on() {
    let w = World::new("pp-world-boards", None);
    let good = fs::read_to_string(w.config()).unwrap();
    w.write_config(&format!("{good}\n[boards]\non = true\n"));
    ok(&w.issue("a", &[]));
    ok(&w.issue("b", &[]));
    ok(&w.withdraw("b"));
    assert_eq!(w.declared().len(), 1);
    w.write_config(&format!("{good}\n[boardz]\non = true\n"));
    let before = tree(&w.s.root);
    world_refused(&w, w.issue("a", &[]), "not a setting", &before);
}

/// The pass file is refused where the server would refuse it, so that a
/// rewrite never drops a key or carries a bad one: open to others, a link,
/// another hard link, a `did` key, a key shaped as a pass (never quoted), a
/// label K7 does not name, two passes for one label, a hash out of form,
/// and text that is not TOML (never quoted).
#[test]
fn world_modes_refuse_a_pass_file_the_server_would_refuse() {
    let w = World::new("pp-world-file", None);
    ok(&w.issue("a", &[]));
    let good = fs::read_to_string(w.passes_file()).unwrap();
    let rewrite = |text: &str, mode: u32| {
        let _ = fs::remove_file(w.passes_file());
        fs::write(w.passes_file(), text).unwrap();
        fs::set_permissions(w.passes_file(), fs::Permissions::from_mode(mode)).unwrap();
    };
    let check = |why: &str| {
        let before = tree(&w.s.root);
        world_refused(&w, w.issue("b", &[]), why, &before);
        world_refused(&w, w.withdraw("a"), why, &before);
    };
    rewrite(&good, 0o640);
    check("mode 0600");
    rewrite(&good, 0o600);
    let saved = w.s.root.join("saved");
    fs::rename(w.passes_file(), &saved).unwrap();
    symlink(&saved, w.passes_file()).unwrap();
    check("a link there is refused");
    fs::remove_file(w.passes_file()).unwrap();
    fs::rename(&saved, w.passes_file()).unwrap();
    fs::hard_link(w.passes_file(), w.s.root.join("hard")).unwrap();
    check("hard link");
    fs::remove_file(w.s.root.join("hard")).unwrap();
    rewrite(
        &format!("did = \"did:plc:abcdefghijklmnopqrstuvwx\"\n{good}"),
        0o600,
    );
    check("`did`");
    rewrite(
        &good.replace(
            "not_after",
            "did = \"did:plc:abcdefghijklmnopqrstuvwx\"\nnot_after",
        ),
        0o600,
    );
    check("`did`");
    let key = "ddpass1_0000000000000000000000000000000000000000000000000007";
    rewrite(
        &good.replace("not_after", &format!("{key} = 1\nnot_after")),
        0o600,
    );
    check("not a setting");
    let err = String::from_utf8_lossy(&w.issue("b", &[]).stderr).to_string();
    assert!(!err.contains("0000000007"), "{err}");
    // A label K7 does not name and no project account in the ledger has.
    rewrite(&good.replace("label = \"a\"", "label = \"c\""), 0o600);
    check("not in");
    rewrite(&format!("{good}{good}"), 0o600);
    check("at most one pass");
    rewrite(&good.replace("hash = \"", "hash = \"X"), 0o600);
    check("hash");
    // No `issued` time: the server's fixed message, and one out of form
    // (the controller's ruling superseding the skew rulings).
    let issued_line = good
        .lines()
        .find(|l| l.starts_with("issued = "))
        .expect("world-issue writes an issued time")
        .to_string();
    rewrite(&good.replace(&format!("{issued_line}\n"), ""), 0o600);
    check("has no `issued` time");
    // The script refuses this file as the server does, so the way out is by
    // hand (issue #67).
    check("remove this pass's `[[pass]]` table from the pass file by hand");
    rewrite(&good.replace(&issued_line, "issued = -1"), 0o600);
    check("`issued` is not");
    rewrite(&format!("{}\nnot toml [", good.trim_end()), 0o600);
    check("does not parse");
    rewrite(&good, 0o600);
    ok(&w.issue("b", &[]));

    // A label removed from K7's, whose project account the ledger holds, is
    // set aside, as the server sets it aside (RFD 0025 Z17; the S7.3
    // rulings), and a rewrite drops it. The ledger line is made up, with a
    // made-up account id; the script reads only its records.
    let ledger = w.data().join("ledger");
    fs::write(
        &ledger,
        r#"{"seq":0,"time":1,"records":[{"kind":"account","account":"acct-abcdefghijklmnopqrstuvwxyz234567","label":"c","anchor":"local","for":"project-sessions","terms":"1"}],"sum":"0"}
"#,
    )
    .unwrap();
    fs::set_permissions(&ledger, fs::Permissions::from_mode(0o600)).unwrap();
    rewrite(&good.replace("label = \"a\"", "label = \"c\""), 0o600);
    // Withdrawing it says so, not "no pass is declared" (issue #126), and
    // the rewrite drops it.
    let out = w.withdraw("c");
    ok(&out);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        said.contains("c is no longer in `project_accounts.labels`"),
        "{said}"
    );
    assert!(said.contains("revokes it at the next start"), "{said}");
    assert!(w.declared().iter().all(|d| d.0 != "c"));
    refused(&w.withdraw("c"), "no pass is declared");
    rewrite(&good.replace("label = \"a\"", "label = \"c\""), 0o600);
    ok(&w.issue("b", &[]));
    let labels: Vec<String> = w.declared().into_iter().map(|d| d.0).collect();
    assert_eq!(labels, ["b"]);
}

/// No pass, hash or DID is taken as an argument, nor an abbreviation, and no
/// value given by mistake is echoed (J3).
#[test]
fn world_modes_take_no_pass_hash_or_did() {
    let w = World::new("pp-world-args", None);
    for extra in [
        &["--did", "did:plc:abcdefghijklmnopqrstuvwx"][..],
        &["--pass", "ddpass1_aaaa"],
        &["--hash", "0123456789abcdef"],
        &["--pas", "ddpass1_aaaa"],
        &["--instance", "ddpass1_aaaa"],
    ] {
        let before = tree(&w.s.root);
        let out = w.issue("a", extra);
        assert_eq!(out.status.code(), Some(2));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains(extra[1]), "{err}");
        assert_eq!(tree(&w.s.root), before);
    }
    for out in [
        w.issue("ddpass1_secretsecret", &[]),
        w.withdraw("ddpass1_secretsecret"),
    ] {
        refused(&out, "the label is not");
        assert!(!String::from_utf8_lossy(&out.stderr).contains("secretsecret"));
    }
    // A leftover temporary link is never followed.
    let target = w.s.root.join("elsewhere");
    fs::write(&target, b"keep").unwrap();
    DirBuilder::new().mode(0o700).create(w.pass_dir()).unwrap();
    for (dir, name) in [
        (w.pass_dir(), ".a.pass.tmp"),
        (w.data(), ".project-passes.toml.tmp"),
    ] {
        symlink(&target, dir.join(name)).unwrap();
    }
    ok(&w.issue("a", &[]));
    assert_eq!(fs::read(&target).unwrap(), b"keep");
    assert!(is_pass(&w.pass("a").unwrap()));
}
