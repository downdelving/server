//! The door's use log (RFD 0006, P30; RFD 0011, K3, Z11 and Z12; registry
//! entry `milestone-socket-door`).
//!
//! The registry says every use of the door is appended to a use log. A *use*
//! is any connection to the door, whether or not it makes a request, every
//! tool call on it, and every request that is not one of the protocol's
//! fixed methods (`initialize`, `ping`, `tools/list` and the protocol's
//! `notifications/...`), whether or not it is carried out. `<data>/use.log`
//! holds one JSON object per line, each with `time` (UTC from the machine's
//! clock, for people reading the log; world time never reads it), `run`
//! (which server run wrote it) and `event`:
//!
//! - `start` and `stop`: a server run begins or ends cleanly. `run` is new for
//!   every start, so session numbers, which begin again at 1, can be told
//!   apart across runs. A `start` written after a torn last line (see below)
//!   says `after_torn_line`. A `stop` lists, as `unanswered_calls` and
//!   `open_sessions`, any call still without its outcome and any session
//!   still open; a clean stop normally leaves none, and then neither key is
//!   written.
//! - `open` and `close`: a connection, which is one `session`, opens or
//!   closes. `open` is written, durably, before the world is asked for a
//!   session; a connection whose `open` cannot be written is refused and no
//!   session ever exists for it. An `open` with no `close` in a run that has
//!   no `stop` means the process died, or the log broke (see below).
//! - `call`: a tool call, with `session`, `call` (a number unique within the
//!   run), `tool` and `arguments`, written durably *before* the call is
//!   handed to the world loop. A call whose record cannot be written is
//!   refused and never reaches the world, so no change the world commits is
//!   ever without its line, however the process ends afterwards.
//! - `outcome`: what the call did, with `session`, `call`, `tool`, `outcome`
//!   (`done`, `refused`, `failed` or `invalid`) and, unless it is `done`,
//!   `detail`. A `call` with no `outcome` means one of two things, and the
//!   log alone cannot say which:
//!   - the process died between them (killed, or the machine stopped); the
//!     call may or may not have been carried out, and whether its change
//!     committed is read from the store; or
//!   - the log was found broken by the check made just *after* the `call`
//!     record was written and synced (see below): the record is on disk, but
//!     the call was refused and never reached the world. Nothing more is
//!     written to a log judged broken, not even to say this, so the run also
//!     has no `stop`. The server's standard error names the refused call
//!     ("call N (session S) is refused and was not carried out"), and the
//!     store shows that nothing changed.
//! - `request`: a request that is not one of the fixed methods, written
//!   durably before it is answered, with `session` and either `method` and
//!   `params` (and `notification`, for one without an id), or `line` and
//!   `detail` for a line that is not a valid request. None of these is ever
//!   carried out; each is refused.
//!
//! *Durably* (RFD 0011 K3, Z11) means: the record is written and `fsync`ed
//! (`F_FULLFSYNC` on macOS, which std uses for `sync_data`; `fdatasync` on
//! Linux) before the act it precedes, and the data directory is `fsync`ed
//! when `use.log` is created in it. A write or sync that fails, a full disk
//! (ENOSPC) included, refuses that act and breaks the log. The store's
//! commit is synced the same way before the world replies (RFD 0006 P20;
//! `downdelving_store`), so the order on disk is `call`, then the commit,
//! then `outcome`, and a kill anywhere leaves a prefix of that order (a
//! power cut too, on storage that honours a flush).
//! `crate::door`'s tests kill the process while the `call` record is
//! written and between the three, and fill the disk at each, by the faults
//! in `fault` (compiled only in tests); a real full disk was filled by
//! hand (issue 4). That a synced write outlives a power
//! loss rests on the storage honouring the flush, which no test can show;
//! where it does not, a power loss is a damaged store (P20 b, P25).
//!
//! Once any append fails, the log is *broken*: every later connection,
//! tool call and logged request on every connection is refused, with the
//! reason, until the server is restarted with a writable log. The fixed
//! methods still answer on connections already open; they are not uses.
//!
//! Each append is checked before it is written and again after it is on
//! disk (RFD 0011, Z12; issue 3). The log is treated as broken if:
//!
//! - `<data>/use.log` is no longer the file the server holds open (same
//!   device and inode): it was removed or replaced;
//! - its mode is no longer 0600: made unwritable, or opened to others;
//! - its size is not what this server's own appends make it: it was
//!   truncated, or another process wrote to it;
//! - the data directory is open to group or others (mode `& 0o077`). This
//!   is the data directory's run-time check: one `stat` per record, so it is
//!   made exactly when a use is about to be recorded and costs nothing when
//!   the door is idle.
//!
//! The remaining window. A change is noticed at the next record, not when
//! it is made; so a change made and fully undone between two records (a
//! mode changed and changed back, a file renamed away and back) is never
//! noticed. And the check after a `call` record is the last look before the
//! world commits the call: if the file is removed or replaced in the instant
//! between that check and the commit, the call is carried out with its
//! record only in the file that was removed or moved aside, and the door
//! shuts at the next record. Lines overwritten in place, leaving the size
//! as it was, are not noticed at all. None of this guards against
//! a process of the server's own user that means to hide (Z13); it is
//! evidence against accident.
//!
//! The file must be a regular file; it is opened without following a link,
//! created, or reset, to mode 0600, and only ever appended to. A last line
//! left torn by an earlier run is ended with a newline, so every record
//! starts on its own line. That newline and the run's `start`, which says
//! `after_torn_line`, are one `write` and one sync, so the torn line is
//! named whenever that `write` is whole (the review of #79, M1; server #83).
//! One `write` is not always whole, though. A power cut part way through
//! it, on storage that keeps part of an unsynced write, may keep only part
//! of it; and on Linux so may a kill, since a buffered `write` copies a page
//! at a time and stops between pages once a fatal signal is pending, so a
//! record that crosses a page boundary of the file can be torn (server
//! #125). Either may leave part of any record, which the next start names,
//! or the newline alone, and then the torn line is ended and no `start`
//! names it.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use downdelving_content::nofollow;
use serde_json::{Value, json};

/// The use log's file name in the data directory.
pub const USE_LOG: &str = "use.log";
/// The use log's mode.
pub const LOG_MODE: u32 = 0o600;

/// Where entries go: the file, or something else in tests.
pub trait Sink: Send {
    /// Appends `line` and makes it durable before returning. An error means
    /// the line may or may not be in the log, and the log is broken.
    fn append(&mut self, line: &[u8]) -> io::Result<()>;
}

/// `<data>/use.log`, held open, with what each append checks against.
struct LogFile {
    file: File,
    path: PathBuf,
    data: PathBuf,
    /// The file's size as this server's own appends leave it.
    len: u64,
    /// The file ends in a torn line, to be ended by a newline written in
    /// front of the next record, in the same `write` (see the module's
    /// documentation).
    torn: bool,
}

impl LogFile {
    /// Whether the log is still what this server opened and may be written:
    /// see the module's documentation.
    fn verify(&self) -> io::Result<()> {
        let shown = self.path.display();
        let broken = |why: String| Err(io::Error::other(why));
        let dir = fs::metadata(&self.data)?;
        let mode = dir.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return broken(format!(
                "the data directory {} is now open to group or others (mode {mode:04o})",
                self.data.display()
            ));
        }
        let held = self.file.metadata()?;
        let named = match fs::symlink_metadata(&self.path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return broken(format!("{shown} has been removed"));
            }
            Err(e) => return Err(e),
        };
        if !named.is_file() || (named.dev(), named.ino()) != (held.dev(), held.ino()) {
            return broken(format!(
                "{shown} has been replaced; it is not the file this server opened"
            ));
        }
        let mode = named.permissions().mode() & 0o777;
        if mode != LOG_MODE {
            return broken(format!(
                "{shown} is now mode {mode:04o}, not {LOG_MODE:04o}"
            ));
        }
        if held.len() != self.len {
            return broken(format!(
                "{shown} is {} bytes, not the {} this server wrote: it was truncated or written by another process",
                held.len(),
                self.len
            ));
        }
        Ok(())
    }
}

impl Sink for LogFile {
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        self.verify()?;
        let ended;
        let line = if self.torn {
            ended = [b"\n", line].concat();
            &ended[..]
        } else {
            line
        };
        #[cfg(test)]
        if let Some(fault) = fault::next() {
            return fault.strike(&mut self.file, line);
        }
        self.file.write_all(line)?;
        self.file.sync_data()?;
        self.len += line.len() as u64;
        self.torn = false;
        // The record must be on disk in the file the path names, before the
        // act it precedes.
        self.verify()
    }
}

/// Faults injected into the real file's appends, in tests only (issue 4):
/// a full disk, and a kill in the middle of a record. Compiled only under
/// `cfg(test)`, so no build of the server carries them, and kept per thread
/// so that tests running side by side do not see each other's. A full disk
/// is injected here, not made, because CI has no small filesystem to fill
/// without root; the real one was filled by hand (issue 4).
#[cfg(test)]
pub(crate) mod fault {
    use std::cell::Cell;
    use std::fs::File;
    use std::io::{self, Write};

    /// What becomes of an append.
    #[derive(Clone, Copy, Debug)]
    pub enum Fault {
        /// The disk is full after `bytes` of the record: they are written,
        /// and the write fails with `StorageFull` (ENOSPC).
        Full { bytes: usize },
        /// The record is written whole, and its sync fails with
        /// `StorageFull`, as it can where space is allocated late.
        SyncFails,
        /// The process is killed after `bytes` of the record are written.
        Kill { bytes: usize },
    }

    thread_local! {
        /// Appends still to pass untouched, and the fault for the one after.
        static PLAN: Cell<Option<(usize, Fault)>> = const { Cell::new(None) };
    }

    /// Lets `pass` appends through on this thread, then strikes the next
    /// with `fault`, once.
    pub fn plan(pass: usize, fault: Fault) {
        PLAN.with(|p| p.set(Some((pass, fault))));
    }

    /// Drops this thread's planned fault, if it has not struck.
    pub fn clear() {
        PLAN.with(|p| p.set(None));
    }

    /// The fault for this append, if it is the one planned.
    pub(super) fn next() -> Option<Fault> {
        PLAN.with(|p| match p.get() {
            Some((0, fault)) => {
                p.set(None);
                Some(fault)
            }
            Some((n, fault)) => {
                p.set(Some((n - 1, fault)));
                None
            }
            None => None,
        })
    }

    impl Fault {
        pub(super) fn strike(self, file: &mut File, line: &[u8]) -> io::Result<()> {
            let full = || io::Error::from(io::ErrorKind::StorageFull);
            match self {
                Fault::Full { bytes } => {
                    file.write_all(&line[..bytes.min(line.len())])?;
                    Err(full())
                }
                Fault::SyncFails => {
                    file.write_all(line)?;
                    Err(full())
                }
                Fault::Kill { bytes } => {
                    file.write_all(&line[..bytes.min(line.len())])?;
                    crate::door::tests::kill_now()
                }
            }
        }
    }
}

/// `fsync`s a directory, so that an entry just made in it survives a crash.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

struct Inner {
    sink: Box<dyn Sink>,
    /// Why the log is broken, once it is.
    broken: Option<String>,
    /// Calls recorded with no outcome yet.
    unanswered: BTreeSet<u64>,
    /// Sessions recorded open and not yet closed.
    open: BTreeSet<u64>,
}

pub struct UseLog {
    inner: Mutex<Inner>,
    run: String,
    next_call: AtomicU64,
    next_session: AtomicU64,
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
        // Without following a link, so that a link put here after the look
        // above makes the open fail, and creates nothing where it points.
        let file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .mode(LOG_MODE)
            .custom_flags(nofollow::NOFOLLOW | nofollow::NONBLOCK)
            .open(&path)
            .map_err(|e| format!("cannot open {shown}: {e}"))?;
        // What was opened must be the regular file looked at above.
        let m = file
            .metadata()
            .map_err(|e| format!("cannot inspect {shown}: {e}"))?;
        if !m.is_file() || before.is_some_and(|b| b != (m.dev(), m.ino())) {
            return Err(not_regular());
        }
        file.set_permissions(fs::Permissions::from_mode(LOG_MODE))
            .map_err(|e| format!("cannot set the mode of {shown}: {e}"))?;
        if before.is_none() {
            sync_dir(data).map_err(|e| format!("cannot sync {}: {e}", data.display()))?;
        }
        // A last line left without its newline (a failed append, or a crash
        // mid-write) is ended by the `start` record's own write, so the next
        // record starts a line and the `start` that names it cannot be lost
        // apart from it.
        let len = m.len();
        let mut torn = false;
        if len > 0 {
            let mut last = [0u8];
            file.read_exact_at(&mut last, len - 1)
                .map_err(|e| format!("cannot read {shown}: {e}"))?;
            torn = last[0] != b'\n';
        }
        let sink = LogFile {
            file,
            path: path.clone(),
            data: data.to_path_buf(),
            len,
            torn,
        };
        let log = UseLog::with_sink(Box::new(sink), run);
        let mut start = json!({ "event": "start", "pid": std::process::id() });
        if torn {
            start["after_torn_line"] = json!(true);
        }
        log.write(start)?;
        Ok(log)
    }

    /// A log writing to `sink`, writing nothing yet.
    pub fn with_sink(sink: Box<dyn Sink>, run: &str) -> UseLog {
        UseLog {
            inner: Mutex::new(Inner {
                sink,
                broken: None,
                unanswered: BTreeSet::new(),
                open: BTreeSet::new(),
            }),
            run: run.to_string(),
            next_call: AtomicU64::new(1),
            next_session: AtomicU64::new(1),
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

    /// Appends one entry, with `time` and `run` added, and makes it durable;
    /// `then` updates what is open while the lock is held. Fails at once if
    /// the log is already broken; a failure breaks it.
    fn write_then(&self, mut entry: Value, then: impl FnOnce(&mut Inner)) -> Result<(), String> {
        entry["time"] = json!(utc_timestamp(SystemTime::now()));
        entry["run"] = json!(self.run);
        let mut line = entry.to_string();
        line.push('\n');
        let mut inner = self.lock();
        if let Some(why) = &inner.broken {
            return Err(why.clone());
        }
        if let Err(e) = inner.sink.append(line.as_bytes()) {
            let why = format!("the use log cannot be written ({e})");
            // The record may be on disk already (the check after the sync
            // failed), and nothing more is written to a broken log; so say
            // here what became of what it records. See the module's doc.
            eprintln!(
                "downdelving: {why}; {}; the door refuses every use until the server is restarted with a writable log",
                fate(&entry)
            );
            inner.broken = Some(why.clone());
            return Err(why);
        }
        then(&mut inner);
        Ok(())
    }

    fn write(&self, entry: Value) -> Result<(), String> {
        self.write_then(entry, |_| {})
    }

    /// The run's last record. Lists any call without its outcome and any
    /// session still open.
    pub fn stop(&self) -> Result<(), String> {
        let mut entry = json!({ "event": "stop" });
        {
            let inner = self.lock();
            if !inner.unanswered.is_empty() {
                entry["unanswered_calls"] = json!(inner.unanswered);
            }
            if !inner.open.is_empty() {
                entry["open_sessions"] = json!(inner.open);
            }
        }
        self.write(entry)
    }

    /// Records a new connection, and returns its session number. On `Err`
    /// the connection must be refused.
    pub fn open_session(&self) -> Result<u64, String> {
        let session = self.next_session.fetch_add(1, Ordering::SeqCst);
        self.write_then(json!({ "event": "open", "session": session }), |i| {
            i.open.insert(session);
        })?;
        Ok(session)
    }

    pub fn close_session(&self, session: u64) -> Result<(), String> {
        self.write_then(json!({ "event": "close", "session": session }), |i| {
            i.open.remove(&session);
        })
    }

    /// Records a tool call before it is carried out, and returns its number.
    /// On `Err` the call must not be carried out.
    pub fn call(&self, session: u64, tool: &Value, arguments: &Value) -> Result<u64, String> {
        let call = self.next_call.fetch_add(1, Ordering::SeqCst);
        let entry = json!({
            "event": "call",
            "session": session,
            "call": call,
            "tool": tool,
            "arguments": arguments,
        });
        self.write_then(entry, |i| {
            i.unanswered.insert(call);
        })?;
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
        self.write_then(entry, |i| {
            i.unanswered.remove(&call);
        })
    }

    /// Records a request that is not one of the protocol's fixed methods,
    /// before it is answered. `fields` are added to the record (`method` and
    /// `params`, or `line` and `detail`).
    pub fn request(&self, session: u64, fields: Value) -> Result<(), String> {
        let mut entry = json!({ "event": "request", "session": session });
        if let Value::Object(fields) = fields {
            for (k, v) in fields {
                entry[k] = v;
            }
        }
        self.write(entry)
    }
}

/// What became of what `entry` records, when writing it broke the log. Its
/// line may or may not be in the log.
fn fate(entry: &Value) -> String {
    let event = entry["event"].as_str().unwrap_or("?");
    let (session, call) = (&entry["session"], &entry["call"]);
    match event {
        "call" => format!(
            "call {call} (session {session}) is refused and was not carried out, though its `call` record may be in the log"
        ),
        "open" => format!(
            "session {session} is refused and was never opened, though its `open` record may be in the log"
        ),
        "request" => format!(
            "a request on session {session} is refused, and its `request` record may be in the log"
        ),
        other => format!("this `{other}` record may or may not be in the log"),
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

    /// What standard error says when a record broke the log: for a call,
    /// that it was refused and not carried out, though its record may be in
    /// the log (the case a `call` with no `outcome` cannot tell apart).
    #[test]
    fn a_refused_record_is_named() {
        let call = json!({ "event": "call", "session": 2, "call": 7 });
        assert_eq!(
            fate(&call),
            "call 7 (session 2) is refused and was not carried out, though its `call` record may be in the log"
        );
        let open = json!({ "event": "open", "session": 3 });
        assert!(fate(&open).starts_with("session 3 is refused and was never opened"));
    }

    /// The newline that ends a torn last line is written in the same append
    /// as the `start` that names it, never before it (the review of #79, M1;
    /// server #83, #110, #111). The disk fills before any byte of the
    /// run's first append: `open` fails, and the file is as it was, torn and
    /// still to be named, not ended by a lone newline that no `start`
    /// names. The next start then ends and names it in one record: with the
    /// disk planned to fill at that `open`'s second append, it still
    /// succeeds and adds exactly the newline and one `start`, so it made one
    /// append (the review of #112, m1; server #113). Fails if `open` writes
    /// the newline on its own before the `start`, whether or not that write
    /// goes through the fault hook: outside it, the first `open` leaves a
    /// lone newline; through it, the second `open`'s second append fails.
    #[test]
    fn a_torn_line_is_ended_only_with_the_start_that_names_it() {
        let dir = std::env::temp_dir().join(format!(
            "dd-uselog-torn-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join(USE_LOG);
        let before = b"{\"event\":\"start\"}\n{\"event\":\"ca".to_vec();
        fs::write(&path, &before).unwrap();

        fault::plan(0, fault::Fault::Full { bytes: 0 });
        assert!(UseLog::open(&dir, "full").is_err());
        assert_eq!(fs::read(&path).unwrap(), before, "a lone newline was left");

        fault::plan(1, fault::Fault::Full { bytes: 0 });
        let next = UseLog::open(&dir, "next");
        fault::clear();
        drop(next.expect("the newline and the start were written in one append"));
        let after = fs::read(&path).unwrap();
        let (kept, added) = after.split_at(before.len());
        assert_eq!(kept, before);
        let added = std::str::from_utf8(added).unwrap();
        let line = added
            .strip_prefix('\n')
            .and_then(|l| l.strip_suffix('\n'))
            .unwrap_or_else(|| panic!("not one ended record: {added:?}"));
        assert!(!line.contains('\n'), "{added:?}");
        let start: Value = serde_json::from_str(line).unwrap();
        assert_eq!(start["event"], "start");
        assert_eq!(start["after_torn_line"], true);
        let _ = fs::remove_dir_all(&dir);
    }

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
