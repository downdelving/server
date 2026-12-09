//! Crash-consistency tests for the store and the ledger: step 1 of the
//! power-loss plan, which tests *ordering and recovery* only.
//!
//! *What these show.* RFD 0006 P20 (a): a killed process never leaves a
//! half-applied command. And the ordering half of P20 (b): if everything not
//! yet synced is lost at once, as a power cut on storage that honours a
//! flush would lose it, then every answered command is still there, nothing
//! is half applied, SQLite's `integrity_check` passes, the ledger replays to
//! what was written, and its two copies agree, or one is a valid prefix one
//! entry short that [`ledger::open`] catches up (RFD 0006 P32, A6).
//!
//! *What these do not show.* That any real storage honours a flush. Nothing
//! here cuts power to a device: a process kill leaves the kernel's page
//! cache intact, and LazyFS drops only its own cache of unsynced data, above
//! the real disk. Whether the drive, its bridge and its filesystem keep what
//! a flush was answered for is P20 (b)'s other half; that needs real power
//! cuts on the real hardware, which are not part of this step. Until it is
//! shown, P20 (b) says a power loss is treated as a damaged store (P25).
//!
//! *How.* A driver process opens the store and the ledger in a temporary
//! data directory, as `serve` does, and runs a stream of commands: store
//! commits ([`Store::commit`]) and ledger appends ([`ledger::Ledger::append`]),
//! chosen at random. After each returns it prints an acknowledgement on its
//! standard output, which this process (the parent) reads, so the record of
//! what was answered is kept outside the process that is killed. The parent
//! sends `SIGKILL` at a random moment, and then checks the files against a
//! model rebuilt from the seed: the store's state must be exactly that after
//! commands 1..=n, for some n no less than the last acknowledged and at most
//! one past the last the driver knew of (the command in flight); each ledger
//! copy must be exactly the model's first lines, with at most a torn tail of
//! the next, and hold every acknowledged entry. On some kills
//! the parent also opens both, which runs their recovery (WAL replay, the
//! ledger's torn-line cut and catch-up) and checks the result in full; on
//! the others it leaves recovery to the next driver, which may be killed
//! during it. The last iteration always checks in full.
//!
//! The driver is this test binary, run again with `crash::child`; no other
//! binary is built. Both copies of the ledger live in one temporary
//! directory, so they are opened with `open_copies`, which skips P32's
//! device check; that check is not what is tested here.
//!
//! No command today writes both the store and the ledger: the ledger holds
//! enrolments (RFD 0019 M14) and the store holds positions, the clock and
//! holds, and nothing about passes is in SQLite ([`crate::passes`]). So
//! "ledger replay equals the SQLite state" is checked as two halves, each
//! against the model: the store's state, and the ledger replayed through
//! [`Enrolment::start`]. When a command that writes both arrives (P32's
//! deaths and crossings), this checker must also compare the two.
//!
//! *Alone, never beside other tests.* Every test here is `#[ignore]` and is
//! run by name, so that it is the only test in its process. Starting a
//! process copies the parent's open files into the child until it execs,
//! and with them a hold on any ledger copy another test has locked; a test
//! that closes and at once reopens its ledger then finds it "in use by
//! another process". The short kill loop is run that way by
//! `tests/crash.rs`, with every `cargo test`.
//!
//! Every run prints its seed; set `DD_CRASH_SEED` to repeat one. Longer
//! runs:
//!
//! ```text
//! DD_CRASH_ITERATIONS=1000 cargo test -p downdelving-store -- --ignored --exact crash::kill_loop_long --nocapture
//! ```
//!
//! The LazyFS run is Linux only and needs a LazyFS mount; see
//! `scripts/lazyfs-crash-test.sh`, which sets one up and runs it.
//!
//! Not done here, and the next step: dm-log-writes, which records every
//! write and flush at the block layer and replays each flush point through
//! recovery, so that every state a flush-honouring device could be left in
//! is checked, not a random sample.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::enrolment::Enrolment;
use crate::ledger::{self, Entry, GENESIS, PASS_HASH_FN, Record};
use crate::passes::Lookup;
use crate::{Change, Hold, LiveState, SqliteStore, Store};

/// The environment variables the driver is run with.
const CHILD_DIR: &str = "DD_CRASH_CHILD_DIR";
const CHILD_SEED: &str = "DD_CRASH_CHILD_SEED";
const CHILD_RUN: &str = "DD_CRASH_CHILD_RUN";

/// What the driver prints before each acknowledgement, so that it can be
/// found among the test harness's own output.
const ACK: &str = "@@ack ";
/// What the driver prints once the store and the ledger are open, with the
/// store's last command and the ledger's number of entries as it found them.
const OPENED: &str = "@@opened";

/// The time of ledger entry 0; entry `j` is written at `TIME0 + j`.
const TIME0: u64 = 1_765_000_000;

// --- Randomness: splitmix64, seeded, so a failure can be repeated. ---

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed)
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

/// A stream of randomness for one purpose and index, from the seed.
fn stream(seed: u64, purpose: u64, index: u64) -> Rng {
    let mut r = Rng::new(seed ^ purpose.wrapping_mul(0x2545_f491_4f6c_dd1d));
    r.0 ^= index.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    r.next();
    r
}

const STORE_CMD: u64 = 1;
const LEDGER_CMD: u64 = 2;
const RUN: u64 = 3;

// --- The workload, a pure function of the seed. ---

/// Store command `i` (from 1). Every command sets the clock to `i` and
/// `characters/last` to `cmd-i`, and changes several other rows, so a
/// command applied in part shows. One in eight is large, spanning many
/// pages, so that a write torn between pages shows too.
fn store_command(seed: u64, i: u64) -> Change {
    let mut r = stream(seed, STORE_CMD, i);
    let mut positions = vec![("characters/last".to_string(), format!("cmd-{i}"))];
    for _ in 0..1 + r.below(4) {
        let c = r.below(8);
        positions.push((
            format!("characters/c{c}"),
            format!("areas/a/places/p{}-{i}", r.below(50)),
        ));
    }
    if r.below(8) == 0 {
        for k in 0..150 {
            positions.push((
                format!("characters/b{k:03}"),
                format!("areas/big/places/{i}-{k}-{}", "x".repeat(48)),
            ));
        }
    }
    let mut holds = Vec::new();
    for _ in 0..r.below(3) {
        let c = format!("characters/h{}", r.below(4));
        let hold = match r.below(3) {
            0 => None,
            1 => Some(Hold {
                account: format!("acct-s{i}"),
                away_since: None,
            }),
            _ => Some(Hold {
                account: format!("acct-s{i}"),
                away_since: Some(i),
            }),
        };
        holds.push((c, hold));
    }
    Change {
        clock: i,
        positions,
        holds,
    }
}

fn apply(state: &mut LiveState, change: &Change) {
    state.clock = change.clock;
    for (c, p) in &change.positions {
        state.positions.insert(c.clone(), p.clone());
    }
    for (c, h) in &change.holds {
        match h {
            Some(h) => {
                state.holds.insert(c.clone(), h.clone());
            }
            None => {
                state.holds.remove(c);
            }
        }
    }
}

/// Lowercase hex of SHA-256 over the seed, a tag and `j`.
fn digest(seed: u64, tag: &str, j: u64) -> String {
    Sha256::digest(format!("{seed}:{tag}:{j}").as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn account(j: u64) -> String {
    format!("acct-l{j}")
}

/// A `did:plc` in its one form, distinct for each `j`.
fn did(seed: u64, j: u64) -> String {
    const B32: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let d = digest(seed, "did", j);
    let id: String = d
        .bytes()
        .take(24)
        .map(|b| char::from(B32[usize::from(b) % 32]))
        .collect();
    format!("did:plc:{id}")
}

fn pass_hash(seed: u64, j: u64) -> String {
    digest(seed, "pass", j)
}

/// Whether ledger entry `j` revokes entry `j - 1`'s pass.
fn revokes_previous(seed: u64, j: u64) -> bool {
    j > 0 && stream(seed, LEDGER_CMD, j).below(4) == 0
}

/// Ledger entry `j`'s records (from 0): an enrolment as `admit` writes it,
/// sometimes with a revocation of the pass before.
fn ledger_records(seed: u64, j: u64) -> Vec<Record> {
    let mut records = vec![
        Record::Binding {
            account: account(j),
            did: did(seed, j),
        },
        Record::Acceptance {
            account: account(j),
            terms: "1".into(),
        },
        Record::Pass {
            account: account(j),
            hash_fn: PASS_HASH_FN.into(),
            hash: pass_hash(seed, j),
            terms: "1".into(),
            expires: TIME0 + 1_000_000,
        },
    ];
    if revokes_previous(seed, j) {
        records.push(Record::Revocation {
            hash_fn: PASS_HASH_FN.into(),
            hash: pass_hash(seed, j - 1),
        });
    }
    records
}

/// What the parent expects, built up as far as it has needed.
struct Model {
    seed: u64,
    /// The store's state after commands `1..=store.clock`.
    store: LiveState,
    /// Each ledger entry's line, without its newline.
    lines: Vec<String>,
}

impl Model {
    fn new(seed: u64) -> Model {
        Model {
            seed,
            store: LiveState::default(),
            lines: Vec::new(),
        }
    }

    /// The store's state after commands `1..=i`. `i` never goes back: a
    /// store that did would already have failed the check.
    fn store_at(&mut self, i: u64) -> &LiveState {
        while self.store.clock < i {
            let next = store_command(self.seed, self.store.clock + 1);
            apply(&mut self.store, &next);
        }
        &self.store
    }

    /// The first `n` ledger lines.
    fn lines(&mut self, n: usize) -> &[String] {
        while self.lines.len() < n {
            let j = self.lines.len() as u64;
            let prev: String = match self.lines.last() {
                Some(l) => serde_json::from_str::<Entry>(l).expect("model line").sum,
                None => GENESIS.to_string(),
            };
            let records = ledger_records(self.seed, j);
            let time = TIME0 + j;
            let sum = ledger::checksum(&prev, j, time, &records);
            let entry = Entry {
                seq: j,
                time,
                records,
                sum,
            };
            self.lines
                .push(serde_json::to_string(&entry).expect("entry serializes"));
        }
        &self.lines[..n]
    }
}

// --- The driver. ---

struct Paths {
    store: PathBuf,
    primary: PathBuf,
    second: PathBuf,
}

fn paths(dir: &Path) -> Paths {
    Paths {
        store: dir.join("data/live.sqlite"),
        primary: dir.join("data/ledger"),
        second: dir.join("second/ledger"),
    }
}

/// The driver: run again by the parent as `crash::child`, with the data
/// directory, the seed and its run number in the environment. Without
/// them, as in `cargo test -- --ignored`, it does nothing.
#[test]
#[ignore = "the crash tests' driver, run by them as a separate process"]
fn child() {
    let (Ok(dir), Ok(seed), Ok(run)) = (
        std::env::var(CHILD_DIR),
        std::env::var(CHILD_SEED),
        std::env::var(CHILD_RUN),
    ) else {
        return;
    };
    let seed: u64 = seed.parse().expect("seed");
    let run: u64 = run.parse().expect("run");
    let p = paths(Path::new(&dir));
    let mut store = SqliteStore::open(&p.store).expect("store opens");
    let mut i = store.load().expect("store loads").clock;
    let opened = ledger::open_copies(&p.primary, &p.second).expect("ledger opens");
    let mut j = opened.entries.len() as u64;
    let mut ledger = opened.ledger;
    let mut out = std::io::stdout().lock();
    let mut r = stream(seed, RUN, run);
    writeln!(out, "\n{OPENED} S {i} L {j}").expect("stdout");
    out.flush().expect("stdout");
    loop {
        if r.below(10) < 7 {
            i += 1;
            store
                .commit(&store_command(seed, i))
                .expect("store commits");
            writeln!(out, "\n{ACK}S {i}").expect("stdout");
        } else {
            let entry = ledger
                .append(TIME0 + j, ledger_records(seed, j))
                .expect("ledger appends");
            assert_eq!(entry.seq, j, "the ledger numbered an entry unexpectedly");
            writeln!(out, "\n{ACK}L {j}").expect("stdout");
            j += 1;
        }
        out.flush().expect("stdout");
    }
}

// --- The parent. ---

/// What has been acknowledged, by every driver so far, and what the last
/// driver knew of. A driver killed after a commit and before its
/// acknowledgement leaves a command that is durable and unacknowledged; the
/// next driver finds it and goes on from it. So unacknowledged commands can
/// add up across kills, but the files never hold more than one command past
/// what the last driver knew of.
#[derive(Default)]
struct Acked {
    /// The last store command acknowledged (the clock it set), or 0.
    store: u64,
    /// The number of ledger entries acknowledged.
    ledger: usize,
    /// The last store command the last driver found or acknowledged.
    known_store: u64,
    /// The number of ledger entries the last driver found or acknowledged.
    known_ledger: usize,
}

#[derive(Default, Debug)]
struct Stats {
    iterations: u64,
    killed_before_open: u64,
    full_checks: u64,
    ledger_catch_ups: u64,
    torn_tails: u64,
    unacked_store: u64,
    unacked_ledger: u64,
}

/// How to run a loop.
struct Plan<'a> {
    iterations: u64,
    /// The longest wait before a kill.
    max_wait: Duration,
    /// Called after each kill, before the check: LazyFS drops what is
    /// unsynced here.
    after_kill: &'a mut dyn FnMut() -> Result<(), String>,
}

/// A working directory, removed unless the test failed.
struct Work {
    dir: PathBuf,
    keep: bool,
}

impl Work {
    fn new(base: &Path, tag: &str, seed: u64) -> Work {
        let dir = base.join(format!("dd-crash-{tag}-{}-{seed:x}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).expect("data dir");
        fs::create_dir_all(dir.join("second")).expect("second dir");
        Work { dir, keep: false }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.dir);
        }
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
        Err(_) => std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos() as u64,
    }
}

/// Runs a kill loop in a fresh directory under `base`, and panics with the
/// seed and the kept directory if any check fails.
fn run_kill_loop(base: &Path, tag: &str, plan: Plan<'_>) -> Stats {
    let seed = seed();
    println!("crash test {tag}: seed {seed} (repeat with DD_CRASH_SEED={seed})");
    let mut work = Work::new(base, tag, seed);
    match run(&work.dir, seed, plan) {
        Ok(stats) => {
            println!("crash test {tag}: {stats:?}");
            stats
        }
        Err(why) => {
            work.keep = true;
            panic!(
                "crash test {tag} failed with seed {seed} (repeat with DD_CRASH_SEED={seed}); files kept in {}:\n{why}",
                work.dir.display()
            );
        }
    }
}

fn run(dir: &Path, seed: u64, plan: Plan<'_>) -> Result<Stats, String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut model = Model::new(seed);
    let mut acked = Acked::default();
    let mut stats = Stats::default();
    let mut r = stream(seed, RUN, u64::MAX);
    for k in 0..plan.iterations {
        let at = |why: String| format!("iteration {k}: {why}");
        let mut child = Command::new(&exe)
            .args([
                "--exact",
                "crash::child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_DIR, dir)
            .env(CHILD_SEED, seed.to_string())
            .env(CHILD_RUN, k.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| at(format!("cannot start the driver: {e}")))?;
        // A quarter of kills land early, during start and recovery.
        let max = plan.max_wait.as_micros() as u64;
        let wait = if r.below(4) == 0 {
            r.below(max / 10 + 1)
        } else {
            r.below(max + 1)
        };
        let started = Instant::now();
        std::thread::sleep(Duration::from_micros(wait));
        child
            .kill()
            .map_err(|e| at(format!("cannot kill the driver: {e}")))?;
        let out = child
            .wait_with_output()
            .map_err(|e| at(format!("cannot wait for the driver: {e}")))?;
        {
            use std::os::unix::process::ExitStatusExt;
            if out.status.signal() != Some(9) {
                return Err(at(format!(
                    "the driver ended by itself ({}) after {:?}, not by the kill:\n{}",
                    out.status,
                    started.elapsed(),
                    String::from_utf8_lossy(&out.stderr)
                )));
            }
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut opened = false;
        for line in text.lines() {
            if let Some(p) = line.find(OPENED) {
                opened = true;
                let found = &line[p + OPENED.len()..];
                let parsed = match found.split_whitespace().collect::<Vec<_>>()[..] {
                    ["S", i, "L", j] => i.parse::<u64>().ok().zip(j.parse::<usize>().ok()),
                    _ => None,
                };
                let Some((i, j)) = parsed else {
                    return Err(at(format!("unreadable start line {found:?}")));
                };
                if i < acked.store || i > acked.known_store + 1 {
                    return Err(at(format!(
                        "the driver found the store at command {i}; {} were acknowledged and {} known",
                        acked.store, acked.known_store
                    )));
                }
                if j < acked.ledger || j > acked.known_ledger + 1 {
                    return Err(at(format!(
                        "the driver found {j} ledger entries; {} were acknowledged and {} known",
                        acked.ledger, acked.known_ledger
                    )));
                }
                (acked.known_store, acked.known_ledger) = (i, j);
                continue;
            }
            let Some(p) = line.find(ACK) else { continue };
            let ack = &line[p + ACK.len()..];
            let bad = || at(format!("unreadable acknowledgement {ack:?}"));
            match ack.split_once(' ') {
                Some(("S", n)) => {
                    let n: u64 = n.trim().parse().map_err(|_| bad())?;
                    if n != acked.known_store + 1 {
                        return Err(at(format!(
                            "store command {n} acknowledged after {}",
                            acked.known_store
                        )));
                    }
                    (acked.store, acked.known_store) = (n, n);
                }
                Some(("L", n)) => {
                    let n: usize = n.trim().parse().map_err(|_| bad())?;
                    if n != acked.known_ledger {
                        return Err(at(format!(
                            "ledger entry {n} acknowledged when {} were known",
                            acked.known_ledger
                        )));
                    }
                    (acked.ledger, acked.known_ledger) = (n + 1, n + 1);
                }
                _ => return Err(bad()),
            }
        }
        if !opened {
            stats.killed_before_open += 1;
        }
        (plan.after_kill)().map_err(at)?;
        check_files(dir, &mut model, &acked, &mut stats).map_err(at)?;
        if k + 1 == plan.iterations || r.below(2) == 0 {
            check_recovered(dir, &mut model, &acked, &mut stats).map_err(at)?;
            stats.full_checks += 1;
        }
        stats.iterations += 1;
    }
    if acked.store == 0 || acked.ledger == 0 {
        return Err(format!(
            "the workload never got going: {} store commands and {} ledger entries acknowledged",
            acked.store, acked.ledger
        ));
    }
    Ok(stats)
}

fn read_or_empty(path: &Path) -> Result<Vec<u8>, String> {
    match fs::read(path) {
        Ok(b) => Ok(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// One copy, against the model: its whole lines must be the model's first
/// lines, and anything after the last newline a strict prefix of the next.
/// Returns the number of whole lines and whether there is a torn tail.
fn check_copy(name: &str, text: &[u8], model: &mut Model) -> Result<(usize, bool), String> {
    let keep = text.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
    let (whole, tail) = text.split_at(keep);
    let got: Vec<&[u8]> = if whole.is_empty() {
        Vec::new()
    } else {
        whole[..whole.len() - 1].split(|&b| b == b'\n').collect()
    };
    let want = model.lines(got.len() + 1);
    for (n, line) in got.iter().enumerate() {
        if *line != want[n].as_bytes() {
            return Err(format!(
                "{name}: line {} is not entry {n} as written",
                n + 1
            ));
        }
    }
    let next = want[got.len()].as_bytes();
    if !tail.is_empty() && !(tail.len() < next.len() && next.starts_with(tail)) {
        return Err(format!(
            "{name}: after {} whole lines it ends in {} bytes that are not the start of entry {}",
            got.len(),
            tail.len(),
            got.len()
        ));
    }
    Ok((got.len(), !tail.is_empty()))
}

/// Checks the ledger's files as the kill left them, changing nothing.
fn check_files(
    dir: &Path,
    model: &mut Model,
    acked: &Acked,
    stats: &mut Stats,
) -> Result<(), String> {
    let p = paths(dir);
    let (k0, torn0) = check_copy(
        "the data directory's copy",
        &read_or_empty(&p.primary)?,
        model,
    )?;
    let (k1, torn1) = check_copy("the second copy", &read_or_empty(&p.second)?, model)?;
    if k0.min(k1) < acked.ledger {
        return Err(format!(
            "an acknowledged ledger entry is missing: {} acknowledged, the copies hold {k0} and {k1}",
            acked.ledger
        ));
    }
    if k0.max(k1) > acked.known_ledger + 1 {
        return Err(format!(
            "the ledger holds more than one entry past what the driver knew of: {} known, the copies hold {k0} and {k1}",
            acked.known_ledger
        ));
    }
    if torn0 || torn1 {
        stats.torn_tails += 1;
    }
    Ok(())
}

/// Opens the store and the ledger, as the driver would, running their
/// recovery, and checks what they hold.
fn check_recovered(
    dir: &Path,
    model: &mut Model,
    acked: &Acked,
    stats: &mut Stats,
) -> Result<(), String> {
    let p = paths(dir);

    let mut store = SqliteStore::open(&p.store).map_err(|e| format!("store: {e}"))?;
    let integrity: String = store
        .conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|e| format!("integrity_check: {e}"))?;
    if integrity != "ok" {
        return Err(format!("integrity_check: {integrity}"));
    }
    let state = store.load().map_err(|e| format!("store: {e}"))?;
    drop(store);
    if state.clock < acked.store {
        return Err(format!(
            "an acknowledged store command is missing: {} acknowledged, the store is at {}",
            acked.store, state.clock
        ));
    }
    if state.clock > acked.known_store + 1 {
        return Err(format!(
            "the store holds more than one command past what the driver knew of: {} known, the store is at {}",
            acked.known_store, state.clock
        ));
    }
    if state.clock > acked.store {
        stats.unacked_store += 1;
    }
    if model.store.clock > state.clock {
        return Err(format!(
            "the store went back from command {} to {}",
            model.store.clock, state.clock
        ));
    }
    let want = model.store_at(state.clock);
    if &state != want {
        return Err(format!(
            "the store at command {} is not commands 1..={} applied whole: {}",
            state.clock,
            state.clock,
            diff(want, &state)
        ));
    }

    let before = [read_or_empty(&p.primary)?, read_or_empty(&p.second)?];
    let opened = ledger::open_copies(&p.primary, &p.second).map_err(|e| format!("ledger: {e}"))?;
    let n = opened.entries.len();
    if n < acked.ledger || n > acked.known_ledger + 1 {
        return Err(format!(
            "the ledger opened with {n} entries; {} were acknowledged and {} known",
            acked.ledger, acked.known_ledger
        ));
    }
    if n > acked.ledger {
        stats.unacked_ledger += 1;
    }
    let lines = model.lines(n);
    for (e, line) in opened.entries.iter().zip(lines) {
        let got = serde_json::to_string(e).map_err(|e| e.to_string())?;
        if &got != line {
            return Err(format!(
                "ledger entry {} replays unlike it was written",
                e.seq
            ));
        }
    }
    if opened.notes.iter().any(|n| n.contains("caught up")) {
        stats.ledger_catch_ups += 1;
    }
    let mut whole = String::new();
    for l in lines {
        whole.push_str(l);
        whole.push('\n');
    }
    for (path, was) in [(&p.primary, &before[0]), (&p.second, &before[1])] {
        let now = read_or_empty(path)?;
        if now != whole.as_bytes() {
            return Err(format!(
                "after opening, {} is not the {n} entries replayed (it was {} bytes, now {})",
                path.display(),
                was.len(),
                now.len()
            ));
        }
        if &now != was && opened.notes.is_empty() {
            return Err(format!(
                "opening changed {} and said nothing of it",
                path.display()
            ));
        }
    }
    let entries = opened.entries;
    let enrolment = Enrolment::start(opened.ledger, &entries)
        .map_err(|e| format!("replaying the ledger: {e}"))?;
    let seed = model.seed;
    for j in 0..n as u64 {
        if enrolment.account(&did(seed, j)) != Some(account(j).as_str()) {
            return Err(format!("replayed, entry {j}'s binding is not there"));
        }
        let revoked = (j + 1) < n as u64 && revokes_previous(seed, j + 1);
        match (enrolment.lookup_hash(&pass_hash(seed, j), TIME0), revoked) {
            (Lookup::Live(p), false) if p.account == account(j) => {}
            (Lookup::Refused(_), true) => {}
            (got, _) => {
                return Err(format!(
                    "replayed, entry {j}'s pass is {got:?}; revoked by a later entry: {revoked}"
                ));
            }
        }
    }
    Ok(())
}

/// Where two states differ, by key; no value is secret here.
fn diff(want: &LiveState, got: &LiveState) -> String {
    let mut out = Vec::new();
    if want.clock != got.clock {
        out.push(format!("clock {} != {}", got.clock, want.clock));
    }
    let keys = |a: &BTreeMap<String, String>, b: &BTreeMap<String, String>| {
        let mut k: Vec<String> = a.keys().chain(b.keys()).cloned().collect();
        k.sort();
        k.dedup();
        k
    };
    for k in keys(&want.positions, &got.positions) {
        if want.positions.get(&k) != got.positions.get(&k) {
            out.push(format!(
                "{k}: {:?}, expected {:?}",
                got.positions.get(&k),
                want.positions.get(&k)
            ));
        }
    }
    if want.holds != got.holds {
        out.push(format!("holds {:?}, expected {:?}", got.holds, want.holds));
    }
    out.truncate(10);
    out.join("; ")
}

/// The kill loop, kept short for every `cargo test`: a few seconds. Run by
/// `tests/crash.rs` in a process of its own, never beside this binary's
/// other tests (see [the module's documentation](self)).
#[test]
#[ignore = "run alone by tests/crash.rs"]
fn kill_loop() {
    let stats = run_kill_loop(
        &std::env::temp_dir(),
        "kill",
        Plan {
            iterations: 40,
            max_wait: Duration::from_millis(120),
            after_kill: &mut || Ok(()),
        },
    );
    assert_eq!(stats.iterations, 40);
}

/// The kill loop at length: `DD_CRASH_ITERATIONS` kills (500 if unset).
#[test]
#[ignore = "long; run by hand"]
fn kill_loop_long() {
    let iterations = std::env::var("DD_CRASH_ITERATIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(500);
    run_kill_loop(
        &std::env::temp_dir(),
        "kill-long",
        Plan {
            iterations,
            max_wait: Duration::from_millis(200),
            after_kill: &mut || Ok(()),
        },
    );
}

/// The same workload and checks on LazyFS (Ramos et al., VLDB 2024), a FUSE
/// filesystem that keeps written data in its own cache until it is synced.
/// After each kill the parent has LazyFS drop that cache
/// (`lazyfs::clear-cache`), so that whatever was written and not synced is
/// lost, as a power cut on flush-honouring storage would lose it. It then
/// checks, through the mount, as above.
///
/// What it adds to the kill loop: a missing `fsync` of a file's data shows
/// here and not there. What it does not cover: a missing `fsync` of a
/// directory, since LazyFS passes creates, renames and unlinks straight to
/// the disk beneath; torn writes inside a synced range; and every device
/// question (see the module's documentation). Torn-write injection is left
/// out: LazyFS's `torn-op` and `torn-seq` faults crash LazyFS itself and are
/// set per file and per write count, which this loop does not yet manage.
///
/// The kernel's page cache over a FUSE mount is dropped when a file is
/// opened (LazyFS sets no `keep_cache`), and every check opens the files
/// afresh after the driver is dead, so what is read is what LazyFS holds.
///
/// Needs `DD_LAZYFS_DIR`, a directory on the mount; `DD_LAZYFS_FIFO`, its
/// faults FIFO; and `DD_LAZYFS_FIFO_DONE`, its `fifo_path_completed`. Without
/// them it is skipped. `DD_CRASH_ITERATIONS` sets the kills (200 if unset).
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs a LazyFS mount; see scripts/lazyfs-crash-test.sh"]
fn lazyfs_clear_cache() {
    use std::io::{BufRead, BufReader};
    let (Ok(dir), Ok(fifo), Ok(done)) = (
        std::env::var("DD_LAZYFS_DIR"),
        std::env::var("DD_LAZYFS_FIFO"),
        std::env::var("DD_LAZYFS_FIFO_DONE"),
    ) else {
        println!("skipped: DD_LAZYFS_DIR, DD_LAZYFS_FIFO and DD_LAZYFS_FIFO_DONE are not all set");
        return;
    };
    let iterations = std::env::var("DD_CRASH_ITERATIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);
    // LazyFS opens the completion FIFO for writing when it starts, and
    // writes to it after each command; it is held open here for the whole
    // run, since closing it between commands would break LazyFS's writes.
    let mut done =
        BufReader::new(fs::File::open(&done).unwrap_or_else(|e| panic!("cannot open {done}: {e}")));
    let mut clear = || -> Result<(), String> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .open(&fifo)
            .map_err(|e| format!("cannot open {fifo}: {e}"))?;
        f.write_all(b"lazyfs::clear-cache\n")
            .map_err(|e| format!("cannot write {fifo}: {e}"))?;
        drop(f);
        let mut line = String::new();
        done.read_line(&mut line)
            .map_err(|e| format!("no answer from LazyFS: {e}"))?;
        if line.trim() != "finished::clear-cache" {
            return Err(format!("LazyFS answered {line:?} to clear-cache"));
        }
        Ok(())
    };
    let stats = run_kill_loop(
        Path::new(&dir),
        "lazyfs",
        Plan {
            iterations,
            max_wait: Duration::from_millis(250),
            after_kill: &mut clear,
        },
    );
    assert_eq!(stats.iterations, iterations);
}
