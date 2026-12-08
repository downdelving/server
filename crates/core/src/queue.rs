//! A session's queue of events, which `wait` takes from (RFD 0012 W16; RFD
//! 0006 P2: "take the next event").
//!
//! *How it is filled.* The loop pushes onto a session's queue only as it
//! commits (W13), and only what W16 calls "nearby": 0006's scopes `self`,
//! what is addressed to the session or happens to its character, and
//! `place`, what anyone present in its character's place would perceive.
//! "Nothing from adjacent places, the area or the instance at first." A
//! session's own commands are answered directly and never queued: "a refusal
//! is an event to its sender alone" (W13).
//!
//! *How deep.* [`DEPTH`] events. Past that the oldest events of its place
//! are dropped first, those addressed to it last, and one `server` event says
//! how many (W16). That event is not kept in the queue: it is made when the
//! queue is next taken, and comes first.
//!
//! *Numbering.* "Events are numbered within the session only" (W16). Each
//! queue is the session's own, its order is the order the loop committed in,
//! and nothing is counted across sessions: there is no number that is shared
//! with, or could tell anything of, another session or the server. No door
//! shows a number yet, and W15 keeps identifiers and counts out of a result's
//! fields, so the queue keeps none.
//!
//! *How a wait sleeps.* Pushing wakes the queue's [`Notify`], which a door's
//! `wait` sleeps on, outside the loop (W16: it "sleeps in the door on the
//! session's own queue"); see [`WorldHandle::wait`](crate::WorldHandle::wait).

use std::collections::VecDeque;
use std::sync::Arc;

use tokio::sync::Notify;

use crate::event::{Event, Kind, Voice};
use crate::table::Tag;

/// How many events a session's queue holds (W16).
pub const DEPTH: usize = 200;

/// How many events a `wait` returns at most (W16: "with every queued event
/// up to 20").
pub const BATCH: usize = 20;

/// Which of W16's scopes an event reached the session by: 0006's `self`, or
/// its character's `place`. It decides only which events overflow drops
/// first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    /// Addressed to the session, or about what happened to its character:
    /// 0006's `self`. Dropped last.
    Session,
    /// What anyone present in its character's place would perceive: an
    /// arrival or a leaving. Dropped first.
    Place,
}

#[derive(Debug)]
struct Queued {
    scope: Scope,
    event: Event,
}

/// One session's queue (W16): passing state, lost with the session (W9).
#[derive(Debug)]
pub(crate) struct Queue {
    events: VecDeque<Queued>,
    /// Events dropped since the queue was last taken.
    dropped: u64,
    /// Woken on every push, and when the session closes.
    waker: Arc<Notify>,
}

impl Queue {
    pub(crate) fn new() -> Queue {
        Queue {
            events: VecDeque::new(),
            dropped: 0,
            waker: Arc::new(Notify::new()),
        }
    }

    /// Queues `event`, dropping the oldest event of the place if the queue is
    /// full, or else the oldest addressed to the session, and wakes a wait.
    pub(crate) fn push(&mut self, scope: Scope, event: Event) {
        if self.events.len() >= DEPTH {
            let oldest = self
                .events
                .iter()
                .position(|q| q.scope == Scope::Place)
                .unwrap_or(0);
            self.events.remove(oldest);
            self.dropped += 1;
        }
        self.events.push_back(Queued { scope, event });
        self.waker.notify_one();
    }

    /// Takes up to `most` events, oldest first. If any were dropped, the one
    /// `server` event saying how many comes first, and counts as one of
    /// them.
    pub(crate) fn take(&mut self, most: usize) -> Vec<Event> {
        let mut out = Vec::new();
        if self.dropped > 0 && most > 0 {
            out.push(dropped(self.dropped));
            self.dropped = 0;
        }
        while out.len() < most {
            let Some(q) = self.events.pop_front() else {
                break;
            };
            out.push(q.event);
        }
        out
    }

    /// What a wait sleeps on.
    pub(crate) fn waker(&self) -> Arc<Notify> {
        Arc::clone(&self.waker)
    }

    /// Wakes a wait without queuing anything: the session has ended (W16).
    pub(crate) fn wake(&self) {
        self.waker.notify_one();
    }
}

/// The one `server` event that says how many events were dropped (W16).
fn dropped(count: u64) -> Event {
    let (n, were) = if count == 1 {
        ("1 event".to_string(), "was")
    } else {
        (format!("{count} events"), "were")
    };
    Event::new(
        Kind::Notice,
        Tag::Out,
        Voice::Server,
        format!(
            "{n} {were} not kept: this session's queue holds {DEPTH}, and the oldest from \
             its character's place went first."
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::render;

    fn place(n: usize) -> Event {
        Event::new(Kind::Arrival, Tag::In, Voice::World, format!("p{n}"))
    }

    fn own(n: usize) -> Event {
        Event::new(Kind::Notice, Tag::Out, Voice::Server, format!("s{n}"))
    }

    fn texts(events: &[Event]) -> Vec<String> {
        events.iter().map(|e| e.parts[0].text.clone()).collect()
    }

    #[test]
    fn events_are_taken_oldest_first_up_to_the_most_asked() {
        let mut q = Queue::new();
        for n in 0..25 {
            q.push(Scope::Place, place(n));
        }
        let first = q.take(BATCH);
        assert_eq!(first.len(), 20);
        assert_eq!(texts(&first)[0], "p0");
        assert_eq!(texts(&first)[19], "p19");
        assert_eq!(texts(&q.take(BATCH)), ["p20", "p21", "p22", "p23", "p24"]);
        assert!(q.take(BATCH).is_empty());
    }

    /// W16: past 200, the oldest events of the place go first, those
    /// addressed to the session last, and one `server` event says how many.
    #[test]
    fn overflow_drops_the_place_first_and_says_how_many_once() {
        let mut q = Queue::new();
        q.push(Scope::Session, own(0));
        for n in 0..DEPTH + 4 {
            q.push(Scope::Place, place(n));
        }
        let all = q.take(usize::MAX);
        assert_eq!(all.len(), DEPTH + 1);
        assert_eq!(
            render(&all[..1]),
            "server out: 5 events were not kept: this session's queue holds 200, and the\n\
             .. oldest from its character's place went first.\n"
        );
        // The session's own event is kept; the five oldest of the place went.
        assert_eq!(texts(&all[1..3]), ["s0", "p5"]);
        assert_eq!(texts(&all[all.len() - 1..]), [format!("p{}", DEPTH + 3)]);
        // Told once.
        q.push(Scope::Place, place(0));
        assert_eq!(texts(&q.take(BATCH)), ["p0"]);

        // With nothing of the place left, the oldest addressed to it goes.
        let mut q = Queue::new();
        for n in 0..DEPTH + 1 {
            q.push(Scope::Session, own(n));
        }
        let first = q.take(BATCH);
        assert!(render(&first[..1]).starts_with("server out: 1 event was not kept"));
        assert_eq!(texts(&first[1..3]), ["s1", "s2"]);
        assert_eq!(first.len(), BATCH);
    }

    /// Each push wakes a wait; a wake with nothing queued finds nothing.
    #[tokio::test]
    async fn a_push_wakes_a_wait() {
        let mut q = Queue::new();
        let waker = q.waker();
        q.push(Scope::Place, place(0));
        // The wake was stored, so a wait that begins after it is not lost.
        waker.notified().await;
        assert_eq!(texts(&q.take(BATCH)), ["p0"]);
        q.wake();
        waker.notified().await;
        assert!(q.take(BATCH).is_empty());
    }
}
