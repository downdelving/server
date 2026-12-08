//! Accounts' sessions: attach, takeover, the lease and holds (RFD 0012 W7 to
//! W9; RFD 0007 D19; RFD 0013 E2).

use std::time::Duration;

use downdelving_store::Hold;

use super::*;
use crate::event::{Kind, render};
use crate::session::{Answer, Limits, Opening, Request, Status};

const WREN: &str = "characters/wren";

/// [`world`] with a second character. Walker stays the played one, being
/// first by identifier.
fn pool(scale: u32) -> World {
    let mut w = world("The second place.");
    w.clock_scale = scale;
    w.characters.insert(
        WREN.to_string(),
        Character {
            id: WREN.to_string(),
            name: "Wren".to_string(),
            description: "Someone else.".to_string(),
        },
    );
    w
}

fn limits() -> Limits {
    Limits::default()
}

async fn opened(w: &WorldHandle, account: &str) -> SessionId {
    match w.open_for(account).await.unwrap() {
        Opening::Opened(s) => s,
        other => panic!("expected a session, got {other:?}"),
    }
}

async fn ask(w: &WorldHandle, s: SessionId, r: Request) -> Answer {
    w.request(s, r).await.unwrap()
}

fn attach(character: &str) -> Request {
    Request::Attach {
        character: Some(character.to_string()),
    }
}

fn text(a: &Answer) -> String {
    render(&a.events)
}

fn hold(store: &SharedStore, character: &str) -> Option<Hold> {
    store.state.lock().unwrap().holds.get(character).cloned()
}

fn commits(store: &SharedStore) -> usize {
    store.log.lock().unwrap().len()
}

#[tokio::test]
async fn a_session_opens_unattached() {
    let store = SharedStore::default();
    let (w, _t, _) = start_with(pool(1), Box::new(store.clone()), limits()).unwrap();
    let s = opened(&w, "acct-a").await;
    for r in [
        Request::Look,
        Request::Go {
            exit: "east".to_string(),
        },
        Request::Detach,
    ] {
        let a = ask(&w, s, r).await;
        assert_eq!(a.status, Status::Refused);
        assert!(text(&a).contains("not attached"), "{}", text(&a));
    }
    // The milestone's look and go are not an account's.
    assert!(w.look(s).await.is_err());
    assert!(store.state.lock().unwrap().holds.is_empty());
}

#[tokio::test]
async fn attach_then_look_and_go() {
    let store = SharedStore::default();
    let (w, _t, _) = start_with(pool(1), Box::new(store.clone()), limits()).unwrap();
    let s = opened(&w, "acct-a").await;
    let a = ask(&w, s, attach(WREN)).await;
    assert_eq!(a.status, Status::Done, "{}", text(&a));
    assert_eq!(a.events[0].kind, Kind::Notice);
    assert_eq!(a.events[1].kind, Kind::Place);
    // A character with no position is placed in the first start place.
    assert_eq!(store.state.lock().unwrap().positions[WREN], FIRST);
    assert_eq!(
        hold(&store, WREN),
        Some(Hold {
            account: "acct-a".to_string(),
            away_since: None
        })
    );

    let a = ask(&w, s, Request::Look).await;
    assert_eq!(a.status, Status::Done);
    assert!(text(&a).contains("world in: First"), "{}", text(&a));

    let a = ask(
        &w,
        s,
        Request::Go {
            exit: "up".to_string(),
        },
    )
    .await;
    assert_eq!(a.status, Status::Refused);
    assert!(text(&a).contains("> east"), "{}", text(&a));

    let a = ask(
        &w,
        s,
        Request::Go {
            exit: "East".to_string(),
        },
    )
    .await;
    assert_eq!(a.status, Status::Done);
    assert_eq!(store.state.lock().unwrap().positions[WREN], SECOND);
    // The played character did not move.
    assert_eq!(store.state.lock().unwrap().positions[WALKER], FIRST);
}

#[tokio::test]
async fn two_accounts_cannot_hold_one_character() {
    let store = SharedStore::default();
    let (w, _t, _) = start_with(pool(1), Box::new(store.clone()), limits()).unwrap();
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);

    let refused = ask(&w, b, attach(WALKER)).await;
    assert_eq!(refused.status, Status::Refused);
    let said = text(&refused);
    // A refused attach names the characters then free, and only those (W8).
    assert!(said.contains(&format!("> {WREN} (Wren)")), "{said}");
    assert!(!said.contains(&format!("{WALKER} (")), "{said}");

    // With no argument, the same names.
    let bare = ask(&w, b, Request::Attach { character: None }).await;
    assert_eq!(bare.status, Status::Refused);
    assert!(text(&bare).contains(&format!("> {WREN} (Wren)")));

    // Away, it is still held for the day (D19), so it is not handed on.
    assert_eq!(ask(&w, a, Request::Detach).await.status, Status::Done);
    assert!(hold(&store, WALKER).unwrap().away_since.is_some());
    assert_eq!(ask(&w, b, attach(WALKER)).await.status, Status::Refused);
    assert_eq!(hold(&store, WALKER).unwrap().account, "acct-a");

    // One at a time (D19): the account holding Walker may not take Wren,
    // and is told what it may attach to.
    let one = ask(&w, a, attach(WREN)).await;
    assert_eq!(one.status, Status::Refused);
    assert!(text(&one).contains(&format!("> {WALKER} (Walker)")));
    assert!(!text(&one).contains(&format!("{WREN} (")));
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);

    // Nothing is free now.
    let c = opened(&w, "acct-c").await;
    let none = ask(&w, c, Request::Attach { character: None }).await;
    assert!(
        text(&none).contains("No character is free"),
        "{}",
        text(&none)
    );

    // An unknown character is refused with the list.
    let unknown = ask(&w, b, Request::Detach).await;
    assert_eq!(unknown.status, Status::Done);
    let unknown = ask(&w, b, attach("characters/nobody")).await;
    assert_eq!(unknown.status, Status::Refused);
    assert!(text(&unknown).contains(&format!("> {WREN} (Wren)")));
}

#[tokio::test]
async fn the_milestone_door_keeps_the_played_character() {
    let store = SharedStore::default();
    let (w, _t, _) = start_with(pool(1), Box::new(store.clone()), limits()).unwrap();
    let m = w.open().await.unwrap();
    let a = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Refused);
    assert!(w.request(m, Request::Look).await.is_err());
    w.close(m).await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
}

#[tokio::test]
async fn takeover_tells_the_earlier_session_and_leaves_no_gap() {
    let store = SharedStore::default();
    let (w, _t, _) = start_with(pool(1), Box::new(store.clone()), limits()).unwrap();
    let first = opened(&w, "acct-a").await;
    let second = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, first, attach(WALKER)).await.status, Status::Done);
    let took = ask(&w, second, attach(WALKER)).await;
    assert_eq!(took.status, Status::Done, "{}", text(&took));

    // The character was never away between them.
    for change in store.log.lock().unwrap().iter() {
        for (c, h) in &change.holds {
            if c == WALKER {
                assert_eq!(h.as_ref().unwrap().away_since, None, "{change:?}");
            }
        }
    }

    // The earlier session is told, with its next answer, and is unattached.
    let told = ask(&w, first, Request::Look).await;
    assert_eq!(told.status, Status::Refused);
    let said = text(&told);
    assert!(
        said.starts_with("server out: Another session of this account has taken over"),
        "{said}"
    );
    assert!(
        said.contains("not attached, so it has nothing to look at"),
        "{said}"
    );
    // Told once.
    assert!(!text(&ask(&w, first, Request::Look).await).contains("taken over"));
    assert_eq!(ask(&w, second, Request::Look).await.status, Status::Done);
}

#[tokio::test]
async fn an_unseen_lapse_is_committed_when_its_place_is_read_dated_at_expiry() {
    // 1,000 world seconds a second, and a lease of one second.
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(1),
        ..limits()
    };
    let (w, _t, _) = start_with(pool(1000), Box::new(store.clone()), limits).unwrap();
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    let since = store.state.lock().unwrap().clock;
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    let went = ask(
        &w,
        b,
        Request::Go {
            exit: "east".to_string(),
        },
    )
    .await;
    assert_eq!(went.status, Status::Done);

    // Walker's lease runs out after a second. Wren's is renewed every 0.6
    // seconds by a look in the other place, which commits nothing of Walker.
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(ask(&w, b, Request::Look).await.status, Status::Done);
        assert_eq!(hold(&store, WALKER).unwrap().away_since, None);
    }

    // Going into Walker's place reads it: the lapse is committed now, and
    // dated at the lease's expiry, not at the commit.
    std::thread::sleep(Duration::from_millis(600));
    let back = ask(
        &w,
        b,
        Request::Go {
            exit: "west".to_string(),
        },
    )
    .await;
    assert_eq!(back.status, Status::Done);
    let clock = store.state.lock().unwrap().clock;
    let away = hold(&store, WALKER).unwrap().away_since.unwrap();
    assert_eq!(away, since + 1000);
    assert!(clock >= since + 2000, "{clock}");
    // Wren's own lease was renewed by each request, so it is present.
    assert_eq!(hold(&store, WREN).unwrap().away_since, None);
}

#[tokio::test]
async fn a_lapsed_session_is_answered_with_where_its_character_is() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_millis(200),
        ..limits()
    };
    let (w, _t, _) = start_with(pool(1), Box::new(store.clone()), limits).unwrap();
    let a = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    std::thread::sleep(Duration::from_millis(300));

    let before = store.state.lock().unwrap().positions[WALKER].clone();
    let answer = ask(
        &w,
        a,
        Request::Go {
            exit: "east".to_string(),
        },
    )
    .await;
    // Not carried out: the character did not go east.
    assert_eq!(answer.status, Status::Refused);
    assert_eq!(store.state.lock().unwrap().positions[WALKER], before);
    let said = text(&answer);
    assert!(said.contains("lease had lapsed"), "{said}");
    assert!(said.contains("world in: First"), "{said}");

    // The lapse was committed, then the return.
    let log = store.log.lock().unwrap().clone();
    let walker: Vec<Option<u64>> = log
        .iter()
        .flat_map(|c| c.holds.iter())
        .filter(|(c, _)| c == WALKER)
        .map(|(_, h)| h.as_ref().unwrap().away_since)
        .collect();
    assert_eq!(walker.len(), 3, "{walker:?}");
    assert!(walker[1].is_some());
    assert_eq!(walker[2], None);

    // The lease is renewed: the next request is carried out.
    let went = ask(
        &w,
        a,
        Request::Go {
            exit: "east".to_string(),
        },
    )
    .await;
    assert_eq!(went.status, Status::Done);
    assert_eq!(store.state.lock().unwrap().positions[WALKER], SECOND);
}

#[tokio::test]
async fn a_hold_ends_a_day_after_its_character_went_away() {
    // A "day" of one world second.
    let store = SharedStore::default();
    let limits = Limits {
        hold: 1,
        ..limits()
    };
    let (w, _t, _) = start_with(pool(1), Box::new(store.clone()), limits).unwrap();
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    let go_east = Request::Go {
        exit: "east".to_string(),
    };
    assert_eq!(ask(&w, a, go_east).await.status, Status::Done);
    assert_eq!(ask(&w, a, Request::Detach).await.status, Status::Done);
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Refused);

    std::thread::sleep(Duration::from_millis(1100));
    // Free again, and returned to a start place.
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    assert_eq!(hold(&store, WREN).unwrap().account, "acct-b");
    assert_eq!(store.state.lock().unwrap().positions[WREN], FIRST);
    // And the account that held it may take another.
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
}

#[test]
fn the_hold_survives_kill_and_restart() {
    let store = SharedStore::default();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (w, thread, _) = start_with(pool(1), Box::new(store.clone()), limits()).unwrap();
    rt.block_on(async {
        let a = opened(&w, "acct-a").await;
        assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    });
    // Killed: nothing after the attach's own commit reaches the store.
    store.fail.store(true, Ordering::SeqCst);
    drop(w);
    thread.join().unwrap();
    store.fail.store(false, Ordering::SeqCst);
    assert_eq!(hold(&store, WALKER).unwrap().away_since, None);

    let (w, _t, _) = start_with(pool(1), Box::new(store.clone()), limits()).unwrap();
    // Sessions are passing state: it is away from the stored world time.
    let clock = store.state.lock().unwrap().clock;
    assert_eq!(hold(&store, WALKER).unwrap().away_since, Some(clock));
    rt.block_on(async {
        let b = opened(&w, "acct-b").await;
        assert_eq!(ask(&w, b, attach(WALKER)).await.status, Status::Refused);
        let a = opened(&w, "acct-a").await;
        assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    });
}

#[tokio::test]
async fn openings_past_the_limits_are_refused_and_change_nothing() {
    let store = SharedStore::default();
    let limits = Limits {
        capacity: 6,
        ..limits()
    };
    let (w, _t, _) = start_with(pool(1), Box::new(store.clone()), limits).unwrap();
    let mut mine = Vec::new();
    for _ in 0..4 {
        mine.push(opened(&w, "acct-a").await);
    }
    let before = commits(&store);

    // The fifth session for one account (RFD 0013 E2).
    match w.open_for("acct-a").await.unwrap() {
        Opening::Refused(e) => {
            assert_eq!(e.kind, Kind::Refusal);
            assert!(render(&[e]).contains("4 sessions open"));
        }
        other => panic!("{other:?}"),
    }

    // Past capacity, the milestone's sessions included (0006 P19).
    let _m = w.open().await.unwrap();
    let _b = opened(&w, "acct-b").await;
    match w.open_for("acct-c").await.unwrap() {
        Opening::Refused(e) => assert!(render(&[e]).contains("The world is full")),
        other => panic!("{other:?}"),
    }
    assert_eq!(commits(&store), before);

    // The sessions already open are untouched by the refusals.
    for &s in &mine {
        assert!(w.request(s, Request::Look).await.is_ok());
    }
    // Closing one makes room.
    w.close(mine[0]).await;
    opened(&w, "acct-a").await;
}

#[tokio::test]
async fn a_closed_session_leaves_its_character_away_and_held() {
    let store = SharedStore::default();
    let (w, _t, _) = start_with(pool(1), Box::new(store.clone()), limits()).unwrap();
    let a = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    w.close(a).await;
    // A request after the close is answered once the close is applied.
    assert!(w.request(a, Request::Look).await.is_err());
    assert!(hold(&store, WALKER).unwrap().away_since.is_some());
    let again = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, again, attach(WALKER)).await.status, Status::Done);
    assert_eq!(hold(&store, WALKER).unwrap().away_since, None);
}

#[tokio::test]
async fn swap_keeps_accounts_on_their_characters() {
    let store = SharedStore::default();
    let (w, _t, _) = start_with(pool(1), Box::new(store.clone()), limits()).unwrap();
    let a = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a, attach(WREN)).await.status, Status::Done);
    assert!(w.swap(pool(1)).await.unwrap().is_empty());
    let look = ask(&w, a, Request::Look).await;
    assert_eq!(look.status, Status::Done);

    // A character the world no longer has: the session is told and
    // unattached.
    assert!(w.swap(world("x")).await.unwrap().is_empty());
    let told = ask(&w, a, Request::Look).await;
    assert_eq!(told.status, Status::Refused);
    assert!(
        text(&told).contains("no longer in the world"),
        "{}",
        text(&told)
    );
}
