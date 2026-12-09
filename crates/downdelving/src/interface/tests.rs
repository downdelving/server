//! The interface's handler, against a registry that records what reaches
//! it, and a real snapshot on disk. RFD 0019 M17 step 3's tests that are the
//! interface's: each operation; an unlisted or stale allowlist refused by
//! the server; a refused ledger write gives no pass; no reply holds a DID or
//! hash. The store's own side of each operation is tested against a real
//! ledger in `downdelving_store::enrolment`; the socket, its modes and the
//! setting, end to end, in `tests/interface.rs`.

use super::*;
use crate::allowlist::tests::{COMMIT, DID, OTHER, good};
use downdelving_store::ledger::LedgerError;
use downdelving_store::passes::{Lookup, Refusal, pass_hash};
use std::fs;
use std::os::unix::fs::MetadataExt;

const NOW: u64 = 1_765_000_000;

fn hash(n: u32) -> String {
    pass_hash(&format!("ddpass1_{n:052}"))
}

/// The hash the fake treats as already issued.
fn hash_of_known() -> String {
    hash(3)
}

/// What the fake answers, and every call that reached it.
#[derive(Default)]
struct Fake {
    calls: Vec<String>,
    ledger_refuses: bool,
}

impl Registry for Fake {
    fn admit(
        &mut self,
        now: u64,
        did: &str,
        accepted: Option<&str>,
        in_force: &str,
        hash: &str,
    ) -> Result<Admitted, AdmitError> {
        self.calls
            .push(format!("admit {now} {did} {accepted:?} {in_force} {hash}"));
        if self.ledger_refuses {
            return Err(AdmitError::Ledger(LedgerError(
                "ledger entry 0 refused: the second copy could not be written".into(),
            )));
        }
        if hash == hash_of_known() {
            return Err(AdmitError::Known);
        }
        if accepted.is_some_and(|a| a != in_force) {
            return Err(AdmitError::Terms);
        }
        Ok(Admitted {
            account: "acct-aaaa".into(),
            expires: now + 30 * 86_400,
            terms: in_force.into(),
        })
    }
    fn passes(&self, did: &str, _now: u64) -> Vec<ListedPass> {
        if did != DID {
            return Vec::new();
        }
        vec![ListedPass {
            tag: "abcdefgh".into(),
            issued: 10,
            expires: 20,
            terms: "1".into(),
        }]
    }
    fn revoke(&mut self, now: u64, did: &str, which: &Which) -> Result<usize, Unrecorded> {
        self.calls.push(format!("revoke {now} {did} {which:?}"));
        if self.ledger_refuses {
            return Err(Unrecorded(LedgerError(
                "refused; repeat after restart".into(),
            )));
        }
        Ok(match which {
            Which::All => 2,
            Which::Tags(t) => t.len(),
        })
    }
    fn revoke_pass(&mut self, now: u64, hash: &str) -> Result<(), Unrecorded> {
        self.calls.push(format!("revoke-pass {now} {hash}"));
        if self.ledger_refuses {
            return Err(Unrecorded(LedgerError(
                "the ledger is refusing writes; repeat after restart".into(),
            )));
        }
        Ok(())
    }
    fn account(&self, did: &str) -> Option<String> {
        (did == DID).then(|| "acct-aaaa".to_string())
    }
}

struct Data(PathBuf);
impl Drop for Data {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A data directory whose snapshot backs [`DID`], fetched a minute ago.
fn data(tag: &str) -> Data {
    let d = std::env::temp_dir().join(format!("dd-iface-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    good(&d, "a", DID, NOW - 60);
    Data(d)
}

fn handler(d: &Data) -> Handler<Fake> {
    Handler::new(Fake::default(), &d.0, "1")
}

fn ask<R: Registry>(h: &mut Handler<R>, request: Value) -> Answer {
    let answer = h.handle(request.to_string().as_bytes(), NOW);
    no_did_or_hash(&answer);
    answer
}

/// Neither the reply nor the log's record holds a DID, a hash, or any part
/// of a hash as long as a tag (M3; RFD 0012 W21).
fn no_did_or_hash(answer: &Answer) {
    for text in [answer.reply.to_string(), answer.record.to_string()] {
        for did in [
            DID,
            OTHER,
            "abcdefghijklmnopqrstuvwx",
            "zyxwvutsrqponmlkjihgfedc",
        ] {
            assert!(!text.contains(did), "{text}");
        }
        for n in 0..4 {
            let h = hash(n);
            for i in 0..=56 {
                assert!(!text.contains(&h[i..i + 8]), "{text}");
            }
        }
    }
}

// --- Each operation ---------------------------------------------------------

#[test]
fn admit_answers_the_account_the_expiry_and_the_terms() {
    let d = data("admit");
    let mut h = handler(&d);
    let a = ask(
        &mut h,
        json!({"op":"admit","did":DID,"accepted":"1","hash":hash(1)}),
    );
    assert_eq!(
        a.reply,
        json!({"ok":true,"account":"acct-aaaa","expires":NOW + 30 * 86_400,"terms":"1"})
    );
    assert_eq!(a.op, Some("admit"));
    assert_eq!(a.record["outcome"], "done");
    assert_eq!(a.record["account"], "acct-aaaa");
    assert_eq!(a.record["allowlist"], COMMIT);
    assert_eq!(
        h.registry.calls,
        vec![format!("admit {NOW} {DID} Some(\"1\") 1 {}", hash(1))]
    );
    // Renewal without accepting: `accepted` null or absent.
    for req in [
        json!({"op":"admit","did":DID,"accepted":null,"hash":hash(2)}),
        json!({"op":"admit","did":DID,"hash":hash(2)}),
    ] {
        ask(&mut h, req);
        assert_eq!(
            h.registry.calls.last().unwrap(),
            &format!("admit {NOW} {DID} None 1 {}", hash(2))
        );
    }
}

#[test]
fn admit_refuses_a_version_not_in_force() {
    let d = data("terms");
    let mut h = handler(&d);
    let a = ask(
        &mut h,
        json!({"op":"admit","did":DID,"accepted":"2","hash":hash(1)}),
    );
    assert_eq!(a.reply["error"], "terms");
    assert_eq!(a.reply["ok"], false);
}

#[test]
fn passes_lists_by_tag() {
    let d = data("passes");
    let mut h = handler(&d);
    let a = ask(&mut h, json!({"op":"passes","did":DID}));
    assert_eq!(
        a.reply,
        json!({"ok":true,"passes":[{"tag":"abcdefgh","issued":10,"expires":20,"terms":"1"}]})
    );
    assert_eq!(a.record["listed"], 1);
    assert_eq!(a.record["account"], "acct-aaaa");
}

#[test]
fn revoke_takes_tags_or_all() {
    let d = data("revoke");
    let mut h = handler(&d);
    let a = ask(
        &mut h,
        json!({"op":"revoke","did":DID,"tags":["abcdefgh","bcdefghi"]}),
    );
    assert_eq!(a.reply, json!({"ok":true,"revoked":2}));
    let a = ask(&mut h, json!({"op":"revoke","did":DID,"tags":"all"}));
    assert_eq!(a.reply, json!({"ok":true,"revoked":2}));
    assert_eq!(
        h.registry.calls,
        vec![
            format!("revoke {NOW} {DID} Tags([\"abcdefgh\", \"bcdefghi\"])"),
            format!("revoke {NOW} {DID} All"),
        ]
    );
}

#[test]
fn revoke_pass_answers_alike() {
    let d = data("revoke-pass");
    let mut h = handler(&d);
    let a = ask(&mut h, json!({"op":"revoke-pass","hash":hash(1)}));
    assert_eq!(a.reply, json!({"ok":true}));
    assert_eq!(a.op, Some("revoke-pass"));
    // While the ledger refuses, the same refusal for any hash.
    h.registry.ledger_refuses = true;
    let one = ask(&mut h, json!({"op":"revoke-pass","hash":hash(1)}));
    let two = ask(&mut h, json!({"op":"revoke-pass","hash":hash(2)}));
    assert_eq!(one.reply, two.reply);
    assert_eq!(one.reply["error"], "ledger");
}

// --- The allowlist, read by the server --------------------------------------

#[test]
fn an_unlisted_did_is_refused_by_the_server() {
    let d = data("unlisted");
    let mut h = handler(&d);
    for req in [
        json!({"op":"admit","did":OTHER,"accepted":"1","hash":hash(1)}),
        json!({"op":"passes","did":OTHER}),
    ] {
        let a = ask(&mut h, req);
        assert_eq!(a.reply["error"], "not-listed");
        assert_eq!(a.record["allowlist"], COMMIT);
    }
    assert!(h.registry.calls.is_empty(), "nothing reached the ledger");
}

#[test]
fn a_stale_or_missing_allowlist_is_refused_by_the_server() {
    let d = data("stale");
    good(&d.0, "b", DID, NOW - allowlist::MAX_AGE - 1);
    let mut h = handler(&d);
    for req in [
        json!({"op":"admit","did":DID,"accepted":"1","hash":hash(1)}),
        json!({"op":"passes","did":DID}),
    ] {
        let a = ask(&mut h, req);
        assert_eq!(a.reply["error"], "allowlist");
        assert!(a.reply["message"].as_str().unwrap().contains("stale"));
    }
    fs::remove_dir_all(d.0.join(allowlist::DIR)).unwrap();
    for req in [
        json!({"op":"admit","did":DID,"accepted":"1","hash":hash(1)}),
        json!({"op":"passes","did":DID}),
        json!({"op":"revoke","did":DID,"tags":"all"}),
    ] {
        let a = ask(&mut h, req);
        assert_eq!(a.reply["error"], "allowlist");
    }
    assert!(h.registry.calls.is_empty(), "nothing reached the ledger");
    // revoke-pass carries no DID, and is not refused for it: a found pass
    // is revoked at once (G4).
    let a = ask(&mut h, json!({"op":"revoke-pass","hash":hash(1)}));
    assert_eq!(a.reply["ok"], true);
}

#[test]
fn revoke_is_refused_for_an_unlisted_did_or_a_stale_snapshot_and_writes_nothing() {
    // M3: "any DID", revoke's included.
    let d = data("revoke-m3");
    let mut h = handler(&d);
    for tags in [json!("all"), json!(["abcdefgh"])] {
        let a = ask(&mut h, json!({"op":"revoke","did":OTHER,"tags":tags}));
        assert_eq!(a.reply["error"], "not-listed", "{}", a.reply);
        assert_eq!(a.record["allowlist"], COMMIT);
    }
    good(&d.0, "b", DID, NOW - allowlist::MAX_AGE - 1);
    let a = ask(&mut h, json!({"op":"revoke","did":DID,"tags":"all"}));
    assert_eq!(a.reply["error"], "allowlist");
    assert!(h.registry.calls.is_empty(), "nothing reached the ledger");
    // Listed and fresh again, it reaches the ledger.
    good(&d.0, "c", DID, NOW);
    let a = ask(&mut h, json!({"op":"revoke","did":DID,"tags":"all"}));
    assert_eq!(a.reply["ok"], true);
    assert_eq!(a.record["allowlist"], COMMIT);
    assert_eq!(h.registry.calls.len(), 1);
}

#[test]
fn a_known_hash_is_answered_as_failed_without_naming_it() {
    let d = data("known");
    let mut h = handler(&d);
    let a = ask(
        &mut h,
        json!({"op":"admit","did":DID,"accepted":"1","hash":hash_of_known()}),
    );
    assert_eq!(
        a.reply,
        json!({"ok":false,"error":"failed","message":FAILED})
    );
    // Only the log says why.
    assert!(
        a.record["detail"]
            .as_str()
            .unwrap()
            .contains("already known")
    );
}

#[test]
fn a_key_given_twice_is_invalid() {
    let d = data("dup-keys");
    let mut h = handler(&d);
    for line in [
        format!(
            r#"{{"op":"admit","op":"revoke-pass","hash":"{}"}}"#,
            hash(1)
        ),
        format!(
            r#"{{"op":"revoke-pass","hash":"{}","hash":"{}"}}"#,
            hash(1),
            hash(2)
        ),
        format!(r#"{{"op":"passes","did":"{DID}","d\u0069d":"{DID}"}}"#),
    ] {
        let a = h.handle(line.as_bytes(), NOW);
        no_did_or_hash(&a);
        assert_eq!(a.reply["error"], "invalid", "{line}");
        assert!(a.reply["message"].as_str().unwrap().contains("twice"));
    }
    assert!(h.registry.calls.is_empty());
    // A key's text inside a value is no key.
    let a = ask(&mut h, json!({"op":"revoke","did":DID,"tags":["abcdefgh"]}));
    assert_eq!(a.reply["ok"], true);
    assert!(!repeats_a_key(br#"{"op":"x","s":""op":1,\"}"#));
}

// --- The log ----------------------------------------------------------------

#[test]
fn the_log_refuses_a_link() {
    let d = data("log-link");
    let dir = d.0.join(PORTER_INTERFACE.socket_dir);
    fs::create_dir_all(&dir).unwrap();
    let target = d.0.join("elsewhere.log");
    fs::write(&target, "").unwrap();
    std::os::unix::fs::symlink(&target, dir.join(INTERFACE_LOG)).unwrap();
    assert!(InterfaceLog::open(&d.0).is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), "");
    fs::remove_file(dir.join(INTERFACE_LOG)).unwrap();
    let log = InterfaceLog::open(&d.0).unwrap();
    log.write(json!({"op":"passes"}));
    assert!(
        fs::read_to_string(dir.join(INTERFACE_LOG))
            .unwrap()
            .contains("passes")
    );
}

// --- Limits -----------------------------------------------------------------

fn shared(d: &Data, max: usize, idle: Duration) -> Arc<Shared<Fake>> {
    fs::create_dir_all(d.0.join(PORTER_INTERFACE.socket_dir)).unwrap();
    let own_uid = fs::metadata(&d.0).unwrap().uid();
    let mut s = Shared::new(handler(d), InterfaceLog::open(&d.0).unwrap(), own_uid);
    s.max_connections = max;
    s.idle = idle;
    Arc::new(s)
}

/// Opens a connection served by `shared`; returns the porter's end.
fn connect(
    shared: &Arc<Shared<Fake>>,
    stop: &watch::Receiver<bool>,
) -> (tokio::net::UnixStream, tokio::task::JoinHandle<()>) {
    let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
    let task = tokio::spawn(serve_connection(theirs, shared.clone(), stop.clone()));
    (ours, task)
}

async fn ask_on(stream: &mut tokio::net::UnixStream, request: &Value) -> Option<Value> {
    let mut line = request.to_string();
    line.push('\n');
    stream.write_all(line.as_bytes()).await.ok()?;
    let mut reply = String::new();
    let mut reader = BufReader::new(stream);
    match reader.read_line(&mut reply).await {
        Ok(0) | Err(_) => None,
        Ok(_) => serde_json::from_str(&reply).ok(),
    }
}

#[tokio::test]
async fn connections_beyond_the_cap_are_closed_unanswered() {
    let d = data("cap");
    let s = shared(&d, 2, Duration::from_secs(30));
    let (_stop, stopping) = watch::channel(false);
    let passes = json!({"op":"passes","did":DID});
    let (mut a, _) = connect(&s, &stopping);
    let (mut b, _) = connect(&s, &stopping);
    assert!(ask_on(&mut a, &passes).await.is_some());
    assert!(ask_on(&mut b, &passes).await.is_some());
    let (mut c, task) = connect(&s, &stopping);
    task.await.unwrap();
    assert!(
        ask_on(&mut c, &passes).await.is_none(),
        "the third is closed"
    );
    // One closes; a new one is served.
    drop(a);
    for _ in 0..100 {
        if s.open.load(Ordering::SeqCst) < 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (mut e, _) = connect(&s, &stopping);
    assert!(ask_on(&mut e, &passes).await.is_some());
    let log = fs::read_to_string(d.0.join("porter").join(INTERFACE_LOG)).unwrap();
    assert!(log.contains("refused-connection"), "{log}");
}

#[tokio::test]
async fn an_idle_connection_is_closed() {
    let d = data("idle");
    let s = shared(&d, 4, Duration::from_millis(200));
    let (_stop, stopping) = watch::channel(false);
    let (mut a, task) = connect(&s, &stopping);
    assert!(
        ask_on(&mut a, &json!({"op":"passes","did":DID}))
            .await
            .is_some()
    );
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("closed after the idle limit")
        .unwrap();
    assert_eq!(s.open.load(Ordering::SeqCst), 0);
    let log = fs::read_to_string(d.0.join("porter").join(INTERFACE_LOG)).unwrap();
    assert!(log.contains("closed-idle"), "{log}");
}

#[test]
fn the_limits_are_small_and_fixed() {
    assert_eq!(MAX_CONNECTIONS, 4);
    assert_eq!(IDLE_TIMEOUT, Duration::from_secs(30));
}

#[test]
fn the_configured_terms_version_must_have_its_file() {
    let d = data("terms-file");
    let mut h = Handler::new(Fake::default(), &d.0, "2");
    let a = ask(
        &mut h,
        json!({"op":"admit","did":DID,"accepted":"2","hash":hash(1)}),
    );
    assert_eq!(a.reply["error"], "allowlist");
    assert!(h.registry.calls.is_empty());
}

// --- A refused ledger write gives no pass -----------------------------------

#[test]
fn a_refused_ledger_write_gives_no_pass() {
    let d = data("ledger");
    let mut h = handler(&d);
    h.registry.ledger_refuses = true;
    let a = ask(
        &mut h,
        json!({"op":"admit","did":DID,"accepted":"1","hash":hash(1)}),
    );
    assert_eq!(a.reply["ok"], false);
    assert_eq!(a.reply["error"], "ledger");
    assert!(a.reply.get("account").is_none());
    assert!(a.reply.get("expires").is_none());
    assert!(
        a.reply["message"]
            .as_str()
            .unwrap()
            .contains("no pass may be shown")
    );
    let a = ask(&mut h, json!({"op":"revoke","did":DID,"tags":"all"}));
    assert_eq!(a.reply["error"], "ledger");
}

// --- Only the four operations, in their form --------------------------------

#[test]
fn anything_else_is_invalid_and_never_quoted() {
    let d = data("invalid");
    let mut h = handler(&d);
    let bad_did = "did:plc:abcdefghijklmnopqrstuvwX";
    for line in [
        "".to_string(),
        "not json".to_string(),
        "[]".to_string(),
        json!({"did":DID}).to_string(),
        json!({"op":"grant","did":DID}).to_string(),
        json!({"op":"lookup","hash":hash(1)}).to_string(),
        json!({"op":"admit","did":DID,"accepted":"1"}).to_string(),
        json!({"op":"admit","did":bad_did,"accepted":"1","hash":hash(1)}).to_string(),
        json!({"op":"admit","did":"did:web:example.com","accepted":"1","hash":hash(1)}).to_string(),
        json!({"op":"admit","did":DID,"accepted":1,"hash":hash(1)}).to_string(),
        json!({"op":"admit","did":DID,"accepted":"1","hash":hash(1).to_uppercase()}).to_string(),
        json!({"op":"admit","did":DID,"accepted":"1","hash":hash(1),"expires":99}).to_string(),
        json!({"op":"passes","did":DID,"account":"acct-x"}).to_string(),
        json!({"op":"revoke","did":DID}).to_string(),
        json!({"op":"revoke","did":DID,"tags":"some"}).to_string(),
        json!({"op":"revoke","did":DID,"tags":[hash(1)]}).to_string(),
        json!({"op":"revoke","did":DID,"tags":vec!["abcdefgh"; MAX_TAGS + 1]}).to_string(),
        json!({"op":"revoke-pass","hash":"ddpass1_secret"}).to_string(),
        json!({"op":"revoke-pass","hash":hash(1),"did":DID}).to_string(),
        json!({"op":"revoke-pass","hash":hash(1),(DID):1}).to_string(),
    ] {
        let a = h.handle(line.as_bytes(), NOW);
        no_did_or_hash(&a);
        let text = a.reply.to_string();
        assert_eq!(a.reply["error"], "invalid", "{line}: {text}");
        assert_eq!(a.record["outcome"], "invalid", "{line}");
        for secret in [bad_did, "example.com", "ddpass1_secret", "acct-x"] {
            assert!(!text.contains(secret), "{text}");
            assert!(!a.record.to_string().contains(secret));
        }
    }
    assert!(h.registry.calls.is_empty());
}

#[test]
fn the_row_names_the_four_operations() {
    assert_eq!(
        PORTER_INTERFACE.operations,
        &["admit", "passes", "revoke", "revoke-pass"]
    );
}

// --- The shared pass table --------------------------------------------------

/// A directory on a device other than the temporary directory's, as
/// `tests/interface.rs` finds one: `$DD_TEST_SECOND_DEVICE`, else
/// `/dev/shm`; or `None` where there is none (macOS, by default).
fn second_device(tag: &str) -> Option<Data> {
    let base = std::env::var_os("DD_TEST_SECOND_DEVICE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/dev/shm"));
    let here = fs::metadata(std::env::temp_dir()).ok()?.dev();
    if fs::metadata(&base).ok()?.dev() == here {
        return None;
    }
    let dir = base.join(format!("dd-iface-second-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).ok()?;
    Some(Data(dir))
}

/// Every call through one holder of a shared registry reaches the registry
/// the other holders hold: there is one table, not a copy each.
#[test]
fn a_shared_registry_is_one_registry() {
    let d = data("shared-fake");
    let table = Arc::new(Mutex::new(Fake::default()));
    let second = table.clone();
    let mut h = Handler::new(table, &d.0, "1");
    let a = ask(&mut h, json!({"op":"revoke-pass","hash":hash(1)}));
    assert_eq!(a.reply, json!({"ok": true}));
    assert_eq!(
        second.lock().unwrap().calls,
        vec![format!("revoke-pass {NOW} {}", hash(1))]
    );
}

/// A holder that panicked with the lock held leaves the interface failing
/// closed: the call panics, which `serve_connection` answers `failed`.
#[test]
fn a_poisoned_table_refuses() {
    let d = data("poisoned");
    let table = Arc::new(Mutex::new(Fake::default()));
    let other = table.clone();
    let _ = std::thread::spawn(move || {
        let _held = other.lock().unwrap();
        panic!("a holder panics with the lock held");
    })
    .join();
    let mut h = Handler::new(table.clone(), &d.0, "1");
    let line = json!({"op":"revoke-pass","hash":hash(1)}).to_string();
    let answered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.handle(line.as_bytes(), NOW)
    }));
    assert!(answered.is_err());
    assert!(
        table
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .calls
            .is_empty()
    );
}

/// RFD 0019 M14 and RFD 0008 I4 against a real ledger: a pass admitted and
/// then revoked through the interface is live, then revoked, to a second
/// holder of the table (the front door, later); and one the second holder
/// revokes (W12) leaves the interface's `passes`.
#[test]
fn a_revocation_through_the_interface_is_seen_by_a_second_holder() {
    let d = data("shared-real");
    let Some(second) = second_device("shared-real") else {
        // CI runs on Linux, which has /dev/shm: a skip there would hide a
        // test that never ran, so it fails instead.
        assert!(
            std::env::var_os("CI").is_none(),
            "no directory on a second device in CI; this test must run there"
        );
        eprintln!(
            "skipped: no directory on a second device (set DD_TEST_SECOND_DEVICE, or run on Linux with /dev/shm)"
        );
        return;
    };
    let opened =
        downdelving_store::ledger::open(&d.0.join("ledger"), &second.0.join("ledger")).unwrap();
    let table = share(
        Enrolment::start(
            opened.ledger,
            &opened.entries,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        )
        .unwrap(),
    );
    let door = table.clone();
    let mut h = Handler::new(table, &d.0, "1");

    for n in [0, 1] {
        let a = ask(
            &mut h,
            json!({"op":"admit","did":DID,"accepted":"1","hash":hash(n)}),
        );
        assert_eq!(a.reply["ok"], true, "{}", a.reply);
    }
    let account = match door.lock().unwrap().lookup_hash(&hash(0), NOW) {
        Lookup::Live(p) => p.account,
        other => panic!("{other:?}"),
    };
    assert!(account.starts_with("acct-"));

    let a = ask(&mut h, json!({"op":"revoke-pass","hash":hash(0)}));
    assert_eq!(a.reply, json!({"ok": true}));
    let held = door.lock().unwrap();
    assert_eq!(
        held.lookup_hash(&hash(0), NOW),
        Lookup::Refused(Refusal::Revoked)
    );
    assert_eq!(
        held.lookup(&format!("ddpass1_{:052}", 0), NOW),
        Lookup::Refused(Refusal::Revoked)
    );
    assert!(matches!(held.lookup_hash(&hash(1), NOW), Lookup::Live(_)));
    drop(held);
    // The front door reads the same table through its own lookup (RFD 0012
    // W7 step 2): revoked, and live, as the interface left them.
    use crate::front::Passes;
    assert_eq!(door.live(&hash(0), NOW), Err("revoked"));
    assert_eq!(
        door.live(&hash(1), NOW).map(|p| p.account),
        Ok(account.clone())
    );

    // The other way: the second holder revokes, the interface lists none.
    door.lock().unwrap().revoke_pass(NOW, &hash(1)).unwrap();
    let a = ask(&mut h, json!({"op":"passes","did":DID}));
    assert_eq!(a.reply, json!({"ok": true, "passes": []}));
}
