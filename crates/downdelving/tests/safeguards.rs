//! The review's blocking points and the safeguards around the data directory:
//! every use is logged before it can take effect, a broken log shuts the
//! door, the world tree is read without following links or blocking, and the
//! files the server writes are owner-only.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::Duration;

use common::{Client, Scratch, Server, wait_exit, wait_for};
use downdelving_store::{SqliteStore, Store};
use serde_json::{Value, json};

const FIRST: &str = "areas/test/places/first";
const SECOND: &str = "areas/test/places/second";

fn stored(s: &Scratch) -> downdelving_store::LiveState {
    SqliteStore::open(&s.data().join("live.sqlite"))
        .unwrap()
        .load()
        .unwrap()
}

/// Moves `go` east and west through one raw connection, pipelined, and stops
/// the server with `signal` (TERM or KILL) once `after` moves have been
/// logged done, while the rest are being served. Every committed move
/// must have a logged call: the number of moves committed is at least the
/// number of logged successful outcomes and at most the number of logged
/// calls.
fn stop_during_moves(tag: &str, signal: &str, after: usize) {
    let s = Scratch::new(tag);
    let mut server = Server::start(&s);
    let mut stream = UnixStream::connect(s.socket()).unwrap();
    let reader = BufReader::new(stream.try_clone().unwrap());
    let drain = thread::spawn(move || reader.lines().count());
    let mut lines = String::new();
    for i in 0..2000 {
        let exit = if i % 2 == 0 { "east" } else { "west" };
        lines.push_str(
            &json!({"jsonrpc":"2.0","id":i,"method":"tools/call","params":{"name":"go","arguments":{"exit":exit}}})
                .to_string(),
        );
        lines.push('\n');
    }
    let writer = thread::spawn(move || {
        let _ = stream.write_all(lines.as_bytes());
    });
    wait_for("moves to be served", || {
        s.use_log_so_far()
            .iter()
            .filter(|e| e["outcome"] == "done")
            .count()
            >= after
    });
    server.signal(signal);
    server.wait_exit();
    let _ = writer.join();
    let _ = drain.join();

    let log = s.use_log();
    let is_go = |e: &&Value| e["tool"] == "go";
    // A call record: `event` is "call" (or, in a log with one line per call,
    // absent).
    let calls = log
        .iter()
        .filter(is_go)
        .filter(|e| e.get("event").is_none() || e["event"] == "call")
        .count();
    let done = log
        .iter()
        .filter(is_go)
        .filter(|e| e["outcome"] == "done")
        .count();
    assert!(
        done > 0,
        "no move was served before the signal; the test proves nothing"
    );
    let place = stored(&s).positions["characters/walker"].clone();
    let consistent = (done..=calls).any(|moves| {
        let expected = if moves % 2 == 0 { FIRST } else { SECOND };
        expected == place
    });
    assert!(
        consistent,
        "stored position {place} does not follow from the log: {done} moves logged done, {calls} calls logged"
    );
    if signal == "TERM" {
        a_clean_stop_leaves_nothing_open(&log);
    }
}

/// A clean stop must not look like a crash (issue 3): every call has its
/// outcome, every session its close, and `stop` names nothing unanswered.
fn a_clean_stop_leaves_nothing_open(log: &[Value]) {
    let of = |event: &str, key: &str| -> Vec<u64> {
        let mut v: Vec<u64> = log
            .iter()
            .filter(|e| e["event"] == event)
            .map(|e| e[key].as_u64().unwrap())
            .collect();
        v.sort_unstable();
        v
    };
    assert_eq!(of("call", "call"), of("outcome", "call"), "{log:?}");
    assert_eq!(of("open", "session"), of("close", "session"), "{log:?}");
    let last = log.last().unwrap();
    assert_eq!(last["event"], "stop", "{last}");
    assert!(last.get("unanswered_calls").is_none(), "{last}");
    assert!(last.get("open_sessions").is_none(), "{last}");
}

/// A poll of the use log while the server writes it leaves a last line that
/// has no newline yet for the next poll, rather than failing on it.
#[test]
fn a_use_log_line_still_being_written_is_left_for_the_next_poll() {
    let s = Scratch::new("partial");
    fs::write(
        s.data().join("use.log"),
        "{\"event\":\"open\",\"session\":1}\n{\"event\":\"ca",
    )
    .unwrap();
    let log = s.use_log_so_far();
    assert_eq!(log.len(), 1, "{log:?}");
    assert_eq!(log[0]["event"], "open");
}

#[test]
fn sigterm_never_leaves_a_move_unlogged() {
    for (i, after) in [1, 3, 6, 10].into_iter().enumerate() {
        stop_during_moves(&format!("term{i}"), "TERM", after);
    }
}

#[test]
fn sigkill_never_leaves_a_move_unlogged() {
    for (i, after) in [1, 3, 6, 10].into_iter().enumerate() {
        stop_during_moves(&format!("kill{i}"), "KILL", after);
    }
}

#[test]
fn a_use_log_that_is_not_a_regular_file_refuses_start() {
    let s = Scratch::new("devnull");
    std::os::unix::fs::symlink("/dev/null", s.data().join("use.log")).unwrap();
    let mut child = Server::spawn(&s);
    assert!(!wait_exit(&mut child), "the server must refuse to start");
    assert!(s.server_log().contains("use.log"), "{}", s.server_log());
    assert!(!s.socket().exists());
}

#[test]
fn a_fifo_in_the_world_never_hangs_a_reload() {
    let s = Scratch::new("fifo");
    let mut server = Server::start(&s);
    let mut c = Client::start(&s);
    let fifo = s.world().join("areas/test/places/pipe.md");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    server.signal("HUP");
    wait_for("the reload to be refused", || {
        s.server_log().contains("reload refused")
    });
    assert!(s.server_log().contains("areas/test/places/pipe.md"));
    assert!(c.look().starts_with("First Room"));

    // Later reloads still work, and SIGTERM still stops the server.
    fs::remove_file(&fifo).unwrap();
    s.edit_world(
        "areas/test/places/first.md",
        "A plain square room",
        "A mended room",
    );
    server.signal("HUP");
    wait_for("the next reload", || c.look().contains("A mended room"));
    server.signal("TERM");
    assert!(server.wait_exit());
}

#[test]
fn a_symlink_in_the_world_is_refused_by_check_and_serve() {
    let s = Scratch::new("link");
    let outside = s.root.join("outside.md");
    fs::write(&outside, "root:x:0:0:SECRETLINE\n").unwrap();
    std::os::unix::fs::symlink(&outside, s.world().join("areas/test/places/third.md")).unwrap();
    let out = std::process::Command::new(common::bin())
        .arg("check")
        .arg(s.world())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "{stdout}");
    assert!(
        stdout.contains("areas/test/places/third.md: is a symbolic link"),
        "{stdout}"
    );
    assert!(!stdout.contains("SECRETLINE"), "{stdout}");
    let mut child = Server::spawn(&s);
    assert!(!wait_exit(&mut child));
    assert!(!s.server_log().contains("SECRETLINE"));
}

#[test]
fn the_data_directory_is_created_owner_only() {
    let s = Scratch::without_data("create");
    let mut server = Server::start(&s);
    let mut c = Client::start(&s);
    c.look();
    server.signal("TERM");
    assert!(server.wait_exit());
    let mode = |p: &str| fs::metadata(s.data().join(p)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(""), 0o700);
    assert_eq!(mode("door"), 0o700);
    assert_eq!(mode("live.sqlite"), 0o600);
    assert_eq!(mode("use.log"), 0o600);
    for extra in ["live.sqlite-wal", "live.sqlite-shm"] {
        if s.data().join(extra).exists() {
            assert_eq!(mode(extra), 0o600, "{extra}");
        }
    }
}

#[test]
fn a_data_directory_open_to_others_is_refused() {
    let s = Scratch::new("open");
    fs::set_permissions(s.data(), fs::Permissions::from_mode(0o755)).unwrap();
    let mut child = Server::spawn(&s);
    assert!(!wait_exit(&mut child));
    assert!(s.server_log().contains("chmod 700"), "{}", s.server_log());
}

#[test]
fn an_existing_use_log_is_made_owner_only() {
    let s = Scratch::new("logmode");
    let log = s.data().join("use.log");
    fs::write(&log, "").unwrap();
    fs::set_permissions(&log, fs::Permissions::from_mode(0o666)).unwrap();
    let _server = Server::start(&s);
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn a_clean_stop_keeps_world_time() {
    let s = Scratch::new("clock");
    let mut server = Server::start(&s);
    let mut c = Client::start(&s);
    c.look();
    thread::sleep(Duration::from_millis(2100));
    server.signal("TERM");
    assert!(server.wait_exit());
    assert!(stored(&s).clock >= 2, "world time was not kept");
}

#[test]
fn connections_and_runs_are_logged() {
    let s = Scratch::new("runs");
    let mut server = Server::start(&s);
    let mut c = Client::start(&s);
    c.look();
    drop(c);
    server.kill();
    drop(server);
    let _server = Server::start(&s);
    let mut c = Client::start(&s);
    c.look();
    let log = s.use_log_so_far();
    let starts: Vec<&Value> = log.iter().filter(|e| e["event"] == "start").collect();
    assert_eq!(starts.len(), 2, "{log:?}");
    assert_ne!(starts[0]["run"], starts[1]["run"]);
    for e in &log {
        assert!(e["run"].is_string(), "every line names its run: {e}");
    }
    assert!(log.iter().any(|e| e["event"] == "open"));
    wait_for("the first connection's close to be logged", || {
        s.use_log_so_far().iter().any(|e| e["event"] == "close")
    });
}
