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

/// A profile-like configuration: the ledger and the terms version, and
/// whatever `extra` adds.
fn config(s: &Scratch, second: &Second, terms: &str, extra: &str) -> PathBuf {
    let path = s.root.join("config.toml");
    fs::write(
        &path,
        format!(
            "[ledger]\nsecond = \"{}\"\n[porter]\nterms = \"{terms}\"\n{extra}",
            second.0.join("ledger").display()
        ),
    )
    .unwrap();
    path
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
        fs::read(second.0.join("ledger")).unwrap()
    );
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
    let mut server = Server::start_with(&s, &config);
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
fn a_second_copy_with_entries_is_refused_and_untouched() {
    let second = second_device_or_skip!("ti-second");
    let s = Scratch::without_data("ti-second");
    let config = config(&s, &second, "1", "");
    // A real ledger's second copy, as a mistaken `--second` would name.
    let other = Scratch::without_data("ti-second-o");
    let other_second = second_device_or_skip!("ti-second-o");
    new_instance(&other, &config_on(&other, &other_second));
    fs::copy(other_second.0.join("ledger"), second.0.join("ledger")).unwrap();
    let log = refused(&s, &second, Some(&config), true, "already holds something");
    assert!(log.contains("nothing was created"), "{log}");
    // Not a regular file: a link to an empty one.
    fs::remove_file(second.0.join("ledger")).unwrap();
    fs::write(second.0.join("empty"), b"").unwrap();
    symlink(second.0.join("empty"), second.0.join("ledger")).unwrap();
    refused(&s, &second, Some(&config), true, "not a regular file");
}

fn config_on(s: &Scratch, second: &Second) -> PathBuf {
    config(s, second, "1", "")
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
            second.0.join("ledger").display()
        ),
    )
    .unwrap();
    // On a new path: nothing is made.
    refused(&s, &second, Some(&with_interface), true, "interface is on");
    new_instance(&s, &config);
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
    for copy in [s.data().join("ledger"), second.0.join("ledger")] {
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
        format!(
            "[ledger]\nsecond = \"{}\"\n",
            second.0.join("ledger").display()
        ),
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
    // More than a day ahead of the server's clock: refused.
    own_file(&s, &["a", "b"], &[("a", 1, &g, now() + 24 * 3_600 + 120)]);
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

#[test]
fn a_torn_genesis_is_refused_and_never_cut() {
    let second = second_device_or_skip!("ti-torn");
    let s = Scratch::without_data("ti-torn");
    let config = config(&s, &second, "1", "");
    new_instance(&s, &config);
    for copy in [s.data().join("ledger"), second.0.join("ledger")] {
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
