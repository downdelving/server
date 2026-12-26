//! The tag test and the check on an account's requests (RFD 0012 W10, W17;
//! RFD 0009 Y1, Y2, Y4): the order of the path, refusals that name the
//! state or the act, a policy that fails closed, and refusals that change
//! nothing (F5).

use super::*;
use crate::event::Event;
use crate::table::Tag;

/// The base set with no `free` line: every character reads as pooled (0007
/// D18), so nothing is the account's own and nothing may be played.
const OWN_ONLY: &str = "commands play look go attach detach wait\nbase play character own\n";

/// What the store holds, to compare before and after a refusal.
fn snapshot(store: &SharedStore) -> (usize, LiveState) {
    (commits(store), store.state.lock().unwrap().clone())
}

fn only(a: &Answer) -> &Event {
    assert_eq!(a.events.len(), 1, "{}", text(a));
    &a.events[0]
}

fn go(exit: &str) -> Request {
    Request::Go {
        exit: exit.to_string(),
    }
}

/// W10: the tag is tested, then the check runs, then the built-in part, and
/// a refusal at each step is that step's own.
#[tokio::test]
async fn the_tag_is_tested_then_the_check_runs_then_the_command() {
    let store = SharedStore::default();
    // `go` is not listed, so the check refuses it whatever its exit.
    let policy = Policy::parse(
        "commands play look attach detach\nbase play character own\nbase play character free",
    )
    .unwrap();
    let (w, _t, _ticks) = begin_with(pool(1), &store, limits(), Some(policy));
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;

    // Unattached, an in-character command is refused for the state before
    // the check, which would refuse it too.
    let refused = ask(&w, a, go("nowhere")).await;
    assert_eq!(refused.status, Status::Refused);
    assert!(text(&refused).contains("unattached"), "{}", text(&refused));

    // The check comes before the built-in part: a character another account
    // holds is refused under the act. The refusal says why a character is
    // usually not free, and nothing of which account holds it (Y2).
    assert_eq!(ask(&w, b, attach(WALKER)).await.status, Status::Done);
    let refused = ask(&w, a, attach(WALKER)).await;
    assert_eq!(refused.status, Status::Refused);
    let said = text(&refused);
    assert!(
        said.starts_with(
            "server out: The act play was refused for now: this account may not play\n\
             .. > Walker\n\
             .. Another account may be playing it, or holding it since it detached."
        ),
        "{said}"
    );
    assert!(!said.contains("acct-b"), "{said}");
    // A refused attach still names what the account may attach to (W8).
    assert!(said.contains(&format!("> {WREN} (Wren)")), "{said}");

    // Attached, a command the policy does not list is refused by the check,
    // and its built-in part never looks for the exit.
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    let refused = ask(&w, a, go("nowhere")).await;
    assert_eq!(refused.status, Status::Refused);
    assert_eq!(
        render(&refused.events),
        "server in: The act play was refused: the policy lists no command go under\n\
         .. it. Nothing changed.\n"
    );
    // A listed one reaches its built-in part.
    assert_eq!(ask(&w, a, Request::Look).await.status, Status::Done);
}

/// W17: a refusal for the wrong state names the state, carries the
/// command's tag, and says what may be given next (W14).
#[tokio::test]
async fn in_character_while_unattached_is_refused_naming_the_state() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool(1), &store, limits());
    let a = opened(&w, "acct-a").await;
    for (r, name) in [(Request::Look, "look"), (go("east"), "go")] {
        let refused = ask(&w, a, r).await;
        assert_eq!(refused.status, Status::Refused);
        let e = only(&refused);
        assert_eq!(
            (e.kind, e.tag, e.voice.name()),
            (Kind::Refusal, Tag::In, "server")
        );
        assert_eq!(
            render(&refused.events),
            format!(
                "server in: This session is unattached, so it may give out-of-character\n\
                 .. commands only, and {name} is in character. Give attach to play a \
                 character.\n"
            )
        );
    }

    // Attached, an out-of-character command but `detach`, `board` and `read`
    // (RFD 0043) is refused, naming the state and the character it plays.
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    let refused = ask(&w, a, attach(WALKER)).await;
    assert_eq!(refused.status, Status::Refused);
    let e = only(&refused);
    assert_eq!((e.kind, e.tag), (Kind::Refusal, Tag::Out));
    assert_eq!(
        render(&refused.events),
        "server out: This session is attached to\n\
         .. > Wren\n\
         .. so it may give in-character commands, and of the others only detach and\n\
         .. the board tools; attach is out of character. Give detach first, then\n\
         .. attach.\n"
    );
    assert_eq!(hold(&store, WALKER), None);
    assert_eq!(ask(&w, a, Request::Detach).await.status, Status::Done);
}

/// Y17 item 4: with no policy, or one that is missing or malformed, the
/// check allows nothing, and says which act it refused.
#[tokio::test]
async fn a_missing_or_malformed_policy_refuses_every_command() {
    let missing = Policy::load(std::path::Path::new(
        "/nonexistent/downdelving/policy-for-a-test",
    ));
    let malformed = Policy::parse("commands play look go attach detach wait quit");
    assert!(missing.is_err() && malformed.is_err());

    for policy in [missing.ok(), malformed.ok()] {
        let store = SharedStore::default();
        let (w, _t, _ticks) = begin_with(pool(1), &store, limits(), policy);
        let a = opened(&w, "acct-a").await;
        let before = snapshot(&store);
        for r in [
            attach(WREN),
            Request::Attach { character: None },
            Request::Detach,
        ] {
            let refused = ask(&w, a, r).await;
            assert_eq!(refused.status, Status::Refused);
            assert_eq!(
                render(&refused.events),
                "server out: The act play was refused: this server has no policy it can read,\n\
                 .. so it allows nothing. Nothing changed. Try again later.\n"
            );
        }
        // The tag test still comes first.
        assert!(text(&ask(&w, a, Request::Look).await).contains("unattached"));
        assert_eq!(snapshot(&store), before);
        assert!(store.state.lock().unwrap().holds.is_empty());
    }

    // `start` names no policy: an account's session can do nothing, and the
    // milestone's sessions, which pass no check, are as they were.
    let store = SharedStore::default();
    let (w, _t, notes) = start(pool(1), Box::new(store.clone())).unwrap();
    assert_eq!(notes, vec![format!("{WALKER} placed in {FIRST}")]);
    let a = opened(&w, "acct-a").await;
    let refused = ask(&w, a, attach(WREN)).await;
    assert!(text(&refused).contains("no policy"), "{}", text(&refused));
    let m = w.open().await.unwrap();
    assert!(matches!(w.go(m, "east").await, Ok(Outcome::Done(_))));
}

/// Y4 read through the check: with no `free` line, a pooled character may
/// not be played, and a refused attach lists only what the lines allow.
#[tokio::test]
async fn without_a_free_line_no_pooled_character_may_be_played() {
    let store = SharedStore::default();
    let policy = Policy::parse(OWN_ONLY).unwrap();
    let (w, _t, _ticks) = begin_with(pool(1), &store, limits(), Some(policy));
    let a = opened(&w, "acct-a").await;
    let refused = ask(&w, a, attach(WREN)).await;
    assert_eq!(refused.status, Status::Refused);
    let said = text(&refused);
    assert!(said.contains("The act play was refused"), "{said}");
    assert!(said.contains("No character is free"), "{said}");
    assert!(
        said.replace("\n.. ", " ")
            .contains("trying again will not help"),
        "{said}"
    );
    assert!(!said.contains(&format!("{WALKER} (")), "{said}");

    // A bare attach passes the check, as some line allows play, and its
    // built-in part lists nothing.
    let bare = ask(&w, a, Request::Attach { character: None }).await;
    assert!(
        text(&bare).contains("No character is free"),
        "{}",
        text(&bare)
    );

    // An unknown character is refused by the check too, without a list of
    // anything the account may not play.
    let unknown = ask(&w, a, attach("characters/nobody")).await;
    assert!(
        text(&unknown).starts_with(
            "server out: The act play was refused: there is no character\n\
             .. > characters/nobody"
        ),
        "{}",
        text(&unknown)
    );
    assert!(store.state.lock().unwrap().holds.is_empty());
}

/// F5, and Y2's "nothing changes": a refusal at the tag test or the check
/// commits nothing, and does not renew the lease, so a session refused
/// while its character is present still lapses on time (W16).
#[tokio::test]
async fn nothing_changes_on_refusal() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(1),
        hold: 5,
        ..limits()
    };
    let (w, _t, ticks) = begin(pool(1), &store, limits);
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    let before = snapshot(&store);

    ticks.advance(Duration::from_millis(600));
    // The wrong state, for each session.
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Refused);
    assert_eq!(ask(&w, b, Request::Look).await.status, Status::Refused);
    // The check: Walker is held by acct-a.
    assert_eq!(ask(&w, b, attach(WALKER)).await.status, Status::Refused);
    assert_eq!(snapshot(&store), before);

    // Had the refusal renewed the lease, it would run to 1.6 s. It ran out
    // at 1 s: the next request is the return of W9, dated at expiry.
    ticks.advance(Duration::from_millis(400));
    let back = ask(&w, a, Request::Look).await;
    assert!(text(&back).contains("lease had lapsed"), "{}", text(&back));
    assert_eq!(hold(&store, WALKER).unwrap().away_since, None);
    let away: Vec<Option<u64>> = store
        .log
        .lock()
        .unwrap()
        .iter()
        .flat_map(|c| c.holds.iter())
        .filter(|(c, _)| c == WALKER)
        .map(|(_, h)| h.as_ref().unwrap().away_since)
        .collect();
    assert_eq!(away, [None, Some(1), None]);
}

/// The check reads a hold whose day has run out as ended, before anything
/// settles it, so it allows what the built-in part then carries out (D19).
#[tokio::test]
async fn the_check_sees_a_hold_end_before_it_is_settled() {
    let store = SharedStore::default();
    let limits = Limits {
        hold: 1,
        ..limits()
    };
    let (w, _t, ticks) = begin(pool(1), &store, limits);
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    assert_eq!(ask(&w, a, Request::Detach).await.status, Status::Done);

    let before = snapshot(&store);
    let refused = ask(&w, b, attach(WREN)).await;
    assert!(text(&refused).contains("The act play was refused"));
    assert_eq!(snapshot(&store), before);

    // A day later the hold has run out, unsettled: the check allows the
    // attach, and its built-in part ends the hold and takes the character.
    ticks.advance(Duration::from_secs(1));
    assert_eq!(hold(&store, WREN).unwrap().account, "acct-a");
    let took = ask(&w, b, attach(WREN)).await;
    assert_eq!(took.status, Status::Done, "{}", text(&took));
    assert_eq!(hold(&store, WREN).unwrap().account, "acct-b");
}

/// Every request is one row of the table (W10).
#[test]
fn every_request_is_a_row_of_the_table() {
    for (r, name) in [
        (Request::Look, "look"),
        (go("east"), "go"),
        (Request::Attach { character: None }, "attach"),
        (Request::Detach, "detach"),
        (Request::Wait { timeout: 0 }, "wait"),
    ] {
        assert_eq!(r.row().name, name);
    }
}

/// A session whose character's hold ended while it was away is told so by
/// its next request, whatever that is, and is not refused for a state it is
/// no longer really in (W17; W9; D19).
#[tokio::test]
async fn a_hold_that_ended_unseen_is_told_before_the_tag_test() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(1),
        hold: 1,
        ..limits()
    };
    let (w, _t, ticks) = begin(pool(1), &store, limits);
    let a = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    // The lease ran out at 1 s, and the hold a day (1 s) later.
    ticks.advance(Duration::from_secs(3));

    let told = ask(&w, a, attach(WALKER)).await;
    assert_eq!(told.status, Status::Refused);
    let said = text(&told);
    assert!(said.contains("This account's hold on\n.. > Wren"), "{said}");
    assert!(!said.contains("Give detach first"), "{said}");
    assert_eq!(hold(&store, WREN), None);

    // Unattached now: the next attach is carried out.
    let took = ask(&w, a, attach(WALKER)).await;
    assert_eq!(took.status, Status::Done, "{}", text(&took));
    assert_eq!(hold(&store, WALKER).unwrap().account, "acct-a");
}

/// A character held by another account is said to be held only when this
/// account could play it once free: with no `free` line, waiting never helps,
/// and the refusal says so even while holds made before stand.
#[tokio::test]
async fn a_hold_is_named_only_when_waiting_could_help() {
    let store = SharedStore::default();
    let (w, t, _ticks) = begin(pool(1), &store, limits());
    let a = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    let c = opened(&w, "acct-c").await;
    assert_eq!(ask(&w, c, attach(WALKER)).await.status, Status::Done);
    let b = opened(&w, "acct-b").await;
    let held = text(&ask(&w, b, Request::Attach { character: None }).await).replace("\n.. ", " ");
    assert!(held.contains("held by other"), "{held}");
    assert!(held.contains("may help"), "{held}");
    drop(w);
    t.join().unwrap();

    let policy = Policy::parse(OWN_ONLY).unwrap();
    let (w, _t, _ticks) = begin_with(pool(1), &store, limits(), Some(policy));
    let b = opened(&w, "acct-b").await;
    let barred = text(&ask(&w, b, Request::Attach { character: None }).await).replace("\n.. ", " ");
    assert!(barred.contains("will not help"), "{barred}");
    assert!(!barred.contains("held by"), "{barred}");
}
