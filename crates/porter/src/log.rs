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
//!
//! *Bounded* (review of server #31; issue #18 made the same point of the
//! interface's log). Any web page he visits can make the porter refuse a
//! request (a cross-site `POST`, `GET /` while the snapshot is down), so
//! refusals are written at most [`RATE_LINES`] a minute for each class;
//! the rest are counted, and one `suppressed` line a class gives the count
//! when the next line is written in a later minute. And the file is never
//! let grow past [`MAX_LOG`]: when a line takes it past that, it is
//! rewritten to half that size. It drops first the oldest refusals
//! (`request-refused`, `sign-in-refused`, the `/callback` refusals a page's
//! `<img>` can cause among them) and `suppressed` lines, the ones a web
//! page can cause; then, if that is not enough, the oldest of the rest;
//! and sign-ins begun or completed, which no web page can cause, only if
//! nothing else is left (re-review of server #31). A `log-truncated` line
//! says how many bytes went.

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

/// The most bytes the log holds: 8 MiB, a guess, months of real use.
pub const MAX_LOG: u64 = 8 * 1024 * 1024;

/// The most refusal lines of one class written a minute.
pub const RATE_LINES: u32 = 10;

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
    /// The class a refusal is rated by, or `None` for a line always written.
    fn rated(&self) -> Option<&'static str> {
        match self {
            Event::Request { class } | Event::Refused { class, .. } => Some(class),
            _ => None,
        }
    }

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
    /// The file's size, as written.
    size: u64,
    /// The minute the counts are for.
    minute: u64,
    /// Refusal lines this minute, by class: written, and suppressed.
    counts: std::collections::BTreeMap<&'static str, (u32, u64)>,
}

/// Which lines a truncation drops first: 0 for refusals and `suppressed`
/// lines, which any web page can cause (a cross-site `POST`, an `<img>` of
/// `/callback?state=x` or of `/` while the snapshot is down); 2 for a
/// sign-in begun or completed, which need the porter's own page and a
/// provider, so no page can flood them; 1 for the rest.
fn rank(line: &str) -> u8 {
    let event = serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|v| v.get("event")?.as_str().map(str::to_string));
    match event.as_deref() {
        Some("request-refused" | "sign-in-refused" | "suppressed") => 0,
        Some("sign-in-begun" | "sign-in-completed") => 2,
        _ => 1,
    }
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
            inner: Mutex::new(Inner {
                file,
                pruned: 0,
                size: 0,
                minute: 0,
                counts: Default::default(),
            }),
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
        self.rewrite(&mut inner, now)
    }

    /// Rewrites the log without its lines older than [`KEEP`], and, if
    /// what is left is over [`MAX_LOG`], down to half that (see the
    /// module's documentation).
    fn rewrite(&self, inner: &mut Inner, now: u64) -> Result<(), String> {
        let mut kept: Vec<String> = {
            let f = nofollow::open_read(&self.path, false).map_err(|e| e.to_string())?;
            BufReader::new(f)
                .lines()
                .map_while(Result::ok)
                .filter(|l| line_time(l).is_none_or(|t| t + KEEP >= now))
                .collect()
        };
        let bytes = |v: &[String]| v.iter().map(|l| l.len() as u64 + 1).sum::<u64>();
        if bytes(&kept) > MAX_LOG {
            let target = MAX_LOG / 2;
            let mut total = bytes(&kept);
            // By rank, and within a rank the oldest first: what a web page
            // can cause, then the rest, and sign-ins only if nothing else
            // is left to drop.
            let mut keep = vec![true; kept.len()];
            for want in 0..=2 {
                for (i, l) in kept.iter().enumerate() {
                    if total <= target {
                        break;
                    }
                    if keep[i] && rank(l) == want {
                        keep[i] = false;
                        total -= l.len() as u64 + 1;
                    }
                }
            }
            let mut flags = keep.into_iter();
            kept.retain(|_| flags.next().unwrap_or(true));
        }
        let before = bytes(&kept);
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
        inner.size = before;
        Ok(())
    }

    /// Appends `event` at `now`, seconds since the Unix epoch, unless it is
    /// a refusal over [`RATE_LINES`] this minute (see the module's
    /// documentation).
    pub fn write(&self, now: u64, event: Event) {
        let Ok(mut inner) = self.inner.lock() else {
            eprintln!("downdelving-porter: the log could not be written: its lock is poisoned");
            return;
        };
        let mut lines: Vec<Value> = Vec::new();
        let minute = now / 60;
        if minute != inner.minute {
            for (class, (_, suppressed)) in std::mem::take(&mut inner.counts) {
                if suppressed > 0 {
                    lines.push(json!({
                        "event": "suppressed",
                        "class": class,
                        "count": suppressed,
                        "minute": inner.minute * 60,
                        "t": now,
                    }));
                }
            }
            inner.minute = minute;
        }
        let write = match event.rated() {
            None => true,
            Some(class) => {
                let c = inner.counts.entry(class).or_default();
                if c.0 < RATE_LINES {
                    c.0 += 1;
                    true
                } else {
                    c.1 += 1;
                    false
                }
            }
        };
        if write {
            let mut record = event.record();
            record["t"] = json!(now);
            lines.push(record);
        }
        if lines.is_empty() {
            return;
        }
        if now >= inner.pruned + PRUNE_EVERY
            && let Err(e) = self.rewrite(&mut inner, now)
        {
            eprintln!("downdelving-porter: the log could not be pruned: {e}");
        }
        let mut text = String::new();
        for l in &lines {
            text.push_str(&l.to_string());
            text.push('\n');
        }
        if let Err(e) = inner.file.write_all(text.as_bytes()) {
            eprintln!("downdelving-porter: the log could not be written: {e}");
            return;
        }
        inner.size += text.len() as u64;
        if inner.size > MAX_LOG {
            let before = inner.size;
            match self.rewrite(&mut inner, now) {
                Ok(()) => {
                    let line = format!(
                        "{}\n",
                        json!({ "event": "log-truncated", "bytes": before - inner.size, "t": now })
                    );
                    if inner.file.write_all(line.as_bytes()).is_ok() {
                        inner.size += line.len() as u64;
                    }
                }
                Err(e) => eprintln!("downdelving-porter: the log could not be truncated: {e}"),
            }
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
        let d = std::env::temp_dir().join(format!(
            "dd-porter-log-{tag}-{}",
            downdelving_scratch::process_tag()
        ));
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
    fn refusals_are_rated_by_class_and_the_rest_counted() {
        let d = dir("rate");
        let log = Log::open(&d.0, NOW).unwrap();
        let m = NOW - NOW % 60;
        for _ in 0..100 {
            log.write(m, Event::Request { class: "origin" });
        }
        log.write(m, Event::Request { class: "host" });
        log.write(m, Event::Started { port: 1 });
        log.write(m + 60, Event::Started { port: 2 });
        let text = fs::read_to_string(log.path()).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let n = |e: &str, c: &str| {
            lines
                .iter()
                .filter(|v| v["event"] == e && (c.is_empty() || v["class"] == c))
                .count()
        };
        assert_eq!(n("request-refused", "origin"), RATE_LINES as usize);
        assert_eq!(n("request-refused", "host"), 1);
        assert_eq!(n("started", ""), 2, "never rated");
        let s = lines.iter().find(|v| v["event"] == "suppressed").unwrap();
        assert_eq!(s["class"], "origin");
        assert_eq!(s["count"], 100 - RATE_LINES as u64);
    }

    #[test]
    fn the_log_never_grows_past_its_cap_and_keeps_sign_ins() {
        let d = dir("cap");
        let log = Log::open(&d.0, NOW).unwrap();
        log.write(
            NOW,
            Event::Completed {
                account: "acct-kept".into(),
            },
        );
        // A flood, a minute at a time, of the refusals a web page can cause
        // (a cross-site POST, an `<img>` of `/callback?state=x`), and lines
        // of other kinds besides, each minute with one long line written
        // straight to the file so the cap is reached quickly: half of them
        // refusals, half not, more than the cap's half either way. The
        // sign-in, the oldest line of all, must outlive them.
        let mut t = NOW;
        for n in 0..3000 {
            t += 60;
            log.write(t, Event::Request { class: "origin" });
            log.write(
                t,
                Event::Refused {
                    class: "state",
                    allowlist: None,
                },
            );
            let pad = "x".repeat(4000);
            let line = if n % 2 == 0 {
                json!({ "event": "sign-in-refused", "class": "state", "allowlist": pad, "t": t })
            } else {
                json!({ "event": "interface", "op": "passes", "outcome": pad, "t": t })
            };
            let line = format!("{line}\n");
            let mut i = log.inner.lock().unwrap();
            i.file.write_all(line.as_bytes()).unwrap();
            i.size += line.len() as u64;
        }
        log.write(t, Event::Started { port: 9 });
        let size = fs::metadata(log.path()).unwrap().len();
        assert!(size <= MAX_LOG, "{size}");
        let text = fs::read_to_string(log.path()).unwrap();
        assert!(text.contains("acct-kept"), "a sign-in outlives the flood");
        assert!(text.contains("log-truncated"));
        assert!(
            text.contains("\"event\":\"interface\""),
            "the rest goes only after every refusal has"
        );
        // What the last truncation kept is what comes before its line.
        let lines: Vec<&str> = text.lines().collect();
        let cut = lines
            .iter()
            .rposition(|l| l.contains("log-truncated"))
            .unwrap();
        let refusals = lines[..cut]
            .iter()
            .filter(|l| {
                l.contains("\"event\":\"sign-in-refused\"")
                    || l.contains("\"event\":\"request-refused\"")
            })
            .count();
        assert_eq!(refusals, 0, "every refusal went before anything else");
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
