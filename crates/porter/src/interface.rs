//! The porter's side of the server's interface (RFD 0019 M11; RFD 0011 Z1).
//!
//! The porter talks to the server only here, over the Unix-domain socket
//! `<data>/porter/porter.sock`, with the four operations M11 names and his
//! approval of RFD 0019 approved by name: `admit`, `passes`, `revoke` and
//! `revoke-pass`. The wire format is the server's, defined in
//! `crates/downdelving/src/interface.rs`: one JSON object a line each way,
//! one reply for each request.
//!
//! *Per call, as server issue #18 asks.* The porter connects for each call,
//! sends one request, reads one reply and closes. A connection closed, or
//! timed out, before a whole reply line has come is a failure, never a
//! success: the server closes a connection unanswered when it is over its
//! cap of four, or the connecting user is not its own, and for `admit` that
//! means no pass is shown (M4). The porter never holds more connections at
//! once than the server's cap ([`MAX_CONNECTIONS`]); a call that would need
//! a fifth waits up to [`WAIT`] for one to close, then fails.
//!
//! What a process of the server's user can still do (M16, M18): hold the
//! server's four connections for as long as it likes, and so keep every
//! call here failing, closed, for as long as it holds them. M16 already
//! concedes that such a process can call `admit` itself.
//!
//! *What a call carries.* `admit` carries a DID and a pass's hash; `passes`
//! and `revoke` a DID; `revoke-pass` a hash. No reply holds a DID or a hash
//! (M3). Nothing here writes a request or a reply anywhere: the porter's log
//! records the operation, the outcome's class and the account identifier
//! (`crate::log::Event::Interface`).

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The server's cap on connections at once
/// (`crates/downdelving/src/interface.rs`, `MAX_CONNECTIONS`).
pub const MAX_CONNECTIONS: usize = 4;

/// How long a call waits for one of the porter's own connections to close.
pub const WAIT: Duration = Duration::from_secs(10);

/// How long a call may take, connecting to reply: 10 seconds, a guess
/// well above `revoke-pass`'s 1-second floor and a ledger write's syncs.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// The longest reply line the porter reads: 64 KiB, well above a listing
/// of passes.
pub const MAX_REPLY: u64 = 64 * 1024;

/// The socket's path under the server's data directory.
pub fn socket_path(data: &Path) -> PathBuf {
    data.join("porter").join("porter.sock")
}

/// How a call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// The server refused: its class (`invalid`, `allowlist`, `not-listed`,
    /// `terms`, `ledger`, `failed`) and its message, which holds no DID or
    /// hash (M3).
    Refused { class: String, message: String },
    /// No reply: the socket could not be reached, or was closed or timed
    /// out before a whole reply came, or the reply was not the format's.
    /// Never a success.
    Unanswered,
}

impl CallError {
    /// The class the porter's log records.
    pub fn class(&self) -> String {
        match self {
            CallError::Refused { class, .. } => class.clone(),
            CallError::Unanswered => "unanswered".into(),
        }
    }
}

/// What `admit` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admitted {
    pub account: String,
    pub expires: u64,
    pub terms: String,
}

/// One of an account's live passes, as `passes` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub tag: String,
    pub issued: u64,
    pub expires: u64,
    pub terms: String,
}

/// The server's interface, as the porter calls it.
pub struct Client {
    socket: PathBuf,
    open: Mutex<usize>,
    freed: Condvar,
}

/// Holds one of the porter's connections while a call runs.
struct Permit<'a>(&'a Client);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if let Ok(mut n) = self.0.open.lock() {
            *n -= 1;
        }
        self.0.freed.notify_one();
    }
}

impl Client {
    /// A client for the interface under the server's data directory.
    pub fn new(data: &Path) -> Client {
        Client {
            socket: socket_path(data),
            open: Mutex::new(0),
            freed: Condvar::new(),
        }
    }

    fn permit(&self) -> Option<Permit<'_>> {
        let deadline = Instant::now() + WAIT;
        let mut n = self.open.lock().ok()?;
        while *n >= MAX_CONNECTIONS {
            let left = deadline.checked_duration_since(Instant::now())?;
            n = self.freed.wait_timeout(n, left).ok()?.0;
        }
        *n += 1;
        Some(Permit(self))
    }

    /// How many connections the porter holds now, for tests.
    pub fn open_now(&self) -> usize {
        self.open.lock().map(|n| *n).unwrap_or(0)
    }

    /// One call: connects, sends `request`, reads one reply line, closes.
    fn call(&self, request: &Value) -> Result<Value, CallError> {
        let _permit = self.permit().ok_or(CallError::Unanswered)?;
        let stream = UnixStream::connect(&self.socket).map_err(|_| CallError::Unanswered)?;
        stream
            .set_read_timeout(Some(CALL_TIMEOUT))
            .and_then(|()| stream.set_write_timeout(Some(CALL_TIMEOUT)))
            .map_err(|_| CallError::Unanswered)?;
        let mut line = request.to_string();
        line.push('\n');
        (&stream)
            .write_all(line.as_bytes())
            .map_err(|_| CallError::Unanswered)?;
        let mut reply = Vec::new();
        BufReader::new((&stream).take(MAX_REPLY + 1))
            .read_until(b'\n', &mut reply)
            .map_err(|_| CallError::Unanswered)?;
        // Closed, or cut, before the line ended: unanswered.
        if reply.last() != Some(&b'\n') {
            return Err(CallError::Unanswered);
        }
        let value: Value = serde_json::from_slice(&reply).map_err(|_| CallError::Unanswered)?;
        match value.get("ok") {
            Some(Value::Bool(true)) => Ok(value),
            Some(Value::Bool(false)) => Err(CallError::Refused {
                class: value["error"].as_str().unwrap_or("failed").to_string(),
                message: value["message"].as_str().unwrap_or("").to_string(),
            }),
            _ => Err(CallError::Unanswered),
        }
    }

    /// `admit` (M11): the DID, the terms version accepted on this sign-in
    /// or `None` to renew under the one last accepted, and the pass's hash.
    pub fn admit(
        &self,
        did: &str,
        accepted: Option<&str>,
        hash: &str,
    ) -> Result<Admitted, CallError> {
        let v =
            self.call(&json!({ "op": "admit", "did": did, "accepted": accepted, "hash": hash }))?;
        match (
            v["account"].as_str(),
            v["expires"].as_u64(),
            v["terms"].as_str(),
        ) {
            (Some(a), Some(e), Some(t)) => Ok(Admitted {
                account: a.to_string(),
                expires: e,
                terms: t.to_string(),
            }),
            _ => Err(CallError::Unanswered),
        }
    }

    /// `passes` (M11): the account's live passes.
    pub fn passes(&self, did: &str) -> Result<Vec<Listed>, CallError> {
        let v = self.call(&json!({ "op": "passes", "did": did }))?;
        let list = v["passes"].as_array().ok_or(CallError::Unanswered)?;
        list.iter()
            .map(|p| {
                match (
                    p["tag"].as_str(),
                    p["issued"].as_u64(),
                    p["expires"].as_u64(),
                    p["terms"].as_str(),
                ) {
                    (Some(tag), Some(issued), Some(expires), Some(terms)) => Ok(Listed {
                        tag: tag.to_string(),
                        issued,
                        expires,
                        terms: terms.to_string(),
                    }),
                    _ => Err(CallError::Unanswered),
                }
            })
            .collect()
    }

    /// `revoke` (M11): the passes named by tag. The porter never sends
    /// `"all"`: `/passes` names the passes it listed.
    pub fn revoke(&self, did: &str, tags: &[String]) -> Result<u64, CallError> {
        let v = self.call(&json!({ "op": "revoke", "did": did, "tags": tags }))?;
        v["revoked"].as_u64().ok_or(CallError::Unanswered)
    }

    /// `revoke-pass` (M11): the pass with this hash, if live. The reply is
    /// the same either way.
    pub fn revoke_pass(&self, hash: &str) -> Result<(), CallError> {
        self.call(&json!({ "op": "revoke-pass", "hash": hash }))
            .map(|_| ())
    }
}
