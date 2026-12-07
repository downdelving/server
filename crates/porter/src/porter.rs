//! The porter's pages and what it holds (RFD 0019 M7, M8, M9, M13, M14).
//!
//! # Its pages: exactly RFD 0019's, and nothing else (Decision, item 4)
//!
//! | Page | Does |
//! |---|---|
//! | `GET /` | the terms, the warning, the ceiling, what is recorded; takes the DID (M13) |
//! | `POST /` | begins a sign-in (M8 steps 1 to 3) |
//! | `GET /callback` | finishes it, and shows the pass, once (M8 steps 4 to 6, M9, M14) |
//! | `GET /passes`, `POST /passes` | lists and revokes the account's passes, while its browser session lives (M9) |
//! | `GET /revoke`, `POST /revoke` | takes a pass and revokes it, with no sign-in (M9, M14, O6) |
//!
//! Anything else is `404`. There is no operator page, no debug page, no
//! command: the porter's only other way in is its configuration, read at
//! start (`crate::config`).
//!
//! # Request checks (M9)
//!
//! - Every request whose `Host` is not exactly `127.0.0.1:<port>` is
//!   refused, before anything else, against DNS rebinding.
//! - Every `POST` needs `Origin` exactly `http://127.0.0.1:<port>`, and a
//!   form token from the page that holds the form: 256 random bits, made
//!   when that page was served, good for 10 minutes and one use, and for
//!   `/passes` bound to the browser session it was served to.
//! - Beginning a sign-in, and `/revoke`, are each limited to
//!   [`RATE_LIMIT`] a minute, for everyone together (M18: any local process
//!   can use them up).
//! - Refusals at one step are answered alike: every refusal at `/callback`
//!   gets one page, whatever its class, which only the log records. Not
//!   being listed has its own answer, and it is the same for a DID that is
//!   not a `did:plc` (M8 step 1).
//!
//! # What it holds (M7)
//!
//! In memory, for at most [`LIFETIME`], at most [`MAX_EACH`] of each kind:
//! sign-ins in progress (`state`, PKCE verifier, DPoP key pair and nonce,
//! issuer, the typed DID, the terms choice), and browser sessions (a cookie
//! of 256 random bits, `HttpOnly`, `SameSite=Strict`, never a pass and not
//! derived from one, and the DID it was made for). Form tokens are bounded
//! too ([`MAX_FORMS`]). Nothing else: no pass outlives the response that
//! shows it (M2), and nothing from the provider outlives the exchange (M1).
//!
//! # Failing closed (M4)
//!
//! No pass is shown unless the snapshot was readable, fresh and backed the
//! DID when the sign-in began and again at `/callback`, and the server's
//! `admit` answered with success. An unreachable or unanswering interface
//! (off, over its cap, or closed) is a failure.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use zeroize::Zeroizing;

use crate::fetch::{Fetch, parse_form};
use crate::http::{Request, Response};
use crate::interface::{CallError, Client};
use crate::log::{Event, Log};
use crate::oauth::{self, ClientId, Pending};
use crate::pages;
use crate::secret::{new_pass, pass_hash, pass_tag, same, token};
use crate::snapshot::{self, Snapshot, is_did_plc};

/// How long a sign-in in progress, a browser session and a form token
/// live: 10 minutes (M7, M9).
pub const LIFETIME: u64 = 10 * 60;

/// The most sign-ins in progress, and browser sessions, at once: 16 (M7).
pub const MAX_EACH: usize = 16;

/// The most form tokens held at once; the oldest is dropped beyond it.
pub const MAX_FORMS: usize = 64;

/// Beginnings of a sign-in, and `/revoke`s, a minute (M9).
pub const RATE_LIMIT: usize = 10;

/// The browser session's cookie.
pub const COOKIE: &str = "dd_porter";

/// The porter's settings (`crate::config`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The loopback port (M10).
    pub port: u16,
    /// The server's data directory: the snapshot and the interface's socket.
    pub server_data: PathBuf,
    /// The terms version in force (M13).
    pub terms: String,
    /// The PLC directory: [`oauth::PLC_DIRECTORY`] outside tests.
    pub plc: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Begin,
    Revoke,
    Passes,
}

struct FormToken {
    token: Zeroizing<String>,
    form: Form,
    /// For `/passes`: the browser session it was served to.
    session: Option<Zeroizing<String>>,
    expires: u64,
}

struct SignIn {
    pending: Pending,
    /// The terms version accepted at `/`, or `None` to renew (M13).
    accepted: Option<String>,
    expires: u64,
}

struct Session {
    did: String,
    expires: u64,
}

#[derive(Default)]
struct State {
    signins: HashMap<String, SignIn>,
    sessions: HashMap<String, Session>,
    forms: VecDeque<FormToken>,
    begun: VecDeque<u64>,
    revokes: VecDeque<u64>,
}

impl State {
    fn purge(&mut self, now: u64) {
        self.signins.retain(|_, s| s.expires > now);
        self.sessions.retain(|_, s| s.expires > now);
        self.forms.retain(|f| f.expires > now);
        self.begun.retain(|&t| t + 60 > now);
        self.revokes.retain(|&t| t + 60 > now);
    }
}

/// The clock, seconds since the Unix epoch; a test sets its own.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The porter.
pub struct Porter {
    settings: Settings,
    client: ClientId,
    fetch: Box<dyn Fetch>,
    interface: Client,
    log: Arc<Log>,
    clock: Clock,
    state: Mutex<State>,
}

/// One answer for every refusal at `/callback` (M9).
const CALLBACK_REFUSED: &str = "The sign-in could not be completed, and no pass was issued. You may start again from the first page.";

/// The answer for a DID that is not listed, or not a did:plc (M8 step 1).
const NOT_LISTED: &str = "That DID is not listed.";

/// When the snapshot cannot be used (M4).
const CLOSED: &str = "The porter cannot take sign-ins now. Try again later.";

impl Porter {
    pub fn new(settings: Settings, fetch: Box<dyn Fetch>, log: Arc<Log>, clock: Clock) -> Porter {
        Porter {
            client: ClientId::localhost(settings.port),
            interface: Client::new(&settings.server_data),
            settings,
            fetch,
            log,
            clock,
            state: Mutex::new(State::default()),
        }
    }

    /// The server's interface, for tests.
    pub fn interface(&self) -> &Client {
        &self.interface
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        // A panic while the state was held leaves it as it was; nothing in
        // it is half-written by any operation here.
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn snapshot(&self) -> Result<Snapshot, String> {
        snapshot::read(&self.settings.server_data, &self.settings.terms, self.now())
    }

    fn refuse_request(&self, class: &'static str, status: u16, text: &str) -> Response {
        self.log.write(self.now(), Event::Request { class });
        Response::page(status, pages::message("Refused", text))
    }

    /// A new form token for `form`, held for [`LIFETIME`].
    fn form_token(&self, form: Form, session: Option<&str>) -> Option<Zeroizing<String>> {
        let t = token().ok()?;
        let now = self.now();
        let mut s = self.state();
        s.purge(now);
        while s.forms.len() >= MAX_FORMS {
            s.forms.pop_front();
        }
        s.forms.push_back(FormToken {
            token: t.clone(),
            form,
            session: session.map(|c| Zeroizing::new(c.to_string())),
            expires: now + LIFETIME,
        });
        Some(t)
    }

    /// Takes the form token `given` for `form`, once.
    fn take_form_token(&self, given: Option<&str>, form: Form, session: Option<&str>) -> bool {
        let Some(given) = given else { return false };
        let now = self.now();
        let mut s = self.state();
        s.purge(now);
        let found = s.forms.iter().position(|f| {
            same(&f.token, given)
                && f.form == form
                && match (&f.session, session) {
                    (None, None) => true,
                    (Some(a), Some(b)) => same(a, b),
                    _ => false,
                }
        });
        match found {
            Some(i) => {
                s.forms.remove(i);
                true
            }
            None => false,
        }
    }

    /// The live browser session the request's cookie names: the cookie and
    /// its DID.
    fn session(&self, req: &Request) -> Option<(String, String)> {
        let cookie = req.cookie(COOKIE)?;
        let now = self.now();
        let mut s = self.state();
        s.purge(now);
        let did = s
            .sessions
            .iter()
            .find(|(c, _)| same(c, cookie))
            .map(|(_, v)| v.did.clone())?;
        Some((cookie.to_string(), did))
    }

    /// Answers one request.
    pub fn handle(&self, req: &Request) -> Response {
        let origin = format!("http://127.0.0.1:{}", self.settings.port);
        // Against DNS rebinding: the Host must be exactly ours (M9).
        if req.header("host") != Some(&origin["http://".len()..]) {
            self.log.write(self.now(), Event::Request { class: "host" });
            return Response::plain(400, "refused");
        }
        if req.method == "POST" && req.header("origin") != Some(origin.as_str()) {
            return self.refuse_request(
                "origin",
                403,
                "This form must be sent from the porter's own page.",
            );
        }
        let fields = if req.method == "POST" {
            match std::str::from_utf8(&req.body).ok().and_then(parse_form) {
                Some(f) => f,
                None => {
                    return self.refuse_request("malformed", 400, "That form could not be read.");
                }
            }
        } else {
            Vec::new()
        };
        let field = |name: &str| -> Option<&str> {
            let mut found = fields.iter().filter(|(k, _)| k == name);
            match (found.next(), found.next()) {
                (Some((_, v)), None) => Some(v.as_str()),
                _ => None,
            }
        };
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/") => self.index(),
            ("POST", "/") => {
                if !self.take_form_token(field("form"), Form::Begin, None) {
                    return self.refuse_request(
                        "form-token",
                        403,
                        "This form has expired. Open the first page again.",
                    );
                }
                self.begin(field("did"), field("terms"))
            }
            ("GET", "/callback") => self.callback(&req.query),
            ("GET", "/passes") => self.passes_page(req),
            ("POST", "/passes") => {
                let session = self.session(req);
                let cookie = session.as_ref().map(|(c, _)| c.as_str());
                if !self.take_form_token(field("form"), Form::Passes, cookie) {
                    return self.refuse_request(
                        "form-token",
                        403,
                        "This form has expired. Sign in again to manage your passes.",
                    );
                }
                let tags: Vec<String> = fields
                    .iter()
                    .filter(|(k, _)| k == "tag")
                    .map(|(_, v)| v.clone())
                    .collect();
                self.revoke_tags(session, tags)
            }
            ("GET", "/revoke") => match self.form_token(Form::Revoke, None) {
                Some(t) => Response::page(200, pages::revoke(&t)),
                None => Response::page(503, pages::message("Unavailable", CLOSED)),
            },
            ("POST", "/revoke") => {
                if !self.take_form_token(field("form"), Form::Revoke, None) {
                    return self.refuse_request(
                        "form-token",
                        403,
                        "This form has expired. Open /revoke again.",
                    );
                }
                self.revoke_pass(field("pass"))
            }
            (_, "/" | "/callback" | "/passes" | "/revoke") => {
                self.refuse_request("method", 405, "Not here.")
            }
            _ => Response::page(404, pages::message("Not found", "There is no such page.")),
        }
    }

    fn index(&self) -> Response {
        let snap = match self.snapshot() {
            Ok(s) => s,
            Err(_) => {
                self.log.write(
                    self.now(),
                    Event::Refused {
                        class: "allowlist",
                        allowlist: None,
                    },
                );
                return Response::page(503, pages::message("Unavailable", CLOSED));
            }
        };
        let Some(warning) = pages::operator_warning(&snap.terms) else {
            self.log.write(
                self.now(),
                Event::Refused {
                    class: "no-warning",
                    allowlist: Some(snap.commit.clone()),
                },
            );
            return Response::page(503, pages::message("Unavailable", CLOSED));
        };
        match self.form_token(Form::Begin, None) {
            Some(t) => Response::page(
                200,
                pages::index(&self.settings.terms, &snap.terms, warning, &t),
            ),
            None => Response::page(503, pages::message("Unavailable", CLOSED)),
        }
    }

    fn begin(&self, did: Option<&str>, terms: Option<&str>) -> Response {
        let now = self.now();
        {
            let mut s = self.state();
            s.purge(now);
            if s.begun.len() >= RATE_LIMIT {
                drop(s);
                return self.refuse_request(
                    "rate",
                    429,
                    "Too many sign-ins were begun in the last minute. Wait a minute and try again.",
                );
            }
            s.begun.push_back(now);
            if s.signins.len() >= MAX_EACH {
                drop(s);
                return self.refuse_request(
                    "busy",
                    503,
                    "Too many sign-ins are in progress. Try again in a few minutes.",
                );
            }
        }
        let accepted = match terms {
            Some("accept") => Some(self.settings.terms.clone()),
            Some("keep") => None,
            _ => {
                return self.refuse_request(
                    "malformed",
                    400,
                    "Choose whether you accept the terms or keep the version you accepted.",
                );
            }
        };
        let did = did.unwrap_or("").trim();
        // M8 step 1: before any outbound call.
        let snap = match self.snapshot() {
            Ok(s) => s,
            Err(_) => {
                self.log.write(
                    now,
                    Event::Refused {
                        class: "allowlist",
                        allowlist: None,
                    },
                );
                return Response::page(503, pages::message("Unavailable", CLOSED));
            }
        };
        if !is_did_plc(did) || !snap.backs(did) {
            self.log.write(
                now,
                Event::Refused {
                    class: "not-listed",
                    allowlist: Some(snap.commit),
                },
            );
            return Response::page(403, pages::message("Not listed", NOT_LISTED));
        }
        match oauth::begin(&*self.fetch, &self.settings.plc, &self.client, did, now) {
            Err(r) => {
                self.log.write(
                    now,
                    Event::Refused {
                        class: r.class(),
                        allowlist: Some(snap.commit),
                    },
                );
                Response::page(
                    502,
                    pages::message(
                        "Sign-in not begun",
                        "The sign-in could not be begun with your provider. You may try again.",
                    ),
                )
            }
            Ok((pending, state, url)) => {
                let mut s = self.state();
                s.purge(now);
                if s.signins.len() >= MAX_EACH {
                    drop(s);
                    return self.refuse_request(
                        "busy",
                        503,
                        "Too many sign-ins are in progress. Try again in a few minutes.",
                    );
                }
                s.signins.insert(
                    state.to_string(),
                    SignIn {
                        pending,
                        accepted,
                        expires: now + LIFETIME,
                    },
                );
                drop(s);
                self.log.write(
                    now,
                    Event::Begun {
                        allowlist: snap.commit,
                    },
                );
                Response::see_other(url)
            }
        }
    }

    fn callback_refused(&self, class: &'static str, allowlist: Option<String>) -> Response {
        self.log
            .write(self.now(), Event::Refused { class, allowlist });
        Response::page(400, pages::message("No pass", CALLBACK_REFUSED))
    }

    fn callback(&self, query: &str) -> Response {
        let Some(params) = parse_form(query) else {
            return self.callback_refused("malformed", None);
        };
        let one = |name: &str| -> Option<&str> {
            let mut found = params.iter().filter(|(k, _)| k == name);
            match (found.next(), found.next()) {
                (Some((_, v)), None) => Some(v.as_str()),
                _ => None,
            }
        };
        let now = self.now();
        // M8 step 4: `state` names a live sign-in, and is used once.
        let signin = {
            let mut s = self.state();
            s.purge(now);
            let key =
                one("state").and_then(|given| s.signins.keys().find(|k| same(k, given)).cloned());
            key.and_then(|k| s.signins.remove(&k))
        };
        let Some(signin) = signin else {
            return self.callback_refused("state", None);
        };
        // `iss` equals that sign-in's issuer.
        if one("iss") != Some(signin.pending.server.issuer.as_str()) {
            return self.callback_refused("issuer", None);
        }
        if one("error").is_some() {
            return self.callback_refused("denied", None);
        }
        let Some(code) = one("code").map(|c| Zeroizing::new(c.to_string())) else {
            return self.callback_refused("denied", None);
        };
        let did = signin.pending.did.clone();
        let accepted = signin.accepted.clone();
        let (revocation, checked) = oauth::finish(
            &*self.fetch,
            &self.settings.plc,
            &self.client,
            signin.pending,
            &code,
            now,
        );
        drop(code);
        if let Some(r) = revocation {
            self.log.write(now, Event::Revocation { class: r.class() });
        }
        if let Err(r) = checked {
            return self.callback_refused(r.class(), None);
        }
        // The allowlist again, so a removal in between takes effect (M12).
        let snap = match self.snapshot() {
            Ok(s) => s,
            Err(_) => return self.callback_refused("allowlist", None),
        };
        if !snap.backs(&did) {
            return self.callback_refused("not-listed", Some(snap.commit));
        }

        // M14: a new pass; only if `admit` succeeds is it shown.
        let Ok(pass) = new_pass() else {
            return self.callback_refused("internal", None);
        };
        let hash = pass_hash(&pass);
        let admitted = self.interface.admit(&did, accepted.as_deref(), &hash);
        let admitted = match admitted {
            Ok(a) => {
                self.log.write(
                    now,
                    Event::Interface {
                        op: "admit",
                        outcome: "done".into(),
                        account: Some(a.account.clone()),
                    },
                );
                a
            }
            Err(e) => {
                self.log.write(
                    now,
                    Event::Interface {
                        op: "admit",
                        outcome: e.class(),
                        account: None,
                    },
                );
                let text = match &e {
                    CallError::Refused { class, .. } if class == "terms" => {
                        "No pass was issued: a first sign-in must accept the terms in force. Start again from the first page and accept them."
                    }
                    CallError::Refused { class, .. } if class == "not-listed" => NOT_LISTED,
                    _ => {
                        "No pass was issued: the server could not record the sign-in. You may start again later."
                    }
                };
                return Response::page(503, pages::message("No pass", text));
            }
        };
        self.log.write(
            now,
            Event::Completed {
                account: admitted.account.clone(),
            },
        );

        // A browser session for `/passes` (M9), if there is room.
        let cookie = token().ok().filter(|_| {
            let mut s = self.state();
            s.purge(now);
            s.sessions.len() < MAX_EACH
        });
        let mut res_cookie = None;
        let mut others = None;
        if let Some(cookie) = cookie {
            self.state().sessions.insert(
                cookie.to_string(),
                Session {
                    did: did.clone(),
                    expires: now + LIFETIME,
                },
            );
            res_cookie = Some(format!(
                "{COOKIE}={}; Path=/; Max-Age={LIFETIME}; HttpOnly; SameSite=Strict",
                *cookie
            ));
            let own = pass_tag(&hash);
            let listed = self.interface.passes(&did);
            self.log_call(
                "passes",
                &listed.as_ref().map(|_| ()),
                Some(&admitted.account),
            );
            if let (Ok(list), Some(t)) = (listed, self.form_token(Form::Passes, Some(&cookie))) {
                let list: Vec<_> = list.into_iter().filter(|p| p.tag != own).collect();
                others = Some((list, t));
            }
        }
        let body = pages::issued(
            &pass,
            admitted.expires,
            others.as_ref().map(|(l, t)| (l.as_slice(), t.as_str())),
        );
        let res = Response::page(200, body);
        match res_cookie {
            Some(c) => res.with("Set-Cookie", c),
            None => res,
        }
    }

    fn log_call(&self, op: &'static str, outcome: &Result<(), &CallError>, account: Option<&str>) {
        self.log.write(
            self.now(),
            Event::Interface {
                op,
                outcome: match outcome {
                    Ok(()) => "done".into(),
                    Err(e) => e.class(),
                },
                account: account.map(str::to_string),
            },
        );
    }

    fn passes_page(&self, req: &Request) -> Response {
        let Some((cookie, did)) = self.session(req) else {
            return self.refuse_request(
                "session",
                403,
                "Your passes are listed here for 10 minutes after a sign-in. Sign in again to see them.",
            );
        };
        let listed = self.interface.passes(&did);
        self.log_call("passes", &listed.as_ref().map(|_| ()), None);
        match (listed, self.form_token(Form::Passes, Some(&cookie))) {
            (Ok(list), Some(t)) => Response::page(200, pages::passes(&list, &t)),
            _ => Response::page(
                503,
                pages::message("Unavailable", "Your passes could not be listed. Try again."),
            ),
        }
    }

    fn revoke_tags(&self, session: Option<(String, String)>, tags: Vec<String>) -> Response {
        let Some((_, did)) = session else {
            return self.refuse_request("session", 403, "Sign in again to manage your passes.");
        };
        let ok_tag =
            |t: &String| t.len() == 8 && t.bytes().all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7'));
        if tags.is_empty() || tags.len() > 64 || !tags.iter().all(ok_tag) {
            return self.refuse_request("malformed", 400, "Tick the passes to revoke.");
        }
        let done = self.interface.revoke(&did, &tags);
        self.log_call("revoke", &done.as_ref().map(|_| ()), None);
        match done {
            Ok(n) => Response::page(
                200,
                pages::message("Revoked", &format!("{n} passes were revoked.")),
            ),
            Err(_) => Response::page(
                503,
                pages::message("Not revoked", "The passes could not be revoked. Try again."),
            ),
        }
    }

    fn revoke_pass(&self, pass: Option<&str>) -> Response {
        let now = self.now();
        {
            let mut s = self.state();
            s.purge(now);
            if s.revokes.len() >= RATE_LIMIT {
                drop(s);
                return self.refuse_request("rate", 429, "Too many passes were presented in the last minute. Wait a minute and try again.");
            }
            s.revokes.push_back(now);
        }
        let Some(pass) = pass.map(|p| Zeroizing::new(p.trim().to_string())) else {
            return self.refuse_request("malformed", 400, "Paste a pass.");
        };
        let hash = pass_hash(&pass);
        drop(pass);
        let done = self.interface.revoke_pass(&hash);
        self.log_call("revoke-pass", &done.as_ref().map(|_| ()), None);
        match done {
            // Alike for a live, unknown or revoked pass (M11).
            Ok(()) => Response::page(
                200,
                pages::message("Done", "If that pass was live, it is revoked now."),
            ),
            Err(_) => Response::page(
                503,
                pages::message(
                    "Not done",
                    "The pass could not be revoked just now. Try again, and keep trying until this page says it is done.",
                ),
            ),
        }
    }
}
