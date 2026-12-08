//! Accounts' sessions: opening, attaching, the lease and holds (RFD 0012, W7
//! step 3, W8, W9; RFD 0006, P2, P19, P33; RFD 0007, D19).
//!
//! The milestone's door opens sessions with no account, each attached to the
//! played character ([`WorldHandle::open`](crate::WorldHandle::open)). The
//! front doors of RFD 0012, which nothing serves yet, open a session *for an
//! account* ([`WorldHandle::open_for`](crate::WorldHandle::open_for)), and it
//! opens unattached (W7, step 4). Nothing outside tests calls this yet; the
//! door that will is built on a branch (W1).
//!
//! *One character, one session* (W8). A session is attached to at most one
//! character and a character has at most one session. A session of the
//! account that holds a character takes it over: the earlier session is told
//! and is unattached, and the character is never away between them.
//!
//! *The pool* (0007 D19). Until content has 0007 D16's `standing`, and
//! bindings come on merge (D18), every character reads as pooled, and the
//! only line of 0009 Y4 that can allow `play` is `free`. An account takes a
//! free one, one at a time, and holds it: while a session of the account is
//! attached, and then for [`HOLD`] seconds of world time after it went away,
//! so that a pause does not hand it on. After that it is free again and
//! returns to a start place. Holds are kept in the store, so a restart does
//! not hand a character on.
//!
//! *The lease* (W9; 0006 P33). Every request renews a session's lease. Nothing
//! ticks: a lapse is worked out when it is read. Before the loop takes up a
//! command that shows or touches the characters in a place, it commits the
//! lapse of each character there whose lease has run out, dated at the lease's
//! expiry and not at the commit; `attach` reads every lease and every hold. A
//! lapsed session's next request is not carried out: it is answered with
//! where its character now is, and renews the lease.
//!
//! *Not here yet.* The tag test and the check (W10, W17; 0009 Y2) come with
//! the table's path, so the refusals below for the wrong state are this
//! module's own until then. The session's queue and `wait` (W16) come later:
//! until then a session is told what happened to it, such as a takeover, with
//! the answer to its next request. Opening's notices (W7 step 4), zones (P33's
//! return point) and the leaving and returning lines others see (W9) come with
//! the code that makes them.
//!
//! *The milestone's door.* Its sessions play the played character with no
//! lease and no hold, unchanged. An account's `attach` treats that character
//! as not free while any of them is open. The milestone's door is not served
//! in a run that serves a front door, so the two do not meet in service.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use downdelving_store::Hold;

use crate::event::{Event, Kind, Voice};
use crate::table::Tag;
use crate::{Failure, SessionId, WorldLoop};

/// How long a session's lease runs from its last request (W9): "The lease is
/// 10 minutes, one length for every session". Measured on the monotonic
/// clock, since it is about a resident's requests, not the world.
pub const LEASE: Duration = Duration::from_secs(10 * 60);

/// How long, in seconds of world time (0006 P15), an account holds a pooled
/// character after its session went away: "a day of world time" (0007 D19).
pub const HOLD: u64 = 24 * 60 * 60;

/// How many sessions the world takes before it refuses new ones (0006 P19
/// (c), W7 step 3), the milestone door's included. A guess, untested on the
/// Raspberry Pi of P19 (b): every number in RFD 0012 is a guess, and this
/// one is the plan's, not an RFD's.
pub const CAPACITY: usize = 64;

/// How many sessions one account may have open (RFD 0013, E2): "at most 4
/// open sessions per account; a further opening is refused, and nothing is
/// taken". A pilot's account's own cap comes with pilots.
pub const PER_ACCOUNT: usize = 4;

/// The limits a world loop runs with: the constants above, and shorter ones
/// in tests.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub lease: Duration,
    pub hold: u64,
    pub capacity: usize,
    pub per_account: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            lease: LEASE,
            hold: HOLD,
            capacity: CAPACITY,
            per_account: PER_ACCOUNT,
        }
    }
}

/// What an account's session asks of the loop: W11's commands that exist,
/// by row of the table ([`crate::table`]). `wait` and `quit` are not here:
/// `quit` is [`WorldHandle::close`](crate::WorldHandle::close), and `wait`
/// comes with the session's queue (W16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Look,
    Go { exit: String },
    Attach { character: Option<String> },
    Detach,
}

/// Whether a request was carried out (W15's `outcome`, but for `failed`,
/// which is a [`Failure`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Carried out.
    Done,
    /// Not carried out. Nothing it asked for changed.
    Refused,
}

/// The answer to a request: the events told to the session since its last
/// answer, then the request's own, in the loop's order (W15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: Status,
    pub events: Vec<Event>,
}

/// What opening a session for an account came to (W7, step 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opening {
    /// The session is open, and unattached.
    Opened(SessionId),
    /// Past a limit; nothing changed (0006 P19; 0013 E2; 0012 F5). The event
    /// is the door's to show.
    Refused(Event),
}

/// An account's session: passing state (0006 P12), never stored.
#[derive(Debug)]
pub(crate) struct AccountSession {
    account: String,
    /// The character it is attached to.
    attached: Option<String>,
    /// The tick of the world loop's monotonic clock at which the lease was
    /// last renewed.
    renewed: Duration,
    /// Its character's lapse has been committed (W9) and it has made no
    /// request since.
    lapsed: bool,
    /// What it has been told and not yet shown.
    pending: Vec<Event>,
}

/// Whose leases and holds [`WorldLoop::settle`] reads.
enum Scope {
    /// The characters in these places.
    Places(Vec<String>),
    /// Every character: the pool is read.
    All,
}

/// A line in the server's voice (F3), out of character.
fn notice(text: &str) -> Event {
    Event::new(Kind::Notice, Tag::Out, Voice::Server, text)
}

/// A refusal, in the server's voice, carrying the tag of the command it
/// refuses (F2).
fn refusal(tag: Tag, text: &str) -> Event {
    Event::new(Kind::Refusal, tag, Voice::Server, text)
}

impl WorldLoop {
    /// The session count and the account's own are checked before anything
    /// is made, so a refusal changes nothing (F5).
    pub(crate) fn open_for(&mut self, account: String) -> Opening {
        if self.sessions.len() + self.accounts.len() >= self.limits.capacity {
            return Opening::Refused(refusal(
                Tag::Out,
                "The world is full, and no session can open now. Try again later.",
            ));
        }
        let open = self
            .accounts
            .values()
            .filter(|s| s.account == account)
            .count();
        if open >= self.limits.per_account {
            return Opening::Refused(refusal(
                Tag::Out,
                &format!(
                    "This account has {open} sessions open, the most it may. Close one, or \
                     attach from one already open."
                ),
            ));
        }
        let id = self.next_session;
        self.next_session += 1;
        let session = AccountSession {
            account,
            attached: None,
            renewed: self.clock.tick(),
            lapsed: false,
            pending: Vec::new(),
        };
        self.accounts.insert(id, session);
        Opening::Opened(id)
    }

    /// Closes an account's session. Its character goes away now, or at its
    /// lease's expiry if that has passed (P33); its hold runs on (D19). If
    /// that cannot be committed, the next [`settle`](Self::settle) dates it.
    pub(crate) fn close_account(&mut self, session: SessionId) {
        let Some(s) = self.accounts.remove(&session) else {
            return;
        };
        let Some(character) = &s.attached else {
            return;
        };
        if s.lapsed {
            return;
        }
        let Some(hold) = self.live.holds.get(character) else {
            return;
        };
        let hold = Hold {
            account: hold.account.clone(),
            away_since: Some(self.away_at(&s)),
        };
        if let Err(f) = self.commit_with(Vec::new(), vec![(character.clone(), Some(hold))]) {
            eprintln!("downdelving: a closed session's character could not be marked away: {f}");
        }
    }

    fn expiry(&self, s: &AccountSession) -> Duration {
        s.renewed.saturating_add(self.limits.lease)
    }

    fn expired(&self, s: &AccountSession) -> bool {
        self.clock.tick() >= self.expiry(s)
    }

    /// When `s`'s character went away if it went now: now, or the lease's
    /// expiry if that has passed (W9: "dated at the lease's expiry, not at
    /// the commit"). The expiry is read on the world clock as it stood at
    /// that tick, through any change of scale since.
    fn away_at(&self, s: &AccountSession) -> u64 {
        if self.expired(s) {
            self.clock.at(self.expiry(s))
        } else {
            self.clock.now()
        }
    }

    fn renew(&mut self, session: SessionId) {
        let now = self.clock.tick();
        if let Some(s) = self.accounts.get_mut(&session) {
            s.renewed = now;
        }
    }

    /// Holds to date away as the loop stops: each character an account's
    /// session still plays, at [`away_at`](Self::away_at).
    pub(crate) fn stopping_holds(&self) -> Vec<(String, Option<Hold>)> {
        self.dated_away(|_| true)
    }

    /// Holds to date away because a swap takes their characters out of the
    /// world: each one an account's session plays, at
    /// [`away_at`](Self::away_at), in the swap's own commit.
    pub(crate) fn missing_holds(
        &self,
        world: &downdelving_content::World,
    ) -> Vec<(String, Option<Hold>)> {
        self.dated_away(|c| !world.characters.contains_key(c))
    }

    fn dated_away(&self, which: impl Fn(&str) -> bool) -> Vec<(String, Option<Hold>)> {
        let mut out = Vec::new();
        for s in self.accounts.values() {
            let Some(character) = &s.attached else {
                continue;
            };
            if s.lapsed || !which(character) {
                continue;
            }
            if let Some(h) = self.live.holds.get(character)
                && h.away_since.is_none()
            {
                let hold = Hold {
                    account: h.account.clone(),
                    away_since: Some(self.away_at(s)),
                };
                out.push((character.clone(), Some(hold)));
            }
        }
        out
    }

    fn in_scope(&self, scope: &Scope, character: &str) -> bool {
        match scope {
            Scope::All => true,
            Scope::Places(places) => self
                .live
                .positions
                .get(character)
                .is_some_and(|p| places.contains(p)),
        }
    }

    /// Commits, by itself, what has come due for the characters in `scope`
    /// (W9, D19), then applies it: each lapse, dated at its lease's expiry;
    /// the time away of a held character no session plays, if that was not
    /// committed when its session closed; and the end of each hold a day
    /// after its character went away, which frees the character and returns
    /// it to the first start place. Nothing is committed if nothing is due.
    fn settle(&mut self, scope: Scope) -> Result<(), Failure> {
        let now = self.clock.now();
        let mut holds = self.live.holds.clone();
        let mut changed: BTreeSet<String> = BTreeSet::new();
        let mut lapsed = Vec::new();

        for (&id, s) in &self.accounts {
            let Some(character) = &s.attached else {
                continue;
            };
            if s.lapsed || !self.expired(s) || !self.in_scope(&scope, character) {
                continue;
            }
            if let Some(h) = holds.get_mut(character)
                && h.away_since.is_none()
            {
                h.away_since = Some(self.away_at(s));
                changed.insert(character.clone());
            }
            lapsed.push(id);
        }

        for (character, h) in holds.iter_mut() {
            if h.away_since.is_some() || !self.in_scope(&scope, character) {
                continue;
            }
            let played = self
                .accounts
                .values()
                .any(|s| s.attached.as_ref() == Some(character));
            if !played {
                h.away_since = Some(now);
                changed.insert(character.clone());
            }
        }

        let start = self.world.first_start().id.clone();
        let mut positions = Vec::new();
        let ended: Vec<String> = holds
            .iter()
            .filter(|(character, h)| {
                self.in_scope(&scope, character)
                    && h.away_since
                        .is_some_and(|t| t.saturating_add(self.limits.hold) <= now)
            })
            .map(|(character, _)| character.clone())
            .collect();
        for character in &ended {
            holds.remove(character);
            changed.insert(character.clone());
            // A character the world no longer has is not moved: its hold
            // just ends.
            if self.world.characters.contains_key(character) {
                positions.push((character.clone(), start.clone()));
            }
        }

        if changed.is_empty() && lapsed.is_empty() {
            return Ok(());
        }
        let hold_changes = changed
            .into_iter()
            .map(|c| {
                let h = holds.get(&c).cloned();
                (c, h)
            })
            .collect();
        self.commit_with(positions, hold_changes)?;

        for id in lapsed {
            if let Some(s) = self.accounts.get_mut(&id) {
                s.lapsed = true;
            }
        }
        for character in &ended {
            let name = self.name_of(character);
            for s in self.accounts.values_mut() {
                if s.attached.as_ref() == Some(character) {
                    s.attached = None;
                    s.lapsed = false;
                    s.pending
                        .push(notice("This account's hold on").quoted(&name).text(
                            "ended a day of world time after it went away, and it is \
                                 free again. This session is not attached. Give attach to \
                                 play a character.",
                        ));
                }
            }
        }
        Ok(())
    }

    /// The answer to `session`: what it was told before, then `events`.
    fn answer(&mut self, session: SessionId, status: Status, events: Vec<Event>) -> Answer {
        let mut all = self
            .accounts
            .get_mut(&session)
            .map(|s| std::mem::take(&mut s.pending))
            .unwrap_or_default();
        all.extend(events);
        Answer {
            status,
            events: all,
        }
    }

    fn place_of(&self, character: &str) -> String {
        self.live.positions[character].clone()
    }

    fn name_of(&self, character: &str) -> String {
        self.world
            .characters
            .get(character)
            .map_or_else(|| character.to_string(), |c| c.name.clone())
    }

    fn place_event(&self, character: &str) -> Event {
        Event::new(
            Kind::Place,
            Tag::In,
            Voice::World,
            crate::render(&self.world, self.here(character)),
        )
    }

    /// Takes up an account's request (W10's path, without the tag test and
    /// the check, which come later). Every request renews the lease (W9).
    pub(crate) fn request(
        &mut self,
        session: SessionId,
        request: Request,
    ) -> Result<Answer, Failure> {
        let Some(s) = self.accounts.get(&session) else {
            return Err(Failure(format!(
                "session {session} is not an account's open session"
            )));
        };
        if let Some(character) = s.attached.clone()
            && (s.lapsed || self.expired(s))
        {
            return self.come_back(session, &character);
        }
        self.renew(session);
        match request {
            Request::Look => self.look_as(session),
            Request::Go { exit } => self.go_as(session, &exit),
            Request::Attach { character } => self.attach(session, character.as_deref()),
            Request::Detach => self.detach(session),
        }
    }

    /// W9's *returning*: a lapsed session's request is not carried out. It is
    /// answered with where the character now is, and renews the lease.
    fn come_back(&mut self, session: SessionId, character: &str) -> Result<Answer, Failure> {
        let here = self.place_of(character);
        self.settle(Scope::Places(vec![here]))?;
        let attached = self.accounts[&session].attached.clone();
        let Some(character) = attached else {
            // Its hold ended while it was away; settle has said so.
            self.renew(session);
            let line = notice("Nothing was carried out.");
            return Ok(self.answer(session, Status::Refused, vec![line]));
        };
        let Some(hold) = self.live.holds.get(&character) else {
            return Err(Failure(format!(
                "session {session} plays a character no account holds"
            )));
        };
        let hold = Hold {
            account: hold.account.clone(),
            away_since: None,
        };
        self.commit_with(Vec::new(), vec![(character.clone(), Some(hold))])?;
        if let Some(s) = self.accounts.get_mut(&session) {
            s.lapsed = false;
        }
        self.renew(session);
        let events = vec![
            notice("This session's lease had lapsed, and")
                .quoted(self.name_of(&character))
                .text(
                    "was away. Nothing was carried out. It is back, and this is where it \
                     is now.",
                ),
            self.place_event(&character),
        ];
        Ok(self.answer(session, Status::Refused, events))
    }

    fn look_as(&mut self, session: SessionId) -> Result<Answer, Failure> {
        let Some(character) = self.accounts[&session].attached.clone() else {
            let line = refusal(
                Tag::In,
                "This session is not attached, so it has nothing to look at. Give attach \
                 to play a character.",
            );
            return Ok(self.answer(session, Status::Refused, vec![line]));
        };
        let here = self.place_of(&character);
        self.settle(Scope::Places(vec![here]))?;
        self.commit(Vec::new())?;
        let events = vec![self.place_event(&character)];
        Ok(self.answer(session, Status::Done, events))
    }

    fn go_as(&mut self, session: SessionId, exit_name: &str) -> Result<Answer, Failure> {
        let Some(character) = self.accounts[&session].attached.clone() else {
            let line = refusal(
                Tag::In,
                "This session is not attached, so it has nowhere to go. Give attach to play \
                 a character.",
            );
            return Ok(self.answer(session, Status::Refused, vec![line]));
        };
        let here = self.here(&character);
        let Some(exit) = here.exit(exit_name) else {
            let names: Vec<&str> = here.exits.iter().map(|e| e.name.as_str()).collect();
            let mut line = refusal(Tag::In, "There is no exit here called")
                .quoted(exit_name.trim())
                .text(if names.is_empty() {
                    "There are no exits here."
                } else {
                    "Give go with one of these exits:"
                });
            if !names.is_empty() {
                line = line.quoted(names.join(", "));
            }
            return Ok(self.answer(session, Status::Refused, vec![line]));
        };
        let (name, from, to) = (exit.name.clone(), here.id.clone(), exit.to.clone());
        self.settle(Scope::Places(vec![from, to.clone()]))?;
        self.commit(vec![(character.clone(), to)])?;
        let events = vec![
            Event::new(Kind::Went, Tag::In, Voice::World, format!("You go {name}.")),
            self.place_event(&character),
        ];
        Ok(self.answer(session, Status::Done, events))
    }

    /// The character `account` holds, if any, whether or not the world still
    /// has it.
    fn held_by(&self, account: &str) -> Option<String> {
        self.live
            .holds
            .iter()
            .find(|(_, h)| h.account == account)
            .map(|(c, _)| c.clone())
    }

    /// The characters `account` may attach to now (W8): its own personal
    /// characters, of which there are none until bindings exist (D18), and
    /// the pooled characters then free to it. An account holds one at a time
    /// (D19), so one that holds a character may attach only to that one,
    /// and to none while the world no longer has it, until its hold ends.
    fn attachable(&self, account: &str) -> Vec<String> {
        if let Some(held) = self.held_by(account) {
            return if self.world.characters.contains_key(&held) {
                vec![held]
            } else {
                Vec::new()
            };
        }
        let played = &self.world.played_character().id;
        self.world
            .characters
            .keys()
            .filter(|c| !self.live.holds.contains_key(*c))
            .filter(|c| self.sessions.is_empty() || *c != played)
            .cloned()
            .collect()
    }

    /// A refused `attach`, which always names what the account may attach to
    /// (W8), the same on every door (F1).
    fn refuse_attach(&mut self, session: SessionId, line: Event) -> Answer {
        let account = self.accounts[&session].account.clone();
        let names = self.attachable(&account);
        let mut line = if names.is_empty() {
            line.text("No character is free now. Try again later.")
        } else {
            line.text("Give attach with one of these characters:")
        };
        for c in names {
            line = line.quoted(format!("{c} ({})", self.name_of(&c)));
        }
        self.answer(session, Status::Refused, vec![line])
    }

    fn attach(&mut self, session: SessionId, character: Option<&str>) -> Result<Answer, Failure> {
        if let Some(held) = self.accounts[&session].attached.clone() {
            let line = refusal(Tag::Out, "This session is already attached to")
                .quoted(self.name_of(&held))
                .text("Give detach first, then attach.");
            return Ok(self.answer(session, Status::Refused, vec![line]));
        }
        // Attaching reads the pool: every lease and every hold (W9, D19).
        self.settle(Scope::All)?;
        let Some(character) = character.map(str::trim) else {
            let line = refusal(Tag::Out, "Name a character to attach to.");
            return Ok(self.refuse_attach(session, line));
        };
        if !self.world.characters.contains_key(character) {
            let line = refusal(Tag::Out, "There is no character").quoted(character);
            return Ok(self.refuse_attach(session, line));
        }
        let account = self.accounts[&session].account.clone();
        if !self.attachable(&account).iter().any(|c| c == character) {
            let line = match self.held_by(&account) {
                Some(held) if self.world.characters.contains_key(&held) => {
                    refusal(Tag::Out, "This account holds")
                        .quoted(self.name_of(&held))
                        .text("and may hold one character at a time.")
                }
                Some(held) => refusal(Tag::Out, "This account holds").quoted(held).text(
                    "which is no longer in the world, and may hold one character at a \
                         time. Its hold ends a day of world time after it went away.",
                ),
                None => {
                    refusal(Tag::Out, "This character is not free:").quoted(self.name_of(character))
                }
            };
            return Ok(self.refuse_attach(session, line));
        }

        let hold = Hold {
            account,
            away_since: None,
        };
        let placed = self
            .live
            .positions
            .get(character)
            .is_some_and(|p| self.world.places.contains_key(p));
        let positions = if placed {
            Vec::new()
        } else {
            vec![(character.to_string(), self.world.first_start().id.clone())]
        };
        self.commit_with(positions, vec![(character.to_string(), Some(hold))])?;

        // Takeover (W8): any other session attached to it is of this account,
        // since the hold is this account's.
        let name = self.name_of(character);
        for (&id, s) in self.accounts.iter_mut() {
            if id != session && s.attached.as_deref() == Some(character) {
                s.attached = None;
                s.lapsed = false;
                s.pending.push(
                    notice("Another session of this account has taken over")
                        .quoted(&name)
                        .text("This session is not attached. Give attach to play a character."),
                );
            }
        }
        if let Some(s) = self.accounts.get_mut(&session) {
            s.attached = Some(character.to_string());
            s.lapsed = false;
        }
        let events = vec![
            notice("This session is attached to")
                .quoted(&name)
                .text("In character, give look or go. Out of character, give detach."),
            self.place_event(character),
        ];
        Ok(self.answer(session, Status::Done, events))
    }

    fn detach(&mut self, session: SessionId) -> Result<Answer, Failure> {
        let Some(character) = self.accounts[&session].attached.clone() else {
            let line = refusal(
                Tag::Out,
                "This session is not attached. Give attach to play a character.",
            );
            return Ok(self.answer(session, Status::Refused, vec![line]));
        };
        let Some(hold) = self.live.holds.get(&character) else {
            return Err(Failure(format!(
                "session {session} plays a character no account holds"
            )));
        };
        let hold = Hold {
            account: hold.account.clone(),
            away_since: Some(self.clock.now()),
        };
        self.commit_with(Vec::new(), vec![(character.clone(), Some(hold))])?;
        if let Some(s) = self.accounts.get_mut(&session) {
            s.attached = None;
        }
        let line = notice("This session is no longer attached to")
            .quoted(self.name_of(&character))
            .text(
                "It is away. This account holds it for a day of world time, and may take no \
                 other character until that hold ends. Give attach with it to play again.",
            );
        Ok(self.answer(session, Status::Done, vec![line]))
    }

    /// After a swap: an account's session whose character is no longer in
    /// the world is unattached and told. Its hold is kept, dated away in the
    /// swap's commit ([`missing_holds`](Self::missing_holds)), and ends a day
    /// later as any other; until then the account may take no other.
    pub(crate) fn unattach_missing(&mut self) {
        for s in self.accounts.values_mut() {
            let Some(character) = &s.attached else {
                continue;
            };
            if self.world.characters.contains_key(character) {
                continue;
            }
            let line = notice("The character this session played is no longer in the world:")
                .quoted(character.clone())
                .text("This session is not attached. Give attach to play a character.");
            s.attached = None;
            s.lapsed = false;
            s.pending.push(line);
        }
    }
}

/// Positions that must change for the characters accounts hold to fit
/// `world`, with a note for each, as [`crate::reconcile`] does for the played
/// character (P28): one with no position, or in a place that no longer
/// exists, is put in the first start place. A hold on a character the world
/// no longer has is left as it is.
pub(crate) fn reconcile_held(
    world: &downdelving_content::World,
    positions: &BTreeMap<String, String>,
    holds: &BTreeMap<String, Hold>,
) -> (Vec<(String, String)>, Vec<String>) {
    let played = &world.played_character().id;
    let start = &world.first_start().id;
    let mut changes = Vec::new();
    let mut notes = Vec::new();
    for character in holds.keys() {
        if character == played || !world.characters.contains_key(character) {
            continue;
        }
        match positions.get(character) {
            Some(place) if world.place(place).is_some() => {}
            Some(place) => {
                changes.push((character.clone(), start.clone()));
                notes.push(format!(
                    "{character} was in {place}, which is no longer a place; moved to {start}"
                ));
            }
            None => {
                changes.push((character.clone(), start.clone()));
                notes.push(format!("{character} placed in {start}"));
            }
        }
    }
    (changes, notes)
}
