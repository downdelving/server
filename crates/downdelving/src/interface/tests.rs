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
use downdelving_store::passes::pass_hash;

const NOW: u64 = 1_765_000_000;

fn hash(n: u32) -> String {
    pass_hash(&format!("ddpass1_{n:052}"))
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

fn ask(h: &mut Handler<Fake>, request: Value) -> Answer {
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
    let a = ask(
        &mut h,
        json!({"op":"admit","did":DID,"accepted":"1","hash":hash(1)}),
    );
    assert_eq!(a.reply["error"], "allowlist");
    assert!(h.registry.calls.is_empty(), "nothing reached the ledger");
    // A revocation is not refused for it: it only narrows.
    let a = ask(&mut h, json!({"op":"revoke","did":DID,"tags":"all"}));
    assert_eq!(a.reply["ok"], true);
    let a = ask(&mut h, json!({"op":"revoke-pass","hash":hash(1)}));
    assert_eq!(a.reply["ok"], true);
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
