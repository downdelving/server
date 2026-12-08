//! The porter's outbound calls (RFD 0019 M8 steps 2 to 6, M10).
//!
//! The porter calls out only as M8 says: the PLC directory, the DID's PDS's
//! protected-resource metadata, its authorization server's metadata, and
//! that server's PAR, token and revocation endpoints. [`Fetch`] is the one
//! way it does: [`Https`] outside tests, a fake authorization server and PLC
//! directory in them (M17 step 4: "Tests run against a fake authorization
//! server and PLC directory"), so no test touches the network.
//!
//! *HTTPS only, and never a loopback or private address* (M8 step 2; the
//! specification's "Security Considerations": "Care must be taken to prevent
//! harmful fetches due to maliciously crafted URLs, including hostnames
//! which resolve to private or internal IP addresses"). Every URL, the ones
//! a DID document or metadata names included, passes [`check_url`] first:
//! `https`, a DNS name (an address written as the host is refused), no user
//! or password, no fragment. [`Https`] then resolves the name itself and
//! refuses it if any address it resolves to is not public ([`is_public`]),
//! and connects only to the addresses it checked, so a name cannot be
//! rebound between the check and the connection. It follows no redirect,
//! uses no proxy from the environment, sends no cookie, and reads at most
//! [`MAX_BODY`] bytes of any response, within [`TIMEOUT`]. Resolving a name
//! is given [`DNS_TIMEOUT`]: the system's resolver is called on a thread of
//! its own and abandoned past it, so a slow resolver cannot hold a
//! connection's thread (the abandoned lookup ends when the system's does).
//!
//! *Zeroed* (M7): a response's body (a token response holds the tokens),
//! a form built here (the code, the verifier, a token) and a form parsed
//! here ([`Fields`]: the code, a pasted pass) are zeroed when dropped, and
//! are built in buffers sized once, so no partial copy is left behind by a
//! reallocation. `ureq`'s and `rustls`'s own buffers are beyond reach.
//!
//! *Certificates* are checked against the operating system's trusted roots
//! (`rustls-native-certs`), by `rustls` with the `aws-lc-rs` provider, which
//! prefers the post-quantum hybrid key exchange X25519MLKEM768 where the
//! server offers it (RFD 0014 H6: "takes upstream post-quantum hybrids as
//! they arrive"; `rustls` deprecates its `ring` provider for lacking one).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use zeroize::{Zeroize, Zeroizing};

/// The most bytes of a response body the porter reads: 256 KiB, a guess
/// well above any DID document or metadata.
pub const MAX_BODY: u64 = 256 * 1024;

/// How long one outbound request may take, from resolving to the last byte:
/// 15 seconds, a guess.
pub const TIMEOUT: Duration = Duration::from_secs(15);

/// How long resolving one name may take: 5 seconds, a guess.
pub const DNS_TIMEOUT: Duration = Duration::from_secs(5);

/// One response, as much of it as the porter uses.
#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// `Content-Type`, lowercased, without parameters.
    pub content_type: Option<String>,
    /// `DPoP-Nonce`, if the server gave one.
    pub dpop_nonce: Option<String>,
    /// Zeroed when dropped.
    pub body: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A body may hold a token; never shown.
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("content_type", &self.content_type)
            .finish_non_exhaustive()
    }
}

/// Why an outbound request failed, by class only: no URL, no body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    /// The URL is not one the porter calls (see [`check_url`]).
    Refused,
    /// The name resolves to a loopback, private or otherwise non-public
    /// address.
    NotPublic,
    /// Resolving, connecting, TLS, or reading failed, or timed out.
    Failed,
    /// The body is larger than [`MAX_BODY`].
    TooLarge,
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            FetchError::Refused => "url-refused",
            FetchError::NotPublic => "address-not-public",
            FetchError::Failed => "fetch-failed",
            FetchError::TooLarge => "too-large",
        })
    }
}

/// The porter's outbound HTTP.
pub trait Fetch: Send + Sync {
    /// `GET url`, with `Accept: application/json`.
    fn get(&self, url: &str) -> Result<Response, FetchError>;
    /// `POST url` with a form body (`application/x-www-form-urlencoded`)
    /// and a `DPoP` header.
    fn post_form(&self, url: &str, dpop: &str, form: &str) -> Result<Response, FetchError>;
}

/// A URL the porter may call: its origin and the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    /// `https://host` or `https://host:port`, lowercased host.
    pub origin: String,
    /// The host, lowercased.
    pub host: String,
    /// The path and any query, starting with `/`.
    pub rest: String,
}

/// Checks `url` against the porter's rule (see the module's documentation).
pub fn check_url(url: &str) -> Result<Url, FetchError> {
    let rest = url.strip_prefix("https://").ok_or(FetchError::Refused)?;
    if url.contains('#') || url.bytes().any(|b| b <= b' ' || b >= 0x7f) {
        return Err(FetchError::Refused);
    }
    let (authority, path) = match rest.find(['/', '?']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.contains('@') || authority.is_empty() {
        return Err(FetchError::Refused);
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => {
            let port: u16 = p.parse().map_err(|_| FetchError::Refused)?;
            if port == 0 || p.starts_with('0') {
                return Err(FetchError::Refused);
            }
            (h, Some(port))
        }
        None => (authority, None),
    };
    let host = host.to_ascii_lowercase();
    // A DNS name: labels of letters, digits and hyphens, at least two, the
    // last not all digits, so no address is written as a host.
    let labels: Vec<&str> = host.split('.').collect();
    let label_ok = |l: &&str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if host.len() > 253
        || labels.len() < 2
        || !labels.iter().all(label_ok)
        || labels
            .last()
            .is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(FetchError::Refused);
    }
    let path = if path.starts_with('?') {
        format!("/{path}")
    } else {
        path.to_string()
    };
    let origin = match port {
        Some(p) if p != 443 => format!("https://{host}:{p}"),
        _ => format!("https://{host}"),
    };
    Ok(Url {
        origin,
        host,
        rest: path,
    })
}

/// Whether `ip` is a public unicast address: not unspecified, loopback,
/// private, shared (100.64/10), link-local, unique-local, multicast,
/// broadcast, documentation, benchmarking or reserved, and not an IPv4
/// address mapped or translated into IPv6 that is any of those.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_v4(v4);
            }
            let s = v6.segments();
            // NAT64 (64:ff9b::/96): judge the IPv4 address inside.
            if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
                let [a, b] = s[6].to_be_bytes();
                let [c, d] = s[7].to_be_bytes();
                return is_public_v4(Ipv4Addr::new(a, b, c, d));
            }
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link-local
                || (s[0] & 0xffc0) == 0xfec0 // site-local, deprecated
                || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
                || (s[0] == 0x2001 && s[1] < 0x0200) // IETF protocol assignments
                || s[0] == 0x0100 && s[1..4] == [0, 0, 0] // discard-only
                || (s[0] == 0 && s[1..6] == [0, 0, 0, 0, 0])) // IPv4-compatible, deprecated
        }
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        || a == 0
        || (a == 100 && (64..128).contains(&b)) // shared address space
        || (a == 192 && b == 0 && c == 0) // IETF protocol assignments
        || (a == 198 && (b == 18 || b == 19)) // benchmarking
        || a >= 240) // reserved
}

/// Runs `lookup` on a thread of its own, and gives up on it after
/// `timeout`.
fn within<F>(lookup: F, timeout: Duration) -> Result<Vec<SocketAddr>, FetchError>
where
    F: FnOnce() -> std::io::Result<Vec<SocketAddr>> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("porter-dns".into())
        .spawn(move || {
            let _ = tx.send(lookup());
        })
        .map_err(|_| FetchError::Failed)?;
    match rx.recv_timeout(timeout) {
        Ok(Ok(addrs)) => Ok(addrs),
        _ => Err(FetchError::Failed),
    }
}

/// Resolves `host:port` within [`DNS_TIMEOUT`], and keeps it only if every
/// address is public.
fn resolve_public(host: &str, port: u16) -> Result<Vec<SocketAddr>, FetchError> {
    let host = host.to_string();
    check_public(within(
        move || Ok((host.as_str(), port).to_socket_addrs()?.collect()),
        DNS_TIMEOUT,
    )?)
}

/// `addrs`, if there are any and every one is public.
fn check_public(addrs: Vec<SocketAddr>) -> Result<Vec<SocketAddr>, FetchError> {
    if addrs.is_empty() {
        return Err(FetchError::Failed);
    }
    if !addrs.iter().all(|a| is_public(a.ip())) {
        return Err(FetchError::NotPublic);
    }
    Ok(addrs)
}

/// The resolver [`Https`] gives `ureq`: it resolves as [`resolve_public`]
/// does, so the addresses checked are the ones connected to.
#[derive(Debug)]
struct PublicResolver;

impl ureq::unversioned::resolver::Resolver for PublicResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let host = uri.host().ok_or(ureq::Error::HostNotFound)?;
        let port = uri.port_u16().unwrap_or(443);
        let addrs = resolve_public(host, port).map_err(|e| match e {
            FetchError::NotPublic => ureq::Error::Io(std::io::Error::other("address-not-public")),
            _ => ureq::Error::HostNotFound,
        })?;
        let mut out = self.empty();
        for a in addrs.into_iter().take(16) {
            out.push(a);
        }
        Ok(out)
    }
}

/// Outbound HTTPS, for use outside tests (see the module's documentation).
pub struct Https {
    agent: ureq::Agent,
}

impl Https {
    /// An agent with the porter's rules, trusting the operating system's
    /// roots. Fails if none can be loaded.
    pub fn new() -> Result<Https, String> {
        let loaded = rustls_native_certs::load_native_certs();
        let roots: Vec<ureq::tls::Certificate<'static>> = loaded
            .certs
            .iter()
            .map(|c| ureq::tls::Certificate::from_der(c.as_ref()).to_owned())
            .collect();
        if roots.is_empty() {
            return Err("no trusted root certificates could be loaded from the system".into());
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            .root_certs(ureq::tls::RootCerts::Specific(Arc::new(roots)))
            .unversioned_rustls_crypto_provider(provider)
            .build();
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .proxy(None)
            .timeout_global(Some(TIMEOUT))
            .user_agent("downdelving-porter")
            .tls_config(tls)
            .build();
        let agent = ureq::Agent::with_parts(
            config,
            ureq::unversioned::transport::DefaultConnector::new(),
            PublicResolver,
        );
        Ok(Https { agent })
    }

    fn finish(
        result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<Response, FetchError> {
        let mut res = result.map_err(|e| match e {
            ureq::Error::Io(io) if io.to_string() == "address-not-public" => FetchError::NotPublic,
            _ => FetchError::Failed,
        })?;
        let header = |name: &str| {
            res.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        let content_type = header("content-type").map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        });
        let dpop_nonce = header("dpop-nonce");
        let status = res.status().as_u16();
        let body = Zeroizing::new(
            res.body_mut()
                .with_config()
                .limit(MAX_BODY)
                .read_to_vec()
                .map_err(|e| match e {
                    ureq::Error::BodyExceedsLimit(_) => FetchError::TooLarge,
                    _ => FetchError::Failed,
                })?,
        );
        Ok(Response {
            status,
            content_type,
            dpop_nonce,
            body,
        })
    }
}

impl Fetch for Https {
    fn get(&self, url: &str) -> Result<Response, FetchError> {
        check_url(url)?;
        Https::finish(
            self.agent
                .get(url)
                .header("Accept", "application/json")
                .call(),
        )
    }

    fn post_form(&self, url: &str, dpop: &str, form: &str) -> Result<Response, FetchError> {
        check_url(url)?;
        Https::finish(
            self.agent
                .post(url)
                .header("Accept", "application/json")
                .header("Content-Type", "application/x-www-form-urlencoded")
                .header("DPoP", dpop)
                .send(form.as_bytes()),
        )
    }
}

/// `text` percent-encoded for a form or query value (RFC 3986's unreserved
/// characters are left as they are).
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    encode_into(&mut out, text);
    out
}

fn encode_into(out: &mut String, text: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 15)]));
        }
    }
}

/// A form or query string from pairs, in one buffer sized once and zeroed
/// when dropped: a form may hold a code, a verifier or a token.
pub fn form(pairs: &[(&str, &str)]) -> Zeroizing<String> {
    let size = pairs.iter().map(|(k, v)| 3 * (k.len() + v.len()) + 2).sum();
    let mut out = Zeroizing::new(String::with_capacity(size));
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        encode_into(&mut out, k);
        out.push('=');
        encode_into(&mut out, v);
    }
    out
}

/// A parsed form or query, its names and values zeroed when dropped.
pub struct Fields(Vec<(String, String)>);

impl Drop for Fields {
    fn drop(&mut self) {
        for (k, v) in &mut self.0 {
            k.zeroize();
            v.zeroize();
        }
    }
}

impl Fields {
    /// Parses `text` (see [`parse_form`]).
    pub fn parse(text: &str) -> Option<Fields> {
        parse_form(text).map(Fields)
    }

    /// The one value of `name`; `None` if absent or given twice.
    pub fn one(&self, name: &str) -> Option<&str> {
        let mut found = self.0.iter().filter(|(k, _)| k == name);
        match (found.next(), found.next()) {
            (Some((_, v)), None) => Some(v.as_str()),
            _ => None,
        }
    }

    /// Every value of `name`.
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.0
            .iter()
            .filter(move |(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Decodes a form or query string (`application/x-www-form-urlencoded`):
/// `None` if any part is not valid percent-encoded UTF-8. Each part is
/// decoded into a buffer sized once; one that fails is zeroed.
pub fn parse_form(text: &str) -> Option<Vec<(String, String)>> {
    let decode = |s: &str| -> Option<String> {
        let mut out = Zeroizing::new(Vec::with_capacity(s.len()));
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'+' => out.push(b' '),
                b'%' => {
                    let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
                    out.push(u8::from_str_radix(hex, 16).ok()?);
                    i += 2;
                }
                c => out.push(c),
            }
            i += 1;
        }
        std::str::from_utf8(&out).ok()?;
        // Moved out, not copied: the checked bytes become the String.
        String::from_utf8(std::mem::take(&mut *out)).ok()
    };
    if text.is_empty() {
        return Some(Vec::new());
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for pair in text.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match (decode(k), decode(v)) {
            (Some(k), Some(v)) => out.push((k, v)),
            (k, v) => {
                for mut x in k
                    .into_iter()
                    .chain(v)
                    .chain(out.into_iter().flat_map(|(a, b)| [a, b]))
                {
                    x.zeroize();
                }
                return None;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_urls_naming_a_dns_host() {
        let ok = check_url("https://Bsky.Social/oauth/par").unwrap();
        assert_eq!(ok.origin, "https://bsky.social");
        assert_eq!(ok.rest, "/oauth/par");
        assert_eq!(
            check_url("https://pds.example.com:8443").unwrap().origin,
            "https://pds.example.com:8443"
        );
        assert_eq!(
            check_url("https://plc.directory/did:plc:abc").unwrap().rest,
            "/did:plc:abc"
        );
        for bad in [
            "http://bsky.social/",
            "https://127.0.0.1/",
            "https://10.0.0.1/",
            "https://[::1]/",
            "https://localhost/",
            "https://user@bsky.social/",
            "https://user:pw@bsky.social/",
            "https://bsky.social/#frag",
            "https://bsky.social:0/",
            "https://bsky.social:99999/",
            "https:///path",
            "https://bsky..social/",
            "https://-bsky.social/",
            "https://bsky.social /",
            "https://1.2.3.4/",
            "https://0x7f.1/",
            "ftp://bsky.social/",
            "",
        ] {
            assert_eq!(check_url(bad), Err(FetchError::Refused), "{bad}");
        }
    }

    #[test]
    fn loopback_private_and_reserved_addresses_are_not_public() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "0.1.2.3",
            "224.0.0.1",
            "255.255.255.255",
            "192.0.2.1",
            "198.18.0.1",
            "240.0.0.1",
            "::",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2001:db8::1",
            "::127.0.0.1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "151.101.1.1",
            "2606:4700::1111",
            "::ffff:1.1.1.1",
            "64:ff9b::101:101",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_name_resolving_to_loopback_is_refused_before_any_connection() {
        // `localhost` resolves without the network, to loopback only.
        assert_eq!(resolve_public("localhost", 443), Err(FetchError::NotPublic));
        // A private or mixed answer, as a hostile resolver might give.
        for addrs in [
            vec!["10.0.0.1:443"],
            vec!["192.168.1.2:443"],
            vec!["1.1.1.1:443", "127.0.0.1:443"],
            vec![],
        ] {
            let addrs: Vec<SocketAddr> = addrs.iter().map(|a| a.parse().unwrap()).collect();
            assert!(check_public(addrs).is_err());
        }
    }

    /// The real client goes through [`PublicResolver`]: through the trait
    /// as `ureq` calls it, and through the agent itself, which refuses a
    /// name resolving to loopback before connecting. No network: `localhost`
    /// resolves locally, and nothing is connected to. (`localhost` alone is
    /// also refused by [`check_url`], so the agent is called directly.)
    #[test]
    fn the_https_client_refuses_a_name_resolving_to_loopback() {
        use ureq::unversioned::resolver::Resolver;
        let uri: ureq::http::Uri = "https://localhost:443/".parse().unwrap();
        let config = ureq::Agent::config_builder().build();
        let r = PublicResolver.resolve(&uri, &config, Default::default());
        assert!(r.is_err());

        let https = Https::new().unwrap();
        for url in ["https://localhost/", "https://localhost:8443/x"] {
            assert_eq!(
                Https::finish(https.agent.get(url).call()),
                Err(FetchError::NotPublic),
                "{url}"
            );
        }
    }

    #[test]
    fn a_slow_resolver_is_abandoned() {
        let start = std::time::Instant::now();
        let slow = within(
            || {
                std::thread::sleep(Duration::from_secs(3));
                Ok(vec!["1.1.1.1:443".parse().unwrap()])
            },
            Duration::from_millis(100),
        );
        assert_eq!(slow, Err(FetchError::Failed));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn forms_round_trip() {
        let f = form(&[
            ("redirect_uri", "http://127.0.0.1:8790/callback"),
            ("a b", "c&d=é"),
        ]);
        assert_eq!(
            *f,
            "redirect_uri=http%3A%2F%2F127.0.0.1%3A8790%2Fcallback&a%20b=c%26d%3D%C3%A9"
        );
        assert_eq!(
            parse_form(&f).unwrap(),
            vec![
                (
                    "redirect_uri".into(),
                    "http://127.0.0.1:8790/callback".into()
                ),
                ("a b".into(), "c&d=é".into())
            ]
        );
        assert_eq!(
            parse_form("x=a+b&y").unwrap(),
            vec![("x".into(), "a b".into()), ("y".into(), "".into())]
        );
        assert!(parse_form("x=%zz").is_none());
        assert!(parse_form("x=%ff").is_none());
        assert!(parse_form("x=%4").is_none());
        let f = Fields::parse("a=1&b=2&b=3").unwrap();
        assert_eq!(f.one("a"), Some("1"));
        assert_eq!(f.one("b"), None);
        assert_eq!(f.all("b").collect::<Vec<_>>(), vec!["2", "3"]);
    }
}
