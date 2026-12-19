//! Crash-consistency test for the door's use log (RFD 0011 K3; RFD 0026
//! PL3): a kill loop over the real server, in the manner of the store's
//! (`crates/store/tests/crash.rs`), which tests *ordering and recovery* only.
//!
//! *What it shows.* That under a process kill at any point, the use log and
//! the store keep the order `crate::uselog` promises: `call`, then the
//! store's commit, then `outcome` (each synced before the next), so a kill
//! leaves a prefix of that order. Checked after every kill, with the server
//! dead and before it starts again:
//!
//! - *No change without its line* (a): the walker's stored place must be
//!   where the log's own `call`s take it. A call the log does not hold must
//!   have changed nothing, and a `call` with no `outcome` (the one in flight)
//!   may or may not have committed; a `call` whose `outcome` is `done` must
//!   have.
//! - *A prefix* (b): the file only grows, by appends; each run's records,
//!   in order, are a prefix of `start`, `open`, then `call` and `outcome`
//!   for each tool call sent, with the arguments sent; every call answered
//!   has both its records on disk, and its reply agrees with its `outcome`;
//!   no `outcome` comes without its `call`. Only a torn last line may be
//!   other than a whole record, and the next start must end it with a
//!   newline before writing anything.
//! - *A torn line is named* (c): a run's `start` says `after_torn_line`
//!   exactly when the log ended in a torn line as the run began, and the
//!   newline that ends it is on disk without that `start` only when a kill
//!   tore their one `write` at a page boundary just after the newline
//!   (server #83, #125).
//! - *The server reopens* (d): every run after a kill reaches an open door,
//!   and a last run after the loop serves a call and stops cleanly, with a
//!   `stop` that names no unanswered call and no open session.
//!
//! *What it does not show.* That any storage keeps what was synced across a
//! power loss (RFD 0026 PL1, "What is risked"). And a process kill leaves
//! the kernel's page cache intact, so a missing `fsync` does not show in
//! the plain kill loop; it shows in the same loop on LazyFS
//! ([`lazyfs_clear_cache`], Linux only), which drops everything unsynced
//! after each kill.
//!
//! *How.* The parent, this test, is the client. It writes a world of five
//! rooms in a ring (`east` and `west` from each) into a scratch directory,
//! runs the real `downdelving serve` on it, connects to the door's socket,
//! and sends `go` calls: mostly `east` or `west`, each of which commits a
//! move, and some `north`, which is refused and commits nothing. It keeps,
//! outside the process that is killed, what it sent and what was answered.
//!
//! *When it kills.* Each run's kill is armed on its progress, chosen at
//! random: one in eight a random wait after the server is started (during
//! its start, the store's recovery and the use log's torn-line repair); and
//! otherwise after one to eight answered calls, either at once, or with the
//! next call sent: at a random wait up to one and a half calls' time, the
//! moment `use.log` grows (its `call` record written), or a random wait of
//! up to a millisecond after the store's write-ahead log changes (its commit
//! being written and synced). Arming on the store's file matters: under a
//! process kill a record is safe once its `write` returns, so a `call`
//! record written after the commit (the order broken) is caught only by a
//! kill between the commit's write and the record's, which a wait at random
//! rarely hits and a kill on the commit hits most times.
//!
//! *Torn lines are mostly written, not caused.* A record is one `write`,
//! which a kill tears only on Linux and only where the record crosses a
//! page boundary of the file (server #125), so a kill seldom leaves one. So
//! after one kill in four the parent appends a strict prefix of a record,
//! synced, where a power cut part way through an append could leave one,
//! and the next start must name it (c), as it must name one a kill left.
//!
//! The store is read from a copy of its files after each kill, so its own
//! recovery is left to the next server, which may be killed during it.
//! No second device is needed: the server runs without the ledger.
//!
//! Every run prints its seed; set `DD_CRASH_SEED` to repeat one. The short
//! loop runs with every `cargo test`. Longer runs:
//!
//! ```text
//! DD_CRASH_ITERATIONS=1000 cargo test -p downdelving --test uselog_crash -- --ignored --exact kill_loop_long --nocapture
//! ```
//!
//! The LazyFS run needs a LazyFS mount; `scripts/lazyfs-crash-test.sh` sets
//! one up and runs it, weekly in the `crash` workflow.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime};

use common::{Scratch, Server, TIMEOUT};
use downdelving_store::{SqliteStore, Store};
use serde_json::{Value, json};

/// Rooms in the ring.
const ROOMS: u64 = 5;
/// The walker, as the store names it.
const WALKER: &str = "characters/walker";

// --- Randomness: splitmix64, seeded, so a failure can be repeated. ---

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        let mut r = Rng(seed ^ 0x75_73_65_6c_6f_67);
        r.next();
        r
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The seed: `DD_CRASH_SEED` if set, else from the clock.
fn seed() -> u64 {
    match std::env::var("DD_CRASH_SEED") {
        Ok(s) => {
            let s = s.trim();
            match s.strip_prefix("0x") {
                Some(h) => u64::from_str_radix(h, 16),
                None => s.parse(),
            }
            .expect("DD_CRASH_SEED is a number")
        }
        Err(_) => SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("clock")
            .as_nanos() as u64,
    }
}

// --- The world. ---

/// Replaces the scratch directory's world with the ring.
fn write_ring(world: &Path) {
    // Synced, so that LazyFS's dropping what is unsynced (see
    // `lazyfs_clear_cache`) leaves the world whole.
    let put = |path: PathBuf, text: &str| {
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.sync_all().unwrap();
    };
    let _ = fs::remove_dir_all(world);
    let places = world.join("areas/ring/places");
    fs::create_dir_all(&places).unwrap();
    fs::create_dir_all(world.join("characters")).unwrap();
    put(
        world.join("world.toml"),
        "# The use log's crash test: not canon.\nformat = 1\nstart = [\"areas/ring/places/r0\"]\nclock_scale = 1\n",
    );
    put(world.join("areas/ring/area.toml"), "name = \"Ring\"\n");
    put(
        world.join("characters/walker.md"),
        "+++\nname = \"Walker\"\n+++\n\nWalks the ring.\n",
    );
    for n in 0..ROOMS {
        let (east, west) = ((n + 1) % ROOMS, (n + ROOMS - 1) % ROOMS);
        put(
            places.join(format!("r{n}.md")),
            &format!(
                "+++\nname = \"Room {n}\"\n\n[[exits]]\nname = \"east\"\nto = \"areas/ring/places/r{east}\"\n\n[[exits]]\nname = \"west\"\nto = \"areas/ring/places/r{west}\"\n+++\n\nRoom {n} of the ring.\n"
            ),
        );
    }
}

/// Where `exit` from room `room` leads, or `None` if it is refused.
fn moved(room: u64, exit: &str) -> Option<u64> {
    match exit {
        "east" => Some((room + 1) % ROOMS),
        "west" => Some((room + ROOMS - 1) % ROOMS),
        _ => None,
    }
}

// --- The client. ---

/// One tool call the parent sent, and its reply if one came.
struct Sent {
    exit: &'static str,
    /// Whether it was carried out (`isError` false), and the room it named.
    reply: Option<(bool, String)>,
}

/// A connection to the door, its replies read on a thread as they come.
struct Conn {
    stream: UnixStream,
    lines: Receiver<String>,
    next_id: u64,
}

impl Conn {
    fn new(stream: UnixStream) -> Conn {
        let read = stream.try_clone().expect("clone the socket");
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(read).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Conn {
            stream,
            lines,
            next_id: 0,
        }
    }

    /// Sends a request; returns its id.
    fn send(&mut self, method: &str, params: Value) -> Result<u64, String> {
        let id = self.next_id;
        self.next_id += 1;
        let mut line =
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string();
        line.push('\n');
        self.stream
            .write_all(line.as_bytes())
            .map_err(|e| format!("cannot send to the door: {e}"))?;
        Ok(id)
    }

    fn send_go(&mut self, exit: &str) -> Result<u64, String> {
        self.send(
            "tools/call",
            json!({ "name": "go", "arguments": { "exit": exit } }),
        )
    }

    /// The reply to request `id`, within [`TIMEOUT`].
    fn reply(&mut self, id: u64) -> Result<Value, String> {
        let line = self
            .lines
            .recv_timeout(TIMEOUT)
            .map_err(|_| format!("no reply to request {id} within {TIMEOUT:?}"))?;
        let reply: Value = serde_json::from_str(&line)
            .map_err(|e| format!("a reply is not JSON ({e}): {line}"))?;
        if reply["id"] != json!(id) {
            return Err(format!("reply out of step, expected id {id}: {reply}"));
        }
        Ok(reply)
    }
}

/// A `tools/call` reply as (carried out, the room its text names).
fn read_go(reply: &Value) -> Result<(bool, String), String> {
    let result = reply
        .get("result")
        .ok_or_else(|| format!("tools/call failed: {reply}"))?;
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let room = text
        .lines()
        .find(|l| l.starts_with("Room "))
        .unwrap_or_default()
        .to_string();
    Ok((result["isError"] == json!(false), room))
}

// --- One run of the loop. ---

/// When a run's kill is armed, chosen at random for each run.
#[derive(Debug, Clone, Copy)]
enum Arm {
    /// A wait after the server is started.
    Start(Duration),
    /// The moment the last of the answered calls is answered.
    Answered,
    /// With the next call sent, a wait.
    Wait(Duration),
    /// With the next call sent, the moment `use.log` grows.
    LogGrows,
    /// With the next call sent, a wait after the store's write-ahead log
    /// changes.
    StoreWrites(Duration),
}

/// Counts of what a loop reached, printed at its end.
#[derive(Default, Debug)]
struct Stats {
    iterations: u64,
    killed_at_start: u64,
    killed_answered: u64,
    killed_after_wait: u64,
    killed_on_log: u64,
    killed_on_store: u64,
    /// Kills on a file's change where the change never came in time.
    arm_timeouts: u64,
    calls_answered: u64,
    /// Kills that left a `call` with no `outcome`, split by whether its
    /// move was in the store.
    unanswered_committed: u64,
    unanswered_not_committed: u64,
    /// Kills that left a sent call with no `call` record.
    sent_not_logged: u64,
    /// Kills that left an `outcome` not answered to the client.
    outcome_not_answered: u64,
    torn_written: u64,
    /// Records a kill left in part (see `check`).
    torn_by_kill: u64,
    /// Torn lines ended by a newline that a kill left without its `start`.
    torn_ended_unnamed: u64,
    /// Starts that named a torn line, the last run's included, so that
    /// `torn_written + torn_by_kill` is `torn_named + torn_ended_unnamed`
    /// at the loop's end.
    torn_named: u64,
}

/// What the parent knows between kills.
struct State {
    /// `use.log` as last checked (with any torn line the parent wrote).
    log: Vec<u8>,
    /// The walker's room in the store, as last checked.
    room: u64,
    /// The time one call takes, averaged.
    call_time: Duration,
}

fn use_log(s: &Scratch) -> PathBuf {
    s.data().join("use.log")
}

/// The store's write-ahead log's size and modification time, if it exists.
fn wal_stamp(s: &Scratch) -> Option<(u64, SystemTime)> {
    let m = fs::metadata(s.data().join("live.sqlite-wal")).ok()?;
    Some((m.len(), m.modified().ok()?))
}

fn log_len(s: &Scratch) -> u64 {
    fs::metadata(use_log(s)).map(|m| m.len()).unwrap_or(0)
}

/// Spins until `changed` holds or [`TIMEOUT`] passes; returns whether it held.
fn spin_until(mut changed: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if changed() {
            return true;
        }
        std::hint::spin_loop();
    }
    false
}

/// Picks an exit: mostly a move, sometimes one that is refused.
fn pick_exit(r: &mut Rng) -> &'static str {
    match r.below(10) {
        0 => "north",
        1..=5 => "east",
        _ => "west",
    }
}

/// Runs one server until it is killed as `arm` says, and returns what was
/// sent to it. Fails if the server does not reopen, ends by itself, or
/// answers out of step.
fn one_run(
    s: &Scratch,
    r: &mut Rng,
    st: &mut State,
    stats: &mut Stats,
) -> Result<Vec<Sent>, String> {
    let mut child = Server::spawn(s);
    let mut sent: Vec<Sent> = Vec::new();
    let call_us = st.call_time.as_micros() as u64;
    let arm = match r.below(8) {
        0 => Arm::Start(Duration::from_micros(r.below(200_000))),
        1 => Arm::Answered,
        2 => Arm::LogGrows,
        3 | 4 => Arm::StoreWrites(Duration::from_micros(r.below(1_000))),
        _ => Arm::Wait(Duration::from_micros(r.below(call_us * 3 / 2 + 1))),
    };
    let answered = 1 + r.below(8);
    let result = drive(s, &mut child, r, st, stats, arm, answered, &mut sent);
    child
        .kill()
        .map_err(|e| format!("cannot kill the server: {e}"))?;
    let status = child
        .wait()
        .map_err(|e| format!("cannot wait for the server: {e}"))?;
    let mut conn = result?;
    // Replies that came before the kill landed.
    if let Some(conn) = conn.as_mut() {
        while let Ok(line) = conn.lines.recv_timeout(Duration::from_millis(200)) {
            let reply: Value = serde_json::from_str(&line)
                .map_err(|e| format!("a reply is not JSON ({e}): {line}"))?;
            let id = reply["id"].as_u64().unwrap_or(0) as usize;
            match sent.get_mut(id.wrapping_sub(1)) {
                Some(call) if call.reply.is_none() => call.reply = Some(read_go(&reply)?),
                _ => return Err(format!("an unexpected reply: {reply}")),
            }
        }
    }
    if status.signal() != Some(9) {
        return Err(format!(
            "the server ended by itself ({status}), not by the kill:\n{}",
            s.server_log()
        ));
    }
    stats.calls_answered += sent.iter().filter(|c| c.reply.is_some()).count() as u64;
    Ok(sent)
}

/// The part of a run before the kill: waits for the door, connects, sends
/// calls, and returns when the kill is due, with the connection.
#[allow(clippy::too_many_arguments)]
fn drive(
    s: &Scratch,
    child: &mut Child,
    r: &mut Rng,
    st: &mut State,
    stats: &mut Stats,
    arm: Arm,
    answered: u64,
    sent: &mut Vec<Sent>,
) -> Result<Option<Conn>, String> {
    if let Arm::Start(wait) = arm {
        std::thread::sleep(wait);
        stats.killed_at_start += 1;
        return Ok(None);
    }
    // (d): the server reopens after the last kill.
    let deadline = Instant::now() + TIMEOUT;
    let stream = loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "the server did not reopen; it exited with {status}:\n{}",
                s.server_log()
            ));
        }
        if let Ok(stream) = UnixStream::connect(s.socket()) {
            break stream;
        }
        if Instant::now() > deadline {
            return Err(format!(
                "the server's door did not open within {TIMEOUT:?}:\n{}",
                s.server_log()
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut conn = Conn::new(stream);
    let id = conn.send(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "uselog-crash", "version": "0" }
        }),
    )?;
    conn.reply(id)?;
    for _ in 0..answered {
        let exit = pick_exit(r);
        let began = Instant::now();
        let id = conn.send_go(exit)?;
        sent.push(Sent { exit, reply: None });
        let reply = read_go(&conn.reply(id)?)?;
        sent.last_mut().expect("just pushed").reply = Some(reply);
        st.call_time = (st.call_time * 7 + began.elapsed()) / 8;
    }
    // The armed call always moves, so it commits.
    let exit = if r.below(2) == 0 { "east" } else { "west" };
    match arm {
        Arm::Start(_) => unreachable!("handled above"),
        Arm::Answered => stats.killed_answered += 1,
        Arm::Wait(wait) => {
            conn.send_go(exit)?;
            sent.push(Sent { exit, reply: None });
            std::thread::sleep(wait);
            stats.killed_after_wait += 1;
        }
        Arm::LogGrows => {
            let before = log_len(s);
            conn.send_go(exit)?;
            sent.push(Sent { exit, reply: None });
            if !spin_until(|| log_len(s) != before) {
                stats.arm_timeouts += 1;
            }
            stats.killed_on_log += 1;
        }
        Arm::StoreWrites(wait) => {
            let before = wal_stamp(s);
            conn.send_go(exit)?;
            sent.push(Sent { exit, reply: None });
            if !spin_until(|| wal_stamp(s) != before) {
                stats.arm_timeouts += 1;
            }
            let until = Instant::now() + wait;
            while Instant::now() < until {
                std::hint::spin_loop();
            }
            stats.killed_on_store += 1;
        }
    }
    Ok(Some(conn))
}

// --- The checks, with the server dead. ---

/// The walker's room in the store, read from a copy of its files, so that
/// the store's own recovery is left to the next server.
fn stored_room(s: &Scratch) -> Result<Option<u64>, String> {
    let db = s.data().join("live.sqlite");
    if !db.exists() {
        return Ok(None);
    }
    let copy = s.root.join("copy");
    let _ = fs::remove_dir_all(&copy);
    fs::create_dir_all(&copy).map_err(|e| e.to_string())?;
    for name in ["live.sqlite", "live.sqlite-wal"] {
        let from = s.data().join(name);
        if from.exists() {
            fs::copy(&from, copy.join(name)).map_err(|e| format!("copying {name}: {e}"))?;
        }
    }
    let state = SqliteStore::open(&copy.join("live.sqlite"))
        .and_then(|mut st| st.load())
        .map_err(|e| format!("the store does not open: {e}"))?;
    let Some(place) = state.positions.get(WALKER) else {
        return Ok(None);
    };
    place
        .strip_prefix("areas/ring/places/r")
        .and_then(|n| n.parse().ok())
        .map(Some)
        .ok_or_else(|| format!("the walker is in an unknown place {place:?}"))
}

/// Checks what the last run left, against what was sent to it; see the
/// module's documentation for (a) to (c). Updates `st`.
fn check(s: &Scratch, st: &mut State, sent: &[Sent], stats: &mut Stats) -> Result<(), String> {
    let now = match fs::read(use_log(s)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("cannot read use.log: {e}")),
    };
    // (b): the file only grows.
    if !now.starts_with(&st.log) {
        return Err(format!(
            "use.log changed other than by appending: it was {} bytes, now {}, and does not begin as it did",
            st.log.len(),
            now.len()
        ));
    }
    let mut added = &now[st.log.len()..];
    let torn = st.log.last().is_some_and(|&b| b != b'\n');
    if torn && !added.is_empty() {
        // (b), (c): a torn last line is ended before anything is written.
        if added[0] != b'\n' {
            return Err("a record was written onto the end of a torn line".into());
        }
        added = &added[1..];
        if added.is_empty() {
            // (c): the newline is written with the `start` that names the
            // torn line, in one `write`; only a kill that tears that write
            // at a page boundary just after the newline leaves it alone
            // (see below).
            if !at_page_boundary(&now) {
                return Err("a torn line was ended and no `start` names it".into());
            }
        }
    }
    let keep = added.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
    let (whole, tail) = added.split_at(keep);
    // A torn line ended by a newline whose `start` is not whole (the newline
    // alone, or a torn `start`) is ended, and no `start` names it.
    if torn && now.len() > st.log.len() && whole.is_empty() {
        stats.torn_ended_unnamed += 1;
    }
    // A kill can tear a record. On Linux a buffered `write` copies a page
    // at a time and stops between pages once a fatal signal is pending, so
    // a record that crosses a page boundary of the file can be left in part,
    // ending at that boundary (server #125). The next start must then name
    // it, as it names a line torn by a power cut (c); `tear` adds no second
    // torn piece, as the log no longer ends in a newline.
    if !tail.is_empty() {
        if !tail.starts_with(b"{") || !at_page_boundary(&now) {
            return Err(format!(
                "a kill tore a record other than at a page boundary, which one `write` should not allow: {:?}",
                String::from_utf8_lossy(tail)
            ));
        }
        stats.torn_by_kill += 1;
    }
    let mut records = Vec::new();
    for line in whole.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
        let r: Value = serde_json::from_slice(line).map_err(|e| {
            format!(
                "a line written by the run is not a record ({e}): {}",
                String::from_utf8_lossy(line)
            )
        })?;
        records.push(r);
    }

    let answered = sent.iter().filter(|c| c.reply.is_some()).count();
    let mut room = st.room;
    // Rooms the walker may be in after the run.
    let mut may_be = vec![room];
    if let Some(start) = records.first() {
        if start["event"] != "start" {
            return Err(format!("a run's first record is not `start`: {start}"));
        }
        // (c)
        let named = start.get("after_torn_line") == Some(&json!(true));
        if named != torn {
            return Err(format!(
                "the log {} in a torn line, and the next start says {start}",
                if torn { "ended" } else { "did not end" }
            ));
        }
        if named {
            stats.torn_named += 1;
        }
        let run = &start["run"];
        if let Some(r) = records.iter().find(|r| &r["run"] != run) {
            return Err(format!(
                "a record of another run in this run's records: {r}"
            ));
        }
        // (b): the run's records are a prefix of what was sent, in order.
        let mut want = vec![json!({ "event": "open", "session": 1 })];
        for (n, call) in sent.iter().enumerate() {
            let common = json!({ "session": 1, "call": n + 1, "tool": "go" });
            let mut c = common.clone();
            c["event"] = json!("call");
            c["arguments"] = json!({ "exit": call.exit });
            let mut o = common;
            o["event"] = json!("outcome");
            o["outcome"] = json!(if moved(0, call.exit).is_some() {
                "done"
            } else {
                "refused"
            });
            want.extend([c, o]);
        }
        let got = &records[1..];
        if got.len() > want.len() {
            return Err(format!(
                "the run wrote more than was sent: {} records after `start`, {} expected at most",
                got.len(),
                want.len()
            ));
        }
        for (n, (g, w)) in got.iter().zip(&want).enumerate() {
            let w = w.as_object().expect("an object");
            if let Some((k, v)) = w.iter().find(|(k, v)| g.get(k.as_str()) != Some(*v)) {
                return Err(format!(
                    "record {} after `start` is not as the order has it: {k} is {}, expected {v}; the record: {g}",
                    n + 1,
                    g.get(k.as_str()).unwrap_or(&Value::Null)
                ));
            }
        }
        // Every answered call has its `call` and `outcome` on disk.
        let needed = if sent.is_empty() { 0 } else { 1 + 2 * answered };
        if got.len() < needed {
            return Err(format!(
                "{answered} calls were answered, and the run's records after `start` stop at {}: an answered call's record is missing",
                got.len()
            ));
        }
        // (a): the walker goes where the log's calls take it. Replies
        // must agree with the log and the walk.
        for (n, call) in sent.iter().enumerate() {
            let logged = got.len() > 1 + 2 * n;
            let outcome = got.len() > 2 + 2 * n;
            let to = moved(room, call.exit);
            if let Some((done, named)) = &call.reply {
                let want_room = format!("Room {}", to.unwrap_or(room));
                if *done != to.is_some() || (*done && named != &want_room) {
                    return Err(format!(
                        "call {} (go {}) from room {room} was answered {} naming {named:?}",
                        n + 1,
                        call.exit,
                        if *done { "done" } else { "not done" }
                    ));
                }
            } else if outcome {
                stats.outcome_not_answered += 1;
            }
            match (logged, outcome) {
                (true, true) => {
                    room = to.unwrap_or(room);
                    may_be = vec![room];
                }
                (true, false) => {
                    may_be = vec![room, to.unwrap_or(room)];
                    break;
                }
                (false, _) => {
                    stats.sent_not_logged += 1;
                    break;
                }
            }
        }
    } else if !sent.is_empty() {
        return Err("calls were sent, and the run wrote no `start`".into());
    }
    match stored_room(s)? {
        Some(stored) if may_be.contains(&stored) => {
            if may_be.len() == 2 && may_be[0] != may_be[1] {
                if stored == may_be[1] {
                    stats.unanswered_committed += 1;
                } else {
                    stats.unanswered_not_committed += 1;
                }
            }
            st.room = stored;
        }
        // Killed before the world first placed the walker.
        None if records.is_empty() && st.room == 0 => {}
        stored => {
            return Err(format!(
                "the store holds the walker in room {stored:?}; the use log's calls allow only {may_be:?}: a change was committed without its `call` record, or an `outcome` was written before its commit"
            ));
        }
    }
    st.log = now;
    Ok(())
}

/// (c): every torn line, written or left by a kill, was named by the start
/// after it, unless a kill tore that start's `write` after the newline that
/// ends the torn line.
fn torn_lines_add_up(stats: &Stats) -> Result<(), String> {
    let torn = stats.torn_written + stats.torn_by_kill;
    if torn == stats.torn_named + stats.torn_ended_unnamed {
        Ok(())
    } else {
        Err(format!(
            "{torn} torn lines were written or left by kills, {} named and {} ended unnamed",
            stats.torn_named, stats.torn_ended_unnamed
        ))
    }
}

/// Whether the log ends where a kill can tear a `write`: at a multiple of
/// 4 KiB. Larger pages (16 or 64 KiB) are multiples of 4 KiB, so this holds
/// for them too.
fn at_page_boundary(log: &[u8]) -> bool {
    log.len().is_multiple_of(4096)
}

/// Appends a strict prefix of a record to `use.log`, synced, as a power cut
/// part way through an append may leave it. Not when the log ends torn
/// already, or does not exist. Returns whether it wrote one.
fn tear(s: &Scratch, st: &mut State, r: &mut Rng) -> Result<bool, String> {
    if st.log.is_empty() || st.log.last() != Some(&b'\n') {
        return Ok(false);
    }
    let record = json!({
        "event": "outcome", "session": 1, "call": 1, "tool": "go",
        "outcome": "done", "time": "2026-01-01T00:00:00.000Z", "run": "torn",
    })
    .to_string();
    let cut = 1 + r.below(record.len() as u64 - 1) as usize;
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(use_log(s))
        .map_err(|e| format!("cannot open use.log to tear it: {e}"))?;
    f.write_all(&record.as_bytes()[..cut])
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("cannot tear use.log: {e}"))?;
    st.log.extend_from_slice(&record.as_bytes()[..cut]);
    Ok(true)
}

/// After the loop: a server starts, serves one call, and stops cleanly on
/// SIGTERM, ending the log with a `stop` that lists nothing. A torn line it
/// names is counted in `stats`; nothing else of this run is, as it is not
/// killed.
fn last_run(s: &Scratch, st: &mut State, stats: &mut Stats) -> Result<(), String> {
    let mut server = Server {
        child: Server::spawn(s),
    };
    let mut r = Rng::new(0);
    let mut not_killed = Stats::default();
    let mut sent = Vec::new();
    // Arm::Answered with one call: drive stops after its reply.
    let conn = drive(
        s,
        &mut server.child,
        &mut r,
        st,
        &mut not_killed,
        Arm::Answered,
        1,
        &mut sent,
    )?;
    server.signal("TERM");
    if !server.wait_exit() {
        return Err(format!(
            "the last server did not stop cleanly:\n{}",
            s.server_log()
        ));
    }
    drop(conn);
    let log = fs::read(use_log(s)).map_err(|e| e.to_string())?;
    if !log.starts_with(&st.log) {
        return Err("use.log changed other than by appending".into());
    }
    let torn = st.log.last().is_some_and(|&b| b != b'\n');
    // (b), (c): a torn last line is ended before anything is written, as
    // `check` has it for every run in the loop.
    if torn && log.get(st.log.len()) != Some(&b'\n') {
        return Err("a record was written onto the end of a torn line".into());
    }
    let text = String::from_utf8_lossy(&log[st.log.len()..]);
    let records: Vec<Value> = text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).map_err(|e| format!("{e}: {l}")))
        .collect::<Result<_, _>>()?;
    let events: Vec<&str> = records
        .iter()
        .map(|r| r["event"].as_str().unwrap_or("?"))
        .collect();
    if events != ["start", "open", "call", "outcome", "close", "stop"] {
        return Err(format!("the last run's records are {events:?}"));
    }
    if (records[0].get("after_torn_line") == Some(&json!(true))) != torn {
        return Err(format!(
            "the log ended torn: {torn}; the last start says {}",
            records[0]
        ));
    }
    if torn {
        stats.torn_named += 1;
    }
    let stop = &records[5];
    if stop.get("unanswered_calls").is_some() || stop.get("open_sessions").is_some() {
        return Err(format!("the clean stop lists something: {stop}"));
    }
    let want = moved(st.room, sent[0].exit).unwrap_or(st.room);
    match stored_room(s)? {
        Some(room) if room == want => Ok(()),
        other => Err(format!(
            "after the last run the walker is in {other:?}, not {want}"
        )),
    }
}

/// Runs the loop with `iterations` kills in a scratch directory under
/// `base`, calling `after_kill` after each kill and before its check, and
/// panics with the seed and the kept directory if a check fails.
fn kill_loop_of(
    base: &Path,
    tag: &str,
    iterations: u64,
    after_kill: &mut dyn FnMut() -> Result<(), String>,
) -> Stats {
    let seed = seed();
    println!("use log crash test {tag}: seed {seed} (repeat with DD_CRASH_SEED={seed})");
    let s = Scratch::new_in(base, tag);
    write_ring(&s.world());
    let mut r = Rng::new(seed);
    let mut st = State {
        log: Vec::new(),
        room: 0,
        call_time: Duration::from_millis(10),
    };
    let mut stats = Stats::default();
    let mut outcome = Ok(());
    for k in 0..iterations {
        let step = one_run(&s, &mut r, &mut st, &mut stats)
            .and_then(|sent| after_kill().map(|()| sent))
            .and_then(|sent| check(&s, &mut st, &sent, &mut stats))
            .and_then(|()| {
                if r.below(4) == 0 && tear(&s, &mut st, &mut r)? {
                    stats.torn_written += 1;
                }
                Ok(())
            });
        if let Err(why) = step {
            outcome = Err(format!("kill {k}: {why}"));
            break;
        }
        stats.iterations += 1;
    }
    let outcome = outcome
        .and_then(|()| last_run(&s, &mut st, &mut stats).map_err(|w| format!("last run: {w}")));
    let outcome = outcome.and_then(|()| torn_lines_add_up(&stats));
    if let Err(why) = outcome {
        // Kept for a look: the scratch directory removes itself on drop.
        let kept = base.join(format!("dd-uselog-crash-{seed:x}"));
        let _ = fs::remove_dir_all(&kept);
        let _ = fs::rename(&s.root, &kept);
        panic!(
            "use log crash test {tag} failed with seed {seed} (repeat with DD_CRASH_SEED={seed}); files kept in {}:\n{why}\n{stats:?}",
            kept.display()
        );
    }
    println!("use log crash test {tag}: {stats:?}");
    assert!(
        stats.calls_answered > 0,
        "the workload never got going: {stats:?}"
    );
    stats
}

/// The kill loop, kept short for every `cargo test`.
#[test]
fn kill_loop() {
    let stats = kill_loop_of(&std::env::temp_dir(), "ulk", 30, &mut || Ok(()));
    assert_eq!(stats.iterations, 30);
}

/// The kill loop at length: `DD_CRASH_ITERATIONS` kills (500 if unset).
#[test]
#[ignore = "long; run by hand, and weekly"]
fn kill_loop_long() {
    let iterations = std::env::var("DD_CRASH_ITERATIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(500);
    let stats = kill_loop_of(&std::env::temp_dir(), "ulkl", iterations, &mut || Ok(()));
    assert_eq!(stats.iterations, iterations);
}

/// The same loop and checks with the data directory on LazyFS (Ramos et
/// al., VLDB 2024), a FUSE filesystem that keeps written data in its own
/// cache until it is synced. After each kill the parent has it drop that
/// cache (`lazyfs::clear-cache`), so whatever was written and not synced is
/// lost, as a power cut of the whole machine on flush-honouring storage
/// would lose it; then it checks, through the mount, as above.
///
/// What it adds to the kill loop: a record written and not synced before
/// its act (a missing `fsync`) shows here, as a commit without its `call`
/// record or an answered call without its records, and not there. What it
/// does not cover: a missing `fsync` of a directory, since LazyFS passes
/// creates, renames and unlinks straight to the disk beneath; nor any
/// device question. The world files are written synced (`write_ring`).
///
/// Needs `DD_LAZYFS_UL_DIR`, a directory on the mount; `DD_LAZYFS_UL_FIFO`,
/// its faults FIFO; and `DD_LAZYFS_UL_DONE_FIFO`, its
/// `fifo_path_completed`. Without them it is skipped. A mount of its own,
/// not the store's test's: LazyFS writes to its completion FIFO after each
/// command, and the store's test closes its reader when it ends.
/// `DD_CRASH_ITERATIONS` sets the kills (200 if unset).
/// `scripts/lazyfs-crash-test.sh` sets all this up.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs a LazyFS mount; see scripts/lazyfs-crash-test.sh"]
fn lazyfs_clear_cache() {
    let (Ok(dir), Ok(fifo), Ok(done)) = (
        std::env::var("DD_LAZYFS_UL_DIR"),
        std::env::var("DD_LAZYFS_UL_FIFO"),
        std::env::var("DD_LAZYFS_UL_DONE_FIFO"),
    ) else {
        println!("skipped: the DD_LAZYFS_UL_ variables are not all set");
        return;
    };
    let iterations = std::env::var("DD_CRASH_ITERATIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);
    // Every open, write and read of a FIFO is on a thread of its own and
    // waited for at most `WAIT`, so a LazyFS that has died fails the test
    // rather than hanging it. The completion FIFO is read for the whole run
    // by one thread, since closing it between commands would break LazyFS's
    // writes to it.
    const WAIT: Duration = Duration::from_secs(20);
    let (tx, answers) = mpsc::channel();
    std::thread::spawn(move || match fs::File::open(&done) {
        Ok(f) => {
            for line in BufReader::new(f).lines() {
                let end = line.is_err();
                if tx.send(line).is_err() || end {
                    break;
                }
            }
        }
        Err(e) => {
            let _ = tx.send(Err(e));
        }
    });
    let mut clear = || -> Result<(), String> {
        let (tx, sent) = mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let r = fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|mut f| f.write_all(b"lazyfs::clear-cache\n"));
            let _ = tx.send(r);
        });
        match sent.recv_timeout(WAIT) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(format!("cannot write {fifo}: {e}")),
            Err(_) => return Err(format!("LazyFS took no command on {fifo} within {WAIT:?}")),
        }
        match answers.recv_timeout(WAIT) {
            Ok(Ok(line)) if line.trim() == "finished::clear-cache" => Ok(()),
            Ok(Ok(line)) => Err(format!("LazyFS answered {line:?} to clear-cache")),
            Ok(Err(e)) => Err(format!("cannot read LazyFS's answer: {e}")),
            Err(_) => Err(format!("LazyFS did not answer clear-cache within {WAIT:?}")),
        }
    };
    let stats = kill_loop_of(Path::new(&dir), "ulz", iterations, &mut clear);
    assert_eq!(stats.iterations, iterations);
}

/// The torn ends `check` takes from a kill, on logs made by hand, since the
/// loop meets them only by a rare kill on Linux (server #125): a record
/// torn at a page boundary is counted and must be named by the next start;
/// one torn elsewhere, or not the start of a record, is refused; and so is
/// a torn line ended by a newline alone, unless the newline ends a page.
#[test]
fn check_takes_only_kill_tears_at_page_boundaries() {
    let s = Scratch::new("ulc");
    // A line that ends `pad` bytes short of a page, `\n` included.
    let line = |pad: usize| {
        let mut b = vec![b'x'; 4096 - pad - 1];
        b.push(b'\n');
        b
    };
    let run = |before: &[u8], added: &[u8]| {
        let mut st = State {
            log: before.to_vec(),
            room: 0,
            call_time: Duration::from_millis(10),
        };
        let mut stats = Stats::default();
        let mut now = before.to_vec();
        now.extend_from_slice(added);
        fs::write(use_log(&s), &now).unwrap();
        check(&s, &mut st, &[], &mut stats).map(|()| (stats, st.log == now))
    };

    let (stats, kept) = run(&line(7), br#"{"call""#).expect("a tear at a page boundary");
    assert_eq!((stats.torn_by_kill, kept), (1, true));
    let (stats, _) = run(&line(1), b"{").expect("a tear after the record's first byte");
    assert_eq!(stats.torn_by_kill, 1);
    assert!(
        run(&line(8), br#"{"call""#).is_err(),
        "a tear off a page boundary"
    );
    assert!(
        run(&line(7), b"garbage").is_err(),
        "a tail that is no record"
    );

    // A torn line, then a newline alone.
    let mut torn = line(0);
    torn.truncate(4095);
    let (stats, _) = run(&torn, b"\n").expect("a newline that ends a page");
    assert_eq!((stats.torn_ended_unnamed, stats.torn_by_kill), (1, 0));
    torn.truncate(4094);
    assert!(
        run(&torn, b"\n").is_err(),
        "a newline alone off a page boundary"
    );
    // The line torn before was named by nothing; the tally holds once it
    // is counted as torn.
    let tally = Stats {
        torn_written: 1,
        ..stats
    };
    assert_eq!(torn_lines_add_up(&tally), Ok(()));

    // A torn line, then the newline and part of a `start`, torn at a page
    // boundary: the old line is ended unnamed, and the new one is torn.
    let mut torn = line(0);
    torn.truncate(4096 - 8);
    let (stats, _) = run(&torn, b"\n{\"call\"").expect("a `start` torn at a page boundary");
    assert_eq!((stats.torn_ended_unnamed, stats.torn_by_kill), (1, 1));
    // The next start names the second.
    let tally = Stats {
        torn_written: 1,
        torn_named: 1,
        ..stats
    };
    assert_eq!(torn_lines_add_up(&tally), Ok(()));
    let unnamed_missed = Stats {
        torn_ended_unnamed: 0,
        ..tally
    };
    assert!(torn_lines_add_up(&unnamed_missed).is_err());
}
