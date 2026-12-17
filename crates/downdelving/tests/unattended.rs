//! An unattended host (RFD 0040 C2; `crate::host`), through the real
//! binary:
//!
//! - `pass issue` writes a pass in its form, mode 0600, and its hash,
//!   `issued` and `not_after` in the pass file; a second issue replaces it;
//!   `pass withdraw` removes the declaration; each refuses K7 off, a label
//!   K7 does not name, a pass directory inside the data directory, a
//!   scratch profile and a scratch instance's data directory, writing
//!   nothing; neither prints the pass or its hash;
//! - with `[host] unattended = true`, after a SIGKILL every start holds:
//!   nothing bound, the use log and both ledger copies unchanged, and
//!   SIGTERM ends the hold with exit 0; `recover` checks the ledger, runs
//!   `integrity_check` on a copy, rotates the passes and records the end,
//!   and the held server then serves the new pass and refuses the old;
//!   `stop` stops it cleanly, and the next start serves at once; `recover`
//!   with no unclean end is refused;
//! - without `[host]`, a start after a SIGKILL serves at once, as before.
//!
//! Tests that open the ledger need a second device
//! (`common::second_device`). Every pass is made by the binary under test.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::thread;
use std::time::Duration;

use common::{Client, Scratch, Second, Server, bin, second_device, wait_exit, wait_for};
use downdelving_store::passes::pass_hash;

const POLICY: &str = "commands play look go attach detach say wait
base play character own
base play character free
";

fn config_named(s: &Scratch, name: &str, second: &Path, k7: bool, unattended: bool) -> PathBuf {
    let policy = s.root.join("policy");
    fs::write(&policy, POLICY).unwrap();
    let mut text = format!(
        "[ledger]\nsecond = \"{}\"\n\n[porter]\nterms = \"1\"\n\n[policy]\nfile = \"{}\"\n",
        second.display(),
        policy.display()
    );
    if k7 {
        text.push_str(
            "\n[mcp]\ndoor = true\n\n[project_accounts]\non = true\nlabels = [\"a\", \"b\"]\nlifetime_hours = 24\n",
        );
    }
    if unattended {
        text.push_str("\n[host]\nunattended = true\n");
    }
    let path = s.root.join(name);
    fs::write(&path, text).unwrap();
    path
}

fn config(s: &Scratch, second: &Path, k7: bool, unattended: bool) -> PathBuf {
    config_named(s, "config.toml", second, k7, unattended)
}

fn run(args: &[&str]) -> Output {
    Command::new(bin()).args(args).output().unwrap()
}

fn p(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn issue(config: &Path, data: &Path, pass_dir: &Path, label: &str) -> Output {
    run(&[
        "pass",
        "issue",
        "--config",
        p(config),
        "--data",
        p(data),
        "--pass-dir",
        p(pass_dir),
        "--label",
        label,
    ])
}

fn ok(out: &Output) -> String {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "failed: {text}");
    text
}

fn refused(out: &Output, says: &str) {
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "not refused: {err}");
    assert!(err.contains(says), "{err:?} does not say {says:?}");
}

/// The pass file's text, or empty.
fn declared(data: &Path) -> String {
    fs::read_to_string(data.join("project-passes.toml")).unwrap_or_default()
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn pass_issue_and_withdraw() {
    let s = Scratch::new("ua-pass");
    let (data, passes) = (s.data(), s.root.join("pass"));
    let cfg = config(&s, Path::new("/nonexistent/ledger"), true, false);

    let out = issue(&cfg, &data, &passes, "a");
    let said = ok(&out);
    let file = passes.join("a.pass");
    let pass = fs::read_to_string(&file).unwrap();
    let pass = pass.strip_suffix('\n').unwrap();
    assert!(pass.starts_with("ddpass1_"));
    assert_eq!(pass.len(), 8 + 52);
    assert!(
        pass[8..]
            .bytes()
            .all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7'))
    );
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(&passes), 0o700);
    assert_eq!(mode(&data.join("project-passes.toml")), 0o600);
    let hash = pass_hash(pass);
    let text = declared(&data);
    assert!(
        text.contains(&format!("label = \"a\"\nhash = \"{hash}\"\n")),
        "{text}"
    );
    let issued: u64 = text
        .lines()
        .find_map(|l| l.strip_prefix("issued = "))
        .unwrap()
        .parse()
        .unwrap();
    assert!(text.contains(&format!("not_after = {}\n", issued + 24 * 3600)));
    assert!(!said.contains(pass) && !said.contains(&hash), "{said}");

    // b, then a again: a's declaration replaced, b's kept, K7's order.
    ok(&issue(&cfg, &data, &passes, "b"));
    ok(&issue(&cfg, &data, &passes, "a"));
    let text = declared(&data);
    assert!(!text.contains(&hash));
    assert_eq!(text.matches("[[pass]]").count(), 2);
    assert!(text.find("label = \"a\"").unwrap() < text.find("label = \"b\"").unwrap());

    // Withdraw b; again is refused.
    let withdraw = |label: &str| {
        run(&[
            "pass",
            "withdraw",
            "--config",
            p(&cfg),
            "--data",
            p(&data),
            "--label",
            label,
        ])
    };
    ok(&withdraw("b"));
    assert!(!declared(&data).contains("label = \"b\""));
    assert!(passes.join("b.pass").exists(), "the pass's file is left");
    refused(&withdraw("b"), "no pass is declared for b");

    // Refusals, each writing nothing.
    let before = declared(&data);
    refused(
        &issue(&cfg, &data, &passes, "c"),
        "not in `project_accounts.labels`",
    );
    refused(
        &issue(&cfg, &data, &data.join("pass"), "a"),
        "lies inside the data directory",
    );
    let off = config_named(
        &s,
        "off.toml",
        Path::new("/nonexistent/ledger"),
        false,
        false,
    );
    refused(&issue(&off, &data, &passes, "a"), "K7's setting is off");
    let profile = s.root.join("profile.toml");
    fs::write(&profile, "[test_instance]\nprofile = true\n").unwrap();
    refused(
        &issue(&profile, &data, &passes, "a"),
        "scratch-instance profile",
    );
    fs::write(data.join("test-instance.toml"), "").unwrap();
    refused(&issue(&cfg, &data, &passes, "a"), "scratch test instance");
    fs::remove_file(data.join("test-instance.toml")).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o750)).unwrap();
    refused(&issue(&cfg, &data, &passes, "a"), "open to group or others");
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(declared(&data), before);
}

fn spawn(s: &Scratch, cfg: &Path) -> Child {
    Server::spawn_with(s, Some(cfg))
}

fn front(s: &Scratch) -> PathBuf {
    s.data().join("mcp/mcp.sock")
}

fn wait_front(s: &Scratch, child: &mut Child) {
    wait_for("the front door", || {
        if let Ok(Some(status)) = child.try_wait() {
            panic!("server exited with {status}:\n{}", s.server_log());
        }
        UnixStream::connect(front(s)).is_ok()
    });
}

/// Whether a session opens on the front door with the pass in `file`.
fn opens(s: &Scratch, file: &Path) -> bool {
    let mut c = Client::start_front(s, file, &s.root.join("connect.log"));
    let id = 1;
    c.send_line(&format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"t","version":"0"}}}}}}"#
    ));
    let r = c.recv();
    r.get("result").is_some()
}

fn kill(child: &mut Child) {
    child.kill().unwrap();
    child.wait().unwrap();
}

/// What a held start must leave alone: the use log and both ledger copies.
fn state(s: &Scratch, second: &Path) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let read = |p: PathBuf| fs::read(p).unwrap_or_default();
    (
        read(s.data().join("use.log")),
        read(s.data().join("ledger")),
        read(second.to_path_buf()),
    )
}

/// Starts a server that must hold, and checks that it does.
fn held(s: &Scratch, cfg: &Path, second: &Path) -> Child {
    let before = state(s, second);
    let holds = s.server_log().matches("ended uncleanly").count();
    let mut child = spawn(s, cfg);
    wait_for("the hold", || {
        if let Ok(Some(status)) = child.try_wait() {
            panic!("server exited with {status}:\n{}", s.server_log());
        }
        s.server_log().matches("ended uncleanly").count() > holds
    });
    thread::sleep(Duration::from_millis(500));
    assert!(child.try_wait().unwrap().is_none());
    // A SIGKILL leaves the socket file; nothing answers on it.
    assert!(
        UnixStream::connect(front(s)).is_err(),
        "a held server binds nothing"
    );
    assert!(UnixStream::connect(s.data().join("door/world.sock")).is_err());
    assert_eq!(state(s, second), before, "a held server changes nothing");
    child
}

fn recover(s: &Scratch, cfg: &Path) -> Output {
    let copies = s.root.join("copies");
    fs::create_dir_all(&copies).unwrap();
    run(&[
        "recover",
        "--config",
        p(cfg),
        "--data",
        p(&s.data()),
        "--pass-dir",
        p(&s.root.join("pass")),
        "--copy-dir",
        p(&copies),
    ])
}

#[test]
fn an_unattended_start_after_an_unclean_end_holds_until_recovered() {
    let Some(dir) = second_device("ua-hold") else {
        return;
    };
    let second = dir.0.join("ledger");
    let s = Scratch::new("ua-hold");
    let cfg = config(&s, &second, true, true);
    let passes = s.root.join("pass");
    ok(&issue(&cfg, &s.data(), &passes, "a"));
    ok(&issue(&cfg, &s.data(), &passes, "b"));

    // A first start serves; a SIGKILL ends it uncleanly.
    let mut child = spawn(&s, &cfg);
    wait_front(&s, &mut child);
    assert!(opens(&s, &passes.join("a.pass")));
    kill(&mut child);
    let old_a = fs::read(passes.join("a.pass")).unwrap();

    // Every start now holds; SIGTERM ends a hold with 0, changing nothing.
    let mut child = held(&s, &cfg, &second);
    Command::new("kill")
        .arg(child.id().to_string())
        .status()
        .unwrap();
    assert!(wait_exit(&mut child), "a held server exits 0 on SIGTERM");
    let mut child = held(&s, &cfg, &second);

    // recover: the held server goes on, with new passes.
    let said = ok(&recover(&s, &cfg));
    assert!(said.contains("ledger: opens"), "{said}");
    assert!(said.contains("integrity_check on a copy: ok"), "{said}");
    assert!(said.contains("pass for a: rotated") && said.contains("pass for b: rotated"));
    assert_eq!(
        fs::read_dir(s.root.join("copies")).unwrap().count(),
        0,
        "the copy is removed"
    );
    assert_eq!(mode(&s.data().join("recovered")), 0o600);
    wait_front(&s, &mut child);
    assert!(opens(&s, &passes.join("a.pass")));
    let old = s.root.join("old-a.pass");
    fs::write(&old, &old_a).unwrap();
    fs::set_permissions(&old, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(!opens(&s, &old), "the rotated-out pass is refused");

    // stop: a clean stop; the next start serves at once.
    ok(&run(&["stop", "--pid", &child.id().to_string()]));
    assert!(wait_exit(&mut child));
    assert_eq!(s.use_log().last().unwrap()["event"], "stop");
    refused(&recover(&s, &cfg), "ended cleanly");
    let mut child = spawn(&s, &cfg);
    wait_front(&s, &mut child);
    kill(&mut child);

    // A second unclean end needs its own recovery.
    let child = held(&s, &cfg, &second);
    let _ = child;
    ok(&recover(&s, &cfg));
    let mut child = child;
    wait_front(&s, &mut child);
    kill(&mut child);
    drop(dir);
}

/// `recover` refuses a store whose copy fails `integrity_check`, and records
/// nothing: the end stays unrecovered and the passes are not rotated. The
/// store is made inconsistent the way a lost write would: an index whose
/// entries no longer match its definition.
#[test]
fn recover_refuses_a_store_that_fails_integrity_check() {
    let Some(dir) = second_device("ua-corrupt") else {
        return;
    };
    let second = dir.0.join("ledger");
    let s = Scratch::new("ua-corrupt");
    let cfg = config(&s, &second, true, true);
    let passes = s.root.join("pass");
    ok(&issue(&cfg, &s.data(), &passes, "a"));
    let mut child = spawn(&s, &cfg);
    wait_front(&s, &mut child);
    kill(&mut child);

    let conn = rusqlite::Connection::open(s.data().join("live.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TABLE zz (a, b); CREATE INDEX zzi ON zz (a);
         INSERT INTO zz VALUES (1, 2), (3, 4);
         PRAGMA writable_schema = ON;
         UPDATE sqlite_schema SET sql = 'CREATE INDEX zzi ON zz (b)' WHERE name = 'zzi';
         PRAGMA writable_schema = OFF;",
    )
    .unwrap();
    drop(conn);

    let pass_before = fs::read(passes.join("a.pass")).unwrap();
    let declared_before = declared(&s.data());
    refused(
        &recover(&s, &cfg),
        "integrity_check on a copy of the store failed",
    );
    assert!(!s.data().join("recovered").exists(), "nothing is recorded");
    assert_eq!(fs::read(passes.join("a.pass")).unwrap(), pass_before);
    assert_eq!(declared(&s.data()), declared_before);
    assert_eq!(fs::read_dir(s.root.join("copies")).unwrap().count(), 0);
    drop(dir);
}

#[test]
fn without_the_setting_a_start_after_an_unclean_end_serves() {
    let Some(dir) = second_device("ua-plain") else {
        return;
    };
    let second: Second = dir;
    let s = Scratch::new("ua-plain");
    let cfg = config(&s, &second.0.join("ledger"), true, false);
    ok(&issue(&cfg, &s.data(), &s.root.join("pass"), "a"));
    let mut child = spawn(&s, &cfg);
    wait_front(&s, &mut child);
    kill(&mut child);
    let mut child = spawn(&s, &cfg);
    wait_front(&s, &mut child);
    kill(&mut child);
    assert!(!s.server_log().contains("ended uncleanly"));
}
