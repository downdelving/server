//! The porter's listener: `127.0.0.1:<port>` alone (RFD 0019 M10).
//!
//! [`bind`] is the one place the porter listens, and it takes a port and
//! nothing else: the address is IPv4 loopback, written here, so no setting
//! can make the porter listen on another interface or accept a connection
//! from another machine. Each connection is served on its own thread, at
//! most [`MAX_CONNECTIONS`] at once (a further one is closed unanswered),
//! and carries one request. It has [`DEADLINE`] from its acceptance to send
//! that request and take the answer, in all, however it paces its bytes
//! (review of server #31: a per-read timeout alone let a client sending a
//! byte every few seconds hold a slot for hours). So a local process that
//! fills every slot must keep opening connections to keep them full; while
//! it does, it locks him out, as M18 concedes of any local process.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::http::{ReadError, Response, read_request, write_response};
use crate::porter::Porter;

/// The most connections served at once: 32, a guess well above one
/// browser's need.
pub const MAX_CONNECTIONS: usize = 32;

/// How long a connection may take, from its acceptance, to send its request
/// and take the answer, in all: 10 seconds, a guess well above a browser's
/// need on loopback. Outbound calls made while answering are not counted
/// against it: each has its own bounds (`crate::fetch::TIMEOUT`).
pub const DEADLINE: Duration = Duration::from_secs(10);

/// A connection read and written only until a deadline: each read or write
/// may wait at most what is left of it, and none starts after it.
struct Bounded<'a> {
    stream: &'a TcpStream,
    until: Instant,
}

impl Bounded<'_> {
    fn left(&self) -> io::Result<Duration> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(io::Error::from(io::ErrorKind::TimedOut))
        } else {
            Ok(left)
        }
    }
}

impl Read for Bounded<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.left()?))?;
        (&mut &*self.stream).read(buf)
    }
}

impl Write for Bounded<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.left()?))?;
        (&mut &*self.stream).write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        (&mut &*self.stream).flush()
    }
}

/// Listens on `127.0.0.1:<port>`, and nowhere else. Port 0 asks the system
/// for one (tests).
pub fn bind(port: u16) -> io::Result<TcpListener> {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))?;
    // Checked, not assumed.
    match listener.local_addr()? {
        SocketAddr::V4(a) if a.ip().is_loopback() => Ok(listener),
        _ => Err(io::Error::other("the porter's listener is not on loopback")),
    }
}

struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn serve_one(stream: TcpStream, accepted: Instant, porter: &Porter) {
    // Only loopback can reach a loopback listener; checked all the same.
    if !stream.peer_addr().is_ok_and(|a| a.ip().is_loopback()) {
        return;
    }
    let read = read_request(Bounded {
        stream: &stream,
        until: accepted + DEADLINE,
    });
    let res = match read {
        Ok(req) => porter.handle(&req),
        Err(ReadError::Io) => return,
        Err(ReadError::Malformed) => Response::plain(400, "refused"),
        Err(ReadError::TooLarge) => Response::plain(413, "refused"),
    };
    // The answer gets its own DEADLINE from when it is ready, so a slow
    // outbound call does not cost the visitor his answer.
    let _ = write_response(
        Bounded {
            stream: &stream,
            until: Instant::now() + DEADLINE,
        },
        &res,
    );
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

/// Serves `listener` until `stop` is set (checked at each connection).
pub fn serve(listener: TcpListener, porter: Arc<Porter>, stop: Arc<AtomicBool>) {
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { continue };
        let accepted = Instant::now();
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let slot = Slot(open.clone());
        let porter = porter.clone();
        thread::spawn(move || {
            let _slot = slot;
            serve_one(stream, accepted, &porter);
        });
    }
}
