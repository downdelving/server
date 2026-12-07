//! atproto OAuth, as the porter uses it: identity authentication only, as a
//! localhost public client (RFD 0019 M8, M10; RFD 0008 I6 steps 3 and 4;
//! the atproto OAuth specification, <https://atproto.com/specs/oauth>, "the
//! specification").
//!
//! *Built here, on small upstream pieces.* M17 step 4 asks for "an upstream
//! atproto OAuth library under P4's licences". None was fit when this was
//! built (2026-12-07); the pull request that added this records the survey.
//! In short: `jacquard-oauth` is MPL-2.0, which `deny.toml` does not allow;
//! `atrium-oauth` 0.2.0 panics (`todo!()`) when a code exchange fails,
//! revokes the access token where M8 asks for the refresh token, keeps
//! sessions in a store, and puts the `state` value in an error; and those
//! and `atproto-oauth` and `proto-blue-oauth` each bring an HTTP stack of
//! 230 or more crates, and none refuses private addresses (M8 step 2). The
//! protocol the porter needs is small: three metadata fetches, PAR, one
//! token request and one revocation, each a form POST with a DPoP proof. So
//! it is written here, and every cryptographic step is upstream (RFD 0014
//! H6): ES256 signing by `p256`, hashing by `sha2`, TLS by `rustls`
//! (`crate::jose`, `crate::fetch`).
//!
//! # The flow (M8)
//!
//! [`resolve`]: the DID (a listed `did:plc`, checked by the caller before
//! any call, M8 step 1) at the PLC directory, then its PDS's
//! protected-resource metadata, then that one authorization server's
//! metadata, each checked as the specification requires ("Identity
//! Authentication"; "Authorization Server Metadata"). [`begin`]: a pushed
//! authorization request with `scope=atproto` alone, PKCE `S256` and DPoP,
//! and the URL to send the browser to. [`finish`], at `/callback`, once the
//! caller has matched `state` and `iss`: the token request, the scope and
//! identity checks, and the end of the provider session (M8 steps 4 to 6).
//!
//! *Stricter than the specification, where that narrows.* Every endpoint must
//! be on the issuer's own origin, and the PDS and the authorization server
//! are named by origin alone. An authorization server whose metadata does
//! not offer ES256, `atproto`, `S256`, PAR, the `iss` parameter, the
//! `authorization_code` grant, public clients (`none`) and client metadata
//! documents is refused, before anything is sent to it.
//!
//! *What is never kept* (M1). The DPoP key (`p256` zeroes it on drop), the
//! PKCE verifier and the DID are held in [`Pending`], zeroed when it is
//! dropped; the code, the forms that carry it, the verifier or a token
//! (`crate::fetch::form`), the token response's body and the tokens parsed
//! from it are each zeroed when dropped. None is ever written to a log, a
//! page, a file or the interface. No error here holds one, or a DID, a
//! handle or a URL: errors are [`Refusal`] classes. Not zeroed: `serde_json`
//! may make a temporary copy of a token while parsing one that holds escape
//! sequences, and the HTTP and TLS stacks' own buffers are beyond reach.

use serde_json::Value;
use zeroize::Zeroizing;

use crate::fetch::{self, Fetch, FetchError, Response, check_url, form};
use crate::jose::{DpopKey, pkce};
use crate::secret::token;

/// The PLC directory (RFD 0008 I2), the one place a `did:plc` is resolved.
pub const PLC_DIRECTORY: &str = "https://plc.directory";

/// Why a sign-in was refused, by class: what the porter's log records and
/// nothing else (M7, M9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The DID document could not be fetched or names no usable PDS.
    Resolve,
    /// The PDS's or authorization server's metadata could not be fetched,
    /// or does not meet the specification or the porter's rule.
    Metadata,
    /// The pushed authorization request was refused.
    Par,
    /// The provider answered the authorization with an error.
    Denied,
    /// The token request failed.
    Token,
    /// The token response's `scope` lacks `atproto` (M8 step 4).
    Scope,
    /// The token response's `sub` is not the DID typed (M8 step 5).
    Subject,
    /// The issuer that answered is no longer that DID's PDS's authorization
    /// server (M8 step 5).
    Authority,
    /// An outbound call was refused by the porter's rule (M8 step 2).
    Address,
    /// The porter could not draw randomness from the system.
    Internal,
}

impl Refusal {
    /// The class's name in the log.
    pub fn class(self) -> &'static str {
        match self {
            Refusal::Resolve => "resolve",
            Refusal::Metadata => "metadata",
            Refusal::Par => "par",
            Refusal::Denied => "denied",
            Refusal::Token => "token",
            Refusal::Scope => "scope",
            Refusal::Subject => "subject",
            Refusal::Authority => "authority",
            Refusal::Address => "address",
            Refusal::Internal => "internal",
        }
    }
}

fn fetch_refusal(e: FetchError, otherwise: Refusal) -> Refusal {
    match e {
        FetchError::Refused | FetchError::NotPublic => Refusal::Address,
        FetchError::Failed | FetchError::TooLarge => otherwise,
    }
}

/// The porter as a client: its `client_id` and `redirect_uri` (M10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientId {
    pub client_id: String,
    pub redirect_uri: String,
}

impl ClientId {
    /// M10's localhost client for the porter's port: `client_id`
    /// `http://localhost?redirect_uri=<encoded>&scope=atproto`, with
    /// `redirect_uri` `http://127.0.0.1:<port>/callback` ("Localhost Client
    /// Development": the origin is `http://localhost` with no port; redirects
    /// go to `127.0.0.1`, where "port numbers are not matched").
    pub fn localhost(port: u16) -> ClientId {
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");
        ClientId {
            client_id: format!(
                "http://localhost?{}",
                *form(&[("redirect_uri", &redirect_uri), ("scope", "atproto")])
            ),
            redirect_uri,
        }
    }
}

/// An authorization server, as its checked metadata describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    /// Its `issuer`: the origin its metadata was fetched from.
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub par_endpoint: String,
    /// Its `revocation_endpoint`, if it advertises one (M8 step 6).
    pub revocation_endpoint: Option<String>,
}

fn json_object(res: &Response) -> Option<serde_json::Map<String, Value>> {
    // "response must be an HTTP 200 (not 2xx or redirect), and must be a
    // valid JSON object with content type application/json".
    if res.status != 200 || res.content_type.as_deref() != Some("application/json") {
        return None;
    }
    match serde_json::from_slice(&res.body).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// `url` checked, and an origin alone (its path empty or `/`): the origin.
fn origin_only(url: &str) -> Option<String> {
    let u = check_url(url).ok()?;
    (u.rest == "/" && (url == u.origin || url == format!("{}/", u.origin))).then_some(u.origin)
}

/// `url` checked and on `origin`.
fn on_origin(url: &str, origin: &str) -> bool {
    check_url(url).is_ok_and(|u| u.origin == origin && url.starts_with(&format!("{origin}/")))
}

fn has(m: &serde_json::Map<String, Value>, key: &str, want: &str) -> bool {
    m.get(key)
        .and_then(Value::as_array)
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(want)))
}

/// The DID's PDS, by origin, from its document at the PLC directory.
fn pds_of(fetch: &dyn Fetch, plc: &str, did: &str) -> Result<String, Refusal> {
    let res = fetch
        .get(&format!("{plc}/{did}"))
        .map_err(|e| fetch_refusal(e, Refusal::Resolve))?;
    if res.status != 200 {
        return Err(Refusal::Resolve);
    }
    let doc: Value = serde_json::from_slice(&res.body).map_err(|_| Refusal::Resolve)?;
    if doc["id"].as_str() != Some(did) {
        return Err(Refusal::Resolve);
    }
    let services = doc["service"].as_array().ok_or(Refusal::Resolve)?;
    let mut found = services.iter().filter(|s| {
        let id = s["id"].as_str().unwrap_or("");
        (id == "#atproto_pds" || id == format!("{did}#atproto_pds"))
            && s["type"].as_str() == Some("AtprotoPersonalDataServer")
    });
    let (Some(pds), None) = (found.next(), found.next()) else {
        return Err(Refusal::Resolve);
    };
    let endpoint = pds["serviceEndpoint"].as_str().ok_or(Refusal::Resolve)?;
    match check_url(endpoint) {
        Err(FetchError::Refused) => Err(Refusal::Address),
        Err(_) => Err(Refusal::Resolve),
        Ok(_) => origin_only(endpoint).ok_or(Refusal::Resolve),
    }
}

/// The one authorization server the PDS names.
fn issuer_of(fetch: &dyn Fetch, pds: &str) -> Result<String, Refusal> {
    let res = fetch
        .get(&format!("{pds}/.well-known/oauth-protected-resource"))
        .map_err(|e| fetch_refusal(e, Refusal::Metadata))?;
    let m = json_object(&res).ok_or(Refusal::Metadata)?;
    if m.get("resource")
        .and_then(Value::as_str)
        .and_then(origin_only)
        != Some(pds.to_string())
    {
        return Err(Refusal::Metadata);
    }
    // "must contain an authorization_servers array of strings, with a
    // single element, which is a fully-qualified URL".
    match m.get("authorization_servers").and_then(Value::as_array) {
        Some(a) if a.len() == 1 => a[0].as_str().and_then(origin_only).ok_or(Refusal::Metadata),
        _ => Err(Refusal::Metadata),
    }
}

/// The authorization server's metadata, checked.
fn server(fetch: &dyn Fetch, issuer: &str) -> Result<Server, Refusal> {
    let res = fetch
        .get(&format!("{issuer}/.well-known/oauth-authorization-server"))
        .map_err(|e| fetch_refusal(e, Refusal::Metadata))?;
    let m = json_object(&res).ok_or(Refusal::Metadata)?;
    // "issuer: Must match the origin of the URL used to fetch the metadata
    // document itself."
    if m.get("issuer").and_then(Value::as_str) != Some(issuer) {
        return Err(Refusal::Metadata);
    }
    let endpoint = |key: &str| -> Result<String, Refusal> {
        match m.get(key).and_then(Value::as_str) {
            Some(u) if on_origin(u, issuer) => Ok(u.to_string()),
            _ => Err(Refusal::Metadata),
        }
    };
    let ok = has(&m, "dpop_signing_alg_values_supported", "ES256")
        && has(&m, "scopes_supported", "atproto")
        && has(&m, "code_challenge_methods_supported", "S256")
        && has(&m, "response_types_supported", "code")
        && has(&m, "grant_types_supported", "authorization_code")
        && has(&m, "token_endpoint_auth_methods_supported", "none")
        && m.get("authorization_response_iss_parameter_supported") == Some(&Value::Bool(true))
        && m.get("require_pushed_authorization_requests") == Some(&Value::Bool(true))
        && m.get("client_id_metadata_document_supported") == Some(&Value::Bool(true));
    if !ok {
        return Err(Refusal::Metadata);
    }
    Ok(Server {
        issuer: issuer.to_string(),
        authorization_endpoint: endpoint("authorization_endpoint")?,
        token_endpoint: endpoint("token_endpoint")?,
        par_endpoint: endpoint("pushed_authorization_request_endpoint")?,
        revocation_endpoint: match m.get("revocation_endpoint") {
            None => None,
            Some(_) => Some(endpoint("revocation_endpoint")?),
        },
    })
}

/// Resolves `did` to its authorization server (M8 step 2): PLC directory,
/// PDS, protected-resource metadata, authorization-server metadata.
pub fn resolve(fetch: &dyn Fetch, plc: &str, did: &str) -> Result<Server, Refusal> {
    let pds = pds_of(fetch, plc, did)?;
    let issuer = issuer_of(fetch, &pds)?;
    server(fetch, &issuer)
}

/// A sign-in between [`begin`] and [`finish`]: held in memory only, for at
/// most 10 minutes (M7). `Debug` shows nothing of it.
pub struct Pending {
    pub did: String,
    pub server: Server,
    key: DpopKey,
    verifier: Zeroizing<String>,
    nonce: Option<String>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.did);
    }
}

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pending(..)")
    }
}

/// A form POST with a DPoP proof, retried once with the server's nonce if
/// it asks for one (`use_dpop_nonce`; the specification: "Clients should be
/// resilient to unexpected nonce updates in the form of HTTP 4xx errors").
/// The nonce the server last gave is kept for the next request to it. A
/// response without a `DPoP-Nonce` header is refused ("Clients must reject
/// responses missing a DPoP-Nonce header ... if the request included
/// DPoP"). Such a response is still returned with the refusal, so that
/// tokens it may hold can be revoked ([`finish`]).
fn dpop_post(
    fetch: &dyn Fetch,
    key: &DpopKey,
    nonce: &mut Option<String>,
    url: &str,
    body: &str,
    now: u64,
    otherwise: Refusal,
) -> Result<Response, (Refusal, Option<Response>)> {
    for _ in 0..2 {
        let proof = key
            .proof("POST", url, now, nonce.as_deref())
            .map_err(|_| (Refusal::Internal, None))?;
        let res = fetch
            .post_form(url, &proof, body)
            .map_err(|e| (fetch_refusal(e, otherwise), None))?;
        let given = res.dpop_nonce.clone();
        let Some(given) = given else {
            return Err((otherwise, Some(res)));
        };
        let asks = (res.status == 400 || res.status == 401)
            && serde_json::from_slice::<Value>(&res.body)
                .is_ok_and(|v| v["error"].as_str() == Some("use_dpop_nonce"));
        let changed = nonce.as_deref() != Some(given.as_str());
        *nonce = Some(given);
        if asks && changed {
            continue;
        }
        return Ok(res);
    }
    Err((otherwise, None))
}

/// Begins a sign-in for `did`, a listed `did:plc` (M8 steps 2 and 3): the
/// pending sign-in, its `state`, and the URL to send the browser to.
pub fn begin(
    fetch: &dyn Fetch,
    plc: &str,
    client: &ClientId,
    did: &str,
    now: u64,
) -> Result<(Pending, Zeroizing<String>, String), Refusal> {
    let server = resolve(fetch, plc, did)?;
    let key = DpopKey::generate().map_err(|_| Refusal::Internal)?;
    let (verifier, challenge) = pkce().map_err(|_| Refusal::Internal)?;
    let state = token().map_err(|_| Refusal::Internal)?;
    let body = form(&[
        ("client_id", &client.client_id),
        ("response_type", "code"),
        ("redirect_uri", &client.redirect_uri),
        // "A client may include only the atproto scope if they only need
        // account authentication" (M8 step 3).
        ("scope", "atproto"),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("login_hint", did),
    ]);
    let mut nonce = None;
    let res = dpop_post(
        fetch,
        &key,
        &mut nonce,
        &server.par_endpoint,
        &body,
        now,
        Refusal::Par,
    )
    .map_err(|(e, _)| e)?;
    if res.status != 201 && res.status != 200 {
        return Err(Refusal::Par);
    }
    let v: Value = serde_json::from_slice(&res.body).map_err(|_| Refusal::Par)?;
    let request_uri = v["request_uri"].as_str().ok_or(Refusal::Par)?;
    let sep = if server.authorization_endpoint.contains('?') {
        '&'
    } else {
        '?'
    };
    let url = format!(
        "{}{sep}{}",
        server.authorization_endpoint,
        *form(&[
            ("client_id", &client.client_id),
            ("request_uri", request_uri)
        ])
    );
    Ok((
        Pending {
            did: did.to_string(),
            server,
            key,
            verifier,
            nonce,
        },
        state,
        url,
    ))
}

/// A token response, as far as the porter reads it. The tokens are held
/// zeroed on drop; serde's and the HTTP stack's own buffers are beyond the
/// porter's reach, so zeroing is as far as its own copies go (M7).
#[derive(serde::Deserialize)]
struct Tokens {
    access_token: Zeroizing<String>,
    refresh_token: Option<Zeroizing<String>>,
    token_type: Option<String>,
    scope: Option<String>,
    sub: Option<String>,
}

/// How the provider session ended (M8 step 6), by class, for the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revocation {
    /// The revocation endpoint took the refresh token.
    Revoked,
    /// The metadata advertises no revocation endpoint.
    NotAdvertised,
    /// The endpoint refused, or could not be reached.
    Failed,
}

impl Revocation {
    pub fn class(self) -> &'static str {
        match self {
            Revocation::Revoked => "revoked",
            Revocation::NotAdvertised => "not-advertised",
            Revocation::Failed => "failed",
        }
    }
}

/// Finishes a sign-in at `/callback` (M8 steps 4 to 6), once the caller
/// has taken `pending` by its `state` (used once) and checked `iss`
/// against `pending.server.issuer`. Exchanges `code`; checks the scope, the
/// subject and the issuer's authority; and ends the provider session where
/// it is advertised, whatever the checks found, since tokens were issued.
/// Then everything from the provider is dropped (M1). Returns the
/// revocation's outcome (`None` if no tokens were issued, so there was no
/// session to end), and whether the identity was proved.
///
/// A token response that is refused (not 200, or missing `DPoP-Nonce`)
/// but whose body holds tokens is still revoked, where revocation is
/// advertised (M8 step 6: "whatever the checks found"; review of server
/// #31).
pub fn finish(
    fetch: &dyn Fetch,
    plc: &str,
    client: &ClientId,
    mut pending: Pending,
    code: &str,
    now: u64,
) -> (Option<Revocation>, Result<(), Refusal>) {
    let body = form(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", &client.redirect_uri),
        ("code_verifier", &pending.verifier),
        ("client_id", &client.client_id),
    ]);
    let (status, bytes, refused) = match dpop_post(
        fetch,
        &pending.key,
        &mut pending.nonce,
        &pending.server.token_endpoint,
        &body,
        now,
        Refusal::Token,
    ) {
        Ok(r) => (r.status, r.body, None),
        Err((e, Some(r))) => (r.status, r.body, Some(e)),
        Err((e, None)) => return (None, Err(e)),
    };
    drop(body);
    // Whatever the status, a body that holds tokens means tokens were
    // issued, and they are revoked below.
    let tokens: Option<Tokens> = serde_json::from_slice(&bytes).ok();
    drop(bytes);
    let Some(tokens) = tokens else {
        return (None, Err(refused.unwrap_or(Refusal::Token)));
    };

    // The checks (M8 steps 4 and 5).
    let checked = (|| {
        if let Some(r) = refused {
            return Err(r);
        }
        if status != 200 {
            return Err(Refusal::Token);
        }
        if !tokens
            .token_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("DPoP"))
        {
            return Err(Refusal::Token);
        }
        // "Clients should reject token responses if they don't contain a
        // scope field, or if the scope field does not contain atproto."
        if !tokens
            .scope
            .as_deref()
            .is_some_and(|s| s.split(' ').any(|x| x == "atproto"))
        {
            return Err(Refusal::Scope);
        }
        if tokens.sub.as_deref() != Some(pending.did.as_str()) {
            return Err(Refusal::Subject);
        }
        // "It is critical for the client to resolve the identity (DID
        // document), extract the declared PDS host, ... fetch the
        // Authorization Server metadata to confirm that the issuer field
        // matches the Authorization Server origin."
        match resolve(fetch, plc, &pending.did) {
            Ok(s) if s.issuer == pending.server.issuer => Ok(()),
            Ok(_) => Err(Refusal::Authority),
            Err(Refusal::Address) => Err(Refusal::Address),
            Err(_) => Err(Refusal::Authority),
        }
    })();

    // Ending the session (M8 step 6): the refresh token, or the access
    // token where none was issued.
    let revocation = match &pending.server.revocation_endpoint {
        None => Revocation::NotAdvertised,
        Some(url) => {
            let (tok, hint) = match &tokens.refresh_token {
                Some(r) => (r.as_str(), "refresh_token"),
                None => (tokens.access_token.as_str(), "access_token"),
            };
            let body = form(&[
                ("token", tok),
                ("token_type_hint", hint),
                ("client_id", &client.client_id),
            ]);
            let url = url.clone();
            match dpop_post(
                fetch,
                &pending.key,
                &mut pending.nonce,
                &url,
                &body,
                now,
                Refusal::Token,
            ) {
                Ok(r) if r.status == 200 => Revocation::Revoked,
                _ => Revocation::Failed,
            }
        }
    };
    // `pending` (the key and verifier), the tokens and the bodies are
    // dropped here, each zeroed.
    (Some(revocation), checked)
}

/// Re-exported for the porter's pages: the encoder for query values.
pub use fetch::encode;
