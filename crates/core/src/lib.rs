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
//! For the front doors of RFD 0012, which nothing serves yet, the crate also
//! holds the one table of commands ([`table`], W10) and the events a session
//! is shown, with the one text renderer ([`event`], W13, W14).

pub mod event;
pub mod table;

use std::collections::BTreeMap;
use std::fmt;
use std::thread::JoinHandle;
use std::time::Instant;

use downdelving_content::{Place, World};
use downdelving_store::{Change, LiveState, Store, StoreError};
use tokio::sync::{mpsc, oneshot};

/// Identifies a session for as long as the server runs. Sessions are passing
/// state (P12) and are not stored.
pub type SessionId = u64;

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
    Close {
        session: SessionId,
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

    /// Closes a session. The character stays where it is.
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

/// World time (P15): seconds the server stores, advanced from a monotonic
/// clock while it runs, times the world's clock scale. Time while the server is
/// down is not world time, and the machine's date is never read.
#[derive(Debug)]
struct Clock {
    base: u64,
    since: Instant,
    scale: u32,
}

impl Clock {
    fn new(base: u64, scale: u32) -> Clock {
        Clock {
            base,
            since: Instant::now(),
            scale,
        }
    }

    fn now(&self) -> u64 {
        let elapsed = self.since.elapsed().as_secs();
        self.base
            .saturating_add(elapsed.saturating_mul(u64::from(self.scale)))
    }

    /// Re-bases at the current world time with a new scale, so a change of
    /// scale never moves time already passed.
    fn rescale(&mut self, scale: u32) {
        *self = Clock::new(self.now(), scale);
    }
}

/// Starts the world loop on its own thread, with `world` as the content
/// snapshot and live state read from `store`.
///
/// Before it returns, live state is reconciled with the content (a character
/// with no position, or in a place that no longer exists, is put in the first
/// start place, P28) and the result committed. The thread runs until every
/// [`WorldHandle`] is dropped, then commits the clock once more.
pub fn start(
    world: World,
    mut store: Box<dyn Store>,
) -> Result<(WorldHandle, JoinHandle<()>, Vec<String>), StoreError> {
    let live = store.load()?;
    let clock = Clock::new(live.clock, world.clock_scale);
    let mut wl = WorldLoop {
        world,
        live,
        store,
        clock,
        sessions: BTreeMap::new(),
        next_session: 1,
    };
    let (changes, notes) = reconcile(&wl.world, &wl.live);
    wl.commit(changes).map_err(|f| StoreError(f.0))?;

    let (tx, mut rx) = mpsc::channel(QUEUE_DEPTH);
    let thread = std::thread::Builder::new()
        .name("world-loop".to_string())
        .spawn(move || {
            while let Some(cmd) = rx.blocking_recv() {
                wl.apply(cmd);
            }
            // Every handle is gone: the server is stopping. Keep the world
            // time that has passed since the last command (P15).
            if let Err(f) = wl.commit(Vec::new()) {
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
    /// Session to the identifier of the character it is attached to.
    sessions: BTreeMap<SessionId, String>,
    next_session: SessionId,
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
            Command::Close { session } => {
                self.sessions.remove(&session);
            }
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
        let change = Change {
            clock: self.clock.now(),
            positions,
        };
        self.store
            .commit(&change)
            .map_err(|e| Failure(format!("the world could not be saved: {e}")))?;
        self.live.clock = change.clock;
        self.live.positions.extend(change.positions);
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
        // current snapshot, and sessions attach only to the played character.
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
        let (changes, notes) = reconcile(&world, &self.live);
        let old_scale = self.clock.scale;
        self.clock.rescale(world.clock_scale);
        if let Err(f) = self.commit(changes) {
            self.clock.rescale(old_scale);
            return Err(f);
        }
        // Every session plays the played character, and reconciliation has
        // just made that character's position valid in the new snapshot.
        let played = world.played_character().id.clone();
        for character in self.sessions.values_mut() {
            character.clone_from(&played);
        }
        self.world = world;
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
