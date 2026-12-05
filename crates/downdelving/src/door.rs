//! The milestone's door: MCP over a Unix-domain socket (RFD 0006, P30).
//!
//! This is a back door, registered in `downdelving/rfd` as
//! `milestone-socket-door` (`registry/back-doors.toml`): it has no
//! authentication, because RFD 0008 has decided none. What stands in for it is
//! the file system: the socket is `<data>/door/world.sock`, mode 0600, in a
//! directory of mode 0700, so only processes of the user who owns them (and
//! the superuser) can reach it. Every use (each connection, and each tool
//! call before it is carried out) is written to the use log
//! ([`crate::uselog`]), and a log that cannot be written shuts the door. It is the server's only listener: there is no TCP and
//! no HTTP.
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
use tokio::net::{UnixListener, UnixStream};

use crate::mcp::{self, CallError, Incoming, ToolCall};
use crate::uselog::UseLog;

/// The socket's directory, under the data directory.
pub const SOCKET_DIR: &str = "door";
/// The socket's file name in [`SOCKET_DIR`].
pub const SOCKET_NAME: &str = "world.sock";
/// Mode of [`SOCKET_DIR`]: only its owner may enter it.
pub const DIR_MODE: u32 = 0o700;
/// Mode of the socket: only its owner may read or write it.
pub const SOCKET_MODE: u32 = 0o600;
/// The longest line a client may send, in bytes. A longer one closes the
/// connection.
pub const MAX_LINE: usize = 1 << 20;

pub fn socket_path(data: &Path) -> PathBuf {
    data.join(SOCKET_DIR).join(SOCKET_NAME)
}

/// Makes the socket's directory, clears a stale socket left by a server that
/// was killed, and binds the socket with its modes.
///
/// The directory is made (or reset to) mode 0700 before the socket is bound,
/// so the moment between binding and setting the socket's own mode is covered
/// by the directory. Setting a directory's mode fails unless this user owns
/// it, which also refuses a directory planted by someone else.
pub fn bind(data: &Path) -> Result<UnixListener, String> {
    let dir = data.join(SOCKET_DIR);
    match fs::symlink_metadata(&dir) {
        Ok(meta) if !meta.is_dir() => {
            return Err(format!("{} exists and is not a directory", dir.display()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::DirBuilder::new()
            .mode(DIR_MODE)
            .create(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?,
        Err(e) => return Err(format!("cannot inspect {}: {e}", dir.display())),
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(DIR_MODE))
        .map_err(|e| format!("cannot set the mode of {}: {e}", dir.display()))?;

    let path = dir.join(SOCKET_NAME);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_socket() => {
            if std::os::unix::net::UnixStream::connect(&path).is_ok() {
                return Err(format!(
                    "another server is already listening on {}",
                    path.display()
                ));
            }
            // Nobody is listening: a socket left by a server that was killed.
            fs::remove_file(&path)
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

    let listener =
        UnixListener::bind(&path).map_err(|e| format!("cannot bind {}: {e}", path.display()))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(SOCKET_MODE))
        .map_err(|e| format!("cannot set the mode of {}: {e}", path.display()))?;
    Ok(listener)
}

/// Serves one connection as one session until the client closes it.
///
/// The connection is a use: its opening and closing are logged. If the
/// opening cannot be logged, the connection is closed at once.
pub async fn serve_connection(stream: UnixStream, world: WorldHandle, log: Arc<UseLog>) {
    let Ok(session) = world.open().await else {
        return;
    };
    if log.open_session(session).is_err() {
        world.close(session).await;
        return;
    }
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match (&mut reader)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut buf)
            .await
        {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let too_long = buf.len() > MAX_LINE;
        let reply = if too_long {
            let msg = format!("a line may be at most {MAX_LINE} bytes; closing");
            Some(mcp::error(Value::Null, mcp::INVALID_REQUEST, &msg))
        } else {
            let incoming = match std::str::from_utf8(&buf) {
                Ok(line) => mcp::classify(line),
                Err(_) => Incoming::Invalid {
                    id: Value::Null,
                    code: mcp::PARSE_ERROR,
                    message: "parse error: not UTF-8".to_string(),
                },
            };
            respond(incoming, session, &world, &log).await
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
    world.close(session).await;
    let _ = log.close_session(session);
}

/// The reply to one line, if it gets one.
async fn respond(
    incoming: Incoming,
    session: SessionId,
    world: &WorldHandle,
    log: &UseLog,
) -> Option<Value> {
    let (id, method, params) = match incoming {
        Incoming::Blank | Incoming::Notification | Incoming::Response => return None,
        Incoming::Invalid { id, code, message } => return Some(mcp::error(id, code, &message)),
        Incoming::Request { id, method, params } => (id, method, params),
    };
    Some(match method.as_str() {
        "initialize" => mcp::result(id, mcp::initialize_result(&params)),
        "ping" => mcp::result(id, json!({})),
        "tools/list" => mcp::result(id, json!({ "tools": mcp::tool_definitions() })),
        "tools/call" => call_tool(id, &params, session, world, log).await,
        other => mcp::error(
            id,
            mcp::METHOD_NOT_FOUND,
            &format!("method `{other}` is not supported"),
        ),
    })
}

/// Carries out one `tools/call`.
///
/// The call is recorded in the use log, and the record flushed to disk,
/// before anything is handed to the world loop; if that fails, or the log is
/// already broken, the call is refused and nothing is done. Its outcome is
/// recorded after. If only the outcome cannot be recorded, the call (which is
/// logged) is answered as usual, and the broken log refuses every call after
/// it, on every connection, until the server is restarted.
async fn call_tool(
    id: Value,
    params: &Value,
    session: SessionId,
    world: &WorldHandle,
    log: &UseLog,
) -> Value {
    let tool = params.get("name").cloned().unwrap_or(Value::Null);
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);

    let call = match log.call(session, &tool, &arguments) {
        Ok(call) => call,
        Err(why) => {
            let msg = format!(
                "refused, and nothing was done: {why}, so the door takes no tool calls until the server is restarted with a writable use log"
            );
            return mcp::error(id, mcp::INTERNAL_ERROR, &msg);
        }
    };

    let (outcome, detail, reply) = match mcp::parse_tool_call(params) {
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
    // A failure here breaks the log, which refuses every later call; this
    // call is already recorded.
    let _ = log.outcome(session, call, &tool, outcome, detail.as_deref());
    reply
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uselog::Sink;
    use downdelving_content::World;
    use downdelving_store::SqliteStore;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        log: UseLog,
        lines: Arc<Mutex<Vec<String>>>,
        dir: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn fixture(tag: &str, ok: usize) -> Fixture {
        let dir = std::env::temp_dir().join(format!("dd-door-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/world");
        let (w, _) = World::load(&root).unwrap();
        let store = SqliteStore::open(&dir.join("live.sqlite")).unwrap();
        let (world, _thread, _) = downdelving_core::start(w, Box::new(store)).unwrap();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = Failing {
            ok: Arc::new(AtomicUsize::new(ok)),
            lines: lines.clone(),
        };
        Fixture {
            world,
            log: UseLog::with_sink(Box::new(sink), "test-run"),
            lines,
            dir,
        }
    }

    fn go(exit: &str) -> Value {
        json!({ "name": "go", "arguments": { "exit": exit } })
    }

    async fn place(f: &Fixture, session: SessionId) -> String {
        match f.world.look(session).await {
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
        let a = f.world.open().await.unwrap();
        let b = f.world.open().await.unwrap();
        let reply = call_tool(json!(1), &go("east"), a, &f.world, &f.log).await;
        assert!(refused(&reply), "{reply}");
        assert_eq!(place(&f, a).await, "First Room");
        // Every further call, on every session, is refused.
        let reply = call_tool(json!(2), &json!({ "name": "look" }), b, &f.world, &f.log).await;
        assert!(refused(&reply), "{reply}");
        assert!(f.log.broken().is_some());
        assert!(f.lines.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_outcome_record_shuts_the_door() {
        // The call record is written; its outcome record fails.
        let f = fixture("outcome", 1);
        let a = f.world.open().await.unwrap();
        let reply = call_tool(json!(1), &go("east"), a, &f.world, &f.log).await;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert_eq!(place(&f, a).await, "Second Room");
        let lines = f.lines.lock().unwrap().clone();
        assert_eq!(lines.len(), 1);
        let entry: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(entry["event"], "call");
        assert_eq!(entry["arguments"], json!({ "exit": "east" }));

        let b = f.world.open().await.unwrap();
        let reply = call_tool(json!(2), &go("west"), b, &f.world, &f.log).await;
        assert!(refused(&reply), "{reply}");
        assert_eq!(place(&f, b).await, "Second Room");
    }
}
