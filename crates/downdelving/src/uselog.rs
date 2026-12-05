//! The door's use log (RFD 0006, P30; registry entry `milestone-socket-door`).
//!
//! The registry says every use of the door is appended to a use log. A *use*
//! is any connection to the door, whether or not it makes a tool call, and
//! every tool call on it. `<data>/use.log` holds one JSON object per line,
//! each with `time` (UTC from the machine's clock, for people reading the log;
//! world time never reads it), `run` (which server run wrote it) and `event`:
//!
//! - `start` and `stop`: a server run begins or ends cleanly. `run` is new for
//!   every start, so session numbers, which begin again at 1, can be told
//!   apart across runs.
//! - `open` and `close`: a connection, which is one `session`, opens or
//!   closes.
//! - `call`: a tool call, with `session`, `call` (a number unique within the
//!   run), `tool` and `arguments`, written and flushed to disk *before* the
//!   call is handed to the world loop. A call whose record cannot be written is
//!   refused and never reaches the world, so no change the world commits is
//!   ever without its line, however the process ends afterwards.
//! - `outcome`: what the call did, with `session`, `call`, `tool`, `outcome`
//!   (`done`, `refused`, `failed` or `invalid`) and, unless it is `done`,
//!   `detail`. A call killed before its outcome has its `call` line and none
//!   other.
//!
//! Once any append fails, the log is *broken*: every later tool call on every
//! connection is refused, with the reason, until the server is restarted with
//! a writable log. The file must be a regular file; it is created, or reset,
//! to mode 0600, and only ever appended to.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// The use log's file name in the data directory.
pub const USE_LOG: &str = "use.log";

/// Where entries go: the file, or something else in tests.
pub trait Sink: Send {
    /// Appends `line` and makes it durable before returning.
    fn append(&mut self, line: &[u8]) -> io::Result<()>;
}

impl Sink for File {
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        self.write_all(line)?;
        self.sync_data()
    }
}

struct Inner {
    sink: Box<dyn Sink>,
    /// Why the log is broken, once it is.
    broken: Option<String>,
}

pub struct UseLog {
    inner: Mutex<Inner>,
    run: String,
    next_call: AtomicU64,
}

impl UseLog {
    /// Opens `<data>/use.log` for appending and writes the run's `start`
    /// entry. Refuses a `use.log` that is not a regular file (a link, even
    /// one to `/dev/null`, a directory or a device).
    pub fn open(data: &Path, run: &str) -> Result<UseLog, String> {
        let path = data.join(USE_LOG);
        let shown = path.display();
        let not_regular =
            || format!("{shown} exists and is not a regular file; move it aside and start again");
        let before = match fs::symlink_metadata(&path) {
            Ok(m) if !m.file_type().is_file() => return Err(not_regular()),
            Ok(m) => Some((m.dev(), m.ino())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot inspect {shown}: {e}")),
        };
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("cannot open {shown}: {e}"))?;
        // What was opened must be the regular file looked at above.
        let m = file
            .metadata()
            .map_err(|e| format!("cannot inspect {shown}: {e}"))?;
        if !m.is_file() || before.is_some_and(|b| b != (m.dev(), m.ino())) {
            return Err(not_regular());
        }
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot set the mode of {shown}: {e}"))?;
        let log = UseLog::with_sink(Box::new(file), run);
        log.write(json!({ "event": "start", "pid": std::process::id() }))?;
        Ok(log)
    }

    /// A log writing to `sink`, writing nothing yet.
    pub fn with_sink(sink: Box<dyn Sink>, run: &str) -> UseLog {
        UseLog {
            inner: Mutex::new(Inner { sink, broken: None }),
            run: run.to_string(),
            next_call: AtomicU64::new(1),
        }
    }

    /// Why the log is broken, if it is.
    #[cfg(test)]
    pub fn broken(&self) -> Option<String> {
        self.lock().broken.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Appends one entry, with `time` and `run` added, and flushes it. Fails
    /// at once if the log is already broken; a failure breaks it.
    fn write(&self, mut entry: Value) -> Result<(), String> {
        entry["time"] = json!(utc_timestamp(SystemTime::now()));
        entry["run"] = json!(self.run);
        let mut line = entry.to_string();
        line.push('\n');
        let mut inner = self.lock();
        if let Some(why) = &inner.broken {
            return Err(why.clone());
        }
        if let Err(e) = inner.sink.append(line.as_bytes()) {
            let why = format!("an append to the use log failed ({e})");
            eprintln!(
                "downdelving: {why}; every tool call is refused until the server is restarted with a writable log"
            );
            inner.broken = Some(why.clone());
            return Err(why);
        }
        Ok(())
    }

    pub fn stop(&self) -> Result<(), String> {
        self.write(json!({ "event": "stop" }))
    }

    pub fn open_session(&self, session: u64) -> Result<(), String> {
        self.write(json!({ "event": "open", "session": session }))
    }

    pub fn close_session(&self, session: u64) -> Result<(), String> {
        self.write(json!({ "event": "close", "session": session }))
    }

    /// Records a tool call before it is carried out, and returns its number.
    /// On `Err` the call must not be carried out.
    pub fn call(&self, session: u64, tool: &Value, arguments: &Value) -> Result<u64, String> {
        let call = self.next_call.fetch_add(1, Ordering::SeqCst);
        self.write(json!({
            "event": "call",
            "session": session,
            "call": call,
            "tool": tool,
            "arguments": arguments,
        }))?;
        Ok(call)
    }

    /// Records what a call did.
    pub fn outcome(
        &self,
        session: u64,
        call: u64,
        tool: &Value,
        outcome: &str,
        detail: Option<&str>,
    ) -> Result<(), String> {
        let mut entry = json!({
            "event": "outcome",
            "session": session,
            "call": call,
            "tool": tool,
            "outcome": outcome,
        });
        if let Some(detail) = detail {
            entry["detail"] = json!(detail);
        }
        self.write(entry)
    }
}

/// `t` as an RFC 3339 UTC timestamp with milliseconds.
pub fn utc_timestamp(t: SystemTime) -> String {
    let since = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs();
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        since.subsec_millis()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn timestamps() {
        let at = |s: u64, ms: u64| {
            utc_timestamp(UNIX_EPOCH + Duration::from_secs(s) + Duration::from_millis(ms))
        };
        assert_eq!(at(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(1_700_000_000, 5), "2023-11-14T22:13:20.005Z");
        assert_eq!(at(951_782_400, 0), "2000-02-29T00:00:00.000Z");
        assert_eq!(at(1_796_169_599, 999), "2026-12-01T23:59:59.999Z");
    }
}
