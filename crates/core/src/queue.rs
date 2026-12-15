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
//! *How deep.* [`DEPTH`] events. Past that the oldest channel lines are
//! dropped first (RFD 0032 CH3, W16 as it replaces it), then the oldest
//! events of its place, those addressed to it last, and one `server` event
//! says how many (W16). That event is not kept in the queue: it is made when
//! the queue is next taken, and comes first.
//!
//! *Channel lines* (RFD 0032 CH3; W16 as it replaces it): "nearby" also
//! covers each channel the session hears. They come by a scope of their own,
//! [`Scope::Channel`], so that chat can push out only chat.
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
//!
//! *Nothing is lost to a caller that gives up.* Events taken for an answer
//! are lent, not yet gone: the loop sends them, and they are gone only once
//! the caller, holding them, acknowledges the loan
//! ([`WorldHandle::request`](crate::WorldHandle::request) does, before it
//! returns). A door that drops a request or a `wait` part way, before it has
//! them, never acknowledges, and the next command of the session that takes
//! from the queue first puts the loan back at the front, overflow notice
//! included. So every event reaches the session at least once; it reaches it
//! twice only if two of one session's requests run at once and the later
//! takes back the earlier's loan before the earlier acknowledges, which a
//! door that "takes one request at a time" (W16) never does.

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
    /// arrival or a leaving. Dropped after channel lines.
    Place,
    /// A line on a channel the session hears (RFD 0032 CH3). Dropped first.
    Channel,
}

#[derive(Debug)]
struct Queued {
    scope: Scope,
    event: Event,
}

/// Events dropped by overflow, by the scope they came by, so the notice can
/// say which went (W16).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Dropped {
    channel: u64,
    place: u64,
    session: u64,
}

impl Dropped {
    fn any(self) -> bool {
        self.channel + self.place + self.session > 0
    }

    fn add(&mut self, other: Dropped) {
        self.channel += other.channel;
        self.place += other.place;
        self.session += other.session;
    }
}

/// One session's queue (W16): passing state, lost with the session (W9).
#[derive(Debug)]
pub(crate) struct Queue {
    events: VecDeque<Queued>,
    /// Events dropped since the queue was last taken.
    dropped: Dropped,
    /// What the current loan took, oldest first, and the drops its notice
    /// told: put back unless acknowledged (see the module's documentation).
    lent: Vec<Queued>,
    lent_dropped: Dropped,
    /// The current loan's number, for [`Queue::acknowledge`].
    loan: u64,
    /// Woken on every push, and when the session closes.
    waker: Arc<Notify>,
}

impl Queue {
    pub(crate) fn new() -> Queue {
        Queue {
            events: VecDeque::new(),
            dropped: Dropped::default(),
            lent: Vec::new(),
            lent_dropped: Dropped::default(),
            loan: 0,
            waker: Arc::new(Notify::new()),
        }
    }

    /// Queues `event`, dropping the oldest channel line if the queue is full,
    /// or else the oldest event of the place, or else the oldest addressed to
    /// the session, and wakes a wait.
    pub(crate) fn push(&mut self, scope: Scope, event: Event) {
        self.events.push_back(Queued { scope, event });
        self.overflow();
        self.waker.notify_one();
    }

    /// Drops the oldest channel line, or else the oldest event of the place,
    /// or else the oldest addressed to the session, until the queue holds no
    /// more than [`DEPTH`] (RFD 0032 CH3).
    fn overflow(&mut self) {
        while self.events.len() > DEPTH {
            let oldest = self
                .events
                .iter()
                .position(|q| q.scope == Scope::Channel)
                .or_else(|| self.events.iter().position(|q| q.scope == Scope::Place));
            let gone = self.events.remove(oldest.unwrap_or(0));
            match gone.map(|q| q.scope) {
                Some(Scope::Channel) => self.dropped.channel += 1,
                Some(Scope::Place) => self.dropped.place += 1,
                Some(Scope::Session) => self.dropped.session += 1,
                None => {}
            }
        }
    }

    /// Begins a loan for one command of the loop: an earlier loan never
    /// acknowledged is put back at the front first, since its caller gave up
    /// before it had the events. Returns the new loan's number.
    pub(crate) fn lend(&mut self) -> u64 {
        if self.lending() {
            for q in self.lent.drain(..).rev() {
                self.events.push_front(q);
            }
            self.dropped.add(std::mem::take(&mut self.lent_dropped));
            self.overflow();
        }
        self.loan += 1;
        self.loan
    }

    /// The current loan's number.
    pub(crate) fn current_loan(&self) -> u64 {
        self.loan
    }

    /// Whether the current loan holds anything to acknowledge.
    pub(crate) fn lending(&self) -> bool {
        !self.lent.is_empty() || self.lent_dropped.any()
    }

    /// The caller of loan `loan` has its events: they are gone. A loan
    /// already put back, or superseded, is left alone.
    pub(crate) fn acknowledge(&mut self, loan: u64) {
        if loan == self.loan {
            self.lent.clear();
            self.lent_dropped = Dropped::default();
        }
    }

    /// Takes up to `most` events, oldest first, into the current loan. If
    /// any were dropped, the one `server` event saying how many comes first,
    /// and counts as one of them.
    pub(crate) fn take(&mut self, most: usize) -> Vec<Event> {
        let mut out = Vec::new();
        if self.dropped.any() && most > 0 {
            out.push(dropped(self.dropped));
            self.lent_dropped.add(std::mem::take(&mut self.dropped));
        }
        while out.len() < most {
            let Some(q) = self.events.pop_front() else {
                break;
            };
            out.push(q.event.clone());
            self.lent.push(q);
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

/// The one `server` event that says how many events were dropped (W16),
/// and which: channel lines go first (RFD 0032 CH3), then the oldest of the
/// place, those addressed to the session only when neither is queued.
fn dropped(count: Dropped) -> Event {
    let total = count.channel + count.place + count.session;
    let (n, were) = if total == 1 {
        ("1 event".to_string(), "was")
    } else {
        (format!("{total} events"), "were")
    };
    let which = match (count.channel > 0, count.place > 0, count.session > 0) {
        (false, true, false) => "the oldest from its character's place went first",
        (false, false, _) => {
            "with nothing from its character's place queued, the oldest addressed to it went"
        }
        (false, true, true) => {
            "the oldest from its character's place went first, then the oldest addressed to it"
        }
        (true, false, false) => "the oldest channel lines went first",
        (true, true, false) => {
            "the oldest channel lines went first, then the oldest from its character's place"
        }
        (true, false, true) => {
            "the oldest channel lines went first, then, with nothing from its character's \
             place queued, the oldest addressed to it"
        }
        (true, true, true) => {
            "the oldest channel lines went first, then the oldest from its character's place, \
             then the oldest addressed to it"
        }
    };
    // One channel line is a line, not lines.
    let which = if count.channel == 1 {
        which.replacen("channel lines", "channel line", 1)
    } else {
        which.to_string()
    };
    Event::new(
        Kind::Notice,
        Tag::Out,
        Voice::Server,
        format!("{n} {were} not kept: this session's queue holds {DEPTH}, and {which}."),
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

    fn line(n: usize) -> Event {
        Event::new(Kind::Chat, Tag::Out, Voice::Server, format!("c{n}"))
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
        assert_eq!(
            texts(&first[..1]),
            [
                "1 event was not kept: this session's queue holds 200, and with nothing from \
              its character's place queued, the oldest addressed to it went."
            ]
        );
        assert_eq!(texts(&first[1..3]), ["s1", "s2"]);
        assert_eq!(first.len(), BATCH);
    }

    /// The notice says which went (server #38's review): the place's only,
    /// the session's only, or the place's and then the session's.
    #[test]
    fn the_overflow_notice_says_which_went() {
        let notice = |q: &mut Queue| texts(&q.take(1)).remove(0);
        let mut q = Queue::new();
        for n in 0..DEPTH + 2 {
            q.push(Scope::Place, place(n));
        }
        assert_eq!(
            notice(&mut q),
            "2 events were not kept: this session's queue holds 200, and the oldest from \
             its character's place went first."
        );

        // An unattached session is told only what is addressed to it.
        let mut q = Queue::new();
        for n in 0..DEPTH + 3 {
            q.push(Scope::Session, own(n));
        }
        assert_eq!(
            notice(&mut q),
            "3 events were not kept: this session's queue holds 200, and with nothing from \
             its character's place queued, the oldest addressed to it went."
        );

        // One of the place, then, with none of it left, the session's.
        let mut q = Queue::new();
        q.push(Scope::Place, place(0));
        for n in 0..DEPTH + 1 {
            q.push(Scope::Session, own(n));
        }
        assert_eq!(
            notice(&mut q),
            "2 events were not kept: this session's queue holds 200, and the oldest from \
             its character's place went first, then the oldest addressed to it."
        );
        assert_eq!(texts(&q.take(1)), ["s1"]);
    }

    /// RFD 0032 CH3, CH6: past 200, channel lines are dropped first, oldest
    /// first; then the place's; then those addressed to the session; and
    /// one `server` event says how many, and which went.
    #[test]
    fn overflow_drops_channel_lines_first_then_the_place_then_the_session() {
        let notice = |q: &mut Queue| texts(&q.take(1)).remove(0);
        // Channel lines alone go, oldest first, while any is queued: chat
        // pushes out only chat.
        let mut q = Queue::new();
        q.push(Scope::Session, own(0));
        q.push(Scope::Place, place(0));
        q.push(Scope::Channel, line(0));
        q.push(Scope::Place, place(1));
        for n in 1..DEPTH {
            q.push(Scope::Channel, line(n));
        }
        // 3 + 199 + 1 = 203 pushed: 3 go, all channel lines.
        assert_eq!(
            notice(&mut q),
            "3 events were not kept: this session's queue holds 200, and the oldest \
             channel lines went first."
        );
        let rest = texts(&q.take(usize::MAX));
        assert_eq!(rest.len(), DEPTH);
        assert_eq!(rest[..4], ["s0", "p0", "p1", "c3"]);
        assert_eq!(rest.last().unwrap(), &format!("c{}", DEPTH - 1));

        // With the channel lines gone, the place's go next, then the
        // session's: each step in order, and the notice says so.
        let mut q = Queue::new();
        q.push(Scope::Channel, line(0));
        q.push(Scope::Channel, line(1));
        q.push(Scope::Place, place(0));
        for n in 0..DEPTH {
            q.push(Scope::Session, own(n));
        }
        // 203 pushed: both channel lines, then the place's one.
        assert_eq!(
            notice(&mut q),
            "3 events were not kept: this session's queue holds 200, and the oldest \
             channel lines went first, then the oldest from its character's place."
        );
        assert_eq!(texts(&q.take(2)), ["s0", "s1"]);

        let mut q = Queue::new();
        q.push(Scope::Channel, line(0));
        q.push(Scope::Place, place(0));
        for n in 0..DEPTH + 1 {
            q.push(Scope::Session, own(n));
        }
        assert_eq!(
            notice(&mut q),
            "3 events were not kept: this session's queue holds 200, and the oldest \
             channel line went first, then the oldest from its character's place, then the \
             oldest addressed to it."
        );
        assert_eq!(texts(&q.take(1)), ["s1"]);

        let mut q = Queue::new();
        q.push(Scope::Channel, line(0));
        for n in 0..DEPTH + 1 {
            q.push(Scope::Session, own(n));
        }
        assert_eq!(
            notice(&mut q),
            "2 events were not kept: this session's queue holds 200, and the oldest \
             channel line went first, then, with nothing from its character's place queued, \
             the oldest addressed to it."
        );

        // One channel line alone: a line, and one event.
        let mut q = Queue::new();
        for n in 0..DEPTH + 1 {
            q.push(Scope::Channel, line(n));
        }
        assert_eq!(
            notice(&mut q),
            "1 event was not kept: this session's queue holds 200, and the oldest channel \
             line went first."
        );
    }

    /// Events taken and never acknowledged are put back at the front, notice
    /// included, by the next loan; acknowledged ones are gone, and an
    /// acknowledgement of a loan already put back changes nothing.
    #[test]
    fn a_loan_not_acknowledged_is_put_back() {
        let mut q = Queue::new();
        for n in 0..DEPTH + 1 {
            q.push(Scope::Place, place(n));
        }
        let first = q.lend();
        let lent = q.take(4);
        assert_eq!(texts(&lent[1..]), ["p1", "p2", "p3"]);
        assert!(q.lending());

        // Its caller gave up: the next loan has the same events first.
        let second = q.lend();
        assert_ne!(first, second);
        assert!(!q.lending());
        assert_eq!(q.take(4), lent);
        q.acknowledge(first);
        assert!(q.lending());
        q.acknowledge(second);
        assert!(!q.lending());

        // Gone for good: the next loan starts after them.
        q.lend();
        assert_eq!(texts(&q.take(1)), ["p4"]);

        // Putting back never holds more than DEPTH: the place goes first.
        let mut q = Queue::new();
        for n in 0..DEPTH {
            q.push(Scope::Place, place(n));
        }
        q.lend();
        assert_eq!(texts(&q.take(1)), ["p0"]);
        q.push(Scope::Session, own(0));
        q.lend();
        let all = q.take(usize::MAX);
        assert_eq!(all.len(), DEPTH + 1);
        assert!(texts(&all[..1])[0].starts_with("1 event was not kept"));
        assert_eq!(texts(&all[1..3]), ["p1", "p2"]);
        assert_eq!(texts(&all[DEPTH..]), ["s0"]);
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
