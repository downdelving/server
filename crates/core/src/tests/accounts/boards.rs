//! Boards: posts, comments, up-votes and withdrawal (RFD 0036 BD1 to BD8;
//! RFD 0035 BF3 to BF6; BD9 step 1's tests in the world loop). Every test
//! runs on manual ticks, with the fixture policy, which lists the six
//! tools under `talk`.

use std::collections::BTreeSet;

use downdelving_store::boards::Item;

use super::*;
use crate::boards::{BoardLimits, CLOSED, FULL, ITEMS_MAX, NO_LABEL, NOTICE, NUMBERED};
use crate::event::{Event, Voice};
use crate::session::AtOpening;
use crate::table::ITEM_MAX;
use crate::table::Tag;

/// A phrase no fixture holds, to look for wherever a refused item's words
/// must not be.
const SENTINEL: &str = "cobalt-wren-sentinel-0036";

/// Limits with the boards on.
fn on() -> Limits {
    Limits {
        boards: true,
        ..limits()
    }
}

/// [`on`], with the boards' own limits changed by `f`.
fn on_with(f: impl FnOnce(&mut BoardLimits)) -> Limits {
    let mut l = on();
    f(&mut l.board);
    l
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

fn post(board: &str, title: &str, text: &str) -> Request {
    Request::Post {
        board: board.into(),
        title: title.into(),
        text: text.into(),
        report: None,
    }
}

fn report(board: &str, title: &str, text: &str, mark: &str) -> Request {
    Request::Post {
        board: board.into(),
        title: title.into(),
        text: text.into(),
        report: Some(mark.into()),
    }
}

fn comment(on: u64, text: &str) -> Request {
    Request::Comment {
        post: on,
        text: text.into(),
    }
}

fn list(board: &str, order: Option<&str>, before: Option<u64>) -> Request {
    Request::Board {
        board: board.into(),
        order: order.map(String::from),
        before,
    }
}

/// The words of `a`'s events, each part's text joined by a space.
fn words(a: &Answer) -> String {
    a.events
        .iter()
        .flat_map(|e| e.parts.iter().map(|p| p.text.as_str()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn items(store: &SharedStore) -> std::collections::BTreeMap<u64, Item> {
    store.state.lock().unwrap().boards.items.clone()
}

/// Asks `r`, and, if it is answered with the board notice, asks it again,
/// as a session does once it has read the notice (BD4).
async fn past_notice(w: &WorldHandle, s: SessionId, r: Request) -> Answer {
    let a = ask(w, s, r.clone()).await;
    if a.events.iter().any(|e| e.parts[0].text == NOTICE) {
        return ask(w, s, r).await;
    }
    a
}

/// The six tools, as one request each.
fn six() -> Vec<Request> {
    vec![
        list("ic", None, None),
        Request::Read { item: 1 },
        post("ic", "t", "x"),
        comment(1, "x"),
        Request::Vote { post: 1 },
        Request::Withdraw { item: 1 },
    ]
}

/// BD2 (RFD 0027 S2): text outside its rules, a word not of its set and a
/// number out of range are refused whole, before anything, saying what may
/// be sent and repeating none of it; nothing is kept or committed, and the
/// notice is not shown.
#[tokio::test]
async fn text_and_arguments_outside_bd2_are_refused_and_nothing_kept() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool(1), &store, on());
    let s = labelled(&w, "acct-a", "a").await;
    let before = commits(&store);
    let long = |n: usize| format!("{SENTINEL}{}", "x".repeat(n));
    let bad = [
        (post("ic", &format!("{SENTINEL} caf\u{e9}"), "x"), "title"),
        (post("ic", &long(100), "x"), "title"),
        (post("ic", "   ", "x"), "title"),
        (post("ic", "t", &long(2000)), "text"),
        (post("ic", "t", &format!("{SENTINEL}\nline")), "text"),
        (post("ic", "t", ""), "text"),
        (post("IC", "t", SENTINEL), "board"),
        (post("news", "t", SENTINEL), "board"),
        (report("ic", "t", SENTINEL, "maybe"), "report"),
        (comment(1, &long(500)), "text"),
        (comment(1, &format!("{SENTINEL}\u{202e}")), "text"),
        (comment(0, "x"), "post"),
        (list("ic", Some("hot"), None), "order"),
        (list("ic", None, Some(0)), "before"),
        (Request::Read { item: 0 }, "item"),
        (Request::Vote { post: 0 }, "post"),
        (Request::Withdraw { item: 0 }, "item"),
        (
            Request::Read {
                item: 1_000_000_000,
            },
            "item",
        ),
    ];
    for (r, what) in bad {
        let a = ask(&w, s, r.clone()).await;
        assert_eq!(a.status, Status::Refused, "{r:?}");
        let said = words(&a);
        assert!(said.starts_with(&format!("The {what} of ")), "{said}");
        assert!(said.ends_with("Nothing was done."), "{said}");
        assert!(!said.contains(SENTINEL), "{said}");
        assert!(a.events.iter().all(|e| e.tag == Tag::Out));
    }
    assert_eq!(commits(&store), before);
    assert!(items(&store).is_empty());
    assert!(store.state.lock().unwrap().boards.notices.is_empty());
}

/// RFD 0043 BA1, BA2: an attached session may give `board` and `read`,
/// with the same results as unattached, tagged out; it stays attached and
/// present, and nothing is told to anyone else or committed.
#[tokio::test]
async fn an_attached_session_may_list_and_read() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool(1), &store, on());
    let b = labelled(&w, "acct-b", "b").await;
    let kept = past_notice(&w, b, post("ic", "The empty eye", "Something was taken.")).await;
    assert_eq!(kept.status, Status::Done);
    assert_eq!(ask(&w, b, attach(WALKER)).await.status, Status::Done);
    let a = labelled(&w, "acct-a", "a").await;
    let attached = ask(&w, a, attach(WREN)).await;
    assert_eq!(attached.status, Status::Done);
    // The state notice says what an attached session may give.
    let told = words(&attached);
    assert!(
        told.contains(
            "Out of character, give detach or a board tool: board, read, post, comment, \
             vote or withdraw."
        ),
        "{told}"
    );
    // b is told Wren's arrival, and nothing after.
    ask(&w, b, Request::Wait { timeout: 0 }).await;
    let before = commits(&store);

    let l = ask(&w, a, list("ic", None, None)).await;
    assert_eq!(l.status, Status::Done, "{}", words(&l));
    assert!(words(&l).contains("The empty eye"), "{}", words(&l));
    assert!(l.events.iter().all(|e| e.tag == Tag::Out));
    let r = ask(&w, a, Request::Read { item: 1 }).await;
    assert_eq!(r.status, Status::Done, "{}", words(&r));
    assert!(words(&r).contains("Something was taken."), "{}", words(&r));
    assert!(r.events.iter().all(|e| e.tag == Tag::Out));

    // The one change kept is that a's session was shown the notice.
    assert_eq!(l.events[0].parts[0].text, NOTICE);
    assert_eq!(commits(&store), before + 1);
    assert!(
        store
            .state
            .lock()
            .unwrap()
            .boards
            .notices
            .contains_key("acct-a")
    );
    assert!(
        ask(&w, b, Request::Wait { timeout: 0 })
            .await
            .events
            .is_empty()
    );
    // Still attached and present: look is carried out, and b sees Wren.
    let look = ask(&w, a, Request::Look).await;
    assert_eq!(look.status, Status::Done, "{}", words(&look));
    let seen = words(&ask(&w, b, Request::Look).await);
    assert!(seen.contains("Wren"), "{seen}");
}

/// An attached session may give the four board tools that write too, so a
/// resident need not detach, and hold its character for a day, to post.
/// Each answer is tagged out and told to nobody else; the character stays
/// attached and present, and its hold is unchanged.
#[tokio::test]
async fn an_attached_session_may_write() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool(1), &store, on());
    let b = labelled(&w, "acct-b", "b").await;
    let kept = past_notice(&w, b, post("ic", "The empty eye", "Something was taken.")).await;
    assert_eq!(kept.status, Status::Done);
    assert_eq!(ask(&w, b, attach(WALKER)).await.status, Status::Done);
    let a = labelled(&w, "acct-a", "a").await;
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    ask(&w, b, Request::Wait { timeout: 0 }).await;
    let held = hold(&store, WREN);

    let p = past_notice(
        &w,
        a,
        post("ic", "Seven, not five", "The notches run in sevens."),
    )
    .await;
    assert_eq!(p.status, Status::Done, "{}", words(&p));
    let c = ask(&w, a, comment(1, "Or a lamp.")).await;
    assert_eq!(c.status, Status::Done, "{}", words(&c));
    let v = ask(&w, a, Request::Vote { post: 1 }).await;
    assert_eq!(v.status, Status::Done, "{}", words(&v));
    let wd = ask(&w, a, Request::Withdraw { item: 3 }).await;
    assert_eq!(wd.status, Status::Done, "{}", words(&wd));
    for answer in [&p, &c, &v, &wd] {
        assert!(answer.events.iter().all(|e| e.tag == Tag::Out));
    }
    let kept = items(&store);
    assert_eq!(kept[&2].account, "acct-a");
    assert!(kept[&3].withdrawn);

    // Nothing is told to b; Wren is still attached, present and held as
    // before.
    assert!(
        ask(&w, b, Request::Wait { timeout: 0 })
            .await
            .events
            .is_empty()
    );
    let look = ask(&w, a, Request::Look).await;
    assert_eq!(look.status, Status::Done, "{}", words(&look));
    let seen = words(&ask(&w, b, Request::Look).await);
    assert!(seen.contains("Wren"), "{seen}");
    assert_eq!(hold(&store, WREN), held);
}

/// RFD 0043 BA2 (W9): a read renews the lease, so the character stays
/// present; a lapsed session's read is answered with where its character
/// is, not with the board.
#[tokio::test]
async fn an_attached_read_renews_the_lease_and_a_lapsed_one_returns() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(1),
        ..on()
    };
    let (w, _t, ticks) = begin(pool(1), &store, limits);
    let a = labelled(&w, "acct-a", "a").await;
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    ticks.advance(Duration::from_millis(900));
    assert_eq!(
        ask(&w, a, list("ic", None, None)).await.status,
        Status::Done
    );
    ticks.advance(Duration::from_millis(900));
    let look = ask(&w, a, Request::Look).await;
    assert_eq!(look.status, Status::Done);
    assert!(!words(&look).contains("lease had lapsed"));

    ticks.advance(Duration::from_millis(2500));
    let back = ask(&w, a, list("ic", None, None)).await;
    assert_eq!(back.status, Status::Refused);
    let said = text(&back);
    assert!(said.contains("lease had lapsed"), "{said}");
    assert!(!said.contains("Board ic"), "{said}");
}

/// BD1: an account with no label is refused every tool but `withdraw`,
/// which shows no name; nothing changes.
#[tokio::test]
async fn an_account_with_no_label_is_refused() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool(1), &store, on());
    let s = opened(&w, "acct-n").await;
    let before = commits(&store);
    for r in six() {
        let withdraw = matches!(r, Request::Withdraw { .. });
        let a = ask(&w, s, r).await;
        assert_eq!(a.status, Status::Refused);
        if withdraw {
            assert_eq!(words(&a), "There is no item #1. Nothing changed.");
        } else {
            assert_eq!(words(&a), NO_LABEL);
        }
    }
    assert_eq!(commits(&store), before);
}

/// BD4, BF3: a `post` or `comment` in a session not yet shown the notice is
/// answered with it, whole, as a `server` line of its own, and nothing of
/// the item is kept; the store keeps the version shown for the account. A
/// first `read` shows it too, and is carried out. Every new
/// session of the same account is shown it again, and a new version is
/// shown to every session.
#[tokio::test]
async fn the_notice_comes_first_in_each_session_and_on_a_new_version() {
    let store = SharedStore::default();
    let (w, t, ticks) = begin(pool(1), &store, on());
    let s = labelled(&w, "acct-a", "a").await;
    ticks.advance(Duration::from_secs(7));
    let a = ask(&w, s, post("ic", "t", SENTINEL)).await;
    assert_eq!(a.status, Status::Refused);
    assert_eq!(a.events.len(), 2);
    let n = &a.events[0];
    assert_eq!(
        (n.kind, n.tag, &n.voice),
        (Kind::Notice, Tag::Out, &Voice::Server)
    );
    assert_eq!(n.parts.len(), 1);
    assert_eq!(n.parts[0].text, NOTICE);
    assert!(!n.parts[0].quoted);
    assert!(NOTICE.starts_with("Board notice, version 3. What you post or comment is kept"));
    // Version 3 differs from version 2 only in American spelling (license).
    assert!(NOTICE.contains("It is not a submission, and no license is asked of you."));
    assert!(!NOTICE.contains("licence"));
    assert!(NOTICE.ends_with(
        "You see this notice once in each session, with its first board, read, post or \
         comment. If it came with a post or comment, that was not kept: give it again to go \
         ahead."
    ));
    // A line of its own after the notice says the post was not kept.
    let kept = &a.events[1];
    assert_eq!(
        (kept.kind, kept.tag, &kept.voice),
        (Kind::Refusal, Tag::Out, &Voice::Server)
    );
    assert_eq!(
        kept.parts
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        "Your post was not kept yet: this session had not been shown the notice above. Give it again to keep it."
    );
    assert!(items(&store).is_empty());
    assert_eq!(store.state.lock().unwrap().boards.notices["acct-a"], (3, 7));
    // Once per session: the second asking is kept.
    let a = ask(&w, s, post("ic", "t", SENTINEL)).await;
    assert_eq!(a.status, Status::Done, "{}", words(&a));
    assert_eq!(items(&store).len(), 1);
    // A comment first, in a second session of the same account.
    let s2 = labelled(&w, "acct-a", "a").await;
    let a = ask(&w, s2, comment(1, "c")).await;
    assert_eq!(a.events[0].parts[0].text, NOTICE);
    assert!(
        words(&a).contains("Your comment was not kept yet"),
        "{}",
        words(&a)
    );
    assert_eq!(items(&store).len(), 1);
    assert_eq!(ask(&w, s2, comment(1, "c")).await.status, Status::Done);
    // Voting and withdrawing need no notice; `read` is carried out, and
    // shows it first in a session that has not seen it.
    let b = labelled(&w, "acct-b", "b").await;
    assert_eq!(
        ask(&w, b, Request::Vote { post: 1 }).await.status,
        Status::Done
    );
    assert_eq!(
        ask(&w, s2, Request::Withdraw { item: 2 }).await.status,
        Status::Done
    );
    assert!(
        !store
            .state
            .lock()
            .unwrap()
            .boards
            .notices
            .contains_key("acct-b")
    );
    let r = ask(&w, b, Request::Read { item: 1 }).await;
    assert_eq!(r.status, Status::Done);
    assert_eq!(r.events[0].parts[0].text, NOTICE);
    assert!(words(&r).contains(SENTINEL), "{}", words(&r));
    assert_eq!(store.state.lock().unwrap().boards.notices["acct-b"].0, 3);
    drop(w);
    t.join().unwrap();

    // A new version: shown again, and the store keeps it.
    let limits = on_with(|b| {
        b.notice_version = 4;
        b.notice = "Board notice, version 4. A later text.";
    });
    let (w, _t, _ticks) = begin(pool(1), &store, limits);
    let s = labelled(&w, "acct-a", "a").await;
    let a = ask(&w, s, post("ic", "t2", "x")).await;
    assert_eq!(
        a.events[0].parts[0].text,
        "Board notice, version 4. A later text."
    );
    assert_eq!(store.state.lock().unwrap().boards.notices["acct-a"].0, 4);
    assert_eq!(items(&store).len(), 2);
}

/// A session's first `board` shows the notice ahead of the list and
/// records it, so the session's first post is kept the first time it is
/// given. A second `board` in the session shows no notice; a new session
/// is shown it again.
#[tokio::test]
async fn a_first_board_shows_the_notice_so_a_post_is_kept_at_once() {
    let store = SharedStore::default();
    let (w, _t, ticks) = begin(pool(1), &store, on());
    let s = labelled(&w, "acct-a", "a").await;
    ticks.advance(Duration::from_secs(7));
    let l = ask(&w, s, list("ic", None, None)).await;
    assert_eq!(l.status, Status::Done, "{}", words(&l));
    let n = &l.events[0];
    assert_eq!(
        (n.kind, n.tag, &n.voice, n.parts[0].text.as_str()),
        (Kind::Notice, Tag::Out, &Voice::Server, NOTICE)
    );
    assert_eq!(l.events[1].parts[0].text, "Board ic: no posts here.");
    assert_eq!(store.state.lock().unwrap().boards.notices["acct-a"], (3, 7));

    let p = ask(&w, s, post("ic", "The empty eye", "Something was taken.")).await;
    assert_eq!(p.status, Status::Done, "{}", words(&p));
    assert_eq!(items(&store).len(), 1);
    let again = ask(&w, s, list("ic", None, None)).await;
    assert!(again.events.iter().all(|e| e.parts[0].text != NOTICE));

    let s2 = labelled(&w, "acct-a", "a").await;
    let l2 = ask(&w, s2, list("ic", None, None)).await;
    assert_eq!(l2.events[0].parts[0].text, NOTICE);
}

/// BD3, BF6: one up-vote per account per post, refused on its own post, a
/// withdrawn post, a report, a comment and anything on `ooc`, and for a
/// second vote; `top` refused on `ooc`; reports never ordered by votes and
/// showing no count; `new` newest first; every `ooc` post a report.
#[tokio::test]
async fn votes_and_order_keep_reports_unranked() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool(1), &store, on());
    let a = labelled(&w, "acct-a", "a").await;
    let b = labelled(&w, "acct-b", "b").await;
    for r in [
        post("ic", "Plain one", "x"),
        report("ic", "A report", "x", "yes"),
        post("outside", "Outside", "x"),
        report("ooc", "On ooc", "x", "no"),
        post("ic", "Plain two", "x"),
    ] {
        assert_eq!(past_notice(&w, a, r).await.status, Status::Done);
    }
    let it = items(&store);
    assert_eq!(
        it.values().map(|i| i.report).collect::<Vec<_>>(),
        [false, true, false, true, false],
        "every post on ooc is a report, whatever was asked"
    );
    assert_eq!(
        past_notice(&w, b, comment(1, "a comment")).await.status,
        Status::Done
    );
    assert_eq!(
        ask(&w, a, Request::Withdraw { item: 3 }).await.status,
        Status::Done
    );

    let before = commits(&store);
    for (post, why) in [
        (
            2,
            "#2 is a report, and reports take no up-votes. Nothing changed.",
        ),
        (
            4,
            "#4 is on ooc, where every post is a report, and reports take no up-votes. Nothing changed.",
        ),
        (
            6,
            "#6 is a comment, and comments take no up-votes. Nothing changed.",
        ),
        (
            3,
            "#3 was withdrawn by its author, and takes no up-votes. Nothing changed.",
        ),
        (9, "There is no post #9. Nothing changed."),
    ] {
        let r = ask(&w, b, Request::Vote { post }).await;
        assert_eq!((r.status, words(&r)), (Status::Refused, why.to_string()));
    }
    let own = ask(&w, a, Request::Vote { post: 1 }).await;
    assert_eq!(own.status, Status::Refused);
    assert!(
        words(&own).contains("this account's own"),
        "{}",
        words(&own)
    );
    assert_eq!(commits(&store), before);

    let v = ask(&w, b, Request::Vote { post: 1 }).await;
    assert_eq!(v.status, Status::Done);
    assert_eq!(
        words(&v),
        "Your up-vote for #1 is counted. It has 1 up-vote."
    );
    let again = ask(&w, b, Request::Vote { post: 1 }).await;
    assert_eq!(again.status, Status::Refused);
    assert!(words(&again).contains("voted for #1 already"));
    // A second session of the same account is the same account.
    let b2 = labelled(&w, "acct-b", "b").await;
    assert_eq!(
        ask(&w, b2, Request::Vote { post: 1 }).await.status,
        Status::Refused
    );
    assert_eq!(store.state.lock().unwrap().boards.votes.len(), 1);

    // `top` on ooc is refused; on ic, reports are left out, and the rest
    // go by up-votes, then newest.
    let r = ask(&w, b, list("ooc", Some("top"), None)).await;
    assert_eq!(r.status, Status::Refused);
    assert!(
        words(&r).contains("ooc takes no order top"),
        "{}",
        words(&r)
    );
    let top = ask(&w, b, list("ic", Some("top"), None)).await;
    assert_eq!(top.status, Status::Done);
    let shown: Vec<&Event> = top.events.iter().skip(1).collect();
    assert_eq!(shown.len(), 2, "{}", text(&top));
    assert!(shown[0].parts[0].text.starts_with("#1, 1 up-vote"));
    assert!(shown[1].parts[0].text.starts_with("#5, 0 up-votes"));
    assert!(!words(&top).contains("A report"));
    // `new` lists the report, newest first, with no count.
    let new = ask(&w, b, list("ic", None, None)).await;
    let firsts: Vec<&str> = new.events[1..]
        .iter()
        .map(|e| e.parts[0].text.as_str())
        .collect();
    assert_eq!(firsts.len(), 3);
    assert!(firsts[0].starts_with("#5, 0 up-votes"), "{firsts:?}");
    assert!(
        firsts[1].starts_with("#2, a report, 0 comments"),
        "{firsts:?}"
    );
    assert!(
        firsts[2].starts_with("#1, 1 up-vote, 1 comment"),
        "{firsts:?}"
    );
    assert!(!firsts[1].contains("up-vote"));
    let ooc = ask(&w, b, list("ooc", None, None)).await;
    assert!(words(&ooc).contains("#4, a report"), "{}", words(&ooc));
    // Each post after its author's name, its title quoted (BD6).
    let e = new.events[1].clone();
    assert_eq!((e.kind, e.tag), (Kind::Board, Tag::Out));
    assert_eq!(
        e.voice,
        Voice::Account {
            name: crate::event::Name::new("a").unwrap(),
            channel: None
        }
    );
    assert_eq!(e.parts.len(), 2);
    assert!(e.parts[1].quoted);
    assert_eq!(e.parts[1].text, "Plain two");
    let rendered = text(&new);
    assert!(
        rendered.contains("account out: a: #5, 0 up-votes"),
        "{rendered}"
    );
    assert!(rendered.contains(".. > Plain two"), "{rendered}");
}

/// BD1: `board` lists at most 20, `before` the older ones; `read` shows a
/// post and up to 50 of its comments, oldest first, or one comment with
/// its post's number; nothing is pushed to any other session (BD6).
#[tokio::test]
async fn board_lists_twenty_and_read_shows_fifty_comments() {
    let store = SharedStore::default();
    let limits = on_with(|b| {
        b.posts_per_hour = 100;
        b.comments_per_hour = 100;
    });
    let (w, _t, _ticks) = begin(pool(1), &store, limits);
    let a = labelled(&w, "acct-a", "a").await;
    let b = labelled(&w, "acct-b", "b").await;
    for k in 1..=25 {
        let r = past_notice(&w, a, post("outside", &format!("Post {k}"), "body")).await;
        assert_eq!(r.status, Status::Done);
    }
    for k in 1..=52 {
        let r = past_notice(&w, a, comment(25, &format!("Comment {k}"))).await;
        assert_eq!(r.status, Status::Done);
    }
    // Nothing was pushed to b.
    assert!(
        ask(&w, b, Request::Wait { timeout: 0 })
            .await
            .events
            .is_empty()
    );
    // b's first board tool in its session shows the notice.
    let seen = ask(&w, b, list("ic", None, None)).await;
    assert_eq!(seen.events[0].parts[0].text, NOTICE);
    let l = ask(&w, b, list("outside", None, None)).await;
    assert_eq!(
        l.events.len(),
        22,
        "a heading, 20 posts, and a line for more"
    );
    assert!(
        l.events[1].parts[0]
            .text
            .starts_with("#25, 0 up-votes, 52 comments")
    );
    assert!(words(&l).ends_with("Give before 6 for posts numbered below #6."));
    let l = ask(&w, b, list("outside", None, Some(6))).await;
    assert_eq!(l.events.len(), 6);
    assert!(l.events[5].parts[0].text.starts_with("#1,"));
    let r = ask(&w, b, Request::Read { item: 25 }).await;
    assert_eq!(r.status, Status::Done);
    assert_eq!(
        r.events.len(),
        53,
        "the post, 50 comments, a line for more and how to answer"
    );
    let p = &r.events[0];
    assert_eq!(p.kind, Kind::Item);
    assert_eq!(
        p.parts[0].text,
        "#25 on outside, 0 up-votes, 52 comments, under a minute ago. Its title, then its text:"
    );
    assert_eq!(
        (p.parts[1].text.as_str(), p.parts[2].text.as_str()),
        ("Post 25", "body")
    );
    assert!(p.parts[1].quoted && p.parts[2].quoted);
    assert_eq!(r.events[1].parts[1].text, "Comment 1");
    assert_eq!(r.events[50].parts[1].text, "Comment 50");
    assert_eq!(
        r.events[51].parts[0].text,
        "The first 50 of its 52 comments are shown, oldest first."
    );
    let c = ask(&w, b, Request::Read { item: 26 }).await;
    assert_eq!(c.events.len(), 2, "the comment and how to answer");
    assert_eq!(
        c.events[0].parts[0].text,
        "#26, a comment on #25, under a minute ago:"
    );
    let none = ask(&w, b, Request::Read { item: 999 }).await;
    assert_eq!(none.status, Status::Refused);
    // Comments do not nest.
    let r = ask(&w, a, comment(26, "nested")).await;
    assert_eq!(r.status, Status::Refused);
    assert!(words(&r).contains("comments do not nest"));
}

/// `read` ends by saying how to answer what was read (W14): `comment`
/// with the post's number, and `vote` too while this account may still
/// up-vote it. A withdrawn post, or a comment on one, takes no answer and
/// gets no such line.
#[tokio::test]
async fn read_ends_with_how_to_answer() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool(1), &store, on());
    let a = labelled(&w, "acct-a", "a").await;
    let b = labelled(&w, "acct-b", "b").await;
    past_notice(&w, a, post("ic", "One", "x")).await;
    past_notice(&w, a, comment(1, "on one")).await;
    past_notice(&w, a, report("ic", "Two", "x", "yes")).await;
    past_notice(&w, a, post("ic", "Three", "x")).await;
    past_notice(&w, a, comment(4, "on three")).await;
    ask(&w, a, Request::Withdraw { item: 4 }).await;
    past_notice(&w, a, report("ooc", "Six", "x", "no")).await;
    let last = |r: &Answer| r.events.last().unwrap().parts[0].text.clone();
    let both = "To answer it, give comment with post 1 and your text, or vote with post 1 \
                to up-vote it.";
    let only = "To answer it, give comment with post 1 and your text.";

    let r = past_notice(&w, b, Request::Read { item: 1 }).await;
    let e = r.events.last().unwrap();
    assert_eq!(
        (e.kind, e.tag, &e.voice),
        (Kind::Item, Tag::Out, &Voice::Server)
    );
    assert_eq!(last(&r), both);
    // A comment points to its post.
    assert_eq!(last(&ask(&w, b, Request::Read { item: 2 }).await), both);
    // Its own post, one already voted for, and a report take no vote.
    assert_eq!(last(&ask(&w, a, Request::Read { item: 1 }).await), only);
    ask(&w, b, Request::Vote { post: 1 }).await;
    assert_eq!(last(&ask(&w, b, Request::Read { item: 1 }).await), only);
    assert_eq!(
        last(&ask(&w, b, Request::Read { item: 3 }).await),
        "To answer it, give comment with post 3 and your text."
    );
    // Another account's post on ooc, asked as no report, takes no vote.
    assert_eq!(
        last(&ask(&w, b, Request::Read { item: 6 }).await),
        "To answer it, give comment with post 6 and your text."
    );
    // Withdrawn: nothing to answer.
    for item in [4, 5] {
        let r = ask(&w, b, Request::Read { item }).await;
        assert!(!words(&r).contains("To answer it"), "{}", words(&r));
    }
}

/// BD7: 5 posts, 20 comments and 60 up-votes per account in any hour of
/// world time, counted from the record, so a restart resets nothing; the
/// hour passing frees them; another account is not counted.
#[tokio::test]
async fn the_rates_hold_across_a_restart() {
    let store = SharedStore::default();
    let (w, t, ticks) = begin(pool(1), &store, on());
    let a = labelled(&w, "acct-a", "a").await;
    for k in 0..5 {
        let r = past_notice(&w, a, post("ic", &format!("p{k}"), "x")).await;
        assert_eq!(r.status, Status::Done, "{}", words(&r));
    }
    for k in 0..20 {
        let r = ask(&w, a, comment(1, &format!("c{k}"))).await;
        assert_eq!(r.status, Status::Done, "{}", words(&r));
    }
    let before = commits(&store);
    let r = ask(&w, a, post("ic", "p5", SENTINEL)).await;
    assert_eq!(r.status, Status::Refused);
    assert_eq!(
        words(&r),
        "This account may make at most 5 posts in any hour of world time, and nothing was kept. Try again later."
    );
    let r = ask(&w, a, comment(1, SENTINEL)).await;
    assert!(words(&r).contains("at most 20 comments"), "{}", words(&r));
    // Withdrawing never frees the count, and is never refused by it.
    assert_eq!(
        ask(&w, a, Request::Withdraw { item: 2 }).await.status,
        Status::Done
    );
    assert_eq!(
        ask(&w, a, post("ic", "p5", "x")).await.status,
        Status::Refused
    );
    assert_eq!(commits(&store), before + 1);
    // Another account is counted apart.
    let b = labelled(&w, "acct-b", "b").await;
    assert_eq!(
        past_notice(&w, b, post("ic", "b", "x")).await.status,
        Status::Done
    );
    ticks.advance(Duration::from_secs(1800));
    drop(w);
    t.join().unwrap();

    // Restarted: the record still counts them.
    let (w, t, ticks) = begin(pool(1), &store, on());
    let a = labelled(&w, "acct-a", "a").await;
    let r = past_notice(&w, a, post("ic", "p5", "x")).await;
    assert_eq!(r.status, Status::Refused);
    assert!(words(&r).contains("at most 5 posts"));
    // An hour after the first, there is room again.
    ticks.advance(Duration::from_secs(1800));
    assert_eq!(ask(&w, a, post("ic", "p5", "x")).await.status, Status::Done);
    assert_eq!(ask(&w, a, comment(1, "c")).await.status, Status::Done);
    drop(w);
    t.join().unwrap();

    // Votes: 60 an hour; with a small limit here, across a restart too.
    let limits = || on_with(|b| b.votes_per_hour = 2);
    let (w, t, _ticks) = begin(pool(1), &store, limits());
    let b = labelled(&w, "acct-b", "b").await;
    assert_eq!(
        ask(&w, b, Request::Vote { post: 1 }).await.status,
        Status::Done
    );
    assert_eq!(
        ask(&w, b, Request::Vote { post: 3 }).await.status,
        Status::Done
    );
    drop(w);
    t.join().unwrap();
    let (w, _t, _ticks) = begin(pool(1), &store, limits());
    let b = labelled(&w, "acct-b", "b").await;
    let r = ask(&w, b, Request::Vote { post: 4 }).await;
    assert_eq!(r.status, Status::Refused);
    assert!(
        words(&r).contains("at most 2 up-votes in any hour"),
        "{}",
        words(&r)
    );
    assert_eq!(BoardLimits::default().votes_per_hour, 60);
    assert_eq!(BoardLimits::default().comments_per_hour, 20);
    assert_eq!(BoardLimits::default().posts_per_hour, 5);
}

/// BD7: at most 10,000 items not withdrawn; past that, `post` and
/// `comment` are refused, saying the boards are full, and a withdrawal
/// makes room. The real cap is tried on a store that holds 10,000.
#[tokio::test]
async fn the_cap_refuses_posts_and_comments_until_one_is_withdrawn() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool(1), &store, on_with(|b| b.items_max = 3));
    let a = labelled(&w, "acct-a", "a").await;
    assert_eq!(
        past_notice(&w, a, post("ic", "one", "x")).await.status,
        Status::Done
    );
    assert_eq!(ask(&w, a, comment(1, "two")).await.status, Status::Done);
    assert_eq!(
        ask(&w, a, post("ic", "three", "x")).await.status,
        Status::Done
    );
    for r in [post("ic", "four", SENTINEL), comment(1, SENTINEL)] {
        let refused = ask(&w, a, r).await;
        assert_eq!(
            (refused.status, words(&refused)),
            (Status::Refused, FULL.to_string())
        );
    }
    assert_eq!(
        ask(&w, a, Request::Withdraw { item: 2 }).await.status,
        Status::Done
    );
    assert_eq!(
        ask(&w, a, post("ic", "four", "x")).await.status,
        Status::Done
    );
    assert_eq!(items(&store).len(), 4);

    let full = SharedStore::default();
    {
        let mut s = full.state.lock().unwrap();
        for n in 1..=ITEMS_MAX as u64 {
            s.boards.items.insert(
                n,
                Item {
                    board: "outside".into(),
                    post: None,
                    title: Some("t".into()),
                    report: false,
                    text: "x".into(),
                    name: "b".into(),
                    time: 0,
                    account: format!("acct-{}", n % 97),
                    withdrawn: false,
                },
            );
        }
    }
    let (w, _t, _ticks) = begin(pool(1), &full, on());
    let a = labelled(&w, "acct-a", "a").await;
    let r = past_notice(&w, a, post("ic", "one", "x")).await;
    assert_eq!(words(&r), FULL);
    assert_eq!(items(&full).len(), ITEMS_MAX);
}

/// No item is numbered past [`ITEM_MAX`], the last number a board tool
/// can name: with that number used, `post` and `comment` are refused and
/// nothing is kept, though one below it can still be withdrawn.
#[tokio::test]
async fn no_item_is_numbered_past_the_last_a_tool_can_name() {
    let store = SharedStore::default();
    {
        let mut s = store.state.lock().unwrap();
        for n in [ITEM_MAX - 1, ITEM_MAX] {
            s.boards.items.insert(
                n,
                Item {
                    board: "ic".into(),
                    post: None,
                    title: Some("t".into()),
                    report: false,
                    text: "x".into(),
                    name: "a".into(),
                    time: 0,
                    account: "acct-a".into(),
                    withdrawn: false,
                },
            );
        }
    }
    let (w, _t, _ticks) = begin(pool(1), &store, on());
    let a = labelled(&w, "acct-a", "a").await;
    let r = past_notice(&w, a, post("ic", "one", SENTINEL)).await;
    assert_eq!(
        (r.status, words(&r)),
        (Status::Refused, NUMBERED.to_string())
    );
    let r = ask(&w, a, comment(ITEM_MAX - 1, SENTINEL)).await;
    assert_eq!(
        (r.status, words(&r)),
        (Status::Refused, NUMBERED.to_string())
    );
    assert_eq!(items(&store).len(), 2);
    assert!(!format!("{:?}", items(&store)).contains(SENTINEL));
    assert_eq!(
        ask(&w, a, Request::Withdraw { item: ITEM_MAX })
            .await
            .status,
        Status::Done
    );
    let r = ask(&w, a, post("ic", "one", "x")).await;
    assert_eq!(words(&r), NUMBERED);
}

/// BF5, BD5, BD8: an item is withdrawn by its author's account alone, from
/// any of its sessions, and with the switch off; its title, text and name
/// are emptied and it shows as withdrawn, its number, time and comments
/// kept; it takes no new comment or vote. Another account is refused, and
/// nothing changes.
#[tokio::test]
async fn withdrawal_is_the_author_s_alone_and_works_with_the_switch_off() {
    let store = SharedStore::default();
    let (w, t, _ticks) = begin(pool(1), &store, on());
    let a = labelled(&w, "acct-a", "a").await;
    let b = labelled(&w, "acct-b", "b").await;
    assert_eq!(
        past_notice(&w, a, post("ic", SENTINEL, SENTINEL))
            .await
            .status,
        Status::Done
    );
    assert_eq!(
        past_notice(&w, b, comment(1, "b's")).await.status,
        Status::Done
    );
    assert_eq!(
        ask(&w, a, post("ic", "second", SENTINEL)).await.status,
        Status::Done
    );
    let before = commits(&store);
    let r = ask(&w, b, Request::Withdraw { item: 1 }).await;
    assert_eq!(r.status, Status::Refused);
    assert!(words(&r).contains("only its author's account may withdraw it"));
    assert_eq!(commits(&store), before);
    assert!(!items(&store)[&1].withdrawn);
    // From another session of the author's account.
    let a2 = labelled(&w, "acct-a", "a").await;
    let r = ask(&w, a2, Request::Withdraw { item: 1 }).await;
    assert_eq!(r.status, Status::Done, "{}", words(&r));
    let one = items(&store)[&1].clone();
    assert!(one.withdrawn);
    assert_eq!(
        (one.title.as_deref(), one.text.as_str(), one.name.as_str()),
        (Some(""), "", "")
    );
    assert_eq!((one.account.as_str(), one.board.as_str()), ("acct-a", "ic"));
    let again = ask(&w, a, Request::Withdraw { item: 1 }).await;
    assert_eq!(again.status, Status::Refused);
    // Shown withdrawn, with its comment kept; no new comment or vote.
    let shown = ask(&w, b, Request::Read { item: 1 }).await;
    assert_eq!(
        shown.events[0].parts[0].text,
        "#1 on ic, withdrawn by its author, under a minute ago, 1 comment."
    );
    assert_eq!(shown.events[0].voice, Voice::Server);
    assert_eq!(shown.events.len(), 2);
    assert!(!words(&shown).contains(SENTINEL));
    let listed = ask(&w, b, list("ic", None, None)).await;
    assert!(!words(&listed).contains(SENTINEL));
    assert!(words(&listed).contains("#1, withdrawn by its author"));
    let c = ask(&w, b, comment(1, "late")).await;
    assert!(words(&c).contains("was withdrawn by its author, and takes no new comment"));
    let v = ask(&w, b, Request::Vote { post: 1 }).await;
    assert_eq!(v.status, Status::Refused);
    drop(w);
    t.join().unwrap();

    // The switch off: the five are closed, and withdraw still works.
    let (w, _t, _ticks) = begin(pool(1), &store, limits());
    let a = labelled(&w, "acct-a", "a").await;
    let before = commits(&store);
    for r in six().into_iter().take(5) {
        let refused = ask(&w, a, r).await;
        assert_eq!(
            (refused.status, words(&refused)),
            (Status::Refused, CLOSED.to_string())
        );
    }
    assert_eq!(commits(&store), before);
    // From a session with no label, too: withdrawal shows no name.
    let n = opened(&w, "acct-a").await;
    let r = ask(&w, n, Request::Withdraw { item: 3 }).await;
    assert_eq!(r.status, Status::Done, "{}", words(&r));
    assert!(items(&store)[&3].withdrawn);
    assert_eq!(
        ask(&w, a, Request::Withdraw { item: 3 }).await.status,
        Status::Refused
    );
}

/// BD8: with the switch off (the default), the five tools but `withdraw`
/// are refused, saying the boards are closed, before the label or the
/// notice; nothing is committed, and the record stays.
#[tokio::test]
async fn the_switch_off_refuses_the_other_five() {
    let store = SharedStore::default();
    assert!(!limits().boards);
    let (w, _t, _ticks) = begin(pool(1), &store, limits());
    let s = labelled(&w, "acct-a", "a").await;
    let n = opened(&w, "acct-n").await;
    let before = commits(&store);
    for r in six().into_iter().take(5) {
        for session in [s, n] {
            let a = ask(&w, session, r.clone()).await;
            assert_eq!((a.status, words(&a)), (Status::Refused, CLOSED.to_string()));
        }
    }
    let r = ask(&w, s, Request::Withdraw { item: 1 }).await;
    assert_eq!(words(&r), "There is no item #1. Nothing changed.");
    assert_eq!(commits(&store), before);
}

/// The record keeps no character, DID, handle, pass or address (BD5;
/// 0008 I1): only what BD5 lists, the account identifier beside it.
#[tokio::test]
async fn the_record_holds_only_what_bd5_lists() {
    let store = SharedStore::default();
    let (w, _t, ticks) = begin(pool(1), &store, on());
    let a = labelled(&w, "acct-a", "a").await;
    ticks.advance(Duration::from_secs(90));
    assert_eq!(
        past_notice(&w, a, report("outside", "T", "X", "yes"))
            .await
            .status,
        Status::Done
    );
    let item = items(&store)[&1].clone();
    assert_eq!(
        item,
        Item {
            board: "outside".into(),
            post: None,
            title: Some("T".into()),
            report: true,
            text: "X".into(),
            name: "a".into(),
            time: 90,
            account: "acct-a".into(),
            withdrawn: false,
        }
    );
    let accounts: BTreeSet<String> = store
        .state
        .lock()
        .unwrap()
        .boards
        .notices
        .keys()
        .cloned()
        .collect();
    assert_eq!(accounts, BTreeSet::from(["acct-a".to_string()]));
}
