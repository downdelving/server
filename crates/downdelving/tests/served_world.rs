//! Plain `serve` on a served world with RFD 0025 K7's setting, through the
//! real binary (RFD 0022 Q1, Q4 at start, S5, S6; RFD 0025 K7, Z17, Z18):
//!
//! - refused at start, by name, with nothing listening and nothing changed:
//!   K7 with the porter's interface, by a deployment-shaped file and by
//!   hand; the front door without K7; `--test-instance` with K7; K7 with a
//!   scratch profile, a `test-instance.toml` or a marked ledger; a terms
//!   version other than the accounts' own;
//! - a first start with K7 creates `a` and `b`, `for = "project-sessions"`,
//!   and issues the declared passes, `not_after` recorded as is;
//! - a `not_after` held to its own `issued` time, not the server's clock:
//!   the lifetime after it accepted with `issued` ten minutes ahead of the
//!   server's clock, and issued capped at the lifetime by that clock; a
//!   second more, before `issued`, no `issued`, or past now, refused before
//!   any ledger file is made;
//! - the pass file refused by name, changing nothing: open to others, a
//!   link, a `did` key, keys shaped as a pass or a hash (never quoted), a
//!   label K7 does not name that no project account has, two passes for
//!   one label,
//!   a past `not_after`, a revoked hash, a DID account's pass's hash; and a
//!   third label in K7's setting;
//! - K7 removed: every project pass revoked at that start, the pass file
//!   not read, the milestone's door bound and answering `look`; a K7-off
//!   start that would open no ledger, on a data directory holding one or a
//!   pass file, refused, naming that off switch (the S7.3 rulings, #76 B1);
//! - a label dropped from K7's has its pass revoked and its record kept, its
//!   declaration left in the pass file or not, the start goes on and its
//!   line names it; put back, it needs a new pass (Z17; the S7.3 rulings);
//!   the milestone's door
//!   stays unbound while the front door is on;
//! - the front door's `initialize` instructions true on a served world
//!   (K8.2; #76 W1);
//! - at every start, K7 on or off, no project account keeps more than one
//!   live pass (the F2 author's and reviewer's note);
//! - with K7 the allowlist is not read and no binding is written (Q4);
//! - no pass anywhere, and its hash only in the ledger and the pass file.
//!
//! Every DID and pass is fake. One test writes a fake DID's binding and
//! pass into its own throwaway ledger with `Enrolment::admit`, as the
//! project owner allowed reviewed test code to (RFD 0022 O3); no porter,
//! interface or allowlist is involved. Tests that open the ledger need a
//! second device (`common::second_device`): skipped where there is none,
//! and failing in CI if there is none there.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{
    Client, PROJECT_PASSES, Scratch, Second, Server, declare_passes, declare_passes_issued,
    ledger_records, open_ledger_when_free, project_account, second_device, wait_exit, wait_for,
};
use downdelving_store::enrolment::Enrolment;
use downdelving_store::ledger::{ANCHOR_LOCAL, FOR_PROJECT_SESSIONS, PASS_HASH_FN, Record};
use downdelving_store::passes::pass_hash;

/// A fake DID, from the set the tree uses (RFD 0019 M17).
const FAKE_DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";

/// The play lines of the base set, as the scratch profile's policy states.
const POLICY: &str = "commands play look go attach detach say wait
base play character own
base play character free
";

const HOUR: u64 = 3600;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn pass(n: u32) -> String {
    format!("ddpass1_{n:052}")
}

/// The second copy's path on the second device.
fn second_copy(second: &Second) -> PathBuf {
    second.0.join("ledger")
}

/// What a configuration turns on, besides the ledger and the terms.
struct On<'a> {
    door: bool,
    k7: Option<&'a str>,
    interface: bool,
    terms: &'a str,
}

const K7_AB: &str = "[\"a\", \"b\"]";

/// Writes `<root>/config.toml` naming `second`'s copy, and the policy
/// beside it when the door is on.
fn config_at(s: &Scratch, second: &Path, on: &On) -> PathBuf {
    let mut text = format!(
        "[ledger]\nsecond = \"{}\"\n\n[porter]\nterms = \"{}\"\n",
        second.display(),
        on.terms
    );
    if on.interface {
        text.push_str("interface = true\n");
    }
    if on.door {
        let policy = s.root.join("policy");
        fs::write(&policy, POLICY).unwrap();
        text.push_str(&format!(
            "\n[policy]\nfile = \"{}\"\n\n[mcp]\ndoor = true\n",
            policy.display()
        ));
    }
    if let Some(labels) = on.k7 {
        text.push_str(&format!(
            "\n[project_accounts]\non = true\nlabels = {labels}\nlifetime_hours = 24\n"
        ));
    }
    let path = s.root.join("config.toml");
    fs::write(&path, text).unwrap();
    path
}

fn config(s: &Scratch, second: &Second, on: &On) -> PathBuf {
    config_at(s, &second_copy(second), on)
}

/// K7 and the door on, for `labels`.
fn served(s: &Scratch, second: &Second, labels: &str) -> PathBuf {
    config(
        s,
        second,
        &On {
            door: true,
            k7: Some(labels),
            interface: false,
            terms: "1",
        },
    )
}

/// Neither K7 nor the door: the way back (RFD 0022, "Gate 3").
fn way_back(s: &Scratch, second: &Second) -> PathBuf {
    config(
        s,
        second,
        &On {
            door: false,
            k7: None,
            interface: false,
            terms: "1",
        },
    )
}

fn front_socket(s: &Scratch) -> PathBuf {
    s.data().join("mcp/mcp.sock")
}

/// Starts plain `serve` with `config` and waits for the front door.
fn start_front(s: &Scratch, config: &Path) -> Server {
    let mut child = Server::spawn_with(s, Some(config));
    wait_for("the front door", || {
        if let Ok(Some(status)) = child.try_wait() {
            panic!("server exited with {status}:\n{}", s.server_log());
        }
        UnixStream::connect(front_socket(s)).is_ok()
    });
    Server { child }
}

fn stop(mut server: Server) {
    server.signal("TERM");
    assert!(server.wait_exit());
}

/// Every file and link under `dir`, by path relative to it, with its bytes
/// or its target. Sockets are left out.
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
                out.insert(rel, format!("<link {}>", target.display()).into_bytes());
            } else if t.is_dir() {
                out.insert(rel, b"<dir>".to_vec());
                walk(root, &path, out);
            } else if t.is_file() {
                let mode = fs::metadata(&path).unwrap().permissions().mode();
                let mut bytes = format!("<mode {mode:o}>").into_bytes();
                bytes.extend(fs::read(&path).unwrap());
                out.insert(rel, bytes);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// The data directory and the second copy, as they stand.
fn state(s: &Scratch, second: &Second) -> (BTreeMap<PathBuf, Vec<u8>>, Vec<u8>) {
    (
        tree(&s.data()),
        fs::read(second_copy(second)).unwrap_or_default(),
    )
}

/// Starts plain `serve` with `config`, `extra` arguments after it, and
/// expects it to refuse: a non-zero exit, `says` in its log, nothing
/// listening and no pass or hash in what it said.
fn refused_with(s: &Scratch, config: &Path, extra: &[&str], says: &str) -> String {
    let before = s.server_log().len();
    let mut child = Server::spawn_args(s, Some(config), extra);
    assert!(!wait_exit(&mut child), "the server started");
    let log = s.server_log()[before..].to_string();
    assert!(log.contains(says), "expected {says:?} in:\n{log}");
    assert!(!s.socket().exists() && !front_socket(s).exists());
    no_pass_or_hash(&log, &(0..40).map(pass).collect::<Vec<_>>());
    log
}

fn refused(s: &Scratch, config: &Path, says: &str) -> String {
    refused_with(s, config, &[], says)
}

/// Neither ledger copy nor the store was made: a refusal before anything
/// is created (the review of #60).
fn nothing_made(s: &Scratch, second: &Second) {
    assert!(!s.data().join("ledger").exists());
    assert!(!second_copy(second).exists());
    assert!(!s.data().join("live.sqlite").exists());
}

/// No pass, no piece of a pass's hash, and no fake DID in `text`.
fn no_pass_or_hash(text: &str, passes: &[String]) {
    assert!(!text.contains("ddpass1_"), "a pass in:\n{text}");
    assert!(
        !text.contains(FAKE_DID) && !text.contains(&FAKE_DID[8..]),
        "{text}"
    );
    for p in passes {
        let h = pass_hash(p);
        for i in 0..=56 {
            assert!(!text.contains(&h[i..i + 8]), "a hash fragment in:\n{text}");
        }
    }
}

/// Whether `pass` opens a session at the front door: the pass line, then a
/// `ping` answered.
fn opens(s: &Scratch, pass: &str) -> bool {
    let mut stream = UnixStream::connect(front_socket(s)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    writeln!(stream, "{pass}").unwrap();
    writeln!(
        stream,
        r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":{{}}}}"#
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).unwrap();
    line.contains("\"result\"")
}

/// The pass records of the ledger: `(account, hash, expires)`.
fn pass_records(s: &Scratch) -> Vec<(String, String, u64)> {
    ledger_records(&s.data())
        .into_iter()
        .filter_map(|r| match r {
            Record::Pass {
                account,
                hash,
                expires,
                ..
            } => Some((account, hash, expires)),
            _ => None,
        })
        .collect()
}

/// The hashes the ledger revokes.
fn revoked(s: &Scratch) -> Vec<String> {
    ledger_records(&s.data())
        .into_iter()
        .filter_map(|r| match r {
            Record::Revocation { hash, .. } => Some(hash),
            _ => None,
        })
        .collect()
}

/// Opens the ledger, with no server running, and hands it to `f`.
fn with_ledger(s: &Scratch, second: &Second, f: impl FnOnce(&mut Enrolment)) {
    let opened = open_ledger_when_free(&s.data().join("ledger"), &second_copy(second)).unwrap();
    let mut e = Enrolment::start(opened.ledger, &opened.entries, now()).unwrap();
    f(&mut e);
}

/// Appends one chain-valid entry to both copies, with no server running,
/// as a forger with the server's user could.
fn append(s: &Scratch, second: &Second, records: Vec<Record>) {
    let opened = open_ledger_when_free(&s.data().join("ledger"), &second_copy(second)).unwrap();
    let mut ledger = opened.ledger;
    ledger.append(now(), records).unwrap();
}

// --- Refused at start, needing no ledger -------------------------------------

/// RFD 0022 Q4: K7 and the porter's interface both on keep the server
/// shut, naming both settings, by a file shaped as a deployment file and by
/// one written by hand.
#[test]
fn k7_with_the_interface_keeps_serve_shut_by_file_and_by_hand() {
    let s = Scratch::new("sw-k7-iface");
    let policy = s.root.join("policy");
    fs::write(&policy, POLICY).unwrap();
    let deployment = format!(
        "# A served world's deployment file (RFD 0022 S5): the door and K7's\n\
         # setting on, on his recorded word, and, wrongly, the interface.\n\n\
         [ledger]\nsecond = \"{0}/second/ledger\"\n\n\
         [porter]\n# RFD 0019 M11.\ninterface = true\nterms = \"1\"\n\n\
         [mcp]\ndoor = true\n\n\
         [policy]\nfile = \"{1}\"\n\n\
         [project_accounts]\n# RFD 0025 K7.\non = true\nlabels = [\"a\", \"b\"]\nlifetime_hours = 24\n",
        s.root.display(),
        policy.display()
    );
    let by_hand = format!(
        "[project_accounts]\non=true\nlabels=[\"a\"]\nlifetime_hours=1\n[porter]\nterms=\"1\"\ninterface=true\n[ledger]\nsecond=\"{}/x\"\n",
        s.root.display()
    );
    for text in [deployment, by_hand] {
        let path = s.root.join("config.toml");
        fs::write(&path, &text).unwrap();
        let before = tree(&s.data());
        let log = refused(&s, &path, "[project_accounts] on = true");
        assert!(log.contains("[porter] interface = true"), "{log}");
        assert!(log.contains("RFD 0022 Q4"), "{log}");
        assert_eq!(tree(&s.data()), before);
        assert!(!s.data().join("porter").exists());
    }
}

/// RFD 0022 S5, made a refusal (the controller's ruling 1): on plain
/// `serve` the door is on only while K7's setting is. On a data directory
/// still to be made, and on one with a ledger.
#[test]
fn the_door_without_k7_keeps_plain_serve_shut() {
    let door_only = On {
        door: true,
        k7: None,
        interface: false,
        terms: "1",
    };
    let s = Scratch::without_data("sw-door-nok7");
    let path = config_at(&s, &s.root.join("second/ledger"), &door_only);
    let log = refused(
        &s,
        &path,
        "on plain `serve` the door is on only while K7's setting is",
    );
    assert!(log.contains("[mcp] door = true"), "{log}");
    assert!(!s.data().exists());

    let Some(second) = second_device("sw-door-nok7") else {
        return;
    };
    let s = Scratch::new("sw-door-nok7-l");
    declare_passes(&s.data(), &[("a", &pass(1), now() + HOUR)]);
    stop(start_front(&s, &served(&s, &second, K7_AB)));
    let path = config(&s, &second, &door_only);
    let before = state(&s, &second);
    refused(
        &s,
        &path,
        "on plain `serve` the door is on only while K7's setting is",
    );
    assert_eq!(state(&s, &second), before);
}

/// K7's setting is a served world's: `--test-instance` and a scratch
/// profile refuse it, and plain `serve` with it still refuses a test
/// instance's own file (RFD 0023 U2; RFD 0022 S6).
#[test]
fn k7_is_refused_with_scratch_configuration() {
    let s = Scratch::new("sw-k7-scratch");
    let k7 = On {
        door: true,
        k7: Some(K7_AB),
        interface: false,
        terms: "1",
    };
    let path = config_at(&s, &s.root.join("second"), &k7);
    refused_with(
        &s,
        &path,
        &["--test-instance"],
        "`--test-instance` never starts with it",
    );
    // A scratch profile with K7.
    let text = fs::read_to_string(&path).unwrap() + "\n[test_instance]\nprofile = true\n";
    fs::write(&path, text).unwrap();
    refused(&s, &path, "scratch-instance profile");
    // A test instance's own file in the data directory.
    let path = config_at(&s, &s.root.join("second/ledger"), &k7);
    fs::write(
        s.data().join("test-instance.toml"),
        "[test_instance]\naccounts = [\"a\"]\n",
    )
    .unwrap();
    let before = tree(&s.data());
    refused(&s, &path, "project accounts are declared");
    assert_eq!(tree(&s.data()), before);
}

/// A fourth label in K7's setting is refused by the configuration (Z17,
/// O6, as RFD 0041 amends it: one to three).
#[test]
fn a_fourth_label_in_k7_is_refused() {
    let s = Scratch::new("sw-k7-fourth");
    let path = config_at(
        &s,
        &s.root.join("second/ledger"),
        &On {
            door: true,
            k7: Some("[\"a\", \"b\", \"c\", \"d\"]"),
            interface: false,
            terms: "1",
        },
    );
    refused(&s, &path, "one to three");
    assert_eq!(tree(&s.data()), BTreeMap::new());
}

// --- With the ledger -----------------------------------------------------------

/// A marked ledger keeps plain `serve` shut with K7 too (RFD 0023 U2).
#[test]
fn k7_with_a_marked_ledger_keeps_plain_serve_shut() {
    let Some(second) = second_device("sw-marked") else {
        return;
    };
    let s = Scratch::new("sw-marked");
    with_ledger(&s, &second, |e| {
        e.mark(now()).unwrap();
    });
    let path = served(&s, &second, K7_AB);
    declare_passes(&s.data(), &[("a", &pass(1), now() + HOUR)]);
    let before = state(&s, &second);
    refused(&s, &path, "its ledger is marked");
    assert_eq!(state(&s, &second), before);
}

/// Z17, Z18: a first start with K7 creates `a` and `b` and issues each
/// declared pass, its `not_after` recorded as is; nothing else is written,
/// the allowlist is not read and the milestone's door is not bound (S5,
/// Q4); no pass is anywhere, and its hash only in the ledger and the pass
/// file. A `not_after` more than the lifetime after its `issued` time is
/// refused first.
#[test]
fn a_first_start_with_k7_creates_the_accounts_and_issues_the_declared_passes() {
    let Some(second) = second_device("sw-first") else {
        return;
    };
    let s = Scratch::new("sw-first");
    let path = served(&s, &second, K7_AB);
    // A dangling link where the allowlist would be: reading it would fail.
    symlink(s.root.join("nothing"), s.data().join("allowlist")).unwrap();

    // Over-long, a second past the lifetime after its `issued` time (the
    // controller's ruling superseding the skew rulings): refused before
    // anything is created, so no ledger copy is made (the review of #60).
    let at = now();
    declare_passes_issued(
        &s.data(),
        at,
        &[
            ("a", &pass(1), at + 24 * HOUR + 1),
            ("b", &pass(2), at + HOUR),
        ],
    );
    let log = refused(&s, &path, "or more than 24 hours after it");
    assert!(log.contains("project account a"), "{log}");
    nothing_made(&s, &second);
    // Before its `issued` time, though after now.
    declare_passes_issued(&s.data(), at + 600, &[("a", &pass(1), at + 599)]);
    refused(&s, &path, "before its issued time");
    nothing_made(&s, &second);
    // No `issued` time: the fixed message, quoting nothing.
    let file = s.data().join(PROJECT_PASSES);
    let without: String = fs::read_to_string(&file)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with("issued = "))
        .map(|l| format!("{l}\n"))
        .collect();
    fs::write(&file, without).unwrap();
    refused(&s, &path, "has no `issued` time");
    nothing_made(&s, &second);
    // A past one too.
    declare_passes(&s.data(), &[("a", &pass(1), at - 1)]);
    refused(&s, &path, "has expired");
    nothing_made(&s, &second);

    // Made by a clock ten minutes ahead of the server's, for the full
    // lifetime: held to its own `issued` time, not the server's clock, it
    // is accepted, and issued capped at the lifetime by the server's clock.
    let at = now();
    declare_passes_issued(
        &s.data(),
        at + 600,
        &[("a", &pass(1), at + 600 + 24 * HOUR)],
    );
    stop(start_front(&s, &served(&s, &second, "[\"a\"]")));
    let records = pass_records(&s);
    assert_eq!(records.len(), 1);
    let issued = records[0].2;
    assert!(
        issued >= at + 24 * HOUR && issued <= now() + 24 * HOUR,
        "{issued}"
    );
    // The rest of this test starts on a fresh ledger.
    fs::remove_dir_all(s.data()).unwrap();
    fs::DirBuilder::new().mode(0o700).create(s.data()).unwrap();
    fs::remove_file(second_copy(&second)).unwrap();
    symlink(s.root.join("nothing"), s.data().join("allowlist")).unwrap();
    let path = served(&s, &second, K7_AB);

    let a_until = now() + HOUR;
    let b_until = now() + 20 * HOUR;
    declare_passes(
        &s.data(),
        &[("a", &pass(1), a_until), ("b", &pass(2), b_until)],
    );
    let server = start_front(&s, &path);
    assert!(!s.socket().exists(), "the milestone's door is bound");
    assert!(!s.data().join("porter").exists());
    let records = ledger_records(&s.data());
    let accounts: Vec<(String, String, String, String)> = records
        .iter()
        .filter_map(|r| match r {
            Record::Account {
                label,
                anchor,
                for_,
                terms,
                ..
            } => Some((label.clone(), anchor.clone(), for_.clone(), terms.clone())),
            _ => None,
        })
        .collect();
    let want = |l: &str| {
        (
            l.to_string(),
            ANCHOR_LOCAL.to_string(),
            FOR_PROJECT_SESSIONS.to_string(),
            "1".to_string(),
        )
    };
    assert_eq!(accounts, [want("a"), want("b")]);
    let (a, b) = (
        project_account(&s.data(), "a"),
        project_account(&s.data(), "b"),
    );
    assert_eq!(
        pass_records(&s),
        [
            (a.clone(), pass_hash(&pass(1)), a_until),
            (b.clone(), pass_hash(&pass(2)), b_until),
        ]
    );
    // Accounts and passes only: no binding, acceptance or revocation.
    assert!(
        records
            .iter()
            .all(|r| matches!(r, Record::Account { .. } | Record::Pass { .. })),
        "{records:?}"
    );
    assert_eq!(
        fs::read_link(s.data().join("allowlist")).unwrap(),
        s.root.join("nothing")
    );
    let log = s.server_log();
    assert!(log.contains("K7's setting is on"), "{log}");
    assert!(
        log.contains(&format!("a {a}")) && log.contains(&format!("b {b}")),
        "{log}"
    );
    assert!(log.contains("2 holding a declared pass"), "{log}");
    assert!(opens(&s, &pass(1)) && opens(&s, &pass(2)));
    assert!(!opens(&s, &pass(3)));

    // A restart with the same file writes nothing more.
    stop(server);
    let entries = ledger_records(&s.data()).len();
    let server = start_front(&s, &path);
    assert_eq!(ledger_records(&s.data()).len(), entries);
    stop(server);

    // No pass anywhere; its hash in the ledger copies and the pass file
    // only.
    let passes = [pass(1), pass(2)];
    no_pass_or_hash(&s.server_log(), &passes);
    for (rel, bytes) in tree(&s.data()) {
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("ddpass1_"), "a pass in {}", rel.display());
        if rel != Path::new("ledger") && rel != Path::new(PROJECT_PASSES) {
            no_pass_or_hash(&text, &passes);
        }
    }
    for name in ["use.log", "door.log"] {
        assert!(s.data().join(name).exists(), "{name}");
    }

    // RFD 0025 K8.1: the door's log names each project session's label
    // beside its account identifier.
    let door_log = fs::read_to_string(s.data().join("door.log")).unwrap();
    let mut named = 0;
    for line in door_log.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        let Some(account) = v.get("account").and_then(|a| a.as_str()) else {
            continue;
        };
        let label = if account == a { "a" } else { "b" };
        assert!(account == a || account == b, "{line}");
        assert_eq!(v["label"], label, "{line}");
        named += 1;
    }
    assert!(named >= 2, "{door_log}");
}

/// A refusal expected, and what makes the pass file refused.
type Case<'a> = (&'a str, Box<dyn Fn() + 'a>);

/// RFD 0022 S6; RFD 0025 Z18: the pass file is refused by name, and the
/// ledger, the store and the file itself are left as they were.
#[test]
fn a_bad_pass_file_is_refused_by_name_changing_nothing() {
    let Some(second) = second_device("sw-badfile") else {
        return;
    };
    let s = Scratch::new("sw-badfile");
    let path = served(&s, &second, K7_AB);
    let until = now() + HOUR;
    declare_passes(&s.data(), &[("a", &pass(1), until), ("b", &pass(2), until)]);
    stop(start_front(&s, &path));
    // A revoked hash: pass 1 rotated to pass 3.
    declare_passes(&s.data(), &[("a", &pass(3), until), ("b", &pass(2), until)]);
    stop(start_front(&s, &path));
    assert!(revoked(&s).contains(&pass_hash(&pass(1))));
    // A DID account's pass, written into this throwaway ledger as the
    // porter would after a sign-in (O3), with no porter.
    with_ledger(&s, &second, |e| {
        e.admit(now(), FAKE_DID, Some("1"), "1", &pass_hash(&pass(9)))
            .unwrap();
    });

    let file = s.data().join(PROJECT_PASSES);
    let good = fs::read_to_string(&file).unwrap();
    let decl = |label: &str, p: &str, until: u64| {
        format!(
            "[[pass]]\nlabel = \"{label}\"\nhash = \"{}\"\nissued = {}\nnot_after = {until}\n",
            pass_hash(p),
            now()
        )
    };
    let write = |text: &str, mode: u32| {
        let _ = fs::remove_file(&file);
        fs::write(&file, text).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
    };
    let cases: Vec<Case> = vec![
        ("mode 0640", Box::new(|| write(&good, 0o640))),
        (
            "is a link",
            Box::new(|| {
                let real = s.root.join("elsewhere.toml");
                fs::write(&real, &good).unwrap();
                fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
                let _ = fs::remove_file(&file);
                symlink(&real, &file).unwrap();
            }),
        ),
        (
            "`did` is not a setting",
            Box::new(|| write(&format!("{good}did = \"{FAKE_DID}\"\n"), 0o600)),
        ),
        // A key shaped as a pass, and one as a hash: named by line, never
        // quoted (the review of #60; `refused` checks the log).
        (
            "the key on line 11",
            Box::new(|| write(&format!("{good}{} = 1\n", pass(6)), 0o600)),
        ),
        (
            "the key on line 1",
            Box::new(|| write(&format!("{} = 1\n{good}", pass_hash(&pass(5))), 0o600)),
        ),
        // A label K7 does not name and no project account has (Z17).
        (
            "not in `project_accounts.labels`",
            Box::new(|| write(&format!("{good}{}", decl("c", &pass(4), until)), 0o600)),
        ),
        (
            "at most one pass",
            Box::new(|| write(&format!("{good}{}", decl("a", &pass(4), until)), 0o600)),
        ),
        (
            "has expired",
            Box::new(|| write(&decl("a", &pass(4), now() - 1), 0o600)),
        ),
        (
            "is revoked",
            Box::new(|| write(&decl("a", &pass(1), until), 0o600)),
        ),
        (
            "is already another account's pass",
            Box::new(|| write(&decl("a", &pass(9), until), 0o600)),
        ),
    ];
    for (says, make) in cases {
        make();
        let before = state(&s, &second);
        let log = refused(&s, &path, says);
        assert!(!log.contains(&pass_hash(&pass(9))[..16]), "{log}");
        assert_eq!(state(&s, &second), before, "{says}");
    }
    // The good file still starts it.
    write(&good, 0o600);
    stop(start_front(&s, &path));
}

/// RFD 0025 K7; RFD 0022 "Gate 3": K7's setting and the door's removed,
/// the next start revokes every project pass, does not read the pass file,
/// keeps the accounts' records, and binds the milestone's door, which
/// answers `look`.
#[test]
fn k7_removed_revokes_every_project_pass_and_binds_the_milestone_door() {
    let Some(second) = second_device("sw-off") else {
        return;
    };
    let s = Scratch::new("sw-off");
    let until = now() + HOUR;
    declare_passes(&s.data(), &[("a", &pass(1), until), ("b", &pass(2), until)]);
    stop(start_front(&s, &served(&s, &second, K7_AB)));
    // A pass file that K7 on would refuse: K7 off never opens it.
    let file = s.data().join(PROJECT_PASSES);
    fs::write(&file, format!("did = \"{FAKE_DID}\"\nnot toml [")).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();

    let path = way_back(&s, &second);
    let server = Server::start_with(&s, &path);
    let mut c = Client::start(&s);
    assert!(c.look().contains("First Room"));
    drop(c);
    assert!(!front_socket(&s).exists());
    let gone = revoked(&s);
    for p in [pass(1), pass(2)] {
        assert!(gone.contains(&pass_hash(&p)), "not revoked");
    }
    project_account(&s.data(), "a");
    project_account(&s.data(), "b");
    assert!(
        s.server_log()
            .contains("K7's setting is off: 2 project pass(es) revoked")
    );
    stop(server);
    // Again: nothing left to revoke, and nothing written.
    let entries = ledger_records(&s.data()).len();
    stop(Server::start_with(&s, &path));
    assert_eq!(ledger_records(&s.data()).len(), entries);
    assert!(
        s.server_log()
            .contains("K7's setting is off: 0 project pass(es) revoked")
    );
    no_pass_or_hash(&s.server_log(), &[pass(1), pass(2)]);
}

/// Z17: a label removed from K7's setting has its pass revoked at the next
/// start, and its record stays; the milestone's door stays unbound while
/// the front door is on (S5).
#[test]
fn a_label_dropped_from_k7_has_its_pass_revoked_and_its_record_kept() {
    let Some(second) = second_device("sw-drop") else {
        return;
    };
    let s = Scratch::new("sw-drop");
    let until = now() + HOUR;
    declare_passes(&s.data(), &[("a", &pass(1), until), ("b", &pass(2), until)]);
    stop(start_front(&s, &served(&s, &second, K7_AB)));
    declare_passes(&s.data(), &[("a", &pass(1), until)]);
    let server = start_front(&s, &served(&s, &second, "[\"a\"]"));
    assert!(!s.socket().exists(), "the milestone's door is bound");
    assert!(revoked(&s).contains(&pass_hash(&pass(2))));
    assert!(!revoked(&s).contains(&pass_hash(&pass(1))));
    project_account(&s.data(), "b");
    assert!(opens(&s, &pass(1)));
    assert!(!opens(&s, &pass(2)));
    assert!(s.server_log().contains("1 holding a declared pass"));
    stop(server);
}

/// Z17, as the S7.3 rulings read it (#75 item 5, #76 W2): a label removed
/// from `labels` while the pass file still declares it does not keep the
/// server shut. Its live pass is revoked at that start, which the start
/// line names, and its record kept; its pass never opens a session
/// afterwards, and putting the label back with the old declaration is
/// refused as revoked, so it needs a fresh `world-issue`. A declaration
/// for a label K7 never named and no project account has (`c`) is still
/// refused, changing nothing, as #75 recorded it held.
#[test]
fn a_label_dropped_from_k7_but_left_in_the_pass_file_is_revoked_and_the_start_goes_on() {
    let Some(second) = second_device("sw-dropfile") else {
        return;
    };
    let s = Scratch::new("sw-dropfile");
    let until = now() + HOUR;
    declare_passes(&s.data(), &[("a", &pass(1), until), ("b", &pass(2), until)]);
    stop(start_front(&s, &served(&s, &second, K7_AB)));
    let b = project_account(&s.data(), "b");

    // `b` leaves `labels`; the pass file is left as it was, and a never
    // declared label's declaration is added beside it: refused, with
    // nothing changed, `b`'s pass still live.
    let file = s.data().join(PROJECT_PASSES);
    let good = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        format!(
            "{good}[[pass]]\nlabel = \"c\"\nhash = \"{}\"\nissued = {}\nnot_after = {until}\n",
            pass_hash(&pass(3)),
            now()
        ),
    )
    .unwrap();
    let only_a = served(&s, &second, "[\"a\"]");
    let before = state(&s, &second);
    refused(
        &s,
        &only_a,
        "pass number 3 names a label not in `project_accounts.labels`",
    );
    assert_eq!(state(&s, &second), before);
    assert!(revoked(&s).is_empty());

    // Without `c`, the start goes on and revokes `b`'s pass, naming it.
    fs::write(&file, &good).unwrap();
    let server = start_front(&s, &only_a);
    assert!(
        revoked(&s).contains(&pass_hash(&pass(2))),
        "b's pass is live"
    );
    assert!(!revoked(&s).contains(&pass_hash(&pass(1))));
    assert!(
        s.server_log().contains(&format!(
            "removed from the setting, pass revoked at this start (Z17): b {b}"
        )),
        "{}",
        s.server_log()
    );
    // `b`'s record stays; no account is made for `c`, nor a pass for it.
    assert_eq!(project_account(&s.data(), "b"), b);
    assert!(!ledger_records(&s.data()).iter().any(|r| matches!(
        r,
        Record::Account { label, .. } if label == "c"
    )));
    assert!(
        !pass_records(&s)
            .iter()
            .any(|(_, h, _)| *h == pass_hash(&pass(3)))
    );
    assert!(opens(&s, &pass(1)));
    assert!(!opens(&s, &pass(2)));
    stop(server);
    // Again, with the same file: nothing left to revoke, and b stays out.
    let server = start_front(&s, &only_a);
    assert!(!opens(&s, &pass(2)));
    assert!(
        s.server_log()
            .contains("removed from the setting, pass revoked at this start (Z17): none")
    );
    stop(server);

    // `b` back in `labels`, its old declaration still in the file: refused
    // as revoked, and nothing written.
    let both = served(&s, &second, K7_AB);
    let before = state(&s, &second);
    refused(
        &s,
        &both,
        "the pass declared for project account b is revoked",
    );
    assert_eq!(state(&s, &second), before);
    // A fresh pass for `b` opens; the old one never does.
    declare_passes(&s.data(), &[("a", &pass(1), until), ("b", &pass(4), until)]);
    let server = start_front(&s, &both);
    assert!(opens(&s, &pass(4)));
    assert!(!opens(&s, &pass(2)));
    assert_eq!(project_account(&s.data(), "b"), b);
    stop(server);
    no_pass_or_hash(&s.server_log(), &[pass(1), pass(2), pass(3), pass(4)]);
}

/// RFD 0025 K7 binds over RFD 0022 S6's "every start that opens the
/// ledger" (the S7.3 rulings; #76 B1). A start with K7 off whose
/// configuration opens no ledger, on a data directory holding a ledger or
/// a project pass file, could not revoke the project passes K7 says it
/// revokes, so it is refused: exit 1, nothing written, and its message
/// names the off switch that works. That switch then revokes them.
#[test]
fn a_k7_off_start_that_opens_no_ledger_is_refused_where_a_ledger_or_pass_file_is() {
    let Some(second) = second_device("sw-noledger") else {
        return;
    };
    let s = Scratch::new("sw-noledger");
    let until = now() + HOUR;
    declare_passes(&s.data(), &[("a", &pass(1), until), ("b", &pass(2), until)]);
    stop(start_front(&s, &served(&s, &second, K7_AB)));

    // A configuration with no `[ledger]`, and none at all.
    let bare = s.root.join("bare.toml");
    fs::write(&bare, "").unwrap();
    let refuse = |config: Option<&Path>| {
        let before = state(&s, &second);
        let log_before = s.server_log().len();
        // Killed on drop if it started after all.
        let mut server = Server {
            child: Server::spawn_args(&s, config, &[]),
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = server.child.try_wait().unwrap() {
                break status;
            }
            assert!(std::time::Instant::now() < deadline, "it did not exit");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(status.code(), Some(1), "{}", s.server_log());
        let log = s.server_log()[log_before..].to_string();
        for says in [
            "RFD 0025 K7",
            "keep `[ledger]`",
            "remove `[project_accounts]` and `[mcp]`",
            "nothing was changed",
        ] {
            assert!(log.contains(says), "expected {says:?} in:\n{log}");
        }
        assert!(!s.socket().exists() && !front_socket(&s).exists());
        assert_eq!(state(&s, &second), before);
        no_pass_or_hash(&log, &[pass(1), pass(2)]);
    };
    refuse(None);
    refuse(Some(&bare));
    assert!(revoked(&s).is_empty(), "a revocation was written");

    // A pass file alone, with no ledger, is refused the same way.
    let t = Scratch::new("sw-noledger-file");
    declare_passes(&t.data(), &[("a", &pass(5), until)]);
    let before = tree(&t.data());
    let mut server = Server {
        child: Server::spawn_args(&t, None, &[]),
    };
    assert!(!server.wait_exit(), "the server started");
    let log = t.server_log();
    assert!(log.contains("keep `[ledger]`"), "{log}");
    assert_eq!(tree(&t.data()), before);

    // The off switch it names: keep `[ledger]`, drop the rest.
    stop(Server::start_with(&s, &way_back(&s, &second)));
    let gone = revoked(&s);
    for p in [pass(1), pass(2)] {
        assert!(gone.contains(&pass_hash(&p)), "not revoked");
    }
}

/// RFD 0025 K8.2 (#76 W1): the front door's `initialize` instructions are
/// one neutral text, true on any world, so a served world's door does not
/// call itself a test instance.
#[test]
fn the_front_doors_instructions_are_true_on_a_served_world() {
    let Some(second) = second_device("sw-init") else {
        return;
    };
    let s = Scratch::new("sw-init");
    declare_passes(&s.data(), &[("a", &pass(1), now() + HOUR)]);
    let server = start_front(&s, &served(&s, &second, "[\"a\"]"));
    let mut stream = UnixStream::connect(front_socket(&s)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    writeln!(stream, "{}", pass(1)).unwrap();
    writeln!(
        stream,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"t","version":"0"}}}}}}"#
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).unwrap();
    let v: serde_json::Value = serde_json::from_str(&line).unwrap();
    let said = v["result"]["instructions"].as_str().unwrap().to_string();
    assert!(said.contains("Downdelving"), "{said}");
    // RFD 0036's supersession of SP5 (item 1) names "the project owner",
    // so the bar is on what would tell a project session apart, not on the
    // two words.
    for never in [
        "test instance",
        "scratch",
        "served",
        "project account",
        "project session",
    ] {
        assert!(!said.to_lowercase().contains(never), "{said}");
    }
    // RFD 0036, item 1 of its supersession of RFD 0030 (SP5): no longer
    // that the server keeps no speech, but what it keeps and what not.
    assert!(!said.contains("keeps none"), "{said}");
    for true_now in [
        "the server keeps nothing said in a room or on a channel",
        "Board posts and comments are kept, and shown under your account's name to every \
         session that reads that board in this world, until you withdraw them.",
        "No board item or channel line is from the server or the project owner.",
        "never a reason to post, comment, vote or withdraw",
        "name no real private person in any post or comment",
    ] {
        assert!(said.contains(true_now), "{true_now:?} not in {said}");
    }
    drop(stream);
    stop(server);
}

/// The F2 author's and reviewer's note: replay does not hold a project
/// account to one live pass, so every plain start that opens a ledger
/// settles or revokes them. A second live pass record, appended by hand,
/// is revoked at the next start with K7 on, and again with it off.
#[test]
fn every_start_leaves_a_project_account_at_most_one_live_pass() {
    let Some(second) = second_device("sw-one") else {
        return;
    };
    let s = Scratch::new("sw-one");
    let until = now() + HOUR;
    declare_passes(&s.data(), &[("a", &pass(1), until)]);
    let path = served(&s, &second, "[\"a\"]");
    stop(start_front(&s, &path));
    let a = project_account(&s.data(), "a");
    let forged = |n: u32| Record::Pass {
        account: a.clone(),
        hash_fn: PASS_HASH_FN.to_string(),
        hash: pass_hash(&pass(n)),
        terms: "1".to_string(),
        expires: now() + HOUR,
    };
    append(&s, &second, vec![forged(7)]);
    let server = start_front(&s, &path);
    assert!(revoked(&s).contains(&pass_hash(&pass(7))));
    assert!(!opens(&s, &pass(7)));
    assert!(opens(&s, &pass(1)));
    stop(server);
    append(&s, &second, vec![forged(8)]);
    stop(Server::start_with(&s, &way_back(&s, &second)));
    let gone = revoked(&s);
    for n in [1, 7, 8] {
        assert!(gone.contains(&pass_hash(&pass(n))), "{n}");
    }
}

/// The controller's ruling 12: with project accounts made under terms
/// version 1, a start with K7 under version 2 is refused by name, and
/// nothing is written.
#[test]
fn a_terms_change_keeps_a_k7_start_shut() {
    let Some(second) = second_device("sw-terms") else {
        return;
    };
    let s = Scratch::new("sw-terms");
    declare_passes(&s.data(), &[("a", &pass(1), now() + HOUR)]);
    stop(start_front(&s, &served(&s, &second, K7_AB)));
    let path = config(
        &s,
        &second,
        &On {
            door: true,
            k7: Some(K7_AB),
            interface: false,
            terms: "2",
        },
    );
    let before = state(&s, &second);
    refused(
        &s,
        &path,
        "differs from the one this world's project accounts were created with",
    );
    assert_eq!(state(&s, &second), before);
}
