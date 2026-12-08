use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use downdelving_content::{Character, Exit};

use super::*;

const FIRST: &str = "areas/a/places/first";
const SECOND: &str = "areas/a/places/second";
const WALKER: &str = "characters/walker";

fn place(id: &str, name: &str, description: &str, exits: &[(&str, &str)]) -> (String, Place) {
    (
        id.to_string(),
        Place {
            id: id.to_string(),
            area: "areas/a".to_string(),
            name: name.to_string(),
            description: description.to_string(),
            exits: exits
                .iter()
                .map(|(n, to)| Exit {
                    name: n.to_string(),
                    to: to.to_string(),
                    description: None,
                })
                .collect(),
        },
    )
}

fn world(second_description: &str) -> World {
    World {
        clock_scale: 1,
        start: vec![FIRST.to_string()],
        areas: BTreeMap::new(),
        places: [
            place(FIRST, "First", "The first place.", &[("east", SECOND)]),
            place(SECOND, "Second", second_description, &[("west", FIRST)]),
        ]
        .into_iter()
        .collect(),
        characters: [(
            WALKER.to_string(),
            Character {
                id: WALKER.to_string(),
                name: "Walker".to_string(),
                description: "Someone.".to_string(),
            },
        )]
        .into_iter()
        .collect(),
    }
}

/// A store shared with the test, so the test can read what was committed and
/// make commits fail.
#[derive(Clone, Default)]
struct SharedStore {
    state: Arc<Mutex<LiveState>>,
    fail: Arc<AtomicBool>,
    /// Every change committed, in order.
    log: Arc<Mutex<Vec<Change>>>,
}

impl Store for SharedStore {
    fn load(&mut self) -> Result<LiveState, StoreError> {
        Ok(self.state.lock().unwrap().clone())
    }

    fn commit(&mut self, change: &Change) -> Result<(), StoreError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(StoreError("refused".to_string()));
        }
        let mut s = self.state.lock().unwrap();
        s.clock = change.clock;
        for (c, p) in &change.positions {
            s.positions.insert(c.clone(), p.clone());
        }
        for (c, h) in &change.holds {
            match h {
                Some(h) => s.holds.insert(c.clone(), h.clone()),
                None => s.holds.remove(c),
            };
        }
        for (a, g) in &change.found {
            match g {
                Some(g) => s.found.insert(a.clone(), *g),
                None => s.found.remove(a),
            };
        }
        self.log.lock().unwrap().push(change.clone());
        Ok(())
    }
}

fn done(reply: Reply) -> String {
    match reply {
        Ok(Outcome::Done(text)) => text,
        other => panic!("expected Done, got {other:?}"),
    }
}

#[tokio::test]
async fn look_and_go() {
    let store = SharedStore::default();
    let (world_handle, _t, notes) =
        start(world("The second place."), Box::new(store.clone())).unwrap();
    assert_eq!(notes, vec![format!("{WALKER} placed in {FIRST}")]);
    let s = world_handle.open().await.unwrap();

    let text = done(world_handle.look(s).await);
    assert!(text.starts_with("First\n\nThe first place."), "{text}");
    assert!(text.contains("- east: to Second"), "{text}");

    let text = done(world_handle.go(s, "East").await);
    assert!(text.starts_with("You go east.\n\nSecond"), "{text}");
    assert!(done(world_handle.look(s).await).starts_with("Second"));
    assert_eq!(store.state.lock().unwrap().positions[WALKER], SECOND);
}

#[tokio::test]
async fn unknown_exit_is_refused_and_changes_nothing() {
    let store = SharedStore::default();
    let (w, _t, _) = start(world("x"), Box::new(store.clone())).unwrap();
    let s = w.open().await.unwrap();
    let reply = w.go(s, "up").await;
    assert_eq!(
        reply,
        Ok(Outcome::Refused(
            "There is no exit called \"up\" here. The exits are: east.".to_string()
        ))
    );
    assert_eq!(store.state.lock().unwrap().positions[WALKER], FIRST);
}

#[tokio::test]
async fn a_failed_commit_changes_nothing() {
    let store = SharedStore::default();
    let (w, _t, _) = start(world("x"), Box::new(store.clone())).unwrap();
    let s = w.open().await.unwrap();
    store.fail.store(true, Ordering::SeqCst);
    assert!(w.go(s, "east").await.is_err());
    store.fail.store(false, Ordering::SeqCst);
    assert!(done(w.look(s).await).starts_with("First"));
}

#[tokio::test]
async fn resumes_from_stored_state() {
    let store = SharedStore::default();
    store
        .state
        .lock()
        .unwrap()
        .positions
        .insert(WALKER.to_string(), SECOND.to_string());
    store.state.lock().unwrap().clock = 1000;
    let (w, _t, notes) = start(world("x"), Box::new(store.clone())).unwrap();
    assert!(notes.is_empty());
    let s = w.open().await.unwrap();
    assert!(done(w.look(s).await).starts_with("Second"));
    // World time carries on from where it was stored, not from zero.
    assert!(store.state.lock().unwrap().clock >= 1000);
}

#[tokio::test]
async fn swap_changes_text_and_keeps_sessions() {
    let store = SharedStore::default();
    let (w, _t, _) = start(world("Old text."), Box::new(store.clone())).unwrap();
    let s = w.open().await.unwrap();
    done(w.go(s, "east").await);
    assert!(done(w.look(s).await).contains("Old text."));
    assert!(w.swap(world("New text.")).await.unwrap().is_empty());
    assert!(done(w.look(s).await).contains("New text."));
}

#[tokio::test]
async fn swap_moves_a_character_out_of_a_removed_place() {
    let store = SharedStore::default();
    let (w, _t, _) = start(world("x"), Box::new(store.clone())).unwrap();
    let s = w.open().await.unwrap();
    done(w.go(s, "east").await);
    let mut smaller = world("x");
    smaller.places.remove(SECOND);
    smaller.places.get_mut(FIRST).unwrap().exits.clear();
    let notes = w.swap(smaller).await.unwrap();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(done(w.look(s).await).starts_with("First"));
}

#[tokio::test]
async fn a_failed_swap_keeps_the_old_world() {
    let store = SharedStore::default();
    let (w, _t, _) = start(world("Old text."), Box::new(store.clone())).unwrap();
    let s = w.open().await.unwrap();
    done(w.go(s, "east").await);
    store.fail.store(true, Ordering::SeqCst);
    assert!(w.swap(world("New text.")).await.is_err());
    store.fail.store(false, Ordering::SeqCst);
    assert!(done(w.look(s).await).contains("Old text."));
}

#[tokio::test]
async fn two_sessions_share_the_character() {
    let store = SharedStore::default();
    let (w, _t, _) = start(world("x"), Box::new(store.clone())).unwrap();
    let a = w.open().await.unwrap();
    let b = w.open().await.unwrap();
    assert_ne!(a, b);
    done(w.go(a, "east").await);
    assert!(done(w.look(b).await).starts_with("Second"));
    w.close(a).await;
    assert!(w.look(a).await.is_err());
    assert!(done(w.look(b).await).starts_with("Second"));
}

#[test]
fn clock_rescale_keeps_time_passed() {
    let ticks = Ticks::Manual(Arc::default());
    let mut c = Clock::new(50, 1, ticks.clone());
    ticks.advance(std::time::Duration::from_secs(3));
    c.rescale(10);
    assert_eq!(c.now(), 53);
    assert_eq!(c.scale(), 10);
    ticks.advance(std::time::Duration::from_secs(2));
    assert_eq!(c.now(), 73);
    // Earlier ticks read at the scale of their own segment.
    assert_eq!(c.at(std::time::Duration::from_secs(1)), 51);
    c.unscale();
    assert_eq!(c.now(), 55);
}

#[test]
fn world_time_is_kept_when_the_loop_stops() {
    let store = SharedStore::default();
    let (w, thread, _) = start(world("x"), Box::new(store.clone())).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    drop(w);
    thread.join().unwrap();
    assert!(store.state.lock().unwrap().clock >= 1);
}

/// A store that panics on every commit after the first.
struct PanickingStore(usize);

impl Store for PanickingStore {
    fn load(&mut self) -> Result<LiveState, StoreError> {
        Ok(LiveState::default())
    }

    fn commit(&mut self, _: &Change) -> Result<(), StoreError> {
        self.0 += 1;
        assert!(self.0 < 2, "the store fell over");
        Ok(())
    }
}

#[tokio::test]
async fn closed_resolves_when_the_loop_dies() {
    let (w, thread, _) = start(world("x"), Box::new(PanickingStore(0))).unwrap();
    let s = w.open().await.unwrap();
    assert!(w.look(s).await.is_err());
    w.closed().await;
    assert!(thread.join().is_err());
}

mod accounts;
