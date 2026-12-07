//! The porter's listener: `127.0.0.1:<port>` alone (RFD 0019 M10).
//!
//! [`bind`] is the one place the porter listens, and it takes a port and
//! nothing else: the address is IPv4 loopback, written here, so no setting
//! can make the porter listen on another interface or accept a connection
//! from another machine. Each connection is served on its own thread, at
//! most [`MAX_CONNECTIONS`] at once (a further one is closed unanswered),
//! with [`IO_TIMEOUT`] to send its request and take its answer, and carries
//! one request.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use crate::http::{ReadError, Response, read_request, write_response};
use crate::porter::Porter;

/// The most connections served at once: 32, a guess well above one
/// browser's need.
pub const MAX_CONNECTIONS: usize = 32;

/// How long a connection may take to send its request, and to take the
/// answer: 10 seconds.
pub const IO_TIMEOUT: Duration = Duration::from_secs(10);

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

fn serve_one(stream: TcpStream, porter: &Porter) {
    // Only loopback can reach a loopback listener; checked all the same.
    if !stream.peer_addr().is_ok_and(|a| a.ip().is_loopback()) {
        return;
    }
    if stream.set_read_timeout(Some(IO_TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(IO_TIMEOUT)).is_err()
    {
        return;
    }
    let res = match read_request(&stream) {
        Ok(req) => porter.handle(&req),
        Err(ReadError::Io) => return,
        Err(ReadError::Malformed) => Response::plain(400, "refused"),
        Err(ReadError::TooLarge) => Response::plain(413, "refused"),
    };
    let _ = write_response(&stream, &res);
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
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let slot = Slot(open.clone());
        let porter = porter.clone();
        thread::spawn(move || {
            let _slot = slot;
            serve_one(stream, &porter);
        });
    }
}
