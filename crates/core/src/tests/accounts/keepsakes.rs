//! `keepsakes` shows a character what its marks have left it to carry: the
//! `keepsake` line of each feature it has marked that has one, oldest mark
//! first, wherever the character is. Every test runs on manual ticks.

use downdelving_content::Feature;
use downdelving_store::marks::Mark;

use super::*;
use crate::event::{Event, Voice};
use crate::table::Tag;

const RUBBING: &str = "A chalk rubbing of the signs, folded in four.";
const CHIP: &str = "A chip of pale rock, no bigger than a fingernail.";

fn feature(name: &str, keepsake: Option<&str>) -> Feature {
    Feature {
        name: name.to_string(),
        text: "Something.".to_string(),
        mark: Some(format!("You mark the {name}.")),
        marked: None,
        keepsake: keepsake.map(str::to_string),
    }
}

/// [`pool`] with three features that take a mark: in the first place, signs
/// that leave a rubbing and a post that leaves nothing; in the second, ruts
/// that leave a chip.
fn keeping() -> World {
    let mut w = pool(1);
    w.places.get_mut(FIRST).unwrap().features =
        vec![feature("signs", Some(RUBBING)), feature("post", None)];
    w.places.get_mut(SECOND).unwrap().features = vec![feature("ruts", Some(CHIP))];
    w
}

fn mark(feature: &str) -> Request {
    Request::Mark {
        feature: feature.to_string(),
    }
}

fn go(exit: &str) -> Request {
    Request::Go {
        exit: exit.to_string(),
    }
}

fn of_kind(a: &Answer, kind: Kind) -> Vec<&Event> {
    a.events.iter().filter(|e| e.kind == kind).collect()
}

fn shown(e: &Event) -> String {
    e.parts.iter().map(|p| p.text.as_str()).collect()
}

/// What `keepsakes` shows, as one string.
async fn kept(w: &WorldHandle, s: SessionId) -> String {
    let seen = ask(w, s, Request::Keepsakes).await;
    assert_eq!(seen.status, Status::Done, "{}", text(&seen));
    let events = of_kind(&seen, Kind::Keepsakes);
    assert_eq!(events.len(), 1, "{}", text(&seen));
    assert_eq!(events[0].tag, Tag::In);
    assert_eq!(events[0].voice, Voice::World);
    shown(events[0])
}

#[tokio::test]
async fn with_nothing_kept_it_says_so() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(keeping(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    assert_eq!(kept(&w, a).await, NOTHING_KEPT);

    // A mark that leaves nothing to keep keeps nothing.
    ask(&w, a, mark("post")).await;
    assert_eq!(kept(&w, a).await, NOTHING_KEPT);
}

const NOTHING_KEPT: &str = "Your marks have left you nothing to carry. Marking some things leaves you something to keep, and marking says so.";

/// It shows each keepsake with where it came from, oldest mark first, from
/// any place.
#[tokio::test]
async fn it_shows_what_each_mark_left_oldest_first() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(keeping(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    ask(&w, a, mark("signs")).await;
    ask(&w, a, mark("post")).await;
    ask(&w, a, go("east")).await;
    ask(&w, a, mark("ruts")).await;
    let both = format!(
        "What your marks have left you to carry:\n\n\
         From the signs in First: {RUBBING}\n\n\
         From the ruts in Second: {CHIP}"
    );
    assert_eq!(kept(&w, a).await, both);
    ask(&w, a, go("west")).await;
    assert_eq!(kept(&w, a).await, both);
}

/// Another character's marks are not yours, and nobody is told you looked.
#[tokio::test]
async fn it_shows_only_your_own_and_tells_nobody() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(keeping(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WALKER)).await;
    ask(&w, b, attach(WREN)).await;
    ask(&w, b, mark("signs")).await;
    ask(&w, a, Request::Wait { timeout: 0 }).await;
    assert_eq!(kept(&w, a).await, NOTHING_KEPT);
    let told = ask(&w, b, Request::Wait { timeout: 0 }).await;
    assert!(told.events.is_empty(), "{}", text(&told));
}

/// A mark on a feature or place the content no longer has, or whose
/// feature no longer leaves a keepsake, shows nothing.
#[tokio::test]
async fn a_mark_the_content_no_longer_keeps_shows_nothing() {
    let store = SharedStore::default();
    {
        let mut state = store.state.lock().unwrap();
        for (place, feature) in [
            ("areas/a/places/gone", "signs"),
            (FIRST, "stair"),
            (FIRST, "post"),
            (FIRST, "SIGNS"),
        ] {
            state.marks.made.push(Mark {
                place: place.to_string(),
                feature: feature.to_string(),
                character: WALKER.to_string(),
            });
        }
    }
    let (w, _t, _ticks) = begin(keeping(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    assert_eq!(
        kept(&w, a).await,
        format!("What your marks have left you to carry:\n\nFrom the signs in First: {RUBBING}")
    );
}

/// Where a keepsake came from is said before it, as prose: a place named
/// "The ..." is "the ..." mid-sentence, and the feature keeps the name
/// `examine` and `mark` take, hyphens and all.
#[tokio::test]
async fn it_says_where_each_came_from_first_in_prose() {
    let mut w = keeping();
    let first = w.places.get_mut(FIRST).unwrap();
    first.name = "The Weigh Room".to_string();
    first.features = vec![feature("waiting-stone", Some(RUBBING))];
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(w, &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    ask(&w, a, mark("waiting-stone")).await;
    assert_eq!(
        kept(&w, a).await,
        format!(
            "What your marks have left you to carry:\n\n\
             From the waiting-stone in the Weigh Room: {RUBBING}"
        )
    );
}

/// Marking a feature that leaves a keepsake says, out of character, that
/// `keepsakes` shows it, and so does marking it again, last, after what is
/// new since the mark.
#[tokio::test]
async fn marking_what_leaves_a_keepsake_points_to_keepsakes() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(keeping(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    for expected in [1, 2] {
        let made = ask(&w, a, mark("signs")).await;
        let notices = of_kind(&made, Kind::Notice);
        assert_eq!(notices.len(), expected, "{}", text(&made));
        let last = notices[expected - 1];
        assert_eq!(last.tag, Tag::Out);
        assert_eq!(last.voice, Voice::Server);
        assert_eq!(shown(last), KEPT_NOTICE);
    }
    // The post leaves no keepsake. Its only notice is that it was the last
    // thing here to mark.
    let made = ask(&w, a, mark("post")).await;
    let notices: Vec<String> = of_kind(&made, Kind::Notice)
        .into_iter()
        .map(shown)
        .collect();
    assert_eq!(notices.len(), 1, "{}", text(&made));
    assert!(
        notices[0].starts_with("You have marked everything here that takes a mark."),
        "{}",
        notices[0]
    );
}

const KEPT_NOTICE: &str =
    "This mark has left you something to keep. Give keepsakes to see what you carry.";

#[tokio::test]
async fn keepsakes_is_in_character() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(keeping(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let refused = ask(&w, a, Request::Keepsakes).await;
    assert_eq!(refused.status, Status::Refused);
    assert!(
        text(&refused).contains("This session is unattached"),
        "{}",
        text(&refused)
    );
}
