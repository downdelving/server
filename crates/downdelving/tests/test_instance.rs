//! `serve --test-instance` and plain `serve` on scratch test instances
//! (RFD 0023 U1 to U4, U8's tests; J1, J3, J5), through the real binary.
//!
//! Every refusal is checked to leave the data directory and both ledger
//! copies byte for byte as they were, to name its cause, and to hold no
//! hash. The tests need a directory on a second device for the ledger's
//! second copy (`common::second_device`), and are skipped where there is
//! none (but not in CI). No DID appears: a test instance never holds one,
//! and the one test that hand-appends a binding uses a fake DID from the
//! tree's set (0019 M17) to show it is refused.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{SystemTime, UNIX_EPOCH};

use common::{Scratch, Second, Server, wait_exit, wait_for};
use downdelving_store::ledger::{Entry, Record, checksum};
use downdelving_store::passes::pass_hash;
use serde_json::Value;

/// What plain `serve`'s refusal of a test instance's data says.
const PLAIN_REFUSES: &str = "plain `serve` never serves a test instance";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A made-up pass; only its hash is ever written.
fn pass(n: u32) -> String {
    format!("ddpass1_{n:052}")
}

fn hash(n: u32) -> String {
    pass_hash(&pass(n))
}

/// A profile-like configuration: the ledger, whose `second` is the root
/// under which each instance's second copy gets a directory of its own,
/// and the terms version, and whatever `extra` adds.
fn config(s: &Scratch, second: &Second, terms: &str, extra: &str) -> PathBuf {
    let path = s.root.join("config.toml");
    fs::write(
        &path,
        format!(
            "[ledger]\nsecond = \"{}\"\n[porter]\nterms = \"{terms}\"\n{extra}",
            second.0.display()
        ),
    )
    .unwrap();
    path
}

/// A milestone server's configuration: its ledger's second copy is a file
/// in `second`.
fn plain_config(s: &Scratch, second: &Second) -> PathBuf {
    let path = s.root.join("plain.toml");
    fs::write(
        &path,
        format!(
            "[ledger]\nsecond = \"{}\"\n",
            second.0.join("plain-ledger").display()
        ),
    )
    .unwrap();
    path
}

/// The instance `g`'s second copy, in its own directory under the root.
fn second_copy(second: &Second, g: &str) -> PathBuf {
    second.0.join(g).join("ledger")
}

/// Writes the instance's own file, mode 0600, as the pass script will.
fn own_file(s: &Scratch, accounts: &[&str], passes: &[(&str, u32, &str, u64)]) {
    let mut text = format!(
        "[test_instance]\naccounts = [{}]\n",
        accounts
            .iter()
            .map(|a| format!("\"{a}\""))
            .collect::<Vec<_>>()
            .join(", ")
    );
    for (label, n, genesis, not_after) in passes {
        text.push_str(&format!(
            "[[test_instance.pass]]\nlabel = \"{label}\"\nhash = \"{}\"\ngenesis = \"{genesis}\"\nnot_after = {not_after}\n",
            hash(*n)
        ));
    }
    let path = s.data().join("test-instance.toml");
    let _ = fs::remove_file(&path);
    fs::write(&path, text).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn spawn(s: &Scratch, config: Option<&Path>, test_instance: bool) -> Child {
    let extra: &[&str] = if test_instance {
        &["--test-instance"]
    } else {
        &[]
    };
    Server::spawn_args(s, config, extra)
}

/// Starts `serve`, waits for the milestone's door, stops it with SIGTERM,
/// and returns this start's log.
fn start_and_stop(s: &Scratch, config: &Path, test_instance: bool) -> String {
    let before = s.server_log().len();
    let mut server = Server {
        child: spawn(s, Some(config), test_instance),
    };
    let socket = s.socket();
    wait_for("the server's door", || {
        if let Ok(Some(status)) = server.child.try_wait() {
            panic!("server exited with {status}:\n{}", s.server_log());
        }
        UnixStream::connect(&socket).is_ok()
    });
    server.signal("TERM");
    assert!(server.wait_exit(), "{}", s.server_log());
    s.server_log()[before..].to_string()
}

/// Every file under `dir`, by path relative to it, with its bytes (a
/// link's target, for a link). Sockets are left out.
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

/// Both trees: the data directory and the second copy's directory.
fn both(s: &Scratch, second: &Second) -> [BTreeMap<PathBuf, Vec<u8>>; 2] {
    [tree(&s.data()), tree(&second.0)]
}

/// `serve` exits non-zero with nothing listening, says `why`, holds no
/// hash, and changes nothing in either tree. Returns this start's log.
fn refused(
    s: &Scratch,
    second: &Second,
    config: Option<&Path>,
    test_instance: bool,
    why: &str,
) -> String {
    let before = both(s, second);
    let data_existed = s.data().exists();
    let at = s.server_log().len();
    let mut child = spawn(s, config, test_instance);
    assert!(!wait_exit(&mut child), "serve should have refused to start");
    let log = s.server_log()[at..].to_string();
    assert!(log.contains(why), "{log}");
    assert!(log.contains("stays shut"), "{log}");
    assert!(!s.socket().exists(), "the door is listening");
    assert!(
        !s.data().join("mcp/mcp.sock").exists(),
        "the front door is listening"
    );
    assert!(
        !s.data().join("porter/porter.sock").exists(),
        "the interface is listening"
    );
    no_hash(&log);
    assert_eq!(
        s.data().exists(),
        data_existed,
        "the data directory was made"
    );
    assert_eq!(both(s, second), before, "{log}");
    log
}

fn no_hash(text: &str) {
    for n in 0..10 {
        let h = hash(n);
        assert!(!text.contains(&pass(n)), "{text}");
        for i in 0..=56 {
            assert!(!text.contains(&h[i..i + 8]), "{text}");
        }
    }
}

/// The data directory's ledger, parsed.
fn entries(s: &Scratch) -> Vec<Value> {
    fs::read_to_string(s.data().join("ledger"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The instance identifier in the ledger's genesis.
fn genesis(s: &Scratch) -> String {
    entries(s)[0]["records"][0]["instance"]
        .as_str()
        .unwrap()
        .to_string()
}

/// A new instance, made by a first start and stopped; its genesis.
fn new_instance(s: &Scratch, config: &Path) -> String {
    let log = start_and_stop(s, config, true);
    assert!(log.contains("a new scratch test instance, inst-"), "{log}");
    genesis(s)
}

#[test]
fn a_new_instance_is_marked_and_then_reopened() {
    let second = second_device_or_skip!("ti-new");
    let s = Scratch::without_data("ti-new");
    let config = config(&s, &second, "1", "");
    let g = new_instance(&s, &config);
    // The genesis alone in entry 0, in both copies; the store marked.
    let e = entries(&s);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0]["records"][0]["kind"], "genesis");
    assert_eq!(e[0]["records"][0]["test_instance"], "project-sessions");
    assert_eq!(
        fs::read(s.data().join("ledger")).unwrap(),
        fs::read(second_copy(&second, &g)).unwrap()
    );
    // Its second copy alone, in a private directory of its own.
    let own = second.0.join(&g);
    assert_eq!(
        fs::metadata(&own).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(fs::read_dir(&second.0).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&own).unwrap().count(), 1);
    // Reopened, with no accounts yet.
    let log = start_and_stop(&s, &config, true);
    assert!(log.contains(&format!("scratch test instance {g}")), "{log}");
    assert!(log.contains("project accounts: none yet"), "{log}");
    // Accounts declared: created at the next start, and named by label and
    // identifier, never with a hash.
    own_file(&s, &["a", "b"], &[]);
    let log = start_and_stop(&s, &config, true);
    let e = entries(&s);
    assert_eq!(e.len(), 2);
    let created: Vec<&Value> = e[1]["records"].as_array().unwrap().iter().collect();
    assert_eq!(created.len(), 2);
    for (record, label) in created.iter().zip(["a", "b"]) {
        assert_eq!(record["kind"], "account");
        assert_eq!(record["label"], label);
        assert_eq!(record["anchor"], "local");
        assert_eq!(record["for"], "project-sessions");
        assert_eq!(record["terms"], "1");
        let id = record["account"].as_str().unwrap();
        assert!(log.contains(&format!("{label} {id}")), "{log}");
    }
    // Restarted, nothing more is written.
    start_and_stop(&s, &config, true);
    assert_eq!(entries(&s).len(), 2);
}

#[test]
fn an_existing_unmarked_directory_is_refused_and_unchanged() {
    let second = second_device_or_skip!("ti-unmarked");
    let s = Scratch::new("ti-unmarked");
    let config = config(&s, &second, "1", "");
    // An empty directory.
    refused(
        &s,
        &second,
        Some(&config),
        true,
        "carries no test instance's mark",
    );
    // A milestone-style directory: `use.log`, `live.sqlite`, an ordinary
    // ledger.
    let mut server = Server::start_with(&s, &plain_config(&s, &second));
    server.signal("TERM");
    assert!(server.wait_exit());
    assert!(s.data().join("use.log").exists() && s.data().join("live.sqlite").exists());
    refused(&s, &second, Some(&config), true, "never becomes one");
    // With accounts declared, the refusal says so.
    own_file(&s, &["a"], &[]);
    refused(
        &s,
        &second,
        Some(&config),
        true,
        "project accounts are declared",
    );
}

#[test]
fn plain_serve_refuses_a_test_instance_by_its_ledger_or_its_store() {
    let second = second_device_or_skip!("ti-plain");
    let s = Scratch::without_data("ti-plain");
    let with_ledger = config(&s, &second, "1", "");
    new_instance(&s, &with_ledger);
    // With `[ledger]`, and without it.
    refused(&s, &second, Some(&with_ledger), false, PLAIN_REFUSES);
    refused(&s, &second, None, false, PLAIN_REFUSES);
    // With no ledger in the data directory, the store's mark alone.
    fs::remove_file(s.data().join("ledger")).unwrap();
    let log = refused(&s, &second, None, false, PLAIN_REFUSES);
    assert!(log.contains("its store is marked"), "{log}");
}

#[test]
fn plain_serve_refuses_declared_accounts() {
    let second = second_device_or_skip!("ti-plain-own");
    let s = Scratch::new("ti-plain-own");
    own_file(&s, &["a"], &[]);
    refused(&s, &second, None, false, "project accounts are declared");
    let config = config(&s, &second, "1", "");
    refused(
        &s,
        &second,
        Some(&config),
        false,
        "project accounts are declared",
    );
}

#[test]
fn declared_accounts_without_the_ledger_are_refused_by_name() {
    let second = second_device_or_skip!("ti-noledger");
    let s = Scratch::new("ti-noledger");
    own_file(&s, &["a"], &[]);
    let path = s.root.join("config.toml");
    fs::write(&path, "[porter]\nterms = \"1\"\n").unwrap();
    refused(&s, &second, Some(&path), true, "no ledger is configured");
    refused(&s, &second, None, true, "no ledger is configured");
    fs::remove_file(s.data().join("test-instance.toml")).unwrap();
    refused(&s, &second, None, true, "needs the ledger");
}

#[test]
fn a_store_from_another_ledger_is_refused() {
    let second = second_device_or_skip!("ti-foreign");
    let other_second = second_device_or_skip!("ti-foreign-2");
    let s = Scratch::without_data("ti-foreign");
    let other = Scratch::without_data("ti-foreign-2");
    let config_s = config(&s, &second, "1", "");
    let config_o = config(&other, &other_second, "1", "");
    new_instance(&s, &config_s);
    new_instance(&other, &config_o);
    let own = fs::read(s.data().join("live.sqlite")).unwrap();
    // Another instance's store.
    fs::copy(
        other.data().join("live.sqlite"),
        s.data().join("live.sqlite"),
    )
    .unwrap();
    refused(
        &s,
        &second,
        Some(&config_s),
        true,
        "another test instance's",
    );
    // An unmarked store: a plain server's, as a copy from before the mark
    // (a migration's `live.sqlite.v3` copied back) would be.
    let plain = Scratch::new("ti-foreign-plain");
    let mut server = Server::start(&plain);
    server.signal("TERM");
    assert!(server.wait_exit());
    fs::copy(
        plain.data().join("live.sqlite"),
        s.data().join("live.sqlite"),
    )
    .unwrap();
    refused(
        &s,
        &second,
        Some(&config_s),
        true,
        "carries no test instance's mark",
    );
    // Its own store back, it reopens.
    fs::write(s.data().join("live.sqlite"), own).unwrap();
    start_and_stop(&s, &config_s, true);
}

#[test]
fn the_second_copies_root_must_be_a_directory_on_another_device() {
    let second = second_device_or_skip!("ti-root");
    let s = Scratch::without_data("ti-root");
    // A file where the root should be, as a milestone's `second` would
    // name, and a link to a directory.
    let file = Second(second.0.join("a-file"));
    fs::write(&file.0, b"").unwrap();
    let config_f = config(&s, &file, "1", "");
    refused(
        &s,
        &second,
        Some(&config_f),
        true,
        "must name an existing directory",
    );
    let link = Second(second.0.join("a-link"));
    fs::create_dir(second.0.join("real")).unwrap();
    symlink(second.0.join("real"), &link.0).unwrap();
    let log = refused(
        &s,
        &second,
        Some(&config(&s, &link, "1", "")),
        true,
        "must name",
    );
    assert!(log.contains("nothing was created"), "{log}");
    std::mem::forget(file);
    std::mem::forget(link);
    // On the data directory's device.
    let here = Second(s.root.join("same-device"));
    fs::create_dir(&here.0).unwrap();
    refused(&s, &second, Some(&config(&s, &here, "1", "")), true, "P32");
}

#[test]
fn a_new_instance_refused_by_its_second_copy_leaves_nothing() {
    // The review of #48's first step: the root is not writable. The start
    // is refused, and no data directory is left to be taken for an
    // instance later.
    let second = second_device_or_skip!("ti-unwritable");
    let s = Scratch::without_data("ti-unwritable");
    let config_s = config(&s, &second, "1", "");
    fs::set_permissions(&second.0, fs::Permissions::from_mode(0o500)).unwrap();
    let log = refused(&s, &second, Some(&config_s), true, "nothing was created");
    fs::set_permissions(&second.0, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!s.data().exists(), "{log}");
    // And a new path inside what looks like a data directory (its parent
    // holds a store): refused, nothing made.
    let inside = Scratch::without_data("ti-inside");
    fs::write(inside.root.join("live.sqlite"), b"").unwrap();
    let config_x = config(&inside, &second, "1", "");
    refused(
        &inside,
        &second,
        Some(&config_x),
        true,
        "inside what looks like a data directory",
    );
    assert_eq!(fs::read_dir(&second.0).unwrap().count(), 0);
}

#[test]
fn a_directory_never_marked_never_takes_another_instance_s_genesis() {
    // The review of #48's blocking finding: an existing directory with an
    // empty ledger and no store, beside second copies holding another
    // instance's genesis, is refused, and neither is changed. Its second
    // copy is found by its own genesis, which it does not have, so another
    // instance's cannot supply one.
    let second = second_device_or_skip!("ti-takeover");
    let a = Scratch::without_data("ti-takeover-a");
    let config_a = config(&a, &second, "1", "");
    let g = new_instance(&a, &config_a);
    let y = Scratch::new("ti-takeover-y");
    fs::write(y.data().join("ledger"), b"").unwrap();
    let config_y = config(&y, &second, "1", "");
    let log = refused(&y, &second, Some(&config_y), true, "never becomes one");
    assert!(!log.contains(&g), "{log}");
    // With A's own file copied in, it says so, and still takes nothing.
    fs::copy(a.data().join("live.sqlite"), a.root.join("keep")).unwrap();
    own_file(&y, &["a"], &[("a", 1, &g, now() + 3_600)]);
    refused(
        &y,
        &second,
        Some(&config_y),
        true,
        "carries no test instance's mark",
    );
    // A's own data directory, its ledger emptied by a partial delete: its
    // second copy may repair it, never supply its genesis.
    fs::write(a.data().join("ledger"), b"").unwrap();
    refused(&a, &second, Some(&config_a), true, "never becomes one");
    // A's directory with a milestone ledger's first line: still refused.
    assert_eq!(
        fs::read_to_string(second_copy(&second, &g))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn the_interface_an_allowlist_and_a_binding_are_refused() {
    let second = second_device_or_skip!("ti-j5");
    let s = Scratch::without_data("ti-j5");
    let config = config(&s, &second, "1", "");
    let with_interface = s.root.join("interface.toml");
    fs::write(
        &with_interface,
        format!(
            "[ledger]\nsecond = \"{}\"\n[porter]\ninterface = true\nterms = \"1\"\n",
            second.0.display()
        ),
    )
    .unwrap();
    // On a new path: nothing is made.
    refused(&s, &second, Some(&with_interface), true, "interface is on");
    let g = new_instance(&s, &config);
    refused(&s, &second, Some(&with_interface), true, "interface is on");
    // An allowlist, as a directory, a link, or a link to nothing.
    let allowlist = s.data().join("allowlist");
    fs::create_dir(&allowlist).unwrap();
    refused(&s, &second, Some(&config), true, "never has an allowlist");
    fs::remove_dir(&allowlist).unwrap();
    symlink(s.root.join("nowhere"), &allowlist).unwrap();
    refused(&s, &second, Some(&config), true, "never has an allowlist");
    fs::remove_file(&allowlist).unwrap();
    // A binding hand-appended to both copies, with a correct checksum.
    let last = entries(&s).last().unwrap().clone();
    let records = vec![Record::Binding {
        account: "acct-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        did: "did:plc:qqqqqqqqqqqqqqqqqqqqqqqq".into(),
    }];
    let seq = last["seq"].as_u64().unwrap() + 1;
    let time = now();
    let entry = Entry {
        seq,
        time,
        sum: checksum(last["sum"].as_str().unwrap(), seq, time, &records),
        records,
    };
    let line = format!("{}\n", serde_json::to_string(&entry).unwrap());
    for copy in [s.data().join("ledger"), second_copy(&second, &g)] {
        let mut text = fs::read(&copy).unwrap();
        text.extend_from_slice(line.as_bytes());
        fs::write(&copy, text).unwrap();
    }
    let log = refused(&s, &second, Some(&config), true, "DID binding");
    assert!(!log.contains("did:plc:"), "{log}");
}

#[test]
fn a_copied_instance_file_is_refused() {
    // A pass declared for another instance's genesis: its own file copied
    // into another instance (U4). (A new path cannot hold one: the file
    // lives in the data directory, which a new path does not have.)
    let second = second_device_or_skip!("ti-copied");
    let s = Scratch::without_data("ti-copied");
    let config = config(&s, &second, "1", "");
    new_instance(&s, &config);
    own_file(
        &s,
        &["a"],
        &[(
            "a",
            1,
            "inst-zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            now() + 3_600,
        )],
    );
    refused(
        &s,
        &second,
        Some(&config),
        true,
        "another instance's genesis",
    );
}

#[test]
fn a_changed_terms_version_is_refused() {
    let second = second_device_or_skip!("ti-terms");
    let s = Scratch::without_data("ti-terms");
    let one = config(&s, &second, "1", "");
    new_instance(&s, &one);
    own_file(&s, &["a"], &[]);
    start_and_stop(&s, &one, true);
    let two = config(&s, &second, "2", "");
    refused(
        &s,
        &second,
        Some(&two),
        true,
        "a new terms version takes a new instance",
    );
    // And with no terms version at all.
    let none = s.root.join("none.toml");
    fs::write(
        &none,
        format!("[ledger]\nsecond = \"{}\"\n", second.0.display()),
    )
    .unwrap();
    refused(&s, &second, Some(&none), true, "names no terms version");
}

#[test]
fn the_expiry_cap_is_by_the_server_s_clock() {
    let second = second_device_or_skip!("ti-cap");
    let s = Scratch::without_data("ti-cap");
    let config = config(&s, &second, "1", "");
    let g = new_instance(&s, &config);
    own_file(&s, &["a", "b"], &[]);
    start_and_stop(&s, &config, true);
    // More than a day ahead of the server's clock: refused, with no skew
    // on a test instance (RFD 0023 U3 step 2; the controller's ruling after
    // #60 merged). Half the skew past the day is enough.
    own_file(&s, &["a", "b"], &[("a", 1, &g, now() + 24 * 3_600 + 150)]);
    refused(&s, &second, Some(&config), true, "more than 24 hours");
    // An hour ahead: issued, expiring then.
    let not_after = now() + 3_600;
    own_file(&s, &["a", "b"], &[("a", 1, &g, not_after)]);
    let log = start_and_stop(&s, &config, true);
    let e = entries(&s);
    let issued = &e.last().unwrap()["records"][0];
    assert_eq!(issued["kind"], "pass");
    assert_eq!(issued["hash"], hash(1).as_str());
    assert_eq!(issued["expires"], not_after);
    assert_eq!(issued["terms"], "1");
    let a = e[1]["records"][0]["account"].as_str().unwrap();
    assert!(
        log.contains(&format!("passes issued at this start: {a}")),
        "{log}"
    );
    // Lowered after issue: refused, naming the way to end it sooner.
    own_file(&s, &["a", "b"], &[("a", 1, &g, not_after - 60)]);
    refused(
        &s,
        &second,
        Some(&config),
        true,
        "rotate it or remove the declaration",
    );
    // Removed: revoked at the next start (ruling 10).
    own_file(&s, &["a", "b"], &[]);
    let log = start_and_stop(&s, &config, true);
    assert!(log.contains("revoked: 1"), "{log}");
    assert_eq!(
        entries(&s).last().unwrap()["records"][0]["kind"],
        "revocation"
    );
    // Revoked, it keeps the start shut until it is rotated or removed.
    own_file(&s, &["a", "b"], &[("a", 1, &g, not_after)]);
    refused(&s, &second, Some(&config), true, "is revoked");
}

#[test]
fn a_first_start_stopped_before_its_store_is_finished_and_no_other() {
    // A first start that wrote the genesis and stopped before the store
    // (SIGTERM between the two, say): the ledger is the genesis alone and
    // there is no store. `--test-instance` finishes it, and the store is
    // marked with that genesis.
    let second = second_device_or_skip!("ti-half");
    let s = Scratch::without_data("ti-half");
    let config = config(&s, &second, "1", "");
    let g = new_instance(&s, &config);
    for f in ["live.sqlite", "use.log"] {
        fs::remove_file(s.data().join(f)).unwrap();
    }
    let log = start_and_stop(&s, &config, true);
    assert!(log.contains(&format!("scratch test instance {g}")), "{log}");
    fs::remove_file(s.data().join("ledger")).unwrap();
    let log = refused(&s, &second, None, false, PLAIN_REFUSES);
    assert!(log.contains("its store is marked"), "{log}");
    // With accounts in the ledger, a missing store is not a stopped first
    // start, and is refused.
    let s = Scratch::without_data("ti-half-2");
    let second = second_device_or_skip!("ti-half-2");
    let config = config_on(&s, &second);
    new_instance(&s, &config);
    own_file(&s, &["a"], &[]);
    start_and_stop(&s, &config, true);
    fs::remove_file(s.data().join("live.sqlite")).unwrap();
    refused(&s, &second, Some(&config), true, "the store is missing");
}

fn config_on(s: &Scratch, second: &Second) -> PathBuf {
    config(s, second, "1", "")
}

#[test]
fn a_store_missing_start_that_fails_leaves_the_instance_reopenable() {
    // The review of #48: with the store missing and accounts declared, the
    // store is made before any account, so a failure making it leaves the
    // ledger at its genesis, and the next start finishes the instance.
    let second = second_device_or_skip!("ti-half-3");
    let s = Scratch::without_data("ti-half-3");
    let config = config(&s, &second, "1", "");
    let g = new_instance(&s, &config);
    for f in ["live.sqlite", "use.log"] {
        fs::remove_file(s.data().join(f)).unwrap();
    }
    own_file(&s, &["a"], &[]);
    let blocker = s.data().join("live.sqlite-wal");
    fs::create_dir(&blocker).unwrap();
    let at = s.server_log().len();
    let mut child = spawn(&s, Some(&config), true);
    assert!(!wait_exit(&mut child));
    let log = s.server_log()[at..].to_string();
    assert!(log.contains("the ledger is as it was"), "{log}");
    assert_eq!(entries(&s).len(), 1);
    fs::remove_dir(&blocker).unwrap();
    let _ = fs::remove_file(s.data().join("live.sqlite"));
    let log = start_and_stop(&s, &config, true);
    assert!(log.contains(&format!("scratch test instance {g}")), "{log}");
    assert_eq!(entries(&s).len(), 2);
}

#[test]
fn an_undeclared_account_is_named() {
    let second = second_device_or_skip!("ti-undeclared");
    let s = Scratch::without_data("ti-undeclared");
    let config = config(&s, &second, "1", "");
    new_instance(&s, &config);
    own_file(&s, &["a"], &[]);
    start_and_stop(&s, &config, true);
    own_file(&s, &["c"], &[]);
    let log = start_and_stop(&s, &config, true);
    let e = entries(&s);
    let a = e[1]["records"][0]["account"].as_str().unwrap();
    assert!(
        log.contains(&format!("not declared, so holding no pass: a {a}")),
        "{log}"
    );
}

#[test]
fn a_torn_genesis_is_refused_and_never_cut() {
    let second = second_device_or_skip!("ti-torn");
    let s = Scratch::without_data("ti-torn");
    let config = config(&s, &second, "1", "");
    let g = new_instance(&s, &config);
    for copy in [s.data().join("ledger"), second_copy(&second, &g)] {
        let text = fs::read(&copy).unwrap();
        fs::write(&copy, &text[..text.len() - 40]).unwrap();
    }
    refused(&s, &second, Some(&config), true, "torn genesis");
    refused(&s, &second, Some(&config), false, PLAIN_REFUSES);
    refused(&s, &second, None, false, PLAIN_REFUSES);
}

#[test]
fn no_hash_reaches_a_log_or_any_other_file() {
    // J3: only the ledger and the instance's own file hold a hash; stderr,
    // the use log and every other file under the data directory hold none.
    let second = second_device_or_skip!("ti-j3");
    let s = Scratch::without_data("ti-j3");
    let config = config(&s, &second, "1", "");
    let g = new_instance(&s, &config);
    own_file(
        &s,
        &["a", "b"],
        &[("a", 1, &g, now() + 3_600), ("b", 2, &g, now() + 7_200)],
    );
    start_and_stop(&s, &config, true);
    own_file(&s, &["a", "b"], &[("a", 3, &g, now() + 3_600)]);
    start_and_stop(&s, &config, true);
    no_hash(&s.server_log());
    for (path, bytes) in tree(&s.data()) {
        if path == Path::new("ledger") || path == Path::new("test-instance.toml") {
            continue;
        }
        no_hash(&String::from_utf8_lossy(&bytes));
    }
}

#[test]
fn the_instance_s_own_second_directory_must_be_a_real_directory() {
    // The re-review of #48's first point: `<root>/<id>` replaced by a link
    // to a directory holding an empty ledger is refused at reopen, and the
    // foreign file is not caught up; so are a file there, a directory open
    // to others, and none at all. Each leaves both trees as they were.
    let second = second_device_or_skip!("ti-own-link");
    let s = Scratch::without_data("ti-own-link");
    let config = config(&s, &second, "1", "");
    let g = new_instance(&s, &config);
    let own = second.0.join(&g);
    let kept = second.0.join("kept");
    fs::rename(&own, &kept).unwrap();
    let foreign = second.0.join("foreign");
    fs::create_dir(&foreign).unwrap();
    fs::set_permissions(&foreign, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(foreign.join("ledger"), b"").unwrap();
    symlink(&foreign, &own).unwrap();
    let log = refused(&s, &second, Some(&config), true, "is a link");
    assert!(log.contains("must be a real directory"), "{log}");
    assert_eq!(fs::read(foreign.join("ledger")).unwrap(), b"");
    fs::remove_file(&own).unwrap();
    refused(&s, &second, Some(&config), true, "is missing");
    fs::write(&own, b"").unwrap();
    refused(&s, &second, Some(&config), true, "is not a directory");
    fs::remove_file(&own).unwrap();
    fs::rename(&kept, &own).unwrap();
    fs::set_permissions(&own, fs::Permissions::from_mode(0o755)).unwrap();
    refused(&s, &second, Some(&config), true, "open to group or others");
    fs::set_permissions(&own, fs::Permissions::from_mode(0o700)).unwrap();
    start_and_stop(&s, &config, true);
}
