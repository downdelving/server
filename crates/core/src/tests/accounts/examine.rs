//! `examine` shows one feature of the place (RFD 0044 FE4), and `look`
//! names the features (FE3). Every test runs on manual ticks.

use downdelving_content::Feature;

use super::*;
use crate::event::{Event, Voice};
use crate::table::Tag;

/// [`pool`] with two features in the first place.
fn featured() -> World {
    let mut w = pool(1);
    w.places.get_mut(FIRST).unwrap().features = vec![
        Feature {
            name: "kerbstone".to_string(),
            text: "Worn smooth on top.".to_string(),
            mark: None,
            marked: None,
            keepsake: None,
        },
        Feature {
            name: "Iron-Eye".to_string(),
            text: "Empty.".to_string(),
            mark: None,
            marked: None,
            keepsake: None,
        },
    ];
    w
}

fn examine(feature: &str) -> Request {
    Request::Examine {
        feature: feature.to_string(),
    }
}

/// The events of `kind` in `a`.
fn of_kind(a: &Answer, kind: Kind) -> Vec<&Event> {
    a.events.iter().filter(|e| e.kind == kind).collect()
}

#[tokio::test]
async fn examine_shows_the_feature_to_the_examiner_alone() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    // a is told of b's arrival; take it.
    ask(&w, a, Request::Wait { timeout: 0 }).await;

    let seen = ask(&w, a, examine("kerbstone")).await;
    assert_eq!(seen.status, Status::Done, "{}", text(&seen));
    let features = of_kind(&seen, Kind::Feature);
    assert_eq!(features.len(), 1, "{}", text(&seen));
    let f = features[0];
    assert_eq!(f.tag, Tag::In);
    assert_eq!(f.voice, Voice::World);
    let shown: String = f.parts.iter().map(|p| p.text.as_str()).collect();
    assert_eq!(shown, "kerbstone\n\nWorn smooth on top.");

    // Nobody else is told.
    let other = ask(&w, b, Request::Wait { timeout: 0 }).await;
    assert!(other.events.is_empty(), "{}", text(&other));
}

#[tokio::test]
async fn examine_finds_a_feature_ignoring_case_and_space() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let seen = ask(&w, a, examine(" iron-eye ")).await;
    assert_eq!(seen.status, Status::Done, "{}", text(&seen));
    assert!(text(&seen).contains("Iron-Eye"), "{}", text(&seen));
    assert!(text(&seen).contains("Empty."), "{}", text(&seen));
}

#[tokio::test]
async fn examining_what_is_not_here_is_refused_with_what_is() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let refused = ask(&w, a, examine("stair")).await;
    assert_eq!(refused.status, Status::Refused);
    let said = text(&refused);
    assert!(said.contains("nothing here called"), "{said}");
    assert!(said.contains("> stair"), "{said}");
    assert!(said.contains("> kerbstone, Iron-Eye"), "{said}");
    assert!(said.contains("hyphens"), "{said}");

    // In a place with no features.
    let went = ask(
        &w,
        a,
        Request::Go {
            exit: "east".to_string(),
        },
    )
    .await;
    assert_eq!(went.status, Status::Done);
    let refused = ask(&w, a, examine("kerbstone")).await;
    assert_eq!(refused.status, Status::Refused);
    assert!(
        text(&refused).contains("There is nothing here to examine."),
        "{}",
        text(&refused)
    );
}

#[tokio::test]
async fn examine_is_in_character() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let refused = ask(&w, a, examine("kerbstone")).await;
    assert_eq!(refused.status, Status::Refused);
    assert!(
        text(&refused).contains("This session is unattached"),
        "{}",
        text(&refused)
    );
}

#[tokio::test]
async fn look_names_the_features_after_the_exits() {
    let store = SharedStore::default();
    let world = featured();
    let (w, _t, _ticks) = begin(world.clone(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let looked = ask(&w, a, Request::Look).await;
    let places = of_kind(&looked, Kind::Place);
    assert_eq!(places.len(), 1);
    let shown: String = places[0].parts.iter().map(|p| p.text.as_str()).collect();
    assert_eq!(
        shown,
        format!(
            "{}\n\nTo examine: kerbstone, Iron-Eye.",
            crate::render(&world, &world.places[FIRST])
        )
    );

    // Others present come after, and a place without features has no line.
    let b = opened(&w, "acct-b").await;
    ask(&w, b, attach(WREN)).await;
    let looked = ask(&w, a, Request::Look).await;
    let shown: String = of_kind(&looked, Kind::Place)[0]
        .parts
        .iter()
        .map(|p| p.text.as_str())
        .collect();
    assert!(
        shown.ends_with(
            "To examine: kerbstone, Iron-Eye.\n\nAlso here, played by another session: Wren."
        ),
        "{shown}"
    );
    ask(
        &w,
        a,
        Request::Go {
            exit: "east".to_string(),
        },
    )
    .await;
    assert!(!text(&ask(&w, a, Request::Look).await).contains("To examine"));
}

/// An arrival through an exit shows the line too: it is the same place event.
#[tokio::test]
async fn arriving_names_the_features() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let go = |exit: &str| Request::Go {
        exit: exit.to_string(),
    };
    assert_eq!(ask(&w, a, go("east")).await.status, Status::Done);
    let back = ask(&w, a, go("west")).await;
    assert_eq!(back.status, Status::Done);
    let shown: String = of_kind(&back, Kind::Place)[0]
        .parts
        .iter()
        .map(|p| p.text.as_str())
        .collect();
    assert!(
        shown.ends_with("To examine: kerbstone, Iron-Eye."),
        "{shown}"
    );
}

#[tokio::test]
async fn examine_changes_nothing() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(featured(), &store, limits());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WALKER)).await;
    let before = store.state.lock().unwrap().positions.clone();
    ask(&w, a, examine("kerbstone")).await;
    assert_eq!(store.state.lock().unwrap().positions, before);
}
