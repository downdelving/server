//! The world loop and the session interface (RFD 0006, A1, P1, P2).
//!
//! One thread, the world loop, owns all world state: the loaded content
//! snapshot, live state, the clock and the sessions. It takes [`Command`]s from
//! one queue and applies them one at a time, so there are no locks and one
//! order of events. Doors never touch world state; they hold a [`WorldHandle`]
//! and send commands through it.
//!
//! Each command happens entirely or not at all: the loop works out the change,
//! commits it to the store, and only then changes its memory and replies
//! (P11). If the commit fails, nothing changed.
//!
//! The session interface of P2 at the milestone is: open a session (which
//! attaches it to the one played character, since there are no accounts),
//! `look`, `go`, and close. Several sessions may be attached to the same
//! character at once; their commands are applied in the order they arrive.
//!
//! For the front doors of RFD 0012 (the MCP front door, on `main` since RFD
//! 0022 admitted it), the crate also holds the one table of commands ([`table`], W10) and
//! the events a session is shown, with the one text renderer ([`event`],
//! W13, W14), and sessions opened for an account, which attach, hold a lease
//! and keep a pooled character for a while ([`session`], W7 to W9). Every
//! command of such a session is tested for its tag against the session's
//! state, then checked against the policy, before its built-in part runs
//! ([`check`], W10, W17; [`policy`], RFD 0009 Y1, Y2). Each such session has
//! a queue of events, which the loop fills only as it commits, and which
//! `wait` takes from without holding up the loop ([`queue`], W16). The
//! milestone's sessions are untouched by them.

pub mod boards;
pub mod check;
pub mod event;
pub mod policy;
pub mod queue;
pub mod session;
pub mod table;

use std::collections::BTreeMap;
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::Poll;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use downdelving_content::{Place, World};
use downdelving_store::{Change, Hold, LiveState, Store, StoreError};
use tokio::sync::{Notify, mpsc, oneshot};

use policy::Policy;

use session::{AccountSession, Answer, AtOpening, Limits, Opening, Request, Status};

/// Identifies a session for as long as the server runs. Sessions are passing
/// state (P12) and are not stored.
pub type SessionId = u64;

/// What [`Command::Take`] answers: up to 20 events, the waker to sleep on,
/// and the loan to acknowledge, if any.
type Taken = (Vec<event::Event>, Arc<Notify>, Option<u64>);

/// How deep the command queue is before senders wait.
const QUEUE_DEPTH: usize = 256;

/// What a command did, in words for the one who sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The command was carried out.
    Done(String),
    /// The world said no, for example to an exit that does not exist. Nothing
    /// changed.
    Refused(String),
}

/// The command could not be carried out for a reason outside play: the store
/// failed, or the world loop has stopped. Nothing changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure(pub String);

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failure {}

pub type Reply = Result<Outcome, Failure>;

/// A command for the world loop. Every reply goes back on its own channel.
#[derive(Debug)]
pub enum Command {
    Open {
        reply: oneshot::Sender<SessionId>,
    },
    /// Opens a session for an account (RFD 0012 W7, step 3), and queues
    /// what it is told as it opens (step 4).
    OpenFor {
        account: String,
        at_opening: AtOpening,
        reply: oneshot::Sender<Opening>,
    },
    /// A pass of `account` was found in the clear and revoked (RFD 0012
    /// W12; RFD 0008 G4): the account is told at its next opening (W7 step
    /// 4; RFD 0019 M14), by a notice kept in the store.
    Found {
        account: String,
        reply: oneshot::Sender<Result<(), Failure>>,
    },
    Close {
        session: SessionId,
    },
    /// A request of an account's session ([`session`]), answered with the
    /// number of the loan its queued events were taken on, if any, which the
    /// caller acknowledges once it has them ([`queue`]).
    Request {
        session: SessionId,
        request: Request,
        reply: oneshot::Sender<Result<(Answer, Option<u64>), Failure>>,
    },
    /// What a `wait` asleep in its door takes when it wakes (W16): up to 20
    /// queued events, with no renewal and no check, the waker to sleep on
    /// again, and the loan to acknowledge; `None` once the session has
    /// closed.
    Take {
        session: SessionId,
        reply: oneshot::Sender<Option<Taken>>,
    },
    /// What a `wait` that slept to its timeout with nothing to take hears:
    /// the next of the sounds of its character's place, counted for that
    /// character and place; `None` for a session unattached, lapsed or
    /// closed, or in a place with none. Nothing is queued or committed.
    Hear {
        session: SessionId,
        reply: oneshot::Sender<Option<event::Event>>,
    },
    /// The caller of a request or take has the events of loan `loan`, so
    /// they leave the session's queue for good ([`queue`]).
    Acknowledge {
        session: SessionId,
        loan: u64,
    },
    Look {
        session: SessionId,
        reply: oneshot::Sender<Reply>,
    },
    Go {
        session: SessionId,
        exit: String,
        reply: oneshot::Sender<Reply>,
    },
    /// Replace the content snapshot with a new, already validated one. The
    /// reply lists what reconciliation did.
    Swap {
        world: Box<World>,
        reply: oneshot::Sender<Result<Vec<String>, Failure>>,
    },
}

/// A door's way into the world: a sender on the world loop's queue.
#[derive(Debug, Clone)]
pub struct WorldHandle {
    tx: mpsc::Sender<Command>,
}

fn stopped() -> Failure {
    Failure("the world loop has stopped".to_string())
}

impl WorldHandle {
    async fn ask<T>(&self, make: impl FnOnce(oneshot::Sender<T>) -> Command) -> Result<T, Failure> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(make(reply)).await.map_err(|_| stopped())?;
        rx.await.map_err(|_| stopped())
    }

    /// Resolves when the world loop has stopped, for whatever reason, including
    /// a panic. A server that sees this has nothing left to serve.
    pub async fn closed(&self) {
        self.tx.closed().await;
    }

    /// Opens a session attached to the played character.
    pub async fn open(&self) -> Result<SessionId, Failure> {
        self.ask(|reply| Command::Open { reply }).await
    }

    /// Opens a session for `account`, unattached (RFD 0012 W7, steps 3 and
    /// 4), or refuses it past capacity or past the account's own limit,
    /// changing nothing ([`session`]). What it is told as it opens is
    /// queued for it, so it comes with its first request (plan conflict 7):
    /// see [`open_for_with`](Self::open_for_with), which this calls with
    /// nothing read by the door.
    pub async fn open_for(&self, account: &str) -> Result<Opening, Failure> {
        self.open_for_with(account, AtOpening::default()).await
    }

    /// [`open_for`](Self::open_for), with what the door read for W7 step 4
    /// that the loop cannot: the terms version of the pass that proved the
    /// account, against the version in force (RFD 0008 I10).
    pub async fn open_for_with(
        &self,
        account: &str,
        at_opening: AtOpening,
    ) -> Result<Opening, Failure> {
        let account = account.to_string();
        self.ask(|reply| Command::OpenFor {
            account,
            at_opening,
            reply,
        })
        .await
    }

    /// Keeps, for `account`'s next opening, the notice that a pass of it
    /// was found in the clear and revoked (RFD 0012 W12; RFD 0008 G4; RFD
    /// 0019 M14). Only the account identifier is kept: never the pass, its
    /// hash, a DID or where it was found. An error means the store refused
    /// it, and the account is not told; the revocation stands.
    pub async fn pass_found(&self, account: &str) -> Result<(), Failure> {
        let account = account.to_string();
        self.ask(|reply| Command::Found { account, reply }).await?
    }

    /// Takes up a request of a session [`open_for`](Self::open_for) opened.
    ///
    /// The queued events its answer carries leave the session's queue only
    /// once this has them: if it is dropped before, they are put back for
    /// the session's next request or wait ([`queue`]).
    ///
    /// *One at a time.* A door sends one session's requests and waits
    /// strictly one after another (RFD 0012 W5, W16): two at once on one
    /// session could each take the same put-back events, and so show them
    /// twice. *Dropping one.* Only queued events are put back: if a request
    /// is dropped after the loop has taken it up, its own events (its
    /// outcome) are lost with it, though what it did stands. So a door
    /// cancels no request in flight but [`wait`](Self::wait).
    pub async fn request(&self, session: SessionId, request: Request) -> Result<Answer, Failure> {
        let (answer, loan) = self
            .ask(|reply| Command::Request {
                session,
                request,
                reply,
            })
            .await??;
        self.acknowledge(session, loan).await;
        Ok(answer)
    }

    /// Tells the loop this holds loan `loan`'s events. Sent before the events
    /// are handed on, and cancellable without loss: dropped before it is
    /// sent, the events are put back. A loop that has stopped needs nothing.
    async fn acknowledge(&self, session: SessionId, loan: Option<u64>) {
        if let Some(loan) = loan {
            let _ = self.tx.send(Command::Acknowledge { session, loan }).await;
        }
    }

    /// `wait` (RFD 0012 W16; 0006 P2: "take the next event"), for a session
    /// [`open_for`](Self::open_for) opened. `timeout` is in whole seconds, 30
    /// if not given, at most 120, and 0 to ask without waiting.
    ///
    /// It sends the loop one request, which is tested, checked and renews
    /// the lease like any other (W9, W10), and is answered at once with up to
    /// 20 queued events. If none was queued, it sleeps here, in the door, on
    /// the session's own queue, which the loop fills only as it commits, so
    /// the loop and every other session go on meanwhile. It ends as soon as
    /// an event is queued, with every queued event up to 20; at the timeout,
    /// with the next of the place's sounds, if it has any, and otherwise
    /// none; or when the session ends, with the reason, as a [`Failure`].
    /// Waking renews nothing more. An event queued after the timeout and
    /// before the sound is taken by the next wait.
    ///
    /// Like [`request`](Self::request), one at a time on a session; unlike
    /// it, a wait may be dropped while it sleeps, losing nothing.
    ///
    /// `sleep` gives the future that resolves at the timeout: the door's
    /// timer, such as `tokio::time::sleep`, and a test's own future, so no
    /// test waits on a real clock. It is called only if the wait sleeps.
    pub async fn wait<F: Future<Output = ()>>(
        &self,
        session: SessionId,
        timeout: Option<u32>,
        sleep: impl FnOnce(Duration) -> F,
    ) -> Result<Answer, Failure> {
        let table::ArgType::Seconds { default, .. } = table::WAIT else {
            unreachable!("wait's timeout is a number of seconds");
        };
        let timeout = timeout.unwrap_or(default);
        let answer = self.request(session, Request::Wait { timeout }).await?;
        if answer.status != Status::Done || !answer.events.is_empty() || timeout == 0 {
            return Ok(answer);
        }
        let mut sleep = pin!(sleep(Duration::from_secs(u64::from(timeout))));
        let mut gone = pin!(self.tx.closed());
        loop {
            let Some((events, waker, loan)) =
                self.ask(|reply| Command::Take { session, reply }).await?
            else {
                return Err(Failure(format!(
                    "session {session} has closed, so its wait has ended"
                )));
            };
            if !events.is_empty() {
                self.acknowledge(session, loan).await;
                return Ok(Answer {
                    status: Status::Done,
                    events,
                });
            }
            // A push between the take and here is not lost: the waker keeps
            // it for this sleep. A stale one wakes it to find nothing, and it
            // sleeps again. When suspensions exist (RFD 0009 Y14), one that
            // sets `play` aside must end this listening (W16): wake the queue
            // and end the wait with the reason, as a close does.
            let mut woken = pin!(waker.notified());
            let why = poll_fn(|cx| {
                if woken.as_mut().poll(cx).is_ready() {
                    Poll::Ready(None)
                } else if sleep.as_mut().poll(cx).is_ready() {
                    Poll::Ready(Some(Ok(())))
                } else if gone.as_mut().poll(cx).is_ready() {
                    Poll::Ready(Some(Err(stopped())))
                } else {
                    Poll::Pending
                }
            })
            .await;
            match why {
                None => continue,
                Some(Ok(())) => {
                    let heard = self.ask(|reply| Command::Hear { session, reply }).await?;
                    return Ok(Answer {
                        status: Status::Done,
                        events: heard.into_iter().collect(),
                    });
                }
                Some(Err(f)) => return Err(f),
            }
        }
    }

    /// Closes a session. The character stays where it is; one an account
    /// played is away, and its hold runs on (0007 D19).
    pub async fn close(&self, session: SessionId) {
        let _ = self.tx.send(Command::Close { session }).await;
    }

    pub async fn look(&self, session: SessionId) -> Reply {
        self.ask(|reply| Command::Look { session, reply }).await?
    }

    pub async fn go(&self, session: SessionId, exit: &str) -> Reply {
        let exit = exit.to_string();
        self.ask(|reply| Command::Go {
            session,
            exit,
            reply,
        })
        .await?
    }

    /// Swaps in a new content snapshot between two commands (P8). Sessions are
    /// untouched. On failure the old snapshot stays.
    pub async fn swap(&self, world: World) -> Result<Vec<String>, Failure> {
        self.ask(|reply| Command::Swap {
            world: Box::new(world),
            reply,
        })
        .await?
    }
}

/// The monotonic clock the world loop reads: real, or, in tests, moved by
/// hand so that a lease or a hold can run out without waiting for it.
#[derive(Debug, Clone)]
pub(crate) enum Ticks {
    /// Time since this instant.
    Real(Instant),
    /// Nanoseconds set by [`Ticks::advance`].
    #[cfg_attr(not(test), allow(dead_code))]
    Manual(Arc<AtomicU64>),
}

impl Ticks {
    fn real() -> Ticks {
        Ticks::Real(Instant::now())
    }

    /// Time since the clock began.
    pub(crate) fn elapsed(&self) -> Duration {
        match self {
            Ticks::Real(start) => start.elapsed(),
            Ticks::Manual(nanos) => Duration::from_nanos(nanos.load(Ordering::SeqCst)),
        }
    }

    /// Moves a manual clock on by `by`. A real one is not moved.
    #[cfg(test)]
    pub(crate) fn advance(&self, by: Duration) {
        if let Ticks::Manual(nanos) = self {
            let by = u64::try_from(by.as_nanos()).unwrap_or(u64::MAX);
            nanos.fetch_add(by, Ordering::SeqCst);
        }
    }
}

/// One stretch of world time at one scale, from a tick on.
#[derive(Debug, Clone, Copy)]
struct Segment {
    since: Duration,
    base: u64,
    scale: u32,
}

/// World time (P15): seconds the server stores, advanced from a monotonic
/// clock while it runs, times the world's clock scale. Time while the server is
/// down is not world time, and the machine's date is never read.
///
/// Each change of scale begins a new segment, and the old ones are kept, so
/// the world time at any earlier tick of this run is exact (RFD 0012 W9
/// dates a lapse at its lease's expiry, which may be long past). A segment is
/// added only at a content swap, so they are few.
#[derive(Debug)]
struct Clock {
    ticks: Ticks,
    segments: Vec<Segment>,
}

impl Clock {
    fn new(base: u64, scale: u32, ticks: Ticks) -> Clock {
        let since = ticks.elapsed();
        Clock {
            ticks,
            segments: vec![Segment { since, base, scale }],
        }
    }

    fn tick(&self) -> Duration {
        self.ticks.elapsed()
    }

    fn now(&self) -> u64 {
        self.at(self.tick())
    }

    /// The world time [`now`](Self::now) gave, or would have given, at
    /// `tick`. A tick before the clock began reads as its beginning.
    fn at(&self, tick: Duration) -> u64 {
        let seg = self
            .segments
            .iter()
            .rev()
            .find(|seg| seg.since <= tick)
            .unwrap_or(&self.segments[0]);
        let elapsed = tick.saturating_sub(seg.since).as_secs();
        seg.base
            .saturating_add(elapsed.saturating_mul(u64::from(seg.scale)))
    }

    #[cfg(test)]
    fn scale(&self) -> u32 {
        self.segments[self.segments.len() - 1].scale
    }

    /// Re-bases at the current world time with a new scale, so a change of
    /// scale never moves time already passed.
    fn rescale(&mut self, scale: u32) {
        let since = self.tick();
        let base = self.at(since);
        self.segments.push(Segment { since, base, scale });
    }

    /// Takes back the last [`rescale`](Self::rescale).
    fn unscale(&mut self) {
        if self.segments.len() > 1 {
            self.segments.pop();
        }
    }
}

/// Starts the world loop on its own thread, with `world` as the content
/// snapshot and live state read from `store`.
///
/// Before it returns, live state is reconciled with the content (a character
/// with no position, or in a place that no longer exists, is put in the first
/// start place, P28) and the result committed. The thread runs until every
/// [`WorldHandle`] is dropped, then commits the clock once more.
///
/// Sessions are not stored, so every hold whose character was played when
/// the server stopped is dated away at the stored world time, which is the
/// world time now (P15), and the characters held are reconciled as the
/// played one is.
///
/// No policy is named (RFD 0009 Y1), so the check allows nothing: every
/// command of an account's session is refused (Y17, item 4). The milestone's
/// sessions pass no check and are unchanged.
pub fn start(
    world: World,
    store: Box<dyn Store>,
) -> Result<(WorldHandle, JoinHandle<()>, Vec<String>), StoreError> {
    start_with_policy(world, store, None)
}

/// [`start`], with the policy the configuration names, read by
/// [`Policy::load`] (RFD 0009 Y1). `None`, for a policy that is missing or
/// malformed, fails closed: every command of an account's session is
/// refused, as with [`start`]. Whether a server with no policy should start
/// at all is its caller's to decide.
pub fn start_with_policy(
    world: World,
    store: Box<dyn Store>,
    policy: Option<Policy>,
) -> Result<(WorldHandle, JoinHandle<()>, Vec<String>), StoreError> {
    start_configured(world, store, policy, Settings::default())
}

/// What the configuration read at start sets in the world loop, beside the
/// policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Settings {
    /// The boards' switch, `[boards] on = true` (RFD 0036 BD8): off by
    /// default. Off, five board tools are refused, saying the boards are
    /// closed, and `withdraw` still works; the record stays, unserved.
    pub boards: bool,
}

/// [`start_with_policy`], with `settings`.
pub fn start_configured(
    world: World,
    store: Box<dyn Store>,
    policy: Option<Policy>,
    settings: Settings,
) -> Result<(WorldHandle, JoinHandle<()>, Vec<String>), StoreError> {
    let limits = Limits {
        boards: settings.boards,
        ..Limits::default()
    };
    start_with(world, store, limits, Ticks::real(), policy)
}

fn start_with(
    world: World,
    mut store: Box<dyn Store>,
    limits: Limits,
    ticks: Ticks,
    policy: Option<Policy>,
) -> Result<(WorldHandle, JoinHandle<()>, Vec<String>), StoreError> {
    let live = store.load()?;
    let clock = Clock::new(live.clock, world.clock_scale, ticks);
    let mut wl = WorldLoop {
        world,
        live,
        store,
        clock,
        sessions: BTreeMap::new(),
        accounts: BTreeMap::new(),
        next_session: 1,
        limits,
        policy,
        said: BTreeMap::new(),
        moved: BTreeMap::new(),
        chatted: BTreeMap::new(),
        departures: BTreeMap::new(),
        offers: BTreeMap::new(),
        last_lines: BTreeMap::new(),
        heard: BTreeMap::new(),
    };
    let (mut changes, mut notes) = reconcile(&wl.world, &wl.live);
    let (held, held_notes) = session::reconcile_held(&wl.world, &wl.live.positions, &wl.live.holds);
    changes.extend(held);
    notes.extend(held_notes);
    let away: Vec<(String, Option<Hold>)> = wl
        .live
        .holds
        .iter()
        .filter(|(_, h)| h.away_since.is_none())
        .map(|(c, h)| {
            let hold = Hold {
                account: h.account.clone(),
                away_since: Some(wl.live.clock),
            };
            (c.clone(), Some(hold))
        })
        .collect();
    wl.commit_with(changes, away).map_err(|f| StoreError(f.0))?;

    let (tx, mut rx) = mpsc::channel(QUEUE_DEPTH);
    let thread = std::thread::Builder::new()
        .name("world-loop".to_string())
        .spawn(move || {
            while let Some(cmd) = rx.blocking_recv() {
                wl.apply(cmd);
            }
            // Every handle is gone: the server is stopping. Keep the world
            // time that has passed since the last command (P15), and date
            // away every character an account's session still plays, at
            // now or at its lease's expiry (W9), so a restart does not
            // stretch 0007 D19's day. A killed process cannot do this: then
            // `start` dates those holds at the stored world time, the last
            // commit's. A close whose commit failed is dated when it is next
            // settled.
            let away = wl.stopping_holds();
            if let Err(f) = wl.commit_with(Vec::new(), away) {
                eprintln!("downdelving: world time could not be saved at shutdown: {f}");
            }
        })
        .map_err(|e| StoreError(format!("cannot start the world loop: {e}")))?;
    Ok((WorldHandle { tx }, thread, notes))
}

/// Positions that must change for live state to fit `world`, with a note for
/// each. Nothing is deleted: a position naming a place that has gone is
/// overwritten only for the played character; any other stays as it is until
/// that character is played.
fn reconcile(world: &World, live: &LiveState) -> (Vec<(String, String)>, Vec<String>) {
    let character = &world.played_character().id;
    let start = &world.first_start().id;
    match live.positions.get(character) {
        Some(place) if world.place(place).is_some() => (Vec::new(), Vec::new()),
        Some(place) => (
            vec![(character.clone(), start.clone())],
            vec![format!(
                "{character} was in {place}, which is no longer a place; moved to {start}"
            )],
        ),
        None => (
            vec![(character.clone(), start.clone())],
            vec![format!("{character} placed in {start}")],
        ),
    }
}

struct WorldLoop {
    world: World,
    live: LiveState,
    store: Box<dyn Store>,
    clock: Clock,
    /// The milestone's sessions, each to the identifier of the character it
    /// is attached to.
    sessions: BTreeMap<SessionId, String>,
    /// Sessions opened for an account ([`session`]).
    accounts: BTreeMap<SessionId, AccountSession>,
    next_session: SessionId,
    limits: Limits,
    /// The policy the check applies (RFD 0009 Y1, Y2), read at start; `None`
    /// allows nothing.
    policy: Option<Policy>,
    /// For each account, the ticks of its `say`s heard in the last minute,
    /// oldest first (RFD 0027 S4). Times only: never the text (SP2).
    said: BTreeMap<String, std::collections::VecDeque<Duration>>,
    /// When each account's characters were last moved, by `go` or by an
    /// `attach` that was not a takeover, in the last
    /// [`session::SAY_WINDOW`] (`server` #98), oldest first.
    moved: BTreeMap<String, std::collections::VecDeque<Duration>>,
    /// For each account, the ticks of its `chat`s heard in the last minute,
    /// oldest first (RFD 0032 CH4). Times only: never the text or channel.
    chatted: BTreeMap<String, std::collections::VecDeque<Duration>>,
    /// For each place and character, the exit by which the character last
    /// left that place, if it has not arrived there since: what those
    /// present were told when it went, kept so `say` with `to` can say it
    /// to whoever asks after it there. In memory only, so a restart forgets
    /// it.
    departures: BTreeMap<(String, String), String>,
    /// For each character and being, how many times the being has given
    /// that character its idle, so each idle offers the next of its `asks`.
    /// In memory only, so a restart offers the first ones again.
    offers: BTreeMap<(String, String), usize>,
    /// For each character and being, the topic's line the being last gave
    /// that character, if its last answer to it was one, so a line given
    /// again is told as a repeat. In memory only, like `offers`.
    last_lines: BTreeMap<(String, String), String>,
    /// For each character and place, how many of the place's sounds the
    /// character has heard there, so each quiet wait hears the next. In
    /// memory only, so a restart begins each place at its first again.
    heard: BTreeMap<(String, String), usize>,
}

impl WorldLoop {
    fn apply(&mut self, cmd: Command) {
        // A reply whose receiver has gone (the session closed while waiting)
        // is dropped; the command still happened.
        match cmd {
            Command::Open { reply } => {
                let id = self.next_session;
                self.next_session += 1;
                self.sessions
                    .insert(id, self.world.played_character().id.clone());
                let _ = reply.send(id);
            }
            Command::OpenFor {
                account,
                at_opening,
                reply,
            } => {
                let _ = reply.send(self.open_for(account, &at_opening));
            }
            Command::Found { account, reply } => {
                let _ = reply.send(self.found(account));
            }
            Command::Close { session } => {
                if self.sessions.remove(&session).is_none() {
                    self.close_account(session);
                }
            }
            // Each lends its session's queued events, putting back any an
            // earlier caller gave up on ([`queue`]); a reply whose receiver
            // has gone leaves its loan unacknowledged, to be put back.
            Command::Request {
                session,
                request,
                reply,
            } => {
                self.lend(session);
                let answer = self.request(session, request);
                let loan = self.loan(session);
                self.found_lent(session, loan);
                let _ = reply.send(answer.map(|a| (a, loan)));
            }
            Command::Take { session, reply } => {
                self.lend(session);
                let taken = self.take_waiting(session);
                let loan = self.loan(session);
                self.found_lent(session, loan);
                let _ = reply.send(taken.map(|(events, waker)| (events, waker, loan)));
            }
            Command::Hear { session, reply } => {
                let _ = reply.send(self.hear(session));
            }
            Command::Acknowledge { session, loan } => self.acknowledge(session, loan),
            Command::Look { session, reply } => {
                let _ = reply.send(self.look(session));
            }
            Command::Go {
                session,
                exit,
                reply,
            } => {
                let _ = reply.send(self.go(session, &exit));
            }
            Command::Swap { world, reply } => {
                let _ = reply.send(self.swap(*world));
            }
        }
    }

    /// Commits the clock and `positions`, then applies them in memory. On
    /// failure memory is untouched.
    fn commit(&mut self, positions: Vec<(String, String)>) -> Result<(), Failure> {
        self.commit_with(positions, Vec::new())
    }

    /// Commits the clock, `positions` and `holds` together, then applies them
    /// in memory. On failure memory is untouched.
    fn commit_with(
        &mut self,
        positions: Vec<(String, String)>,
        holds: Vec<(String, Option<Hold>)>,
    ) -> Result<(), Failure> {
        self.commit_change(Change {
            clock: self.clock.now(),
            positions,
            holds,
            ..Change::default()
        })
    }

    /// Commits `change`, its clock set to now, then applies it in memory. On
    /// failure memory is untouched.
    fn commit_change(&mut self, mut change: Change) -> Result<(), Failure> {
        change.clock = self.clock.now();
        self.store
            .commit(&change)
            .map_err(|e| Failure(format!("the world could not be saved: {e}")))?;
        self.live.apply(&change);
        Ok(())
    }

    fn character_of(&self, session: SessionId) -> Result<&str, Failure> {
        self.sessions
            .get(&session)
            .map(String::as_str)
            .ok_or_else(|| Failure(format!("session {session} is not open")))
    }

    fn here(&self, character: &str) -> &Place {
        // Reconciliation keeps the played character's position valid in the
        // current snapshot, and that of every character an account holds;
        // an account's session attaches only to a placed character.
        let place = &self.live.positions[character];
        &self.world.places[place]
    }

    fn look(&mut self, session: SessionId) -> Reply {
        let character = self.character_of(session)?.to_string();
        self.commit(Vec::new())?;
        Ok(Outcome::Done(render(&self.world, self.here(&character))))
    }

    fn go(&mut self, session: SessionId, exit_name: &str) -> Reply {
        let character = self.character_of(session)?.to_string();
        let here = self.here(&character);
        let Some(exit) = here.exit(exit_name) else {
            let names: Vec<&str> = here.exits.iter().map(|e| e.name.as_str()).collect();
            let listed = if names.is_empty() {
                "There are no exits here.".to_string()
            } else {
                format!("The exits are: {}.", names.join(", "))
            };
            return Ok(Outcome::Refused(format!(
                "There is no exit called \"{}\" here. {listed}",
                exit_name.trim()
            )));
        };
        let (name, to) = (exit.name.clone(), exit.to.clone());
        self.commit(vec![(character.clone(), to)])?;
        Ok(Outcome::Done(format!(
            "You go {name}.\n\n{}",
            render(&self.world, self.here(&character))
        )))
    }

    fn swap(&mut self, world: World) -> Result<Vec<String>, Failure> {
        let (mut changes, mut notes) = reconcile(&world, &self.live);
        let (held, held_notes) =
            session::reconcile_held(&world, &self.live.positions, &self.live.holds);
        changes.extend(held);
        notes.extend(held_notes);
        let away = self.missing_holds(&world);
        let left = self.leaving_the_world(&world);
        self.clock.rescale(world.clock_scale);
        if let Err(f) = self.commit_with(changes, away) {
            self.clock.unscale();
            return Err(f);
        }
        // Every session plays the played character, and reconciliation has
        // just made that character's position valid in the new snapshot.
        let played = world.played_character().id.clone();
        for character in self.sessions.values_mut() {
            character.clone_from(&played);
        }
        self.world = world;
        self.unattach_missing();
        self.tell_left(left);
        Ok(notes)
    }
}

/// What `look` shows of a place.
fn render(world: &World, place: &Place) -> String {
    let mut out = format!("{}\n\n{}\n\n", place.name, place.description);
    if place.exits.is_empty() {
        out.push_str("There are no exits.");
    } else {
        out.push_str("Exits:");
        for exit in &place.exits {
            let what = match &exit.description {
                Some(d) => d.clone(),
                None => format!("to {}", world.places[&exit.to].name),
            };
            out.push_str(&format!("\n- {}: {}", exit.name, what));
        }
    }
    out
}

#[cfg(test)]
mod tests;
