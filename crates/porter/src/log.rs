//! The porter's log: `<porter data>/porter.log` (RFD 0019 M7; RFD 0012 W21).
//!
//! The only file the porter writes. Mode 0600, opened without following a
//! link, in a directory of mode 0700. One JSON object a line, for the
//! operator. It records each sign-in begun, completed or refused, with a
//! refusal's class (`not-listed` among them, with nothing else); the
//! allowlist commit read; and each interface call's operation, outcome and
//! account identifier (M7).
//!
//! *What it never holds* (M7): a token, code, key, cookie, pass, hash, DID,
//! handle or address. That is kept by construction: [`Log::write`] takes an
//! [`Event`], whose fields are fixed names, refusal classes from a closed
//! list, a commit id, an interface outcome class or an account identifier,
//! and nothing a visitor or a provider typed or sent. A test drives a whole
//! enrolment and every refusal and searches the file for each secret.
//!
//! *Kept 30 days* (M7). At start, and then at most once a day as it writes,
//! the porter rewrites the log without its lines older than [`KEEP`], into a
//! new file renamed over the old. A line that cannot be written is said on
//! standard error, and the sign-in goes on: the log is the operator's
//! record, not a safeguard.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use downdelving_content::nofollow;
use serde_json::{Value, json};

/// The log's name in the porter's data directory.
pub const LOG: &str = "porter.log";

/// How long a line is kept: 30 days (M7).
pub const KEEP: u64 = 30 * 24 * 60 * 60;

/// How often the log is pruned while the porter runs: a day.
const PRUNE_EVERY: u64 = 24 * 60 * 60;

/// One line's matter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The porter started, listening on loopback at this port.
    Started { port: u16 },
    /// A sign-in was begun: the DID was a listed `did:plc`, and the visitor
    /// was sent to the authorization server.
    Begun { allowlist: String },
    /// A sign-in, or its beginning, was refused, by class (see
    /// `crate::porter::Refusal`).
    Refused {
        class: &'static str,
        allowlist: Option<String>,
    },
    /// The provider session was ended, or not (M8 step 6): `revoked`,
    /// `not-advertised`, or a failure's class.
    Revocation { class: &'static str },
    /// A sign-in completed: a pass was shown.
    Completed { account: String },
    /// One call on the server's interface (M11): its operation, outcome
    /// (`done` or the reply's error class, or `unanswered`) and account.
    Interface {
        op: &'static str,
        outcome: String,
        account: Option<String>,
    },
    /// A request was refused before any page was served: its class
    /// (`host`, `origin`, `form-token`, `rate`, `busy`, `malformed`).
    Request { class: &'static str },
}

impl Event {
    fn record(&self) -> Value {
        match self {
            Event::Started { port } => json!({ "event": "started", "port": port }),
            Event::Begun { allowlist } => {
                json!({ "event": "sign-in-begun", "allowlist": allowlist })
            }
            Event::Refused { class, allowlist } => {
                json!({ "event": "sign-in-refused", "class": class, "allowlist": allowlist })
            }
            Event::Revocation { class } => json!({ "event": "revocation", "class": class }),
            Event::Completed { account } => {
                json!({ "event": "sign-in-completed", "account": account })
            }
            Event::Interface {
                op,
                outcome,
                account,
            } => json!({ "event": "interface", "op": op, "outcome": outcome, "account": account }),
            Event::Request { class } => json!({ "event": "request-refused", "class": class }),
        }
    }
}

struct Inner {
    file: File,
    pruned: u64,
}

/// The open log.
pub struct Log {
    path: PathBuf,
    inner: Mutex<Inner>,
}

fn open(path: &Path) -> Result<File, String> {
    let shown = path.display();
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(nofollow::NOFOLLOW | nofollow::NONBLOCK)
        .open(path)
        .map_err(|e| format!("cannot open {shown} (a link there is refused): {e}"))?;
    let m = file
        .metadata()
        .map_err(|e| format!("cannot inspect {shown}: {e}"))?;
    if !m.is_file() {
        return Err(format!("{shown} is not a regular file"));
    }
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("cannot set the mode of {shown}: {e}"))?;
    Ok(file)
}

/// The Unix time a line records, if it is one of ours.
fn line_time(line: &str) -> Option<u64> {
    serde_json::from_str::<Value>(line).ok()?.get("t")?.as_u64()
}

impl Log {
    /// Opens the log in `dir`, making `dir` owner-only if it is missing,
    /// and prunes it at `now`.
    pub fn open(dir: &Path, now: u64) -> Result<Log, String> {
        match fs::symlink_metadata(dir) {
            Ok(m) if m.file_type().is_dir() => {}
            Ok(_) => {
                return Err(format!(
                    "the porter's data directory {} is not a directory (a link is refused)",
                    dir.display()
                ));
            }
            Err(_) => fs::DirBuilder::new()
                .mode(0o700)
                .create(dir)
                .map_err(|e| format!("cannot make {}: {e}", dir.display()))?,
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot set the mode of {}: {e}", dir.display()))?;
        let path = dir.join(LOG);
        let file = open(&path)?;
        let log = Log {
            path,
            inner: Mutex::new(Inner { file, pruned: 0 }),
        };
        log.prune(now)?;
        Ok(log)
    }

    /// Drops lines older than [`KEEP`] at `now` (see the module's
    /// documentation).
    pub fn prune(&self, now: u64) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "the log's lock is poisoned")?;
        let kept: Vec<String> = {
            let f = nofollow::open_read(&self.path, false).map_err(|e| e.to_string())?;
            BufReader::new(f)
                .lines()
                .map_while(Result::ok)
                .filter(|l| line_time(l).is_none_or(|t| t + KEEP >= now))
                .collect()
        };
        let tmp = self.path.with_extension("log.new");
        let _ = fs::remove_file(&tmp);
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(nofollow::NOFOLLOW)
            .open(&tmp)
            .map_err(|e| format!("cannot prune the log: {e}"))?;
        for l in &kept {
            writeln!(out, "{l}").map_err(|e| format!("cannot prune the log: {e}"))?;
        }
        out.sync_all()
            .map_err(|e| format!("cannot prune the log: {e}"))?;
        fs::rename(&tmp, &self.path).map_err(|e| format!("cannot prune the log: {e}"))?;
        inner.file = open(&self.path)?;
        inner.pruned = now;
        Ok(())
    }

    /// Appends `event` at `now`, seconds since the Unix epoch.
    pub fn write(&self, now: u64, event: Event) {
        let due = self
            .inner
            .lock()
            .map(|i| now >= i.pruned + PRUNE_EVERY)
            .unwrap_or(false);
        if due && let Err(e) = self.prune(now) {
            eprintln!("downdelving-porter: the log could not be pruned: {e}");
        }
        let mut record = event.record();
        record["t"] = json!(now);
        let mut line = record.to_string();
        line.push('\n');
        let written = match self.inner.lock() {
            Ok(mut i) => i.file.write_all(line.as_bytes()).map_err(|e| e.to_string()),
            Err(_) => Err("the log's lock is poisoned".to_string()),
        };
        if let Err(e) = written {
            eprintln!("downdelving-porter: the log could not be written: {e}");
        }
    }

    /// The log's path, for tests.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn dir(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("dd-porter-log-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        Dir(d)
    }
    const NOW: u64 = 1_765_000_000;

    #[test]
    fn owner_only_and_one_json_object_a_line() {
        let d = dir("modes");
        let log = Log::open(&d.0, NOW).unwrap();
        log.write(
            NOW,
            Event::Refused {
                class: "not-listed",
                allowlist: Some("abc".into()),
            },
        );
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&d.0), 0o700);
        assert_eq!(mode(log.path()), 0o600);
        let text = fs::read_to_string(log.path()).unwrap();
        let v: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(v["event"], "sign-in-refused");
        assert_eq!(v["class"], "not-listed");
        assert_eq!(v["t"], NOW);
    }

    #[test]
    fn lines_older_than_30_days_are_dropped() {
        let d = dir("prune");
        let log = Log::open(&d.0, NOW).unwrap();
        log.write(NOW - KEEP - 1, Event::Started { port: 1 });
        log.write(NOW - KEEP, Event::Started { port: 2 });
        log.write(NOW, Event::Started { port: 3 });
        drop(log);
        let log = Log::open(&d.0, NOW).unwrap();
        let text = fs::read_to_string(log.path()).unwrap();
        assert!(!text.contains("\"port\":1"), "{text}");
        assert!(text.contains("\"port\":2") && text.contains("\"port\":3"));
        // And while it runs, a day on.
        log.write(NOW + KEEP + PRUNE_EVERY, Event::Started { port: 4 });
        let text = fs::read_to_string(log.path()).unwrap();
        assert!(!text.contains("\"port\":3"), "{text}");
        assert!(text.contains("\"port\":4"));
    }

    #[test]
    fn a_link_in_place_of_the_log_or_its_directory_is_refused() {
        let d = dir("link");
        fs::create_dir_all(&d.0).unwrap();
        let target = d.0.join("elsewhere");
        fs::write(&target, "x").unwrap();
        let data = d.0.join("data");
        fs::create_dir(&data).unwrap();
        symlink(&target, data.join(LOG)).unwrap();
        assert!(Log::open(&data, NOW).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "x");
        symlink(&data, d.0.join("linked")).unwrap();
        assert!(Log::open(&d.0.join("linked"), NOW).is_err());
    }
}
