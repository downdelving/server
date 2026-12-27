//! The milestone's door: MCP over a Unix-domain socket (RFD 0006, P30).
//!
//! This is a back door, registered in `downdelving/rfd` as
//! `milestone-socket-door` (`registry/back-doors.toml`): it has no
//! authentication, because RFD 0008 has decided none. What stands in for it is
//! the file system: the socket is `<data>/door/world.sock`, mode 0600, in a
//! directory of mode 0700, so only processes of the user who owns them (and
//! the superuser) can reach it. Those values, the methods it answers and its
//! tools are its row in the table of doors, [`crate::doors`]; the functions
//! here are given that row and read nothing else of the kind.
//!
//! Every use (each connection before a session is opened for it, each tool
//! call before it is carried out, and each request that is not one of the
//! protocol's fixed methods before it is answered) is written to the use log
//! ([`crate::uselog`]), and a log that cannot be written shuts the door.
//! There is no TCP and no HTTP. The porter's interface (RFD 0019 M11) is an
//! internal interface, not a door (RFD 0011 Z1); it is bound here too, by
//! [`bind_interface`], so that this module stays the only one that binds a
//! listener (Z5), and served by `crate::interface`. The MCP front door (RFD
//! 0012 W5; admitted by RFD 0022) is bound here by [`bind`] from
//! its row and served by `crate::front`; a run that binds it does not bind
//! this door (`crate::serve`).
//!
//! Each connection is one session, attached to the played character. A
//! connection never touches world state; it sends commands to the world loop
//! through its [`WorldHandle`]. Closing the connection closes the session; the
//! character stays where it is. A reload does not close connections.

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use downdelving_core::{Outcome, SessionId, WorldHandle};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

use crate::doors::{Door, Interface, MILESTONE_SOCKET_DOOR, Transport};
use crate::mcp::{self, CallError, Incoming, Method, ToolCall};
use crate::uselog::UseLog;

/// The longest line a client may send, in bytes. A longer one closes the
/// connection.
pub const MAX_LINE: usize = 1 << 20;

/// The milestone door's socket under the data directory `data`, which
/// `connect` dials.
pub fn socket_path(data: &Path) -> PathBuf {
    MILESTONE_SOCKET_DOOR.socket_path(data)
}

/// Binds `door`'s listener: makes the socket's directory, clears a stale
/// socket left by a server that was killed, and binds the socket with its
/// modes. This is the only place the server binds a listener.
///
/// The directory is made (or reset to) mode 0700 before the socket is bound.
/// Setting a directory's mode fails unless this user owns it, which also
/// refuses a directory planted by someone else. The socket never exists at
/// its path with a mode wider than its own (#87): see [`bind_socket`].
pub fn bind(data: &Path, door: &Door) -> Result<UnixListener, String> {
    match door.transport {
        Transport::UnixSocket => {}
    }
    bind_socket(
        data,
        door.socket_dir,
        &door.socket_path(data),
        door.directory_mode,
        door.socket_mode,
    )
}

/// Binds an internal interface's listener (RFD 0011 Z1; RFD 0019 M11) from
/// its row, as [`bind`] binds a door's: the socket's directory and the
/// socket, with their modes. Called only when the setting turns the
/// interface on.
pub fn bind_interface(data: &Path, iface: &Interface) -> Result<UnixListener, String> {
    bind_socket(
        data,
        iface.socket_dir,
        &iface.socket_path(data),
        iface.directory_mode,
        iface.socket_mode,
    )
}

/// Binds the socket at `path` so that it is never there with a mode wider
/// than `socket_mode` (#87). `bind(2)` makes the socket with the process's
/// umask; the umask is process-wide, cannot be narrowed around one call
/// while other threads may create files, and is reachable only through
/// `unsafe` FFI, which the workspace forbids. So the socket is bound under a
/// working name in the same directory (mode `directory_mode`, owned by this
/// user; the store's lock keeps a second server out of the data directory),
/// given its mode there, and only then renamed to `path`.
///
/// Rename, not `link(2)`: a Unix socket is reached through the inode its
/// path names, and a FUSE file system served by libfuse's high-level API
/// (LazyFS, under the `crash` check) gives a second name its own inode, so
/// a linked name reaches no listener; a rename keeps the inode on native
/// file systems and on FUSE alike. A plain `rename(2)` would replace a file
/// at `path`, which `bind(2)` refuses, so `path` is checked above and the
/// rename itself refuses a taken `path` ([`rename_noreplace`], #89). The
/// working name is no longer than the socket's own, so no path that fits
/// the socket-address limit is refused for its sake.
fn bind_socket(
    data: &Path,
    socket_dir: &str,
    path: &Path,
    directory_mode: u32,
    socket_mode: u32,
) -> Result<UnixListener, String> {
    let dir = data.join(socket_dir);
    match fs::symlink_metadata(&dir) {
        Ok(meta) if !meta.is_dir() => {
            return Err(format!("{} exists and is not a directory", dir.display()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::DirBuilder::new()
            .mode(directory_mode)
            .create(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?,
        Err(e) => return Err(format!("cannot inspect {}: {e}", dir.display())),
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(directory_mode))
        .map_err(|e| format!("cannot set the mode of {}: {e}", dir.display()))?;

    let working = working_path(path)?;
    clear_working(&working)?;

    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {
            if std::os::unix::net::UnixStream::connect(path).is_ok() {
                return Err(format!(
                    "another server is already listening on {}",
                    path.display()
                ));
            }
            // Nobody is listening: a socket left by a server that was killed.
            fs::remove_file(path)
                .map_err(|e| format!("cannot remove stale socket {}: {e}", path.display()))?;
        }
        Ok(_) => {
            return Err(format!(
                "{} exists and is not a socket; not removing it",
                path.display()
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot inspect {}: {e}", path.display())),
    }

    let listener = UnixListener::bind(&working)
        .map_err(|e| format!("cannot bind {}: {e}", working.display()))?;
    let published = fs::set_permissions(&working, fs::Permissions::from_mode(socket_mode))
        .map_err(|e| format!("cannot set the mode of {}: {e}", working.display()))
        .and_then(|()| match rename_noreplace(&working, path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(format!(
                "{} appeared while its socket was bound; not replacing it",
                path.display()
            )),
            Err(e) => Err(format!("cannot bind {}: {e}", path.display())),
        });
    if published.is_err() {
        let _ = fs::remove_file(&working);
    }
    published.map(|()| listener)
}

/// Renames `from` to `to` unless something is already at `to`, which is
/// then left alone and reported as `AlreadyExists` (#89). On Linux this is
/// one `renameat2(RENAME_NOREPLACE)`, on macOS one `renameatx_np(RENAME_EXCL)`
/// (both through rustix, so no `unsafe`): the check and the rename are a
/// single step, as `bind(2)`'s refusal of a taken path was. Where the call
/// or its flag is unsupported (another Unix, or a file system that refuses
/// the flag with `EINVAL` or `ENOTSUP`, as a FUSE file system may; LazyFS,
/// under the `crash` check, refuses every flag with `EINVAL`), it falls back to
/// checking `to` and then renaming; between those two only this user,
/// inside a directory only it can write, could put anything at `to`.
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        use rustix::io::Errno;
        match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
            Ok(()) => return Ok(()),
            Err(e)
                if e == Errno::INVAL
                    || e == Errno::NOSYS
                    || e == Errno::NOTSUP
                    || e == Errno::OPNOTSUPP => {}
            Err(e) => return Err(e.into()),
        }
    }
    rename_checked(from, to)
}

/// The fallback of [`rename_noreplace`]: `to` is checked to be empty, then
/// `from` renamed over it.
fn rename_checked(from: &Path, to: &Path) -> io::Result<()> {
    match fs::symlink_metadata(to) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists", to.display()),
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::rename(from, to),
        Err(e) => Err(e),
    }
}

/// The working name `path`'s socket is bound under before it is renamed
/// to `path`: the socket's name with its first character replaced by a `.`, in
/// the same directory, so it is exactly as long as `path`.
fn working_path(path: &Path) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.len() > 1 && !n.starts_with('.') && n.is_char_boundary(1))
        .ok_or_else(|| format!("{} has no name a socket can be bound under", path.display()))?;
    Ok(path.with_file_name(format!(".{}", &name[1..])))
}

/// Removes a socket left at the working name by a server killed while
/// binding. Anything else there is refused, as at the socket's own path.
fn clear_working(working: &Path) -> Result<(), String> {
    match fs::symlink_metadata(working) {
        Ok(meta) if meta.file_type().is_socket() => fs::remove_file(working)
            .map_err(|e| format!("cannot remove stale socket {}: {e}", working.display())),
        Ok(_) => Err(format!(
            "{} exists and is not a socket; not removing it",
            working.display()
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot inspect {}: {e}", working.display())),
    }
}

/// How long a refused connection is given to send the request it is told
/// was refused.
const REFUSAL_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Resolves once `stop` says the server is stopping (or its sender is gone).
pub async fn stopping(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopping| *stopping).await;
}

/// Serves one connection to `door` as one session until the client closes
/// it or the server stops.
///
/// The connection is a use: its `open` record is written, durably, before
/// the world is asked for a session, and its `close` after the session is
/// closed. If the `open` record cannot be written (or the log is already
/// broken), no session is opened: the connection's first request is
/// answered with an error saying it was refused and nothing was done, and
/// the connection is closed.
///
/// When `stop` turns true, no further line is read; a call already handed to
/// the world is finished and its outcome recorded, and the session is
/// closed and recorded closed, so that a clean stop does not look like a
/// crash in the log.
pub async fn serve_connection(
    door: &'static Door,
    stream: UnixStream,
    world: WorldHandle,
    log: Arc<UseLog>,
    mut stop: watch::Receiver<bool>,
) {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let session = match log.open_session() {
        Ok(session) => session,
        Err(why) => {
            refuse(&mut reader, &mut write, &why, &mut stop).await;
            return;
        }
    };
    let Ok(in_world) = world.open().await else {
        let _ = log.close_session(session);
        return;
    };
    let ids = Ids {
        log: session,
        world: in_world,
    };
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let mut limited = (&mut reader).take(MAX_LINE as u64 + 1);
        // Biased, stop first: once the server is stopping, no further line
        // is taken up, even one already waiting, so no new call starts
        // during the drain.
        let read = tokio::select! {
            biased;
            () = stopping(&mut stop) => break,
            read = limited.read_until(b'\n', &mut buf) => read,
        };
        match read {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let too_long = buf.len() > MAX_LINE;
        let reply = if too_long {
            let msg = format!("a line may be at most {MAX_LINE} bytes; closing");
            let fields = json!({
                "line": String::from_utf8_lossy(&buf),
                "detail": format!("{msg}; the rest of the line was not read"),
            });
            Some(match log.request(ids.log, fields) {
                Ok(()) => mcp::error(Value::Null, mcp::INVALID_REQUEST, &msg),
                Err(why) => refusal(Value::Null, &why),
            })
        } else {
            let line = String::from_utf8_lossy(&buf).into_owned();
            let incoming = match std::str::from_utf8(&buf) {
                Ok(line) => mcp::classify(line),
                Err(_) => Incoming::Invalid {
                    id: Value::Null,
                    code: mcp::PARSE_ERROR,
                    message: "parse error: not UTF-8".to_string(),
                },
            };
            let line = line.trim_end_matches('\n');
            respond(door, incoming, line, ids, &world, &log).await
        };
        if let Some(reply) = reply {
            let mut line = reply.to_string();
            line.push('\n');
            if write.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
        if too_long {
            break;
        }
    }
    world.close(ids.world).await;
    let _ = log.close_session(ids.log);
}

/// A session's number in the use log, and the world's own for it. The log's
/// is given before the world is asked for one, so the two differ.
#[derive(Clone, Copy)]
struct Ids {
    log: u64,
    world: SessionId,
}

/// The error for a use the log could not record: nothing was done.
fn refusal(id: Value, why: &str) -> Value {
    let msg = format!(
        "refused, and nothing was done: {why}, so the door takes nothing until the server is restarted with a writable use log"
    );
    mcp::error(id, mcp::INTERNAL_ERROR, &msg)
}

/// Refuses a connection that could not be logged: answers its first line,
/// if that line expects an answer, with [`refusal`], and returns, which
/// closes it. So a client is told that nothing was done rather than finding
/// the connection gone without a word. Nothing in the line is carried out.
/// It waits for that line at most [`REFUSAL_WAIT`], and not at all once the
/// server is stopping, so a refused connection never holds up a stop.
async fn refuse(
    reader: &mut BufReader<OwnedReadHalf>,
    write: &mut OwnedWriteHalf,
    why: &str,
    stop: &mut watch::Receiver<bool>,
) {
    let mut buf = Vec::new();
    let mut limited = reader.take(MAX_LINE as u64 + 1);
    let read = limited.read_until(b'\n', &mut buf);
    let read = tokio::select! {
        biased;
        () = stopping(stop) => return,
        read = tokio::time::timeout(REFUSAL_WAIT, read) => read,
    };
    let Ok(Ok(n)) = read else {
        return;
    };
    if n == 0 {
        return;
    }
    let incoming = std::str::from_utf8(&buf).map_or(
        Incoming::Invalid {
            id: Value::Null,
            code: mcp::PARSE_ERROR,
            message: String::new(),
        },
        mcp::classify,
    );
    if incoming.expects_reply() || buf.len() > MAX_LINE {
        let mut line = refusal(incoming.reply_id(), why).to_string();
        line.push('\n');
        let _ = write.write_all(line.as_bytes()).await;
    }
}

/// The reply to one line to `door`, if it gets one. `line` is the line as
/// received, for the log.
///
/// Only the methods `door`'s row lists are answered. The protocol's fixed
/// methods (`initialize`, `ping`, `tools/list`, and notifications named
/// `notifications/...`) change nothing and are not logged (RFD 0011, Z5):
/// they are fixed methods, and K3 asks a record only of requests that are
/// not. The door acts on no notification at all; it only reads and drops
/// it, which is what the registry's `notifications/*` means. `tools/call`
/// is logged by [`call_tool`]. Every other request, notification or invalid
/// line is recorded first (K3), and then refused; if it cannot be recorded,
/// it is refused saying so.
async fn respond(
    door: &Door,
    incoming: Incoming,
    line: &str,
    ids: Ids,
    world: &WorldHandle,
    log: &UseLog,
) -> Option<Value> {
    let (id, method, params) = match incoming {
        Incoming::Blank | Incoming::Response => return None,
        Incoming::Notification { method, .. }
            if door.methods.iter().any(|m| m.is_notification(&method)) =>
        {
            return None;
        }
        Incoming::Notification { method, params } => {
            let fields = json!({ "method": method, "params": params, "notification": true });
            // A notification is never answered, logged or not.
            let _ = log.request(ids.log, fields);
            return None;
        }
        Incoming::Invalid { id, code, message } => {
            let fields = json!({ "line": line, "detail": message });
            return Some(match log.request(ids.log, fields) {
                Ok(()) => mcp::error(id, code, &message),
                Err(why) => refusal(id, &why),
            });
        }
        Incoming::Request { id, method, params } => (id, method, params),
    };
    let answered = door.methods.iter().find(|m| m.is_request(&method));
    Some(match answered {
        Some(Method::Initialize) => {
            mcp::result(id, mcp::initialize_result(&params, door.instructions))
        }
        Some(Method::Ping) => mcp::result(id, json!({})),
        Some(Method::ToolsList) => {
            mcp::result(id, json!({ "tools": mcp::tool_definitions(door.tools) }))
        }
        Some(Method::ToolsCall) => call_tool(door, id, &params, ids, world, log).await,
        Some(Method::Notifications) | None => {
            let other = method.as_str();
            let fields = json!({ "method": other, "params": params });
            match log.request(ids.log, fields) {
                Ok(()) => mcp::error(
                    id,
                    mcp::METHOD_NOT_FOUND,
                    &format!("method `{other}` is not supported"),
                ),
                Err(why) => refusal(id, &why),
            }
        }
    })
}

/// Carries out one `tools/call` to one of `door`'s tools.
///
/// The call is recorded in the use log, and the record made durable, before
/// anything is handed to the world loop; if that fails, or the log is
/// already broken, the call is refused and nothing is done. Its outcome is
/// recorded after. If only the outcome cannot be recorded, the call (which is
/// logged) is answered as usual, and the broken log refuses every use after
/// it, on every connection, until the server is restarted.
async fn call_tool(
    door: &Door,
    id: Value,
    params: &Value,
    ids: Ids,
    world: &WorldHandle,
    log: &UseLog,
) -> Value {
    let tool = params.get("name").cloned().unwrap_or(Value::Null);
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);

    let call = match log.call(ids.log, &tool, &arguments) {
        Ok(call) => call,
        Err(why) => return refusal(id, &why),
    };
    #[cfg(test)]
    tests::kill_point(tests::KillPoint::AfterCallRecord);

    let session = ids.world;
    let (outcome, detail, reply) = match mcp::parse_tool_call(door.tools, params) {
        Err(CallError::BadParams(m) | CallError::UnknownTool(m)) => (
            "invalid",
            Some(m.clone()),
            mcp::error(id, mcp::INVALID_PARAMS, &m),
        ),
        Err(CallError::BadArguments(m)) => (
            "invalid",
            Some(m.clone()),
            mcp::result(id, mcp::tool_text(&m, true)),
        ),
        Ok(parsed) => {
            let r = match &parsed {
                ToolCall::Look => world.look(session).await,
                ToolCall::Go { exit } => world.go(session, exit).await,
            };
            #[cfg(test)]
            tests::kill_point(tests::KillPoint::AfterCommit);
            match r {
                Ok(Outcome::Done(text)) => {
                    ("done", None, mcp::result(id, mcp::tool_text(&text, false)))
                }
                Ok(Outcome::Refused(text)) => (
                    "refused",
                    Some(text.clone()),
                    mcp::result(id, mcp::tool_text(&text, true)),
                ),
                Err(f) => {
                    let text = format!("The world could not do that, and nothing changed: {f}");
                    (
                        "failed",
                        Some(f.0),
                        mcp::result(id, mcp::tool_text(&text, true)),
                    )
                }
            }
        }
    };
    // A failure here breaks the log, which refuses every later use; this
    // call is already recorded.
    let _ = log.outcome(ids.log, call, &tool, outcome, detail.as_deref());
    reply
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::doors::MILESTONE_SOCKET_DOOR as D;
    use crate::uselog::Sink;
    use crate::uselog::fault::Fault;
    use downdelving_content::World;
    use downdelving_store::{SqliteStore, Store};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

    /// Where a test may have the process killed in [`call_tool`] (issue 4).
    #[derive(Clone, Copy, PartialEq, Eq)]
    #[repr(u8)]
    pub enum KillPoint {
        /// After the `call` record is durable, before the call reaches the
        /// world: so before any commit.
        AfterCallRecord = 1,
        /// After the world has committed the call and replied, before the
        /// `outcome` record.
        AfterCommit = 2,
        /// Part way through writing the `call` record, before its sync: by
        /// a fault in the use log (`crate::uselog::fault`), not here.
        DuringCallRecord = 3,
    }

    /// The point at which this process kills itself; 0 for none. Set only
    /// by the child half of a kill test.
    static KILL_AT: AtomicU8 = AtomicU8::new(0);

    /// Kills this process with SIGKILL if `point` is the one set.
    pub fn kill_point(point: KillPoint) {
        if KILL_AT.load(Ordering::SeqCst) == point as u8 {
            kill_now();
        }
    }

    /// Kills this process with SIGKILL, as a crash or a power cut stops it:
    /// nothing more is run, flushed or unwound.
    pub fn kill_now() -> ! {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &std::process::id().to_string()])
            .status();
        loop {
            std::thread::park();
        }
    }

    /// A log sink that accepts `ok` appends and fails every one after.
    struct Failing {
        ok: Arc<AtomicUsize>,
        lines: Arc<Mutex<Vec<String>>>,
    }

    impl Sink for Failing {
        fn append(&mut self, line: &[u8]) -> io::Result<()> {
            if self.ok.load(Ordering::SeqCst) == 0 {
                return Err(io::Error::other("disk full"));
            }
            self.ok.fetch_sub(1, Ordering::SeqCst);
            self.lines
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(line).into_owned());
            Ok(())
        }
    }

    struct Fixture {
        world: WorldHandle,
        log: Arc<UseLog>,
        lines: Arc<Mutex<Vec<String>>>,
        dir: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dd-door-{tag}-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    fn start_world(dir: &Path) -> WorldHandle {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/world");
        let (w, _) = World::load(&root).unwrap();
        let store = SqliteStore::open(&dir.join("live.sqlite")).unwrap();
        let (world, _thread, _) = downdelving_core::start(w, Box::new(store)).unwrap();
        world
    }

    fn fixture(tag: &str, ok: usize) -> Fixture {
        let dir = scratch(tag);
        let world = start_world(&dir);
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = Failing {
            ok: Arc::new(AtomicUsize::new(ok)),
            lines: lines.clone(),
        };
        Fixture {
            world,
            log: Arc::new(UseLog::with_sink(Box::new(sink), "test-run")),
            lines,
            dir,
        }
    }

    impl Fixture {
        /// A session as the door makes one: numbered in the log, then opened
        /// in the world.
        async fn session(&self) -> Ids {
            Ids {
                log: 0,
                world: self.world.open().await.unwrap(),
            }
        }
    }

    fn go(exit: &str) -> Value {
        json!({ "name": "go", "arguments": { "exit": exit } })
    }

    async fn place(world: &WorldHandle, session: SessionId) -> String {
        match world.look(session).await {
            Ok(Outcome::Done(text)) => text.lines().next().unwrap().to_string(),
            other => panic!("{other:?}"),
        }
    }

    fn refused(reply: &Value) -> bool {
        reply["error"]["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("refused, and nothing was done"))
    }

    #[tokio::test]
    async fn a_call_that_cannot_be_logged_never_reaches_the_world() {
        let f = fixture("unlogged", 0);
        let a = f.session().await;
        let b = f.session().await;
        let reply = call_tool(&D, json!(1), &go("east"), a, &f.world, &f.log).await;
        assert!(refused(&reply), "{reply}");
        assert_eq!(place(&f.world, a.world).await, "First Room");
        // Every further call, on every session, is refused.
        let reply = call_tool(
            &D,
            json!(2),
            &json!({ "name": "look" }),
            b,
            &f.world,
            &f.log,
        )
        .await;
        assert!(refused(&reply), "{reply}");
        assert!(f.log.broken().is_some());
        assert!(f.lines.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_outcome_record_shuts_the_door() {
        // The call record is written; its outcome record fails.
        let f = fixture("outcome", 1);
        let a = f.session().await;
        let reply = call_tool(&D, json!(1), &go("east"), a, &f.world, &f.log).await;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert_eq!(place(&f.world, a.world).await, "Second Room");
        let lines = f.lines.lock().unwrap().clone();
        assert_eq!(lines.len(), 1);
        let entry: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(entry["event"], "call");
        assert_eq!(entry["arguments"], json!({ "exit": "east" }));

        let b = f.session().await;
        let reply = call_tool(&D, json!(2), &go("west"), b, &f.world, &f.log).await;
        assert!(refused(&reply), "{reply}");
        assert_eq!(place(&f.world, b.world).await, "Second Room");
    }

    /// An `exit` that is not an identifier is logged like any other call,
    /// then refused as `invalid`, and the world never sees it: here `East`,
    /// which the world's case-blind match would otherwise have taken.
    #[tokio::test]
    async fn an_exit_that_is_not_an_identifier_is_logged_and_refused() {
        let f = fixture("notident", usize::MAX);
        let a = f.session().await;
        for (n, exit) in ["East", " east", "north gate"].into_iter().enumerate() {
            let reply = call_tool(&D, json!(n), &go(exit), a, &f.world, &f.log).await;
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            let text = reply["result"]["content"][0]["text"].as_str().unwrap();
            assert!(
                text.starts_with("go's `exit` must be an identifier"),
                "{text}"
            );
        }
        assert_eq!(place(&f.world, a.world).await, "First Room");
        let records: Vec<Value> = f
            .lines
            .lock()
            .unwrap()
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let summary: Vec<_> = records
            .iter()
            .map(|r| {
                (
                    r["event"].as_str().unwrap().to_string(),
                    r["arguments"].clone(),
                    r["outcome"].clone(),
                )
            })
            .collect();
        let call = |exit: &str| ("call".to_string(), json!({ "exit": exit }), Value::Null);
        let invalid = || ("outcome".to_string(), Value::Null, json!("invalid"));
        assert_eq!(
            summary,
            [
                call("East"),
                invalid(),
                call(" east"),
                invalid(),
                call("north gate"),
                invalid()
            ]
        );
        assert!(
            records[1]["detail"]
                .as_str()
                .unwrap()
                .starts_with("go's `exit` must be an identifier")
        );
    }

    /// RFD 0011, shortfall 2: a connection whose `open` record cannot be
    /// written never gets a session, and is told that nothing was done.
    #[tokio::test]
    async fn a_connection_that_cannot_be_logged_never_opens_a_session() {
        let f = fixture("noopen", 0);
        let (client, server) = UnixStream::pair().unwrap();
        let (_tx, stop) = watch::channel(false);
        let served = tokio::spawn(serve_connection(
            &D,
            server,
            f.world.clone(),
            f.log.clone(),
            stop,
        ));
        let (read, mut write) = client.into_split();
        write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"initialize\",\"params\":{}}\n")
            .await
            .unwrap();
        let mut reply = String::new();
        BufReader::new(read).read_line(&mut reply).await.unwrap();
        served.await.unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["id"], 7);
        assert!(refused(&reply), "{reply}");
        // The world has never opened a session: its first is still to come.
        assert_eq!(f.world.open().await.unwrap(), 1);
    }

    /// A request that is not a fixed method, or a line that is not a
    /// request, whose `request` record cannot be written is answered saying
    /// that nothing was done, not with the ordinary error.
    #[tokio::test]
    async fn a_request_that_cannot_be_logged_is_refused_saying_so() {
        let f = fixture("reqfail", 0);
        let ids = f.session().await;
        let unknown = mcp::classify(r#"{"jsonrpc":"2.0","id":3,"method":"resources/list"}"#);
        let reply = respond(&D, unknown, "", ids, &f.world, &f.log)
            .await
            .unwrap();
        assert!(refused(&reply), "{reply}");
        assert_eq!(reply["id"], 3);
        let invalid = mcp::classify(r#"{"jsonrpc":"2.0","id":4}"#);
        let reply = respond(&D, invalid, "", ids, &f.world, &f.log)
            .await
            .unwrap();
        assert!(refused(&reply), "{reply}");
        assert_eq!(reply["id"], 4);
    }

    /// Once the server is stopping, a line already waiting is not taken up:
    /// no call is logged or carried out. Without the bias towards the stop
    /// this fails about half the time per round, so it runs many rounds.
    #[tokio::test]
    async fn a_waiting_line_is_not_served_after_the_stop() {
        for round in 0..32 {
            let f = fixture(&format!("biased{round}"), usize::MAX);
            let (client, server) = UnixStream::pair().unwrap();
            let (_tx, stop) = watch::channel(true);
            let (_read, mut write) = client.into_split();
            write
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"go\",\"arguments\":{\"exit\":\"east\"}}}\n")
                .await
                .unwrap();
            serve_connection(&D, server, f.world.clone(), f.log.clone(), stop).await;
            let lines = f.lines.lock().unwrap().clone();
            assert!(
                !lines.iter().any(|l| l.contains("\"call\"")),
                "round {round}: a call was served after the stop: {lines:?}"
            );
        }
    }

    /// A refused connection that sends nothing does not hold up a stop for
    /// the whole [`REFUSAL_WAIT`].
    #[tokio::test]
    async fn a_refused_connection_does_not_hold_up_a_stop() {
        let f = fixture("refstop", 0);
        let (client, server) = UnixStream::pair().unwrap();
        let (tx, stop) = watch::channel(false);
        let served = tokio::spawn(serve_connection(
            &D,
            server,
            f.world.clone(),
            f.log.clone(),
            stop,
        ));
        tokio::task::yield_now().await;
        tx.send(true).unwrap();
        let ended = tokio::time::timeout(REFUSAL_WAIT / 5, served).await;
        assert!(ended.is_ok(), "the refused connection waited out the stop");
        drop(client);
    }

    const CHILD: &str = "DD_KILL_CHILD";

    /// The child half of the kill tests: a real use log and store in the
    /// directory the parent names, one `go east`, and SIGKILL at the point
    /// the parent names. Does nothing in an ordinary test run.
    #[test]
    fn kill_child() {
        let Ok(spec) = std::env::var(CHILD) else {
            return;
        };
        let (point, dir) = spec.split_once(':').unwrap();
        let point: u8 = point.parse().unwrap();
        KILL_AT.store(point, Ordering::SeqCst);
        let dir = PathBuf::from(dir);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let world = start_world(&dir);
            let log = UseLog::open(&dir, "kill-run").unwrap();
            let ids = Ids {
                log: log.open_session().unwrap(),
                world: world.open().await.unwrap(),
            };
            if point == KillPoint::DuringCallRecord as u8 {
                crate::uselog::fault::plan(0, Fault::Kill { bytes: 20 });
            }
            call_tool(&D, json!(1), &go("east"), ids, &world, &log).await;
        });
        panic!("the kill point was never reached");
    }

    /// Runs [`kill_child`] killed at `point`, then starts again as a server
    /// does (the use log opened, the store opened), and returns the use
    /// log's records, the torn lines among them, and where the stored
    /// character is.
    fn killed_at(tag: &str, point: KillPoint) -> Killed {
        use std::os::unix::process::ExitStatusExt;
        let dir = scratch(tag);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["door::tests::kill_child", "--exact", "--nocapture"])
            .env(CHILD, format!("{}:{}", point as u8, dir.display()))
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(9), "the child was not killed");
        // The restart: the store first, as `serve` opens it, then the log.
        let place = SqliteStore::open(&dir.join("live.sqlite"))
            .unwrap()
            .load()
            .unwrap()
            .positions["characters/walker"]
            .clone();
        UseLog::open(&dir, "restart").unwrap();
        let log = fs::read_to_string(dir.join("use.log")).unwrap();
        let (mut records, mut torn) = (Vec::new(), Vec::new());
        for line in log.lines() {
            match serde_json::from_str::<Value>(line) {
                Ok(r) => records.push(r),
                Err(_) => torn.push(line.to_string()),
            }
        }
        let _ = fs::remove_dir_all(&dir);
        Killed {
            records,
            torn,
            place,
        }
    }

    struct Killed {
        /// Every whole record, the restart's `start` last.
        records: Vec<Value>,
        /// Lines that are not records: a record torn by the kill.
        torn: Vec<String>,
        place: String,
    }

    fn events(records: &[Value]) -> Vec<&str> {
        records
            .iter()
            .map(|r| r["event"].as_str().unwrap())
            .collect()
    }

    /// Killed after the `call` record and before the commit: the call is on
    /// disk with no outcome, and nothing moved. The next start writes a
    /// clean `start` after it.
    #[test]
    fn killed_between_the_call_record_and_the_commit() {
        let k = killed_at("killcall", KillPoint::AfterCallRecord);
        assert_eq!(events(&k.records), ["start", "open", "call", "start"]);
        assert_eq!(k.records[2]["arguments"], json!({ "exit": "east" }));
        assert_eq!(k.records[3].get("after_torn_line"), None);
        assert!(k.torn.is_empty(), "{:?}", k.torn);
        assert_eq!(k.place, "areas/test/places/first");
    }

    /// Killed after the commit and before the `outcome` record: the call is
    /// on disk with no outcome, and the move it asked for is stored.
    #[test]
    fn killed_between_the_commit_and_the_outcome_record() {
        let k = killed_at("killcommit", KillPoint::AfterCommit);
        assert_eq!(events(&k.records), ["start", "open", "call", "start"]);
        assert!(k.torn.is_empty(), "{:?}", k.torn);
        assert_eq!(k.place, "areas/test/places/second");
    }

    /// Killed part way through writing the `call` record: there is no
    /// `call` record, only a torn line, which the next start ends and says
    /// so; and nothing moved.
    #[test]
    fn killed_while_the_call_record_is_written() {
        let k = killed_at("killmid", KillPoint::DuringCallRecord);
        assert_eq!(events(&k.records), ["start", "open", "start"]);
        assert_eq!(k.records[2]["after_torn_line"], true);
        assert_eq!(k.torn.len(), 1, "{:?}", k.torn);
        assert_eq!(k.place, "areas/test/places/first");
    }

    /// The store as SQLite is on a full disk: once `full` is set, every
    /// commit fails with SQLite's own words for it, and changes nothing. That
    /// SQLite does change nothing then is the store's own test
    /// (`a_full_database_commits_nothing`) and the run by hand (issue 4).
    struct FullStore {
        inner: SqliteStore,
        full: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Store for FullStore {
        fn load(&mut self) -> Result<downdelving_store::LiveState, downdelving_store::StoreError> {
            self.inner.load()
        }
        fn commit(
            &mut self,
            change: &downdelving_store::Change,
        ) -> Result<(), downdelving_store::StoreError> {
            if self.full.load(Ordering::SeqCst) {
                return Err(downdelving_store::StoreError(
                    "store: database or disk is full".to_string(),
                ));
            }
            self.inner.commit(change)
        }
    }

    /// What a full disk left, after a restart.
    struct Full {
        /// The replies to the first `go east` and to one more after it.
        first: Value,
        second: Value,
        records: Vec<Value>,
        torn: Vec<String>,
        place: String,
    }

    /// Two `go east` calls on a disk that fills, with the real use log and
    /// store in a scratch directory: `log` strikes the use log's appends
    /// from the first call's on, `store_full` makes every commit from then
    /// fail. Then the server stops (the disk still full) and starts again,
    /// as `serve` does: store, then use log.
    async fn on_a_full_disk(tag: &str, log: Option<(usize, Fault)>, store_full: bool) -> Full {
        let dir = scratch(tag);
        let full = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let store = FullStore {
            inner: SqliteStore::open(&dir.join("live.sqlite")).unwrap(),
            full: full.clone(),
        };
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/world");
        let (w, _) = World::load(&root).unwrap();
        let (world, world_loop, _) = downdelving_core::start(w, Box::new(store)).unwrap();
        let use_log = UseLog::open(&dir, "full-run").unwrap();
        let ids = Ids {
            log: use_log.open_session().unwrap(),
            world: world.open().await.unwrap(),
        };
        full.store(store_full, Ordering::SeqCst);
        if let Some((pass, fault)) = log {
            crate::uselog::fault::plan(pass, fault);
        }
        let first = call_tool(&D, json!(1), &go("east"), ids, &world, &use_log).await;
        let second = call_tool(&D, json!(2), &go("east"), ids, &world, &use_log).await;
        drop(world);
        world_loop.join().unwrap();
        drop(use_log);

        let place = SqliteStore::open(&dir.join("live.sqlite"))
            .unwrap()
            .load()
            .unwrap()
            .positions["characters/walker"]
            .clone();
        UseLog::open(&dir, "restart").unwrap();
        let (mut records, mut torn) = (Vec::new(), Vec::new());
        for line in fs::read_to_string(dir.join("use.log")).unwrap().lines() {
            match serde_json::from_str::<Value>(line) {
                Ok(r) => records.push(r),
                Err(_) => torn.push(line.to_string()),
            }
        }
        let _ = fs::remove_dir_all(&dir);
        Full {
            first,
            second,
            records,
            torn,
            place,
        }
    }

    /// The disk fills part way through the `call` record (ENOSPC): the call
    /// is refused and never reaches the world, and so is every call after
    /// it. The log holds no `call` record, only a torn line, which the next
    /// start ends and names.
    #[tokio::test]
    async fn a_full_disk_at_the_call_record() {
        let f = on_a_full_disk("fullcall", Some((0, Fault::Full { bytes: 20 })), false).await;
        assert!(refused(&f.first), "{}", f.first);
        assert!(refused(&f.second), "{}", f.second);
        assert_eq!(events(&f.records), ["start", "open", "start"]);
        assert_eq!(f.records[2]["after_torn_line"], true);
        assert_eq!(f.torn.len(), 1, "{:?}", f.torn);
        assert_eq!(f.place, "areas/test/places/first");
    }

    /// The `call` record is written whole and its sync fails (ENOSPC): the
    /// call is refused and never reaches the world, though its record is in
    /// the file with no outcome, as the use log's documentation says this
    /// case leaves it; the store shows nothing changed.
    #[tokio::test]
    async fn a_full_disk_at_the_call_records_sync() {
        let f = on_a_full_disk("fullsync", Some((0, Fault::SyncFails)), false).await;
        assert!(refused(&f.first), "{}", f.first);
        assert!(refused(&f.second), "{}", f.second);
        assert_eq!(events(&f.records), ["start", "open", "call", "start"]);
        assert!(f.torn.is_empty(), "{:?}", f.torn);
        assert_eq!(f.place, "areas/test/places/first");
    }

    /// The disk is full when the world commits: each call is recorded,
    /// fails, nothing changes, and its `failed` outcome says why. The door
    /// stays open, since the log can still be written. The store here is a
    /// stub, [`FullStore`], returning its own "database or disk is full"
    /// text; the real SQLITE_FULL path is covered by the store's
    /// `a_full_database_commits_nothing` and by the run by hand (issue 4).
    #[tokio::test]
    async fn a_full_disk_at_the_commit() {
        let f = on_a_full_disk("fullcommit", None, true).await;
        for reply in [&f.first, &f.second] {
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            let text = reply["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("nothing changed"), "{text}");
        }
        assert_eq!(
            events(&f.records),
            [
                "start", "open", "call", "outcome", "call", "outcome", "start"
            ]
        );
        for outcome in [&f.records[3], &f.records[5]] {
            assert_eq!(outcome["outcome"], "failed");
            assert!(
                outcome["detail"]
                    .as_str()
                    .unwrap()
                    .contains("database or disk is full"),
                "{outcome}"
            );
        }
        assert_eq!(f.place, "areas/test/places/first");
    }

    /// The disk fills part way through the `outcome` record: the call was
    /// recorded and carried out, and its change is stored; the log breaks,
    /// so the next call is refused and never reaches the world.
    #[tokio::test]
    async fn a_full_disk_at_the_outcome_record() {
        let f = on_a_full_disk("fulloutcome", Some((1, Fault::Full { bytes: 20 })), false).await;
        assert_eq!(f.first["result"]["isError"], false, "{}", f.first);
        assert!(refused(&f.second), "{}", f.second);
        assert_eq!(events(&f.records), ["start", "open", "call", "start"]);
        assert_eq!(f.records[2]["arguments"], json!({ "exit": "east" }));
        assert_eq!(f.records[3]["after_torn_line"], true);
        assert_eq!(f.torn.len(), 1, "{:?}", f.torn);
        assert_eq!(f.place, "areas/test/places/second");
    }

    /// #87: the socket appears at its path already with its mode, the
    /// working name is gone, a stale working socket is cleared, and a path
    /// that is taken is still refused.
    #[tokio::test]
    async fn bound_socket_never_wider_than_its_mode() {
        let dir = scratch("bindmode");
        let path = D.socket_path(&dir);
        let working = working_path(&path).unwrap();
        assert_eq!(working.as_os_str().len(), path.as_os_str().len());

        fs::create_dir_all(path.parent().unwrap()).unwrap();
        drop(std::os::unix::net::UnixListener::bind(&working).unwrap());
        let listener = bind(&dir, &D).unwrap();
        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_socket());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert!(fs::symlink_metadata(&working).is_err());
        UnixStream::connect(&path).await.unwrap();

        // Live: refused, and the live socket is left alone.
        assert!(bind(&dir, &D).unwrap_err().contains("already listening"));
        assert!(fs::symlink_metadata(&path).is_ok());
        drop(listener);
        fs::remove_file(&path).unwrap();

        // Not a socket, at either name: refused, not removed.
        fs::write(&working, "x").unwrap();
        assert!(bind(&dir, &D).unwrap_err().contains("is not a socket"));
        assert!(fs::symlink_metadata(&path).is_err());
        fs::remove_file(&working).unwrap();
        fs::write(&path, "x").unwrap();
        assert!(bind(&dir, &D).unwrap_err().contains("is not a socket"));
        assert!(fs::symlink_metadata(&working).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// #89: the rename into place refuses a taken name in the same step,
    /// leaving both names as they were, and so does its fallback. That the
    /// flagged call drops to the fallback on `EINVAL` is exercised by the
    /// `crash` check, whose LazyFS refuses rename flags.
    #[test]
    fn the_rename_into_place_never_replaces() {
        let dir = scratch("noreplace");
        fs::create_dir_all(&dir).unwrap();
        let (from, to) = (dir.join("from"), dir.join("to"));
        for rename in [rename_noreplace, rename_checked] {
            fs::write(&from, "new").unwrap();
            fs::write(&to, "old").unwrap();
            let err = rename(&from, &to).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read_to_string(&to).unwrap(), "old");
            assert_eq!(fs::read_to_string(&from).unwrap(), "new");

            fs::remove_file(&to).unwrap();
            rename(&from, &to).unwrap();
            assert_eq!(fs::read_to_string(&to).unwrap(), "new");
            assert!(fs::symlink_metadata(&from).is_err());
            fs::remove_file(&to).unwrap();
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
