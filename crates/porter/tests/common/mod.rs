//! Fakes for the porter's tests (RFD 0019 M17 step 4: "Tests run against a
//! fake authorization server and PLC directory"): a provider that is a PLC
//! directory, a PDS and an authorization server in one, behind the porter's
//! `Fetch`; a fake of the server's interface on its Unix socket; a browser
//! that speaks HTTP/1.1 to the porter on loopback; and a snapshot writer.
//!
//! Nothing here touches the network beyond loopback, uses a real DID or
//! account, or signs in anywhere.

#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use downdelving_porter::fetch::{Fetch, FetchError, Response, form, parse_form};
use downdelving_porter::jose::challenge;
use downdelving_porter::log::Log;
use downdelving_porter::porter::{Porter, Settings, start_sweeper};
use downdelving_porter::secret::{base64url_decode, pass_tag, sha256_hex};
use downdelving_porter::serve;
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use serde_json::{Value, json};

pub const DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";
pub const OTHER: &str = "did:plc:zyxwvutsrqponmlkjihgfedc";
pub const UNLISTED: &str = "did:plc:qqqqqqqqqqqqqqqqqqqqqqqq";
pub const PLC: &str = "https://plc.test";
pub const PDS: &str = "https://pds.test";
pub const ISSUER: &str = "https://auth.test";
pub const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
pub const TERMS: &str = "# Terms, version 1\n\n3. Who is bound.\n4. **Operators, be warned** (the project owner's words): \"a warning\".\n5. What is refused.\n";
pub const T0: u64 = 1_765_000_000;

// ---------------------------------------------------------------- provider

/// How the fake provider misbehaves, if at all.
#[derive(Clone, Default)]
pub struct Quirks {
    /// Replaces the token response's `sub`.
    pub sub: Option<String>,
    /// Replaces the token response's `scope` (`Some(None)` removes it).
    pub scope: Option<Option<String>>,
    /// Replaces `token_type`.
    pub token_type: Option<String>,
    /// Issues no refresh token.
    pub no_refresh: bool,
    /// Advertises no revocation endpoint.
    pub no_revocation: bool,
    /// The revocation endpoint answers 500.
    pub revocation_fails: bool,
    /// Edits the authorization server's metadata.
    pub meta: Option<fn(&mut Value)>,
    /// Edits the PDS's protected-resource metadata.
    pub resource: Option<fn(&mut Value)>,
    /// Edits the DID document.
    pub doc: Option<fn(&mut Value)>,
    /// The PAR endpoint answers 400.
    pub par_fails: bool,
    /// The token endpoint answers with tokens but no `DPoP-Nonce`.
    pub token_no_nonce: bool,
    /// The token endpoint answers with tokens and this status.
    pub token_status: Option<u16>,
}

#[derive(Clone)]
pub struct Par {
    pub form: HashMap<String, String>,
    pub jwk: Value,
}

#[derive(Default)]
pub struct ProviderState {
    pub quirks: Quirks,
    /// DID to PDS origin (the PLC directory).
    pub dids: HashMap<String, String>,
    /// PDS origin to issuer.
    pub issuers: HashMap<String, String>,
    pub nonce: u64,
    pub pars: HashMap<String, Par>,
    pub codes: HashMap<String, (Par, String)>,
    /// Every URL called, in order.
    pub calls: Vec<String>,
    /// Every token revoked, with its hint.
    pub revoked: Vec<(String, String)>,
    /// Every secret the provider handed out: codes, tokens, request URIs.
    pub secrets: Vec<String>,
    /// Every `state` it was sent.
    pub states: Vec<String>,
    pub counter: u64,
}

#[derive(Clone, Default)]
pub struct Provider(pub Arc<Mutex<ProviderState>>);

fn json_res(status: u16, v: Value, nonce: Option<String>) -> Response {
    Response {
        status,
        content_type: Some("application/json".into()),
        dpop_nonce: nonce,
        body: v.to_string().into_bytes().into(),
    }
}

impl Provider {
    pub fn new() -> Provider {
        let p = Provider::default();
        {
            let mut s = p.0.lock().unwrap();
            s.dids.insert(DID.into(), PDS.into());
            s.dids.insert(OTHER.into(), PDS.into());
            s.dids.insert(UNLISTED.into(), PDS.into());
            s.issuers.insert(PDS.into(), ISSUER.into());
            s.issuers
                .insert("https://pds2.test".into(), "https://auth2.test".into());
            s.nonce = 1;
        }
        p
    }

    pub fn quirks(&self, q: Quirks) {
        self.0.lock().unwrap().quirks = q;
    }

    pub fn state(&self) -> std::sync::MutexGuard<'_, ProviderState> {
        self.0.lock().unwrap()
    }

    /// The visitor consents at the authorization endpoint: the callback's
    /// query, as the provider would redirect with it.
    pub fn authorize(&self, location: &str) -> String {
        let (endpoint, query) = location.split_once('?').unwrap();
        assert_eq!(endpoint, format!("{ISSUER}/oauth/authorize"));
        let q: HashMap<String, String> = parse_form(query).unwrap().into_iter().collect();
        let mut s = self.state();
        let par = s.pars.remove(&q["request_uri"]).expect("a pushed request");
        assert_eq!(q["client_id"], par.form["client_id"]);
        s.counter += 1;
        let code = format!("code-secret-{}", s.counter);
        s.secrets.push(code.clone());
        let state = par.form["state"].clone();
        s.codes.insert(code.clone(), (par, DID.to_string()));
        form(&[("state", &state), ("iss", ISSUER), ("code", &code)]).to_string()
    }

    fn doc(&self, did: &str) -> Option<Value> {
        let s = self.state();
        let pds = s.dids.get(did)?;
        let mut doc = json!({
            "id": did,
            "alsoKnownAs": ["at://someone.test"],
            "service": [{
                "id": "#atproto_pds",
                "type": "AtprotoPersonalDataServer",
                "serviceEndpoint": pds,
            }],
        });
        if let Some(f) = s.quirks.doc {
            f(&mut doc);
        }
        Some(doc)
    }

    fn meta(&self, issuer: &str) -> Value {
        let s = self.state();
        let mut m = json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/oauth/authorize"),
            "token_endpoint": format!("{issuer}/oauth/token"),
            "pushed_authorization_request_endpoint": format!("{issuer}/oauth/par"),
            "revocation_endpoint": format!("{issuer}/oauth/revoke"),
            "dpop_signing_alg_values_supported": ["ES256"],
            "scopes_supported": ["atproto", "transition:generic"],
            "code_challenge_methods_supported": ["S256"],
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "token_endpoint_auth_methods_supported": ["none", "private_key_jwt"],
            "authorization_response_iss_parameter_supported": true,
            "require_pushed_authorization_requests": true,
            "client_id_metadata_document_supported": true,
        });
        if s.quirks.no_revocation {
            m.as_object_mut().unwrap().remove("revocation_endpoint");
        }
        if let Some(f) = s.quirks.meta {
            f(&mut m);
        }
        m
    }

    /// Checks a DPoP proof as an authorization server would: its signature
    /// under its own key, `htm`, `htu` and the current nonce. The key's JWK
    /// if it holds, or the response to give.
    fn check_dpop(&self, url: &str, dpop: &str) -> Result<Value, Response> {
        let parts: Vec<&str> = dpop.split('.').collect();
        assert_eq!(parts.len(), 3);
        let header: Value = serde_json::from_slice(&base64url_decode(parts[0]).unwrap()).unwrap();
        let claims: Value = serde_json::from_slice(&base64url_decode(parts[1]).unwrap()).unwrap();
        assert_eq!(header["typ"], "dpop+jwt");
        assert_eq!(header["alg"], "ES256");
        let jwk = header["jwk"].clone();
        assert!(jwk.get("d").is_none());
        let mut point = vec![4u8];
        point.extend(base64url_decode(jwk["x"].as_str().unwrap()).unwrap());
        point.extend(base64url_decode(jwk["y"].as_str().unwrap()).unwrap());
        let vk = VerifyingKey::from_sec1_bytes(&point).unwrap();
        let sig = Signature::from_slice(&base64url_decode(parts[2]).unwrap()).unwrap();
        vk.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig)
            .expect("the proof verifies");
        assert_eq!(claims["htm"], "POST");
        assert_eq!(claims["htu"], url);
        assert!(claims["jti"].as_str().is_some_and(|j| j.len() >= 32));
        let mut s = self.state();
        let nonce = format!("nonce-{}", s.nonce);
        if claims["nonce"].as_str() != Some(nonce.as_str()) {
            // Rotate now and then, as servers do.
            s.nonce += 1;
            let nonce = format!("nonce-{}", s.nonce);
            return Err(json_res(
                400,
                json!({ "error": "use_dpop_nonce" }),
                Some(nonce),
            ));
        }
        Ok(jwk)
    }
}

impl Fetch for Provider {
    fn get(&self, url: &str) -> Result<Response, FetchError> {
        self.state().calls.push(format!("GET {url}"));
        if let Some(did) = url.strip_prefix(&format!("{PLC}/")) {
            return Ok(match self.doc(did) {
                Some(doc) => json_res(200, doc, None),
                None => json_res(404, json!({"message": "DID not registered"}), None),
            });
        }
        let pds_meta = "/.well-known/oauth-protected-resource";
        if let Some(pds) = url.strip_suffix(pds_meta) {
            let s = self.state();
            let issuer = s.issuers.get(pds).cloned();
            let quirk = s.quirks.resource;
            drop(s);
            let Some(issuer) = issuer else {
                return Ok(json_res(404, json!({}), None));
            };
            let mut v = json!({ "resource": pds, "authorization_servers": [issuer] });
            if let Some(f) = quirk {
                f(&mut v);
            }
            return Ok(json_res(200, v, None));
        }
        if let Some(issuer) = url.strip_suffix("/.well-known/oauth-authorization-server") {
            return Ok(json_res(200, self.meta(issuer), None));
        }
        Ok(json_res(404, json!({}), None))
    }

    fn post_form(&self, url: &str, dpop: &str, body: &str) -> Result<Response, FetchError> {
        self.state().calls.push(format!("POST {url}"));
        let jwk = match self.check_dpop(url, dpop) {
            Ok(j) => j,
            Err(res) => return Ok(res),
        };
        let f: HashMap<String, String> = parse_form(body).unwrap().into_iter().collect();
        let mut s = self.state();
        let nonce = Some(format!("nonce-{}", s.nonce));
        let issuer = url.split("/oauth/").next().unwrap().to_string();
        match url.strip_prefix(&issuer).unwrap() {
            "/oauth/par" => {
                if s.quirks.par_fails {
                    return Ok(json_res(400, json!({"error": "invalid_request"}), nonce));
                }
                s.counter += 1;
                let uri = format!("urn:ietf:params:oauth:request_uri:req-{}", s.counter);
                s.secrets.push(uri.clone());
                s.states.push(f["state"].clone());
                s.pars.insert(uri.clone(), Par { form: f, jwk });
                Ok(json_res(
                    201,
                    json!({ "request_uri": uri, "expires_in": 299 }),
                    nonce,
                ))
            }
            "/oauth/token" => {
                let Some((par, sub)) = s.codes.remove(&f["code"]) else {
                    return Ok(json_res(400, json!({"error": "invalid_grant"}), nonce));
                };
                // PKCE, the redirect, the client and the key all match.
                assert_eq!(f["grant_type"], "authorization_code");
                assert_eq!(challenge(&f["code_verifier"]), par.form["code_challenge"]);
                assert_eq!(f["redirect_uri"], par.form["redirect_uri"]);
                assert_eq!(f["client_id"], par.form["client_id"]);
                assert_eq!(jwk, par.jwk, "the same DPoP key as the PAR");
                s.counter += 1;
                let n = s.counter;
                let access = format!("access-secret-{n}");
                let refresh = format!("refresh-secret-{n}");
                s.secrets.push(access.clone());
                s.secrets.push(refresh.clone());
                let q = s.quirks.clone();
                let mut v = json!({
                    "access_token": access,
                    "token_type": q.token_type.unwrap_or("DPoP".into()),
                    "expires_in": 3600,
                    "refresh_token": refresh,
                    "scope": "atproto",
                    "sub": q.sub.unwrap_or(sub),
                });
                if q.no_refresh {
                    v.as_object_mut().unwrap().remove("refresh_token");
                }
                match q.scope {
                    Some(Some(sc)) => v["scope"] = json!(sc),
                    Some(None) => {
                        v.as_object_mut().unwrap().remove("scope");
                    }
                    None => {}
                }
                let nonce = if q.token_no_nonce { None } else { nonce };
                Ok(json_res(q.token_status.unwrap_or(200), v, nonce))
            }
            "/oauth/revoke" => {
                if s.quirks.revocation_fails {
                    return Ok(json_res(500, json!({}), nonce));
                }
                s.revoked
                    .push((f["token"].clone(), f["token_type_hint"].clone()));
                Ok(Response {
                    status: 200,
                    content_type: None,
                    dpop_nonce: nonce,
                    body: Vec::new().into(),
                })
            }
            _ => Ok(json_res(404, json!({}), nonce)),
        }
    }
}

// ---------------------------------------------------------------- interface

/// How the fake server answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// As the server would.
    Normal,
    /// Closes every connection without answering.
    CloseUnanswered,
    /// Refuses `admit` with this class.
    RefuseAdmit(&'static str),
}

pub struct FakeServer {
    pub requests: Arc<Mutex<Vec<Value>>>,
    pub mode: Arc<Mutex<Mode>>,
    pub max_open: Arc<AtomicUsize>,
    pub delay_ms: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl FakeServer {
    /// Serves the interface's socket under `data`, as the server lays it
    /// out (`<data>/porter/porter.sock`, mode 0600, in a 0700 directory).
    pub fn start(data: &Path) -> FakeServer {
        let dir = data.join("porter");
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let listener = UnixListener::bind(dir.join("porter.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let fake = FakeServer {
            requests: Arc::default(),
            mode: Arc::new(Mutex::new(Mode::Normal)),
            max_open: Arc::default(),
            delay_ms: Arc::default(),
            stop: Arc::default(),
        };
        let (requests, mode, max_open, delay, stop) = (
            fake.requests.clone(),
            fake.mode.clone(),
            fake.max_open.clone(),
            fake.delay_ms.clone(),
            fake.stop.clone(),
        );
        let open = Arc::new(AtomicUsize::new(0));
        // Passes by DID: (hash, issued, expires, terms).
        let passes: Arc<Passes> = Arc::default();
        thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let stream = match listener.accept() {
                    Ok((s, _)) => s,
                    Err(_) => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                };
                stream.set_nonblocking(false).unwrap();
                let n = open.fetch_add(1, Ordering::SeqCst) + 1;
                max_open.fetch_max(n, Ordering::SeqCst);
                let (requests, mode, delay, open, passes) = (
                    requests.clone(),
                    mode.clone(),
                    delay.clone(),
                    open.clone(),
                    passes.clone(),
                );
                thread::spawn(move || {
                    let m = *mode.lock().unwrap();
                    let mut reader = BufReader::new(&stream);
                    let mut line = String::new();
                    let mut reply = None;
                    if reader.read_line(&mut line).unwrap_or(0) > 0 {
                        let req: Value = serde_json::from_str(&line).unwrap();
                        requests.lock().unwrap().push(req.clone());
                        thread::sleep(Duration::from_millis(delay.load(Ordering::SeqCst)));
                        reply = match m {
                            Mode::CloseUnanswered => None,
                            Mode::RefuseAdmit(class) if req["op"] == "admit" => Some(json!({
                                "ok": false, "error": class, "message": "refused by the fake",
                            })),
                            _ => Some(answer(&req, &passes)),
                        };
                    }
                    // Uncounted before the answer goes, while the porter
                    // surely still holds the connection. Counted after it,
                    // a busy machine could run this thread late, after the
                    // porter has its answer and has opened another, and
                    // `max_open` would count one the porter has let go.
                    open.fetch_sub(1, Ordering::SeqCst);
                    if let Some(r) = reply {
                        let _ = (&stream).write_all(format!("{r}\n").as_bytes());
                    }
                });
            }
        });
        fake
    }

    pub fn set(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }

    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }

    pub fn ops(&self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|r| r["op"].as_str().unwrap().to_string())
            .collect()
    }
}

/// The fake's passes: by DID, each hash and when it was issued.
type Passes = Mutex<HashMap<String, Vec<(String, u64)>>>;

fn answer(req: &Value, passes: &Passes) -> Value {
    let mut p = passes.lock().unwrap();
    match req["op"].as_str().unwrap() {
        "admit" => {
            let did = req["did"].as_str().unwrap().to_string();
            let list = p.entry(did).or_default();
            list.push((req["hash"].as_str().unwrap().to_string(), T0));
            json!({ "ok": true, "account": "acct-aaaabbbbccccddddeeeeffffgggghhhh", "expires": T0 + 30 * 86400, "terms": "1" })
        }
        "passes" => {
            let list = p
                .get(req["did"].as_str().unwrap())
                .cloned()
                .unwrap_or_default();
            json!({ "ok": true, "passes": list.iter().map(|(h, t)| json!({
                "tag": pass_tag(h), "issued": t, "expires": t + 30 * 86400, "terms": "1",
            })).collect::<Vec<_>>() })
        }
        "revoke" => {
            let tags: Vec<String> = req["tags"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t.as_str().unwrap().to_string())
                .collect();
            let list = p
                .entry(req["did"].as_str().unwrap().to_string())
                .or_default();
            let before = list.len();
            list.retain(|(h, _)| !tags.contains(&pass_tag(h)));
            json!({ "ok": true, "revoked": before - list.len() })
        }
        "revoke-pass" => {
            let h = req["hash"].as_str().unwrap();
            for list in p.values_mut() {
                list.retain(|(x, _)| x != h);
            }
            json!({ "ok": true })
        }
        _ => json!({ "ok": false, "error": "invalid", "message": "?" }),
    }
}

// ---------------------------------------------------------------- snapshot

/// Writes a snapshot as `scripts/allowlist-snapshot` does, listing `dids`,
/// fetched at `fetched`.
pub fn snapshot(data: &Path, name: &str, dids: &[&str], fetched: u64) {
    let dir = data.join("allowlist");
    let snap = dir.join(name);
    fs::create_dir_all(&snap).unwrap();
    let list: String = dids
        .iter()
        .map(|d| {
            format!(
                "[[entry]]\ndid = \"{d}\"\nquote = \"This is my DID.\"\nwhere = \"owner record\"\nwhen = 2026-12-07\n\n"
            )
        })
        .collect();
    let mut manifest = format!("format = 1\ncommit = \"{COMMIT}\"\nfetched = {fetched}\n");
    for (file, text) in [("allowlist.toml", list.as_str()), ("terms-1.md", TERMS)] {
        fs::write(snap.join(file), text).unwrap();
        manifest.push_str(&format!(
            "\n[[file]]\nname = \"{file}\"\ncommit = \"{COMMIT}\"\nsha256 = \"{}\"\n",
            sha256_hex(text.as_bytes())
        ));
    }
    fs::write(snap.join("snapshot.toml"), manifest).unwrap();
    let link = dir.join(format!(".{name}.link"));
    let _ = fs::remove_file(&link);
    symlink(name, &link).unwrap();
    fs::rename(&link, dir.join("current")).unwrap();
}

// ---------------------------------------------------------------- the porter

pub struct Rig {
    pub root: PathBuf,
    pub server_data: PathBuf,
    pub porter_data: PathBuf,
    pub port: u16,
    pub provider: Provider,
    pub server: FakeServer,
    pub clock: Arc<AtomicU64>,
    pub porter: Arc<Porter>,
    pub log: Arc<Log>,
    /// Every response the browser was given, but `/callback`'s.
    pub seen: Arc<Mutex<Vec<String>>>,
    /// `/callback`'s responses.
    pub callbacks: Arc<Mutex<Vec<String>>>,
    /// The browser's sign-in cookie, as `POST /` last set it: sent with
    /// `/callback` when a test gives no cookie of its own, as a browser
    /// would.
    pub jar: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees the flag.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Rig {
    pub fn new(tag: &str) -> Rig {
        // Short: a Unix socket's path is limited to about 100 bytes.
        let root =
            std::env::temp_dir().join(format!("ddp-{tag}-{}", downdelving_scratch::process_tag()));
        let _ = fs::remove_dir_all(&root);
        let server_data = root.join("s");
        let porter_data = root.join("p");
        fs::create_dir_all(&server_data).unwrap();
        snapshot(&server_data, "a", &[DID, OTHER], T0 - 60);
        let server = FakeServer::start(&server_data);
        let clock = Arc::new(AtomicU64::new(T0));
        let log = Arc::new(Log::open(&porter_data, T0).unwrap());
        let listener = serve::bind(0).unwrap();
        let port = listener.local_addr().unwrap().port();
        let provider = Provider::new();
        let c = clock.clone();
        let porter = Arc::new(Porter::new(
            Settings {
                port,
                server_data: server_data.clone(),
                terms: "1".into(),
                plc: PLC.into(),
            },
            Box::new(provider.clone()),
            log.clone(),
            Arc::new(move || c.load(Ordering::SeqCst)),
        ));
        // The sweeper, quick, so a test of idle expiry need not wait.
        start_sweeper(&porter, Duration::from_millis(20));
        let stop = Arc::new(AtomicBool::new(false));
        {
            let (porter, stop) = (porter.clone(), stop.clone());
            thread::spawn(move || serve::serve(listener, porter, stop));
        }
        Rig {
            root,
            server_data,
            porter_data,
            port,
            provider,
            server,
            clock,
            porter,
            log,
            seen: Arc::default(),
            callbacks: Arc::default(),
            jar: Arc::default(),
            stop,
        }
    }

    pub fn advance(&self, secs: u64) {
        self.clock.fetch_add(secs, Ordering::SeqCst);
    }

    pub fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Sends `raw` and reads the whole answer.
    pub fn raw(&self, raw: &str) -> Reply {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        s.write_all(raw.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        let text = String::from_utf8(out).unwrap();
        let reply = Reply::parse(&text);
        if let Some(c) = reply
            .set_cookies()
            .into_iter()
            .find(|c| c.starts_with("dd_signin=") && c.len() > "dd_signin=".len())
        {
            *self.jar.lock().unwrap() = Some(c);
        }
        let path = raw.split(' ').nth(1).unwrap_or("");
        if path.starts_with("/callback") {
            self.callbacks.lock().unwrap().push(text);
        } else {
            self.seen.lock().unwrap().push(text);
        }
        reply
    }

    pub fn get(&self, path: &str, cookie: Option<&str>) -> Reply {
        let jar = self.jar.lock().unwrap().clone();
        let cookie = match (cookie, path.starts_with("/callback")) {
            (Some(c), _) => Some(c.to_string()),
            (None, true) => jar,
            (None, false) => None,
        };
        self.get_exactly(path, cookie.as_deref())
    }

    /// `GET path`, with exactly this cookie, or none.
    pub fn get_exactly(&self, path: &str, cookie: Option<&str>) -> Reply {
        let cookie = cookie
            .map(|c| format!("Cookie: {c}\r\n"))
            .unwrap_or_default();
        self.raw(&format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\n{cookie}\r\n",
            self.host()
        ))
    }

    pub fn post(&self, path: &str, body: &str, cookie: Option<&str>) -> Reply {
        let cookie = cookie
            .map(|c| format!("Cookie: {c}\r\n"))
            .unwrap_or_default();
        self.raw(&format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\n{cookie}Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
            self.host(),
            self.origin(),
            body.len()
        ))
    }

    /// Opens `/` and takes its form token.
    pub fn index_token(&self) -> String {
        let page = self.get("/", None);
        assert_eq!(page.status, 200, "{}", page.body);
        page.form_token().unwrap()
    }

    /// Begins a sign-in for `did`, choosing `terms`: the answer.
    pub fn begin(&self, did: &str, terms: &str) -> Reply {
        let token = self.index_token();
        self.post(
            "/",
            &form(&[("form", &token), ("did", did), ("terms", terms)]),
            None,
        )
    }

    /// A whole sign-in for [`DID`]: `/callback`'s answer.
    pub fn enrol(&self, terms: &str) -> Reply {
        let begun = self.begin(DID, terms);
        assert_eq!(begun.status, 303, "{}", begun.body);
        let query = self.provider.authorize(begun.header("location").unwrap());
        self.get(&format!("/callback?{query}"), None)
    }

    pub fn log_text(&self) -> String {
        fs::read_to_string(self.log.path()).unwrap()
    }
}

/// One HTTP answer.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Reply {
    fn parse(text: &str) -> Reply {
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text, ""));
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|l| l.split(' ').nth(1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let headers = lines
            .filter_map(|l| l.split_once(": "))
            .map(|(k, v)| (k.to_ascii_lowercase(), v.to_string()))
            .collect();
        Reply {
            status,
            headers,
            body: body.to_string(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// The value of the page's form token, if it has a form.
    pub fn form_token(&self) -> Option<String> {
        let i = self.body.find("name=\"form\" value=\"")? + "name=\"form\" value=\"".len();
        Some(self.body[i..].split('"').next()?.to_string())
    }

    /// The pass shown, if any.
    pub fn pass(&self) -> Option<String> {
        let i = self.body.find("ddpass1_")?;
        Some(self.body[i..].split('<').next()?.to_string())
    }

    /// Every `Set-Cookie`, whole.
    pub fn set_cookie_headers(&self) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k == "set-cookie")
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// Every cookie set, as `name=value`.
    pub fn set_cookies(&self) -> Vec<String> {
        self.set_cookie_headers()
            .iter()
            .filter_map(|v| v.split(';').next())
            .map(str::to_string)
            .collect()
    }

    /// The browser session's cookie, as `name=value`.
    pub fn cookie(&self) -> Option<String> {
        self.set_cookies()
            .into_iter()
            .find(|c| c.starts_with("dd_porter="))
    }
}
