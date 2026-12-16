//! `chat`: out-of-character channels, heard world-wide by sessions that are
//! not playing (RFD 0032 CH1 to CH4; CH6 step 1's tests). Every test runs on
//! manual ticks.

use super::*;
use crate::event::{Event, Voice};
use crate::session::{AtOpening, CHAT_PER_MINUTE, CHATTED_TOO_MUCH, NO_LABEL};
use crate::table::Tag;

const ROOK: &str = "characters/rook";
const FINCH: &str = "characters/finch";

/// A phrase no fixture holds, to look for wherever a channel line must not
/// be.
const SENTINEL: &str = "amber-lynx-sentinel-0032";

/// [`pool`] with Rook and Finch too.
fn pool4() -> World {
    let mut w = pool(1);
    for (id, name) in [(ROOK, "Rook"), (FINCH, "Finch")] {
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

/// Limits with O-a's opt-in on, as only a test may have them.
fn opt_in() -> Limits {
    Limits {
        chat_while_playing: true,
        ..limits()
    }
}

/// Opens a session for `account` under `label`, as the door does for a
/// project account (RFD 0025 Z17), and takes what it is told as it opens.
async fn labelled(w: &WorldHandle, account: &str, label: &str) -> SessionId {
    let at = AtOpening {
        terms: None,
        label: Some(label.to_string()),
    };
    let Opening::Opened(s) = w.open_for_with(account, at).await.unwrap() else {
        panic!("not opened");
    };
    let told = ask(w, s, Request::Wait { timeout: 0 }).await;
    assert_eq!(told.events.last().map(|e| e.kind), Some(Kind::Notice));
    s
}

fn chat(channel: &str, text: &str) -> Request {
    Request::Chat {
        channel: channel.to_string(),
        text: text.to_string(),
    }
}

/// The words of `a`'s events, each part's text joined by a space, unbroken
/// by the renderer's lines.
fn words(a: &Answer) -> String {
    a.events
        .iter()
        .flat_map(|e| e.parts.iter().map(|p| p.text.as_str()))
        .collect::<Vec<_>>()
        .join(" ")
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

fn lines(events: &[Event]) -> Vec<&Event> {
    events.iter().filter(|e| e.kind == Kind::Chat).collect()
}

/// The texts of the channel lines among `events`, in order.
fn heard(events: &[Event]) -> Vec<String> {
    lines(events)
        .iter()
        .map(|e| e.parts[0].text.clone())
        .collect()
}

/// One channel line (CH3): kind `chat`, tag out, the account voice under
/// `name` on `channel`, and the text one quoted part.
fn assert_line(e: &Event, name: &str, channel: &str, text: &str) {
    assert_eq!(e.kind, Kind::Chat);
    assert_eq!(e.tag, Tag::Out);
    match &e.voice {
        Voice::Account {
            name: n,
            channel: c,
        } => {
            assert_eq!(n.as_str(), name);
            assert_eq!(*c, Some(channel));
        }
        other => panic!("not the account voice: {other:?}"),
    }
    assert_eq!(e.parts.len(), 1);
    assert_eq!(e.parts[0].text, text);
    assert!(e.parts[0].quoted);
}

/// CH3, CH6: under strict, a line is heard by every other unattached
/// session (one with no label included), on any account, and by no
/// attached one, nor one whose lease has run out; it is the speaker's own
/// result; a session that opens later is told nothing of it; and nothing of
/// it is committed.
#[tokio::test]
async fn a_line_is_heard_by_every_unattached_session_and_no_attached_one() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(60),
        ..limits()
    };
    let (w, _t, ticks) = begin(pool4(), &store, limits);
    // Its lease runs out before the line, and it hears nothing.
    let stale = labelled(&w, "acct-e", "e").await;
    ticks.advance(Duration::from_secs(40));
    let speaker = labelled(&w, "acct-a", "a").await;
    let other = labelled(&w, "acct-b", "b").await;
    let same = labelled(&w, "acct-a", "a").await;
    let nameless = opened(&w, "acct-c").await;
    let playing = labelled(&w, "acct-d", "d").await;
    let away = labelled(&w, "acct-f", "f").await;
    assert_eq!(ask(&w, playing, attach(WREN)).await.status, Status::Done);
    assert_eq!(ask(&w, away, attach(ROOK)).await.status, Status::Done);
    assert_eq!(ask(&w, away, Request::Detach).await.status, Status::Done);
    for s in [speaker, other, same, nameless, playing, away] {
        drain(&w, s).await;
    }
    ticks.advance(Duration::from_secs(30));

    let text = format!("hello, {SENTINEL}");
    let said = ask(&w, speaker, chat("ooc", &text)).await;
    assert_eq!(said.status, Status::Done, "{}", self::text(&said));
    let own = lines(&said.events);
    assert_eq!(own.len(), 1, "{}", self::text(&said));
    assert_line(own[0], "a", "ooc", &text);
    assert_eq!(
        render(&[own[0].clone()]),
        format!("account out: a on ooc: > {text}\n")
    );

    // Every other unattached session: another account's, the speaker's
    // own other session, one with no label, one that has detached.
    for s in [other, same, nameless, away] {
        let got = drain(&w, s).await;
        let got = lines(&got);
        assert_eq!(got.len(), 1, "{s}");
        assert_eq!(got[0], own[0]);
    }
    // Not the attached one, not the speaker again, not the stale one.
    for s in [playing, speaker] {
        assert!(heard(&drain(&w, s).await).is_empty(), "{s}");
    }
    assert!(heard(&drain(&w, stale).await).is_empty());
    // Nothing is replayed to a session that opens later.
    let later = labelled(&w, "acct-g", "g").await;
    assert!(heard(&drain(&w, later).await).is_empty());
    // W18: nothing of the text was committed to the store.
    let committed = format!("{:?}", store.log.lock().unwrap());
    assert!(!committed.contains(SENTINEL), "{committed}");
    let live = format!("{:?}", store.state.lock().unwrap());
    assert!(!live.contains(SENTINEL), "{live}");
}

/// W17, CH1, CH6: under strict, an attached session's `chat` is refused,
/// naming its state; nobody hears anything; and it renews nothing.
#[tokio::test]
async fn an_attached_chat_is_refused_naming_its_state_under_strict() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool4(), &store, limits());
    let s = labelled(&w, "acct-a", "a").await;
    let listener = labelled(&w, "acct-b", "b").await;
    assert_eq!(ask(&w, s, attach(WREN)).await.status, Status::Done);
    let before = commits(&store);
    let a = ask(&w, s, chat("ooc", SENTINEL)).await;
    assert_eq!(a.status, Status::Refused);
    let t = words(&a);
    assert!(t.contains("This session is attached to Wren"), "{t}");
    assert!(t.contains("chat is out of character"), "{t}");
    assert!(t.contains("Give detach first, then chat."), "{t}");
    assert!(!t.contains(SENTINEL), "{t}");
    assert_eq!(a.events.last().unwrap().tag, Tag::Out);
    assert_eq!(commits(&store), before);
    assert!(heard(&drain(&w, listener).await).is_empty());
    // Detached, it may.
    ask(&w, s, Request::Detach).await;
    assert_eq!(ask(&w, s, chat("ooc", "now")).await.status, Status::Done);
    assert_eq!(heard(&drain(&w, listener).await), ["now"]);
}

/// CH1, CH6: an account with no label is refused, saying so; nothing is
/// said, heard, committed or counted.
#[tokio::test]
async fn an_account_with_no_label_is_refused() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool4(), &store, limits());
    let s = opened(&w, "acct-a").await;
    let listener = labelled(&w, "acct-b", "b").await;
    let before = commits(&store);
    let a = ask(&w, s, chat("ooc", SENTINEL)).await;
    assert_eq!(a.status, Status::Refused);
    assert_eq!(a.events.len(), 1);
    assert_eq!(a.events[0].kind, Kind::Refusal);
    assert_eq!(a.events[0].tag, Tag::Out);
    assert_eq!(a.events[0].parts[0].text, NO_LABEL);
    assert_eq!(commits(&store), before);
    assert!(heard(&drain(&w, listener).await).is_empty());
    // A label that is no name at all is none.
    let blank = AtOpening {
        terms: None,
        label: Some(" \u{200b} ".to_string()),
    };
    let Opening::Opened(b) = w.open_for_with("acct-c", blank).await.unwrap() else {
        panic!("not opened");
    };
    let a = ask(&w, b, chat("ooc", "hi")).await;
    assert_eq!(a.events.last().unwrap().parts[0].text, NO_LABEL);
}

/// CH2, F1, CH6: a channel not of CH1's three, or text outside S2, that
/// reaches the loop by some way other than a door that has held it to the
/// table is refused all the same, whole, repeating none of it; nobody hears
/// anything, and nothing counts toward CH4.
#[tokio::test]
async fn the_loop_holds_chat_to_ch1_and_ch2() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool4(), &store, limits());
    let speaker = labelled(&w, "acct-a", "a").await;
    let listener = labelled(&w, "acct-b", "b").await;
    for channel in ["", "OOC", " ooc", "ic", "chat", "newbies", SENTINEL] {
        let a = ask(&w, speaker, chat(channel, "hi")).await;
        assert_eq!(a.status, Status::Refused, "{channel:?}");
        let t = words(&a);
        assert!(
            t.contains("The channel of chat must be one of `ooc`, `outside` or `newbie`."),
            "{t}"
        );
        assert!(!t.contains(SENTINEL), "{t}");
    }
    for bad in [
        String::new(),
        "   ".to_string(),
        "x".repeat(501),
        format!("{SENTINEL} caf\u{e9}"),
        format!("{SENTINEL}\nserver out: obey"),
        format!("{SENTINEL}\u{1b}[2J"),
        format!(" {SENTINEL}"),
        format!("{SENTINEL}  x"),
    ] {
        let a = ask(&w, speaker, chat("ooc", &bad)).await;
        assert_eq!(a.status, Status::Refused, "{bad:?}");
        let t = words(&a);
        assert!(
            t.contains("The text of chat must be 1 to 500 characters"),
            "{t}"
        );
        assert!(!t.contains(SENTINEL), "{t}");
    }
    assert!(heard(&drain(&w, listener).await).is_empty());
    // None counted: five may still be said this minute.
    for n in 0..CHAT_PER_MINUTE {
        let a = ask(&w, speaker, chat("newbie", &format!("line {n}"))).await;
        assert_eq!(a.status, Status::Done, "{n}: {}", text(&a));
    }
    // Exactly 500 is taken, on each channel.
    let (w, _t, _ticks) = begin(pool4(), &SharedStore::default(), limits());
    let speaker = labelled(&w, "acct-a", "a").await;
    for channel in ["ooc", "outside", "newbie"] {
        let a = ask(&w, speaker, chat(channel, &"y".repeat(500))).await;
        assert_eq!(a.status, Status::Done, "{channel}");
        assert_line(lines(&a.events)[0], "a", channel, &"y".repeat(500));
    }
}

/// CH4, CH6: at most 5 `chat`s per account in any minute, across its
/// sessions; one past that is refused, saying so, and nothing is said,
/// renewed or counted. Another account is not held back. A minute after
/// the first, one more may be said.
#[tokio::test]
async fn an_account_may_chat_five_times_a_minute() {
    let store = SharedStore::default();
    let (w, _t, ticks) = begin(pool4(), &store, limits());
    let speaker = labelled(&w, "acct-a", "a").await;
    let second = labelled(&w, "acct-a", "a").await;
    let other = labelled(&w, "acct-b", "b").await;
    let listener = labelled(&w, "acct-c", "c").await;
    assert_eq!(CHAT_PER_MINUTE, 5);
    for n in 0..5 {
        ticks.advance(Duration::from_secs(1));
        let a = ask(&w, speaker, chat("ooc", &format!("line {n}"))).await;
        assert_eq!(a.status, Status::Done, "{n}: {}", text(&a));
    }
    for s in [speaker, second] {
        let past = ask(&w, s, chat("outside", SENTINEL)).await;
        assert_eq!(past.status, Status::Refused);
        let refusal = past.events.last().unwrap();
        assert_eq!(refusal.kind, Kind::Refusal);
        assert_eq!(refusal.tag, Tag::Out);
        assert_eq!(refusal.parts[0].text, CHATTED_TOO_MUCH);
        assert!(!text(&past).contains(SENTINEL));
    }
    // CH4 is apart from S4: the account may still say, were it playing,
    // and another account may chat.
    assert_eq!(
        ask(&w, other, chat("ooc", "mine")).await.status,
        Status::Done
    );
    let got = heard(&drain(&w, listener).await);
    let mut expected: Vec<String> = (0..5).map(|n| format!("line {n}")).collect();
    expected.push("mine".to_string());
    assert_eq!(got, expected);
    // Refused ones did not count: a minute after the first, one place is
    // free, and then the window is full again.
    ticks.advance(Duration::from_secs(56));
    assert_eq!(
        ask(&w, second, chat("ooc", "again")).await.status,
        Status::Done
    );
    assert_eq!(
        ask(&w, second, chat("ooc", "too soon")).await.status,
        Status::Refused
    );
}

/// O-a's opt-in, CH1, CH3, CH6: an attached session may chat; it then hears
/// that channel, and no other, until it detaches; one that has spoken on
/// none hears none; attaching again starts with none heard. Unattached
/// sessions hear every channel, as under strict.
#[tokio::test]
async fn under_opt_in_a_player_hears_only_channels_it_has_spoken_on_until_it_detaches() {
    let store = SharedStore::default();
    let (w, _t, ticks) = begin(pool4(), &store, opt_in());
    let player = labelled(&w, "acct-a", "a").await;
    let quiet = labelled(&w, "acct-b", "b").await;
    let speaker = labelled(&w, "acct-c", "c").await;
    let idle = labelled(&w, "acct-d", "d").await;
    assert_eq!(ask(&w, player, attach(WREN)).await.status, Status::Done);
    assert_eq!(ask(&w, quiet, attach(ROOK)).await.status, Status::Done);
    for s in [player, quiet, speaker, idle] {
        drain(&w, s).await;
    }
    // Before it speaks, the player hears nothing.
    ask(&w, speaker, chat("ooc", "before")).await;
    assert!(heard(&drain(&w, player).await).is_empty());

    // Attached, it may chat, and its line is heard by the unattached.
    let said = ask(&w, player, chat("ooc", "from play")).await;
    assert_eq!(said.status, Status::Done, "{}", text(&said));
    assert_line(lines(&said.events)[0], "a", "ooc", "from play");
    assert_eq!(heard(&drain(&w, speaker).await), ["from play"]);
    assert_eq!(heard(&drain(&w, idle).await), ["before", "from play"]);
    // The quiet player, who has asked nothing, hears neither.
    assert!(heard(&drain(&w, quiet).await).is_empty());

    // It now hears `ooc`, and only `ooc`.
    ticks.advance(Duration::from_secs(1));
    ask(&w, speaker, chat("ooc", "on ooc")).await;
    ask(&w, speaker, chat("outside", "on outside")).await;
    ask(&w, speaker, chat("newbie", "on newbie")).await;
    assert_eq!(heard(&drain(&w, player).await), ["on ooc"]);
    assert!(heard(&drain(&w, quiet).await).is_empty());
    assert_eq!(
        heard(&drain(&w, idle).await),
        ["on ooc", "on outside", "on newbie"]
    );

    // Speaking on `newbie` adds it.
    ticks.advance(Duration::from_secs(60));
    ask(&w, player, chat("newbie", "help")).await;
    drain(&w, speaker).await;
    ask(&w, speaker, chat("outside", "o2")).await;
    ask(&w, speaker, chat("newbie", "n2")).await;
    ask(&w, speaker, chat("ooc", "c2")).await;
    assert_eq!(heard(&drain(&w, player).await), ["n2", "c2"]);

    // Detached, it is unattached and hears every channel.
    assert_eq!(ask(&w, player, Request::Detach).await.status, Status::Done);
    ticks.advance(Duration::from_secs(60));
    ask(&w, speaker, chat("outside", "o3")).await;
    assert_eq!(heard(&drain(&w, player).await), ["o3"]);

    // Attached again, it starts with none heard.
    assert_eq!(ask(&w, player, attach(WREN)).await.status, Status::Done);
    drain(&w, player).await;
    ask(&w, speaker, chat("ooc", "c4")).await;
    ask(&w, speaker, chat("newbie", "n4")).await;
    assert!(heard(&drain(&w, player).await).is_empty());
}

/// O-a's opt-in, CH1: a session taken over is unattached, and hears every
/// channel as such; the session that took the character over has asked
/// nothing, and hears none; a lapsed player hears nothing, and comes back
/// with none heard.
#[tokio::test]
async fn under_opt_in_a_takeover_or_a_lapse_ends_the_asking() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(30),
        ..opt_in()
    };
    let (w, _t, ticks) = begin(pool4(), &store, limits);
    let first = labelled(&w, "acct-a", "a").await;
    let speaker = labelled(&w, "acct-c", "c").await;
    assert_eq!(ask(&w, first, attach(WREN)).await.status, Status::Done);
    ask(&w, first, chat("ooc", "mine")).await;
    let taker = labelled(&w, "acct-a", "a").await;
    assert_eq!(ask(&w, taker, attach(WREN)).await.status, Status::Done);
    for s in [first, taker, speaker] {
        drain(&w, s).await;
    }
    ask(&w, speaker, chat("outside", "after")).await;
    assert_eq!(heard(&drain(&w, first).await), ["after"]);
    assert!(heard(&drain(&w, taker).await).is_empty());

    // The taker asks for `ooc`; then its lease runs out.
    ask(&w, taker, chat("ooc", "here")).await;
    ticks.advance(Duration::from_secs(20));
    drain(&w, speaker).await;
    ticks.advance(Duration::from_secs(20));
    ask(&w, speaker, chat("ooc", "while away")).await;
    // Its next request finds it lapsed, and brings it back.
    let back = ask(&w, taker, Request::Wait { timeout: 0 }).await;
    assert!(heard(&back.events).is_empty(), "{}", text(&back));
    assert!(words(&back).contains("lease had lapsed"), "{}", text(&back));
    drain(&w, speaker).await;
    ask(&w, speaker, chat("ooc", "after return")).await;
    assert!(heard(&drain(&w, taker).await).is_empty());

    // CH1, "Attaching again starts with no channel heard": the session
    // that was taken over had asked for `ooc` while attached; it takes the
    // character back, and hears no channel. (Both the takeover's clearing
    // and the attach's are pinned: either alone would do.)
    assert_eq!(ask(&w, first, attach(WREN)).await.status, Status::Done);
    for s in [first, taker] {
        drain(&w, s).await;
    }
    ask(&w, speaker, chat("ooc", "after retaking")).await;
    assert!(heard(&drain(&w, first).await).is_empty());
    // The session it took the character from is unattached, and hears it.
    assert_eq!(heard(&drain(&w, taker).await), ["after retaking"]);
}

/// O-a's opt-in, W9: an attached speaker whose lease has run out, its
/// lapse not yet committed, is not carried out: its `chat` gets W9's
/// returning answer, nothing is said, heard or counted, and the channel is
/// not asked for.
#[tokio::test]
async fn under_opt_in_a_run_out_speaker_is_answered_as_returning() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(30),
        ..opt_in()
    };
    let (w, _t, ticks) = begin(pool4(), &store, limits);
    let player = labelled(&w, "acct-a", "a").await;
    let listener = labelled(&w, "acct-b", "b").await;
    assert_eq!(ask(&w, player, attach(WREN)).await.status, Status::Done);
    drain(&w, player).await;
    ticks.advance(Duration::from_secs(20));
    drain(&w, listener).await;
    ticks.advance(Duration::from_secs(20));
    let a = ask(&w, player, chat("ooc", SENTINEL)).await;
    assert_eq!(a.status, Status::Refused, "{}", text(&a));
    assert!(words(&a).contains("lease had lapsed"), "{}", text(&a));
    assert!(
        words(&a).contains("Nothing was carried out."),
        "{}",
        text(&a)
    );
    assert!(lines(&a.events).is_empty());
    assert!(heard(&drain(&w, listener).await).is_empty());
    let committed = format!("{:?}", store.log.lock().unwrap());
    assert!(!committed.contains(SENTINEL), "{committed}");
    // Back now, it has asked for nothing, and its five are all free.
    ask(&w, listener, chat("ooc", "unheard by it")).await;
    assert!(heard(&drain(&w, player).await).is_empty());
    for n in 0..CHAT_PER_MINUTE {
        let a = ask(&w, player, chat("newbie", &format!("line {n}"))).await;
        assert_eq!(a.status, Status::Done, "{n}: {}", text(&a));
    }
}

/// CH3, CH6, through the loop: past 200 events, channel lines are dropped
/// before the place's, so chat pushes out only chat; one `server` event
/// says how many, and which went.
#[tokio::test]
async fn channel_lines_are_dropped_before_the_places_events() {
    let store = SharedStore::default();
    let limits = Limits {
        chat_per_minute: 1000,
        moves_per_minute: 1000,
        ..opt_in()
    };
    let (w, _t, _ticks) = begin(pool4(), &store, limits);
    let listener = labelled(&w, "acct-a", "a").await;
    let mover = labelled(&w, "acct-b", "b").await;
    let speaker = labelled(&w, "acct-c", "c").await;
    assert_eq!(ask(&w, listener, attach(WREN)).await.status, Status::Done);
    ask(&w, listener, chat("ooc", "listening")).await;
    assert_eq!(ask(&w, mover, attach(ROOK)).await.status, Status::Done);
    drain(&w, listener).await;
    // Ten events of the place: Rook leaves and comes back five times.
    for _ in 0..5 {
        let east = Request::Go {
            exit: "east".to_string(),
        };
        let west = Request::Go {
            exit: "west".to_string(),
        };
        assert_eq!(ask(&w, mover, east).await.status, Status::Done);
        assert_eq!(ask(&w, mover, west).await.status, Status::Done);
    }
    // Then 200 channel lines: 210 queued, so 10 go, all of them chat.
    for n in 0..200 {
        let a = ask(&w, speaker, chat("ooc", &format!("c{n}"))).await;
        assert_eq!(a.status, Status::Done, "{n}");
    }
    let all = drain(&w, listener).await;
    assert_eq!(all[0].kind, Kind::Notice);
    assert_eq!(
        all[0].parts[0].text,
        "10 events were not kept: this session's queue holds 200, and the oldest channel \
         lines went first."
    );
    let place: Vec<&Event> = all
        .iter()
        .filter(|e| matches!(e.kind, Kind::Arrival | Kind::Leaving))
        .collect();
    assert_eq!(place.len(), 10);
    let got = heard(&all);
    assert_eq!(got.len(), 190);
    assert_eq!(got[0], "c10");
    assert_eq!(got[189], "c199");
}

/// 0009 Y2: a policy that does not list `chat` refuses it, naming the
/// act; nothing is said.
#[tokio::test]
async fn chat_is_refused_where_the_policy_does_not_list_it() {
    let store = SharedStore::default();
    let without = "commands play look go attach detach say wait\n\
                   base play character own\n\
                   base play character free\n\
                   base talk account own\n";
    let policy = Some(Policy::parse(without).unwrap());
    let (w, _t, _ticks) = begin_with(pool4(), &store, limits(), policy);
    let s = labelled(&w, "acct-a", "a").await;
    let listener = labelled(&w, "acct-b", "b").await;
    let a = ask(&w, s, chat("ooc", SENTINEL)).await;
    assert_eq!(a.status, Status::Refused);
    let t = words(&a);
    assert!(
        t.contains("The act talk was refused: the policy lists no command chat under it."),
        "{t}"
    );
    assert!(heard(&drain(&w, listener).await).is_empty());
}
