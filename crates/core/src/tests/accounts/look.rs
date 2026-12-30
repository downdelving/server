//! `look` lists the characters present (RFD 0012 W9, "What others see": "An
//! away character is not listed by `look`"; server #95). Every test runs on
//! manual ticks.

use super::*;
use crate::event::Event;

const ROOK: &str = "characters/rook";

/// [`pool`] with a third character.
fn pool3() -> World {
    let mut w = pool(1);
    w.characters.insert(
        ROOK.to_string(),
        Character {
            id: ROOK.to_string(),
            name: "Rook".to_string(),
            description: "A third.".to_string(),
        },
    );
    w
}

fn go(exit: &str) -> Request {
    Request::Go {
        exit: exit.to_string(),
    }
}

/// The text of the one place event in `a`.
fn place(a: &Answer) -> String {
    let places: Vec<&Event> = a.events.iter().filter(|e| e.kind == Kind::Place).collect();
    assert_eq!(places.len(), 1, "{}", text(a));
    places[0].parts.iter().map(|p| p.text.as_str()).collect()
}

/// What the first place shows with nobody else there: the milestone's text,
/// unchanged.
fn first_alone(world: &World) -> String {
    crate::render(world, &world.places[FIRST])
}

/// An empty place shows what it showed before #95, to the byte; a session
/// alone in it is not listed to itself.
#[tokio::test]
async fn a_place_with_nobody_else_is_unchanged() {
    let store = SharedStore::default();
    let world = pool3();
    let (w, _t, _ticks) = begin(world.clone(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let attached = ask(&w, a, attach(WREN)).await;
    assert_eq!(place(&attached), first_alone(&world));
    let looked = ask(&w, a, Request::Look).await;
    assert_eq!(looked.status, Status::Done);
    assert_eq!(place(&looked), first_alone(&world));
    assert!(!text(&looked).contains("Also here"), "{}", text(&looked));
}

/// Attaching shows the player who they are: the character's own description,
/// before the place. One with none is told nothing in its stead.
#[tokio::test]
async fn attach_shows_the_characters_own_description() {
    let store = SharedStore::default();
    let mut world = pool3();
    world.characters.get_mut(ROOK).unwrap().description = String::new();
    let (w, _t, _ticks) = begin(world, &store, limits());
    let a = opened(&w, "acct-a").await;
    let wren = text(&ask(&w, a, attach(WREN)).await);
    assert!(wren.contains("You are"), "{wren}");
    assert!(wren.contains("Someone else."), "{wren}");
    let b = opened(&w, "acct-b").await;
    let rook = text(&ask(&w, b, attach(ROOK)).await);
    assert!(!rook.contains("You are"), "{rook}");
}

/// Those present are listed, by name, and never the looker; a character in
/// another place is not.
#[tokio::test]
async fn look_lists_those_present_but_not_itself() {
    let store = SharedStore::default();
    let world = pool3();
    let (w, _t, _ticks) = begin(world.clone(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    let c = opened(&w, "acct-c").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    assert_eq!(ask(&w, c, attach(ROOK)).await.status, Status::Done);
    assert_eq!(ask(&w, c, go("east")).await.status, Status::Done);

    let looked = ask(&w, a, Request::Look).await;
    assert_eq!(
        place(&looked),
        format!(
            "{}\n\nAlso here, played by another session: Wren.",
            first_alone(&world)
        )
    );
    let looked = ask(&w, b, Request::Look).await;
    assert_eq!(
        place(&looked),
        format!(
            "{}\n\nAlso here, played by another session: Walker.",
            first_alone(&world)
        )
    );
    // Rook is alone in the second place.
    let looked = ask(&w, c, Request::Look).await;
    assert!(!place(&looked).contains("Also here"), "{}", place(&looked));
}

/// The list is in one order, by name, whatever the order the sessions were
/// opened or attached in.
#[tokio::test]
async fn the_list_is_ordered_by_name() {
    for order in [[WREN, ROOK], [ROOK, WREN]] {
        let store = SharedStore::default();
        let world = pool3();
        let (w, _t, _ticks) = begin(world.clone(), &store, limits());
        let a = opened(&w, "acct-z").await;
        assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
        for (n, character) in order.iter().enumerate() {
            let s = opened(&w, &format!("acct-{n}")).await;
            assert_eq!(ask(&w, s, attach(character)).await.status, Status::Done);
        }
        let looked = ask(&w, a, Request::Look).await;
        assert_eq!(
            place(&looked),
            format!(
                "{}\n\nAlso here, played by other sessions: Rook, Wren.",
                first_alone(&world)
            ),
            "{order:?}"
        );
    }
}

/// The place shown on arriving, by `go` or `attach`, lists those present
/// too: it is the same event as `look`'s.
#[tokio::test]
async fn arriving_shows_those_present() {
    let store = SharedStore::default();
    let world = pool3();
    let (w, _t, _ticks) = begin(world.clone(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    let attached = ask(&w, b, attach(WREN)).await;
    assert!(
        place(&attached).ends_with("\n\nAlso here, played by another session: Walker."),
        "{}",
        place(&attached)
    );
    // Wren goes east, alone there; Walker follows and finds it.
    let went = ask(&w, b, go("east")).await;
    assert!(!place(&went).contains("Also here"), "{}", place(&went));
    let went = ask(&w, a, go("east")).await;
    assert!(
        place(&went).ends_with("\n\nAlso here, played by another session: Wren."),
        "{}",
        place(&went)
    );
}

/// An away character is not listed (W9): not once its lease has run out,
/// whether or not its lapse has been committed yet, not once detached, and
/// not once its session has closed. It is listed again when it returns.
#[tokio::test]
async fn an_away_character_is_not_listed() {
    let store = SharedStore::default();
    let world = pool3();
    let limits = Limits {
        lease: Duration::from_secs(1),
        ..limits()
    };
    let (w, _t, ticks) = begin(world.clone(), &store, limits);
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    let c = opened(&w, "acct-c").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    assert_eq!(ask(&w, c, attach(ROOK)).await.status, Status::Done);
    let looked = ask(&w, a, Request::Look).await;
    assert!(
        place(&looked).ends_with("\n\nAlso here, played by other sessions: Rook, Wren."),
        "{}",
        place(&looked)
    );

    // Wren's and Rook's leases run out while Walker's is renewed.
    for _ in 0..2 {
        ticks.advance(Duration::from_millis(600));
        assert_eq!(
            ask(&w, a, Request::Wait { timeout: 0 }).await.status,
            Status::Done
        );
    }
    let looked = ask(&w, a, Request::Look).await;
    assert!(!place(&looked).contains("Also here"), "{}", text(&looked));
    // The lapses were committed by the look, and their leaving shown first.
    assert!(
        text(&looked).contains("Wren is no longer here."),
        "{}",
        text(&looked)
    );
    assert!(
        text(&looked).contains("Rook is no longer here."),
        "{}",
        text(&looked)
    );

    // Wren returns, and is listed again; Rook stays away.
    let back = ask(&w, b, Request::Look).await;
    assert_eq!(back.status, Status::Refused, "{}", text(&back));
    assert!(
        place(&back).ends_with("\n\nAlso here, played by another session: Walker."),
        "{}",
        place(&back)
    );
    let looked = ask(&w, a, Request::Look).await;
    assert!(
        place(&looked).ends_with("\n\nAlso here, played by another session: Wren."),
        "{}",
        place(&looked)
    );

    // Detached, then closed: away either way.
    assert_eq!(ask(&w, b, Request::Detach).await.status, Status::Done);
    let looked = ask(&w, a, Request::Look).await;
    assert!(!place(&looked).contains("Also here"), "{}", place(&looked));
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    let looked = ask(&w, a, Request::Look).await;
    assert!(
        place(&looked).ends_with("Also here, played by another session: Wren."),
        "{}",
        place(&looked)
    );
    w.close(b).await;
    let looked = ask(&w, a, Request::Look).await;
    assert!(!place(&looked).contains("Also here"), "{}", place(&looked));
}

/// The place shown on `attach` leaves out a character whose lease ran out
/// before it, even one never asked about since: attach settles first, and
/// [`present`](crate::session) reads the lease as `tell_place` does.
#[tokio::test]
async fn a_lease_run_out_is_never_listed() {
    let store = SharedStore::default();
    let world = pool3();
    let limits = Limits {
        lease: Duration::from_secs(1),
        ..limits()
    };
    let (w, _t, ticks) = begin(world.clone(), &store, limits);
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    ticks.advance(Duration::from_millis(1500));
    // Walker attaches into Wren's place after Wren's lease ran out.
    let attached = ask(&w, a, attach(WALKER)).await;
    assert_eq!(attached.status, Status::Done, "{}", text(&attached));
    assert!(!place(&attached).contains("Wren"), "{}", place(&attached));
}

/// The milestone's `look` is untouched: it lists nobody, whoever is
/// present, so its door shows nothing new (RFD 0011 K1).
#[tokio::test]
async fn the_milestones_look_is_unchanged() {
    let store = SharedStore::default();
    let world = pool3();
    let (w, _t, _ticks) = begin(world.clone(), &store, limits());
    let a = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    let m = w.open().await.unwrap();
    assert_eq!(w.look(m).await.unwrap(), Outcome::Done(first_alone(&world)));
}
