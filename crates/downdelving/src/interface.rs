//! The porter's interface: the server's side (RFD 0019 M11, M17 step 3).
//!
//! RFD 0011 Z1 makes the porter's requests to the server one of two internal
//! interfaces, "carrying what 0008 I3 and I6 give it", and RFD 0019 M11
//! names its operations, which his approval of RFD 0019 approved by name
//! (its Decision, item 4): `admit`, `passes`, `revoke` and `revoke-pass`.
//! This module carries out those four and nothing else. It is no back door,
//! operator command or front door: its caller is the porter, never a
//! session or a person at a shell (Z1), and a further operation needs the
//! project owner's recorded approval (Z1). The porter is its own program
//! (step 4) and links neither this crate nor the store (M6); it builds
//! against the wire format below.
//!
//! # When it is served
//!
//! Off by default (M11, as RFD 0012 W2 has it for front doors). The server
//! binds the socket only when the configuration read at start says
//! `[porter] interface = true` (`crate::config`), which `server`'s reviewed
//! deployment files set for a test instance only, until gate RFDs replace
//! RFD 0008's facts 2, 3 and 5 (M11). Any project session may turn it off by
//! setting it false and restarting the server, and reports that it did.
//! `doors` prints it ([`crate::doors::PORTER_INTERFACE`]).
//!
//! # The socket
//!
//! `<data>/porter/porter.sock`, mode 0600, in a directory of mode 0700,
//! owned by the server's user; the porter runs as that user (M11). Bound by
//! `crate::door::bind_interface`, the one module that binds listeners. The
//! server also reads each connecting process's user from the operating
//! system and closes, unanswered, a connection from any user but its own or
//! the superuser, logging it. No network listener: a Unix-domain socket
//! only, as RFD 0011 K2 asks of back doors and RFD 0019 M10 of the porter.
//!
//! What it does not stop (M16): any process of the server's user can connect
//! and call `admit` for a listed DID with a hash of its own. Only M5, which
//! keeps every project session off this socket, stands against that, by
//! honesty, until the porter and server run as a user no session shares.
//!
//! # The wire format
//!
//! The porter connects, writes requests and reads replies, one JSON object a
//! line (UTF-8, each line ending in `\n`, at most [`MAX_REQUEST`] bytes),
//! one reply for each request, in order. A connection may carry any number
//! of requests. A longer line is answered `invalid` and the connection is
//! closed. Every key not listed is refused as `invalid`.
//!
//! Requests:
//!
//! ```text
//! {"op":"admit","did":"did:plc:<24>","accepted":"1","hash":"<64 hex>"}
//! {"op":"passes","did":"did:plc:<24>"}
//! {"op":"revoke","did":"did:plc:<24>","tags":["<8>", ...]}      or "tags":"all"
//! {"op":"revoke-pass","hash":"<64 hex>"}
//! ```
//!
//! - `did` is a `did:plc` in its one form, `did:plc:` and 24 characters of
//!   `a` to `z` and `2` to `7` (RFD 0008 I2).
//! - `hash` is the SHA-256 of the whole pass, prefix included, in lowercase
//!   hex (M14), as `downdelving_store::passes::pass_hash` computes it; the
//!   record names the function, `sha-256`.
//! - `accepted` is the terms version the visitor accepted on this sign-in,
//!   which must be the version in force (the configuration's
//!   `porter.terms`, M13); or `null`, or absent, to renew under the version
//!   the account last accepted (RFD 0008 I10 step 4). A first enrolment
//!   needs one.
//! - `tags` names passes by the tags `passes` gives, eight characters of
//!   `a` to `z` and `2` to `7` each, at most 64 of them, or is `"all"`.
//!
//! Replies, on success:
//!
//! ```text
//! admit         {"ok":true,"account":"acct-<32>","expires":<seconds>,"terms":"1"}
//! passes        {"ok":true,"passes":[{"tag":"<8>","issued":<s>,"expires":<s>,"terms":"1"}, ...]}
//! revoke        {"ok":true,"revoked":<count recorded>}
//! revoke-pass   {"ok":true}
//! ```
//!
//! Times are seconds since the Unix epoch, by the server's clock (RFD 0006
//! P22). The server sets the expiry, 30 days after it takes the request
//! (M14). `passes` lists live passes in order of issue; a DID with no account
//! has none, and `revoke` for one revokes none.
//!
//! On refusal: `{"ok":false,"error":"<class>","message":"<text>"}`. The
//! message is for the porter's operator; the class is one of:
//!
//! - `invalid`: not a request this interface takes;
//! - `allowlist`: the allowlist snapshot cannot be used (missing, stale,
//!   unparseable, mismatched, no terms file for the version in force; see
//!   `crate::allowlist`), so the server backs no DID (M4, M12);
//! - `not-listed`: the snapshot does not back this DID (M3);
//! - `terms`: `accepted` is not the version in force, or a first enrolment
//!   has none;
//! - `ledger`: the ledger refused the write. For `admit` nothing was
//!   enrolled, and no pass may be shown (M4). For `revoke` and `revoke-pass`
//!   the revocation is refused in memory until the server restarts, and is
//!   to be repeated after it (see `downdelving_store::passes`);
//! - `failed`: the server could not carry the request out, and changed
//!   nothing.
//!
//! `admit` and `passes` read the allowlist snapshot at every call (M12) and
//! refuse a DID it does not back (M3). `revoke` and `revoke-pass` do not: a
//! revocation only narrows, and refusing one because the snapshot went
//! stale would leave a pass live that its holder wants dead (RFD 0008 G4).
//!
//! *No reply holds a DID or a hash* (M3), nor any part of one: a pass is
//! named by its tag, which is no part of its hash
//! (`downdelving_store::enrolment::pass_tag`), and no message quotes the
//! request.
//!
//! *`revoke-pass` answers alike* (M11), in words and in time. Its reply is
//! `{"ok":true}` whether the hash was live, unknown or already revoked, and
//! the same `ledger` refusal for any hash while the ledger is refusing
//! writes. It is sent no sooner than [`REVOKE_PASS_FLOOR`] after the request
//! was read, so the time a live pass's write takes does not show. Where a
//! write takes longer than that, the difference shows, to someone who holds
//! a live pass and so learns nothing they could not learn at a door.
//!
//! # The log
//!
//! `<data>/porter/interface.log`, mode 0600, one JSON object a line, for the
//! operator: each call's time, operation and outcome, the refusal's class
//! and reason, the account identifier where there is one, and the
//! allowlist's commit where it was read (M7, M11). Never a DID, a pass or a
//! hash (RFD 0012 W21). The interface is not a back door, so RFD 0011's use
//! log and K3 do not bind it; a line that cannot be written is said on
//! standard error, and the call stands. It is never rotated or cut by the
//! server; keeping it 30 days (W21) is the operator's for now.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use downdelving_store::enrolment::{
    AdmitError, Admitted, Enrolment, ListedPass, Unrecorded, Which, is_did_plc, is_pass_hash,
};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;

use crate::allowlist;
use crate::door::stopping;
use crate::doors::{Interface, PORTER_INTERFACE};
use crate::uselog::utc_timestamp;

/// The longest request line, in bytes.
pub const MAX_REQUEST: usize = 16 * 1024;

/// The most tags one `revoke` may name.
pub const MAX_TAGS: usize = 64;

/// The interface's log's name, in the socket's directory.
pub const INTERFACE_LOG: &str = "interface.log";

/// How long `revoke-pass` takes at least, from reading the request to
/// replying: 1 second, a guess, above a ledger write's two syncs on any
/// working disk.
pub const REVOKE_PASS_FLOOR: Duration = Duration::from_secs(1);

/// What the interface needs of the store: M11's four operations, and the
/// account bound to a DID for the log. [`Enrolment`] is the only
/// implementation outside tests.
pub trait Registry: Send + 'static {
    fn admit(
        &mut self,
        now: u64,
        did: &str,
        accepted: Option<&str>,
        in_force: &str,
        hash: &str,
    ) -> Result<Admitted, AdmitError>;
    fn passes(&self, did: &str, now: u64) -> Vec<ListedPass>;
    fn revoke(&mut self, now: u64, did: &str, which: &Which) -> Result<usize, Unrecorded>;
    fn revoke_pass(&mut self, now: u64, hash: &str) -> Result<(), Unrecorded>;
    fn account(&self, did: &str) -> Option<String>;
}

impl Registry for Enrolment {
    fn admit(
        &mut self,
        now: u64,
        did: &str,
        accepted: Option<&str>,
        in_force: &str,
        hash: &str,
    ) -> Result<Admitted, AdmitError> {
        Enrolment::admit(self, now, did, accepted, in_force, hash)
    }
    fn passes(&self, did: &str, now: u64) -> Vec<ListedPass> {
        Enrolment::passes(self, did, now)
    }
    fn revoke(&mut self, now: u64, did: &str, which: &Which) -> Result<usize, Unrecorded> {
        Enrolment::revoke(self, now, did, which)
    }
    fn revoke_pass(&mut self, now: u64, hash: &str) -> Result<(), Unrecorded> {
        Enrolment::revoke_pass(self, now, hash)
    }
    fn account(&self, did: &str) -> Option<String> {
        Enrolment::account(self, did).map(str::to_string)
    }
}

/// A request, parsed and checked for form.
#[derive(PartialEq, Eq)]
enum Request {
    Admit {
        did: String,
        accepted: Option<String>,
        hash: String,
    },
    Passes {
        did: String,
    },
    Revoke {
        did: String,
        which: Which,
    },
    RevokePass {
        hash: String,
    },
}

impl Request {
    fn op(&self) -> &'static str {
        match self {
            Request::Admit { .. } => "admit",
            Request::Passes { .. } => "passes",
            Request::Revoke { .. } => "revoke",
            Request::RevokePass { .. } => "revoke-pass",
        }
    }
}

/// Parses one request line for `iface`. The reason never quotes the line.
fn parse(line: &[u8], iface: &Interface) -> Result<Request, String> {
    let value: Value = serde_json::from_slice(line).map_err(|_| "not a JSON object".to_string())?;
    let Value::Object(map) = value else {
        return Err("not a JSON object".into());
    };
    let op = match map.get("op") {
        Some(Value::String(op)) => op.as_str(),
        _ => return Err("no `op`".into()),
    };
    if !iface.operations.contains(&op) {
        return Err(format!(
            "`op` is none of this interface's operations ({})",
            iface.operations.join(", ")
        ));
    }
    let keys: &[&str] = match op {
        "admit" => &["op", "did", "accepted", "hash"],
        "passes" => &["op", "did"],
        "revoke" => &["op", "did", "tags"],
        _ => &["op", "hash"],
    };
    if let Some(k) = map.keys().find(|k| !keys.contains(&k.as_str())) {
        // A key name is not a value; still, only a short, plain one is
        // repeated.
        let shown = if k.len() <= 16
            && k.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            k.as_str()
        } else {
            "?"
        };
        return Err(format!("`{shown}` is not a key of `{op}`"));
    }
    let did = || -> Result<String, String> {
        match map.get("did") {
            Some(Value::String(d)) if is_did_plc(d) => Ok(d.clone()),
            Some(Value::String(_)) => Err("`did` is not a did:plc".into()),
            _ => Err("no `did`".into()),
        }
    };
    let hash = |m: &Map<String, Value>| -> Result<String, String> {
        match m.get("hash") {
            Some(Value::String(h)) if is_pass_hash(h) => Ok(h.clone()),
            Some(Value::String(_)) => Err("`hash` is not 64 lowercase hex digits".into()),
            _ => Err("no `hash`".into()),
        }
    };
    Ok(match op {
        "admit" => Request::Admit {
            did: did()?,
            accepted: match map.get("accepted") {
                None | Some(Value::Null) => None,
                Some(Value::String(v)) => Some(v.clone()),
                Some(_) => return Err("`accepted` is not a terms version or null".into()),
            },
            hash: hash(&map)?,
        },
        "passes" => Request::Passes { did: did()? },
        "revoke" => Request::Revoke {
            did: did()?,
            which: match map.get("tags") {
                Some(Value::String(all)) if all == "all" => Which::All,
                Some(Value::Array(tags)) if tags.len() <= MAX_TAGS => {
                    let mut out = Vec::with_capacity(tags.len());
                    for t in tags {
                        match t {
                            Value::String(t)
                                if t.len() == 8
                                    && t.bytes()
                                        .all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7')) =>
                            {
                                out.push(t.clone());
                            }
                            _ => return Err("a tag is not 8 characters of a-z and 2-7".into()),
                        }
                    }
                    Which::Tags(out)
                }
                Some(Value::Array(_)) => {
                    return Err(format!("`tags` names more than {MAX_TAGS} passes"));
                }
                _ => return Err("`tags` is neither a list of tags nor \"all\"".into()),
            },
        },
        _ => Request::RevokePass { hash: hash(&map)? },
    })
}

/// One request's reply, and its line in the log.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// The operation, if the request named one this interface carries out.
    pub op: Option<&'static str>,
    pub reply: Value,
    /// The log's record, without its time.
    pub record: Value,
}

fn refused(op: Option<&'static str>, class: &str, message: &str) -> Answer {
    Answer {
        op,
        reply: json!({ "ok": false, "error": class, "message": message }),
        record: json!({ "op": op, "outcome": "refused", "error": class, "detail": message }),
    }
}

/// Carries out requests against a registry, for the data directory `data`
/// and the terms version in force `terms`.
pub struct Handler<R> {
    registry: R,
    data: PathBuf,
    terms: String,
}

impl<R: Registry> Handler<R> {
    pub fn new(registry: R, data: &Path, terms: &str) -> Handler<R> {
        Handler {
            registry,
            data: data.to_path_buf(),
            terms: terms.to_string(),
        }
    }

    /// Reads the snapshot and checks that it backs `did` (M3, M12): the
    /// commit read, or the refusal.
    fn listed(&self, op: &'static str, did: &str, now: u64) -> Result<String, Answer> {
        match allowlist::read(&self.data, &self.terms, now) {
            Err(why) => Err(refused(
                Some(op),
                "allowlist",
                &format!("the allowlist snapshot cannot be used, so no DID is backed: {why}"),
            )),
            Ok(snap) if !snap.backs(did) => {
                let mut a = refused(
                    Some(op),
                    "not-listed",
                    "the allowlist does not back this DID",
                );
                a.record["allowlist"] = json!(snap.commit);
                Err(a)
            }
            Ok(snap) => Ok(snap.commit),
        }
    }

    /// Carries out one request line at `now`, seconds since the Unix epoch
    /// by the server's clock.
    pub fn handle(&mut self, line: &[u8], now: u64) -> Answer {
        let request = match parse(line, &PORTER_INTERFACE) {
            Ok(r) => r,
            Err(why) => {
                return Answer {
                    op: None,
                    reply: json!({ "ok": false, "error": "invalid", "message": why }),
                    record: json!({ "op": null, "outcome": "invalid", "error": "invalid", "detail": why }),
                };
            }
        };
        let op = Some(request.op());
        match request {
            Request::Admit {
                did,
                accepted,
                hash,
            } => {
                let commit = match self.listed("admit", &did, now) {
                    Ok(c) => c,
                    Err(a) => return a,
                };
                let mut answer = match self.registry.admit(
                    now,
                    &did,
                    accepted.as_deref(),
                    &self.terms,
                    &hash,
                ) {
                    Ok(a) => Answer {
                        op,
                        reply: json!({ "ok": true, "account": a.account, "expires": a.expires, "terms": a.terms }),
                        record: json!({ "op": op, "outcome": "done", "account": a.account }),
                    },
                    Err(AdmitError::Invalid(why)) => {
                        let mut a = refused(op, "invalid", why);
                        a.record["outcome"] = json!("invalid");
                        a
                    }
                    Err(AdmitError::Terms) => refused(
                        op,
                        "terms",
                        &format!(
                            "the acceptance is not of the version in force ({}), or a first enrolment has none",
                            self.terms
                        ),
                    ),
                    Err(AdmitError::Ledger(e)) => refused(
                        op,
                        "ledger",
                        &format!(
                            "the ledger refused the enrolment, so nothing was enrolled and no pass may be shown: {e}"
                        ),
                    ),
                };
                answer.record["allowlist"] = json!(commit);
                answer
            }
            Request::Passes { did } => {
                let commit = match self.listed("passes", &did, now) {
                    Ok(c) => c,
                    Err(a) => return a,
                };
                let listed: Vec<Value> = self
                    .registry
                    .passes(&did, now)
                    .into_iter()
                    .map(|p| json!({ "tag": p.tag, "issued": p.issued, "expires": p.expires, "terms": p.terms }))
                    .collect();
                Answer {
                    op,
                    record: json!({
                        "op": op, "outcome": "done", "account": self.registry.account(&did),
                        "listed": listed.len(), "allowlist": commit,
                    }),
                    reply: json!({ "ok": true, "passes": listed }),
                }
            }
            Request::Revoke { did, which } => {
                let account = self.registry.account(&did);
                let mut answer = match self.registry.revoke(now, &did, &which) {
                    Ok(n) => Answer {
                        op,
                        reply: json!({ "ok": true, "revoked": n }),
                        record: json!({ "op": op, "outcome": "done", "revoked": n }),
                    },
                    Err(e) => refused(op, "ledger", &e.to_string()),
                };
                answer.record["account"] = json!(account);
                answer
            }
            Request::RevokePass { hash } => match self.registry.revoke_pass(now, &hash) {
                Ok(()) => Answer {
                    op,
                    reply: json!({ "ok": true }),
                    record: json!({ "op": op, "outcome": "done" }),
                },
                Err(e) => refused(op, "ledger", &e.to_string()),
            },
        }
    }
}

/// The interface's log: `<data>/porter/interface.log`.
pub struct InterfaceLog {
    file: Mutex<File>,
}

impl InterfaceLog {
    /// Opens the log in the socket's directory, which `bind_interface` has
    /// made, creating it owner-only.
    pub fn open(data: &Path) -> Result<InterfaceLog, String> {
        let path = data.join(PORTER_INTERFACE.socket_dir).join(INTERFACE_LOG);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .map_err(|e| format!("cannot set the mode of {}: {e}", path.display()))?;
        Ok(InterfaceLog {
            file: Mutex::new(file),
        })
    }

    /// Appends `record` with the time. A failure is said on standard error.
    pub fn write(&self, mut record: Value) {
        record["time"] = json!(utc_timestamp(SystemTime::now()));
        let mut line = record.to_string();
        line.push('\n');
        let written = match self.file.lock() {
            Ok(mut f) => f.write_all(line.as_bytes()).map_err(|e| e.to_string()),
            Err(_) => Err("the log's lock is poisoned".to_string()),
        };
        if let Err(e) = written {
            eprintln!("downdelving: the porter interface's log could not be written: {e}");
        }
    }
}

/// Seconds since the Unix epoch, by the server's clock (P22).
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// What every connection shares.
pub struct Shared {
    pub handler: Mutex<Handler<Enrolment>>,
    pub log: InterfaceLog,
    /// The server's own user, read from the socket it bound.
    pub own_uid: u32,
}

/// Serves one connection until the porter closes it or the server stops.
pub async fn serve_connection(
    stream: UnixStream,
    shared: Arc<Shared>,
    mut stop: watch::Receiver<bool>,
) {
    // Only the server's own user, or the superuser (M11: "owned by the
    // server's user. The porter runs as that user").
    match stream.peer_cred() {
        Ok(cred) if cred.uid() == shared.own_uid || cred.uid() == 0 => {}
        Ok(cred) => {
            shared
                .log
                .write(json!({ "event": "refused-peer", "uid": cred.uid() }));
            return;
        }
        Err(e) => {
            shared
                .log
                .write(json!({ "event": "refused-peer", "detail": e.to_string() }));
            return;
        }
    }
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let mut limited = (&mut reader).take(MAX_REQUEST as u64 + 1);
        let read = tokio::select! {
            biased;
            () = stopping(&mut stop) => break,
            read = limited.read_until(b'\n', &mut buf) => read,
        };
        match read {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let started = tokio::time::Instant::now();
        let too_long = buf.len() > MAX_REQUEST;
        let answer = if too_long {
            let why = format!("a request may be at most {MAX_REQUEST} bytes; closing");
            Answer {
                op: None,
                reply: json!({ "ok": false, "error": "invalid", "message": why }),
                record: json!({ "op": null, "outcome": "invalid", "error": "invalid", "detail": why }),
            }
        } else {
            let line = buf.clone();
            let s = shared.clone();
            let carried = tokio::task::spawn_blocking(move || {
                let mut handler = s.handler.lock().map_err(|_| ())?;
                Ok::<Answer, ()>(handler.handle(&line, unix_now()))
            })
            .await;
            match carried {
                Ok(Ok(answer)) => answer,
                _ => refused(
                    None,
                    "failed",
                    "the server could not carry the request out, and changed nothing; it refuses every request until it is restarted",
                ),
            }
        };
        shared.log.write(answer.record.clone());
        if answer.op == Some("revoke-pass") {
            tokio::time::sleep_until(started + REVOKE_PASS_FLOOR).await;
        }
        let mut line = answer.reply.to_string();
        line.push('\n');
        if write.write_all(line.as_bytes()).await.is_err() || too_long {
            break;
        }
    }
}

#[cfg(test)]
mod tests;
