//! `connect`: speaks MCP on standard input and output and relays it to a
//! door's socket, so that an agent's harness can start it as an MCP server
//! (RFD 0006, P30). It is a throwaway, and holds no world state.
//!
//! It relays line by line: each line from standard input goes to the socket,
//! and, when [`Incoming::expects_reply`] says one is due, one line comes back
//! and goes to standard output. Lines are not reinterpreted, but for the
//! front door's own refusals (below).
//!
//! The server may be restarted while `connect` runs. Before each line,
//! `connect` checks that the socket is still open and, if not, connects again,
//! so an agent need not restart its harness. If the connection breaks while a
//! request is outstanding, `connect` answers it with an error saying the
//! request may or may not have taken effect, rather than sending it twice. If
//! the server is not running, requests are answered with an error saying so.
//! A server whose use log cannot be written refuses a new connection by
//! answering its first request with an error saying that nothing was done;
//! that answer is relayed like any other.
//!
//! # `--pass-file`: the MCP front door (RFD 0012 W5; RFD 0008 I6, step 6)
//!
//! This form reaches the front door (`crate::front`), which is off unless
//! the configuration turns it on (RFD 0012 W2). Without `--pass-file`,
//! `connect` is the milestone door's client (RFD 0011), unchanged.
//!
//! With `--pass-file <path>`, `connect` dials the front door's socket,
//! `<data>/mcp/mcp.sock` ([`crate::doors::MCP_FRONT_DOOR`]), and sends the
//! pass as the connection's first line, before anything from the harness
//! (W5: "The client program presents the pass on the connection's first
//! line, before `initialize`: the operator keeps it in a file only they can
//! read, named in the harness's configuration, and `connect` reads it").
//! Then it relays, as above.
//!
//! *The file.* It is opened without following a link as its last component
//! and without blocking on a FIFO, and every check is made on what was
//! opened (`fstat`), so nothing can be swapped in between the check and the
//! read: it must be a regular file, and neither its group nor others may have
//! any access to it (mode `0600` or narrower; "a file only they can read").
//! It must hold one pass alone, `ddpass1_` and its letters and digits, with
//! at most one line ending after it, so that a file named by mistake is never
//! sent to the door. A file that fails any check is refused at start, and
//! `connect` exits; one that fails later is refused at that connection, with
//! an error for the request that needed it. Every message names the path and
//! the check, never what the file holds.
//!
//! *The door's directory.* Whatever listens at the socket is sent the pass,
//! so before each connection `connect` checks, without following a link,
//! that `<data>/mcp` is a real directory owned by the pass file's owner with
//! no access for group or others, and that `<data>` is owned by the same
//! user and writable by nobody else ([`trusted_door`]). A directory others
//! could enter or change, a link, or another owner is refused, and nothing
//! is sent.
//!
//! *The pass in memory.* It is read afresh at each connection, so a new pass
//! from a new sign-in, written to the same file, is taken up without
//! restarting the harness; and so it is held only for as long as it takes to
//! send it. It is read into one fixed buffer ([`Pass`]), written to the
//! socket straight from it, with no buffered writer, and the buffer is zeroed
//! when it is dropped. That is best effort, as in the door (`crate::front`):
//! the hash function's state and the kernel's socket buffer are not this
//! module's, and `zeroize` is no dependency of this crate. The pass is never
//! an argument, an environment variable, a log line, a message on standard
//! error or a result (W5); its hash is kept, in memory only, to recognise a
//! pass the door has refused.
//!
//! *The door's refusals* (`crate::front`). A right pass is answered with
//! nothing, so the first answer on a connection is either the door's answer
//! to the harness's first request or a refusal. Each refusal becomes a
//! JSON-RPC error for the request that was waiting, never a silent exit:
//!
//! - [`front::REFUSED`]: the pass is not live. `connect` drops the
//!   connection and does not present that pass again: a refused pass stays
//!   refused (RFD 0008 I4, I13), and every attempt would count toward the
//!   door's limit on wrong passes (W22), which slows the owner's own pass for
//!   an hour. Every later request is answered with an error saying so, until
//!   the file holds another pass, or `connect` is restarted. That includes a
//!   pass the door refused only because its lookup stalled (its class
//!   `unavailable`, which the door answers with the same bytes): restarting
//!   `connect` presents it again.
//! - [`front::ENDED`]: the pass is no longer live, and the session has ended
//!   (I4). As for a refused pass, it is not presented again. The door sends
//!   it as the answer to a request, or unasked, when it finds an idle
//!   session's pass has lapsed; an unasked one is read before the next
//!   request is sent.
//! - [`front::BUSY`], [`front::NOT_OPENED`], [`front::TOO_LONG`],
//!   [`front::STOPPED`], and a refused opening (past the world's capacity or
//!   the account's four sessions, W22), which the door sends with no id:
//!   the connection closes, nothing (else) was done, and the next request
//!   connects again.
//!
//! The door drains and closes the connection after each of these (B1's
//! "closing with an answer"), so `connect` sends nothing more on it.
//!
//! *Connecting again* (W9). A new connection presents the pass again and is
//! a new session, which opens unattached: "A session that closed or dropped
//! returns by a new session and `attach`". The error for a request a broken
//! connection left unanswered says so; and the door itself tells the new
//! session, with its first call, that it is unattached (W7 step 4, W17).
//!
//! *One request at a time* (W5, W16). `connect` reads the next line from the
//! harness only once the previous request is answered, so it never has more
//! than one request outstanding on the door, whatever the harness sends; a
//! harness that sends a second request while a `wait` runs has it answered
//! after the wait.

use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use downdelving_content::nofollow;
use downdelving_store::passes::pass_hash;
use serde_json::Value;

use crate::door::socket_path;
use crate::doors::MCP_FRONT_DOOR;
use crate::front::{self, MAX_PASS_LINE, PASS_PREFIX, REFUSAL_CODE};
use crate::mcp::{self, Incoming};

struct Connection {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    /// The hash of the pass this connection presented, on the front door.
    presented: Option<String>,
}

/// What [`Connection::state`] found between requests.
#[derive(Debug, PartialEq, Eq)]
enum State {
    /// Open and in step.
    Open,
    /// Closed, or out of step: connect again.
    Closed,
    /// The front door said, unasked, that the pass presented is not live
    /// ([`front::ENDED`] from its idle watch, or [`front::REFUSED`] after a
    /// notification); the door has closed the connection.
    PassDead,
}

impl Connection {
    fn open(path: &Path) -> io::Result<Connection> {
        let writer = UnixStream::connect(path)?;
        let reader = BufReader::new(writer.try_clone()?);
        Ok(Connection {
            writer,
            reader,
            presented: None,
        })
    }

    /// Whether the connection is still open and in step. The server never
    /// sends anything unasked, but for the front door's closing lines, so
    /// between requests a readable socket means it has closed (or, if there
    /// are bytes, that replies are out of step, or that the front door has
    /// closed it with a last line); in any case the connection is dropped and
    /// a new one made.
    fn state(&mut self) -> State {
        if self.writer.set_nonblocking(true).is_err() {
            return State::Closed;
        }
        let state = match self.reader.fill_buf() {
            Ok(bytes) if self.presented.is_some() && says_pass_dead(bytes) => State::PassDead,
            Ok(_) => State::Closed,
            Err(e) if e.kind() == ErrorKind::WouldBlock => State::Open,
            Err(_) => State::Closed,
        };
        if state == State::Open && self.writer.set_nonblocking(false).is_err() {
            return State::Closed;
        }
        state
    }

    /// Sends one line and, if `want_reply`, reads one back.
    fn exchange(&mut self, line: &str, want_reply: bool) -> io::Result<Option<String>> {
        self.writer.write_all(line.as_bytes())?;
        self.writer.write_all(b"\n")?;
        if !want_reply {
            return Ok(None);
        }
        let mut reply = String::new();
        if self.reader.read_line(&mut reply)? == 0 {
            return Err(io::Error::new(ErrorKind::UnexpectedEof, "server closed"));
        }
        Ok(Some(reply.trim_end_matches('\n').to_string()))
    }
}

/// The door `connect` relays to.
enum Target {
    /// The milestone's door (RFD 0011), with no authentication.
    Milestone,
    /// The MCP front door, with the pass in `pass_file` (RFD 0012 W5).
    Front {
        pass_file: PathBuf,
        /// The hash of the last pass the door refused, or whose session it
        /// ended because it was no longer live: not presented again.
        dead: Option<String>,
    },
}

/// Why no connection was made.
enum Unopened {
    /// The socket could not be reached, or the pass not sent on it.
    Unreachable(io::Error),
    /// The pass file was refused, or holds a pass the door has refused;
    /// nothing was sent. The words name no pass.
    Pass(String),
}

impl Target {
    fn socket(&self, data_dir: &Path) -> PathBuf {
        match self {
            Target::Milestone => socket_path(data_dir),
            Target::Front { .. } => MCP_FRONT_DOOR.socket_path(data_dir),
        }
    }

    /// Connects, and on the front door presents the pass as the first line.
    fn open(&self, path: &Path) -> Result<Connection, Unopened> {
        let Target::Front { pass_file, dead } = self else {
            return Connection::open(path).map_err(Unopened::Unreachable);
        };
        let mut pass = Pass::new();
        let owner = pass.read(pass_file).map_err(Unopened::Pass)?;
        let hash = pass.hash();
        if dead.as_deref() == Some(hash.as_str()) {
            return Err(Unopened::Pass(format!(
                "The door refused the pass in {}, or ended its session because it is no longer live, so connect does not present it again, and nothing was done. A new pass comes only from whoever issued this one; once it is in that file, the next request presents it.",
                pass_file.display()
            )));
        }
        // Only a socket in a directory the pass's owner alone controls is
        // given the pass (W5: the directory "only the server's user can
        // enter").
        trusted_door(path, owner)?;
        let mut c = Connection::open(path).map_err(Unopened::Unreachable)?;
        // Straight from the pass's own buffer: no copy is made to send it.
        c.writer
            .write_all(pass.bytes())
            .and_then(|()| c.writer.write_all(b"\n"))
            .map_err(Unopened::Unreachable)?;
        c.presented = Some(hash);
        Ok(c)
    }

    /// Notes that the door refused `presented`, or ended its session.
    fn pass_dead(&mut self, presented: Option<String>) {
        if let Target::Front { dead, .. } = self {
            *dead = presented;
        }
    }

    /// What the harness is told of the reply `answer` to a request whose
    /// reply id is `id`, and whether the connection stays open.
    fn answer(&mut self, c: &Connection, id: Value, answer: String) -> (String, bool) {
        let Target::Front { pass_file, .. } = self else {
            return (answer, true);
        };
        match door_line(&answer, &id) {
            DoorLine::Reply => (answer, true),
            DoorLine::PassRefused => {
                let message = format!(
                    "The door refused the pass in {}: it is not a live pass, and nothing was done. connect does not present it again; a new pass comes only from whoever issued this one, and once it is in that file, the next request presents it.",
                    pass_file.display()
                );
                self.pass_dead(c.presented.clone());
                (error_line_with(id, REFUSAL_CODE, &message), false)
            }
            DoorLine::Ended(code) => {
                let message = format!(
                    "{} connect does not present that pass again; once a new one is in {}, the next request presents it, and the new session opens unattached.",
                    front::ENDED,
                    pass_file.display()
                );
                self.pass_dead(c.presented.clone());
                (error_line_with(id, code, &message), false)
            }
            DoorLine::Closing(code, said) => {
                let message = format!("{said} {AGAIN}");
                (error_line_with(id, code, &message), false)
            }
            DoorLine::OutOfStep => (
                error_line(
                    id,
                    &format!(
                        "the world server's answer was out of step; this request may or may not have taken effect: call look to see. {AGAIN}"
                    ),
                ),
                false,
            ),
        }
    }

    /// What is said, after the milestone door's words, of a connection that
    /// broke with a request outstanding.
    fn after_break(&self) -> &'static str {
        match self {
            Target::Milestone => "",
            Target::Front { .. } => AGAIN,
        }
    }
}

/// Whether the front door's socket at `socket` may be given a pass whose
/// file `owner` owns (RFD 0012 W5; RFD 0008 I14). Whatever listens at the
/// socket is sent the pass, so the socket's directory, `<data>/mcp`, must be
/// a real directory, not a link, owned by the pass file's owner, with no
/// access for group or others: then only that user, or the superuser, can
/// have bound a listener there or can swap one in. The data directory above
/// it (followed if it is a link, as the operator names it) must be owned by
/// the same user and writable by nobody else, so that `mcp` itself cannot be
/// renamed away and replaced. The server makes both so (`crate::door::bind`).
/// A directory that does not exist yet is a server that is not running.
fn trusted_door(socket: &Path, owner: u32) -> Result<(), Unopened> {
    let refuse = |what: &Path, why: &str| {
        Unopened::Pass(format!(
            "The front door's directory {} {why}, so the pass was not sent, and nothing was done. The server makes it mode 0700, owned by the user who runs it, which must be the pass file's owner (RFD 0012 W5).",
            what.display()
        ))
    };
    let (Some(dir), Some(data)) = (socket.parent(), socket.parent().and_then(Path::parent)) else {
        return Err(refuse(socket, "cannot be found"));
    };
    let stat = |p: &Path, follow: bool| {
        let m = if follow {
            std::fs::metadata(p)
        } else {
            std::fs::symlink_metadata(p)
        };
        m.map_err(|e| match e.kind() {
            ErrorKind::NotFound => Unopened::Unreachable(e),
            _ => refuse(p, &format!("cannot be read ({e})")),
        })
    };
    let d = stat(data, true)?;
    if !d.is_dir() {
        return Err(refuse(data, "is not a directory"));
    }
    if d.uid() != owner {
        return Err(refuse(data, "is not owned by the pass file's owner"));
    }
    if d.mode() & 0o022 != 0 {
        return Err(refuse(data, "can be changed by others than its owner"));
    }
    let m = stat(dir, false)?;
    if m.file_type().is_symlink() {
        return Err(refuse(dir, "is a symbolic link"));
    }
    if !m.is_dir() {
        return Err(refuse(dir, "is not a directory"));
    }
    if m.uid() != owner {
        return Err(refuse(dir, "is not owned by the pass file's owner"));
    }
    if m.mode() & 0o077 != 0 {
        return Err(refuse(
            dir,
            &format!(
                "has mode {:04o}, open to others than its owner",
                m.mode() & 0o7777
            ),
        ));
    }
    Ok(())
}

/// What a connection the front door closed leaves to the next request (RFD
/// 0012 W9).
const AGAIN: &str = "The connection is closed. The next request connects again and presents the pass; that is a new session, which opens unattached, so call wait with a timeout of 0, then attach (RFD 0012 W9).";

/// A line from the front door, as `connect` reads it against the request it
/// answers (see "The door's refusals" in the module's documentation).
#[derive(Debug, PartialEq, Eq)]
enum DoorLine {
    /// The answer to the request: relayed as it is.
    Reply,
    /// [`front::REFUSED`]: the pass is not live.
    PassRefused,
    /// [`front::ENDED`], with its code.
    Ended(i64),
    /// A refusal that closes the connection: its code and words, which are
    /// the door's fixed words or a rendered event, never a pass.
    Closing(i64, String),
    /// An answer with another id.
    OutOfStep,
}

fn door_line(line: &str, id: &Value) -> DoorLine {
    if line == front::REFUSED.trim_end_matches('\n') {
        return DoorLine::PassRefused;
    }
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return DoorLine::OutOfStep;
    };
    let error = v.get("error");
    let code = error
        .and_then(|e| e["code"].as_i64())
        .unwrap_or(REFUSAL_CODE);
    let said = error.and_then(|e| e["message"].as_str());
    if said == Some(front::ENDED) {
        return DoorLine::Ended(code);
    }
    if let Some(said) = said
        && [
            front::BUSY,
            front::NOT_OPENED,
            front::TOO_LONG,
            front::STOPPED,
        ]
        .contains(&said)
    {
        return DoorLine::Closing(code, said.to_string());
    }
    let reply_id = v.get("id").unwrap_or(&Value::Null);
    if reply_id == id {
        return DoorLine::Reply;
    }
    match said {
        // A refused opening (W7 step 3): the door sends it with no id, before
        // it has read any request.
        Some(said) if reply_id.is_null() => DoorLine::Closing(code, said.to_string()),
        _ => DoorLine::OutOfStep,
    }
}

/// Whether the bytes waiting unasked on a front door connection begin with a
/// line saying its pass is not live: [`front::ENDED`] or [`front::REFUSED`].
fn says_pass_dead(bytes: &[u8]) -> bool {
    let line = bytes.split(|b| *b == b'\n').next().unwrap_or_default();
    let Ok(line) = std::str::from_utf8(line) else {
        return false;
    };
    matches!(
        door_line(line, &Value::Null),
        DoorLine::PassRefused | DoorLine::Ended(_)
    )
}

/// A pass read from its file (RFD 0012 W5), held in one fixed buffer that is
/// zeroed when it is dropped (best effort; see the module's documentation).
/// It is never copied out but to hash it, and never formatted.
struct Pass {
    buf: [u8; MAX_PASS_LINE],
    len: usize,
}

impl Pass {
    fn new() -> Pass {
        Pass {
            buf: [0; MAX_PASS_LINE],
            len: 0,
        }
    }

    fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// SHA-256 of the pass, as the door and the porter hash it.
    fn hash(&self) -> String {
        // Checked to be ASCII by `read`.
        pass_hash(std::str::from_utf8(self.bytes()).unwrap_or_default())
    }

    /// Reads the pass in `path` and gives the file's owner, or says which
    /// check the file failed, naming the path and never what it holds.
    fn read(&mut self, path: &Path) -> Result<u32, String> {
        let shown = path.display();
        let mut file = match nofollow::open_read(path, false) {
            Ok(f) => f,
            Err(e) if e.raw_os_error() == Some(crate::allowlist::LOOP) => {
                return Err(format!(
                    "the pass file {shown} is a symbolic link, and nothing was sent; name the file itself"
                ));
            }
            Err(e) => {
                return Err(format!(
                    "the pass file {shown} cannot be opened ({e}), and nothing was sent"
                ));
            }
        };
        // Checked on what was opened, so nothing is swapped in between.
        let m = file.metadata().map_err(|e| {
            format!("the pass file {shown} cannot be read ({e}), and nothing was sent")
        })?;
        if !m.is_file() {
            return Err(format!(
                "the pass file {shown} is not a regular file, and nothing was sent"
            ));
        }
        let mode = m.permissions().mode() & 0o7777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "the pass file {shown} has mode {mode:04o}, so others than its owner may read or change it, and nothing was sent: only its owner may (chmod 600 {shown}; RFD 0012 W5)"
            ));
        }
        self.len = 0;
        loop {
            if self.len == self.buf.len() {
                self.len = 0;
                return Err(format!(
                    "the pass file {shown} is longer than a pass, and nothing was sent"
                ));
            }
            match file.read(&mut self.buf[self.len..]) {
                Ok(0) => break,
                Ok(n) => self.len += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    self.len = 0;
                    return Err(format!(
                        "the pass file {shown} cannot be read ({e}), and nothing was sent"
                    ));
                }
            }
        }
        // At most one line ending after the pass.
        if self.bytes().ends_with(b"\n") {
            self.len -= 1;
            if self.bytes().ends_with(b"\r") {
                self.len -= 1;
            }
        }
        let well_formed = self
            .bytes()
            .strip_prefix(PASS_PREFIX.as_bytes())
            .is_some_and(|rest| !rest.is_empty() && rest.iter().all(u8::is_ascii_alphanumeric));
        if !well_formed {
            self.len = 0;
            return Err(format!(
                "the pass file {shown} does not hold one pass alone ({PASS_PREFIX} and its letters and digits, on one line), and nothing was sent"
            ));
        }
        Ok(m.uid())
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        self.buf.fill(0);
        std::hint::black_box(&self.buf);
    }
}

/// Runs `connect`: on the milestone's door, or, with `pass_file`, on the MCP
/// front door (see the module's documentation).
pub fn run(data_dir: &Path, pass_file: Option<&Path>) -> Result<(), String> {
    let mut target = match pass_file {
        None => Target::Milestone,
        Some(file) => {
            // Checked once at start, so that a file others may read is
            // refused before the harness is offered anything.
            Pass::new().read(file)?;
            Target::Front {
                pass_file: file.to_path_buf(),
                dead: None,
            }
        }
    };
    let path = target.socket(data_dir);
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    let mut conn: Option<Connection> = None;

    for line in stdin.lock().lines() {
        let line = line.map_err(|e| format!("cannot read standard input: {e}"))?;
        let incoming = mcp::classify(&line);
        if incoming == Incoming::Blank {
            continue;
        }
        let want_reply = incoming.expects_reply();

        if let Some(c) = conn.as_mut() {
            match c.state() {
                State::Open => {}
                State::Closed => conn = None,
                State::PassDead => {
                    let presented = c.presented.clone();
                    target.pass_dead(presented);
                    conn = None;
                }
            }
        }
        if conn.is_none() {
            match target.open(&path) {
                Ok(c) => conn = Some(c),
                Err(Unopened::Unreachable(e)) => {
                    if want_reply {
                        let msg = format!(
                            "the world server is not reachable at {} ({e}); nothing was done",
                            path.display()
                        );
                        reply(&mut stdout, &error_line(incoming.reply_id(), &msg))?;
                    }
                    continue;
                }
                Err(Unopened::Pass(msg)) => {
                    if want_reply {
                        reply(
                            &mut stdout,
                            &error_line_with(incoming.reply_id(), REFUSAL_CODE, &msg),
                        )?;
                    }
                    continue;
                }
            }
        }

        let c = conn.as_mut().expect("connected above");
        match c.exchange(&line, want_reply) {
            Ok(Some(answer)) => {
                let (told, open) = target.answer(c, incoming.reply_id(), answer);
                if !open {
                    conn = None;
                }
                reply(&mut stdout, &told)?;
            }
            Ok(None) => {}
            Err(e) => {
                conn = None;
                if want_reply {
                    let mut msg = format!(
                        "the world server went away before answering ({e}); this request may or may not have taken effect: call look to see"
                    );
                    let again = target.after_break();
                    if !again.is_empty() {
                        msg.push_str(". ");
                        msg.push_str(again);
                    }
                    reply(&mut stdout, &error_line(incoming.reply_id(), &msg))?;
                }
            }
        }
    }
    Ok(())
}

fn error_line(id: Value, message: &str) -> String {
    error_line_with(id, mcp::INTERNAL_ERROR, message)
}

fn error_line_with(id: Value, code: i64, message: &str) -> String {
    mcp::error(id, code, message).to_string()
}

fn reply(out: &mut impl Write, line: &str) -> Result<(), String> {
    writeln!(out, "{line}")
        .and_then(|_| out.flush())
        .map_err(|e| format!("cannot write standard output: {e}"))
}

#[cfg(test)]
mod tests;
