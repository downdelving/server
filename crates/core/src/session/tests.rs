//! [`WorldLoop::present`]'s two checks, each on its own (server #101, M3).
//!
//! Every caller settles a place before it lists who is present there, so a
//! session whose lease ran out has had its lapse committed by then, and
//! through a request the two checks always agree: a lapsed session's lease
//! has run out, and a session whose lease ran out is lapsed. Each check is
//! defence in depth. These tests call `present` directly, without settling,
//! on a state where only one of them holds, so removing either alone fails
//! one of them.

use std::sync::Arc;

use downdelving_content::{Character, Exit, Place, World};
use downdelving_store::{Change, LiveState, Store, StoreError};

use super::*;
use crate::{Clock, Ticks};

const HERE: &str = "areas/a/places/here";
const LOOKER: &str = "characters/looker";
const OTHER: &str = "characters/other";

/// A store that keeps nothing: `present` reads only memory.
struct Nothing;

impl Store for Nothing {
    fn load(&mut self) -> Result<LiveState, StoreError> {
        Ok(LiveState::default())
    }

    fn commit(&mut self, _: &Change) -> Result<(), StoreError> {
        Ok(())
    }
}

fn character(id: &str, name: &str) -> (String, Character) {
    (
        id.to_string(),
        Character {
            id: id.to_string(),
            name: name.to_string(),
            description: "Someone.".to_string(),
        },
    )
}

/// A world loop on manual ticks with a one-second lease, and two sessions
/// whose characters, Looker and Other, are both in one place, each lease
/// renewed at tick 0 and neither lapsed. Gives the loop, its ticks and
/// Other's session.
fn two_present() -> (WorldLoop, Ticks, SessionId) {
    let world = World {
        clock_scale: 1,
        start: vec![HERE.to_string()],
        areas: BTreeMap::new(),
        places: [(
            HERE.to_string(),
            Place {
                id: HERE.to_string(),
                area: "areas/a".to_string(),
                name: "Here".to_string(),
                description: "A place.".to_string(),
                exits: Vec::<Exit>::new(),
                features: Vec::new(),
                sounds: Vec::new(),
            },
        )]
        .into_iter()
        .collect(),
        characters: [character(LOOKER, "Looker"), character(OTHER, "Other")]
            .into_iter()
            .collect(),
        beings: BTreeMap::new(),
    };
    let ticks = Ticks::Manual(Arc::default());
    let mut wl = WorldLoop {
        world,
        live: LiveState::default(),
        store: Box::new(Nothing),
        clock: Clock::new(0, 1, ticks.clone()),
        sessions: BTreeMap::new(),
        accounts: BTreeMap::new(),
        next_session: 1,
        limits: Limits {
            lease: Duration::from_secs(1),
            ..Limits::default()
        },
        policy: None,
        said: BTreeMap::new(),
        moved: BTreeMap::new(),
        chatted: BTreeMap::new(),
        departures: BTreeMap::new(),
        offers: BTreeMap::new(),
        last_lines: BTreeMap::new(),
        heard: BTreeMap::new(),
    };
    let mut other = 0;
    for (account, character) in [("acct-l", LOOKER), ("acct-o", OTHER)] {
        let at_opening = AtOpening {
            terms: None,
            label: None,
        };
        let Opening::Opened(id) = wl.open_for(account.to_string(), &at_opening) else {
            panic!("{account}'s session did not open");
        };
        wl.accounts.get_mut(&id).unwrap().attached = Some(character.to_string());
        wl.live
            .positions
            .insert(character.to_string(), HERE.to_string());
        other = id;
    }
    assert_eq!(wl.present(LOOKER), ["Other"]);
    (wl, ticks, other)
}

/// A session whose lease has run out is not present, though its lapse is
/// not yet committed. Fails if the lease check is removed.
#[test]
fn a_lease_run_out_is_away_before_its_lapse_is_committed() {
    let (mut wl, ticks, other) = two_present();
    ticks.advance(Duration::from_millis(1500));
    assert!(!wl.accounts[&other].lapsed);
    assert!(wl.present(LOOKER).is_empty());
    // Renewed, it is present again; Looker's own lease is not read.
    wl.accounts.get_mut(&other).unwrap().renewed = wl.clock.tick();
    assert_eq!(wl.present(LOOKER), ["Other"]);
}

/// A lapsed session is not present, though its lease reads as running.
/// Fails if the lapsed check is removed.
#[test]
fn a_lapsed_session_is_away_whatever_its_lease() {
    let (mut wl, _ticks, other) = two_present();
    wl.accounts.get_mut(&other).unwrap().lapsed = true;
    assert!(wl.present(LOOKER).is_empty());
}

/// The lease runs out at its expiry, `renewed + lease`, not a tick later: a
/// nanosecond before it the session is present, at it the session is away.
/// That is the instant `expired` reads, so `settle` commits the lapse of
/// exactly the sessions `present` leaves out, and `tell_place` and `hears`
/// use the same bound (W9: the lease "is 10 minutes" from the last request;
/// server #111). Fails if `present`'s `<` becomes `<=`, or the reverse.
#[test]
fn a_lease_runs_out_at_its_expiry() {
    let (wl, ticks, other) = two_present();
    ticks.advance(Duration::from_secs(1) - Duration::from_nanos(1));
    assert!(!wl.expired(&wl.accounts[&other]));
    assert_eq!(wl.present(LOOKER), ["Other"]);
    ticks.advance(Duration::from_nanos(1));
    assert!(wl.expired(&wl.accounts[&other]));
    assert!(wl.present(LOOKER).is_empty());
}
