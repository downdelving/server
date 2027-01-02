//! `mark` leaves a character's mark on a feature of its place that takes
//! one, once, and `examine` then says who has marked it. Every test runs on
//! manual ticks.

use downdelving_content::Feature;
use downdelving_store::marks::Mark;

use super::*;
use crate::event::{Event, Voice};
use crate::table::Tag;

const CUT: &str = "You cut a short stroke under the last digger's column.";

/// [`pool`] with two features in the first place: a tally post that takes
/// a mark and a kerbstone that does not.
fn featured() -> World {
    let mut w = pool(1);
    w.places.get_mut(FIRST).unwrap().features = vec![
        Feature {
            name: "tally-post".to_string(),
            text: "Notched in columns.".to_string(),
            mark: Some(CUT.to_string()),
            marked: None,
            keepsake: None,
        },
        Feature {
            name: "kerbstone".to_string(),
            text: "Worn smooth on top.".to_string(),
            mark: None,
            marked: None,
            keepsake: None,
        },
    ];
    w
}

const YOURS: &str = "Your stroke is there, the palest on the post.";

/// [`featured`] with a `marked` line on the tally post.
fn with_marked_line() -> World {
    let mut w = featured();
    let place = w.places.get_mut(FIRST).unwrap();
    place.features[0].marked = Some(YOURS.to_string());
    w
}

/// [`featured`] with `n` more characters, `characters/c01` onward, named
/// `C01` onward.
fn crowded(n: usize) -> World {
    let mut w = featured();
    for id in crowd(n) {
        let name = id.trim_start_matches("characters/").to_uppercase();
        w.characters.insert(
            id.clone(),
            Character {
                id,
                name,
                description: "One of many.".to_string(),
            },
        );
    }
    w
}

fn crowd(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("characters/c{i:02}")).collect()
}

fn mark(feature: &str) -> Request {
    Request::Mark {
        feature: feature.to_string(),
    }
}

fn examine(feature: &str) -> Request {
    Request::Examine {
        feature: feature.to_string(),
    }
}

fn of_kind(a: &Answer, kind: Kind) -> Vec<&Event> {
    a.events.iter().filter(|e| e.kind == kind).collect()
}

fn shown(e: &Event) -> String {
    e.parts.iter().map(|p| p.text.as_str()).collect()
}

fn marks(store: &SharedStore) -> Vec<Mark> {
    store.state.lock().unwrap().marks.made.clone()
}

fn tally_mark(character: &str) -> Mark {
    Mark {
        place: FIRST.to_string(),
        feature: "tally-post".to_string(),
        character: character.to_string(),
    }
}

/// Puts marks in the store before the loop starts, oldest first.
fn already_marked(store: &SharedStore, characters: &[String]) {
    let mut state = store.state.lock().unwrap();
    for c in characters {
        state.marks.made.push(tally_mark(c));
    }
}

/// What `examine tally-post` shows, as one string.
async fn examined(w: &WorldHandle, s: SessionId) -> String {
    let seen = ask(w, s, examine("tally-post")).await;
    assert_eq!(seen.status, Status::Done, "{}", text(&seen));
    shown(of_kind(&seen, Kind::Feature)[0])
}

#[tokio::test]
async fn mark_shows_the_mark_line_and_tells_those_present() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WALKER)).await;
    ask(&w, b, attach(WREN)).await;
    ask(&w, a, Request::Wait { timeout: 0 }).await;

    let made = ask(&w, a, mark("Tally-Post")).await;
    assert_eq!(made.status, Status::Done, "{}", text(&made));
    let events = of_kind(&made, Kind::Mark);
    assert_eq!(events.len(), 1, "{}", text(&made));
    assert_eq!(events[0].tag, Tag::In);
    assert_eq!(events[0].voice, Voice::World);
    assert_eq!(shown(events[0]), CUT);
    assert_eq!(marks(&store), [tally_mark(WALKER)]);

    let told = ask(&w, b, Request::Wait { timeout: 0 }).await;
    let events = of_kind(&told, Kind::Mark);
    assert_eq!(events.len(), 1, "{}", text(&told));
    assert_eq!(events[0].voice, Voice::World);
    assert_eq!(shown(events[0]), "Walker makes a mark on the tally-post.");
}

#[tokio::test]
async fn marking_again_adds_nothing_and_says_so() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WALKER)).await;
    ask(&w, b, attach(WREN)).await;
    ask(&w, a, mark("tally-post")).await;
    ask(&w, b, Request::Wait { timeout: 0 }).await;

    let again = ask(&w, a, mark("tally-post")).await;
    assert_eq!(again.status, Status::Done, "{}", text(&again));
    let events = of_kind(&again, Kind::Mark);
    assert_eq!(events.len(), 1, "{}", text(&again));
    assert_eq!(shown(events[0]), "Your mark is already on the tally-post.");
    assert_eq!(marks(&store), [tally_mark(WALKER)]);
    let told = ask(&w, b, Request::Wait { timeout: 0 }).await;
    assert!(told.events.is_empty(), "{}", text(&told));
}

#[tokio::test]
async fn a_feature_with_no_mark_line_is_refused() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let refused = ask(&w, a, mark("kerbstone")).await;
    assert_eq!(refused.status, Status::Refused);
    let said = text(&refused);
    assert!(said.contains("There is no mark to make on"), "{said}");
    assert!(said.contains("> kerbstone"), "{said}");
    assert!(said.contains("> tally-post"), "{said}");
    assert!(marks(&store).is_empty());
}

#[tokio::test]
async fn a_feature_with_no_mark_line_where_nothing_takes_one_is_refused() {
    let mut only_kerbstone = featured();
    let place = only_kerbstone.places.get_mut(FIRST).unwrap();
    place.features.retain(|f| f.name == "kerbstone");
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(only_kerbstone, &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let refused = ask(&w, a, mark("kerbstone")).await;
    assert_eq!(refused.status, Status::Refused);
    let said = text(&refused);
    assert!(said.contains("There is no mark to make on"), "{said}");
    assert!(said.contains("> kerbstone"), "{said}");
    assert!(said.contains("There is nothing here to mark."), "{said}");
    assert!(marks(&store).is_empty());
}

#[tokio::test]
async fn marking_what_is_not_here_is_refused_with_what_takes_a_mark() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let refused = ask(&w, a, mark("stair")).await;
    assert_eq!(refused.status, Status::Refused);
    let said = text(&refused);
    assert!(said.contains("There is nothing here called"), "{said}");
    assert!(said.contains("> stair"), "{said}");
    assert!(said.contains("to mark"), "{said}");
    assert!(said.contains("> tally-post"), "{said}");
    assert!(!said.contains("kerbstone"), "{said}");

    // In a place with nothing to mark.
    let went = ask(
        &w,
        a,
        Request::Go {
            exit: "east".to_string(),
        },
    )
    .await;
    assert_eq!(went.status, Status::Done);
    let refused = ask(&w, a, mark("tally-post")).await;
    assert_eq!(refused.status, Status::Refused);
    assert!(
        text(&refused).contains("There is nothing here to mark."),
        "{}",
        text(&refused)
    );
    assert!(marks(&store).is_empty());
}

/// What `look` shows of the place, as one string.
async fn looked(w: &WorldHandle, s: SessionId) -> String {
    let seen = ask(w, s, Request::Look).await;
    shown(of_kind(&seen, Kind::Place)[0])
}

/// `look` names what takes a mark on a line of its own, after the features
/// to examine; a place where nothing takes one has no such line.
#[tokio::test]
async fn look_names_what_takes_a_mark() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let shown = looked(&w, a).await;
    assert!(
        shown.contains("To examine: tally-post, kerbstone.\n\nTo mark: tally-post."),
        "{shown}"
    );

    let mut only_kerbstone = featured();
    let place = only_kerbstone.places.get_mut(FIRST).unwrap();
    place.features.retain(|f| f.name == "kerbstone");
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(only_kerbstone, &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let shown = looked(&w, a).await;
    assert!(shown.contains("To examine: kerbstone."), "{shown}");
    assert!(!shown.contains("To mark"), "{shown}");
}

#[tokio::test]
async fn mark_is_in_character() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let refused = ask(&w, a, mark("tally-post")).await;
    assert_eq!(refused.status, Status::Refused);
    assert!(
        text(&refused).contains("This session is unattached"),
        "{}",
        text(&refused)
    );
}

#[tokio::test]
async fn examine_says_who_has_marked_newest_first() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WALKER)).await;
    ask(&w, b, attach(WREN)).await;

    // Nothing is said of marks before any is made.
    assert_eq!(examined(&w, a).await, "tally-post\n\nNotched in columns.");

    ask(&w, a, mark("tally-post")).await;
    assert_eq!(
        examined(&w, a).await,
        "tally-post\n\nNotched in columns.\n\nMarked by Walker."
    );
    ask(&w, b, mark("tally-post")).await;
    assert_eq!(
        examined(&w, a).await,
        "tally-post\n\nNotched in columns.\n\nMarked by Wren and Walker."
    );

    // A feature that takes no mark says nothing of marks.
    let seen = ask(&w, a, examine("kerbstone")).await;
    assert!(!text(&seen).contains("Marked"), "{}", text(&seen));
}

#[tokio::test]
async fn examine_names_at_most_twelve_markers() {
    let store = SharedStore::default();
    let three = crowd(3);
    already_marked(&store, &three);
    let (w, t, _ticks) = begin(crowded(3), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    assert!(
        examined(&w, a)
            .await
            .ends_with("Marked by C03, C02 and C01."),
        "three names"
    );
    drop(w);
    t.join().unwrap();

    let store = SharedStore::default();
    already_marked(&store, &crowd(13));
    let (w, t, _ticks) = begin(crowded(13), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let seen = examined(&w, a).await;
    assert!(
        seen.ends_with(
            "Marked by C13, C12, C11, C10, C09, C08, C07, C06, C05, C04, C03, C02 and 1 other."
        ),
        "{seen}"
    );
    drop(w);
    t.join().unwrap();

    let store = SharedStore::default();
    already_marked(&store, &crowd(15));
    let (w, _t, _ticks) = begin(crowded(15), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let seen = examined(&w, a).await;
    assert!(
        seen.ends_with(
            "Marked by C15, C14, C13, C12, C11, C10, C09, C08, C07, C06, C05, C04 and 3 others."
        ),
        "{seen}"
    );
}

/// A character the world no longer has is not named.
#[tokio::test]
async fn examine_leaves_out_a_character_the_world_no_longer_has() {
    let store = SharedStore::default();
    already_marked(&store, &["characters/gone".to_string(), WREN.to_string()]);
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    assert!(examined(&w, a).await.ends_with("\n\nMarked by Wren."));
}

/// A feature's `marked` line is shown by `examine` to a character who has
/// marked it, after the text and before who has marked it, and to nobody
/// else.
#[tokio::test]
async fn examine_shows_the_marked_line_to_the_marker_alone() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(with_marked_line(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WALKER)).await;
    ask(&w, b, attach(WREN)).await;

    assert_eq!(examined(&w, a).await, "tally-post\n\nNotched in columns.");

    ask(&w, a, mark("tally-post")).await;
    assert_eq!(
        examined(&w, a).await,
        format!("tally-post\n\nNotched in columns.\n\n{YOURS}\n\nMarked by Walker.")
    );
    assert_eq!(
        examined(&w, b).await,
        "tally-post\n\nNotched in columns.\n\nMarked by Walker."
    );
}

/// Marking again says the mark is there, then what the marker finds of it.
#[tokio::test]
async fn marking_again_shows_the_marked_line() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(with_marked_line(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let first = ask(&w, a, mark("tally-post")).await;
    assert_eq!(shown(of_kind(&first, Kind::Mark)[0]), CUT);

    let again = ask(&w, a, mark("tally-post")).await;
    let events = of_kind(&again, Kind::Mark);
    assert_eq!(events.len(), 1, "{}", text(&again));
    assert_eq!(
        shown(events[0]),
        format!("Your mark is already on the tally-post. {YOURS}")
    );
    assert_eq!(marks(&store), [tally_mark(WALKER)]);
}

/// [`featured`] with a second feature in the first place that takes a mark.
fn with_windlass() -> World {
    let mut w = featured();
    w.places.get_mut(FIRST).unwrap().features.push(Feature {
        name: "windlass".to_string(),
        text: "Rope on a drum.".to_string(),
        mark: Some("You turn the handle once.".to_string()),
        marked: None,
        keepsake: None,
    });
    w
}

/// The one notice in `a`, as one string.
fn the_notice(a: &Answer) -> String {
    let notices = of_kind(a, Kind::Notice);
    assert_eq!(notices.len(), 1, "{}", text(a));
    assert_eq!(notices[0].tag, Tag::Out);
    assert_eq!(notices[0].voice, Voice::Server);
    shown(notices[0])
}

/// Marking again says, out of character, who has marked the feature since
/// this character did, newest first, and what here it has yet to mark, so
/// a visit after a mark has something new to find. A first mark that
/// leaves something here says neither.
#[tokio::test]
async fn marking_again_says_who_marked_since_and_what_is_left_here() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(with_windlass(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WALKER)).await;
    ask(&w, b, attach(WREN)).await;

    let first = ask(&w, a, mark("tally-post")).await;
    assert!(of_kind(&first, Kind::Notice).is_empty(), "{}", text(&first));
    assert_eq!(
        the_notice(&ask(&w, a, mark("tally-post")).await),
        "Nobody has marked the tally-post since you. Still to mark here: windlass."
    );

    ask(&w, b, mark("tally-post")).await;
    assert_eq!(
        the_notice(&ask(&w, a, mark("tally-post")).await),
        "Since your mark, the tally-post has been marked by Wren. Still to mark here: windlass."
    );

    ask(&w, a, mark("windlass")).await;
    assert_eq!(
        the_notice(&ask(&w, a, mark("tally-post")).await),
        "Since your mark, the tally-post has been marked by Wren. You have marked everything here that takes a mark."
    );
    assert_eq!(
        the_notice(&ask(&w, b, mark("tally-post")).await),
        "Nobody has marked the tally-post since you. Still to mark here: windlass."
    );
}

/// [`with_windlass`] with a bench in the second place that takes a mark.
fn with_a_bench_east() -> World {
    let mut w = with_windlass();
    w.places.get_mut(SECOND).unwrap().features.push(Feature {
        name: "bench".to_string(),
        text: "A plank on two stones.".to_string(),
        mark: Some("You sit a while.".to_string()),
        marked: None,
        keepsake: None,
    });
    w
}

fn go(exit: &str) -> Request {
    Request::Go {
        exit: exit.to_string(),
    }
}

/// Once a character has marked everything here, marking again names the
/// exits to a place where it has something left to mark, so a finished
/// place is not a dead end. When no exit leads to one, it says no more.
#[tokio::test]
async fn marking_again_with_nothing_left_here_names_the_ways_on() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(with_a_bench_east(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    ask(&w, a, mark("tally-post")).await;
    ask(&w, a, mark("windlass")).await;

    assert_eq!(
        the_notice(&ask(&w, a, mark("tally-post")).await),
        "Nobody has marked the tally-post since you. You have marked everything here that takes a mark. Still to mark beyond the exits: east."
    );

    ask(&w, a, go("east")).await;
    ask(&w, a, mark("bench")).await;
    ask(&w, a, go("west")).await;
    assert_eq!(
        the_notice(&ask(&w, a, mark("tally-post")).await),
        "Nobody has marked the tally-post since you. You have marked everything here that takes a mark."
    );
}

/// A first mark that leaves nothing here to mark says so, out of
/// character, and names the ways on, as marking again would. A first mark
/// that leaves something here says nothing of it.
#[tokio::test]
async fn a_first_mark_that_finishes_a_place_names_the_ways_on() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(with_a_bench_east(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;

    let first = ask(&w, a, mark("tally-post")).await;
    assert!(of_kind(&first, Kind::Notice).is_empty(), "{}", text(&first));
    assert_eq!(
        the_notice(&ask(&w, a, mark("windlass")).await),
        "You have marked everything here that takes a mark. Still to mark beyond the exits: east."
    );

    ask(&w, a, go("east")).await;
    assert_eq!(
        the_notice(&ask(&w, a, mark("bench")).await),
        "You have marked everything here that takes a mark."
    );
}

#[tokio::test]
async fn marks_survive_a_restart() {
    let store = SharedStore::default();
    let (w, t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    ask(&w, a, mark("tally-post")).await;
    drop(w);
    t.join().unwrap();

    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    assert!(examined(&w, a).await.ends_with("\n\nMarked by Walker."));
    let again = ask(&w, a, mark("tally-post")).await;
    assert!(
        text(&again).contains("Your mark is already on the tally-post."),
        "{}",
        text(&again)
    );
    assert_eq!(marks(&store).len(), 1);
}
