//! A scratch test instance through the MCP front door, end to end (RFD
//! 0023 U3 to U8; J1 to J5): made with `scripts/project-pass`, served with
//! the reviewed profile `deploy/scratch-agent.toml`, and played by two
//! project accounts through `connect --pass-file`, as an agent's harness
//! runs it (U5).
//!
//! The profile is used as reviewed but for one line: its `[ledger] second`
//! names his Lefford image (O3), which a test never touches, so the test's
//! copy names a root on a scratch second device instead
//! (`common::second_device`: a RAM disk, or `/dev/shm`). Its policy is
//! copied beside it byte for byte. The test is skipped where there is no
//! second device (but not in CI).
//!
//! What it shows:
//! - plain `serve` refuses the instance, changing nothing (U2, J1);
//! - the profile turns on the front door and nothing else: no milestone
//!   door, no porter's interface (U8; J5);
//! - each account attaches, plays and waits; neither can take the other's
//!   character, learn the other's account, or end the other's session, and
//!   each is refused alike (U1's reason for two accounts; U6);
//! - `door.log` names the project accounts only (U7);
//! - a rotated, a withdrawn and an expired pass are refused at the door,
//!   and a start declaring a pass past its `not_after` is refused (U3, U4);
//! - `connect` refuses a pass file others may read (U5);
//! - no pass is anywhere but its file, and no hash in any log (J3).
//!
//! No DID appears anywhere: a test instance never holds one (J2, J6).

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{Client, Scratch, Second, Server, bin, second_device, wait_exit, wait_for};
use downdelving_store::passes::pass_hash;
use serde_json::{Value, json};

/// What the reviewed profile names as the second copies' root (O3).
const LEFFORD_ROOT: &str = "second = \"/Volumes/dd-agent-ledger\"\n";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// One scratch instance, made from the profile.
struct Instance {
    s: Scratch,
    second: Second,
    /// The test's copy of the profile.
    profile: PathBuf,
}

impl Instance {
    fn path(&self) -> PathBuf {
        self.s.root.join("inst")
    }
    fn data(&self) -> PathBuf {
        self.path().join("data")
    }
    fn pass_file(&self, label: &str) -> PathBuf {
        self.path().join("pass").join(format!("{label}.pass"))
    }
    fn pass(&self, label: &str) -> String {
        fs::read_to_string(self.pass_file(label))
            .unwrap()
            .trim_end()
            .to_string()
    }
    fn own_file(&self) -> PathBuf {
        self.data().join("test-instance.toml")
    }
    fn log(&self) -> PathBuf {
        self.s.root.join("serve.log")
    }
    fn front(&self) -> PathBuf {
        self.data().join("mcp/mcp.sock")
    }

    /// Runs the pass script.
    fn script(&self, args: &[&str]) -> Output {
        let out = Command::new(repo().join("scripts/project-pass"))
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "project-pass {args:?}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn mode(&self, mode: &str, label: &str) -> Output {
        self.script(&[
            mode,
            "--instance",
            self.path().to_str().unwrap(),
            "--label",
            label,
        ])
    }

    fn spawn(&self, test_instance: bool) -> Child {
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log())
            .unwrap();
        let mut cmd = Command::new(bin());
        cmd.arg("serve")
            .arg("--world")
            .arg(self.s.world())
            .arg("--data")
            .arg(self.data())
            .arg("--config")
            .arg(&self.profile);
        if test_instance {
            cmd.arg("--test-instance");
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap()
    }

    /// `serve --test-instance` with the profile, once the front door
    /// accepts.
    fn serve(&self) -> Server {
        let mut child = self.spawn(true);
        wait_for("the front door", || {
            if let Ok(Some(status)) = child.try_wait() {
                panic!("server exited with {status}:\n{}", self.server_log());
            }
            UnixStream::connect(self.front()).is_ok()
        });
        Server { child }
    }

    fn server_log(&self) -> String {
        fs::read_to_string(self.log()).unwrap_or_default()
    }

    /// `connect --pass-file <file>`, as a harness starts it (U5).
    fn connect(&self, file: &Path, name: &str) -> Client {
        Client::start_front_at(&self.data(), file, &self.s.root.join(name))
    }

    fn entries(&self) -> Vec<Value> {
        fs::read_to_string(self.data().join("ledger"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// The project accounts' ids, by label, from their creation records.
    fn accounts(&self) -> BTreeMap<String, String> {
        self.entries()
            .iter()
            .flat_map(|e| e["records"].as_array().unwrap().clone())
            .filter(|r| r["kind"] == "account")
            .map(|r| {
                (
                    r["label"].as_str().unwrap().to_string(),
                    r["account"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }
}

fn stop(mut server: Server) {
    server.signal("TERM");
    assert!(server.wait_exit());
}

/// A request through `connect`, sent again a moment later if it was past
/// the door's rate (W22); the whole reply.
fn ask(c: &mut Client, method: &str, params: Value) -> Value {
    loop {
        let r = c.request(method, params.clone());
        let past_rate = r["error"]["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("Too many requests"));
        if !past_rate {
            return r;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// A tool through `connect`: the text of its result, and its outcome.
fn play(c: &mut Client, tool: &str, arguments: Value) -> (String, String) {
    let r = ask(
        c,
        "tools/call",
        json!({ "name": tool, "arguments": arguments }),
    );
    let result = &r["result"];
    let text = result["content"]
        .as_array()
        .unwrap_or_else(|| panic!("{tool}: {r}"))
        .iter()
        .map(|c| c["text"].as_str().unwrap().to_string())
        .collect();
    let outcome = result["structuredContent"]["outcome"]
        .as_str()
        .unwrap()
        .to_string();
    (text, outcome)
}

/// The error message of a reply, which must be an error.
fn error(r: &Value) -> String {
    r["error"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error: {r}"))
        .to_string()
}

/// A connect whose pass the door refuses: its first request is answered
/// with the door's refusal.
#[track_caller]
fn refused_at_the_door(c: &mut Client) {
    let r = c.request("initialize", json!({}));
    assert!(error(&r).starts_with("The door refused the pass in"), "{r}");
}

/// Every file under `dir`, by path relative to it, with its bytes. Sockets
/// are left out.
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
            if t.is_dir() {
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

/// Makes the instance: the profile's copy, a world with a second pooled
/// character, and `project-pass create` with accounts `a` and `b`.
fn make(tag: &str) -> Option<Instance> {
    let second = second_device(tag)?;
    let s = Scratch::new(tag);
    // A second pooled character, in this test's copy of the world only.
    fs::write(
        s.world().join("characters/wren.md"),
        "+++\nname = \"Wren\"\n+++\n\nA second test character.\n",
    )
    .unwrap();
    // The profile as reviewed, but for the second copies' root.
    let reviewed = fs::read_to_string(repo().join("deploy/scratch-agent.toml")).unwrap();
    assert_eq!(reviewed.matches(LEFFORD_ROOT).count(), 1, "{reviewed}");
    let ours = reviewed.replace(
        LEFFORD_ROOT,
        &format!("second = \"{}\"\n", second.0.display()),
    );
    let changed: Vec<_> = reviewed
        .lines()
        .zip(ours.lines())
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(changed.len(), 1);
    let deploy = s.root.join("deploy");
    fs::create_dir(&deploy).unwrap();
    let profile = deploy.join("scratch-agent.toml");
    fs::write(&profile, ours).unwrap();
    fs::copy(
        repo().join("deploy/scratch-agent.policy"),
        deploy.join("scratch-agent.policy"),
    )
    .unwrap();
    let inst = Instance { s, second, profile };
    inst.script(&[
        "create",
        "--instance",
        inst.path().to_str().unwrap(),
        "--profile",
        inst.profile.to_str().unwrap(),
        "--world",
        inst.s.world().to_str().unwrap(),
        "--server",
        bin(),
    ]);
    Some(inst)
}

#[test]
fn a_scratch_instance_through_the_front_door_with_two_project_accounts() {
    let Some(t) = make("ps") else {
        return;
    };
    let accounts = t.accounts();
    assert_eq!(accounts.len(), 2);
    let (acct_a, acct_b) = (accounts["a"].clone(), accounts["b"].clone());
    let mut passes = vec![t.pass("a"), t.pass("b")];

    // --- Plain `serve` refuses the instance, and changes nothing (U2, J1).
    let before = (tree(&t.path()), tree(&t.second.0));
    let mut child = t.spawn(false);
    assert!(!wait_exit(&mut child));
    assert!(
        t.server_log().contains("plain `serve` never"),
        "{}",
        t.server_log()
    );
    assert!(!t.front().exists());
    assert_eq!((tree(&t.path()), tree(&t.second.0)), before);

    // --- The profile turns on the front door and nothing else (U8; J5).
    let server = t.serve();
    assert!(!t.data().join("door/world.sock").exists());
    assert!(!t.data().join("porter").exists());
    assert!(!t.data().join("allowlist").exists());

    // --- Each account opens, and is told its opening with its first call.
    let mut a = t.connect(&t.pass_file("a"), "a.err");
    let mut b = t.connect(&t.pass_file("b"), "b.err");
    let mut said: Vec<String> = Vec::new();
    for c in [&mut a, &mut b] {
        c.initialize();
        let tools = ask(c, "tools/list", json!({}));
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("{tools}"))
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["look", "go", "attach", "detach", "wait"]);
        let (told, outcome) = play(c, "wait", json!({"timeout": 0}));
        assert_eq!(outcome, "done");
        assert!(told.contains("This session is unattached"), "{told}");
        // Unattached: in-character commands are refused; a bare attach
        // lists the pooled characters (U6).
        let (text, outcome) = play(c, "look", json!({}));
        assert_eq!(outcome, "refused");
        assert!(text.contains("unattached"), "{text}");
        let (text, outcome) = play(c, "attach", json!({}));
        assert_eq!(outcome, "refused");
        assert!(
            text.contains("characters/walker") && text.contains("characters/wren"),
            "{text}"
        );
        said.extend([told, text]);
    }

    // --- A takes Walker. B cannot, is told nothing of who holds it, and
    // takes Wren.
    let (text, outcome) = play(&mut a, "attach", json!({"character": "characters/walker"}));
    assert_eq!(outcome, "done", "{text}");
    assert!(text.contains("First Room"), "{text}");
    let (text, outcome) = play(&mut b, "attach", json!({"character": "characters/walker"}));
    assert_eq!(outcome, "refused", "{text}");
    assert!(text.contains("refused for this account"), "{text}");
    assert!(!text.contains("characters/walker"), "offered: {text}");
    said.push(text);
    let (text, outcome) = play(&mut b, "attach", json!({"character": "characters/wren"}));
    assert_eq!(outcome, "done", "{text}");
    said.push(text);

    // --- Both play, and each one's wait sees the other's character as the
    // world shows it, and nothing more (W16; 0012 F1).
    let (text, outcome) = play(&mut b, "go", json!({"exit": "east"}));
    assert_eq!(outcome, "done", "{text}");
    assert!(text.contains("Second Room"), "{text}");
    said.push(text);
    let (text, outcome) = play(&mut a, "go", json!({"exit": "east"}));
    assert_eq!(outcome, "done", "{text}");
    assert!(text.contains("Second Room"), "{text}");
    said.push(text);
    let (seen, _) = play(&mut b, "wait", json!({"timeout": 0}));
    assert!(seen.contains("Walker is here."), "{seen}");
    said.push(seen);
    let (text, outcome) = play(&mut a, "look", json!({}));
    assert_eq!(outcome, "done", "{text}");
    said.push(text);
    let (text, outcome) = play(&mut a, "wait", json!({"timeout": 1}));
    assert_eq!(outcome, "done");
    said.push(text);

    // --- Neither can act for the other: each detaches only its own, and
    // each is refused the other's held character alike (U1, U6).
    for c in [&mut a, &mut b] {
        let (text, outcome) = play(c, "detach", json!({}));
        assert_eq!(outcome, "done", "{text}");
        assert!(text.contains("This account holds it"), "{text}");
        said.push(text);
    }
    let (to_a, outcome) = play(&mut a, "attach", json!({"character": "characters/wren"}));
    assert_eq!(outcome, "refused", "{to_a}");
    let (to_b, outcome) = play(&mut b, "attach", json!({"character": "characters/walker"}));
    assert_eq!(outcome, "refused", "{to_b}");
    let swapped = to_a
        .replace("Wren", "\u{0}")
        .replace("Walker", "Wren")
        .replace('\u{0}', "Walker")
        .replace("characters/walker", "characters/wren");
    assert_eq!(swapped, to_b, "the refusals differ by account");
    said.extend([to_a, to_b]);
    for (c, character) in [(&mut a, "characters/walker"), (&mut b, "characters/wren")] {
        let (text, outcome) = play(c, "attach", json!({"character": character}));
        assert_eq!(outcome, "done", "{text}");
        said.push(text);
    }

    // --- A's session ending leaves B's playing: neither can end the
    // other's (U1).
    drop(a);
    let (text, outcome) = play(&mut b, "look", json!({}));
    assert_eq!(outcome, "done", "{text}");
    said.push(text);
    let (text, outcome) = play(&mut b, "wait", json!({"timeout": 0}));
    assert_eq!(outcome, "done", "{text}");
    said.push(text);
    drop(b);
    stop(server);

    // Nothing either session was told names an account, or a pass (U7;
    // 0012 F1).
    for text in &said {
        assert!(!text.contains("acct-"), "{text}");
        assert!(!text.contains("ddpass1_"), "{text}");
    }

    // --- The door's log names the project accounts, and only them (U7).
    let log = fs::read_to_string(t.data().join("door.log")).unwrap();
    for line in log.lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        if let Some(acct) = v.get("account") {
            let acct = acct.as_str().unwrap();
            assert!(acct == acct_a || acct == acct_b, "{line}");
        }
    }
    assert!(log.contains(&acct_a) && log.contains(&acct_b), "{log}");

    // --- Rotation (U4): A's old pass is refused at the door, the new one
    // opens.
    let old_a = t.s.root.join("old-a.pass");
    fs::copy(t.pass_file("a"), &old_a).unwrap();
    fs::set_permissions(&old_a, fs::Permissions::from_mode(0o600)).unwrap();
    t.mode("issue", "a");
    passes.push(t.pass("a"));
    assert_ne!(passes[0], passes[2]);
    let server = t.serve();
    refused_at_the_door(&mut t.connect(&old_a, "old-a.err"));
    let mut a = t.connect(&t.pass_file("a"), "a2.err");
    a.initialize();
    let (text, outcome) = play(&mut a, "wait", json!({"timeout": 0}));
    assert_eq!(outcome, "done", "{text}");
    // Walker is still A's to take back: the account, not the pass, holds
    // it.
    let (text, outcome) = play(&mut a, "attach", json!({"character": "characters/walker"}));
    assert_eq!(outcome, "done", "{text}");
    drop(a);
    stop(server);

    // --- Withdrawn (U4; ruling 10): B's pass is refused at the next start.
    t.mode("withdraw", "b");
    let server = t.serve();
    refused_at_the_door(&mut t.connect(&t.pass_file("b"), "b2.err"));
    stop(server);

    // --- Expired (U3): a new pass for B whose `not_after` is a few seconds
    // on. It opens, then the door ends its session and refuses it.
    t.mode("issue", "b");
    passes.push(t.pass("b"));
    let soon = now() + 6;
    let own = fs::read_to_string(t.own_file()).unwrap();
    let b_hash = pass_hash(&passes[3]);
    let at = own.find(&b_hash).unwrap();
    let na = at + own[at..].find("not_after = ").unwrap() + "not_after = ".len();
    let end = na + own[na..].find('\n').unwrap();
    let edited = format!("{}{soon}{}", &own[..na], &own[end..]);
    fs::remove_file(t.own_file()).unwrap();
    fs::write(t.own_file(), &edited).unwrap();
    fs::set_permissions(t.own_file(), fs::Permissions::from_mode(0o600)).unwrap();
    let server = t.serve();
    let record = t
        .entries()
        .iter()
        .flat_map(|e| e["records"].as_array().unwrap().clone())
        .find(|r| r["kind"] == "pass" && r["hash"] == b_hash.as_str())
        .unwrap();
    assert_eq!(record["expires"].as_u64(), Some(soon));
    let mut b = t.connect(&t.pass_file("b"), "b3.err");
    b.initialize();
    let (_, outcome) = play(&mut b, "wait", json!({"timeout": 0}));
    assert_eq!(outcome, "done");
    while now() <= soon {
        std::thread::sleep(Duration::from_millis(200));
    }
    let r = b.request("tools/call", json!({"name": "look", "arguments": {}}));
    assert!(error(&r).starts_with("This session has ended"), "{r}");
    drop(b);
    refused_at_the_door(&mut t.connect(&t.pass_file("b"), "b4.err"));
    stop(server);
    // And a start that still declares it, past its `not_after`, is refused,
    // changing nothing (U3 step 2).
    let before = (tree(&t.path()), tree(&t.second.0));
    let from = t.server_log().len();
    let mut child = t.spawn(true);
    assert!(!wait_exit(&mut child));
    assert!(!t.front().exists());
    assert_eq!((tree(&t.path()), tree(&t.second.0)), before);
    let said_at_start = t.server_log()[from..].to_string();
    assert!(!said_at_start.contains(&b_hash[..16]), "{said_at_start}");

    // --- `connect` refuses a pass file others may read (U5), and dials
    // nothing.
    let wide = t.s.root.join("wide.pass");
    fs::copy(t.pass_file("a"), &wide).unwrap();
    fs::set_permissions(&wide, fs::Permissions::from_mode(0o640)).unwrap();
    let out = Command::new(bin())
        .arg("connect")
        .arg("--data")
        .arg(t.data())
        .arg("--pass-file")
        .arg(&wide)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("mode 0640"), "{err}");
    fs::remove_file(&wide).unwrap();

    // --- No pass anywhere but its file, and no hash in any log (J3).
    let mut logs = vec![
        t.server_log(),
        fs::read_to_string(t.data().join("door.log")).unwrap(),
        fs::read_to_string(t.data().join("use.log")).unwrap_or_default(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ];
    for name in [
        "a.err",
        "b.err",
        "old-a.err",
        "a2.err",
        "b2.err",
        "b3.err",
        "b4.err",
    ] {
        logs.push(fs::read_to_string(t.s.root.join(name)).unwrap());
    }
    for text in &logs {
        assert!(!text.contains("ddpass1_"), "{text}");
        for p in &passes {
            let h = pass_hash(p);
            for i in 0..=56 {
                assert!(!text.contains(&h[i..i + 8]), "a hash fragment in:\n{text}");
            }
        }
    }
    for (path, bytes) in tree(&t.data())
        .into_iter()
        .chain(tree(&t.second.0))
        .chain([(PathBuf::from("profile"), fs::read(&t.profile).unwrap())])
    {
        let text = String::from_utf8_lossy(&bytes);
        for p in &passes {
            assert!(!text.contains(p.as_str()), "a pass in {}", path.display());
        }
        assert!(!text.contains("ddpass1_"), "{}", path.display());
    }

    // --- Deleted with the script, the instance and its second copy's own
    // directory are gone (U4; ruling 9).
    let genesis = t.entries()[0]["records"][0]["instance"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(t.second.0.join(&genesis).join("ledger").exists());
    t.script(&[
        "delete",
        "--instance",
        t.path().to_str().unwrap(),
        "--profile",
        t.profile.to_str().unwrap(),
    ]);
    assert!(!t.path().exists());
    assert!(!t.second.0.join(&genesis).exists());
}
