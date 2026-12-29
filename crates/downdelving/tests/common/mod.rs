//! Helpers for driving the real binary: a scratch directory with a copy of the
//! fixture world, a server process, and a `connect` process spoken to as an
//! MCP client would.

#![allow(dead_code)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use downdelving_store::ledger::{self, Record};
use downdelving_store::passes::pass_hash;
use serde_json::{Value, json};

pub const TIMEOUT: Duration = Duration::from_secs(15);

pub fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_downdelving")
}

/// Polls `cond` until it holds, or panics after [`TIMEOUT`].
pub fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A temporary directory holding `world/` (a copy of the fixture), an empty
/// `data/`, and `server.log` (the servers' standard error). Removed on drop.
pub struct Scratch {
    pub root: PathBuf,
}

impl Scratch {
    pub fn new(tag: &str) -> Scratch {
        Scratch::new_in(&std::env::temp_dir(), tag)
    }

    /// [`Scratch::new`], under `base` rather than the temporary directory
    /// (a LazyFS mount, for the use log's crash test).
    pub fn new_in(base: &Path, tag: &str) -> Scratch {
        // Short, because a Unix socket's path is limited to about 100 bytes.
        let root = base.join(format!("dd-{tag}-{}", downdelving_scratch::process_tag()));
        let _ = fs::remove_dir_all(&root);
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/world");
        copy_tree(&fixture, &root.join("world"));
        let s = Scratch { root };
        fs::DirBuilder::new().mode(0o700).create(s.data()).unwrap();
        s
    }

    /// A scratch directory with no data directory, for the server to create.
    pub fn without_data(tag: &str) -> Scratch {
        let s = Scratch::new(tag);
        fs::remove_dir(s.data()).unwrap();
        s
    }

    pub fn world(&self) -> PathBuf {
        self.root.join("world")
    }

    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }

    pub fn socket(&self) -> PathBuf {
        self.data().join("door/world.sock")
    }

    pub fn server_log(&self) -> String {
        fs::read_to_string(self.root.join("server.log")).unwrap_or_default()
    }

    /// Rewrites a file of the world copy by replacing `from` with `to`.
    pub fn edit_world(&self, rel: &str, from: &str, to: &str) {
        let path = self.world().join(rel);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "{rel} does not contain {from:?}");
        fs::write(&path, text.replace(from, to)).unwrap();
    }

    /// Entries of the use log, parsed.
    pub fn use_log(&self) -> Vec<Value> {
        fs::read_to_string(self.data().join("use.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).expect("each use log line is JSON"))
            .collect()
    }

    /// Entries of the use log so far, read while the server may be writing
    /// it: a last line without its newline is still being written, and is
    /// left for the next read. Every whole line must be JSON, as in
    /// [`Scratch::use_log`], which a test reads once the server is down.
    pub fn use_log_so_far(&self) -> Vec<Value> {
        let text = fs::read_to_string(self.data().join("use.log")).unwrap_or_default();
        let whole = text.rfind('\n').map_or("", |end| &text[..end]);
        whole
            .lines()
            .map(|l| serde_json::from_str(l).expect("each whole use log line is JSON"))
            .collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A running `serve`. Killed on drop.
pub struct Server {
    pub child: Child,
}

impl Server {
    /// Starts a server and waits until its door accepts connections.
    pub fn start(s: &Scratch) -> Server {
        let mut child = Server::spawn(s);
        let socket = s.socket();
        wait_for("the server's door", || {
            if let Ok(Some(status)) = child.try_wait() {
                panic!("server exited with {status}:\n{}", s.server_log());
            }
            UnixStream::connect(&socket).is_ok()
        });
        Server { child }
    }

    /// Starts a server with `--config <config>` and waits until its door
    /// accepts connections.
    pub fn start_with(s: &Scratch, config: &Path) -> Server {
        let mut child = Server::spawn_with(s, Some(config));
        let socket = s.socket();
        wait_for("the server's door", || {
            if let Ok(Some(status)) = child.try_wait() {
                panic!("server exited with {status}:\n{}", s.server_log());
            }
            UnixStream::connect(&socket).is_ok()
        });
        Server { child }
    }

    /// Spawns `serve` without waiting for it.
    pub fn spawn(s: &Scratch) -> Child {
        Server::spawn_with(s, None)
    }

    /// Spawns `serve`, with `--config <config>` if given, without waiting
    /// for it.
    pub fn spawn_with(s: &Scratch, config: Option<&Path>) -> Child {
        Server::spawn_args(s, config, &[])
    }

    /// Spawns `serve`, with `--config <config>` if given and `extra`
    /// arguments after it, without waiting for it.
    pub fn spawn_args(s: &Scratch, config: Option<&Path>, extra: &[&str]) -> Child {
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(s.root.join("server.log"))
            .unwrap();
        let mut cmd = Command::new(bin());
        cmd.arg("serve")
            .arg("--world")
            .arg(s.world())
            .arg("--data")
            .arg(s.data());
        if let Some(config) = config {
            cmd.arg("--config").arg(config);
        }
        cmd.args(extra);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap()
    }

    pub fn signal(&self, sig: &str) {
        let status = Command::new("kill")
            .arg(format!("-{sig}"))
            .arg(self.child.id().to_string())
            .status()
            .unwrap();
        assert!(status.success());
    }

    /// Waits up to [`TIMEOUT`] for the server to exit, and returns whether it
    /// exited successfully. Panics if it is still running.
    pub fn wait_exit(&mut self) -> bool {
        wait_exit(&mut self.child)
    }

    /// Kills the server without warning (SIGKILL) and reaps it.
    pub fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Waits up to [`TIMEOUT`] for `child` to exit; panics (after killing it) if
/// it does not.
pub fn wait_exit(child: &mut Child) -> bool {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status.success();
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("process did not exit in time");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// A `connect` process, spoken to over its standard input and output.
pub struct Client {
    pub child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    next_id: u64,
}

impl Client {
    pub fn start(s: &Scratch) -> Client {
        let mut cmd = Command::new(bin());
        cmd.arg("connect").arg("--data").arg(s.data());
        Client::spawn(cmd.stderr(Stdio::inherit()))
    }

    /// `connect --pass-file <pass_file>`, to the MCP front door (RFD 0012
    /// W5), its standard error written to `stderr`.
    pub fn start_front(s: &Scratch, pass_file: &Path, stderr: &Path) -> Client {
        Client::start_front_at(&s.data(), pass_file, stderr)
    }

    /// [`Client::start_front`], for the data directory `data`.
    pub fn start_front_at(data: &Path, pass_file: &Path, stderr: &Path) -> Client {
        let log = fs::File::create(stderr).unwrap();
        let mut cmd = Command::new(bin());
        cmd.arg("connect")
            .arg("--data")
            .arg(data)
            .arg("--pass-file")
            .arg(pass_file);
        Client::spawn(cmd.stderr(log))
    }

    fn spawn(cmd: &mut Command) -> Client {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Client {
            child,
            stdin,
            lines,
            next_id: 1,
        }
    }

    pub fn send_line(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// The next line `connect` writes, parsed.
    pub fn recv(&mut self) -> Value {
        let line = self
            .lines
            .recv_timeout(TIMEOUT)
            .expect("connect did not answer in time");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"))
    }

    /// No line arrives within a short wait.
    pub fn assert_silent(&mut self) {
        assert!(
            self.lines.recv_timeout(Duration::from_millis(300)).is_err(),
            "expected no reply"
        );
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.send_line(&msg.to_string());
        let reply = self.recv();
        assert_eq!(reply["id"], json!(id), "reply out of step: {reply}");
        reply
    }

    pub fn initialize(&mut self) {
        let r = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" }
            }),
        );
        assert_eq!(r["result"]["serverInfo"]["name"], "downdelving", "{r}");
        self.send_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    }

    /// Calls a tool; returns its text and whether it is an error. Panics on a
    /// JSON-RPC error.
    pub fn call(&mut self, tool: &str, arguments: Value) -> (String, bool) {
        let r = self.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        );
        let result = r
            .get("result")
            .unwrap_or_else(|| panic!("tools/call failed: {r}"));
        let text = result["content"][0]["text"].as_str().unwrap().to_string();
        (text, result["isError"].as_bool().unwrap())
    }

    pub fn look(&mut self) -> String {
        let (text, is_error) = self.call("look", json!({}));
        assert!(!is_error, "look failed: {text}");
        text
    }

    pub fn is_running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// How long [`open_ledger_when_free`] waits for another holder to let a
/// ledger copy go.
pub const LOCK_PATIENCE: Duration = Duration::from_secs(5);

/// Opens a ledger's two copies as `ledger::open` does, trying a copy that
/// is in use again until [`LOCK_PATIENCE`] runs out. A child process
/// another test is spawning shares every open file until its exec, the
/// ledger's locked copy among them, so a copy closed with no server
/// running can be held a moment longer. The twin of the unit tests' helper
/// in `src/test_support.rs`, which tests it.
pub fn open_ledger_when_free(
    primary: &Path,
    second: &Path,
) -> Result<ledger::Opened, ledger::LedgerError> {
    let deadline = Instant::now() + LOCK_PATIENCE;
    loop {
        match ledger::open(primary, second) {
            Err(e) if e.0.contains("in use by another process") && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(20));
            }
            opened => return opened,
        }
    }
}

/// A fresh directory on a device other than the scratch directory's, for
/// the ledger's second copy (RFD 0006 P32): `$DD_TEST_SECOND_DEVICE` if set,
/// else `/dev/shm`, a tmpfs on Linux. Where there is none (macOS, by
/// default) it says the test is skipped and gives `None`; in CI (`$CI` set,
/// as GitHub's runners set it) it panics instead, so that a skipped test is
/// never taken for a passing one.
pub fn second_device(tag: &str) -> Option<Second> {
    second_device_with(tag, |key| std::env::var_os(key))
}

/// [`second_device`], reading the environment through `env`, so that a
/// test can give it `CI` without setting the process's environment. The
/// one other place a test may say it skipped for want of a second device
/// is `src/test_support.rs`, its unit tests' twin (a test there holds
/// that).
pub fn second_device_with(
    tag: &str,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<Second> {
    let found = || -> Option<PathBuf> {
        let base = env("DD_TEST_SECOND_DEVICE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/dev/shm"));
        let here = fs::metadata(std::env::temp_dir()).ok()?.dev();
        if fs::metadata(&base).ok()?.dev() == here {
            return None;
        }
        let dir = base.join(format!(
            "dd-second-{tag}-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).ok()?;
        Some(dir)
    };
    match found() {
        Some(dir) => Some(Second(dir)),
        None => {
            assert!(
                env("CI").is_none(),
                "no directory on a second device in CI; this test must run there"
            );
            eprintln!(
                "skipped: no directory on a second device (set DD_TEST_SECOND_DEVICE, or run on Linux with /dev/shm)"
            );
            None
        }
    }
}

/// A directory on a second device, removed on drop.
pub struct Second(pub PathBuf);

impl Drop for Second {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The commit an allowlist snapshot names in tests.
pub const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// Writes an allowlist snapshot listing `did`, fetched at `fetched`, in the
/// form `crate::allowlist` defines, as the step 4 script will.
pub fn snapshot(s: &Scratch, name: &str, did: &str, fetched: u64) {
    snapshot_of(s, name, &[did], fetched);
}

/// [`snapshot`], listing every DID in `dids`.
pub fn snapshot_of(s: &Scratch, name: &str, dids: &[&str], fetched: u64) {
    let dir = s.data().join("allowlist");
    let snap = dir.join(name);
    fs::create_dir_all(&snap).unwrap();
    let list: String = dids
        .iter()
        .map(|did| {
            format!(
                "[[entry]]\ndid = \"{did}\"\nquote = \"This is my DID.\"\nwhere = \"owner record\"\nwhen = 2026-12-07\n"
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let terms = "The terms, version 1.\n";
    let mut manifest = format!("format = 1\ncommit = \"{COMMIT}\"\nfetched = {fetched}\n");
    for (file, text) in [("allowlist.toml", list.as_str()), ("terms-1.md", terms)] {
        fs::write(snap.join(file), text).unwrap();
        manifest.push_str(&format!(
            "\n[[file]]\nname = \"{file}\"\ncommit = \"{COMMIT}\"\nsha256 = \"{}\"\n",
            pass_hash(text)
        ));
    }
    fs::write(snap.join("snapshot.toml"), manifest).unwrap();
    let link = dir.join(".next");
    let _ = fs::remove_file(&link);
    symlink(name, &link).unwrap();
    fs::rename(&link, dir.join("current")).unwrap();
}

/// Returns a [`Second`] from the enclosing test, or returns from it, as
/// [`second_device`] says (it panics in CI instead).
#[macro_export]
macro_rules! second_device_or_skip {
    ($tag:expr) => {
        match common::second_device($tag) {
            Some(d) => d,
            None => return,
        }
    };
}

/// The served world's pass file's name in the data directory (RFD 0022 S6;
/// `crate::project_passes`).
pub const PROJECT_PASSES: &str = "project-passes.toml";

/// Writes `<data>/project-passes.toml`, mode 0600, declaring each
/// `(label, pass, not_after)` by the pass's hash only, made now by this
/// test's clock, as the reviewed script writes it (RFD 0022 S6). The pass
/// itself stays with the caller.
pub fn declare_passes(data: &Path, passes: &[(&str, &str, u64)]) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    declare_passes_issued(data, now, passes);
}

/// As [`declare_passes`], each pass made at `issued`, the time the server
/// holds its `not_after` to.
pub fn declare_passes_issued(data: &Path, issued: u64, passes: &[(&str, &str, u64)]) {
    let text: String = passes
        .iter()
        .map(|(label, pass, not_after)| {
            format!(
                "[[pass]]\nlabel = \"{label}\"\nhash = \"{}\"\nissued = {issued}\nnot_after = {not_after}\n",
                pass_hash(pass)
            )
        })
        .collect();
    let path = data.join(PROJECT_PASSES);
    let _ = fs::remove_file(&path);
    fs::write(&path, text).unwrap();
    fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

/// The data directory's ledger copy's records, in order, read without
/// opening or locking it.
pub fn ledger_records(data: &Path) -> Vec<Record> {
    ledger::check_unopened(&data.join("ledger"))
        .unwrap()
        .entries
        .into_iter()
        .flat_map(|e| e.records)
        .collect()
}

/// The identifier of the project account labelled `label` in the data
/// directory's ledger.
pub fn project_account(data: &Path, label: &str) -> String {
    ledger_records(data)
        .into_iter()
        .find_map(|r| match r {
            Record::Account {
                account, label: l, ..
            } if l == label => Some(account),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no project account {label}"))
}
