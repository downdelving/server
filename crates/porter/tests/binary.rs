//! The built `downdelving-porter` binary itself: nothing listens beyond
//! loopback (RFD 0019 M10; review of server #31, which asked that this be
//! the binary's own behaviour, not only `serve::bind`'s).
//!
//! The binary is started with a configuration in a scratch directory, and
//! no snapshot, so it serves only refusals; nothing is called outbound.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Running {
    child: Child,
    root: PathBuf,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A port nothing is using now.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn start() -> (Running, u16) {
    let root = std::env::temp_dir().join(format!("ddp-bin-{}", downdelving_scratch::process_tag()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("server")).unwrap();
    let port = free_port();
    let config = root.join("porter.toml");
    fs::write(
        &config,
        format!(
            "port = {port}\nserver_data = \"{}\"\nporter_data = \"{}\"\nterms = \"1\"\n",
            root.join("server").display(),
            root.join("porter").display()
        ),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_downdelving-porter"))
        .arg("--config")
        .arg(&config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It says when it serves.
    let mut line = String::new();
    BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(
        line.contains(&format!("serving http://127.0.0.1:{port}/")),
        "{line}"
    );
    (Running { child, root }, port)
}

#[test]
fn the_binary_listens_on_ipv4_loopback_and_nowhere_else() {
    let (_running, port) = start();

    // It answers on 127.0.0.1: no snapshot, so `/` is refused, closed.
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(s, "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    assert!(out.starts_with("HTTP/1.1 503 "), "{out}");

    // Not on IPv6 loopback.
    assert!(TcpStream::connect(("::1", port)).is_err());

    // Not on this machine's own address on its default route, found
    // without sending anything. Where there is none, the check cannot be
    // made; under CI, that is a failure rather than a skip.
    let own = UdpSocket::bind("0.0.0.0:0")
        .and_then(|u| u.connect("192.0.2.1:9").map(|()| u))
        .and_then(|u| u.local_addr());
    match own {
        Ok(a) if !a.ip().is_loopback() && !a.ip().is_unspecified() => {
            let r =
                TcpStream::connect_timeout(&SocketAddr::new(a.ip(), port), Duration::from_secs(2));
            assert!(r.is_err(), "reachable on {}", a.ip());
        }
        _ if std::env::var_os("CI").is_some() => {
            panic!("no address but loopback, so the check could not be made")
        }
        _ => eprintln!("skipped: no address but loopback"),
    }
}

/// No source file but `serve.rs` makes a listener, so the binary has no
/// way to listen but `serve::bind` (and `serve::bind` takes a port only).
#[test]
fn only_serve_rs_makes_a_listener() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    let mut dirs = vec![src];
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                files.push(p);
            }
        }
    }
    assert!(files.len() > 10);
    for f in files {
        let text = fs::read_to_string(&f).unwrap();
        for listener in ["TcpListener::bind", "UdpSocket::bind", "UnixListener::bind"] {
            if text.contains(listener) {
                assert!(
                    f.ends_with("serve.rs") && listener == "TcpListener::bind",
                    "{listener} in {}",
                    f.display()
                );
            }
        }
    }
}
