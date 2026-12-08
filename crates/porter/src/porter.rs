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
//! - A sign-in is bound to the browser that began it (review of server
//!   #31; RFC 9700's binding of the PKCE verifier to the user agent): `POST
//!   /` sets a cookie [`SIGNIN_COOKIE`] of 256 random bits, `HttpOnly`,
//!   `SameSite=Lax` (a `Strict` cookie is not sent on the provider's
//!   cross-site redirect), `Path=/callback`, for [`LIFETIME`], and the
//!   sign-in keeps only its SHA-256. `/callback` finishes a sign-in only
//!   for the browser that sends that cookie, so whoever sees only the
//!   callback's URL (an extension, the history, another local process)
//!   cannot take the pass. A callback without it is refused and does not
//!   use the sign-in up, so the right browser can still finish it.
//! - Refusals at one step are answered alike: every refusal at `/callback`
//!   gets one page, whatever its class, which only the log records, and
//!   that includes not being listed, whether the snapshot or `admit` says
//!   so. At `/`, not being listed has its own answer, and it is the same
//!   for a DID that is not a `did:plc` (M8 step 1).
//! - Form tokens are kept in a pool for each form. Any web page he visits
//!   can make the porter mint `/`'s and `/revoke`'s (an `<img>` of either
//!   page), and so evict the oldest of that pool: his form then says it
//!   has expired, and reloading the page gives a new one (M18: "any local
//!   process or web page can use up the global limits"). `/passes`'s
//!   tokens are minted only for a request carrying a live browser session's
//!   cookie, which a web page's request does not (`SameSite=Strict`), so
//!   no web page can evict those.
//!
//! # What it holds (M7)
//!
//! In memory, for at most [`LIFETIME`], at most [`MAX_EACH`] of each kind:
//! sign-ins in progress (`state`, the SHA-256 of the browser's sign-in
//! cookie, PKCE verifier, DPoP key pair and nonce, issuer, the typed DID,
//! the terms choice), and browser sessions (a cookie [`COOKIE`] of 256
//! random bits, `HttpOnly`, `SameSite=Strict`, `Path=/passes`, never a pass
//! and not derived from one, the DID it was made for and its account
//! identifier). Form tokens are bounded too ([`MAX_FORMS`] a form). Nothing
//! else: no pass outlives the response that shows it (M2), and nothing from
//! the provider outlives the exchange (M1).
//!
//! *At most [`LIFETIME`], idle or not* (M7). Whatever has expired is
//! dropped at each request, and also by a sweeper thread every
//! [`SWEEP_EVERY`] ([`start_sweeper`]), so an abandoned sign-in's key,
//! verifier and DID go within a minute of its expiry even if no request
//! comes (review of server #31).
//!
//! *Zeroed* (M7), when dropped: every `state`, cookie, form token, DID,
//! verifier and pass the porter holds (each a [`Zeroizing`] string, or
//! zeroed by its holder's `Drop`; no secret is a map's key), the request
//! that carried a code or a pass, the parsed form (`crate::fetch::Fields`),
//! and the response that carries a new pass or a cookie (`crate::http`).
//! Not zeroed: the operating system's and the TLS stack's buffers, and
//! `serde_json`'s temporaries (`crate::oauth`). What is zeroed is the
//! porter's own copies, and they are dropped as soon as they are used.
//!
//! # Failing closed (M4)
//!
//! No pass is shown unless the snapshot was readable, fresh and backed the
//! DID when the sign-in began and again at `/callback`, and the server's
//! `admit` answered with success. An unreachable or unanswering interface
//! (off, over its cap, or closed) is a failure.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use zeroize::Zeroizing;

use crate::fetch::{Fetch, Fields};
use crate::http::{Request, Response};
use crate::interface::{CallError, Client};
use crate::log::{Event, Log};
use crate::oauth::{self, ClientId, Pending};
use crate::pages;
use crate::secret::{new_pass, pass_hash, pass_tag, same, sha256_hex, token};
use crate::snapshot::{self, Snapshot, is_did_plc};

/// How long a sign-in in progress, a browser session and a form token
/// live: 10 minutes (M7, M9).
pub const LIFETIME: u64 = 10 * 60;

/// The most sign-ins in progress, and browser sessions, at once: 16 (M7).
pub const MAX_EACH: usize = 16;

/// The most form tokens held at once for each form; the oldest is dropped
/// beyond it (see the module's documentation).
pub const MAX_FORMS: usize = 64;

/// How often the sweeper drops what has expired: a minute (M7).
pub const SWEEP_EVERY: Duration = Duration::from_secs(60);

/// Beginnings of a sign-in, and `/revoke`s, a minute (M9).
pub const RATE_LIMIT: usize = 10;

/// The browser session's cookie, for `/passes` (M9).
pub const COOKIE: &str = "dd_porter";

/// The cookie that binds a sign-in to the browser that began it.
pub const SIGNIN_COOKIE: &str = "dd_signin";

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

impl Form {
    fn pool(self) -> usize {
        match self {
            Form::Begin => 0,
            Form::Revoke => 1,
            Form::Passes => 2,
        }
    }
}

struct FormToken {
    token: Zeroizing<String>,
    form: Form,
    /// For `/passes`: the browser session it was served to.
    session: Option<Zeroizing<String>>,
    expires: u64,
}

struct SignIn {
    state: Zeroizing<String>,
    /// SHA-256 of the browser's [`SIGNIN_COOKIE`].
    browser: String,
    pending: Pending,
    /// The terms version accepted at `/`, or `None` to renew (M13).
    accepted: Option<String>,
    expires: u64,
}

struct Session {
    cookie: Zeroizing<String>,
    did: Zeroizing<String>,
    account: String,
    expires: u64,
}

#[derive(Default)]
struct State {
    signins: Vec<SignIn>,
    sessions: Vec<Session>,
    forms: [VecDeque<FormToken>; 3],
    begun: VecDeque<u64>,
    revokes: VecDeque<u64>,
}

impl State {
    fn purge(&mut self, now: u64) {
        self.signins.retain(|s| s.expires > now);
        self.sessions.retain(|s| s.expires > now);
        for pool in &mut self.forms {
            pool.retain(|f| f.expires > now);
        }
        self.begun.retain(|&t| t + 60 > now);
        self.revokes.retain(|&t| t + 60 > now);
    }
}

/// How much the porter holds, for tests: sign-ins in progress, browser
/// sessions and form tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub signins: usize,
    pub sessions: usize,
    pub forms: usize,
}

/// Starts the sweeper: every `every`, it drops what has expired (M7). It
/// holds the porter weakly, and ends when the porter is dropped.
pub fn start_sweeper(porter: &Arc<Porter>, every: Duration) {
    let weak: Weak<Porter> = Arc::downgrade(porter);
    std::thread::Builder::new()
        .name("porter-sweeper".into())
        .spawn(move || {
            loop {
                std::thread::sleep(every);
                match weak.upgrade() {
                    Some(p) => p.sweep(),
                    None => return,
                }
            }
        })
        .map(|_| ())
        .unwrap_or_else(|e| eprintln!("downdelving-porter: the sweeper could not start: {e}"));
}

/// The clock, seconds since the Unix epoch; a test sets its own.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// A live browser session, as a request found it.
struct Live {
    cookie: Zeroizing<String>,
    did: Zeroizing<String>,
    /// Its account identifier, from `admit`, for the log (M7).
    account: String,
}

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

/// The answer at `/` for a DID that is not listed, or not a did:plc (M8
/// step 1).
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

    /// Drops whatever has expired: what the sweeper calls (M7).
    pub fn sweep(&self) {
        let now = self.now();
        self.state().purge(now);
    }

    /// How much is held now, without dropping anything: for tests.
    pub fn held(&self) -> Held {
        let s = self.state();
        Held {
            signins: s.signins.len(),
            sessions: s.sessions.len(),
            forms: s.forms.iter().map(VecDeque::len).sum(),
        }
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
        let pool = &mut s.forms[form.pool()];
        while pool.len() >= MAX_FORMS {
            pool.pop_front();
        }
        pool.push_back(FormToken {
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
        let pool = &mut s.forms[form.pool()];
        let found = pool.iter().position(|f| {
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
                pool.remove(i);
                true
            }
            None => false,
        }
    }

    /// The live browser session the request's cookie names.
    fn session(&self, req: &Request) -> Option<Live> {
        let cookie = req.cookie(COOKIE)?;
        let now = self.now();
        let mut s = self.state();
        s.purge(now);
        s.sessions
            .iter()
            .find(|v| same(&v.cookie, cookie))
            .map(|v| Live {
                cookie: v.cookie.clone(),
                did: v.did.clone(),
                account: v.account.clone(),
            })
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
        let body = if req.method == "POST" {
            &req.body[..]
        } else {
            b""
        };
        let Some(fields) = std::str::from_utf8(body).ok().and_then(Fields::parse) else {
            return self.refuse_request("malformed", 400, "That form could not be read.");
        };
        let field = |name: &str| fields.one(name);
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
            ("GET", "/callback") => self.callback(req),
            ("GET", "/passes") => self.passes_page(req),
            ("POST", "/passes") => {
                let session = self.session(req);
                let cookie = session.as_ref().map(|l| l.cookie.as_str());
                if !self.take_form_token(field("form"), Form::Passes, cookie) {
                    return self.refuse_request(
                        "form-token",
                        403,
                        "This form has expired. Sign in again to manage your passes.",
                    );
                }
                let tags: Vec<String> = fields.all("tag").map(str::to_string).collect();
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
        let Ok(browser) = token() else {
            return self.refuse_request("internal", 503, CLOSED);
        };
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
                s.signins.push(SignIn {
                    state,
                    browser: sha256_hex(browser.as_bytes()),
                    pending,
                    accepted,
                    expires: now + LIFETIME,
                });
                drop(s);
                self.log.write(
                    now,
                    Event::Begun {
                        allowlist: snap.commit,
                    },
                );
                let mut cookie = Zeroizing::new(String::with_capacity(128));
                cookie.push_str(SIGNIN_COOKIE);
                cookie.push('=');
                cookie.push_str(&browser);
                cookie.push_str(&format!(
                    "; Path=/callback; Max-Age={LIFETIME}; HttpOnly; SameSite=Lax"
                ));
                Response::see_other(url).with("Set-Cookie", std::mem::take(&mut *cookie))
            }
        }
    }

    fn callback_refused(&self, class: &'static str, allowlist: Option<String>) -> Response {
        self.log
            .write(self.now(), Event::Refused { class, allowlist });
        Response::page(400, pages::message("No pass", CALLBACK_REFUSED))
    }

    fn callback(&self, req: &Request) -> Response {
        let Some(params) = Fields::parse(&req.query) else {
            return self.callback_refused("malformed", None);
        };
        let one = |name: &str| params.one(name);
        let now = self.now();
        let browser = req.cookie(SIGNIN_COOKIE).map(|c| sha256_hex(c.as_bytes()));
        // M8 step 4: `state` names a live sign-in, and is used once; and
        // the browser is the one that began it. A wrong browser does not
        // use the sign-in up.
        let signin = {
            let mut s = self.state();
            s.purge(now);
            let found =
                one("state").and_then(|given| s.signins.iter().position(|x| same(&x.state, given)));
            match found {
                None => Err("state"),
                Some(i)
                    if !browser
                        .as_deref()
                        .is_some_and(|b| same(&s.signins[i].browser, b)) =>
                {
                    Err("browser")
                }
                Some(i) => Ok(s.signins.swap_remove(i)),
            }
        };
        let signin = match signin {
            Ok(s) => s,
            Err(class) => return self.callback_refused(class, None),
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
        let did = Zeroizing::new(signin.pending.did.clone());
        let accepted = signin.accepted.clone();
        let SignIn { pending, .. } = signin;
        let (revocation, checked) = oauth::finish(
            &*self.fetch,
            &self.settings.plc,
            &self.client,
            pending,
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
                    // One answer for not being listed at /callback (M9),
                    // whether the snapshot or the server says so.
                    CallError::Refused { class, .. } if class == "not-listed" => {
                        return Response::page(400, pages::message("No pass", CALLBACK_REFUSED));
                    }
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
            self.state().sessions.push(Session {
                cookie: cookie.clone(),
                did: did.clone(),
                account: admitted.account.clone(),
                expires: now + LIFETIME,
            });
            let mut c = Zeroizing::new(String::with_capacity(128));
            c.push_str(COOKIE);
            c.push('=');
            c.push_str(&cookie);
            c.push_str(&format!(
                "; Path=/passes; Max-Age={LIFETIME}; HttpOnly; SameSite=Strict"
            ));
            res_cookie = Some(std::mem::take(&mut *c));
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
        // The sign-in cookie is spent: the browser is told to drop it.
        let res = Response::page(200, body).with(
            "Set-Cookie",
            format!("{SIGNIN_COOKIE}=; Path=/callback; Max-Age=0; HttpOnly; SameSite=Lax"),
        );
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
        let Some(live) = self.session(req) else {
            return self.refuse_request(
                "session",
                403,
                "Your passes are listed here for 10 minutes after a sign-in. Sign in again to see them.",
            );
        };
        let listed = self.interface.passes(&live.did);
        self.log_call("passes", &listed.as_ref().map(|_| ()), Some(&live.account));
        match (listed, self.form_token(Form::Passes, Some(&live.cookie))) {
            (Ok(list), Some(t)) => Response::page(200, pages::passes(&list, &t)),
            _ => Response::page(
                503,
                pages::message("Unavailable", "Your passes could not be listed. Try again."),
            ),
        }
    }

    fn revoke_tags(&self, session: Option<Live>, tags: Vec<String>) -> Response {
        let Some(live) = session else {
            return self.refuse_request("session", 403, "Sign in again to manage your passes.");
        };
        let ok_tag =
            |t: &String| t.len() == 8 && t.bytes().all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7'));
        if tags.is_empty() || tags.len() > 64 || !tags.iter().all(ok_tag) {
            return self.refuse_request("malformed", 400, "Tick the passes to revoke.");
        }
        let done = self.interface.revoke(&live.did, &tags);
        self.log_call("revoke", &done.as_ref().map(|_| ()), Some(&live.account));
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
