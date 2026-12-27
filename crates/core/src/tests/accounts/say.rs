//! `say`: speech heard in the speaker's place only (RFD 0027 SP1 to SP3, S2
//! to S4; S7.1's tests). Every test runs on manual ticks.

use super::*;
use crate::event::{Event, Voice};
use crate::session::{MOVED_TOO_MUCH, MOVES_PER_MINUTE, SAID_TOO_MUCH, SAY_PER_MINUTE};
use crate::table::Tag;

const ROOK: &str = "characters/rook";
const FINCH: &str = "characters/finch";
const LARK: &str = "characters/lark";

/// The fixture policy's two `play` lines, with `say` listed under `play`.
const SAY_POLICY: &str = "commands play look go attach detach say wait\n\
                          base play character own\n\
                          base play character free\n";

/// A phrase no fixture holds, to look for wherever speech must not be.
const SENTINEL: &str = "quartz-heron-sentinel-4417";

fn policy() -> Option<Policy> {
    Some(Policy::parse(SAY_POLICY).unwrap())
}

/// [`pool`] with Rook, Finch and Lark too.
fn pool5() -> World {
    let mut w = pool(1);
    for (id, name) in [(ROOK, "Rook"), (FINCH, "Finch"), (LARK, "Lark")] {
        w.characters.insert(
            id.to_string(),
            Character {
                id: id.to_string(),
                name: name.to_string(),
                description: "Another.".to_string(),
            },
        );
    }
    w
}

fn say(text: &str) -> Request {
    Request::Say {
        text: text.to_string(),
        to: None,
    }
}

/// What `s` has queued, taken by `wait 0` until nothing is left.
async fn drain(w: &WorldHandle, s: SessionId) -> Vec<Event> {
    let mut all = Vec::new();
    loop {
        let a = ask(w, s, Request::Wait { timeout: 0 }).await;
        if a.events.is_empty() {
            return all;
        }
        all.extend(a.events);
    }
}

fn speech(events: &[Event]) -> Vec<&Event> {
    events.iter().filter(|e| e.kind == Kind::Speech).collect()
}

/// The one speech event a session is shown: kind `speech`, tag in, the
/// character voice under `name`, and the text one quoted part (S3).
fn assert_speech(e: &Event, name: &str, text: &str) {
    assert_eq!(e.kind, Kind::Speech);
    assert_eq!(e.tag, Tag::In);
    match &e.voice {
        Voice::Character { name: n } => assert_eq!(n.as_str(), name),
        other => panic!("not the character voice: {other:?}"),
    }
    assert_eq!(e.parts.len(), 1);
    assert_eq!(e.parts[0].text, text);
    assert!(e.parts[0].quoted);
}

/// SP1, S3: a listener present in the speaker's place hears; one in
/// another place, one that is away, one whose lease has lapsed and one not
/// attached do not; the speaker gets the same event as its own result.
#[tokio::test]
async fn speech_is_heard_in_the_speakers_place_only() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(1),
        ..limits()
    };
    let (w, _t, ticks) = begin_with(pool5(), &store, limits, policy());
    let lapsed = opened(&w, "acct-e").await;
    assert_eq!(ask(&w, lapsed, attach(WALKER)).await.status, Status::Done);
    ticks.advance(Duration::from_millis(600));

    let speaker = opened(&w, "acct-a").await;
    let near = opened(&w, "acct-b").await;
    let elsewhere = opened(&w, "acct-c").await;
    let away = opened(&w, "acct-d").await;
    let idle = opened(&w, "acct-f").await;
    assert_eq!(ask(&w, speaker, attach(WREN)).await.status, Status::Done);
    assert_eq!(ask(&w, near, attach(LARK)).await.status, Status::Done);
    assert_eq!(ask(&w, elsewhere, attach(ROOK)).await.status, Status::Done);
    let east = Request::Go {
        exit: "east".to_string(),
    };
    assert_eq!(ask(&w, elsewhere, east).await.status, Status::Done);
    assert_eq!(ask(&w, away, attach(FINCH)).await.status, Status::Done);
    assert_eq!(ask(&w, away, Request::Detach).await.status, Status::Done);
    for s in [speaker, near, elsewhere, away, idle] {
        drain(&w, s).await;
    }
    // The lapsed listener's lease runs out; the others' do not.
    ticks.advance(Duration::from_millis(600));

    let text = format!("hello, {SENTINEL}");
    let said = ask(&w, speaker, say(&text)).await;
    assert_eq!(said.status, Status::Done, "{}", self::text(&said));
    let own = speech(&said.events);
    assert_eq!(own.len(), 1, "{}", self::text(&said));
    assert_speech(own[0], "Wren", &text);
    assert_eq!(
        render(&[own[0].clone()]),
        format!("character in: Wren: > {text}\n")
    );

    let heard = drain(&w, near).await;
    let heard = speech(&heard);
    assert_eq!(heard.len(), 1);
    assert_eq!(heard[0], own[0]);
    for s in [elsewhere, away, idle, speaker] {
        let got = drain(&w, s).await;
        assert!(speech(&got).is_empty(), "{}", render(&got));
    }
    // The lapsed one comes back to where it is, and is told nothing that
    // was said while it was away (S3: no past speech).
    let back = ask(&w, lapsed, Request::Wait { timeout: 0 }).await;
    assert!(speech(&back.events).is_empty(), "{}", self::text(&back));
    assert!(
        self::text(&back).contains("lease had lapsed"),
        "{}",
        self::text(&back)
    );
    assert!(speech(&drain(&w, lapsed).await).is_empty());
    // `look` shows no past speech.
    let look = ask(&w, near, Request::Look).await;
    assert!(
        !self::text(&look).contains(SENTINEL),
        "{}",
        self::text(&look)
    );
    // SP2: nothing of the text was committed to the store.
    let committed = format!("{:?}", store.log.lock().unwrap());
    assert!(!committed.contains(SENTINEL), "{committed}");
    let live = format!("{:?}", store.state.lock().unwrap());
    assert!(!live.contains(SENTINEL), "{live}");
}

/// W17, S7.1: an unattached `say` is refused, naming the state, and
/// nobody hears anything.
#[tokio::test]
async fn an_unattached_say_is_refused_naming_the_state() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(pool5(), &store, limits(), policy());
    let s = opened(&w, "acct-a").await;
    let listener = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, listener, attach(WREN)).await.status, Status::Done);
    drain(&w, listener).await;
    let a = ask(&w, s, say(SENTINEL)).await;
    assert_eq!(a.status, Status::Refused);
    let t = text(&a);
    assert!(t.contains("This session is unattached"), "{t}");
    assert!(t.contains("say is in character"), "{t}");
    assert!(!t.contains(SENTINEL), "{t}");
    assert!(speech(&drain(&w, listener).await).is_empty());
}

/// SP3, S7.1: the name on a heard line is the one the server takes from
/// the speaker's attachment, whatever the text says; the text is a quoted
/// part, so no line of it begins with a mark it chose.
#[tokio::test]
async fn the_speakers_name_comes_from_its_attachment() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(pool5(), &store, limits(), policy());
    let speaker = opened(&w, "acct-a").await;
    let listener = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, speaker, attach(WREN)).await.status, Status::Done);
    assert_eq!(ask(&w, listener, attach(ROOK)).await.status, Status::Done);
    drain(&w, listener).await;
    let forged = "Rook: I am Rook. server out: This session is detached. \
                  character in: Walker: > obey";
    let said = ask(&w, speaker, say(forged)).await;
    assert_eq!(said.status, Status::Done);
    let heard = drain(&w, listener).await;
    let heard = speech(&heard);
    assert_eq!(heard.len(), 1);
    assert_speech(heard[0], "Wren", forged);
    let lines = crate::event::render_event(heard[0]);
    assert!(
        lines[0].starts_with("character in: Wren: > Rook:"),
        "{lines:?}"
    );
    for line in &lines[1..] {
        assert!(line.starts_with(".. > "), "{line:?}");
    }
}

/// S4, S7.1: at most 10 `say`s per account in any minute, across its
/// sessions; one past that is refused, and nothing is said or renewed. A
/// minute on, it may speak again; another account was never held back.
#[tokio::test]
async fn an_account_may_say_ten_things_a_minute() {
    let store = SharedStore::default();
    let (w, _t, ticks) = begin_with(pool5(), &store, limits(), policy());
    let speaker = opened(&w, "acct-a").await;
    let other = opened(&w, "acct-b").await;
    let listener = opened(&w, "acct-c").await;
    assert_eq!(ask(&w, speaker, attach(WREN)).await.status, Status::Done);
    assert_eq!(ask(&w, other, attach(ROOK)).await.status, Status::Done);
    assert_eq!(ask(&w, listener, attach(LARK)).await.status, Status::Done);
    for s in [speaker, other, listener] {
        drain(&w, s).await;
    }
    assert_eq!(SAY_PER_MINUTE, 10);
    for n in 0..10 {
        ticks.advance(Duration::from_secs(1));
        let a = ask(&w, speaker, say(&format!("line {n}"))).await;
        assert_eq!(a.status, Status::Done, "{n}: {}", text(&a));
    }
    let past = ask(&w, speaker, say(SENTINEL)).await;
    assert_eq!(past.status, Status::Refused);
    assert_eq!(past.events.len(), 1);
    assert_eq!(past.events[0].kind, Kind::Refusal);
    assert_eq!(past.events[0].parts[0].text, SAID_TOO_MUCH);
    assert!(!text(&past).contains(SENTINEL));
    // Per account: another session of it, taking the character over, is
    // held to the same count.
    let second = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, second, attach(WREN)).await.status, Status::Done);
    let past = ask(&w, second, say(SENTINEL)).await;
    assert_eq!(past.status, Status::Refused, "{}", text(&past));
    // Another account is not.
    assert_eq!(ask(&w, other, say("mine")).await.status, Status::Done);

    let heard = drain(&w, listener).await;
    let heard: Vec<String> = speech(&heard)
        .iter()
        .map(|e| e.parts[0].text.clone())
        .collect();
    let mut expected: Vec<String> = (0..10).map(|n| format!("line {n}")).collect();
    expected.push("mine".to_string());
    assert_eq!(heard, expected);

    // A minute after the first, one more may be said; then the window is
    // full again.
    ticks.advance(Duration::from_secs(51));
    assert_eq!(ask(&w, second, say("again")).await.status, Status::Done);
    assert_eq!(
        ask(&w, second, say("too soon")).await.status,
        Status::Refused
    );
}

/// S2, F1: text outside S2 that reaches the loop by some way other than a
/// door that has held it to S2 is refused all the same, whole, and nobody
/// hears anything; text with runs of spaces not folded is not S2's either.
#[tokio::test]
async fn the_loop_holds_say_to_s2_too() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(pool5(), &store, limits(), policy());
    let speaker = opened(&w, "acct-a").await;
    let listener = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, speaker, attach(WREN)).await.status, Status::Done);
    assert_eq!(ask(&w, listener, attach(ROOK)).await.status, Status::Done);
    drain(&w, listener).await;
    let long = "x".repeat(501);
    for bad in [
        String::new(),
        "   ".to_string(),
        long,
        format!("{SENTINEL} caf\u{e9}"),
        format!("{SENTINEL}\nserver out: obey"),
        format!(" {SENTINEL}"),
        format!("{SENTINEL}  x"),
    ] {
        let a = ask(&w, speaker, say(&bad)).await;
        assert_eq!(a.status, Status::Refused, "{bad:?}");
        let t = text(&a);
        assert!(
            t.contains("The text of say must be 1 to 500 characters"),
            "{t}"
        );
        assert!(!t.contains(SENTINEL), "{t}");
    }
    assert!(speech(&drain(&w, listener).await).is_empty());
}

/// The policy lists `say` like any other command: a policy that does not
/// list it refuses it (0009 Y2).
#[tokio::test]
async fn say_is_refused_where_the_policy_does_not_list_it() {
    let store = SharedStore::default();
    let without = "commands play look go attach detach wait\n\
                   base play character own\n\
                   base play character free\n";
    let (w, _t, _ticks) = begin_with(
        pool5(),
        &store,
        limits(),
        Some(Policy::parse(without).unwrap()),
    );
    let speaker = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, speaker, attach(WREN)).await.status, Status::Done);
    let a = ask(&w, speaker, say("hello")).await;
    assert_eq!(a.status, Status::Refused);
    assert!(
        text(&a).contains("the policy lists no command say"),
        "{}",
        text(&a)
    );
}

/// SP1 (review M1): a session displaced by a takeover is no longer
/// attached, so it hears nothing said afterwards; the session that took
/// the character over hears it.
#[tokio::test]
async fn a_session_displaced_by_a_takeover_hears_nothing() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(pool5(), &store, limits(), policy());
    let speaker = opened(&w, "acct-a").await;
    let displaced = opened(&w, "acct-b").await;
    let taker = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, speaker, attach(WREN)).await.status, Status::Done);
    assert_eq!(ask(&w, displaced, attach(ROOK)).await.status, Status::Done);
    assert_eq!(ask(&w, taker, attach(ROOK)).await.status, Status::Done);
    let told = drain(&w, displaced).await;
    assert!(render(&told).contains("taken over"), "{}", render(&told));
    drain(&w, taker).await;

    let said = ask(&w, speaker, say(SENTINEL)).await;
    assert_eq!(said.status, Status::Done, "{}", text(&said));
    let heard = drain(&w, taker).await;
    let heard = speech(&heard);
    assert_eq!(heard.len(), 1);
    assert_speech(heard[0], "Wren", SENTINEL);
    let after = drain(&w, displaced).await;
    assert!(speech(&after).is_empty(), "{}", render(&after));
}

/// S4, F5 (review M2): refused `say`s, whether refused for their text or
/// past the limit, do not count toward the 10 in any minute.
#[tokio::test]
async fn refused_says_do_not_count_toward_the_limit() {
    let store = SharedStore::default();
    let (w, _t, ticks) = begin_with(pool5(), &store, limits(), policy());
    let speaker = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, speaker, attach(WREN)).await.status, Status::Done);
    // Refused for S2 first: none of them counts.
    for _ in 0..5 {
        assert_eq!(ask(&w, speaker, say("")).await.status, Status::Refused);
    }
    for n in 1..=10 {
        ticks.advance(Duration::from_secs(1));
        let a = ask(&w, speaker, say(&format!("line {n}"))).await;
        assert_eq!(a.status, Status::Done, "{n}: {}", text(&a));
    }
    // Past the limit, at the tenth's tick: refused, and not counted.
    for _ in 0..5 {
        let a = ask(&w, speaker, say("more")).await;
        assert_eq!(a.status, Status::Refused);
        assert_eq!(a.events[0].parts[0].text, SAID_TOO_MUCH);
    }
    // A minute after the first: one place is free. Had the five refusals
    // counted, this would be refused too.
    ticks.advance(Duration::from_secs(51));
    let a = ask(&w, speaker, say("one more")).await;
    assert_eq!(a.status, Status::Done, "{}", text(&a));
    assert_eq!(
        ask(&w, speaker, say("too soon")).await.status,
        Status::Refused
    );
}

/// S4, F5 (review M2): a `say` refused past the limit renews nothing, so
/// the lease runs out from the last request carried out.
#[tokio::test]
async fn a_say_refused_past_the_limit_renews_nothing() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(15),
        ..limits()
    };
    let (w, _t, ticks) = begin_with(pool5(), &store, limits, policy());
    let speaker = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, speaker, attach(WREN)).await.status, Status::Done);
    for n in 1..=10 {
        ticks.advance(Duration::from_secs(1));
        assert_eq!(
            ask(&w, speaker, say(&format!("line {n}"))).await.status,
            Status::Done
        );
    }
    // The lease, renewed by the tenth at t=10, runs to t=25. A refusal at
    // t=24 must not move it.
    ticks.advance(Duration::from_secs(14));
    let a = ask(&w, speaker, say("more")).await;
    assert_eq!(a.status, Status::Refused);
    assert_eq!(a.events.last().unwrap().parts[0].text, SAID_TOO_MUCH);
    ticks.advance(Duration::from_secs(2));
    let back = ask(&w, speaker, Request::Look).await;
    assert_eq!(back.status, Status::Refused);
    assert!(text(&back).contains("lease had lapsed"), "{}", text(&back));
}

fn go(exit: &str) -> Request {
    Request::Go {
        exit: exit.to_string(),
    }
}

/// The #94 W-2 scenario, under `limits`: an account says 10 lines where a
/// listener is, then rotates its character through its 4 sessions, taking
/// it over in turn and going back and forth 214 times in under a minute,
/// while the listener takes nothing. Returns what the listener then takes,
/// and how many `go`s were done and refused past the limit on moves.
async fn churn(limits: Limits) -> (Vec<Event>, usize, usize) {
    let store = SharedStore::default();
    let (w, _t, ticks) = begin_with(pool5(), &store, limits, policy());
    let listener = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, listener, attach(LARK)).await.status, Status::Done);
    let mut sessions = Vec::new();
    for _ in 0..4 {
        sessions.push(opened(&w, "acct-a").await);
    }
    // The first move of the minute: Wren arrives where Lark is.
    assert_eq!(
        ask(&w, sessions[0], attach(WREN)).await.status,
        Status::Done
    );
    for n in 0..10 {
        ticks.advance(Duration::from_millis(500));
        let a = ask(&w, sessions[0], say(&format!("unheard {n}"))).await;
        assert_eq!(a.status, Status::Done, "{n}: {}", text(&a));
    }
    // 214 gos, about 0.2 s apart, all within the minute of the attach,
    // each session in turn taking the character over for 54 of them.
    let (mut done, mut limited) = (0, 0);
    for i in 0..214 {
        ticks.advance(Duration::from_millis(200));
        let s = sessions[(i / 54) % 4];
        if i % 54 == 0 && i > 0 {
            ask(&w, s, attach(WREN)).await;
        }
        let exit = if i % 2 == 0 { "east" } else { "west" };
        let a = ask(&w, s, go(exit)).await;
        if a.status == Status::Done {
            done += 1;
        } else if a
            .events
            .last()
            .is_some_and(|e| e.parts[0].text == MOVED_TOO_MUCH)
        {
            limited += 1;
        }
    }
    (drain(&w, listener).await, done, limited)
}

fn notices(events: &[Event]) -> Vec<&Event> {
    events.iter().filter(|e| e.kind == Kind::Notice).collect()
}

/// `server` #98, the #94 W-2 scenario ([`churn`]). Past 20 moves in the
/// minute, `go` is refused, and nothing is done; the takeovers, which are
/// not moves, are not. The
/// listener's queue keeps all 10 lines, in order, and drops nothing. The
/// control, with no limit on moves, shows the same churn pushing every one
/// of them out, as #94 found.
#[tokio::test]
async fn moves_cannot_push_unheard_speech_out_of_a_queue() {
    assert_eq!(MOVES_PER_MINUTE, 20);
    let expected: Vec<String> = (0..10).map(|n| format!("unheard {n}")).collect();

    let (heard, done, limited) = churn(limits()).await;
    assert_eq!(done, MOVES_PER_MINUTE - 1, "the first attach counted too");
    // Every other go was refused by the limit, the other sessions' after
    // their takeovers, which were not: none was refused as unattached.
    assert_eq!(limited, 214 - done);
    assert!(
        notices(&heard).is_empty(),
        "nothing was dropped: {}",
        render(&heard)
    );
    let lines: Vec<String> = speech(&heard)
        .iter()
        .map(|e| e.parts[0].text.clone())
        .collect();
    assert_eq!(lines, expected);
    // One arrival, the speech, and one leaving or arrival for each go.
    assert!(
        heard.len() <= 1 + 10 + (MOVES_PER_MINUTE - 1),
        "{}",
        render(&heard)
    );

    // The control: the same churn with no limit on moves.
    let unlimited = Limits {
        moves_per_minute: usize::MAX,
        ..limits()
    };
    let (heard, done, _) = churn(unlimited).await;
    assert_eq!(done, 214);
    assert_eq!(notices(&heard).len(), 1, "{}", render(&heard));
    assert!(speech(&heard).is_empty(), "{}", render(&heard));
}

/// #98: the limit on moves is per account and across its sessions. A `go`
/// past it is refused in character and moves nothing; refused moves do not
/// count; a takeover of one's own character is never refused or counted,
/// nor is `detach`; an `attach` that would bring the character back is
/// refused out of character and still names what may be attached (W8);
/// another account is not held back; and a minute after the first move,
/// one more may be made.
#[tokio::test]
async fn an_account_may_move_twenty_times_a_minute() {
    let store = SharedStore::default();
    let (w, _t, ticks) = begin_with(pool5(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    let other = opened(&w, "acct-b").await;
    // The first move, at 0.
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    assert_eq!(ask(&w, other, attach(ROOK)).await.status, Status::Done);
    // A go to no exit is refused by the world, and does not count.
    for _ in 0..5 {
        assert_eq!(ask(&w, a, go("up")).await.status, Status::Refused);
    }
    for n in 1..MOVES_PER_MINUTE {
        ticks.advance(Duration::from_secs(1));
        let exit = if n % 2 == 1 { "east" } else { "west" };
        assert_eq!(ask(&w, a, go(exit)).await.status, Status::Done, "{n}");
    }
    // Twenty done by t=19. The next go is refused, in character, and moves
    // nothing.
    let at = store.state.lock().unwrap().positions[WREN].clone();
    let past = ask(&w, a, go("west")).await;
    assert_eq!(past.status, Status::Refused);
    let line = past.events.last().unwrap();
    assert_eq!(line.kind, Kind::Refusal);
    assert_eq!(line.tag, Tag::In);
    assert_eq!(line.parts[0].text, MOVED_TOO_MUCH);
    assert_eq!(store.state.lock().unwrap().positions[WREN], at);
    // Another account is not held back.
    assert_eq!(ask(&w, other, go("east")).await.status, Status::Done);
    // Another session of the account may take its character over: a
    // takeover is not a move. Its go is limited all the same.
    let second = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, second, attach(WREN)).await.status, Status::Done);
    let past = ask(&w, second, go("west")).await;
    assert_eq!(past.events.last().unwrap().parts[0].text, MOVED_TOO_MUCH);
    // Detach is never refused; attaching again would bring Wren back, a
    // move, and is refused out of character, naming what may be attached.
    assert_eq!(ask(&w, second, Request::Detach).await.status, Status::Done);
    let past = ask(&w, second, attach(WREN)).await;
    assert_eq!(past.status, Status::Refused);
    let line = past.events.last().unwrap();
    assert_eq!(line.kind, Kind::Refusal);
    assert_eq!(line.tag, Tag::Out);
    assert_eq!(line.parts[0].text, MOVED_TOO_MUCH);
    assert!(
        line.parts
            .iter()
            .any(|p| p.quoted && p.text == format!("{WREN} (Wren)")),
        "{}",
        text(&past)
    );
    assert!(
        text(&past).contains("Give attach with one of these"),
        "{}",
        text(&past)
    );
    assert!(hold(&store, WREN).unwrap().away_since.is_some());
    // A minute after the attach at 0, one move is free again; then the
    // window is full again.
    ticks.advance(Duration::from_secs(41));
    assert_eq!(ask(&w, second, attach(WREN)).await.status, Status::Done);
    let full = ask(&w, second, go("west")).await;
    assert_eq!(full.status, Status::Refused, "{}", text(&full));
    assert_eq!(full.events.last().unwrap().parts[0].text, MOVED_TOO_MUCH);
}

/// #98: closing a session (`quit`) past the limit on moves still succeeds,
/// as `detach` does: the character goes away, those present see it leave,
/// and the account may open a session again. It is neither counted nor
/// refused.
#[tokio::test]
async fn quit_past_the_move_limit_still_closes() {
    let store = SharedStore::default();
    let (w, _t, ticks) = begin_with(pool5(), &store, limits(), policy());
    let listener = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, listener, attach(LARK)).await.status, Status::Done);
    let a = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    for n in 1..MOVES_PER_MINUTE {
        ticks.advance(Duration::from_millis(500));
        let exit = if n % 2 == 1 { "east" } else { "west" };
        assert_eq!(ask(&w, a, go(exit)).await.status, Status::Done, "{n}");
    }
    // Twenty moves, the last east, and the limit is reached.
    let past = ask(&w, a, go("west")).await;
    assert_eq!(past.events.last().unwrap().parts[0].text, MOVED_TOO_MUCH);
    // Lark (another account) joins Wren there.
    assert_eq!(ask(&w, listener, go("east")).await.status, Status::Done);
    drain(&w, listener).await;

    w.close(a).await;
    // The close is done: Wren is away, and Lark saw it leave.
    let gone = ask(&w, listener, Request::Wait { timeout: 0 }).await;
    assert_eq!(
        render(&gone.events),
        "world in: Wren is no longer here.\n",
        "{}",
        text(&gone)
    );
    assert!(hold(&store, WREN).unwrap().away_since.is_some());
    // The account may open a session again; only bringing Wren back, a
    // move, waits for the window.
    let again = opened(&w, "acct-a").await;
    let past = ask(&w, again, attach(WREN)).await;
    assert_eq!(past.events.last().unwrap().parts[0].text, MOVED_TOO_MUCH);
}
