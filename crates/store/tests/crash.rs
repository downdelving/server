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
//! what was answered is kept outside the process that is killed (a pipe to
//! a process that survives the kill: enough for this step, not for a real
//! power cut, which needs the log on another machine).
//!
//! *When it kills.* The parent reads the driver's output as it comes and
//! arms each kill on it, chosen at random: one in eight a random wait after
//! the driver's start line, so during or just after recovery; three in
//! eight the moment the driver's first to eighth acknowledgement arrives,
//! which lands in the command that follows a reply, where a reply sent
//! before its commit shows; and half a random wait once the store and
//! ledger are open. Kills before the start line test nothing and are
//! counted apart. Arming on acknowledgements matters: under a process kill
//! a SQLite commit is safe once its WAL frame is written, so a reply sent
//! before the commit is caught only by a kill in the short time before that
//! write. Measured on macOS, with the second copy on a RAM disk, the 60-kill
//! loop below caught each of three mutations of the code under test in
//! every one of 10 seeds: a store reply before its commit at kills 1 to 6,
//! a ledger reply before its append at kills 1 to 6, and a command's clock
//! committed apart from the rest of it at kills 1 to 11.
//!
//! *What it checks.* The files against a model rebuilt from the seed: the
//! store's state must be exactly that after commands 1..=n, for some n no
//! less than the last acknowledged and at most one past the last the driver
//! knew of (the command in flight); each ledger copy must be exactly the
//! model's first lines, with at most a torn tail of the next, and hold every
//! acknowledged entry, and the second copy must be level with the data
//! directory's or one entry behind it. On half the kills, and always on the
//! last, the parent also opens both, which runs their recovery (WAL replay,
//! the ledger's torn-line cut and catch-up) and checks the result in full;
//! on the others it leaves recovery to the next driver, which may be killed
//! during it.
//!
//! *Torn lines are written, not caused.* A kill cannot tear a ledger line:
//! an append is one `write`, there whole or not at all. Nor can LazyFS's
//! cache drop, which loses an unsynced write whole. So after one kill in
//! four the parent writes a strict prefix of the next entry onto a copy,
//! synced, where a crash part way through an append could leave one (see
//! `tear`), and the ledger's torn-line cut is reached that way. SQLite's
//! own torn writes are not simulated; its checksummed WAL is SQLite's.
//!
//! The driver is this test binary, run again with `child`; no other binary
//! is built. Only the crate's public interface is used, and the ledger is
//! opened with [`ledger::open`], so its two copies must be on different
//! devices (P32): the data directory under the system's temporary directory,
//! and the second copy under `/dev/shm`, a separate tmpfs on Linux, or under
//! `DD_CRASH_SECOND_DIR` if set. Elsewhere, without that variable, the kill
//! loop is skipped and says so; on macOS, point it at another volume.
//!
//! These are an integration test, not unit tests, so that their process
//! holds no other test's files. Starting a process copies the parent's open
//! files into the child until it execs, and with them a hold on any ledger
//! copy another test has locked: beside the store's unit tests, a test that
//! closed and at once reopened its ledger sometimes found it "in use by
//! another process".
//!
//! *Boards* (RFD 0036 BD9 step 1; RFD 0028 PL1 for a new record). Store
//! commands also write board items, up-votes, withdrawals and notices
//! ([`downdelving_store::boards`]), chosen from the seed and the state
//! before the command, so the driver and the model choose alike. Each
//! item's title and text carry a sentinel of its own. After every kill,
//! the store's files are copied as the kill left them and the copy opened,
//! which runs recovery, the opening checkpoint included, and the copy is
//! checked (`check_boards`): the store equals the model after some command
//! between the last acknowledged and one past the last known, so each item
//! is whole or absent and a withdrawal whole or not done; no vote names a
//! missing post, or anything but a post; no account has two votes on one
//! post; and the sentinel of every withdrawn item is in neither the copy's
//! database file nor its write-ahead log. The originals are left for the
//! next driver's own recovery.
//!
//! No command today writes both the store and the ledger: the ledger holds
//! enrolments (RFD 0019 M14) and the store holds positions, the clock and
//! holds, and nothing about passes is in SQLite (`passes.rs`). So
//! "ledger replay equals the SQLite state" is checked as two halves, each
//! against the model: the store's state, and the ledger replayed through
//! [`Enrolment::start`]. When a command that writes both arrives (P32's
//! deaths and crossings), this checker must also compare the two.
//!
//! Every run prints its seed; set `DD_CRASH_SEED` to repeat one. The short
//! kill loop runs with every `cargo test`. Longer runs:
//!
//! ```text
//! DD_CRASH_ITERATIONS=1000 cargo test -p downdelving-store --test crash -- --ignored --exact kill_loop_long --nocapture
//! ```
//!
//! The LazyFS run is Linux only and needs two LazyFS mounts; see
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

use downdelving_store::boards::{BoardChange, Item};
use downdelving_store::enrolment::Enrolment;
use downdelving_store::ledger::{self, Entry, GENESIS, PASS_HASH_FN, Record};
use downdelving_store::passes::Lookup;
use downdelving_store::{Change, Hold, LiveState, SqliteStore, Store};

/// The environment variables the driver is run with.
const CHILD_DATA: &str = "DD_CRASH_CHILD_DATA";
const CHILD_SECOND: &str = "DD_CRASH_CHILD_SECOND";
const CHILD_SEED: &str = "DD_CRASH_CHILD_SEED";
const CHILD_RUN: &str = "DD_CRASH_CHILD_RUN";

/// What the driver prints before each acknowledgement, so that it can be
/// found among the test harness's own output.
const ACK: &str = "@@ack ";
/// What the driver prints first, before it opens anything, so that a kill
/// before it, which tests nothing, is told from one during recovery.
const STARTED: &str = "@@started";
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
const BOARD_CMD: u64 = 4;

/// The workload writes no item past this number, so the store stays small
/// however long a run is.
const ITEMS_MAX: u64 = 3000;

// --- The workload, a pure function of the seed. ---

/// Store command `i` (from 1), given the state after command `i - 1`.
/// Every command sets the clock to `i` and `characters/last` to `cmd-i`,
/// and changes several other rows, so a command applied in part shows. One
/// in eight is large, spanning many pages, so that a write torn between
/// pages shows too. Most also write to the boards ([`board_change`]).
fn store_command(seed: u64, i: u64, before: &LiveState) -> Change {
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
        found: Vec::new(),
        boards: board_change(seed, i, before),
        marks: Vec::new(),
    }
}

/// The sentinel item `n`'s title and text carry, its own in the run.
fn sentinel(seed: u64, n: u64) -> String {
    format!("snt{}", &digest(seed, "item", n)[..24])
}

/// Command `i`'s board changes (RFD 0036 BD5), from the state before it:
/// up to three of a post, a comment on a post not withdrawn, an up-vote of
/// an account that has none on that post, a withdrawal of an item not
/// withdrawn, and a notice shown. Targets are drawn by number, so the cost
/// does not grow with the store.
fn board_change(seed: u64, i: u64, before: &LiveState) -> BoardChange {
    let mut r = stream(seed, BOARD_CMD, i);
    let b = &before.boards;
    let mut c = BoardChange::default();
    let mut next = b.items.keys().next_back().map_or(1, |n| n + 1);
    let boards = ["ic", "ooc", "outside"];
    for _ in 0..r.below(4) {
        let account = format!("acct-v{}", r.below(4));
        let pick = 1 + r.below(next.max(2) - 1);
        let target = b.items.get(&pick).filter(|_| pick < next);
        match r.below(10) {
            0..=4 if next <= ITEMS_MAX => {
                let on = target.filter(|t| t.is_post() && !t.withdrawn);
                let is_post = r.below(2) == 0 || on.is_none();
                let words = sentinel(seed, next);
                let long = if r.below(8) == 0 {
                    1900
                } else {
                    r.below(200) as usize
                };
                let board = boards[r.below(3) as usize].to_string();
                let item = Item {
                    board: if is_post {
                        board.clone()
                    } else {
                        on.map(|t| t.board.clone()).unwrap_or_default()
                    },
                    post: if is_post { None } else { Some(pick) },
                    title: is_post.then(|| format!("{words} title")),
                    report: is_post && (board == "ooc" || r.below(3) == 0),
                    text: format!("{words} {}", "w".repeat(long)),
                    name: "a".to_string(),
                    time: i,
                    account,
                    withdrawn: false,
                };
                c.items.push((next, item));
                next += 1;
            }
            5..=6 => {
                let key = (pick, account.clone());
                if target.is_some_and(|t| t.is_post() && !t.withdrawn)
                    && !b.votes.contains_key(&key)
                    && !c.votes.iter().any(|(p, a, _)| *p == pick && *a == account)
                {
                    c.votes.push((pick, account, i));
                }
            }
            7..=8 => {
                if target.is_some_and(|t| !t.withdrawn) && !c.withdrawals.contains(&pick) {
                    c.withdrawals.push(pick);
                }
            }
            _ => c.notices.push((account, 1, i)),
        }
    }
    c
}

fn apply(state: &mut LiveState, change: &Change) {
    state.apply(change);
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
            let next = store_command(self.seed, self.store.clock + 1, &self.store);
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

/// A run's two directories: the data directory, and the second location,
/// on another device.
struct Dirs {
    data: PathBuf,
    second: PathBuf,
}

struct Paths {
    store: PathBuf,
    primary: PathBuf,
    second: PathBuf,
}

fn paths(dirs: &Dirs) -> Paths {
    Paths {
        store: dirs.data.join("live.sqlite"),
        primary: dirs.data.join("ledger"),
        second: dirs.second.join("ledger"),
    }
}

/// The driver: run again by the parent as `child`, with the two
/// directories, the seed and its run number in the environment. Without
/// them, as in `cargo test -- --ignored`, it does nothing.
#[test]
#[ignore = "the crash tests' driver, run by them as a separate process"]
fn child() {
    let (Ok(data), Ok(second), Ok(seed), Ok(run)) = (
        std::env::var(CHILD_DATA),
        std::env::var(CHILD_SECOND),
        std::env::var(CHILD_SEED),
        std::env::var(CHILD_RUN),
    ) else {
        return;
    };
    let seed: u64 = seed.parse().expect("seed");
    let run: u64 = run.parse().expect("run");
    let p = paths(&Dirs {
        data: data.into(),
        second: second.into(),
    });
    let mut out = std::io::stdout().lock();
    writeln!(out, "\n{STARTED}").expect("stdout");
    out.flush().expect("stdout");
    let mut store = SqliteStore::open(&p.store).expect("store opens");
    let mut state = store.load().expect("store loads");
    let mut i = state.clock;
    let opened = ledger::open(&p.primary, &p.second).expect("ledger opens");
    let mut j = opened.entries.len() as u64;
    let mut ledger = opened.ledger;
    let mut r = stream(seed, RUN, run);
    writeln!(out, "\n{OPENED} S {i} L {j}").expect("stdout");
    out.flush().expect("stdout");
    loop {
        if r.below(10) < 7 {
            i += 1;
            let change = store_command(seed, i, &state);
            store.commit(&change).expect("store commits");
            state.apply(&change);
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

/// Counts of what a loop reached, printed at its end.
#[derive(Default, Debug)]
struct Stats {
    iterations: u64,
    /// Kills before the driver printed its start line: they test nothing.
    killed_before_start: u64,
    /// Kills after the start line and before the store and ledger were
    /// open: during their recovery, or before it.
    killed_while_opening: u64,
    /// Kills armed by an acknowledgement, the moment it arrived.
    killed_at_ack: u64,
    full_checks: u64,
    ledger_catch_ups: u64,
    /// Kills between the two writes of an unacknowledged entry 0, which
    /// `ledger::open` refuses by design, mended as a person would (see
    /// `entry0_refused`).
    entry0_refused: u64,
    /// Torn last lines written into a copy after a kill (see `tear`).
    torn_written: u64,
    /// Kills after which some copy ended in a torn line.
    torn_tails: u64,
    /// Full checks whose opening cut a torn line.
    torn_cut: u64,
    unacked_store: u64,
    unacked_ledger: u64,
    /// Board checks run, one after every kill (`check_boards`).
    board_checks: u64,
    /// The most items, and withdrawn items, any board check found.
    board_items: usize,
    board_withdrawn: usize,
    /// Board checks whose copy's write-ahead log held a withdrawn item's
    /// sentinel before it was opened: a kill between a withdrawal's commit
    /// and its checkpoint, which the opening's checkpoint then cleared.
    withdrawn_in_log_before_opening: u64,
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

/// A run's directories, removed unless the test failed.
struct Work {
    dirs: Dirs,
    keep: bool,
}

impl Work {
    fn new(data_base: &Path, second_base: &Path, tag: &str, seed: u64) -> Work {
        let name = format!(
            "dd-crash-{tag}-{}-{seed:x}",
            downdelving_scratch::process_tag()
        );
        let dirs = Dirs {
            data: data_base.join(&name),
            second: second_base.join(&name),
        };
        for d in [&dirs.data, &dirs.second] {
            let _ = fs::remove_dir_all(d);
            fs::create_dir_all(d).unwrap_or_else(|e| panic!("{}: {e}", d.display()));
        }
        Work { dirs, keep: false }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.dirs.data);
            let _ = fs::remove_dir_all(&self.dirs.second);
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

/// Runs a kill loop in fresh directories under `data_base` and
/// `second_base`, and panics with the seed and the kept directories if any
/// check fails.
fn run_kill_loop(data_base: &Path, second_base: &Path, tag: &str, plan: Plan<'_>) -> Stats {
    let seed = seed();
    println!("crash test {tag}: seed {seed} (repeat with DD_CRASH_SEED={seed})");
    let mut work = Work::new(data_base, second_base, tag, seed);
    match run(&work.dirs, seed, plan) {
        Ok(stats) => {
            println!("crash test {tag}: {stats:?}");
            stats
        }
        Err(why) => {
            work.keep = true;
            panic!(
                "crash test {tag} failed with seed {seed} (repeat with DD_CRASH_SEED={seed}); files kept in {} and {}:\n{why}",
                work.dirs.data.display(),
                work.dirs.second.display()
            );
        }
    }
}

/// What the parent knows of the driver it is running.
#[derive(Default)]
struct Seen {
    started: bool,
    opened: bool,
    acks: u64,
}

/// Takes in one line of the driver's output.
fn take_line(line: &str, acked: &mut Acked, seen: &mut Seen) -> Result<(), String> {
    if line.contains(STARTED) {
        seen.started = true;
        return Ok(());
    }
    if let Some(p) = line.find(OPENED) {
        seen.opened = true;
        let found = &line[p + OPENED.len()..];
        let parsed = match found.split_whitespace().collect::<Vec<_>>()[..] {
            ["S", i, "L", j] => i.parse::<u64>().ok().zip(j.parse::<usize>().ok()),
            _ => None,
        };
        let Some((i, j)) = parsed else {
            return Err(format!("unreadable start line {found:?}"));
        };
        if i < acked.store || i > acked.known_store + 1 {
            return Err(format!(
                "the driver found the store at command {i}; {} were acknowledged and {} known",
                acked.store, acked.known_store
            ));
        }
        if j < acked.ledger || j > acked.known_ledger + 1 {
            return Err(format!(
                "the driver found {j} ledger entries; {} were acknowledged and {} known",
                acked.ledger, acked.known_ledger
            ));
        }
        (acked.known_store, acked.known_ledger) = (i, j);
        return Ok(());
    }
    let Some(p) = line.find(ACK) else {
        return Ok(());
    };
    let ack = &line[p + ACK.len()..];
    let bad = || format!("unreadable acknowledgement {ack:?}");
    match ack.split_once(' ') {
        Some(("S", n)) => {
            let n: u64 = n.trim().parse().map_err(|_| bad())?;
            if n != acked.known_store + 1 {
                return Err(format!(
                    "store command {n} acknowledged after {}",
                    acked.known_store
                ));
            }
            (acked.store, acked.known_store) = (n, n);
        }
        Some(("L", n)) => {
            let n: usize = n.trim().parse().map_err(|_| bad())?;
            if n != acked.known_ledger {
                return Err(format!(
                    "ledger entry {n} acknowledged when {} were known",
                    acked.known_ledger
                ));
            }
            (acked.ledger, acked.known_ledger) = (n + 1, n + 1);
        }
        _ => return Err(bad()),
    }
    seen.acks += 1;
    Ok(())
}

/// When a kill is armed, chosen at random for each driver.
#[derive(Debug, Clone, Copy)]
enum Arm {
    /// A random wait after the start line: during or just after recovery.
    Start(Duration),
    /// The moment the `n`th acknowledgement arrives: what the driver does
    /// right after a reply, where a reply sent before its commit would be
    /// caught.
    Ack(u64),
    /// A random wait after the store and ledger are open.
    Open(Duration),
}

/// How long a driver may take to reach the point a kill is armed at.
const ARM_TIMEOUT: Duration = Duration::from_secs(30);

fn run(dirs: &Dirs, seed: u64, plan: Plan<'_>) -> Result<Stats, String> {
    use std::io::{BufRead, BufReader, Read};
    use std::sync::mpsc;

    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut model = Model::new(seed);
    let mut acked = Acked::default();
    let mut stats = Stats::default();
    let mut r = stream(seed, RUN, u64::MAX);
    let max = plan.max_wait.as_micros() as u64;
    for k in 0..plan.iterations {
        let at = |why: String| format!("iteration {k}: {why}");
        let mut child = Command::new(&exe)
            .args([
                "--exact",
                "child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_DATA, &dirs.data)
            .env(CHILD_SECOND, &dirs.second)
            .env(CHILD_SEED, seed.to_string())
            .env(CHILD_RUN, k.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| at(format!("cannot start the driver: {e}")))?;
        // The driver's output is read as it comes, so that a kill can be
        // armed by it; the channel closes when the driver's stdout does.
        let (tx, lines) = mpsc::channel::<String>();
        let stdout = child.stdout.take().expect("piped stdout");
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut stderr = child.stderr.take().expect("piped stderr");
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        });

        // An eighth of kills are armed at the start line, three eighths at
        // an acknowledgement, and half at a random time once open.
        let arm = match r.below(8) {
            0 => Arm::Start(Duration::from_micros(r.below(max / 4 + 1))),
            1..=3 => Arm::Ack(1 + r.below(8)),
            _ => Arm::Open(Duration::from_micros(r.below(max + 1))),
        };
        let mut seen = Seen::default();
        let deadline = Instant::now() + ARM_TIMEOUT;
        let mut ended = false;
        loop {
            let reached = match arm {
                Arm::Start(_) => seen.started,
                Arm::Ack(n) => seen.acks >= n,
                Arm::Open(_) => seen.opened,
            };
            if reached {
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match lines.recv_timeout(left) {
                Ok(line) => take_line(&line, &mut acked, &mut seen).map_err(at)?,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(at(format!(
                        "the driver did not reach {arm:?} within {ARM_TIMEOUT:?}"
                    )));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    ended = true;
                    break;
                }
            }
        }
        if !ended {
            match arm {
                Arm::Start(d) | Arm::Open(d) => std::thread::sleep(d),
                Arm::Ack(_) => stats.killed_at_ack += 1,
            }
        }
        child
            .kill()
            .map_err(|e| at(format!("cannot kill the driver: {e}")))?;
        let status = child
            .wait()
            .map_err(|e| at(format!("cannot wait for the driver: {e}")))?;
        for line in lines.iter() {
            take_line(&line, &mut acked, &mut seen).map_err(at)?;
        }
        let _ = reader.join();
        let errors = errors.join().unwrap_or_default();
        {
            use std::os::unix::process::ExitStatusExt;
            if status.signal() != Some(9) {
                return Err(at(format!(
                    "the driver ended by itself ({status}), not by the kill:\n{errors}"
                )));
            }
        }
        if !seen.started {
            stats.killed_before_start += 1;
        } else if !seen.opened {
            stats.killed_while_opening += 1;
        }
        (plan.after_kill)().map_err(at)?;
        if entry0_refused(dirs, &acked).map_err(at)? {
            stats.entry0_refused += 1;
        }
        if r.below(4) == 0 && tear(dirs, &mut model, &mut r).map_err(at)? {
            stats.torn_written += 1;
        }
        check_files(dirs, &mut model, &acked, &mut stats).map_err(at)?;
        check_boards(dirs, &mut model, &acked, &mut stats).map_err(at)?;
        if k + 1 == plan.iterations || r.below(2) == 0 {
            check_recovered(dirs, &mut model, &acked, &mut stats).map_err(at)?;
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

/// A kill between the two writes of entry 0 leaves the data directory's
/// copy holding it whole and the second copy none, and [`ledger::open`]
/// refuses that by design: such a crash keeps the server shut, for a person
/// (RFD 0006 A6, server #64; the review of #80). Where entry 0 was never
/// acknowledged, this checks the refusal and that it changed nothing, then
/// mends it as that person would: entry 0 was never answered, so both copies
/// are emptied, a faithful roll back. Returns whether it mended. With entry
/// 0 acknowledged, or found by a driver, which needs it whole in both
/// copies, the state is a real failure, a synced line lost, and it is left
/// to fail the run (#82 M-b). Acknowledged, `check_files` reports it, an
/// acknowledged entry missing from the second copy. Found but not
/// acknowledged, `check_files` passes it (the copies hold 1 and 0, within
/// one entry past what the driver knew of); `check_recovered` then fails
/// the run, as `ledger::open` refuses it (A6), and so does any later driver
/// that reaches the ledger's opening, which then ends by itself and not by
/// the kill, whichever comes first; the loop's last iteration always runs
/// `check_recovered` (server #110 m4, #111).
fn entry0_refused(dirs: &Dirs, acked: &Acked) -> Result<bool, String> {
    let p = paths(dirs);
    if acked.ledger != 0 || acked.known_ledger != 0 || !p.primary.exists() || !p.second.exists() {
        return Ok(false);
    }
    let texts = [read_or_empty(&p.primary)?, read_or_empty(&p.second)?];
    let count = |t: &[u8]| t.iter().filter(|&&b| b == b'\n').count();
    if !(count(&texts[0]) == 1 && texts[0].ends_with(b"\n") && count(&texts[1]) == 0) {
        return Ok(false);
    }
    match ledger::open(&p.primary, &p.second) {
        Ok(_) => {
            return Err(
                "the ledger opened with entry 0 in the data directory's copy alone; A6 refuses that"
                    .into(),
            );
        }
        Err(e) if e.to_string().contains("holds no entry") => {}
        Err(e) => return Err(format!("entry 0 in one copy alone, refused unlike A6: {e}")),
    }
    for (path, was) in [(&p.primary, &texts[0]), (&p.second, &texts[1])] {
        if &read_or_empty(path)? != was {
            return Err(format!("a refused open changed {}", path.display()));
        }
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .and_then(|f| f.set_len(0).and_then(|()| f.sync_all()))
            .map_err(|e| format!("cannot empty {}: {e}", path.display()))?;
    }
    Ok(true)
}

/// Writes a torn last line into one ledger copy, as a power cut part way
/// through an append may leave it on storage that persists some of an
/// unsynced write: a strict prefix of the next entry, as the model has it,
/// synced. A kill cannot do this itself, since an append is one `write`,
/// whole or absent, and LazyFS drops an unsynced write whole; this is what
/// makes the ledger's torn-line cut reachable here.
///
/// Only where a crash could tear (the review of #80): an append happens
/// only once both copies exist; the data directory's copy is written and
/// synced first, so it is torn at entry `k` only when both copies hold `k`,
/// and the second copy is torn at entry `k` only when the data directory's
/// copy holds `k + 1`. A copy that already ends torn is left alone. An
/// entry 0 torn right after its first `"kind":"` may be a test instance's
/// mark and is never cut (RFD 0023 J1), so that one cut is moved back one
/// byte; a cut right after any later `"kind":"` in entry 0 is cut like any
/// other, and is kept, so that it is covered (#82 M-c). Returns whether it
/// wrote one.
fn tear(dirs: &Dirs, model: &mut Model, r: &mut Rng) -> Result<bool, String> {
    let p = paths(dirs);
    if !p.primary.exists() || !p.second.exists() {
        return Ok(false);
    }
    let texts = [read_or_empty(&p.primary)?, read_or_empty(&p.second)?];
    if texts.iter().any(|t| t.last().is_some_and(|&b| b != b'\n')) {
        return Ok(false);
    }
    let count = |t: &[u8]| t.iter().filter(|&&b| b == b'\n').count();
    let (k0, k1) = (count(&texts[0]), count(&texts[1]));
    let (path, k) = if k0 == k1 {
        (&p.primary, k0)
    } else if k0 == k1 + 1 {
        (&p.second, k1)
    } else {
        return Ok(false);
    };
    let next = model.lines(k + 1)[k].clone();
    let mut cut = 1 + r.below(next.len() as u64 - 1) as usize;
    if k == 0 && Some(cut) == first_kind_value(&next) {
        cut -= 1;
    }
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|e| format!("cannot open {} to tear it: {e}", path.display()))?;
    f.write_all(&next.as_bytes()[..cut])
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("cannot tear {}: {e}", path.display()))?;
    Ok(true)
}

/// Where the value of `line`'s first `"kind"` key starts: the byte after its
/// first `"kind":"`. The ledger's lines start with `seq`, `time` and
/// `records`, which hold no string before the first record's kind.
fn first_kind_value(line: &str) -> Option<usize> {
    const KEY: &str = r#""kind":""#;
    line.find(KEY).map(|at| at + KEY.len())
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
    dirs: &Dirs,
    model: &mut Model,
    acked: &Acked,
    stats: &mut Stats,
) -> Result<(), String> {
    let p = paths(dirs);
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
    if k1 > k0 || k0 > k1 + 1 {
        return Err(format!(
            "the copies hold {k0} and {k1} entries; a crash leaves the second copy at most one entry behind the data directory's, never ahead"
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
    dirs: &Dirs,
    model: &mut Model,
    acked: &Acked,
    stats: &mut Stats,
) -> Result<(), String> {
    let p = paths(dirs);

    let mut store = SqliteStore::open(&p.store).map_err(|e| format!("store: {e}"))?;
    let state = store.load().map_err(|e| format!("store: {e}"))?;
    drop(store);
    // The store holds its connection to itself; integrity is checked on a
    // second one, once the store has opened (recovered) and let go.
    let integrity: String = rusqlite::Connection::open(&p.store)
        .and_then(|c| c.query_row("PRAGMA integrity_check", [], |r| r.get(0)))
        .map_err(|e| format!("integrity_check: {e}"))?;
    if integrity != "ok" {
        return Err(format!("integrity_check: {integrity}"));
    }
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
    let opened = ledger::open(&p.primary, &p.second).map_err(|e| format!("ledger: {e}"))?;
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
    if opened.notes.iter().any(|n| n.contains("torn line")) {
        stats.torn_cut += 1;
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
    let enrolment = Enrolment::start(opened.ledger, &entries, TIME0 + n as u64)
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

/// RFD 0036 BD9 step 1, after every kill: copies the store's files as the
/// kill left them, opens the copy (recovery, and the opening's
/// checkpoint), and checks it, leaving the originals for the next driver.
fn check_boards(
    dirs: &Dirs,
    model: &mut Model,
    acked: &Acked,
    stats: &mut Stats,
) -> Result<(), String> {
    let p = paths(dirs);
    if !p.store.exists() {
        return Ok(());
    }
    let copy_dir = std::env::temp_dir().join(format!(
        "dd-crash-boards-{}-{:x}",
        downdelving_scratch::process_tag(),
        model.seed
    ));
    let _ = fs::remove_dir_all(&copy_dir);
    fs::create_dir_all(&copy_dir).map_err(|e| format!("{}: {e}", copy_dir.display()))?;
    let copy = copy_dir.join("live.sqlite");
    let with = |path: &Path, suffix: &str| {
        let mut s = path.as_os_str().to_owned();
        s.push(suffix);
        PathBuf::from(s)
    };
    for suffix in ["", "-wal"] {
        let from = with(&p.store, suffix);
        if from.exists() {
            fs::write(with(&copy, suffix), read_or_empty(&from)?)
                .map_err(|e| format!("copying {}: {e}", from.display()))?;
        }
    }
    let log_before = read_or_empty(&with(&copy, "-wal"))?;
    let result = (|| {
        // The copy stays open until its files are read: a server that
        // restarts after a kill serves with the store open, and closing the
        // last connection checkpoints, which would hide an opening that did
        // not (BD5's "and again when it opens").
        let mut opened = SqliteStore::open(&copy).map_err(|e| format!("the copied store: {e}"))?;
        let state = opened
            .load()
            .map_err(|e| format!("the copied store: {e}"))?;
        if state.clock < acked.store || state.clock > acked.known_store + 1 {
            return Err(format!(
                "the copied store is at command {}; {} were acknowledged and {} known",
                state.clock, acked.store, acked.known_store
            ));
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
                "the copied store at command {} is not commands 1..={} applied whole: {}",
                state.clock,
                state.clock,
                diff(want, &state)
            ));
        }
        let b = &state.boards;
        for (post, account) in b.votes.keys() {
            if !b.items.get(post).is_some_and(|i| i.is_post()) {
                return Err(format!(
                    "a vote of {account} names #{post}, which is no post"
                ));
            }
        }
        // One pass per file gathers every sentinel-shaped run of bytes, so
        // the check costs the files' length, not that times the withdrawn.
        let tokens = |bytes: &[u8]| {
            let mut found = std::collections::HashSet::new();
            let mut at = 0;
            while let Some(i) = bytes[at..].windows(3).position(|w| w == b"snt") {
                let start = at + i;
                if let Some(t) = bytes.get(start..start + 27) {
                    found.insert(t.to_vec());
                }
                at = start + 1;
            }
            found
        };
        let live = [
            tokens(&read_or_empty(&copy)?),
            tokens(&read_or_empty(&with(&copy, "-wal"))?),
        ];
        let before = tokens(&log_before);
        let mut withdrawn = 0;
        let mut in_log = false;
        for (n, item) in &b.items {
            if !item.withdrawn {
                continue;
            }
            withdrawn += 1;
            let words = sentinel(model.seed, *n);
            if live.iter().any(|f| f.contains(words.as_bytes())) {
                return Err(format!(
                    "#{n} is withdrawn, and its sentinel is in a live file after recovery"
                ));
            }
            in_log |= before.contains(words.as_bytes());
        }
        drop(opened);
        // Votes read as rows, not through `load`, whose map would fold two
        // into one: no account has two votes on one post.
        let raw =
            rusqlite::Connection::open(&copy).map_err(|e| format!("the copied store: {e}"))?;
        let twice: Option<(i64, String)> = raw
            .query_row(
                "SELECT post, account FROM board_votes GROUP BY post, account
                 HAVING count(*) > 1 LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(format!("reading the copied votes: {e}")),
            })?;
        if let Some((post, account)) = twice {
            return Err(format!("{account} has two votes on #{post}"));
        }
        drop(raw);
        stats.board_items = stats.board_items.max(b.items.len());
        stats.board_withdrawn = stats.board_withdrawn.max(withdrawn);
        if in_log {
            stats.withdrawn_in_log_before_opening += 1;
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&copy_dir);
    result?;
    stats.board_checks += 1;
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
    // Account identifiers and generations only (`LiveState::found`).
    if want.found != got.found {
        out.push(format!("found {:?}, expected {:?}", got.found, want.found));
    }
    // Item numbers, votes and notices; never an item's words.
    let (w, g) = (&want.boards, &got.boards);
    for n in w.items.keys().chain(g.items.keys()) {
        if w.items.get(n) != g.items.get(n) {
            out.push(format!("board item #{n} differs"));
            break;
        }
    }
    if w.votes != g.votes {
        out.push(format!("votes {:?}, expected {:?}", g.votes, w.votes));
    }
    if w.notices != g.notices {
        out.push(format!("notices {:?}, expected {:?}", g.notices, w.notices));
    }
    out.truncate(10);
    out.join("; ")
}

/// Where the second copy goes: `DD_CRASH_SECOND_DIR` if set, else
/// `/dev/shm` on Linux. `None` elsewhere, and the kill loop is skipped. On
/// Linux a missing or same-device `/dev/shm` fails, so that CI never skips.
fn second_base() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("DD_CRASH_SECOND_DIR") {
        return Some(d.into());
    }
    if cfg!(target_os = "linux") {
        use std::os::unix::fs::MetadataExt;
        let shm = PathBuf::from("/dev/shm");
        let dev = |p: &Path| {
            fs::metadata(p)
                .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
                .dev()
        };
        assert_ne!(
            dev(&shm),
            dev(&std::env::temp_dir()),
            "/dev/shm is on the temporary directory's device; set DD_CRASH_SECOND_DIR to a directory on another"
        );
        return Some(shm);
    }
    None
}

/// The kill loop, kept short for every `cargo test`: a few seconds.
#[test]
fn kill_loop() {
    let Some(second) = second_base() else {
        println!(
            "skipped: no second device for the ledger's second copy; set DD_CRASH_SECOND_DIR to a directory on another device"
        );
        return;
    };
    let stats = run_kill_loop(
        &std::env::temp_dir(),
        &second,
        "kill",
        Plan {
            iterations: 60,
            max_wait: Duration::from_millis(120),
            after_kill: &mut || Ok(()),
        },
    );
    assert_eq!(stats.iterations, 60);
}

/// The kill loop at length: `DD_CRASH_ITERATIONS` kills (500 if unset).
#[test]
#[ignore = "long; run by hand"]
fn kill_loop_long() {
    let second = second_base()
        .expect("no second device: set DD_CRASH_SECOND_DIR to a directory on another device");
    let iterations = std::env::var("DD_CRASH_ITERATIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(500);
    run_kill_loop(
        &std::env::temp_dir(),
        &second,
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
/// Two LazyFS mounts stand for the two devices, the data directory's and
/// the second location's. After each kill the parent has both drop that
/// cache (`lazyfs::clear-cache`), so that whatever was written and not
/// synced is lost, as a power cut of the whole machine on flush-honouring
/// storage would lose it. It then checks, through the mounts, as above.
///
/// What it adds to the kill loop: a missing `fsync` of a file's data shows
/// here and not there. What it does not cover: a missing `fsync` of a
/// directory, since LazyFS passes creates, renames and unlinks straight to
/// the disk beneath; and every device question (see the module's
/// documentation). LazyFS's own torn-write faults (`torn-op`, `torn-seq`)
/// are not used: they crash LazyFS itself and are set per file and per
/// write count. Torn ledger lines are written by the parent instead, as in
/// the kill loop; torn SQLite writes are not simulated.
///
/// Each LazyFS mount's cache is 256 MB (`scripts/lazyfs-crash-test.sh`),
/// which is allocated when it starts: 1 GB each was seen to get both killed
/// for want of memory in a 2 GB machine. Every wait on a FIFO times out
/// after `LAZYFS_TIMEOUT`, so a LazyFS that has died fails the test.
///
/// The kernel's page cache over a FUSE mount is dropped when a file is
/// opened (LazyFS sets no `keep_cache`), and every check opens the files
/// afresh after the driver is dead, so what is read is what LazyFS holds.
///
/// Needs `DD_LAZYFS_DATA_DIR` and `DD_LAZYFS_SECOND_DIR`, directories on the
/// two mounts; `DD_LAZYFS_FIFOS`, their faults FIFOs, and
/// `DD_LAZYFS_DONE_FIFOS`, their `fifo_path_completed`, each two paths
/// joined by a comma. Without them it is skipped. `DD_CRASH_ITERATIONS`
/// sets the kills (200 if unset). `scripts/lazyfs-crash-test.sh` sets all
/// this up.
/// How long the LazyFS test waits on a FIFO before it fails.
#[cfg(target_os = "linux")]
const LAZYFS_TIMEOUT: Duration = Duration::from_secs(20);

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs two LazyFS mounts; see scripts/lazyfs-crash-test.sh"]
fn lazyfs_clear_cache() {
    use std::io::{BufRead, BufReader};
    let (Ok(data), Ok(second), Ok(fifos), Ok(dones)) = (
        std::env::var("DD_LAZYFS_DATA_DIR"),
        std::env::var("DD_LAZYFS_SECOND_DIR"),
        std::env::var("DD_LAZYFS_FIFOS"),
        std::env::var("DD_LAZYFS_DONE_FIFOS"),
    ) else {
        println!("skipped: the DD_LAZYFS_ variables are not all set");
        return;
    };
    let iterations = std::env::var("DD_CRASH_ITERATIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);
    let fifos: Vec<String> = fifos.split(',').map(str::to_string).collect();
    let dones: Vec<String> = dones.split(',').map(str::to_string).collect();
    assert_eq!(fifos.len(), 2, "DD_LAZYFS_FIFOS names two FIFOs");
    assert_eq!(dones.len(), 2, "DD_LAZYFS_DONE_FIFOS names two FIFOs");
    // Opening a FIFO blocks until its other end is open, and LazyFS holds
    // the other ends only while it runs. So every open, write and read of
    // one is done on a thread of its own and waited for at most
    // `LAZYFS_TIMEOUT`: if LazyFS has died (it was seen killed for want of
    // memory), the test fails with that, rather than hanging.
    //
    // LazyFS opens its completion FIFO for writing when it starts, and
    // writes to it after each command; each is read for the whole run by a
    // thread that forwards its lines, since closing it between commands
    // would break those writes.
    let answers: Vec<std::sync::mpsc::Receiver<std::io::Result<String>>> = dones
        .iter()
        .map(|d| {
            let (tx, rx) = std::sync::mpsc::channel();
            let d = d.clone();
            std::thread::spawn(move || match fs::File::open(&d) {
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
            rx
        })
        .collect();
    let mut clear = || -> Result<(), String> {
        for (fifo, answer) in fifos.iter().zip(&answers) {
            let (tx, sent) = std::sync::mpsc::channel();
            let path = fifo.clone();
            std::thread::spawn(move || {
                let r = fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .and_then(|mut f| f.write_all(b"lazyfs::clear-cache\n"));
                let _ = tx.send(r);
            });
            match sent.recv_timeout(LAZYFS_TIMEOUT) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(format!("cannot write {fifo}: {e}")),
                Err(_) => {
                    return Err(format!(
                        "LazyFS did not take a command on {fifo} within {LAZYFS_TIMEOUT:?}; is it still running?"
                    ));
                }
            }
            match answer.recv_timeout(LAZYFS_TIMEOUT) {
                Ok(Ok(line)) if line.trim() == "finished::clear-cache" => {}
                Ok(Ok(line)) => {
                    return Err(format!("LazyFS answered {line:?} to clear-cache"));
                }
                Ok(Err(e)) => return Err(format!("cannot read LazyFS's answer: {e}")),
                Err(_) => {
                    return Err(format!(
                        "LazyFS did not answer clear-cache on {fifo} within {LAZYFS_TIMEOUT:?}; is it still running?"
                    ));
                }
            }
        }
        Ok(())
    };
    let stats = run_kill_loop(
        Path::new(&data),
        Path::new(&second),
        "lazyfs",
        Plan {
            iterations,
            max_wait: Duration::from_millis(250),
            after_kill: &mut clear,
        },
    );
    assert_eq!(stats.iterations, iterations);
}
