//! The front door's listener and pass, in process: a socket pair per
//! connection, the real world loop on the fixture world, and a fake
//! live-pass table (the real one, shared with the porter's interface, is
//! exercised end to end in `tests/front_door.rs`). Delays are shortened
//! through [`Limits`], so no test waits a real second for a failure; the
//! timing assertions read the shortened delay.

use super::*;
use downdelving_content::World;
use downdelving_core::policy::Policy;
use downdelving_store::SqliteStore;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::net::unix::OwnedReadHalf as ClientRead;

const ACCOUNT: &str = "acct-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn pass(n: u32) -> String {
    format!("ddpass1_{n:052}")
}

/// A live-pass table whose answers the test sets, by pass.
#[derive(Default)]
struct Fake {
    answers: Mutex<HashMap<String, Result<Proved, &'static str>>>,
    /// How long each lookup blocks, as one behind a ledger write would.
    stall: Mutex<Duration>,
}

impl Fake {
    fn set(&self, pass: &str, answer: Result<&str, &'static str>) {
        self.answers.lock().unwrap().insert(
            pass_hash(pass),
            answer.map(|a| Proved {
                account: a.to_string(),
            }),
        );
    }
}

impl Passes for Fake {
    fn live(&self, hash: &str, _now: u64) -> Result<Proved, &'static str> {
        let stall = *self.stall.lock().unwrap();
        std::thread::sleep(stall);
        self.answers
            .lock()
            .unwrap()
            .get(hash)
            .cloned()
            .unwrap_or(Err("unknown"))
    }
}

struct Fixture {
    dir: PathBuf,
    passes: Arc<Fake>,
    front: Arc<Front>,
    world: WorldHandle,
    _stop: watch::Sender<bool>,
    stopping: watch::Receiver<bool>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// The delays every test uses: short, and distinct, so a slowed answer is
/// told from an ordinary one.
fn limits() -> Limits {
    Limits {
        present: Duration::from_secs(5),
        failure_delay: Duration::from_millis(150),
        slowed_delay: Duration::from_millis(600),
        recheck: Duration::from_secs(60),
        max_unproved: MAX_UNPROVED,
    }
}

fn fixture(tag: &str, limits: Limits) -> Fixture {
    fixture_for(tag, limits, None)
}

/// [`fixture`], with the server's own user given as `own_uid` rather than
/// read, so a test can be a peer of another user without being one.
fn fixture_for(tag: &str, limits: Limits, own_uid: Option<u32>) -> Fixture {
    let dir = std::env::temp_dir().join(format!("dd-front-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (w, _) = World::load(&root.join("tests/fixture/world")).unwrap();
    let policy = Policy::load(&root.join("../core/tests/fixture/policy")).unwrap();
    let store = SqliteStore::open(&dir.join("live.sqlite")).unwrap();
    let (world, _thread, _) =
        downdelving_core::start_with_policy(w, Box::new(store), Some(policy)).unwrap();
    let passes = Arc::new(Fake::default());
    let own = fs::metadata(&dir).map(|m| std::os::unix::fs::MetadataExt::uid(&m));
    let front = Arc::new(Front::new(
        passes.clone(),
        DoorLog::open(&dir).unwrap(),
        own_uid.unwrap_or_else(|| own.unwrap()),
        "1",
        limits,
    ));
    let (stop, stopping) = watch::channel(false);
    Fixture {
        dir,
        passes,
        front,
        world,
        _stop: stop,
        stopping,
    }
}

/// A client's end of one connection.
struct Client {
    read: BufReader<ClientRead>,
    write: OwnedWriteHalf,
    server: tokio::task::JoinHandle<()>,
}

impl Fixture {
    fn connect(&self) -> Client {
        let (client, server) = UnixStream::pair().unwrap();
        let server = tokio::spawn(serve_connection(
            server,
            self.front.clone(),
            self.world.clone(),
            self.stopping.clone(),
        ));
        let (read, write) = client.into_split();
        Client {
            read: BufReader::new(read),
            write,
            server,
        }
    }

    /// A connection with `pass` presented and accepted.
    async fn open(&self, pass: &str) -> Client {
        let mut c = self.connect();
        c.send(pass).await;
        let r = c.request(1, "ping", json!({})).await;
        assert_eq!(r["result"], json!({}), "{r}");
        c
    }

    fn log(&self) -> String {
        fs::read_to_string(self.dir.join(DOOR_LOG)).unwrap_or_default()
    }

    fn records(&self) -> Vec<Value> {
        self.log()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// Waits until the log has a record with `event`, for the connection to
    /// have finished writing it.
    async fn logged(&self, event: &str) -> Value {
        for _ in 0..200 {
            if let Some(r) = self.records().into_iter().find(|r| r["event"] == event) {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no `{event}` in the log:\n{}", self.log());
    }
}

impl Client {
    async fn send(&mut self, line: &str) {
        self.write.write_all(line.as_bytes()).await.unwrap();
        self.write.write_all(b"\n").await.unwrap();
    }

    /// The next line, or `None` at the end of the connection.
    async fn line(&mut self) -> Option<String> {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(10), self.read.read_line(&mut line))
            .await
            .expect("no answer in time")
            .unwrap();
        (n > 0).then_some(line)
    }

    async fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.send(&msg.to_string()).await;
        let line = self.line().await.expect("the connection closed");
        serde_json::from_str(&line).unwrap()
    }

    /// The connection is closed by the server.
    async fn closed(&mut self) {
        assert_eq!(self.line().await, None);
    }
}

/// No pass, no hash or 8-character piece of one, and none of `words`, in
/// `text`.
fn holds_none(text: &str, passes: &[String], words: &[&str]) {
    for p in passes {
        assert!(!text.contains(p.as_str()), "a pass in:\n{text}");
        assert!(!text.contains(&p[8..]), "a pass's body in:\n{text}");
        let h = pass_hash(p);
        for i in 0..=56 {
            assert!(!text.contains(&h[i..i + 8]), "a hash fragment in:\n{text}");
        }
    }
    for w in words {
        assert!(!text.contains(w), "{w:?} in:\n{text}");
    }
}

// --- W7 steps 2 and 3: a live pass opens an unattached session --------------

#[tokio::test]
async fn a_live_pass_opens_a_session_that_answers_the_fixed_methods() {
    let f = fixture("open", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let mut c = f.connect();
    // The pass, then `initialize` at once, as a client sends them: a right
    // pass is answered with nothing.
    c.send(&pass(1)).await;
    let init = c
        .request(1, "initialize", json!({ "protocolVersion": "2025-06-18" }))
        .await;
    assert_eq!(
        init["result"]["serverInfo"]["name"], "downdelving",
        "{init}"
    );
    assert_eq!(
        init["result"]["instructions"], MCP_FRONT_DOOR.instructions,
        "{init}"
    );
    c.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
        .await;
    assert_eq!(c.request(2, "ping", json!({})).await["result"], json!({}));
    // No tools yet: they come from the table in the next step (W15).
    assert_eq!(
        c.request(3, "tools/list", json!({})).await["result"],
        json!({ "tools": [] })
    );
    // Anything else is refused, without repeating the request.
    let r = c
        .request(
            4,
            "tools/call",
            json!({ "name": "look", "secret": "xyzzy" }),
        )
        .await;
    assert_eq!(r["error"]["code"], mcp::METHOD_NOT_FOUND, "{r}");
    assert_eq!(r["error"]["message"], UNMATCHED);
    let r = c.request(5, "grant_role", json!({})).await;
    assert_eq!(r["error"]["message"], UNMATCHED);

    let opened = f.logged("opened").await;
    assert_eq!(opened["account"], ACCOUNT);
    assert_eq!(opened["door"], "mcp-front-door");
    drop(c);
    let closed = f.logged("closed").await;
    assert_eq!(closed["account"], ACCOUNT);
    let methods: Vec<String> = f
        .records()
        .iter()
        .filter(|r| r["event"] == "request")
        .map(|r| format!("{} {}", r["method"], r["outcome"]))
        .collect();
    assert_eq!(
        methods,
        [
            r#""initialize" "done""#,
            r#""ping" "done""#,
            r#""tools/list" "done""#,
            r#""unmatched" "refused""#,
            r#""unmatched" "refused""#,
        ]
    );
    holds_none(&f.log(), &[pass(1)], &["xyzzy", "grant_role", "look"]);
}

#[tokio::test]
async fn a_right_pass_after_a_wrong_one_opens() {
    let f = fixture("retry", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let mut c = f.connect();
    c.send(&pass(2)).await;
    assert_eq!(c.line().await.as_deref(), Some(REFUSED));
    c.send(&pass(1)).await;
    assert_eq!(c.request(1, "ping", json!({})).await["result"], json!({}));
}

// --- W7 step 2: every failure alike -----------------------------------------

/// Unknown, expired, revoked, not UTF-8, JSON, empty, too long: the same
/// bytes, after the same delay, measured from the line's sending. The
/// window is a second wide, for slow runners; what matters is that no class
/// is answered before the delay, and that the classes take alike.
#[tokio::test]
async fn every_failure_gets_the_same_bytes_after_the_same_delay() {
    let f = fixture("alike", limits());
    f.passes.set(&pass(1), Err("expired"));
    f.passes.set(&pass(2), Err("revoked"));
    let too_long = format!("ddpass1_{}", "a".repeat(200));
    let lines: Vec<Vec<u8>> = vec![
        pass(0).into_bytes(),
        pass(1).into_bytes(),
        pass(2).into_bytes(),
        b"ddpass1_\xff\xfe".to_vec(),
        br#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#.to_vec(),
        Vec::new(),
        too_long.clone().into_bytes(),
    ];
    let delay = limits().failure_delay;
    let mut took_all = Vec::new();
    for line in &lines {
        let mut c = f.connect();
        let started = std::time::Instant::now();
        c.write.write_all(line).await.unwrap();
        c.write.write_all(b"\n").await.unwrap();
        let answer = c.line().await;
        let took = started.elapsed();
        assert_eq!(answer.as_deref(), Some(REFUSED), "{line:?}");
        assert!(
            took >= delay && took < delay + Duration::from_secs(1),
            "{line:?} took {took:?}"
        );
        took_all.push(took);
    }
    let spread = took_all
        .iter()
        .max()
        .unwrap()
        .saturating_sub(*took_all.iter().min().unwrap());
    assert!(spread < Duration::from_secs(1), "{took_all:?}");
    let classes: Vec<Value> = f
        .records()
        .iter()
        .filter(|r| r["event"] == "failed")
        .map(|r| r["class"].clone())
        .collect();
    assert_eq!(
        classes,
        [
            "unknown",
            "expired",
            "revoked",
            "malformed",
            "unknown",
            "unknown",
            "malformed"
        ]
    );
    holds_none(
        &f.log(),
        &[pass(0), pass(1), pass(2), too_long],
        &["initialize", "jsonrpc"],
    );
    // The answer itself holds nothing of any line.
    holds_none(REFUSED, &[pass(0), pass(1), pass(2)], &["ddpass1_"]);
}

#[tokio::test]
async fn the_third_wrong_pass_closes_the_connection() {
    let f = fixture("third", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let mut c = f.connect();
    for n in 2..5 {
        c.send(&pass(n)).await;
    }
    // The right pass, fourth, is never read.
    c.send(&pass(1)).await;
    for _ in 0..3 {
        assert_eq!(c.line().await.as_deref(), Some(REFUSED));
    }
    c.closed().await;
    let limit = f.logged("limit").await;
    assert_eq!(limit["limit"], "wrong-on-connection");
    assert!(!f.log().contains("opened"));
}

/// The hourly tally counts a connection's first line only: three wrong
/// lines on one connection are one strike, so a stale pass followed at once
/// by `initialize` counts once (and ten connections with one each slow the
/// address).
#[tokio::test]
async fn only_a_connections_first_line_counts_toward_the_hourly_tally() {
    let f = fixture("tally", limits());
    let mut c = f.connect();
    c.send(&pass(2)).await;
    c.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#)
        .await;
    c.send(&pass(3)).await;
    for _ in 0..3 {
        assert_eq!(c.line().await.as_deref(), Some(REFUSED));
    }
    c.closed().await;
    assert_eq!(f.front.strikes.lock().unwrap().at.len(), 1);
    for _ in 1..WRONG_PER_ADDRESS {
        let mut c = f.connect();
        c.send(&pass(2)).await;
        assert_eq!(c.line().await.as_deref(), Some(REFUSED));
    }
    assert_eq!(f.front.strikes.lock().unwrap().at.len(), WRONG_PER_ADDRESS);
    assert!(f.front.slowed(Instant::now()));
}

/// A lookup slower than the fixed delay is cut off at it and refused
/// (failing closed), so the answer's time hides the lookup's, a live
/// pass's included.
#[tokio::test]
async fn a_lookup_slower_than_the_delay_is_refused_at_the_delay() {
    let f = fixture("stall", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let stall = Duration::from_millis(900);
    *f.passes.stall.lock().unwrap() = stall;
    let delay = limits().failure_delay;
    let mut c = f.connect();
    let started = std::time::Instant::now();
    c.send(&pass(1)).await;
    assert_eq!(c.line().await.as_deref(), Some(REFUSED));
    let took = started.elapsed();
    assert!(took >= delay && took < stall, "took {took:?}");
    assert_eq!(f.logged("failed").await["class"], "unavailable");
    assert!(!f.log().contains("opened"));
}

/// RFD 0011 Z8, as the porter's interface has it: a peer of any user but
/// the server's own or the superuser is closed unanswered, and logged.
#[tokio::test]
async fn a_peer_of_another_user_is_closed_unanswered() {
    let me = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
    if me == 0 {
        eprintln!("skipped: run as the superuser, whom the door admits");
        return;
    }
    let f = fixture_for("peer", limits(), Some(me + 1));
    let mut c = f.connect();
    c.closed().await;
    let refused = f.logged("refused-peer").await;
    assert_eq!(refused["uid"], me);
    assert!(!f.log().contains("failed"));
}

/// W22: a message of exactly 64 KiB, its `\n` aside, is taken.
#[tokio::test]
async fn a_message_of_exactly_64_kib_is_taken() {
    let f = fixture("exact", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let mut c = f.open(&pass(1)).await;
    let bare =
        json!({ "jsonrpc": "2.0", "id": 2, "method": "ping", "params": { "x": "" } }).to_string();
    let pad = MAX_MESSAGE - bare.len();
    let exact =
        json!({ "jsonrpc": "2.0", "id": 2, "method": "ping", "params": { "x": "y".repeat(pad) } })
            .to_string();
    assert_eq!(exact.len(), MAX_MESSAGE);
    c.send(&exact).await;
    let r: Value = serde_json::from_str(&c.line().await.unwrap()).unwrap();
    assert_eq!(r["result"], json!({}), "{r}");
}

#[tokio::test]
async fn a_line_too_long_for_a_pass_is_answered_alike_and_closes() {
    let f = fixture("long", limits());
    let mut c = f.connect();
    // The server stops reading at the limit and closes after its answer, so
    // the rest of the line may meet a closed socket.
    let _ = c.write.write_all("x".repeat(1_000).as_bytes()).await;
    assert_eq!(c.line().await.as_deref(), Some(REFUSED));
    c.closed().await;
}

#[tokio::test]
async fn presenting_past_the_time_closes_the_connection() {
    let mut l = limits();
    l.present = Duration::from_millis(200);
    let f = fixture("late", l);
    let mut c = f.connect();
    // Part of a pass, and no end of line.
    c.write.write_all(&pass(1).as_bytes()[..20]).await.unwrap();
    assert_eq!(c.line().await.as_deref(), Some(REFUSED));
    c.closed().await;
    assert_eq!(f.logged("limit").await["limit"], "present-time");
    holds_none(&f.log(), &[], &[&pass(1)[..20]]);
}

// --- W22: limits before and around the pass ----------------------------------

/// W7 step 1: past the limit of unproved connections, a connection is
/// refused before anything is read; once one proves its account, its place
/// is free.
#[tokio::test]
async fn unproved_connections_past_the_limit_are_refused_before_anything_is_read() {
    let mut l = limits();
    l.max_unproved = 2;
    let f = fixture("unproved", l);
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let mut a = f.connect();
    let _b = f.connect();
    let _ = f.logged("connection").await;
    // Both are counted before the third arrives.
    for _ in 0..200 {
        if f.front.unproved.load(Ordering::SeqCst) == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let mut c = f.connect();
    c.send(&pass(1)).await;
    let busy: Value = serde_json::from_str(&c.line().await.unwrap()).unwrap();
    assert_eq!(busy["error"]["message"], BUSY);
    c.closed().await;
    assert_eq!(f.logged("limit").await["limit"], "unproved-connections");
    // A proved connection no longer counts.
    a.send(&pass(1)).await;
    assert_eq!(a.request(1, "ping", json!({})).await["result"], json!({}));
    let _d = f.open(&pass(1)).await;
}

#[test]
fn ten_wrong_lines_in_an_hour_slow_the_address() {
    let t0 = Instant::now();
    let mut s = Strikes::default();
    for i in 0..WRONG_PER_ADDRESS as u64 {
        assert!(!s.slowed(t0 + Duration::from_secs(i)));
        s.strike(t0 + Duration::from_secs(i));
    }
    assert!(s.slowed(t0 + Duration::from_secs(10)));
    // An hour after the first, it is forgotten, and the count is nine.
    assert!(!s.slowed(t0 + ADDRESS_WINDOW));
    s.strike(t0 + ADDRESS_WINDOW);
    assert!(s.slowed(t0 + ADDRESS_WINDOW));
    assert!(!s.slowed(t0 + ADDRESS_WINDOW * 3));
}

/// Past ten wrong lines, from any connection, every answer to a pass line
/// waits the longer delay, a right pass's included.
#[tokio::test]
async fn a_slowed_address_waits_longer_for_every_answer() {
    let f = fixture("slowed", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    {
        let mut strikes = f.front.strikes.lock().unwrap();
        for _ in 0..WRONG_PER_ADDRESS {
            strikes.strike(Instant::now());
        }
    }
    let slowed = limits().slowed_delay;
    let mut c = f.connect();
    let started = std::time::Instant::now();
    c.send(&pass(2)).await;
    assert_eq!(c.line().await.as_deref(), Some(REFUSED));
    assert!(started.elapsed() >= slowed, "{:?}", started.elapsed());
    let started = std::time::Instant::now();
    c.send(&pass(1)).await;
    assert_eq!(c.request(1, "ping", json!({})).await["result"], json!({}));
    assert!(started.elapsed() >= slowed, "{:?}", started.elapsed());
    assert!(
        f.records()
            .iter()
            .any(|r| r["event"] == "limit" && r["limit"] == "slowed")
    );
}

#[test]
fn requests_are_limited_per_second_and_per_minute() {
    let t0 = Instant::now();
    let mut r = Rate::default();
    for _ in 0..PER_SECOND {
        assert!(r.admit(t0));
    }
    assert!(!r.admit(t0 + Duration::from_millis(999)));
    // A second later, five more; and so on, to sixty in the minute.
    let mut t = t0;
    for s in 1..12 {
        t = t0 + Duration::from_secs(s);
        for _ in 0..PER_SECOND {
            assert!(r.admit(t), "second {s}");
        }
    }
    assert!(!r.admit(t + Duration::from_secs(1)));
    // A minute after the first five, five go again.
    assert!(r.admit(t0 + Duration::from_secs(60)));
}

#[tokio::test]
async fn a_request_past_the_rate_is_refused_and_the_session_goes_on() {
    let f = fixture("rate", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    // `open` sends one ping.
    let mut c = f.open(&pass(1)).await;
    let mut refused = None;
    for id in 2..=(PER_SECOND as u64 + 1) {
        let r = c.request(id, "ping", json!({})).await;
        if r.get("error").is_some() {
            refused = Some(r);
            break;
        }
    }
    let r = refused.expect("the sixth request in a second was answered");
    assert_eq!(r["error"]["message"], TOO_MANY, "{r}");
    assert_eq!(f.logged("limit").await["limit"], "requests");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(c.request(99, "ping", json!({})).await["result"], json!({}));
}

#[tokio::test]
async fn a_message_past_64_kib_is_refused_and_closes() {
    let f = fixture("big", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let mut c = f.open(&pass(1)).await;
    let big = json!({ "jsonrpc": "2.0", "id": 2, "method": "ping", "params": { "x": "y".repeat(MAX_MESSAGE) } });
    c.send(&big.to_string()).await;
    let r: Value = serde_json::from_str(&c.line().await.unwrap()).unwrap();
    assert_eq!(r["error"]["message"], TOO_LONG);
    c.closed().await;
    assert_eq!(f.logged("limit").await["limit"], "message-size");
}

/// W22, 0013's handoff: four sessions for one account; the fifth is refused
/// with the loop's words, and the connection closed (W7 step 3).
#[tokio::test]
async fn a_fifth_session_for_one_account_is_refused() {
    let f = fixture("fifth", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let mut open = Vec::new();
    for _ in 0..4 {
        open.push(f.open(&pass(1)).await);
    }
    let mut c = f.connect();
    c.send(&pass(1)).await;
    let r: Value = serde_json::from_str(&c.line().await.unwrap()).unwrap();
    assert_eq!(r["error"]["code"], REFUSAL_CODE, "{r}");
    assert!(
        r["error"]["message"].as_str().unwrap().contains("session"),
        "{r}"
    );
    c.closed().await;
    assert_eq!(f.logged("refused-opening").await["account"], ACCOUNT);
    // One closes; a new one opens.
    drop(open.pop());
    let _ = f.logged("closed").await;
    let _again = f.open(&pass(1)).await;
}

// --- RFD 0008 I4: expiry and revocation end sessions -------------------------

#[tokio::test]
async fn a_request_after_revocation_ends_the_session() {
    let f = fixture("revoked", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let mut c = f.open(&pass(1)).await;
    f.passes.set(&pass(1), Err("revoked"));
    let r = c.request(7, "ping", json!({})).await;
    assert_eq!(r["id"], 7);
    assert_eq!(r["error"]["message"], ENDED, "{r}");
    c.closed().await;
    c.server.await.unwrap();
    let closed = f.logged("closed").await;
    assert_eq!(closed["why"], "pass-not-live");
    assert_eq!(closed["account"], ACCOUNT);
}

#[tokio::test]
async fn an_idle_session_ends_when_its_pass_expires() {
    let mut l = limits();
    l.recheck = Duration::from_millis(100);
    let f = fixture("expired", l);
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let mut c = f.open(&pass(1)).await;
    f.passes.set(&pass(1), Err("expired"));
    let r: Value = serde_json::from_str(&c.line().await.unwrap()).unwrap();
    assert_eq!(r["id"], Value::Null);
    assert_eq!(r["error"]["message"], ENDED, "{r}");
    c.closed().await;
}

/// A pass that comes to prove another account (it cannot, as the table
/// stands; this is the check's own guard) ends the session too.
#[tokio::test]
async fn a_pass_proving_another_account_ends_the_session() {
    let f = fixture("other", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let mut c = f.open(&pass(1)).await;
    f.passes
        .set(&pass(1), Ok("acct-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"));
    let r = c.request(2, "ping", json!({})).await;
    assert_eq!(r["error"]["message"], ENDED, "{r}");
}

#[tokio::test]
async fn a_stop_ends_unproved_and_open_connections() {
    let f = fixture("stop", limits());
    f.passes.set(&pass(1), Ok(ACCOUNT));
    let mut open = f.open(&pass(1)).await;
    let mut waiting = f.connect();
    let _ = f._stop.send(true);
    open.closed().await;
    waiting.closed().await;
    open.server.await.unwrap();
    waiting.server.await.unwrap();
}

// --- W21: the log --------------------------------------------------------------

/// Removes a directory on drop, a failing test's included.
struct Gone(PathBuf);

impl Drop for Gone {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_log_keeps_thirty_days() {
    let dir = std::env::temp_dir().join(format!("dd-front-prune-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let _gone = Gone(dir.clone());
    let day = 86_400;
    let t0 = 1_800_000_000;
    let log = DoorLog::open_at(&dir, t0).unwrap();
    for d in 0..5 {
        log.write_at(json!({ "event": "connection", "n": d }), t0 + d * day);
    }
    let path = dir.join(DOOR_LOG);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let count = || fs::read_to_string(&path).unwrap().lines().count();
    assert_eq!(count(), 5);
    // A torn last line, as a crash leaves; then, thirty days after the
    // third line, a reopening keeps it and the later, and drops the torn
    // line with the old.
    drop(log);
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"{\"event\":\"conn")
        .unwrap();
    let log = DoorLog::open_at(&dir, t0 + 32 * day).unwrap();
    assert_eq!(count(), 3);
    assert!(!fs::read_to_string(&path).unwrap().contains("conn\""));
    // Writing while running prunes once the oldest is a day past thirty.
    log.write_at(json!({ "event": "connection" }), t0 + 33 * day);
    assert_eq!(count(), 4, "pruned too soon");
    log.write_at(json!({ "event": "connection" }), t0 + 34 * day + 1);
    // The lines of days 2, 3 and 4 are now past thirty days: the two left
    // are the last two written.
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(count(), 2, "{text}");
    for line in text.lines() {
        let at = line_time(line).unwrap();
        assert!(at >= t0 + 33 * day, "{line}");
    }
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_link_in_the_logs_place_is_refused() {
    let dir = std::env::temp_dir().join(format!("dd-front-link-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let _gone = Gone(dir.clone());
    std::os::unix::fs::symlink(dir.join("elsewhere"), dir.join(DOOR_LOG)).unwrap();
    assert!(DoorLog::open(&dir).is_err());
    assert!(!dir.join("elsewhere").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn every_lookup_class_is_one_failure() {
    use downdelving_store::passes::LivePass;
    assert_eq!(
        classify(Lookup::Live(LivePass {
            account: ACCOUNT.into(),
            terms: "1".into(),
            issued: 0,
            expires: 1,
        })),
        Ok(Proved {
            account: ACCOUNT.into()
        })
    );
    for (r, class) in [
        (Refusal::Unknown, "unknown"),
        (Refusal::Expired, "expired"),
        (Refusal::Revoked, "revoked"),
    ] {
        assert_eq!(classify(Lookup::Refused(r)), Err(class));
    }
}
