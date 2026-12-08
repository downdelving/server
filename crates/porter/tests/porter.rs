//! The porter, end to end against a fake authorization server and PLC
//! directory and a fake of the server's interface (RFD 0019 M17 step 4).
//! Its list, verbatim, and the tests for each:
//!
//! - "a full enrolment": `a_full_enrolment`, `renewal_lists_other_passes_ticked`;
//! - "each refusal of M8": `m8_step_1_*`, `m8_step_2_*`, `m8_step_3_*`,
//!   `m8_step_4_*`, `m8_step_5_*`;
//! - "a replayed or unknown `state`, and a wrong `iss`":
//!   `an_unknown_replayed_or_expired_state_is_refused`, `a_wrong_iss_is_refused`;
//! - "revocation called when advertised":
//!   `revocation_is_called_when_advertised_and_not_otherwise`;
//! - "the `Host`, `Origin` and form-token refusals": `host_refusals`,
//!   `origin_refusals`, `form_token_refusals`;
//! - "the snapshot script, ...": `tests/snapshot_script.rs` and
//!   `snapshot::tests`; and here, `a_stale_or_missing_snapshot_closes_sign_in`,
//!   `a_removal_between_begin_and_callback_takes_effect`;
//! - "no token, code, pass or DID appears in the log, the data directory or
//!   any response but `/callback`": `no_secret_leaves_where_it_should_not`;
//! - "nothing listens beyond loopback": `nothing_listens_beyond_loopback`.
//!
//! And M4, M9, M14 and server issue #18 besides: `no_pass_unless_admit_succeeds`,
//! `the_interface_connects_per_call_and_never_beyond_its_cap`,
//! `rate_limits`, `sign_ins_in_progress_are_limited`, `revoke_takes_a_pass`,
//! `passes_lists_and_revokes_while_the_session_lives`.
//!
//! And the reviews of server #31: `an_idle_porter_drops_what_has_expired`,
//! `a_callback_from_another_browser_gets_no_pass`,
//! `tokens_in_a_refused_token_response_are_revoked`,
//! `not_listed_at_callback_has_one_answer`,
//! `the_log_records_the_account_of_passes_and_revoke`,
//! `a_slow_client_is_cut_off_at_the_deadline`; and `tests/binary.rs`.

mod common;

use std::collections::HashMap;
use std::fs;
use std::net::{TcpStream, UdpSocket};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use common::*;
use downdelving_porter::fetch::{form, parse_form};
use downdelving_porter::interface::Client;
use downdelving_porter::secret::{pass_hash, pass_tag};
use downdelving_porter::serve;
use serde_json::Value;

const REFUSED: &str = "The sign-in could not be completed, and no pass was issued.";
const NOT_BEGUN: &str = "The sign-in could not be begun with your provider.";

fn query(location: &str) -> HashMap<String, String> {
    parse_form(location.split_once('?').unwrap().1)
        .unwrap()
        .into_iter()
        .collect()
}

fn events(rig: &Rig) -> Vec<Value> {
    rig.log_text()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn refusals(rig: &Rig) -> Vec<String> {
    events(rig)
        .iter()
        .filter(|e| e["event"] == "sign-in-refused")
        .map(|e| e["class"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_full_enrolment() {
    let rig = Rig::new("full");
    let page = rig.get("/", None);
    assert_eq!(page.status, 200);
    // M13: the terms in full, the warning set apart, the ceiling, what is
    // recorded, and that this is a test instance.
    // The terms are rendered from their Markdown, and point 4 is set apart
    // in place, once.
    assert_eq!(page.body.matches("Operators, be warned").count(), 1);
    assert!(page.body.contains(
        "<li value=\"4\" class=\"warn\"><strong>Operators, be warned</strong> (the project owner&#39;s words): &quot;a warning&quot;.</li>"
    ));
    assert!(page.body.contains("<li value=\"3\">Who is bound.</li>"));
    assert!(!page.body.contains("**"));
    assert!(!page.body.contains("not a ruling"));
    assert!(page.body.contains("The content ceiling is R."));
    assert!(page.body.contains("permanently"));
    assert!(page.body.contains("test instance"));

    let begun = rig.begin(DID, "accept");
    assert_eq!(begun.status, 303);
    // The sign-in is bound to this browser by a cookie only `/callback`
    // gets, sent on the provider's cross-site redirect (Lax).
    let binding = begun.set_cookie_headers();
    assert_eq!(binding.len(), 1);
    let binding = binding[0];
    assert!(binding.starts_with("dd_signin="));
    for want in ["Path=/callback", "Max-Age=600", "HttpOnly", "SameSite=Lax"] {
        assert!(binding.contains(want), "{want} in {binding}");
    }
    let location = begun.header("location").unwrap().to_string();
    let q = query(&location);
    assert_eq!(
        q["client_id"],
        format!(
            "http://localhost?redirect_uri=http%3A%2F%2F127.0.0.1%3A{}%2Fcallback&scope=atproto",
            rig.port
        )
    );
    assert!(q["request_uri"].starts_with("urn:ietf:params:oauth:request_uri:"));

    let query = rig.provider.authorize(&location);
    let done = rig.get(&format!("/callback?{query}"), None);
    assert_eq!(done.status, 200, "{}", done.body);
    let pass = done.pass().expect("the pass is shown");
    assert_eq!(pass.len(), "ddpass1_".len() + 52);
    // No redirect, no pass in a header (M9).
    assert!(done.header("location").is_none());
    assert!(!done.headers.iter().any(|(_, v)| v.contains(&pass)));
    let set = done.set_cookie_headers();
    let cookie = set.iter().find(|c| c.starts_with("dd_porter=")).unwrap();
    // The browser session's cookie goes only to /passes, its one use.
    for want in ["Path=/passes", "Max-Age=600", "HttpOnly", "SameSite=Strict"] {
        assert!(cookie.contains(want), "{want} in {cookie}");
    }
    assert!(!cookie.contains(&pass) && !cookie.contains(&pass_hash(&pass)));
    // The sign-in cookie is spent.
    assert!(
        set.iter()
            .any(|c| c.starts_with("dd_signin=;") && c.contains("Max-Age=0"))
    );

    // The server was asked to admit the pass's hash, with the acceptance.
    let reqs = rig.server.requests();
    let admit = reqs.iter().find(|r| r["op"] == "admit").unwrap();
    assert_eq!(admit["did"], DID);
    assert_eq!(admit["accepted"], "1");
    assert_eq!(admit["hash"], pass_hash(&pass));

    // The provider session was ended, by its refresh token (M8 step 6).
    let revoked = rig.provider.state().revoked.clone();
    assert_eq!(revoked.len(), 1);
    assert!(revoked[0].0.starts_with("refresh-secret-"));
    assert_eq!(revoked[0].1, "refresh_token");

    let ev: Vec<String> = events(&rig)
        .iter()
        .map(|e| e["event"].as_str().unwrap().to_string())
        .collect();
    for want in [
        "sign-in-begun",
        "revocation",
        "interface",
        "sign-in-completed",
    ] {
        assert!(ev.contains(&want.to_string()), "{want} in {ev:?}");
    }
}

#[test]
fn m8_step_3_the_pushed_request_is_atproto_alone_s256_and_dpop() {
    let rig = Rig::new("par");
    let begun = rig.begin(DID, "accept");
    assert_eq!(begun.status, 303);
    let s = rig.provider.state();
    let par = s.pars.values().next().unwrap();
    assert_eq!(par.form["scope"], "atproto");
    assert_eq!(par.form["response_type"], "code");
    assert_eq!(par.form["code_challenge_method"], "S256");
    assert_eq!(par.form["code_challenge"].len(), 43);
    assert_eq!(par.form["login_hint"], DID);
    assert_eq!(
        par.form["redirect_uri"],
        format!("http://127.0.0.1:{}/callback", rig.port)
    );
    assert!(!par.form.contains_key("client_secret"));
    // DPoP with the server's nonce: the first try was refused for want of
    // one, the second carried it (the fake verifies each proof).
    let posts: Vec<&String> = s.calls.iter().filter(|c| c.starts_with("POST")).collect();
    assert_eq!(posts.len(), 2, "{posts:?}");
    assert_eq!(
        s.calls[..3],
        [
            format!("GET {PLC}/{DID}"),
            format!("GET {PDS}/.well-known/oauth-protected-resource"),
            format!("GET {ISSUER}/.well-known/oauth-authorization-server"),
        ]
    );
}

#[test]
fn m8_step_1_an_unlisted_did_or_not_a_did_plc_is_refused_before_any_call() {
    let rig = Rig::new("step1");
    for did in [UNLISTED, "did:web:example.com", "someone.bsky.social", ""] {
        let r = rig.begin(did, "accept");
        assert_eq!(r.status, 403);
        assert!(r.body.contains("That DID is not listed."), "{}", r.body);
    }
    assert!(rig.provider.state().calls.is_empty(), "no outbound call");
    assert_eq!(refusals(&rig), vec!["not-listed"; 4]);
    // Only the class, and the commit: nothing of what was typed.
    let log = rig.log_text();
    assert!(!log.contains(UNLISTED) && !log.contains("example.com") && !log.contains("bsky"));
}

#[test]
fn m8_step_2_resolution_and_metadata_refusals() {
    type Edit = fn(&mut Value);
    let cases: Vec<(&str, Quirks, &str)> = vec![
        (
            "doc names another DID",
            Quirks {
                doc: Some((|d: &mut Value| d["id"] = OTHER.into()) as Edit),
                ..Default::default()
            },
            "resolve",
        ),
        (
            "doc names no PDS",
            Quirks {
                doc: Some((|d: &mut Value| d["service"] = serde_json::json!([])) as Edit),
                ..Default::default()
            },
            "resolve",
        ),
        (
            "PDS over http",
            Quirks {
                doc: Some(
                    (|d: &mut Value| d["service"][0]["serviceEndpoint"] = "http://pds.test".into())
                        as Edit,
                ),
                ..Default::default()
            },
            "address",
        ),
        (
            "PDS at a loopback address",
            Quirks {
                doc: Some(
                    (|d: &mut Value| {
                        d["service"][0]["serviceEndpoint"] = "https://127.0.0.1".into()
                    }) as Edit,
                ),
                ..Default::default()
            },
            "address",
        ),
        (
            "PDS names two authorization servers",
            Quirks {
                resource: Some(
                    (|m: &mut Value| {
                        m["authorization_servers"] =
                            serde_json::json!([ISSUER, "https://auth2.test"])
                    }) as Edit,
                ),
                ..Default::default()
            },
            "metadata",
        ),
        (
            "PDS metadata for another resource",
            Quirks {
                resource: Some(
                    (|m: &mut Value| m["resource"] = "https://pds2.test".into()) as Edit,
                ),
                ..Default::default()
            },
            "metadata",
        ),
        (
            "issuer is not the origin fetched",
            Quirks {
                meta: Some((|m: &mut Value| m["issuer"] = "https://auth2.test".into()) as Edit),
                ..Default::default()
            },
            "metadata",
        ),
        (
            "no ES256",
            Quirks {
                meta: Some(
                    (|m: &mut Value| {
                        m["dpop_signing_alg_values_supported"] = serde_json::json!(["RS256"])
                    }) as Edit,
                ),
                ..Default::default()
            },
            "metadata",
        ),
        (
            "no atproto scope",
            Quirks {
                meta: Some(
                    (|m: &mut Value| m["scopes_supported"] = serde_json::json!(["openid"])) as Edit,
                ),
                ..Default::default()
            },
            "metadata",
        ),
        (
            "no iss parameter",
            Quirks {
                meta: Some(
                    (|m: &mut Value| {
                        m["authorization_response_iss_parameter_supported"] = false.into()
                    }) as Edit,
                ),
                ..Default::default()
            },
            "metadata",
        ),
        (
            "PAR not required",
            Quirks {
                meta: Some(
                    (|m: &mut Value| m["require_pushed_authorization_requests"] = false.into())
                        as Edit,
                ),
                ..Default::default()
            },
            "metadata",
        ),
        (
            "an endpoint on another origin",
            Quirks {
                meta: Some(
                    (|m: &mut Value| m["token_endpoint"] = "https://elsewhere.test/token".into())
                        as Edit,
                ),
                ..Default::default()
            },
            "metadata",
        ),
        (
            "the PAR refused",
            Quirks {
                par_fails: true,
                ..Default::default()
            },
            "par",
        ),
    ];
    for (what, quirks, class) in cases {
        let rig = Rig::new("step2");
        rig.provider.quirks(quirks);
        let r = rig.begin(DID, "accept");
        assert_eq!(r.status, 502, "{what}");
        assert!(r.body.contains(NOT_BEGUN), "{what}");
        assert_eq!(refusals(&rig), vec![class], "{what}");
        if class != "par" {
            assert!(
                !rig.provider
                    .state()
                    .calls
                    .iter()
                    .any(|c| c.starts_with("POST")),
                "{what}: nothing is sent to a server that fails its checks"
            );
        }
    }
}

/// Runs a sign-in to `/callback` with the provider misbehaving as `quirks`
/// at the token step: the answer.
fn callback_with(rig: &Rig, quirks: Quirks) -> Reply {
    let begun = rig.begin(DID, "accept");
    assert_eq!(begun.status, 303);
    rig.provider.quirks(quirks);
    let query = rig.provider.authorize(begun.header("location").unwrap());
    rig.get(&format!("/callback?{query}"), None)
}

#[test]
fn m8_step_4_a_scope_without_atproto_is_refused() {
    for scope in [Some("transition:generic".to_string()), None] {
        let rig = Rig::new("scope");
        let r = callback_with(
            &rig,
            Quirks {
                scope: Some(scope),
                ..Default::default()
            },
        );
        assert!(r.body.contains(REFUSED) && r.pass().is_none());
        assert_eq!(refusals(&rig), vec!["scope"]);
        assert!(!rig.server.ops().contains(&"admit".to_string()));
        // Tokens were issued, so the session is still ended.
        assert_eq!(rig.provider.state().revoked.len(), 1);
    }
}

#[test]
fn m8_step_4_a_token_type_other_than_dpop_is_refused() {
    let rig = Rig::new("tokentype");
    let r = callback_with(
        &rig,
        Quirks {
            token_type: Some("Bearer".into()),
            ..Default::default()
        },
    );
    assert!(r.body.contains(REFUSED) && r.pass().is_none());
    assert_eq!(refusals(&rig), vec!["token"]);
}

#[test]
fn m8_step_4_a_provider_error_is_refused() {
    let rig = Rig::new("denied");
    let begun = rig.begin(DID, "accept");
    let state = rig.provider.state().states[0].clone();
    let _ = begun;
    let r = rig.get(
        &format!(
            "/callback?{}",
            *form(&[
                ("state", &state),
                ("iss", ISSUER),
                ("error", "access_denied")
            ])
        ),
        None,
    );
    assert!(r.body.contains(REFUSED));
    assert_eq!(refusals(&rig), vec!["denied"]);
    assert!(rig.server.requests().is_empty());
}

#[test]
fn m8_step_5_a_sub_other_than_the_did_typed_is_refused() {
    let rig = Rig::new("sub");
    let r = callback_with(
        &rig,
        Quirks {
            sub: Some(OTHER.into()),
            ..Default::default()
        },
    );
    assert!(r.body.contains(REFUSED) && r.pass().is_none());
    assert_eq!(refusals(&rig), vec!["subject"]);
    assert!(rig.server.requests().is_empty());
    assert_eq!(rig.provider.state().revoked.len(), 1);
}

#[test]
fn m8_step_5_an_issuer_no_longer_the_dids_is_refused() {
    let rig = Rig::new("authority");
    let begun = rig.begin(DID, "accept");
    // Between the beginning and the callback, the DID moved to another PDS
    // with another authorization server.
    rig.provider
        .state()
        .dids
        .insert(DID.into(), "https://pds2.test".into());
    let query = rig.provider.authorize(begun.header("location").unwrap());
    let r = rig.get(&format!("/callback?{query}"), None);
    assert!(r.body.contains(REFUSED) && r.pass().is_none());
    assert_eq!(refusals(&rig), vec!["authority"]);
    assert!(rig.server.requests().is_empty());
}

#[test]
fn every_refusal_at_callback_is_answered_alike() {
    let mut bodies = Vec::new();
    for quirks in [
        Quirks {
            sub: Some(OTHER.into()),
            ..Default::default()
        },
        Quirks {
            scope: Some(None),
            ..Default::default()
        },
        Quirks {
            token_type: Some("Bearer".into()),
            ..Default::default()
        },
    ] {
        let rig = Rig::new("alike");
        let r = callback_with(&rig, quirks);
        bodies.push((r.status, r.body));
    }
    let rig = Rig::new("alike2");
    let r = rig.get("/callback?state=nothing&iss=x&code=y", None);
    bodies.push((r.status, r.body));
    assert!(bodies.windows(2).all(|w| w[0] == w[1]), "{bodies:?}");
}

#[test]
fn an_unknown_replayed_or_expired_state_is_refused() {
    let rig = Rig::new("state");
    // Unknown.
    let r = rig.get(
        &format!(
            "/callback?{}",
            *form(&[("state", "made-up"), ("iss", ISSUER), ("code", "c")])
        ),
        None,
    );
    assert!(r.body.contains(REFUSED));
    // Replayed: a completed callback, sent again.
    let begun = rig.begin(DID, "accept");
    let query = rig.provider.authorize(begun.header("location").unwrap());
    assert!(
        rig.get(&format!("/callback?{query}"), None)
            .pass()
            .is_some()
    );
    let again = rig.get(&format!("/callback?{query}"), None);
    assert!(again.body.contains(REFUSED) && again.pass().is_none());
    // Expired: more than 10 minutes after it began.
    let begun = rig.begin(DID, "accept");
    let query = rig.provider.authorize(begun.header("location").unwrap());
    rig.advance(601);
    snapshot(&rig.server_data, "b", &[DID], T0 + 600);
    let late = rig.get(&format!("/callback?{query}"), None);
    assert!(late.body.contains(REFUSED) && late.pass().is_none());
    assert_eq!(refusals(&rig), vec!["state", "state", "state"]);
    assert_eq!(rig.server.ops(), vec!["admit", "passes"], "one pass only");
}

#[test]
fn a_wrong_iss_is_refused_and_uses_up_the_state() {
    let rig = Rig::new("iss");
    let begun = rig.begin(DID, "accept");
    let query = rig.provider.authorize(begun.header("location").unwrap());
    let wrong = query.replace(
        form(&[("iss", ISSUER)]).as_str(),
        &form(&[("iss", "https://auth2.test")]),
    );
    assert_ne!(wrong, query);
    let r = rig.get(&format!("/callback?{wrong}"), None);
    assert!(r.body.contains(REFUSED));
    // The state was used once, by the refused attempt.
    let r = rig.get(&format!("/callback?{query}"), None);
    assert!(r.body.contains(REFUSED) && r.pass().is_none());
    assert_eq!(refusals(&rig), vec!["issuer", "state"]);
    assert!(rig.server.requests().is_empty());
}

#[test]
fn revocation_is_called_when_advertised_and_not_otherwise() {
    // Advertised: the refresh token, or the access token if none.
    let rig = Rig::new("rev1");
    assert!(rig.enrol("accept").pass().is_some());
    assert_eq!(rig.provider.state().revoked[0].1, "refresh_token");
    let rig = Rig::new("rev2");
    rig.provider.quirks(Quirks {
        no_refresh: true,
        ..Default::default()
    });
    assert!(rig.enrol("accept").pass().is_some());
    let r = rig.provider.state().revoked.clone();
    assert_eq!(r.len(), 1);
    assert!(r[0].0.starts_with("access-secret-"));
    assert_eq!(r[0].1, "access_token");

    // Not advertised: nothing is called, and the sign-in goes on.
    let rig = Rig::new("rev3");
    rig.provider.quirks(Quirks {
        no_revocation: true,
        ..Default::default()
    });
    assert!(rig.enrol("accept").pass().is_some());
    assert!(rig.provider.state().revoked.is_empty());
    assert!(
        !rig.provider
            .state()
            .calls
            .iter()
            .any(|c| c.contains("revoke"))
    );
    assert!(rig.log_text().contains("\"class\":\"not-advertised\""));

    // Advertised but failing: logged by class, and the sign-in goes on.
    let rig = Rig::new("rev4");
    rig.provider.quirks(Quirks {
        revocation_fails: true,
        ..Default::default()
    });
    assert!(rig.enrol("accept").pass().is_some());
    assert!(
        rig.log_text()
            .contains("\"event\":\"revocation\",\"class\":\"failed\"")
            || rig
                .log_text()
                .contains("\"class\":\"failed\",\"event\":\"revocation\"")
    );
}

#[test]
fn host_refusals() {
    let rig = Rig::new("host");
    for host in [
        format!("Host: localhost:{}\r\n", rig.port),
        "Host: 127.0.0.1\r\n".to_string(),
        format!("Host: 127.0.0.1:{}.evil.test\r\n", rig.port),
        "Host: evil.test\r\n".to_string(),
        format!("Host: [::1]:{}\r\n", rig.port),
        String::new(),
        format!("Host: 127.0.0.1:{0}\r\nHost: 127.0.0.1:{0}\r\n", rig.port),
    ] {
        for path in ["/", "/revoke", "/passes", "/callback?state=x"] {
            let r = rig.raw(&format!("GET {path} HTTP/1.1\r\n{host}\r\n"));
            assert_eq!(r.status, 400, "{host:?} {path}");
            assert!(!r.body.contains("form"), "no page");
        }
    }
    assert!(rig.provider.state().calls.is_empty());
}

#[test]
fn origin_refusals() {
    let rig = Rig::new("origin");
    let token = rig.index_token();
    let body = form(&[("form", &token), ("did", DID), ("terms", "accept")]);
    for origin in [
        String::new(),
        "Origin: null\r\n".into(),
        format!("Origin: http://localhost:{}\r\n", rig.port),
        "Origin: http://evil.test\r\n".into(),
        format!("Origin: https://127.0.0.1:{}\r\n", rig.port),
    ] {
        let r = rig.raw(&format!(
            "POST / HTTP/1.1\r\nHost: {}\r\n{origin}Content-Length: {}\r\n\r\n{}",
            rig.host(),
            body.len(),
            *body
        ));
        assert_eq!(r.status, 403, "{origin:?}");
    }
    assert!(rig.provider.state().calls.is_empty());
    // The token was not spent by the refusals.
    let ok = rig.post("/", &body, None);
    assert_eq!(ok.status, 303);
}

#[test]
fn form_token_refusals() {
    let rig = Rig::new("formtoken");
    let begin = |token: &str| {
        rig.post(
            "/",
            &form(&[("form", token), ("did", DID), ("terms", "accept")]),
            None,
        )
    };
    // None, made up, or from another form.
    assert_eq!(
        rig.post("/", &form(&[("did", DID), ("terms", "accept")]), None)
            .status,
        403
    );
    assert_eq!(begin("made-up").status, 403);
    let revoke_token = rig.get("/revoke", None).form_token().unwrap();
    assert_eq!(begin(&revoke_token).status, 403);
    // Used once.
    let token = rig.index_token();
    assert_eq!(begin(&token).status, 303);
    assert_eq!(begin(&token).status, 403);
    // Expired after 10 minutes.
    let token = rig.index_token();
    rig.advance(601);
    snapshot(&rig.server_data, "b", &[DID], T0 + 600);
    assert_eq!(begin(&token).status, 403);
    // A `/passes` token is good only with the session it was served to.
    let done = rig.enrol("accept");
    let cookie = done.cookie().unwrap();
    let token = rig.get("/passes", Some(&cookie)).form_token().unwrap();
    let tag = rig
        .server
        .requests()
        .iter()
        .find(|r| r["op"] == "admit")
        .unwrap()["hash"]
        .as_str()
        .map(pass_tag)
        .unwrap();
    let other = rig.enrol("keep").cookie().unwrap();
    let r = rig.post(
        "/passes",
        &form(&[("form", &token), ("tag", &tag)]),
        Some(&other),
    );
    assert_eq!(r.status, 403);
    let r = rig.post("/passes", &form(&[("form", &token), ("tag", &tag)]), None);
    assert_eq!(r.status, 403);
    let r = rig.post(
        "/passes",
        &form(&[("form", &token), ("tag", &tag)]),
        Some(&cookie),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let refused: Vec<Value> = events(&rig)
        .into_iter()
        .filter(|e| e["event"] == "request-refused")
        .collect();
    assert!(refused.iter().all(|e| e["class"] == "form-token"));
}

#[test]
fn a_stale_or_missing_snapshot_closes_sign_in() {
    // Stale: more than 24 hours since the fetch. Page `/` is not served.
    let rig = Rig::new("stale");
    rig.advance(24 * 3600 + 61);
    assert_eq!(rig.get("/", None).status, 503);
    assert_eq!(refusals(&rig), vec!["allowlist"]);

    // Gone between page `/` and the sign-in: refused before any call.
    let rig = Rig::new("stale2");
    let token = rig.index_token();
    fs::remove_file(rig.server_data.join("allowlist/current")).unwrap();
    let r = rig.post(
        "/",
        &form(&[("form", &token), ("did", DID), ("terms", "accept")]),
        None,
    );
    assert_eq!(r.status, 503);
    assert!(rig.provider.state().calls.is_empty());
    assert_eq!(refusals(&rig), vec!["allowlist"]);
}

#[test]
fn a_removal_between_begin_and_callback_takes_effect() {
    let rig = Rig::new("removal");
    let begun = rig.begin(DID, "accept");
    snapshot(&rig.server_data, "b", &[OTHER], T0);
    let query = rig.provider.authorize(begun.header("location").unwrap());
    let r = rig.get(&format!("/callback?{query}"), None);
    assert!(r.pass().is_none());
    assert!(rig.server.requests().is_empty());
    assert_eq!(refusals(&rig), vec!["not-listed"]);
}

#[test]
fn no_pass_unless_admit_succeeds() {
    for (mode, says) in [
        (Mode::RefuseAdmit("ledger"), "could not record"),
        (Mode::RefuseAdmit("allowlist"), "could not record"),
        (Mode::RefuseAdmit("failed"), "could not record"),
        (Mode::RefuseAdmit("terms"), "must accept the terms"),
        (Mode::CloseUnanswered, "could not record"),
    ] {
        let rig = Rig::new("noadmit");
        rig.server.set(mode);
        let r = rig.enrol("accept");
        assert!(r.pass().is_none(), "{mode:?}");
        assert!(r.body.contains(says), "{mode:?}: {}", r.body);
        assert!(r.header("set-cookie").is_none());
        assert!(!rig.log_text().contains("sign-in-completed"));
    }
    // The interface off: no socket at all.
    let rig = Rig::new("off");
    fs::remove_file(rig.server_data.join("porter/porter.sock")).unwrap();
    let r = rig.enrol("accept");
    assert!(r.pass().is_none());
    assert!(rig.log_text().contains("\"outcome\":\"unanswered\""));
}

#[test]
fn renewal_sends_no_acceptance_and_lists_other_passes_ticked() {
    let rig = Rig::new("renew");
    let first = rig.enrol("accept").pass().unwrap();
    let r = rig.enrol("keep");
    let second = r.pass().unwrap();
    let admits: Vec<Value> = rig
        .server
        .requests()
        .into_iter()
        .filter(|r| r["op"] == "admit")
        .collect();
    assert_eq!(admits[0]["accepted"], "1");
    assert_eq!(admits[1]["accepted"], Value::Null);
    // The first pass is listed, ticked; the new one is not listed.
    let first_tag = pass_tag(&pass_hash(&first));
    let second_tag = pass_tag(&pass_hash(&second));
    assert!(r.body.contains(&format!("value=\"{first_tag}\" checked")));
    assert!(!r.body.contains(&second_tag));
    // "Revoke these" revokes it.
    let done = rig.post(
        "/passes",
        &form(&[("form", &r.form_token().unwrap()), ("tag", &first_tag)]),
        Some(&r.cookie().unwrap()),
    );
    assert!(done.body.contains("1 passes were revoked"), "{}", done.body);
    let revoke = rig
        .server
        .requests()
        .into_iter()
        .rfind(|r| r["op"] == "revoke")
        .unwrap();
    assert_eq!(revoke["did"], DID);
    assert_eq!(revoke["tags"], serde_json::json!([first_tag]));
}

#[test]
fn passes_lists_and_revokes_while_the_session_lives() {
    let rig = Rig::new("passes");
    let done = rig.enrol("accept");
    let cookie = done.cookie().unwrap();
    let page = rig.get("/passes", Some(&cookie));
    assert_eq!(page.status, 200);
    let pass = done.pass().unwrap();
    assert!(page.body.contains(&pass_tag(&pass_hash(&pass))));
    assert!(!page.body.contains(&pass));
    // Without the cookie, or after 10 minutes, nothing.
    assert_eq!(rig.get("/passes", None).status, 403);
    assert_eq!(rig.get("/passes", Some("dd_porter=made-up")).status, 403);
    rig.advance(601);
    assert_eq!(rig.get("/passes", Some(&cookie)).status, 403);
}

#[test]
fn revoke_takes_a_pass() {
    let rig = Rig::new("revoke");
    let pass = rig.enrol("accept").pass().unwrap();
    let page = rig.get("/revoke", None);
    let r = rig.post(
        "/revoke",
        &form(&[
            ("form", &page.form_token().unwrap()),
            ("pass", &format!(" {pass}\n")),
        ]),
        None,
    );
    assert_eq!(r.status, 200);
    assert!(r.body.contains("If that pass was live, it is revoked now."));
    let last = rig.server.requests().pop().unwrap();
    assert_eq!(last["op"], "revoke-pass");
    assert_eq!(last["hash"], pass_hash(&pass));
    // An unknown pass gets the same answer.
    let page = rig.get("/revoke", None);
    let r2 = rig.post(
        "/revoke",
        &form(&[
            ("form", &page.form_token().unwrap()),
            ("pass", "ddpass1_unknown"),
        ]),
        None,
    );
    assert_eq!(r2.body, r.body);
    // Unanswered is not done.
    rig.server.set(Mode::CloseUnanswered);
    let page = rig.get("/revoke", None);
    let r3 = rig.post(
        "/revoke",
        &form(&[("form", &page.form_token().unwrap()), ("pass", &pass)]),
        None,
    );
    assert_eq!(r3.status, 503);
    assert!(r3.body.contains("Try again"));
}

#[test]
fn rate_limits() {
    let rig = Rig::new("rate");
    for i in 0..10 {
        assert_eq!(rig.begin(UNLISTED, "accept").status, 403, "{i}");
    }
    assert_eq!(rig.begin(DID, "accept").status, 429);
    rig.advance(60);
    snapshot(&rig.server_data, "b", &[DID], T0 + 60);
    assert_eq!(rig.begin(DID, "accept").status, 303);

    let revoke = |rig: &Rig| {
        let t = rig.get("/revoke", None).form_token().unwrap();
        rig.post(
            "/revoke",
            &form(&[("form", &t), ("pass", "ddpass1_x")]),
            None,
        )
        .status
    };
    for _ in 0..10 {
        assert_eq!(revoke(&rig), 200);
    }
    assert_eq!(revoke(&rig), 429);
}

#[test]
fn sign_ins_in_progress_are_limited() {
    let rig = Rig::new("busy");
    for i in 0..16 {
        if i % 10 == 9 {
            rig.advance(60);
            snapshot(
                &rig.server_data,
                &format!("s{i}"),
                &[DID],
                rig.clock.load(std::sync::atomic::Ordering::SeqCst),
            );
        }
        assert_eq!(rig.begin(DID, "accept").status, 303, "{i}");
    }
    rig.advance(60);
    snapshot(
        &rig.server_data,
        "z",
        &[DID],
        rig.clock.load(std::sync::atomic::Ordering::SeqCst),
    );
    assert_eq!(rig.begin(DID, "accept").status, 503);
}

#[test]
fn the_interface_connects_per_call_and_never_beyond_its_cap() {
    let rig = Rig::new("cap");
    rig.server
        .delay_ms
        .store(200, std::sync::atomic::Ordering::SeqCst);
    let client = Arc::new(Client::new(&rig.server_data));
    let threads: Vec<_> = (0..12)
        .map(|_| {
            let c = client.clone();
            thread::spawn(move || c.revoke_pass(&"0".repeat(64)))
        })
        .collect();
    for t in threads {
        assert!(t.join().unwrap().is_ok());
    }
    assert_eq!(rig.server.requests().len(), 12, "one request a connection");
    let max = rig
        .server
        .max_open
        .load(std::sync::atomic::Ordering::SeqCst);
    assert!(max <= 4, "at most the server's cap at once: {max}");
    assert_eq!(client.open_now(), 0);
}

#[test]
fn no_secret_leaves_where_it_should_not() {
    let rig = Rig::new("secrets");
    // A whole enrolment, a renewal, the pages, and some refusals.
    let first = rig.enrol("accept");
    let second = rig.enrol("keep");
    let cookie = second.cookie().unwrap();
    rig.get("/passes", Some(&cookie));
    let _ = callback_with(
        &rig,
        Quirks {
            sub: Some(OTHER.into()),
            ..Default::default()
        },
    );
    rig.provider.quirks(Quirks::default());
    rig.begin(UNLISTED, "accept");
    rig.get("/revoke", None);

    let mut secrets: Vec<String> = rig.provider.state().secrets.clone();
    secrets.extend(rig.provider.state().states.clone());
    let passes = [first.pass().unwrap(), second.pass().unwrap()];
    for p in &passes {
        secrets.push(p.clone());
        secrets.push(pass_hash(p));
    }
    secrets.push(cookie.split('=').nth(1).unwrap().to_string());
    let dids = [DID, OTHER, UNLISTED];

    // The log, and every file in the porter's data directory.
    let mut files = vec![];
    for e in fs::read_dir(&rig.porter_data).unwrap() {
        let e = e.unwrap();
        files.push((e.path(), fs::read_to_string(e.path()).unwrap()));
    }
    assert_eq!(files.len(), 1, "porter.log alone: {files:?}");
    for (path, text) in &files {
        for s in secrets.iter().map(String::as_str).chain(dids) {
            assert!(!text.contains(s), "{s} in {}", path.display());
        }
    }
    // Every response but /callback's: no token, code, pass, hash or DID.
    for page in rig.seen.lock().unwrap().iter() {
        // The request URI goes to the browser in the redirect to the
        // provider, as it must; it is no token.
        for s in secrets.iter().filter(|s| !s.starts_with("urn:")) {
            assert!(!page.contains(s.as_str()), "{s} in a response");
        }
        for d in dids {
            assert!(!page.contains(d), "{d} in a response");
        }
    }
    // /callback's: the pass, and no token, code, DID or hash.
    for page in rig.callbacks.lock().unwrap().iter() {
        for s in rig.provider.state().secrets.iter() {
            if s.starts_with("code-") {
                continue; // the browser sent the code; the answer does not echo it
            }
            assert!(!page.contains(s.as_str()), "{s} in /callback");
        }
        for p in &passes {
            assert!(!page.contains(&pass_hash(p)));
        }
        for d in dids {
            assert!(!page.contains(d), "{d} in /callback");
        }
    }
    for page in rig.callbacks.lock().unwrap().iter() {
        for s in rig
            .provider
            .state()
            .secrets
            .iter()
            .filter(|s| s.starts_with("code-"))
        {
            assert!(!page.contains(s.as_str()), "{s} echoed");
        }
    }
}

#[test]
fn nothing_listens_beyond_loopback() {
    let rig = Rig::new("loopback");
    // The listener is IPv4 loopback, whatever the port.
    let l = serve::bind(0).unwrap();
    assert!(l.local_addr().unwrap().ip().is_loopback());
    // Not on IPv6 loopback, nor on any other address of this machine.
    assert!(TcpStream::connect(("::1", rig.port)).is_err());
    // This machine's own address on its default route, found without
    // sending anything; skipped where there is none.
    let own = UdpSocket::bind("0.0.0.0:0")
        .and_then(|u| u.connect("192.0.2.1:9").map(|()| u))
        .and_then(|u| u.local_addr());
    match own {
        Ok(a) if !a.ip().is_loopback() && !a.ip().is_unspecified() => {
            let r = TcpStream::connect_timeout(
                &std::net::SocketAddr::new(a.ip(), rig.port),
                Duration::from_secs(2),
            );
            assert!(r.is_err(), "reachable on {}", a.ip());
        }
        _ => eprintln!("skipped: no address but loopback"),
    }
}

/// M7's "at most 10 minutes" holds with no request at all: the sweeper
/// drops sign-ins in progress (their keys, verifiers and DIDs), browser
/// sessions and form tokens once they expire.
#[test]
fn an_idle_porter_drops_what_has_expired() {
    let rig = Rig::new("idle");
    let done = rig.enrol("accept");
    assert_eq!(done.status, 200);
    let begun = rig.begin(OTHER, "accept");
    assert_eq!(begun.status, 303);
    let held = rig.porter.held();
    assert_eq!((held.signins, held.sessions), (1, 1));
    assert!(held.forms > 0);
    // Not yet: nothing is dropped before its time.
    rig.advance(599);
    thread::sleep(Duration::from_millis(200));
    assert_eq!(rig.porter.held().signins, 1);
    // Past it, and no request comes.
    rig.advance(2);
    let mut held = rig.porter.held();
    for _ in 0..100 {
        if held.signins + held.sessions + held.forms == 0 {
            break;
        }
        thread::sleep(Duration::from_millis(20));
        held = rig.porter.held();
    }
    assert_eq!(
        (held.signins, held.sessions, held.forms),
        (0, 0, 0),
        "dropped without a request"
    );
}

/// Whoever sees only the callback's URL (an extension, the history, another
/// local process) cannot take the pass: `/callback` wants the cookie `POST /`
/// set in the browser that began the sign-in. A callback without it does
/// not use the sign-in up.
#[test]
fn a_callback_from_another_browser_gets_no_pass() {
    let rig = Rig::new("bind");
    let begun = rig.begin(DID, "accept");
    let mine = begun.set_cookies()[0].clone();
    let query = rig.provider.authorize(begun.header("location").unwrap());
    let path = format!("/callback?{query}");
    for cookie in [
        None,
        Some("dd_signin=made-up".to_string()),
        Some(format!("{mine}x")),
        Some(format!("{mine}; {mine}")),
    ] {
        let r = rig.get_exactly(&path, cookie.as_deref());
        assert_eq!(r.status, 400, "{cookie:?}");
        assert!(r.body.contains(REFUSED));
        assert!(r.pass().is_none());
    }
    assert!(!rig.server.ops().contains(&"admit".to_string()));
    assert!(
        rig.provider.state().revoked.is_empty(),
        "no code was exchanged"
    );
    assert!(refusals(&rig).contains(&"browser".to_string()));
    // The browser that began it still finishes it.
    let r = rig.get_exactly(&path, Some(&mine));
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.pass().is_some());
}

/// M8 step 6, "whatever the checks found": a token response that is
/// refused but holds tokens still has them revoked.
#[test]
fn tokens_in_a_refused_token_response_are_revoked() {
    for q in [
        Quirks {
            token_no_nonce: true,
            ..Quirks::default()
        },
        Quirks {
            token_status: Some(400),
            ..Quirks::default()
        },
    ] {
        let rig = Rig::new("tokrefused");
        let r = callback_with(&rig, q);
        assert_eq!(r.status, 400);
        assert!(r.pass().is_none());
        let revoked = rig.provider.state().revoked.clone();
        assert_eq!(revoked.len(), 1, "{revoked:?}");
        assert!(revoked[0].0.starts_with("refresh-secret-"));
        assert!(refusals(&rig).contains(&"token".to_string()));
        assert!(!rig.server.ops().contains(&"admit".to_string()));
    }
}

/// One answer for not being listed at `/callback`, whether the snapshot or
/// the server's `admit` says so (M9).
#[test]
fn not_listed_at_callback_has_one_answer() {
    let rig = Rig::new("nl-admit");
    rig.server.set(Mode::RefuseAdmit("not-listed"));
    let by_server = rig.enrol("accept");

    let rig = Rig::new("nl-snap");
    let begun = rig.begin(DID, "accept");
    let query = rig.provider.authorize(begun.header("location").unwrap());
    snapshot(&rig.server_data, "b", &[OTHER], T0 - 60);
    let by_snapshot = rig.get(&format!("/callback?{query}"), None);

    assert_eq!(by_server.status, by_snapshot.status);
    assert_eq!(by_server.body, by_snapshot.body);
    assert!(by_server.body.contains(REFUSED));
}

/// M7: each interface call's account identifier, on `/passes` and its
/// revocations too.
#[test]
fn the_log_records_the_account_of_passes_and_revoke() {
    let rig = Rig::new("acctlog");
    let done = rig.enrol("accept");
    let cookie = done.cookie().unwrap();
    let page = rig.get("/passes", Some(&cookie));
    let tag = pass_tag(&pass_hash(&done.pass().unwrap()));
    let token = page.form_token().unwrap();
    let r = rig.post(
        "/passes",
        &form(&[("form", &token), ("tag", &tag)]),
        Some(&cookie),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let calls: Vec<Value> = events(&rig)
        .into_iter()
        .filter(|e| e["event"] == "interface")
        .collect();
    for op in ["admit", "passes", "revoke"] {
        assert!(
            calls
                .iter()
                .filter(|e| e["op"] == op)
                .all(|e| e["account"] == "acct-aaaabbbbccccddddeeeeffffgggghhhh"),
            "{op}: {calls:?}"
        );
        assert!(calls.iter().any(|e| e["op"] == op), "{op}");
    }
}

/// A client that sends a byte every second is cut off at the connection's
/// deadline, not served for as long as it trickles.
#[test]
fn a_slow_client_is_cut_off_at_the_deadline() {
    use std::io::{Read, Write};
    let rig = Rig::new("slow");
    let mut s = TcpStream::connect(("127.0.0.1", rig.port)).unwrap();
    let start = std::time::Instant::now();
    let head = format!("GET / HTTP/1.1\r\nHost: {}\r\nX: ", rig.host());
    s.write_all(head.as_bytes()).unwrap();
    // Set once, before the porter can close the socket: macOS refuses
    // `setsockopt` (EINVAL) on a socket the peer has shut down.
    s.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
    let mut closed = false;
    while start.elapsed() < serve::DEADLINE + Duration::from_secs(5) {
        thread::sleep(Duration::from_secs(1));
        if s.write_all(b"a").is_err() {
            closed = true;
            break;
        }
        let mut buf = [0u8; 16];
        match s.read(&mut buf) {
            Ok(0) => {
                closed = true;
                break;
            }
            Err(e)
                if e.kind() != std::io::ErrorKind::WouldBlock
                    && e.kind() != std::io::ErrorKind::TimedOut =>
            {
                closed = true;
                break;
            }
            _ => {}
        }
    }
    assert!(closed, "still open after {:?}", start.elapsed());
    assert!(start.elapsed() < serve::DEADLINE + Duration::from_secs(3));
}
