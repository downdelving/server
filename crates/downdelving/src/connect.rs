//! `connect`: speaks MCP on standard input and output and relays it to the
//! door's socket, so that an agent's harness can start it as an MCP server
//! (RFD 0006, P30). It is a throwaway, and holds no world state.
//!
//! It relays line by line: each line from standard input goes to the socket,
//! and, when [`Incoming::expects_reply`] says one is due, one line comes back
//! and goes to standard output. Lines are not reinterpreted.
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

use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

use serde_json::Value;

use crate::door::socket_path;
use crate::mcp::{self, Incoming};

struct Connection {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
}

impl Connection {
    fn open(path: &Path) -> io::Result<Connection> {
        let writer = UnixStream::connect(path)?;
        let reader = BufReader::new(writer.try_clone()?);
        Ok(Connection { writer, reader })
    }

    /// Whether the connection is still open and in step. The server never
    /// sends anything unasked, so between requests a readable socket means it
    /// has closed (or, if there are bytes, that replies are out of step); in
    /// either case the connection is dropped and a new one made.
    fn is_open(&mut self) -> bool {
        if self.writer.set_nonblocking(true).is_err() {
            return false;
        }
        let open = match self.reader.fill_buf() {
            Ok(_) => false,
            Err(e) => e.kind() == ErrorKind::WouldBlock,
        };
        open && self.writer.set_nonblocking(false).is_ok()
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

pub fn run(data_dir: &Path) -> Result<(), String> {
    let path = socket_path(data_dir);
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

        if conn.as_mut().is_some_and(|c| !c.is_open()) {
            conn = None;
        }
        if conn.is_none() {
            match Connection::open(&path) {
                Ok(c) => conn = Some(c),
                Err(e) => {
                    if want_reply {
                        let msg = format!(
                            "the world server is not reachable at {} ({e}); nothing was done",
                            path.display()
                        );
                        reply(&mut stdout, &error_line(incoming.reply_id(), &msg))?;
                    }
                    continue;
                }
            }
        }

        let c = conn.as_mut().expect("connected above");
        match c.exchange(&line, want_reply) {
            Ok(Some(answer)) => reply(&mut stdout, &answer)?,
            Ok(None) => {}
            Err(e) => {
                conn = None;
                if want_reply {
                    let msg = format!(
                        "the world server went away before answering ({e}); this request may or may not have taken effect: call look to see"
                    );
                    reply(&mut stdout, &error_line(incoming.reply_id(), &msg))?;
                }
            }
        }
    }
    Ok(())
}

fn error_line(id: Value, message: &str) -> String {
    mcp::error(id, mcp::INTERNAL_ERROR, message).to_string()
}

fn reply(out: &mut impl Write, line: &str) -> Result<(), String> {
    writeln!(out, "{line}")
        .and_then(|_| out.flush())
        .map_err(|e| format!("cannot write standard output: {e}"))
}
