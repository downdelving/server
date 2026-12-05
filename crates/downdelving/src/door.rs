//! The milestone's door: MCP over a Unix-domain socket (RFD 0006, P30).
//!
//! This is a back door, registered in `downdelving/rfd` as
//! `milestone-socket-door` (`registry/back-doors.toml`): it has no
//! authentication, because RFD 0008 has decided none. What stands in for it is
//! the file system: the socket is `<data>/door/world.sock`, mode 0600, in a
//! directory of mode 0700, so only processes of the user who owns them (and
//! the superuser) can reach it. Every tool call is written to the use log
//! ([`crate::uselog`]). It is the server's only listener: there is no TCP and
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
pub async fn serve_connection(stream: UnixStream, world: WorldHandle, log: Arc<UseLog>) {
    let Ok(session) = world.open().await else {
        return;
    };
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
        let (reply, close) = if too_long {
            let msg = format!("a line may be at most {MAX_LINE} bytes; closing");
            (
                Some(mcp::error(Value::Null, mcp::INVALID_REQUEST, &msg)),
                true,
            )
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
        if close {
            break;
        }
    }
    world.close(session).await;
}

/// The reply to one line, if it gets one, and whether to close the
/// connection after it.
async fn respond(
    incoming: Incoming,
    session: SessionId,
    world: &WorldHandle,
    log: &UseLog,
) -> (Option<Value>, bool) {
    let (id, method, params) = match incoming {
        Incoming::Blank | Incoming::Notification | Incoming::Response => return (None, false),
        Incoming::Invalid { id, code, message } => {
            return (Some(mcp::error(id, code, &message)), false);
        }
        Incoming::Request { id, method, params } => (id, method, params),
    };
    let reply = match method.as_str() {
        "initialize" => mcp::result(id, mcp::initialize_result(&params)),
        "ping" => mcp::result(id, json!({})),
        "tools/list" => mcp::result(id, json!({ "tools": mcp::tool_definitions() })),
        "tools/call" => return call_tool(id, &params, session, world, log).await,
        other => mcp::error(
            id,
            mcp::METHOD_NOT_FOUND,
            &format!("method `{other}` is not supported"),
        ),
    };
    (Some(reply), false)
}

/// Carries out one `tools/call` and logs it before replying. If the log
/// cannot be written, the reply says so and the connection is closed, so that
/// no further use goes unlogged.
async fn call_tool(
    id: Value,
    params: &Value,
    session: SessionId,
    world: &WorldHandle,
    log: &UseLog,
) -> (Option<Value>, bool) {
    let tool = params.get("name").cloned().unwrap_or(Value::Null);
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);

    let (outcome, detail, reply) = match mcp::parse_tool_call(params) {
        Err(CallError::BadParams(m) | CallError::UnknownTool(m)) => (
            "invalid",
            Some(m.clone()),
            mcp::error(id.clone(), mcp::INVALID_PARAMS, &m),
        ),
        Err(CallError::BadArguments(m)) => (
            "invalid",
            Some(m.clone()),
            mcp::result(id.clone(), mcp::tool_text(&m, true)),
        ),
        Ok(call) => {
            let r = match &call {
                ToolCall::Look => world.look(session).await,
                ToolCall::Go { exit } => world.go(session, exit).await,
            };
            match r {
                Ok(Outcome::Done(text)) => (
                    "done",
                    None,
                    mcp::result(id.clone(), mcp::tool_text(&text, false)),
                ),
                Ok(Outcome::Refused(text)) => (
                    "refused",
                    Some(text.clone()),
                    mcp::result(id.clone(), mcp::tool_text(&text, true)),
                ),
                Err(f) => {
                    let text = format!("The world could not do that, and nothing changed: {f}");
                    (
                        "failed",
                        Some(f.0),
                        mcp::result(id.clone(), mcp::tool_text(&text, true)),
                    )
                }
            }
        }
    };

    if let Err(e) = log.append(session, &tool, &arguments, outcome, detail.as_deref()) {
        eprintln!("downdelving: the use log could not be written ({e}); closing session {session}");
        let msg = format!(
            "the use log could not be written, so this session is closed; the call's outcome was: {outcome}"
        );
        return (Some(mcp::error(id, mcp::INTERNAL_ERROR, &msg)), true);
    }
    (Some(reply), false)
}
