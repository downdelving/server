//! The session's queue and `wait` (RFD 0012 W16; W9's arrival and leaving;
//! RFD 0006 P2). Every test runs on manual ticks, and a wait's timeout is a
//! future the test resolves, so nothing waits on a real clock.

use tokio::sync::oneshot;

use super::*;
use crate::event::Event;
use crate::queue::{BATCH, DEPTH};
use crate::table::Tag;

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

/// A timeout that must never be slept on.
async fn never(_: Duration) {
    panic!("this wait should not have slept")
}

/// `wait 0`: never sleeps.
async fn wait0(w: &WorldHandle, s: SessionId) -> Answer {
    w.wait(s, Some(0), never).await.unwrap()
}

/// What `s` has queued, taken by `wait 0` until nothing is left.
async fn drain(w: &WorldHandle, s: SessionId) -> Vec<Event> {
    let mut all = Vec::new();
    loop {
        let a = wait0(w, s).await;
        assert_eq!(a.status, Status::Done, "{}", text(&a));
        assert!(a.events.len() <= BATCH);
        if a.events.is_empty() {
            return all;
        }
        all.extend(a.events);
    }
}

fn lines(events: &[Event]) -> String {
    render(events)
}

/// W16: an arrival and a leaving reach the sessions present in that place,
/// and only those: not another place's, not an unattached session, and
/// never the one that moved.
#[tokio::test]
async fn arrival_and_leaving_reach_a_waiter_in_that_place_only() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool3(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    let c = opened(&w, "acct-c").await;
    let idle = opened(&w, "acct-d").await;

    // Rook goes ahead to the second place; Walker stays in the first.
    assert_eq!(ask(&w, c, attach(ROOK)).await.status, Status::Done);
    assert_eq!(ask(&w, c, go("east")).await.status, Status::Done);
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert!(drain(&w, a).await.is_empty());
    assert!(drain(&w, c).await.is_empty());

    // Wren arrives in the first place.
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    let seen = wait0(&w, a).await;
    assert_eq!(
        lines(&seen.events),
        "world in: Wren is here, a character played by another session.\n"
    );
    let e = &seen.events[0];
    assert_eq!(
        (e.kind, e.tag, e.voice.name()),
        (Kind::Arrival, Tag::In, "world")
    );
    assert!(drain(&w, c).await.is_empty());

    // Wren goes east: the first place sees it leave, the second arrive.
    let went = ask(&w, b, go("east")).await;
    assert_eq!(went.status, Status::Done);
    // The mover is told its own going, and nothing of itself.
    assert!(!text(&went).contains("Wren"), "{}", text(&went));
    assert_eq!(lines(&drain(&w, a).await), "world in: Wren goes east.\n");
    assert_eq!(
        lines(&drain(&w, c).await),
        "world in: Wren is here, a character played by another session.\n"
    );
    assert!(drain(&w, b).await.is_empty());
    // An unattached session is in no place.
    assert!(drain(&w, idle).await.is_empty());
}

/// Those left behind by `go` see which exit the character took, in the
/// words the mover's own line uses, so they can follow it; the line is
/// still a leaving.
#[tokio::test]
async fn going_by_an_exit_names_the_exit() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool3(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    assert!(!drain(&w, a).await.is_empty());

    assert_eq!(ask(&w, b, go("east")).await.status, Status::Done);
    let seen = drain(&w, a).await;
    assert_eq!(lines(&seen), "world in: Wren goes east.\n");
    assert_eq!(
        (seen[0].kind, seen[0].tag, seen[0].voice.name()),
        (Kind::Leaving, Tag::In, "world")
    );
}

/// [`pool3`] with two sounds in the first place.
fn sounding() -> World {
    let mut w = pool3();
    w.places.get_mut(FIRST).unwrap().sounds = vec![
        "The wind gets up.".to_string(),
        "Rain on the turf.".to_string(),
    ];
    w
}

/// A wait of 5 seconds that sleeps to its timeout at once.
async fn quiet_wait(w: &WorldHandle, s: SessionId) -> Answer {
    w.wait(s, Some(5), |_| async {}).await.unwrap()
}

/// A wait that sleeps to its timeout with nothing to take hears the next of
/// its place's sounds, in the world's voice, in character, going round. A
/// `wait 0` never sleeps, so hears nothing, and a drain still ends.
#[tokio::test]
async fn a_quiet_wait_hears_the_place_in_turn() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(sounding(), &store, limits());
    let a = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert!(drain(&w, a).await.is_empty());

    let heard = quiet_wait(&w, a).await;
    assert_eq!(heard.status, Status::Done);
    assert_eq!(lines(&heard.events), "world in: The wind gets up.\n");
    let e = &heard.events[0];
    assert_eq!(
        (e.kind, e.tag, e.voice.name()),
        (Kind::Sound, Tag::In, "world")
    );
    assert_eq!(
        lines(&quiet_wait(&w, a).await.events),
        "world in: Rain on the turf.\n"
    );
    assert_eq!(
        lines(&quiet_wait(&w, a).await.events),
        "world in: The wind gets up.\n"
    );
    assert!(drain(&w, a).await.is_empty());
    // A sound is no commit.
    let before = commits(&store);
    quiet_wait(&w, a).await;
    assert_eq!(commits(&store), before);
}

/// What is heard is the waiter's alone, and counted for each character and
/// place: another character starts at the first sound, and a place with
/// none gives a quiet wait nothing, as before.
#[tokio::test]
async fn each_character_hears_each_place_from_its_first_sound() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(sounding(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    drain(&w, a).await;

    assert_eq!(
        lines(&quiet_wait(&w, a).await.events),
        "world in: The wind gets up.\n"
    );
    // Wren, present, is told nothing of it, and hears the first sound too.
    assert!(drain(&w, b).await.is_empty());
    assert_eq!(
        lines(&quiet_wait(&w, b).await.events),
        "world in: The wind gets up.\n"
    );

    // The second place has no sounds.
    assert_eq!(ask(&w, b, go("east")).await.status, Status::Done);
    drain(&w, a).await;
    let quiet = quiet_wait(&w, b).await;
    assert_eq!((quiet.status, quiet.events.len()), (Status::Done, 0));
    // Back in the first, Wren goes on from where it left off.
    assert_eq!(ask(&w, b, go("west")).await.status, Status::Done);
    drain(&w, a).await;
    assert_eq!(
        lines(&quiet_wait(&w, b).await.events),
        "world in: Rain on the turf.\n"
    );

    // An unattached session is in no place, and hears nothing.
    let idle = opened(&w, "acct-d").await;
    assert!(quiet_wait(&w, idle).await.events.is_empty());
}

/// The round of sounds belongs to the character, not the session: played
/// again, by a detach and attach or by a takeover from a new session of
/// its account, it goes on from the sound after the last it heard, never
/// from the first as a new session would.
#[tokio::test]
async fn a_character_played_again_goes_on_round_its_sounds() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(sounding(), &store, limits());
    let a = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    drain(&w, a).await;
    assert_eq!(
        lines(&quiet_wait(&w, a).await.events),
        "world in: The wind gets up.\n"
    );

    // Detached and attached again in the same session.
    assert_eq!(ask(&w, a, Request::Detach).await.status, Status::Done);
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    drain(&w, a).await;
    assert_eq!(
        lines(&quiet_wait(&w, a).await.events),
        "world in: Rain on the turf.\n"
    );

    // Once more round, so the next is not the first a new session would
    // begin at.
    assert_eq!(
        lines(&quiet_wait(&w, a).await.events),
        "world in: The wind gets up.\n"
    );

    // Taken over by a new session of the same account.
    let again = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, again, attach(WALKER)).await.status, Status::Done);
    drain(&w, again).await;
    assert_eq!(
        lines(&quiet_wait(&w, again).await.events),
        "world in: Rain on the turf.\n"
    );
}

/// An event queued before the timeout is what the wait takes, and no sound
/// is heard or counted with it.
#[tokio::test]
async fn an_event_comes_before_any_sound() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(sounding(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    drain(&w, a).await;
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    assert_eq!(
        lines(&quiet_wait(&w, a).await.events),
        "world in: Wren is here, a character played by another session.\n"
    );
    assert_eq!(
        lines(&quiet_wait(&w, a).await.events),
        "world in: The wind gets up.\n"
    );
}

/// W16: `wait 0` asks without waiting, and an unattached session's wait
/// passes no check (W10). A timeout past 120 is refused and changes nothing.
#[tokio::test]
async fn wait_0_returns_at_once() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool(1), &store, limits());
    let a = opened(&w, "acct-a").await;
    let empty = wait0(&w, a).await;
    assert_eq!((empty.status, empty.events.len()), (Status::Done, 0));
    // The plain request is the same wait, and never sleeps either.
    let empty = ask(&w, a, Request::Wait { timeout: 120 }).await;
    assert_eq!((empty.status, empty.events.len()), (Status::Done, 0));

    let before = commits(&store);
    for timeout in [121, u32::MAX] {
        let refused = w.wait(a, Some(timeout), never).await.unwrap();
        assert_eq!(refused.status, Status::Refused);
        assert_eq!(
            text(&refused),
            "server out: The timeout of wait must be a whole number of seconds from 0 to\n\
             .. 120, in digits with no leading zero; 30 if not given.\n"
        );
    }
    assert_eq!(commits(&store), before);

    // With no policy, an unattached wait is still answered: it is not a
    // command (W10).
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(pool(1), &store, limits(), None);
    let a = opened(&w, "acct-a").await;
    assert_eq!(wait0(&w, a).await.status, Status::Done);
}

/// W16: a wait with nothing queued sleeps in the door, not the loop, so
/// other sessions go on; it ends when an event is queued, at the timeout
/// with none, or when its session ends.
#[tokio::test]
async fn a_sleeping_wait_blocks_nobody_and_ends_three_ways() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool(1), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    assert_eq!(
        lines(&drain(&w, a).await),
        "world in: Wren is here, a character played by another session.\n"
    );

    // Woken by an event. The timeout is the default, 30 seconds.
    let (asleep_tx, asleep) = oneshot::channel();
    let waiter = {
        let w = w.clone();
        tokio::spawn(async move {
            w.wait(a, None, move |d| {
                asleep_tx.send(d).unwrap();
                std::future::pending()
            })
            .await
        })
    };
    assert_eq!(asleep.await.unwrap(), Duration::from_secs(30));
    // While it sleeps, the loop serves others.
    assert_eq!(ask(&w, b, Request::Look).await.status, Status::Done);
    assert_eq!(ask(&w, b, go("east")).await.status, Status::Done);
    let woke = waiter.await.unwrap().unwrap();
    assert_eq!(woke.status, Status::Done);
    assert_eq!(lines(&woke.events), "world in: Wren goes east.\n");

    // At the timeout, with none.
    let (fire, timeout) = oneshot::channel::<()>();
    let (asleep_tx, asleep) = oneshot::channel();
    let waiter = {
        let w = w.clone();
        tokio::spawn(async move {
            w.wait(a, Some(5), move |d| {
                asleep_tx.send(d).unwrap();
                async move {
                    let _ = timeout.await;
                }
            })
            .await
        })
    };
    assert_eq!(asleep.await.unwrap(), Duration::from_secs(5));
    fire.send(()).unwrap();
    let timed_out = waiter.await.unwrap().unwrap();
    assert_eq!(
        (timed_out.status, timed_out.events.len()),
        (Status::Done, 0)
    );

    // When its session ends, with the reason.
    let (asleep_tx, asleep) = oneshot::channel();
    let waiter = {
        let w = w.clone();
        tokio::spawn(async move {
            w.wait(a, Some(120), move |_| {
                asleep_tx.send(()).unwrap();
                std::future::pending()
            })
            .await
        })
    };
    asleep.await.unwrap();
    w.close(a).await;
    let ended = waiter.await.unwrap().unwrap_err();
    assert!(ended.0.contains("has closed"), "{ended}");
}

/// W16: past the check, a wait sends the loop one renewal; being woken
/// renews nothing more, and an open connection renews nothing (W9).
#[tokio::test]
async fn a_wait_renews_the_lease_once() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(1),
        ..limits()
    };
    let (w, _t, ticks) = begin(pool(1), &store, limits);
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    assert_eq!(
        lines(&drain(&w, a).await),
        "world in: Wren is here, a character played by another session.\n"
    );

    // The wait renews at 0.9 s, so the lease runs to 1.9 s. Wren's look
    // keeps Wren's own lease running.
    ticks.advance(Duration::from_millis(900));
    assert_eq!(ask(&w, b, Request::Look).await.status, Status::Done);
    let (asleep_tx, asleep) = oneshot::channel();
    let waiter = {
        let w = w.clone();
        tokio::spawn(async move {
            w.wait(a, Some(60), move |_| {
                asleep_tx.send(()).unwrap();
                std::future::pending()
            })
            .await
        })
    };
    asleep.await.unwrap();
    // Wren goes at 1.4 s, its own lease renewed by the request; the wait
    // wakes and takes the line.
    ticks.advance(Duration::from_millis(500));
    assert_eq!(ask(&w, b, go("east")).await.status, Status::Done);
    assert_eq!(waiter.await.unwrap().unwrap().events.len(), 1);

    // At 2 s the lease has run out: had waking renewed it at 1.4 s, it
    // would run to 2.4 s.
    ticks.advance(Duration::from_millis(600));
    let back = ask(&w, a, Request::Look).await;
    assert_eq!(back.status, Status::Refused);
    assert!(text(&back).contains("lease had lapsed"), "{}", text(&back));
    // Dated at the expiry, 1.9 s, which world time at scale 1 reads as 1.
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

/// W16: a queue holds 200 events; past that the oldest of the place go
/// first, and one `server` event says how many.
#[tokio::test]
async fn overflow_gives_one_count() {
    let store = SharedStore::default();
    // W16 alone: no limit on moves (#98), so one account can fill it at once.
    let limits = Limits {
        moves_per_minute: usize::MAX,
        ..limits()
    };
    let (w, _t, _ticks) = begin(pool(1), &store, limits);
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    // Wren arrives, then goes and comes back 105 times: 211 lines for
    // Walker's session, which takes none of them meanwhile.
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    for _ in 0..105 {
        assert_eq!(ask(&w, b, go("east")).await.status, Status::Done);
        assert_eq!(ask(&w, b, go("west")).await.status, Status::Done);
    }

    let first = wait0(&w, a).await;
    assert_eq!(first.events.len(), BATCH);
    assert_eq!(first.events[0].kind, Kind::Notice);
    assert!(
        lines(&first.events[..1]).starts_with("server out: 11 events were not kept"),
        "{}",
        lines(&first.events[..1])
    );
    // The oldest went: what is left begins with a leaving, not the arrival.
    assert_eq!(lines(&first.events[1..2]), "world in: Wren goes east.\n");
    let rest = drain(&w, a).await;
    assert_eq!(first.events.len() - 1 + rest.len(), DEPTH);
    // Told once.
    assert!(
        rest.iter().all(|e| e.kind != Kind::Notice),
        "{}",
        lines(&rest)
    );
    assert_eq!(
        lines(&rest[rest.len() - 1..]),
        "world in: Wren is here, a character played by another session.\n"
    );
}

/// W9: those present see one line that a character is no longer there, the
/// same however it went away, and one when it returns; a takeover shows
/// neither. Going by an exit is not going away: it names the exit.
#[tokio::test]
async fn leaving_is_the_same_however_it_left() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool3(), &store, limits());
    let watcher = opened(&w, "acct-w").await;
    assert_eq!(ask(&w, watcher, attach(WREN)).await.status, Status::Done);
    let here = "world in: Walker is here, a character played by another session.\n";
    let gone = "world in: Walker is no longer here.\n";

    let a = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert_eq!(lines(&drain(&w, watcher).await), here);
    // Detached.
    assert_eq!(ask(&w, a, Request::Detach).await.status, Status::Done);
    assert_eq!(lines(&drain(&w, watcher).await), gone);
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert_eq!(lines(&drain(&w, watcher).await), here);
    // Through an exit, and back.
    assert_eq!(ask(&w, a, go("east")).await.status, Status::Done);
    assert_eq!(
        lines(&drain(&w, watcher).await),
        "world in: Walker goes east.\n"
    );
    assert_eq!(ask(&w, a, go("west")).await.status, Status::Done);
    assert_eq!(lines(&drain(&w, watcher).await), here);
    // Taken over by another session of the account: never away, so nothing.
    let a2 = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a2, attach(WALKER)).await.status, Status::Done);
    assert!(drain(&w, watcher).await.is_empty());
    // The earlier session is told, by its own queue.
    let told = drain(&w, a).await;
    assert!(lines(&told).contains("taken over"), "{}", lines(&told));
    // Closed.
    w.close(a2).await;
    assert_eq!(lines(&drain(&w, watcher).await), gone);

    // Taken out of the world by a swap.
    let r = opened(&w, "acct-r").await;
    assert_eq!(ask(&w, r, attach(ROOK)).await.status, Status::Done);
    assert_eq!(
        lines(&drain(&w, watcher).await),
        "world in: Rook is here, a character played by another session.\n"
    );
    assert!(w.swap(pool(1)).await.unwrap().is_empty());
    assert_eq!(
        lines(&drain(&w, watcher).await),
        "world in: Rook is no longer here.\n"
    );
    let told = drain(&w, r).await;
    assert!(
        lines(&told).contains("no longer in the world"),
        "{}",
        lines(&told)
    );
}

/// W9: an away character is named in no later event: not when others come
/// and go, and not when its hold ends and it is moved to a start place. It
/// is named again only when it returns.
#[tokio::test]
async fn an_away_character_is_named_in_no_later_event() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(1),
        hold: 5,
        ..limits()
    };
    let (w, _t, ticks) = begin(pool3(), &store, limits);
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    // Walker goes east and back, so its hold's end will move it.
    assert_eq!(ask(&w, a, go("east")).await.status, Status::Done);
    assert_eq!(ask(&w, a, go("west")).await.status, Status::Done);
    assert_eq!(ask(&w, b, attach(WREN)).await.status, Status::Done);
    // Present, Walker sees Wren arrive.
    assert_eq!(
        lines(&drain(&w, a).await),
        "world in: Wren is here, a character played by another session.\n"
    );

    // Walker's lease runs out at 1 s; Wren's is renewed at 0.6 s.
    ticks.advance(Duration::from_millis(600));
    assert_eq!(ask(&w, b, Request::Look).await.status, Status::Done);
    ticks.advance(Duration::from_millis(600));
    // Wren's look reads the place: the lapse is committed, and the leaving
    // line comes first in the answer, long after the lease ran out.
    let look = ask(&w, b, Request::Look).await;
    assert!(
        text(&look).starts_with("world in: Walker is no longer here.\nworld in: First"),
        "{}",
        text(&look)
    );

    // From here, what Wren's session is shown never names Walker.
    let mut later: Vec<Event> = Vec::new();
    let c = opened(&w, "acct-c").await;
    assert_eq!(ask(&w, c, attach(ROOK)).await.status, Status::Done);
    later.extend(ask(&w, b, go("east")).await.events);
    later.extend(ask(&w, b, go("west")).await.events);
    // Keep Wren present, a step at a time, past the end of Walker's hold,
    // dated away at 1 and ending at 6.
    for _ in 0..9 {
        ticks.advance(Duration::from_millis(600));
        later.extend(ask(&w, b, Request::Look).await.events);
    }
    // An attach reads every hold: Walker's ends, and it is moved, unseen.
    let d = opened(&w, "acct-d").await;
    let bare = ask(&w, d, Request::Attach { character: None }).await;
    assert!(text(&bare).contains(WALKER), "{}", text(&bare));
    assert_eq!(hold(&store, WALKER), None);
    later.extend(drain(&w, b).await);
    later.extend(ask(&w, b, Request::Look).await.events);
    assert!(
        later.iter().any(|e| e.kind == Kind::Arrival),
        "{}",
        lines(&later)
    );
    assert!(!lines(&later).contains("Walker"), "{}", lines(&later));
    // Walker's own session was shown nothing while it was away: its queue
    // holds only the end of its hold, then comes its look's refusal.
    let own = ask(&w, a, Request::Look).await;
    assert_eq!(own.events.len(), 2, "{}", text(&own));
    assert!(
        text(&own).contains("hold on\n.. > Walker"),
        "{}",
        text(&own)
    );

    // It returns when it is attached again, and that is told.
    assert_eq!(ask(&w, d, attach(WALKER)).await.status, Status::Done);
    assert_eq!(
        lines(&drain(&w, b).await),
        "world in: Walker is here, a character played by another session.\n"
    );
}

/// W9 and W8: a takeover of a session whose lapse was committed brings its
/// character back from away, so those present, who saw it leave, see it
/// return.
#[tokio::test]
async fn a_lapsed_character_taken_over_is_seen_to_return() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(1),
        ..limits()
    };
    let (w, _t, ticks) = begin(pool(1), &store, limits);
    let a = opened(&w, "acct-a").await;
    let watcher = opened(&w, "acct-w").await;
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    assert_eq!(ask(&w, watcher, attach(WREN)).await.status, Status::Done);
    ticks.advance(Duration::from_millis(600));
    assert!(drain(&w, watcher).await.is_empty());
    ticks.advance(Duration::from_millis(600));
    let look = ask(&w, watcher, Request::Look).await;
    assert!(
        text(&look).starts_with("world in: Walker is no longer here."),
        "{}",
        text(&look)
    );
    let a2 = opened(&w, "acct-a").await;
    assert_eq!(ask(&w, a2, attach(WALKER)).await.status, Status::Done);
    assert_eq!(
        lines(&drain(&w, watcher).await),
        "world in: Walker is here, a character played by another session.\n"
    );
}

/// Wren comes to Walker's place, or leaves it: what Walker's session is told.
async fn wren_moves(w: &WorldHandle, b: SessionId, here: &mut bool) -> &'static str {
    let r = if *here { Request::Detach } else { attach(WREN) };
    assert_eq!(ask(w, b, r).await.status, Status::Done);
    *here = !*here;
    if *here {
        "world in: Wren is here, a character played by another session.\n"
    } else {
        "world in: Wren is no longer here.\n"
    }
}

/// Polls `fut` once, with the task's own context.
async fn poll_once<F: Future>(mut fut: std::pin::Pin<&mut F>) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(fut.as_mut().poll(cx))).await
}

/// Polls `fut` once, here, with a waker that does nothing: for a test that
/// must not await while it holds the loop up.
fn poll_now<F: Future>(fut: std::pin::Pin<&mut F>) -> Poll<F::Output> {
    fut.poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
}

/// W16, and server #38's review: a door that drops a `wait` part way loses
/// no event, even after the loop has taken them and answered, while its
/// reply is unread; they reach the next wait, and each reaches the session
/// once. Dropped asleep and then woken, and dropped with events already
/// queued, with the loop's reply unread and with it read.
///
/// The world loop runs on its own thread, so how far one poll gets depends
/// on how quickly the loop answers (#41). Nothing here counts polls: the
/// unread reply is made certain by holding the loop up at a commit while the
/// wait sends its command, and the read one by polling, a bounded number of
/// times, until the wait is done.
#[tokio::test]
async fn a_wait_dropped_part_way_loses_nothing() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin(pool3(), &store, limits());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    // Rook's session holds the loop up: its look commits, and so stops at
    // the store's lock. Attached first, so Walker's session is told nothing
    // of it.
    let c = opened(&w, "acct-c").await;
    assert_eq!(ask(&w, c, attach(ROOK)).await.status, Status::Done);
    assert_eq!(ask(&w, a, attach(WALKER)).await.status, Status::Done);
    let mut here = false;
    for asleep_first in [true, false] {
        for read in [false, true] {
            assert!(drain(&w, a).await.is_empty());
            let (asleep_tx, mut asleep) = oneshot::channel();
            let mut fut = Box::pin(w.wait(a, Some(60), move |_| {
                let _ = asleep_tx.send(());
                std::future::pending()
            }));
            let expected = if asleep_first {
                tokio::select! {
                    biased;
                    _ = &mut asleep => {}
                    r = fut.as_mut() => panic!("the wait ended before it slept: {r:?}"),
                }
                wren_moves(&w, b, &mut here).await
            } else {
                wren_moves(&w, b, &mut here).await
            };
            let mut delivered = Vec::new();
            if read {
                // Each round, the loop answers a later request, so it has
                // taken up what the wait sent; the wait reads the reply.
                let mut rounds = 0;
                loop {
                    if let Poll::Ready(r) = poll_once(fut.as_mut()).await {
                        delivered = r.unwrap().events;
                        break;
                    }
                    rounds += 1;
                    assert!(rounds < 100, "the wait never read the loop's reply");
                    ask(&w, c, Request::Look).await;
                }
                assert_eq!(lines(&delivered), expected);
            } else {
                // A fresh budget, so no send below is put off by tokio's.
                tokio::task::yield_now().await;
                let mut held = Box::pin(ask(&w, c, Request::Look));
                {
                    let _gate = store.state.lock().unwrap();
                    // Rook's look is sent, and the loop stops at its commit.
                    assert!(poll_now(held.as_mut()).is_pending());
                    // The wait's command is sent behind it, so no reply can
                    // have come.
                    assert!(poll_now(fut.as_mut()).is_pending());
                }
                held.await;
                // The channel is first in, first out: this is answered only
                // once the loop has taken up the wait's command and answered.
                ask(&w, c, Request::Look).await;
            }
            drop(fut);
            let after = drain(&w, a).await;
            assert_eq!(
                (lines(&delivered), lines(&after)),
                if read {
                    (expected.to_string(), String::new())
                } else {
                    (String::new(), expected.to_string())
                },
                "asleep first: {asleep_first}, read: {read}"
            );
        }
    }
}
