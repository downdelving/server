//! The porter's HTTP, on loopback only (RFD 0019 M9, M10).
//!
//! A deliberately small HTTP/1.1 server: one request a connection, then
//! `Connection: close`; a request head of at most [`MAX_HEAD`] bytes and a
//! body of at most [`MAX_BODY`], given by `Content-Length` (chunked bodies
//! are refused); `GET` and `POST` only. That is all the porter's four pages
//! need, and a browser on the same machine is its only client, so no HTTP
//! library is linked for it (the pull request that added this weighs
//! `hyper`, which would bring a dozen crates for features the porter
//! refuses).
//!
//! *Zeroed* (M7). A request's head and body are read into one buffer of
//! the porter's own, never a `BufReader`'s, and that buffer, the parsed
//! request's every field (the query holds the code at `/callback`, the body
//! a pass at `/revoke`, a header the cookies) and a response's body and
//! headers (a new pass, a cookie) are zeroed when dropped. The kernel's
//! socket buffers are beyond the porter's reach.
//!
//! *Every response* (M9) carries `Cache-Control: no-store`, a content
//! security policy that loads nothing at all (`default-src 'none'`, with
//! the page's own inline style alone allowed, and no framing),
//! [`REFERRER_POLICY`], and `X-Content-Type-Options: nosniff`.
//!
//! *The referrer policy is `same-origin`, not `no-referrer`.* With it, a
//! `Referer` is sent only to the porter itself, so the callback's URL (its
//! `state` and code) is never sent to another origin, which is what M9
//! needs. `no-referrer` would also do that, but it breaks every form: the
//! Fetch standard ("append a request `Origin` header") serializes the
//! `Origin` of a request whose method is neither `GET` nor `HEAD` as `null`
//! when its referrer policy is `no-referrer`, even for a same-origin
//! request. So under `no-referrer` a real browser sends `Origin: null` with
//! every `POST`, and the porter's `Origin` check (`crate::porter`), which
//! refuses `null`, refuses its own forms. Under `same-origin` a same-origin
//! `POST` carries its true origin, and a cross-origin one still gets
//! `null`.

use std::io::{self, Read, Write};

use zeroize::{Zeroize, Zeroizing};

/// The largest request head the porter reads.
pub const MAX_HEAD: usize = 8 * 1024;

/// The largest request body the porter reads: its forms are small.
pub const MAX_BODY: usize = 8 * 1024;

/// One request.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub path: String,
    /// The query, without `?`; empty if none.
    pub query: String,
    /// Header names lowercased, in order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Drop for Request {
    fn drop(&mut self) {
        self.method.zeroize();
        self.path.zeroize();
        self.query.zeroize();
        for (n, v) in &mut self.headers {
            n.zeroize();
            v.zeroize();
        }
        self.body.zeroize();
    }
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The query or body may hold a code or a pass.
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Request {
    /// The one value of header `name`; `None` if absent or given twice.
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut found = self.headers.iter().filter(|(n, _)| n == name);
        match (found.next(), found.next()) {
            (Some((_, v)), None) => Some(v.as_str()),
            _ => None,
        }
    }

    /// The value of cookie `name`, if sent once.
    pub fn cookie(&self, name: &str) -> Option<&str> {
        let mut found = self
            .headers
            .iter()
            .filter(|(n, _)| n == "cookie")
            .flat_map(|(_, v)| v.split(';'))
            .filter_map(|c| c.trim().split_once('='))
            .filter(|(k, _)| *k == name);
        match (found.next(), found.next()) {
            (Some((_, v)), None) => Some(v),
            _ => None,
        }
    }
}

/// Why a request could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// Closed, timed out or failed before a whole request came.
    Io,
    /// Not a request the porter takes.
    Malformed,
    /// Larger than the porter reads.
    TooLarge,
}

/// Where the head ends in `buf`: just past its first empty line (`\r\n` or
/// a bare `\n`).
fn head_end(buf: &[u8]) -> Option<usize> {
    (0..buf.len()).find_map(|i| match (buf[i], buf.get(i + 1), buf.get(i + 2)) {
        (b'\n', Some(b'\n'), _) => Some(i + 2),
        (b'\n', Some(b'\r'), Some(b'\n')) => Some(i + 3),
        _ => None,
    })
}

/// Reads one request from `stream`, into a buffer of the porter's own,
/// zeroed when dropped, that never grows past its first allocation.
pub fn read_request(mut stream: impl Read) -> Result<Request, ReadError> {
    let mut buf = Zeroizing::new(Vec::with_capacity(MAX_HEAD + MAX_BODY + 1));
    let mut chunk = Zeroizing::new([0u8; 1024]);
    let end = loop {
        if let Some(end) = head_end(&buf) {
            break end;
        }
        if buf.len() > MAX_HEAD {
            return Err(ReadError::TooLarge);
        }
        let room = (MAX_HEAD + 1 - buf.len().min(MAX_HEAD + 1)).clamp(1, chunk.len());
        let n = stream.read(&mut chunk[..room]).map_err(|_| ReadError::Io)?;
        if n == 0 {
            return Err(ReadError::Io);
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    if end > MAX_HEAD {
        return Err(ReadError::TooLarge);
    }
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| ReadError::Malformed)?;
    let mut lines = head
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .take_while(|l| !l.is_empty());
    let first = lines.next().ok_or(ReadError::Malformed)?;
    let mut parts = first.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(ReadError::Malformed);
    };
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(ReadError::Malformed);
    }
    if method != "GET" && method != "POST" {
        return Err(ReadError::Malformed);
    }
    if !target.starts_with('/') {
        return Err(ReadError::Malformed);
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut req = Request {
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        headers: Vec::new(),
        body: Vec::new(),
    };
    for l in lines {
        let (name, value) = l.split_once(':').ok_or(ReadError::Malformed)?;
        if name.is_empty() || name.bytes().any(|b| b <= b' ') {
            return Err(ReadError::Malformed);
        }
        req.headers
            .push((name.to_ascii_lowercase(), value.trim().to_string()));
    }
    if req.headers.iter().any(|(n, _)| n == "transfer-encoding") {
        return Err(ReadError::Malformed);
    }
    let lengths = req
        .headers
        .iter()
        .filter(|(n, _)| n == "content-length")
        .count();
    let length = match (lengths, req.header("content-length")) {
        (0, _) => 0,
        (1, Some(v)) => v.parse::<usize>().map_err(|_| ReadError::Malformed)?,
        _ => return Err(ReadError::Malformed),
    };
    if length > MAX_BODY {
        return Err(ReadError::TooLarge);
    }
    // What came after the head is the body's start. Zeroed on every exit
    // until it is moved into the request.
    let mut body = Zeroizing::new(Vec::with_capacity(length));
    body.extend_from_slice(&buf[end..buf.len().min(end + length)]);
    while body.len() < length {
        let room = (length - body.len()).min(chunk.len());
        let n = stream.read(&mut chunk[..room]).map_err(|_| ReadError::Io)?;
        if n == 0 {
            return Err(ReadError::Io);
        }
        body.extend_from_slice(&chunk[..n]);
    }
    req.body = std::mem::take(&mut *body);
    Ok(req)
}

/// One response. Its body and headers are zeroed when it is dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// Extra headers: `Location`, `Set-Cookie`.
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

impl Drop for Response {
    fn drop(&mut self) {
        for (_, v) in &mut self.headers {
            v.zeroize();
        }
        self.body.zeroize();
    }
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl Response {
    /// An HTML page.
    pub fn page(status: u16, body: String) -> Response {
        Response {
            status,
            headers: Vec::new(),
            body,
        }
    }

    /// A plain refusal, before any page (a wrong `Host`, a malformed
    /// request).
    pub fn plain(status: u16, text: &str) -> Response {
        Response {
            status,
            headers: vec![("Content-Type", "text/plain; charset=utf-8".into())],
            body: format!("{text}\n"),
        }
    }

    /// A `303 See Other` to `location`.
    pub fn see_other(location: String) -> Response {
        Response {
            status: 303,
            headers: vec![("Location", location)],
            body: String::new(),
        }
    }

    /// Adds a header.
    pub fn with(mut self, name: &'static str, value: String) -> Response {
        self.headers.push((name, value));
        self
    }

    /// The header `name`'s value, if set.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        303 => "See Other",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

/// The referrer policy of every response: `same-origin` (see the module's
/// documentation; `no-referrer` makes browsers send `Origin: null` with the
/// porter's own forms).
pub const REFERRER_POLICY: &str = "same-origin";

/// The content security policy of every response (see the module's
/// documentation).
pub const CSP: &str =
    "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; frame-ancestors 'none'";

/// Writes `res` to `stream`, with the headers every response carries.
pub fn write_response(mut stream: impl Write, res: &Response) -> io::Result<()> {
    // The head may hold a cookie: one buffer, sized once, zeroed after.
    let size = 512
        + CSP.len()
        + res
            .headers
            .iter()
            .map(|(n, v)| n.len() + v.len() + 4)
            .sum::<usize>();
    let mut head = Zeroizing::new(String::with_capacity(size));
    head.push_str(&format!(
        "HTTP/1.1 {} {}\r\n",
        res.status,
        reason(res.status)
    ));
    if !res.headers.iter().any(|(n, _)| *n == "Content-Type") {
        head.push_str("Content-Type: text/html; charset=utf-8\r\n");
    }
    for (n, v) in &res.headers {
        head.push_str(n);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nCache-Control: no-store\r\nPragma: no-cache\r\nContent-Security-Policy: {CSP}\r\nReferrer-Policy: {REFERRER_POLICY}\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n",
        res.body.len()
    ));
    stream.write_all(head.as_bytes())?;
    stream.write_all(res.body.as_bytes())?;
    stream.flush()
}

/// `text` escaped for HTML text and attribute values.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 6);
    escape_into(&mut out, text);
    out
}

/// Appends `text`, escaped, to `out`; for a page holding a secret, whose
/// buffer is sized once and zeroed (`crate::pages::issued`).
pub fn escape_into(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(raw: &str) -> Result<Request, ReadError> {
        read_request(raw.as_bytes())
    }

    #[test]
    fn a_get_and_a_post_are_read() {
        let r = read("GET /callback?state=a&code=b HTTP/1.1\r\nHost: 127.0.0.1:8790\r\nCookie: x=1; dd=abc\r\n\r\n").unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.path, "/callback");
        assert_eq!(r.query, "state=a&code=b");
        assert_eq!(r.header("host"), Some("127.0.0.1:8790"));
        assert_eq!(r.cookie("dd"), Some("abc"));
        assert!(!format!("{r:?}").contains("code=b"));

        let r = read("POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\n\r\nd=xyz").unwrap();
        assert_eq!(r.body, b"d=xyz");
    }

    /// A reader that gives one byte a call, as a slow client sends.
    struct Trickle<'a>(&'a [u8]);
    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Some((&b, rest)) = self.0.split_first() else {
                return Ok(0);
            };
            buf[0] = b;
            self.0 = rest;
            Ok(1)
        }
    }

    #[test]
    fn a_request_in_pieces_is_read_whole_and_no_further() {
        let raw = b"POST /revoke HTTP/1.1\r\nHost: h\r\nContent-Length: 6\r\n\r\npass=xEXTRA";
        let r = read_request(Trickle(raw)).unwrap();
        assert_eq!(r.body, b"pass=x");
        assert_eq!(r.path, "/revoke");
    }

    #[test]
    fn what_the_porter_does_not_take_is_refused() {
        for raw in [
            "PUT / HTTP/1.1\r\n\r\n",
            "GET http://evil/ HTTP/1.1\r\n\r\n",
            "GET / HTTP/2\r\n\r\n",
            "GET /  HTTP/1.1\r\n\r\n",
            "GET / HTTP/1.1\r\nBad Header: x\r\n\r\n",
            "GET / HTTP/1.1\r\nNoColon\r\n\r\n",
            "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
            "POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\nx",
            "POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
        ] {
            assert_eq!(read(raw), Err(ReadError::Malformed), "{raw:?}");
        }
        assert_eq!(read("GET / HTTP/1.1\r\n"), Err(ReadError::Io));
        assert_eq!(
            read("POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\nshort"),
            Err(ReadError::Io)
        );
        let long = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD));
        assert_eq!(read(&long), Err(ReadError::TooLarge));
        let big = format!(
            "POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY + 1
        );
        assert_eq!(read(&big), Err(ReadError::TooLarge));
    }

    #[test]
    fn a_header_or_cookie_given_twice_counts_as_none() {
        let r =
            read("GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\nCookie: dd=1\r\nCookie: dd=2\r\n\r\n")
                .unwrap();
        assert_eq!(r.header("host"), None);
        assert_eq!(r.cookie("dd"), None);
    }

    #[test]
    fn every_response_is_no_store_and_loads_nothing() {
        let mut out = Vec::new();
        write_response(&mut out, &Response::page(200, "<p>hi</p>".into())).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
        for h in [
            "Cache-Control: no-store",
            "Content-Security-Policy: default-src 'none'",
            "Connection: close",
            "Content-Length: 9",
        ] {
            assert!(text.contains(h), "{h}");
        }
    }

    /// Pinned, so nobody "tightens" it back to `no-referrer`. The Fetch
    /// standard, "append a request `Origin` header": for a request whose
    /// method is neither `GET` nor `HEAD`, a referrer policy of
    /// `no-referrer` sets the serialized origin to `null`, even for a
    /// same-origin request. A browser would then send `Origin: null` with
    /// every form on the porter's pages, and the porter refuses `null`
    /// (M9), so no form would work. `same-origin` keeps the true origin on
    /// a same-origin `POST`, and still sends no `Referer` (so not the
    /// callback's URL) to any other origin.
    #[test]
    fn the_referrer_policy_is_same_origin_so_forms_carry_their_origin() {
        assert_eq!(REFERRER_POLICY, "same-origin");
        let mut out = Vec::new();
        write_response(&mut out, &Response::page(200, String::new())).unwrap();
        let text = String::from_utf8(out).unwrap();
        let policies: Vec<&str> = text
            .lines()
            .filter(|l| l.to_ascii_lowercase().starts_with("referrer-policy:"))
            .collect();
        assert_eq!(policies, vec!["Referrer-Policy: same-origin"]);
    }

    #[test]
    fn escaping() {
        assert_eq!(
            escape("<a href=\"x\">'&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
    }
}
