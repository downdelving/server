//! Accounts' sessions: opening, attaching, the lease and holds (RFD 0012, W7
//! step 3, W8, W9; RFD 0006, P2, P19, P33; RFD 0007, D19).
//!
//! The milestone's door opens sessions with no account, each attached to the
//! played character ([`WorldHandle::open`](crate::WorldHandle::open)). The
//! front doors of RFD 0012 open a session *for an account*
//! ([`WorldHandle::open_for`](crate::WorldHandle::open_for)), and it opens
//! unattached (W7, step 4). The one door that does is MCP's, on `main` since
//! RFD 0022 admitted it, and served in a scratch test instance or, on the
//! owner's machines, in the owner's world (RFD 0040 C2).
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
//! *The path* (W10). Every request is a row of the table. A command is tested
//! for its tag against the session's state (W17), then checked against the
//! policy (0009 Y2), and only then is its built-in part, lapse and return
//! included, carried out ([`crate::check`]). A refusal at either step commits
//! nothing, renews nothing and is answered at once (F5). The check reads the
//! holds as they stand now, a hold whose day has run out counting as ended,
//! so it agrees with what the built-in part would find without committing
//! anything first.
//!
//! *A lapsed session meets the path first.* W9 says a lapsed session's next
//! request is answered with where its character now is. Under W10's order
//! that holds only for a command the session's state allows and the check
//! passes: a lapsed session is still attached, so an out-of-character
//! command but `detach` is refused for the state, and changes nothing,
//! before any return (W17); and a command the check refuses lets the lease
//! stay lapsed (W16: a suspension that sets `play` aside "ends the
//! listening, and the lease then lapses"). The one exception is a session
//! whose character's hold has ended while it was away (D19): it is no longer
//! really attached, so its next request, whatever it is, settles and tells
//! it so at once, as W9's return would, rather than being refused for a
//! state it is not in.
//!
//! *What a session is told* (W9, W13, W16). Each session has a queue
//! ([`crate::queue`]), which the loop fills only as it commits: with what is
//! addressed to it, such as a takeover, and with what anyone present in its
//! character's place perceives, which is a character's arrival and its
//! leaving. The answer to a request begins with what was queued (W15), and
//! `wait` takes up to 20 queued events, sleeping in the door until one comes
//! ([`WorldHandle::wait`](crate::WorldHandle::wait)).
//!
//! *Arrival and leaving* (W9: "One line that the character is no longer
//! there, the same however it left, and one when it returns"). A character
//! goes away from its place by detach, by its session's close, by its
//! lease's lapse (shown when the lapse is committed, which may be long
//! after) and by leaving the world in a swap; all give the same line, so
//! none says why. Going through an exit is not going away: its line names
//! the exit, as the mover's own does, so those left can follow. It arrives by an exit, by an attach that is not a takeover and
//! by its session's return; all give the same line. A takeover gives neither,
//! since the character is never away. Only sessions whose characters are
//! present in that place are told, never the character's own: a character
//! away, or whose lease has run out, perceives nothing. An away character is
//! named in no later event, so its hold's end, which moves it to a start
//! place, tells nobody.
//!
//! *Who is listed* (W9: "An away character is not listed by `look`"). The
//! place a session is shown, by `look` and wherever a command shows where
//! its character now is, ends with one line naming the other characters
//! present there, by name, and none if nobody is. Present is what decides
//! who is told an arrival: attached to a session that has not lapsed and
//! whose lease has not run out. The milestone's `look` lists nobody.
//!
//! *Opening* (W7 step 4; plan conflict 7). A session opens unattached, and
//! what it is told as it opens is queued for it, in the server's voice, so
//! it comes with its first request, a `wait` of 0 included: first that its
//! pass carries an older terms version than the one in force (RFD 0008
//! I10), if it does; then that a pass of its account was found in the clear
//! and revoked (RFD 0008 G4; W12; RFD 0019 M14), if one was since a session
//! of the account last had that notice; then its state (W17) and the table's
//! command names (W10), the same for every session. The found-pass notice is
//! read from the store at every opening and cleared only once a session has
//! had it (its loan acknowledged, [`crate::queue`]), so a connection lost
//! before its first request loses nothing of it. W7 step 4's other notices,
//! a pending administrative release (RFD 0008 I22) and a suspension (RFD
//! 0009 Y14), join here with their records, which do not exist yet.
//!
//! *Channels* (RFD 0032 CH1 to CH4). `chat` speaks on one of the table's
//! channels, under the account's label, which the door read from the
//! configuration and gave at opening ([`AtOpening::label`]); an account with
//! none is refused. Its line is heard at once by every other open session
//! whose lease has not run out and that is attached to no character, on any
//! door, and is the speaker's own result; nothing is kept or replayed. Under
//! W17's strict default (O-a), an attached session can neither speak nor
//! hear. Under O-a's opt-in ([`CHAT_WHILE_PLAYING`]), an attached session
//! may `chat`, and its own `chat` on a channel is its asking to hear that
//! channel: it hears it, and no other, until it detaches, is taken over, its
//! lease lapses or it is otherwise unattached. Attaching again starts with no
//! channel heard. A channel line is queued by `queue::Scope::Channel`, and
//! dropped first (CH3). At most [`CHAT_PER_MINUTE`] per account (CH4).
//!
//! *Boards* (RFD 0036 BD1 to BD8). `board`, `read`, `post`, `comment`,
//! `vote` and `withdraw` are out of character, under `talk` on the account
//! itself. An attached session may give all six, which tell nobody in the
//! character's place anything and renew its lease as any request carried
//! out does, so a resident need not detach to post.
//! Their built-in parts are [`crate::boards`]'s; their record is the
//! store's ([`downdelving_store::boards`]), the one speech the server keeps.
//!
//! *Not here yet.* Zones (P33's return point) come with the code that makes
//! them. The milestone's sessions have
//! no queue, and its played character's moves are told to nobody: the two
//! doors are not served in one run.
//!
//! *The milestone's door.* Its sessions play the played character with no
//! lease and no hold, unchanged. An account's `attach` treats that character
//! as not free while any of them is open. The milestone's door is not served
//! in a run that serves a front door, so the two do not meet in service.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use downdelving_store::Hold;

use crate::check::{self, State, Verdict, Why};
use crate::event::{Event, Kind, Name, Part, Voice};
use crate::policy::Condition;
use crate::queue::{self, BATCH, Queue};
use crate::table::{self, Act, Row, Tag};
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

/// How many `say`s one account may make in any [`SAY_WINDOW`] (RFD 0027 S4,
/// O1 unanswered: 10), on top of a door's limits on requests (W22).
pub const SAY_PER_MINUTE: usize = 10;

/// The window [`SAY_PER_MINUTE`] is counted over: any minute, on the
/// monotonic clock, as the lease is.
pub const SAY_WINDOW: Duration = Duration::from_secs(60);

/// How many `chat`s one account may make in any [`SAY_WINDOW`], across its
/// sessions (RFD 0032 CH4, O-b unanswered: 5), beside S4's `say`s and #98's
/// moves. Counted in memory only, as S4's count is, so a restart resets it.
pub const CHAT_PER_MINUTE: usize = 5;

/// What a `chat` past [`CHAT_PER_MINUTE`] is told (CH4; F5: nothing is
/// said).
pub const CHATTED_TOO_MUCH: &str = "This account may chat at most 5 times in any minute, \
     and nothing was said. Chat again in a moment.";

/// What a `chat` of an account with no label is told (RFD 0032 CH1: "An
/// account with no label is refused until a later RFD gives it a name").
pub const NO_LABEL: &str = "This account has no name to chat under, so it may not chat, \
     and nothing was said. Its other commands are as before.";

/// RFD 0032 O-a: whether a session playing a character may also `chat`, and
/// hear the channels it has spoken on (opt-in), or neither (strict). W17
/// says that unanswered, strict stands, so this is `false`. His answer of
/// "opt-in" is carried out by one `server` pull request that quotes his
/// word and sets this to `true`; nothing else changes. Tests turn it on
/// through `Limits::chat_while_playing` alone, which no configuration
/// reaches.
pub const CHAT_WHILE_PLAYING: bool = false;

/// What a `say` past [`SAY_PER_MINUTE`] is told (S4; F5: nothing is said).
pub const SAID_TOO_MUCH: &str = "This account may say at most 10 things in any minute, \
     and nothing was said. Say it again in a moment.";

/// How many times one account may move its characters in any
/// [`SAY_WINDOW`] (`server` #98; #94 W-2): each `go`, and each `attach`
/// that brings a character into a place, counted together. A takeover of
/// one's own character present (W8) tells nobody anything, so it is never
/// counted or refused; `detach` and closing a session (`quit`) are never
/// counted or refused either. In any minute one account adds to a
/// listener's queue at most about 20 moves, about 24 uncounted leavings
/// and S4's 10 lines: about 54 events. So its queue of 200 (W16) takes at
/// least about 3.7 minutes to fill (RFD 0031, rfd #99), not at will,
/// however many sessions the account rotates through. W22's limits count
/// per session, and do not.
pub const MOVES_PER_MINUTE: usize = 20;

/// What a `go` or `attach` past [`MOVES_PER_MINUTE`] is told (F5: nothing
/// is done). A refused `attach` goes on to name what may be attached (W8).
pub const MOVED_TOO_MUCH: &str = "This account may move its characters at most 20 times \
     in any minute, and nothing was done. Try again in a moment.";

/// The limits a world loop runs with: the constants above, and shorter ones
/// in tests.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub lease: Duration,
    pub hold: u64,
    pub capacity: usize,
    pub per_account: usize,
    /// `say`s per account in any [`SAY_WINDOW`] (RFD 0027 S4).
    pub say_per_minute: usize,
    /// `go`s and `attach`es per account in any [`SAY_WINDOW`] (#98).
    pub moves_per_minute: usize,
    /// `chat`s per account in any [`SAY_WINDOW`] (RFD 0032 CH4).
    pub chat_per_minute: usize,
    /// RFD 0032 O-a's opt-in: [`CHAT_WHILE_PLAYING`], or on in a test.
    pub chat_while_playing: bool,
    /// The boards' switch (RFD 0036 BD8): off unless the configuration
    /// read at start turns it on.
    pub boards: bool,
    /// The boards' limits and notice (BD4, BD7): [`crate::boards`]'s
    /// constants, and smaller ones, or another notice, in tests.
    pub board: crate::boards::BoardLimits,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            lease: LEASE,
            hold: HOLD,
            capacity: CAPACITY,
            per_account: PER_ACCOUNT,
            say_per_minute: SAY_PER_MINUTE,
            moves_per_minute: MOVES_PER_MINUTE,
            chat_per_minute: CHAT_PER_MINUTE,
            chat_while_playing: CHAT_WHILE_PLAYING,
            boards: false,
            board: crate::boards::BoardLimits::default(),
        }
    }
}

/// What an account's session asks of the loop: W11's commands that exist,
/// and `wait`, by row of the table ([`crate::table`]). `quit` is not here: it
/// is [`WorldHandle::close`](crate::WorldHandle::close).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Look,
    Go {
        exit: String,
    },
    Attach {
        character: Option<String>,
    },
    Detach,
    /// Say `text` aloud (RFD 0027 S1 to S4): text as [`table::SAY_TEXT`]
    /// folds it, which a door has already held to S2. The loop keeps it only
    /// in the events it queues (SP2). `to`, as [`table::SAY_TO`] folds it,
    /// names whom it is said to: a character or being present.
    Say {
        text: String,
        to: Option<String>,
    },
    /// Speak `text` on `channel` (RFD 0032 CH1 to CH4): the channel one of
    /// [`table::CHANNELS`], the text as [`table::CHAT_TEXT`] folds it, both
    /// of which a door has already held to the table. The loop keeps the
    /// text only in the events it queues (W18).
    Chat {
        channel: String,
        text: String,
    },
    /// List up to 20 posts on `board` (RFD 0036 BD1, BD3): `order` `new`
    /// or `top`, and `before` a number, all held to the table by a door.
    Board {
        board: String,
        order: Option<String>,
        before: Option<u64>,
    },
    /// Show item `item` (BD1).
    Read {
        item: u64,
    },
    /// Add a post (BD1, BD2): text as the table folds it, which a door has
    /// already held to BD2. The loop keeps it only as BD5 says.
    Post {
        board: String,
        title: String,
        text: String,
        report: Option<String>,
    },
    /// Add a comment to post `post` (BD1, BD2).
    Comment {
        post: u64,
        text: String,
    },
    /// One up-vote for post `post` (BD3).
    Vote {
        post: u64,
    },
    /// Withdraw item `item`, the account's own (RFD 0035 BF5).
    Withdraw {
        item: u64,
    },
    /// Show the feature named `feature` of the character's place (RFD 0044
    /// FE4).
    Examine {
        feature: String,
    },
    /// Leave the character's mark on the feature named `feature` of its
    /// place, once.
    Mark {
        feature: String,
    },
    /// Show what the character's marks have left it to carry.
    Keepsakes,
    /// Take up to 20 queued events without sleeping (W16), after one
    /// renewal of the lease. `timeout` is the wait's, in whole seconds, held
    /// to the table's limits; only [`WorldHandle::wait`](crate::WorldHandle::wait)
    /// sleeps for it, in the door, never in the loop.
    Wait {
        timeout: u32,
    },
}

impl Request {
    /// The row of the table this request is (W10).
    pub fn row(&self) -> &'static Row {
        let name = match self {
            Request::Look => "look",
            Request::Go { .. } => "go",
            Request::Attach { .. } => "attach",
            Request::Detach => "detach",
            Request::Say { .. } => "say",
            Request::Chat { .. } => "chat",
            Request::Board { .. } => "board",
            Request::Read { .. } => "read",
            Request::Post { .. } => "post",
            Request::Comment { .. } => "comment",
            Request::Vote { .. } => "vote",
            Request::Withdraw { .. } => "withdraw",
            Request::Examine { .. } => "examine",
            Request::Mark { .. } => "mark",
            Request::Keepsakes => "keepsakes",
            Request::Wait { .. } => "wait",
        };
        table::find(name).expect("every request is a row of the table")
    }
}

/// What a command acts on, as the check sees it (0009 Y2).
enum Subject {
    /// A character: the one named, or the one the session plays.
    Character(String),
    /// No character in view: a bare `attach`, or `detach` while unattached.
    /// The check then asks only whether some line allows the act; the
    /// built-in part lists, or refuses, from there.
    Any,
    /// The account itself: `chat`'s target (RFD 0032; 0009 Y4 as CH1
    /// replaces it), and the board tools' (RFD 0036 BD1), which is always
    /// its own.
    Account,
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

/// What a door read for W7 step 4 that the loop cannot, given at opening.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AtOpening {
    /// The terms version the proving pass carries, and the version in
    /// force (RFD 0008 I9, I10; RFD 0019 M13), if the door read both.
    pub terms: Option<Terms>,
    /// The account's label as the server's configuration declares it (RFD
    /// 0025 Z17: `a`, `b`), the name `chat` speaks under (RFD 0032 CH1)
    /// and board items are shown under (RFD 0036 BD1). `None` for an
    /// account with none, which `chat` and the boards refuse.
    pub label: Option<String>,
}

/// A pass's terms version against the version in force (RFD 0008 I10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terms {
    pub pass: String,
    pub in_force: String,
}

impl Terms {
    /// Whether the pass's version is older than the one in force (I10:
    /// "issued under an older version"). Versions are compared as whole
    /// numbers where both are, as every version so far is (`Terms: 1`); no
    /// RFD fixes their form (RFD 0019 M13 sets it in the configuration), so
    /// two that are not both numbers are compared only for being different,
    /// failing towards telling.
    pub fn is_older(&self) -> bool {
        match (self.pass.parse::<u64>(), self.in_force.parse::<u64>()) {
            (Ok(pass), Ok(in_force)) => pass < in_force,
            _ => self.pass != self.in_force,
        }
    }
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
    /// What it has been told and not yet shown (W16).
    queue: Queue,
    /// The found-pass notice queued at its opening, until a loan that
    /// carried it is acknowledged (see the module's documentation).
    found: Option<FoundShown>,
    /// The name `chat` speaks under (RFD 0032 CH1), from the label the door
    /// gave at opening, if it had one.
    pub(crate) label: Option<Name>,
    /// The channels it has asked to hear while attached, by its own `chat`
    /// on each, under O-a's opt-in (RFD 0032 CH1). Empty whenever it is
    /// unattached or lapsed: emptied as it detaches, is taken over, lapses
    /// or is otherwise unattached, so attaching again starts with none.
    channels: BTreeSet<&'static str>,
    /// The version of the board notice this session has been shown, if
    /// any (RFD 0036 BD4: "Which sessions have seen it is kept in
    /// memory").
    pub(crate) board_notice: Option<u32>,
}

/// A found-pass notice queued for a session: the generation it showed
/// ([`downdelving_store::LiveState::found`]), and the loan it was last taken
/// on, if any.
#[derive(Debug, Clone, Copy)]
struct FoundShown {
    generation: u64,
    loan: Option<u64>,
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

/// The notice that a pass of the account was found in the clear and
/// revoked (RFD 0008 G4; RFD 0012 W12; RFD 0019 M14). It says nothing of
/// which pass or when, and holds nothing that was sent. Its last sentence
/// is true of every account alike: a project pass comes from whoever runs
/// the instance or world, not a sign-in (server #55; RFD 0022 S7.1).
pub const FOUND: &str = "A pass of this account was found in the clear, in a message sent to this \
     server's door after its first line, and was revoked at once (RFD 0008 G4). Any session opened \
     with it has ended. Keep a pass only in the file the client reads, which sends it as a \
     connection's first line; a new pass comes only from whoever issued the one found.";

/// What a session is told as it opens (W7 step 4; see the module's
/// documentation), in order: an older terms version, a found pass, its
/// state (W17), and the table's command names (W10).
fn opening(at_opening: &AtOpening, found: bool) -> Vec<Event> {
    let mut events = Vec::new();
    if let Some(t) = &at_opening.terms
        && t.is_older()
    {
        events.push(notice(&format!(
            "This session's pass carries terms version {}, and version {} is now in force \
             (RFD 0008 I10). This session may play as before. To accept version {}, sign in \
             again at the porter. This server holds no list of the changes yet.",
            t.pass, t.in_force, t.in_force
        )));
    }
    if found {
        events.push(notice(FOUND));
    }
    events.push(notice(&format!(
        "This session is {}, so it may give out-of-character commands only. Give attach to \
         play a character.",
        State::Unattached.name()
    )));
    // `quit` is no command a session gives (W10): on the front door closing
    // the connection is quit (W15), so the opening says so instead.
    let names = table::tool_names();
    let (last, rest) = names.split_last().expect("the table has commands");
    events.push(notice(&format!(
        "The commands are {} and {last}; closing the connection is quit.",
        rest.join(", ")
    )));
    events
}

/// Whether `account` has room for one more in `ticks` at `now`: fewer than
/// `most` in the last [`SAY_WINDOW`]. Ticks older than that are forgotten,
/// and an account with none left is dropped.
fn room(
    ticks: &mut BTreeMap<String, std::collections::VecDeque<Duration>>,
    account: &str,
    now: Duration,
    most: usize,
) -> bool {
    let Some(mine) = ticks.get_mut(account) else {
        return most > 0;
    };
    while mine
        .front()
        .is_some_and(|&t| now.saturating_sub(t) >= SAY_WINDOW)
    {
        mine.pop_front();
    }
    if mine.is_empty() {
        ticks.remove(account);
        return most > 0;
    }
    mine.len() < most
}

/// A refusal, in the server's voice, carrying the tag of the command it
/// refuses (F2).
fn refusal(tag: Tag, text: &str) -> Event {
    Event::new(Kind::Refusal, tag, Voice::Server, text)
}

/// What a place shows of `being` (RFD 0045 B2): the fixed words saying it
/// is not a player, then its description, if it has one. A being with an
/// empty description is still shown, by the fixed words alone.
fn being_event(being: &downdelving_content::Being) -> Event {
    let event = Event::new(
        Kind::Being,
        Tag::In,
        Voice::World,
        format!(
            "{} is here, a being of the world: its words are lines written for \
             it, not a player's. Say its name, or give say with `to` and its name, to \
             speak to it.",
            being.name
        ),
    );
    if being.description.is_empty() {
        event
    } else {
        event.text(being.description.clone())
    }
}

/// What a being answered a `say` (RFD 0045 B3, B4), to the speaker alone:
/// its answer, then, if that was its idle or a line `repeated`, what it
/// offers to be asked instead.
fn answered(
    b: &downdelving_content::Being,
    answer: downdelving_content::Answer<'_>,
    turn: usize,
    repeated: bool,
) -> Vec<Event> {
    let mut events = vec![answer_event(b, answer)];
    match answer {
        downdelving_content::Answer::Idle(_) => events.extend(offer(b, turn)),
        downdelving_content::Answer::Line(line) if repeated => {
            events.push(repeat(b, line, turn));
        }
        _ => {}
    }
    events
}

/// Whether `answer` is the topic's line `b` last gave `character`, as
/// `last_lines` holds it. It is then held as the last, or, if it is no
/// topic's line, nothing is.
fn repeated(
    last_lines: &mut BTreeMap<(String, String), String>,
    character: &str,
    b: &downdelving_content::Being,
    answer: downdelving_content::Answer<'_>,
) -> bool {
    let key = (character.to_string(), b.id.clone());
    match answer {
        downdelving_content::Answer::Line(line) => {
            last_lines.insert(key, line.to_string()).as_deref() == Some(line)
        }
        _ => {
            last_lines.remove(&key);
            false
        }
    }
}

/// Which turn of `b`'s offers `answer` to `character` is: how many idles
/// and repeated lines `b` gave it before, counted in `offers`, and counted
/// once more if this is one too. Any other line is no turn.
fn turn(
    offers: &mut BTreeMap<(String, String), usize>,
    character: &str,
    b: &downdelving_content::Being,
    answer: downdelving_content::Answer<'_>,
    repeated: bool,
) -> usize {
    if !repeated && !matches!(answer, downdelving_content::Answer::Idle(_)) {
        return 0;
    }
    let given = offers
        .entry((character.to_string(), b.id.clone()))
        .or_default();
    *given += 1;
    *given - 1
}

/// The notice after a being's idle that offers the questions its writers
/// wrote it to answer, one to a line, or nothing if they wrote none. A
/// speaker who keeps getting the same line learns what it does answer, and
/// is offered the next of them each `turn`.
fn offer(b: &downdelving_content::Being, turn: usize) -> Option<Event> {
    let asks = b.offered_asks(turn);
    if asks.is_empty() {
        return None;
    }
    let lead = notice(&format!(
        "{} gave the line it gives when asked nothing it knows. It was written to \
         answer questions like these:",
        b.name
    ));
    Some(asks.into_iter().fold(lead, Event::quoted))
}

/// The notice after a being gives a speaker the same `line` as the last
/// time: that it has one line for each thing it knows, then, as [`offer`]
/// does, the questions it was written to answer this `turn`, less those
/// that `line` answers. A speaker who keeps asking about one thing learns
/// that there is no more of it, and what else to ask.
fn repeat(b: &downdelving_content::Being, line: &str, turn: usize) -> Event {
    let told = format!(
        "{} gave you the line it gave you the last time. It has one line for each \
         thing it knows.",
        b.name
    );
    let answered_here = |ask: &&str| {
        b.topics
            .iter()
            .any(|t| t.line == line && t.asks.iter().any(|a| a == ask))
    };
    let asks: Vec<&str> = b
        .offered_asks(turn)
        .into_iter()
        .filter(|ask| !answered_here(ask))
        .collect();
    if asks.is_empty() {
        return notice(&told);
    }
    let lead = notice(&format!(
        "{told} It was written to answer questions like these:"
    ));
    asks.into_iter().fold(lead, Event::quoted)
}

/// A being's answer itself: fixed words around its name, then its line
/// quoted, or the server's true statement of what it is.
fn answer_event(b: &downdelving_content::Being, answer: downdelving_content::Answer<'_>) -> Event {
    let line = match answer {
        downdelving_content::Answer::Line(line) | downdelving_content::Answer::Idle(line) => {
            line.to_string()
        }
        downdelving_content::Answer::WhatItIs => format!(
            "{} is not a player, an agent, a model or a person. It is part of the \
             world's content: fixed lines that its writers gave it, reviewed like any \
             place, and chosen by matching words in what is said to it. The server \
             keeps nothing said to it; what you say is heard by every character \
             present, as any speech is.",
            b.name
        ),
    };
    Event::new(
        Kind::Answer,
        Tag::In,
        Voice::World,
        format!("{} answers, from lines written for it:", b.name),
    )
    .quoted(line)
}

/// Whom a `say` is said to, by its `to`: a character present, by the name
/// it is shown by, or a being in the place, by its identifier.
enum Listener {
    Character(String),
    Being(String),
}

impl WorldLoop {
    /// The session count and the account's own are checked before anything
    /// is made, so a refusal changes nothing (F5).
    pub(crate) fn open_for(&mut self, account: String, at_opening: &AtOpening) -> Opening {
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
        let mut queue = Queue::new();
        let found = self.live.found.get(&account).map(|&generation| FoundShown {
            generation,
            loan: None,
        });
        for event in opening(at_opening, found.is_some()) {
            queue.push(queue::Scope::Session, event);
        }
        let session = AccountSession {
            account,
            attached: None,
            renewed: self.clock.tick(),
            lapsed: false,
            queue,
            found,
            label: at_opening.label.as_deref().and_then(Name::new),
            channels: BTreeSet::new(),
            board_notice: None,
        };
        self.accounts.insert(id, session);
        Opening::Opened(id)
    }

    /// Keeps the notice that a pass of `account` was found in the clear and
    /// revoked, for its next opening (W12; RFD 0019 M14), as a new
    /// generation, so that a session that had an earlier one does not clear
    /// this one.
    pub(crate) fn found(&mut self, account: String) -> Result<(), Failure> {
        let generation = self
            .live
            .found
            .get(&account)
            .map_or(1, |g| g.saturating_add(1));
        self.commit_change(downdelving_store::Change {
            found: vec![(account, Some(generation))],
            ..downdelving_store::Change::default()
        })
    }

    /// Notes that `session`'s found-pass notice, if one is queued, went out
    /// on loan `loan`: the notice was queued first, at opening, so the first
    /// loan that lends anything carries it, and a loan put back lends it
    /// again under a new number.
    pub(crate) fn found_lent(&mut self, session: SessionId, loan: Option<u64>) {
        if let (Some(s), Some(loan)) = (self.accounts.get_mut(&session), loan)
            && let Some(f) = s.found.as_mut()
        {
            f.loan = Some(loan);
        }
    }

    /// Closes an account's session. Its character goes away now, or at its
    /// lease's expiry if that has passed (P33); its hold runs on (D19). If
    /// that cannot be committed, the next [`settle`](Self::settle) dates it.
    pub(crate) fn close_account(&mut self, session: SessionId) {
        let Some(s) = self.accounts.remove(&session) else {
            return;
        };
        // A wait in progress ends, with the session (W16).
        s.queue.wake();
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
            return;
        }
        self.tell_leaving(character);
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

    pub(crate) fn renew(&mut self, session: SessionId) {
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
            if !s.lapsed && self.expired(s) && self.in_scope(&scope, character) {
                lapsed.push(id);
            }
        }

        // Each lapse, and each held character no session plays, is dated
        // away by the one rule the check also reads. Those present are told
        // it left, in the place it was in (W9).
        let mut left = Vec::new();
        for (character, h) in holds.iter_mut() {
            if h.away_since.is_some() || !self.in_scope(&scope, character) {
                continue;
            }
            if let Some(t) = self.effective_away(character, h) {
                h.away_since = Some(t);
                changed.insert(character.clone());
                if let Some(place) = self.live.positions.get(character) {
                    left.push((character.clone(), place.clone()));
                }
            }
        }

        let start = self.world.first_start().id.clone();
        let mut positions = Vec::new();
        let ended: Vec<String> = holds
            .iter()
            .filter(|(character, h)| {
                self.in_scope(&scope, character)
                    && self
                        .effective_away(character, h)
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
                s.channels.clear();
            }
        }
        for (character, place) in &left {
            let line = self.leaving(character);
            self.tell_place(place, character, &line);
        }
        // A hold's end moves its character while it is away, so nobody but
        // its own session is told (W9: named in no later event).
        for character in &ended {
            let name = self.name_of(character);
            for s in self.accounts.values_mut() {
                if s.attached.as_ref() == Some(character) {
                    s.attached = None;
                    s.lapsed = false;
                    s.channels.clear();
                    s.queue.push(
                        queue::Scope::Session,
                        notice("This account's hold on").quoted(&name).text(
                            "ended a day of world time after it went away, and it is \
                                 free again. This session is not attached. Give attach to \
                                 play a character.",
                        ),
                    );
                }
            }
        }
        Ok(())
    }

    /// The answer to `session`: everything queued for it, then `events`, its
    /// request's own (W15).
    pub(crate) fn answer(
        &mut self,
        session: SessionId,
        status: Status,
        events: Vec<Event>,
    ) -> Answer {
        let mut all = self
            .accounts
            .get_mut(&session)
            .map(|s| s.queue.take(usize::MAX))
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

    /// The place event, then one `being` event for each being in the place,
    /// in identifier order (RFD 0045 B2): what `character` is shown of
    /// where it is, by `look` and wherever a command shows that.
    fn place_events(&self, character: &str) -> Vec<Event> {
        let mut events = vec![self.place_event(character)];
        for b in self.world.beings_in(&self.place_of(character)) {
            events.push(being_event(b));
        }
        events
    }

    /// What a being in `character`'s place answers `text`, if one does
    /// (RFD 0045 B3, B4): of those that would answer, the one named by the
    /// longest naming phrase, ties to the first by identifier; if none is
    /// named, the first by identifier. One answer at most, with what
    /// [`answered`] puts after it. Speech that names another character is
    /// meant for it, so it is not spoken to a being alone: only a being
    /// named in it answers. If none answers only because others are here,
    /// the notice of [`WorldLoop::would_answer_alone`] instead.
    fn being_answer(&mut self, character: &str, text: &str) -> Vec<Event> {
        let alone = self.present(character).is_empty() && !self.names_another(character, text);
        let place = self.place_of(character);
        let mut chosen: Option<(&downdelving_content::Being, downdelving_content::Answer<'_>)> =
            None;
        let mut strongest = 0;
        for b in self.world.beings_in(&place) {
            let Some(answer) = b.answer(text, alone) else {
                continue;
            };
            let named = b.named_by(text).unwrap_or(0);
            if chosen.is_none() || named > strongest {
                strongest = named;
                chosen = Some((b, answer));
            }
        }
        let Some((b, answer)) = chosen else {
            return self
                .would_answer_alone(character, text)
                .into_iter()
                .collect();
        };
        let again = repeated(&mut self.last_lines, character, b, answer);
        answered(
            b,
            answer,
            turn(&mut self.offers, character, b, answer, again),
            again,
        )
    }

    /// When unnamed `text` went unanswered only because others are here, a
    /// notice naming the first being, by identifier, that knows a topic of
    /// it, and how to reach it. Nothing if `character` is alone, if `text`
    /// names another character, or if no being here knows it.
    fn would_answer_alone(&self, character: &str, text: &str) -> Option<Event> {
        if self.present(character).is_empty() || self.names_another(character, text) {
            return None;
        }
        let place = self.place_of(character);
        let b = self.world.beings_in(&place).find(|b| {
            matches!(
                b.answer(text, true),
                Some(downdelving_content::Answer::Line(_))
            )
        })?;
        Some(Event::new(
            Kind::Notice,
            Tag::Out,
            Voice::Server,
            format!(
                "{} knows of that, but answers unnamed speech only when nobody else is here. \
                 Say its name, or give say with `to` and its name.",
                b.name
            ),
        ))
    }

    /// Whom `say`'s `to` names, among those `character` may speak to in its
    /// place: another character present, by its name, or a being there, by
    /// a naming phrase; each matched as speech is split, so case and
    /// punctuation do not count. A being's names and a character's never
    /// coincide (`check`). If none is named, a refusal that repeats nothing
    /// of `to` and names who may be spoken to.
    fn listener(&self, character: &str, to: &str) -> Result<Listener, Event> {
        let wanted = downdelving_content::format::speech_words(to);
        let place = self.place_of(character);
        let others = self.present(character);
        if let Some(name) = others
            .iter()
            .find(|n| downdelving_content::format::speech_words(n) == wanted)
        {
            return Ok(Listener::Character(name.clone()));
        }
        if let Some(b) = self
            .world
            .beings_in(&place)
            .find(|b| b.names().contains(&wanted))
        {
            return Ok(Listener::Being(b.id.clone()));
        }
        let mut names: Vec<String> = others
            .into_iter()
            .chain(self.world.beings_in(&place).map(|b| b.name.clone()))
            .collect();
        names.sort_unstable();
        names.dedup();
        // A character of the world that is not here is named, so a speaker
        // can tell a player who moved on from a name it got wrong, with the
        // exit it last left here by, if any, so the speaker can follow.
        let (unanswered, nobody) = match self.character_named(character, &wanted) {
            Some(other) => self.not_here_now(&place, other),
            None => (
                "Nobody here answers to that name".to_string(),
                "There is nobody here to speak to".to_string(),
            ),
        };
        Err(if names.is_empty() {
            refusal(
                Tag::In,
                &format!("{nobody}, so nothing was said. Give say without `to` to speak aloud."),
            )
        } else {
            refusal(
                Tag::In,
                &format!(
                    "{unanswered}, so nothing was said. Give say with `to` as one of these, or without `to`:"
                ),
            )
            .quoted(names.join(", "))
        })
    }

    /// What a refusal of `to` says of `other`, a character of the world not
    /// in `place`: that it is not here now and, if it last left `place` by
    /// an exit and has not come back, which one. The first is said where
    /// someone else may be spoken to, the second where nobody may.
    fn not_here_now(
        &self,
        place: &str,
        other: &downdelving_content::Character,
    ) -> (String, String) {
        let name = &other.name;
        match self.departures.get(&(place.to_string(), other.id.clone())) {
            Some(exit) => {
                let gone = format!("{name} is not here now, and last went {exit} from here");
                let nobody = format!("{gone}; there is nobody here to speak to");
                (gone, nobody)
            }
            None => (
                format!("{name} is not here now"),
                format!("{name} is not here now, and there is nobody here to speak to"),
            ),
        }
    }

    /// The world's character other than `character` whose name, split as
    /// speech is, is `wanted`, present or not.
    fn character_named<'a>(
        &'a self,
        character: &'a str,
        wanted: &[String],
    ) -> Option<&'a downdelving_content::Character> {
        self.others_by_name(character)
            .find(|(_, words)| words == wanted)
            .map(|(other, _)| other)
    }

    /// Whether `text` names a character of the world other than `character`,
    /// by its name split as speech is, present or not.
    fn names_another(&self, character: &str, text: &str) -> bool {
        let said = downdelving_content::format::speech_words(text);
        self.others_by_name(character)
            .any(|(_, words)| downdelving_content::format::holds_phrase(&said, &words))
    }

    /// Each character of the world other than `character`, present or not,
    /// with its name split as speech is: the one way
    /// [`character_named`](Self::character_named) and
    /// [`names_another`](Self::names_another) match a name.
    fn others_by_name<'a>(
        &'a self,
        character: &'a str,
    ) -> impl Iterator<Item = (&'a downdelving_content::Character, Vec<String>)> + 'a {
        self.world
            .characters
            .values()
            .filter(move |c| c.id != character)
            .map(|c| (c, downdelving_content::format::speech_words(&c.name)))
    }

    /// What `character` is shown of its place, by `look` and wherever a
    /// command shows where it now is: the place as the milestone's `look`
    /// renders it, the features to examine and those that take a mark, if
    /// any, then one line naming the other characters present there, as
    /// played by other sessions, if any (W9: "An away character is not
    /// listed by `look`"). Present is
    /// what [`tell_place`](Self::tell_place) reads: attached to a session
    /// that has not lapsed and whose lease has not run out. Every caller
    /// settles the place first, so a lapse is committed, and its leaving
    /// shown, before the character is left out here.
    fn place_event(&self, character: &str) -> Event {
        let place = self.here(character);
        let mut text = crate::render(&self.world, place);
        // RFD 0044 FE3: the features, by name, after the exits. Not in the
        // milestone's render, whose door has no `examine`.
        if !place.features.is_empty() {
            let names = place.feature_names();
            text.push_str(&format!("\n\nTo examine: {}.", names.join(", ")));
        }
        let markable = place.markable_feature_names();
        if !markable.is_empty() {
            text.push_str(&format!("\n\nTo mark: {}.", markable.join(", ")));
        }
        let others = self.present(character);
        if !others.is_empty() {
            let played_by = if others.len() == 1 {
                "another session"
            } else {
                "other sessions"
            };
            text.push_str(&format!(
                "\n\nAlso here, played by {played_by}: {}.",
                others.join(", ")
            ));
        }
        Event::new(Kind::Place, Tag::In, Voice::World, text)
    }

    /// The names of the characters present in `character`'s place, but it,
    /// in one order whatever the order of sessions: by name, then by
    /// identifier. The milestone's sessions are not counted: they hold no
    /// lease, and are not served in a run that serves a front door.
    fn present(&self, character: &str) -> Vec<String> {
        let Some(place) = self.live.positions.get(character) else {
            return Vec::new();
        };
        let tick = self.clock.tick();
        let lease = self.limits.lease;
        let mut others: Vec<(String, &str)> = self
            .accounts
            .values()
            .filter(|s| !s.lapsed && tick < s.renewed.saturating_add(lease))
            .filter_map(|s| s.attached.as_deref())
            .filter(|&c| c != character && self.live.positions.get(c) == Some(place))
            .map(|c| (self.name_of(c), c))
            .collect();
        others.sort_unstable();
        others.dedup();
        others.into_iter().map(|(name, _)| name).collect()
    }

    /// The line those present see when `character` arrives (W9, W16). It
    /// says the character is played, as a being's line says it is not, so
    /// a player can tell the two apart at a glance.
    fn arrival(&self, character: &str) -> Event {
        Event::new(
            Kind::Arrival,
            Tag::In,
            Voice::World,
            format!(
                "{} is here, a character played by another session.",
                self.name_of(character)
            ),
        )
    }

    /// The line those present see when `character` goes away, by lapsing,
    /// detaching or closing: the same however it went, so it says nothing
    /// of why (W9).
    fn leaving(&self, character: &str) -> Event {
        Event::new(
            Kind::Leaving,
            Tag::In,
            Voice::World,
            format!("{} is no longer here.", self.name_of(character)),
        )
    }

    /// The line those present see when `character` leaves by the exit
    /// `exit`: the exit's name, as the mover's own "You go" line gives it,
    /// so whoever is left can follow.
    fn going(&self, character: &str, exit: &str) -> Event {
        Event::new(
            Kind::Leaving,
            Tag::In,
            Voice::World,
            format!("{} goes {exit}.", self.name_of(character)),
        )
    }

    /// Queues `event` for every session whose character is present in
    /// `place`, `except` itself (W16's scope `place`). A session that is
    /// lapsed, or whose lease has run out, has a character away, which is
    /// shown nothing (W9).
    fn tell_place(&mut self, place: &str, except: &str, event: &Event) {
        let tick = self.clock.tick();
        let lease = self.limits.lease;
        let positions = &self.live.positions;
        for s in self.accounts.values_mut() {
            let Some(character) = &s.attached else {
                continue;
            };
            if character == except || s.lapsed || tick >= s.renewed.saturating_add(lease) {
                continue;
            }
            if positions.get(character).is_some_and(|p| p == place) {
                s.queue.push(queue::Scope::Place, event.clone());
            }
        }
    }

    /// Tells those present in `character`'s place that it arrived, and
    /// forgets how it last left that place.
    fn tell_arrival(&mut self, character: &str) {
        if let Some(place) = self.live.positions.get(character).cloned() {
            let line = self.arrival(character);
            self.tell_place(&place, character, &line);
            self.departures.remove(&(place, character.to_string()));
        }
    }

    /// Tells those present in `character`'s place that it left.
    fn tell_leaving(&mut self, character: &str) {
        if let Some(place) = self.live.positions.get(character).cloned() {
            let line = self.leaving(character);
            self.tell_place(&place, character, &line);
        }
    }

    /// Takes up an account's request by W10's one path: the tag test (W17),
    /// then the check (0009 Y2), then the built-in part. A refusal at either
    /// of the first two changes nothing and renews nothing (F5; W16: a
    /// command the check sets aside lets the lease lapse). Every request
    /// carried out renews the lease (W9).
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
        let account = s.account.clone();
        let attached = s.attached.clone();
        // A timeout past the table's limits is malformed, and refused before
        // anything (W12, W16), saying what may be given (W14).
        if let Request::Wait { timeout } = request
            && table::WAIT.seconds(u64::from(timeout)).is_none()
        {
            let row = request.row();
            let tag = row.command(attached.is_some()).map_or(Tag::Out, |(t, _)| t);
            let line = refusal(
                tag,
                &format!("The timeout of wait must be {}.", table::WAIT.requirement()),
            );
            return Ok(self.answer(session, Status::Refused, vec![line]));
        }
        // Text outside S2 is malformed, and refused before anything (RFD
        // 0027 S2; W12), saying what may be sent (W14) and repeating none
        // of it. A door has refused it already; this holds every door to
        // it alike (F1).
        if let Request::Say { text, to } = &request {
            let why = if table::SAY_TEXT.text(text).as_deref() != Some(text.as_str()) {
                Some(("text", table::SAY_TEXT.requirement()))
            } else if let Some(to) = to
                && table::SAY_TO.text(to).as_deref() != Some(to.as_str())
            {
                Some(("to", table::SAY_TO.requirement()))
            } else {
                None
            };
            if let Some((what, requirement)) = why {
                let line = refusal(
                    Tag::In,
                    &format!("The {what} of say must be {requirement}. Nothing was said."),
                );
                return Ok(self.answer(session, Status::Refused, vec![line]));
            }
        }
        // RFD 0032 CH1, CH2: a channel not of the table, or text outside
        // S2, is malformed, and refused the same way, before anything.
        if let Request::Chat { channel, text } = &request {
            let why = if table::CHANNEL.one_of(channel).is_none() {
                Some(("channel", table::CHANNEL.requirement()))
            } else if table::CHAT_TEXT.text(text).as_deref() != Some(text.as_str()) {
                Some(("text", table::CHAT_TEXT.requirement()))
            } else {
                None
            };
            if let Some((what, requirement)) = why {
                let line = refusal(
                    Tag::Out,
                    &format!("The {what} of chat must be {requirement}. Nothing was said."),
                );
                return Ok(self.answer(session, Status::Refused, vec![line]));
            }
        }
        // RFD 0036 BD1, BD2: an argument outside the table is malformed,
        // and refused the same way, before anything.
        if let Some(line) = crate::boards::malformed(&request) {
            return Ok(self.answer(session, Status::Refused, vec![line]));
        }
        // The hold of the character it plays has ended unseen (D19): the
        // session is attached in name only. Settle and tell it now, before
        // the tag test reads a state it is not in (see the module's doc).
        // The hold is this account's while the session plays it, so no other
        // case of "not held by this account" arises here.
        if let Some(character) = &attached
            && self
                .live
                .holds
                .get(character)
                .is_some_and(|h| self.hold_ended(character, h))
        {
            return self.come_back(session, character);
        }
        let state = match attached {
            Some(_) => State::Attached,
            None => State::Unattached,
        };
        let subject = match (&request, &attached) {
            (Request::Chat { .. }, _) => Subject::Account,
            (r, _) if crate::boards::is_board(r) => Subject::Account,
            (Request::Attach { character: Some(c) }, _) => Subject::Character(c.trim().to_string()),
            (Request::Attach { character: None }, _) | (_, None) => Subject::Any,
            (_, Some(c)) => Subject::Character(c.clone()),
        };
        let row = request.row();
        let verdict = check::verdict_with(
            row,
            state,
            self.limits.chat_while_playing,
            self.policy.as_ref(),
            &account,
            |c| self.condition_holds(&account, &subject, c),
        );
        match verdict {
            Verdict::NotACommand | Verdict::Allowed => {}
            Verdict::WrongState(tag) => {
                let line = self.wrong_state(attached.as_deref(), tag, row);
                return Ok(self.answer(session, Status::Refused, vec![line]));
            }
            Verdict::Refused(tag, act, why) => {
                return Ok(self.refused(session, &request, &subject, tag, act, why));
            }
        }

        // The built-in part.
        if let Some(character) = &attached {
            let s = &self.accounts[&session];
            if s.lapsed || self.expired(s) {
                return self.come_back(session, character);
            }
        }
        // RFD 0027 S4: past the account's limit, refused, and nothing is
        // said or renewed (F5).
        if matches!(request, Request::Say { .. }) && !self.may_say(&account) {
            let line = refusal(Tag::In, SAID_TOO_MUCH);
            return Ok(self.answer(session, Status::Refused, vec![line]));
        }
        // #98: a `go` past the account's limit on moves is refused, and
        // nothing is done or renewed (F5). `attach` is limited in its own
        // part, which alone knows whether it is a takeover, and names what
        // may be attached, as every refused `attach` does (W8).
        if matches!(request, Request::Go { .. }) && !self.may_move(&account) {
            let line = refusal(Tag::In, MOVED_TOO_MUCH);
            return Ok(self.answer(session, Status::Refused, vec![line]));
        }
        // RFD 0032 CH1: an account with no label has no name to speak
        // under; CH4: past the account's limit. Either way refused, and
        // nothing is said or renewed (F5).
        if let Request::Chat { .. } = request {
            let refused = if self.accounts[&session].label.is_none() {
                Some(NO_LABEL)
            } else if !self.may_chat(&account) {
                Some(CHATTED_TOO_MUCH)
            } else {
                None
            };
            if let Some(why) = refused {
                let line = refusal(Tag::Out, why);
                return Ok(self.answer(session, Status::Refused, vec![line]));
            }
        }
        // RFD 0036: the boards' built-in parts, which refuse without
        // renewing and renew when they go ahead.
        if crate::boards::is_board(&request) {
            return self.board_request(session, &account, request);
        }
        self.renew(session);
        match (request, attached) {
            (Request::Look, Some(character)) => self.look_as(session, &character),
            (Request::Go { exit }, Some(character)) => self.go_as(session, &character, &exit),
            (Request::Examine { feature }, Some(character)) => {
                self.examine_as(session, &character, &feature)
            }
            (Request::Mark { feature }, Some(character)) => {
                self.mark_as(session, &character, &feature)
            }
            (Request::Keepsakes, Some(character)) => self.keepsakes_of(session, &character),
            (Request::Attach { character }, None) => self.attach(session, character.as_deref()),
            (Request::Detach, _) => self.detach(session),
            (Request::Say { text, to }, Some(character)) => {
                self.say_as(session, &account, &character, text, to.as_deref())
            }
            (Request::Chat { channel, text }, _) => self.chat(session, &account, &channel, text),
            (Request::Wait { .. }, _) => Ok(self.take(session)),
            // The tag test has refused every other pairing (W17).
            (request, _) => Err(Failure(format!(
                "{} reached its built-in part in the wrong state",
                request.row().name
            ))),
        }
    }

    /// `wait`'s built-in part, past the check and its one renewal (W16): up
    /// to 20 queued events, and none if none is queued. It never sleeps.
    fn take(&mut self, session: SessionId) -> Answer {
        let events = self
            .accounts
            .get_mut(&session)
            .map(|s| s.queue.take(BATCH))
            .unwrap_or_default();
        Answer {
            status: Status::Done,
            events,
        }
    }

    /// What a wait that slept to its timeout with nothing to take hears: the
    /// next of the sounds of the place `session`'s character is in, counted
    /// for that character and place. `None` for a session unattached or
    /// lapsed, or a place with none. It renews, queues and commits nothing.
    pub(crate) fn hear(&mut self, session: SessionId) -> Option<Event> {
        let s = self.accounts.get(&session)?;
        let character = s.attached.clone()?;
        if s.lapsed || self.expired(s) {
            return None;
        }
        let place = self.live.positions.get(&character)?;
        let sound = self.world.place(place)?.sound(
            self.heard
                .get(&(character.clone(), place.clone()))
                .copied()
                .unwrap_or(0),
        )?;
        let event = Event::new(Kind::Sound, Tag::In, Voice::World, sound);
        *self.heard.entry((character, place.clone())).or_default() += 1;
        Some(event)
    }

    /// Begins a loan on `session`'s queue for one command, putting back an
    /// earlier one never acknowledged (see [`crate::queue`]).
    pub(crate) fn lend(&mut self, session: SessionId) {
        if let Some(s) = self.accounts.get_mut(&session) {
            s.queue.lend();
        }
    }

    /// The number of `session`'s current loan, if it lent anything, for its
    /// caller to acknowledge once it has the events.
    pub(crate) fn loan(&self, session: SessionId) -> Option<u64> {
        let s = self.accounts.get(&session)?;
        s.queue.lending().then(|| s.queue.current_loan())
    }

    /// `session`'s caller has the events of loan `loan`: they are gone. If
    /// that loan carried the session's found-pass notice, the notice is
    /// cleared from the store, unless a later finding has replaced it; if
    /// the store refuses, it stays, and is shown again at the next opening.
    pub(crate) fn acknowledge(&mut self, session: SessionId, loan: u64) {
        let Some(s) = self.accounts.get_mut(&session) else {
            return;
        };
        s.queue.acknowledge(loan);
        let Some(f) = s.found else {
            return;
        };
        if f.loan != Some(loan) {
            return;
        }
        s.found = None;
        let account = s.account.clone();
        if self.live.found.get(&account) == Some(&f.generation) {
            let cleared = self.commit_change(downdelving_store::Change {
                found: vec![(account, None)],
                ..downdelving_store::Change::default()
            });
            if let Err(e) = cleared {
                eprintln!(
                    "downdelving: a found-pass notice that was shown could not be cleared: {e}"
                );
            }
        }
    }

    /// What a wait asleep in its door takes when it is woken (W16): up to 20
    /// queued events, with no renewal, since the wait sent its one already,
    /// and the queue's waker to sleep on again. `None` if the session has
    /// closed.
    pub(crate) fn take_waiting(
        &mut self,
        session: SessionId,
    ) -> Option<(Vec<Event>, std::sync::Arc<tokio::sync::Notify>)> {
        let s = self.accounts.get_mut(&session)?;
        Some((s.queue.take(BATCH), s.queue.waker()))
    }

    /// Whether `condition` holds for `account` and `subject` (0009 Y1).
    fn condition_holds(&self, account: &str, subject: &Subject, condition: Condition) -> bool {
        match (subject, condition) {
            (Subject::Any, _) => true,
            // The account itself is its own (Y1: "The target is the account
            // itself"), and never a pooled character.
            (Subject::Account, Condition::Own) => true,
            (Subject::Account, Condition::Free) => false,
            // No character is bound to an account until bindings come on
            // merge (0007 D18), so every character reads as pooled and none
            // is the account's own.
            (Subject::Character(_), Condition::Own) => false,
            (Subject::Character(c), Condition::Free) => {
                self.world.characters.contains_key(c)
                    && self.holder(c).is_none_or(|holder| holder == account)
            }
        }
    }

    /// Whether the check allows `account` to play `character` (0009 Y2).
    fn may_play(&self, account: &str, character: &str) -> bool {
        let subject = Subject::Character(character.to_string());
        check::allowed(self.policy.as_ref(), account, Act::Play, |c| {
            self.condition_holds(account, &subject, c)
        })
    }

    /// Whether the check would allow `account` to play `character` if no
    /// other account held it. A held character is never `free` to another
    /// account (0009 Y2), so `may_play` alone can't say whether waiting helps.
    fn may_play_if_free(&self, account: &str, character: &str) -> bool {
        let subject = Subject::Character(character.to_string());
        check::allowed(self.policy.as_ref(), account, Act::Play, |c| match c {
            Condition::Free => self.world.characters.contains_key(character),
            other => self.condition_holds(account, &subject, other),
        })
    }

    /// A refusal for the wrong state, which names the state (W17) and says
    /// what may be given next (W14). `attached` is the character the
    /// session plays, if any.
    fn wrong_state(&self, attached: Option<&str>, tag: Tag, row: &Row) -> Event {
        let name = row.name;
        match attached {
            None => refusal(
                tag,
                &format!(
                    "This session is {}, so it may give out-of-character commands only, \
                     and {name} is in character. Give attach to play a character.",
                    State::Unattached.name()
                ),
            ),
            Some(character) => refusal(
                tag,
                &format!("This session is {} to", State::Attached.name()),
            )
            .quoted(self.name_of(character))
            .text(format!(
                "so it may give in-character commands, and of the others only detach and the \
                 board tools; {name} is out of character. Give detach first, then {name}."
            )),
        }
    }

    /// A refusal by the check, which says which act was refused and nothing
    /// about any other account (0009 Y2). A refused `attach` still names
    /// what the account may attach to (W8). Refused a character that exists,
    /// it says what usually stops one being free, but not whether that is
    /// so here or which account holds it: the list that follows already
    /// leaves it out.
    fn refused(
        &mut self,
        session: SessionId,
        request: &Request,
        subject: &Subject,
        tag: Tag,
        act: Act,
        why: Why,
    ) -> Answer {
        let act = act.name();
        let line = match why {
            Why::NoPolicy => refusal(
                tag,
                &format!(
                    "The act {act} was refused: this server has no policy it can read, so it \
                     allows nothing. Nothing changed. Try again later."
                ),
            ),
            Why::NotListed => refusal(
                tag,
                &format!(
                    "The act {act} was refused: the policy lists no command {} under it. \
                     Nothing changed.",
                    request.row().name
                ),
            ),
            Why::NoLine => match (request, subject) {
                (Request::Attach { .. }, Subject::Character(c))
                    if !self.world.characters.contains_key(c) =>
                {
                    let line = refusal(
                        tag,
                        &format!("The act {act} was refused: there is no character"),
                    )
                    .quoted(c.clone());
                    return self.refuse_attach(session, line);
                }
                (Request::Attach { .. }, Subject::Character(c)) => {
                    let line = refusal(
                        tag,
                        &format!("The act {act} was refused for now: this account may not play"),
                    )
                    .quoted(self.name_of(c))
                    .text("Another account may be playing it, or holding it since it detached.");
                    return self.refuse_attach(session, line);
                }
                _ => refusal(
                    tag,
                    &format!(
                        "The act {act} was refused for this account. Nothing changed. \
                         Closing the session is still allowed."
                    ),
                ),
            },
        };
        self.answer(session, Status::Refused, vec![line])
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
        self.tell_arrival(&character);
        let mut events = vec![
            notice("This session's lease had lapsed, and")
                .quoted(self.name_of(&character))
                .text(
                    "was away. Nothing was carried out. It is back, and this is where it \
                     is now.",
                ),
        ];
        events.extend(self.place_events(&character));
        Ok(self.answer(session, Status::Refused, events))
    }

    /// Whether `account` may say one more thing now (RFD 0027 S4): fewer
    /// than its limit heard in the last [`SAY_WINDOW`]. Ticks older than
    /// that are forgotten.
    fn may_say(&mut self, account: &str) -> bool {
        let now = self.clock.tick();
        room(&mut self.said, account, now, self.limits.say_per_minute)
    }

    /// Whether `account` may move its characters once more now (#98):
    /// fewer than its limit of moves ([`MOVES_PER_MINUTE`]) carried out in
    /// the last [`SAY_WINDOW`].
    fn may_move(&mut self, account: &str) -> bool {
        let now = self.clock.tick();
        room(&mut self.moved, account, now, self.limits.moves_per_minute)
    }

    /// Counts a move of `account`'s, carried out and committed (#98).
    fn count_move(&mut self, account: &str) {
        let now = self.clock.tick();
        self.moved
            .entry(account.to_string())
            .or_default()
            .push_back(now);
    }

    /// `say`'s built-in part (RFD 0027 S3): the lapses of those present are
    /// committed first, so a character whose lease has run out hears
    /// nothing; then the world's time, as `look` commits it, and nothing of
    /// the text (SP2). Once that is committed, one `speech` event, in the
    /// character voice under the name the server takes from the session's
    /// attachment (SP3), the text a quoted part, is queued in the `place`
    /// scope for every other session present (SP1), and is the speaker's
    /// own result, followed there by a being's answer if one answers. If
    /// the commit fails, nothing is said and nothing counts toward S4.
    fn say_as(
        &mut self,
        session: SessionId,
        account: &str,
        character: &str,
        text: String,
        to: Option<&str>,
    ) -> Result<Answer, Failure> {
        let here = self.place_of(character);
        self.settle(Scope::Places(vec![here.clone()]))?;
        // Whom it is said to is found once the place is settled, so a
        // character that lapsed is not spoken to; refused, nothing is said
        // and nothing counts toward S4.
        let listener = match to.map(|to| self.listener(character, to)).transpose() {
            Ok(listener) => listener,
            Err(line) => return Ok(self.answer(session, Status::Refused, vec![line])),
        };
        self.commit(Vec::new())?;
        let now = self.clock.tick();
        self.said
            .entry(account.to_string())
            .or_default()
            .push_back(now);
        let name = Name::new(&self.name_of(character))
            .or_else(|| Name::new(character))
            .expect("an identifier is never blank");
        let mut parts = Vec::new();
        let heard = match &listener {
            None => self.being_answer(character, &text),
            Some(Listener::Being(id)) => {
                let b = &self.world.beings[id];
                let answer = b.answer_to(&text);
                let again = repeated(&mut self.last_lines, character, b, answer);
                answered(
                    b,
                    answer,
                    turn(&mut self.offers, character, b, answer, again),
                    again,
                )
            }
            Some(Listener::Character(_)) => Vec::new(),
        };
        if let Some(listener) = &listener {
            let name = match listener {
                Listener::Being(id) => &self.world.beings[id].name,
                Listener::Character(name) => name,
            };
            parts.push(Part {
                text: format!("to {name}:"),
                quoted: false,
            });
        }
        parts.push(Part { text, quoted: true });
        let speech = Event {
            kind: Kind::Speech,
            tag: Tag::In,
            voice: Voice::Character { name },
            parts,
        };
        self.tell_place(&here, character, &speech);
        // A being's answer is its own event, after the speech in the
        // speaker's own result, so it comes back with the question rather
        // than with whatever the speaker does next. Nobody else is shown
        // it, and nothing of it is kept.
        let mut events = vec![speech];
        events.extend(heard);
        Ok(self.answer(session, Status::Done, events))
    }

    /// Whether `account` may chat once more now (RFD 0032 CH4): fewer than
    /// its limit ([`CHAT_PER_MINUTE`]) carried out in the last
    /// [`SAY_WINDOW`], across its sessions.
    fn may_chat(&mut self, account: &str) -> bool {
        let now = self.clock.tick();
        room(&mut self.chatted, account, now, self.limits.chat_per_minute)
    }

    /// `chat`'s built-in part (RFD 0032 CH1, CH3): the world's time is
    /// committed, as `say` commits it, and nothing of the text (W18). Once
    /// that is committed, the line counts toward CH4, and one `chat` event,
    /// out of character in the account voice under the label the door gave
    /// at opening and the channel, the text a quoted part, is queued by the
    /// `channel` scope for every other session that hears `channel`
    /// ([`hears`](Self::hears)), and is the speaker's own result. Under
    /// O-a's opt-in an attached speaker then hears `channel` until it is
    /// unattached. If the commit fails, nothing is said and nothing counts.
    fn chat(
        &mut self,
        session: SessionId,
        account: &str,
        channel: &str,
        text: String,
    ) -> Result<Answer, Failure> {
        let channel = table::CHANNEL
            .one_of(channel)
            .ok_or_else(|| Failure("a channel reached chat unchecked".to_string()))?;
        let name = self.accounts[&session]
            .label
            .clone()
            .ok_or_else(|| Failure("chat reached its built-in part with no label".to_string()))?;
        self.commit(Vec::new())?;
        let now = self.clock.tick();
        self.chatted
            .entry(account.to_string())
            .or_default()
            .push_back(now);
        let line = Event {
            kind: Kind::Chat,
            tag: Tag::Out,
            voice: Voice::Account {
                name,
                channel: Some(channel),
            },
            parts: vec![Part { text, quoted: true }],
        };
        let lease = self.limits.lease;
        let opt_in = self.limits.chat_while_playing;
        for (&id, s) in self.accounts.iter_mut() {
            if id != session && Self::hears(s, channel, now, lease, opt_in) {
                s.queue.push(queue::Scope::Channel, line.clone());
            }
        }
        if let Some(s) = self.accounts.get_mut(&session)
            && s.attached.is_some()
            && opt_in
        {
            s.channels.insert(channel);
        }
        Ok(self.answer(session, Status::Done, vec![line]))
    }

    /// Whether `s` hears a line on `channel` now (RFD 0032 CH3): it is open
    /// and its lease has not run out nor lapsed, and it is attached to no
    /// character; or, under O-a's opt-in only, it is attached and has asked
    /// to hear `channel` by speaking on it since it attached.
    fn hears(
        s: &AccountSession,
        channel: &str,
        now: Duration,
        lease: Duration,
        opt_in: bool,
    ) -> bool {
        if s.lapsed || now >= s.renewed.saturating_add(lease) {
            return false;
        }
        match s.attached {
            None => true,
            Some(_) => opt_in && s.channels.contains(channel),
        }
    }

    fn look_as(&mut self, session: SessionId, character: &str) -> Result<Answer, Failure> {
        let here = self.place_of(character);
        self.settle(Scope::Places(vec![here]))?;
        self.commit(Vec::new())?;
        let events = self.place_events(character);
        Ok(self.answer(session, Status::Done, events))
    }

    /// `examine`'s built-in part (RFD 0044 FE4): the feature's name and
    /// text, to this session alone, or a refusal naming what may be
    /// examined here. Like `look`, it settles the place and changes nothing.
    /// A feature that takes a mark says who has marked it, if anyone has,
    /// after its `marked` line if this character has marked it.
    fn examine_as(
        &mut self,
        session: SessionId,
        character: &str,
        feature_name: &str,
    ) -> Result<Answer, Failure> {
        let here = self.place_of(character);
        self.settle(Scope::Places(vec![here]))?;
        self.commit(Vec::new())?;
        let place = self.here(character);
        let Some(feature) = place.feature(feature_name) else {
            let names = place.feature_names();
            let line = if names.is_empty() {
                refusal(Tag::In, "There is nothing here to examine.")
            } else {
                refusal(Tag::In, "There is nothing here called")
                    .quoted(feature_name.trim())
                    .text("to examine. Give examine with one of these, written as they are, with hyphens:")
                    .quoted(names.join(", "))
            };
            return Ok(self.answer(session, Status::Refused, vec![line]));
        };
        let mut text = format!("{}\n\n{}", feature.name, feature.text);
        if let Some(yours) = self.marked_line_for(character, &place.id, feature) {
            text.push_str(&format!("\n\n{yours}"));
        }
        if let Some(marked) = self.marked_by(&place.id, feature) {
            text.push_str(&format!("\n\n{marked}"));
        }
        let event = Event::new(Kind::Feature, Tag::In, Voice::World, text);
        Ok(self.answer(session, Status::Done, vec![event]))
    }

    fn go_as(
        &mut self,
        session: SessionId,
        character: &str,
        exit_name: &str,
    ) -> Result<Answer, Failure> {
        let here = self.here(character);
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
        self.settle(Scope::Places(vec![from.clone(), to.clone()]))?;
        self.commit(vec![(character.to_string(), to.clone())])?;
        let account = self.accounts[&session].account.clone();
        self.count_move(&account);
        let (left, came) = (self.going(character, &name), self.arrival(character));
        self.tell_place(&from, character, &left);
        self.tell_place(&to, character, &came);
        self.departures.remove(&(to, character.to_string()));
        self.departures
            .insert((from, character.to_string()), name.clone());
        let mut events = vec![Event::new(
            Kind::Went,
            Tag::In,
            Voice::World,
            format!("You go {name}."),
        )];
        events.extend(self.place_events(character));
        Ok(self.answer(session, Status::Done, events))
    }

    /// When `character`, held by `h`, went away, as [`settle`](Self::settle)
    /// dates it and the check reads it (W9, D19): the time stored; else the
    /// expiry of the lease of the session playing it, if that has run out;
    /// else now, if no session plays it; else not at all, as it is present.
    /// The one rule for both, so the check and the built-in part agree.
    fn effective_away(&self, character: &str, h: &Hold) -> Option<u64> {
        if h.away_since.is_some() {
            return h.away_since;
        }
        match self
            .accounts
            .values()
            .find(|s| s.attached.as_deref() == Some(character))
        {
            Some(s) if self.expired(s) => Some(self.away_at(s)),
            Some(_) => None,
            None => Some(self.clock.now()),
        }
    }

    /// Whether `character`'s hold `h` has run out by now: a day of world time
    /// after it went away ([`effective_away`](Self::effective_away); D19).
    fn hold_ended(&self, character: &str, h: &Hold) -> bool {
        let now = self.clock.now();
        self.effective_away(character, h)
            .is_some_and(|t| t.saturating_add(self.limits.hold) <= now)
    }

    /// The account that holds `character` now, if any: a hold whose day has
    /// run out holds nothing, whether or not it has been settled.
    fn holder(&self, character: &str) -> Option<&str> {
        self.live
            .holds
            .get(character)
            .filter(|h| !self.hold_ended(character, h))
            .map(|h| h.account.as_str())
    }

    /// The character `account` holds, if any, whether or not the world still
    /// has it.
    fn held_by(&self, account: &str) -> Option<String> {
        self.live
            .holds
            .iter()
            .find(|(c, h)| h.account == account && !self.hold_ended(c, h))
            .map(|(c, _)| c.clone())
    }

    /// The characters `account` may attach to now (W8): its own personal
    /// characters, of which there are none until bindings exist (D18), and
    /// the pooled characters then free to it. An account holds one at a time
    /// (D19), so one that holds a character may attach only to that one,
    /// and to none while the world no longer has it, until its hold ends.
    /// Only those the check allows it to play are listed (0009 Y2).
    fn attachable(&self, account: &str) -> Vec<String> {
        if let Some(held) = self.held_by(account) {
            return if self.world.characters.contains_key(&held) && self.may_play(account, &held) {
                vec![held]
            } else {
                Vec::new()
            };
        }
        let played = &self.world.played_character().id;
        self.world
            .characters
            .keys()
            .filter(|c| self.holder(c).is_none())
            .filter(|c| self.sessions.is_empty() || *c != played)
            .filter(|c| self.may_play(account, c))
            .cloned()
            .collect()
    }

    /// Why no character is free to `account`, and whether trying again helps:
    /// its own hold, other accounts' holds, or nothing it may play at all.
    fn none_free(&self, account: &str) -> &'static str {
        if self.held_by(account).is_some() {
            return "No other character is free to this account while it holds one.";
        }
        let played = &self.world.played_character().id;
        let taken =
            |c: &&String| self.holder(c).is_some() || (!self.sessions.is_empty() && *c == played);
        if self
            .world
            .characters
            .keys()
            .filter(taken)
            .any(|c| self.may_play_if_free(account, c))
        {
            "No character is free to this account now: those it may play are held by other \
             accounts. A hold ends a day of world time after its session went away, so trying \
             again later may help."
        } else {
            "No character is free to this account: it may play none of this world's characters, \
             so trying again will not help."
        }
    }

    /// A refused `attach`, which always names what the account may attach to
    /// (W8), the same on every door (F1).
    fn refuse_attach(&mut self, session: SessionId, line: Event) -> Answer {
        let account = self.accounts[&session].account.clone();
        let names = self.attachable(&account);
        let mut line = if names.is_empty() {
            line.text(self.none_free(&account))
        } else {
            line.text("Give attach with one of these characters:")
        };
        for c in names {
            line = line.quoted(format!("{c} ({})", self.name_of(&c)));
        }
        self.answer(session, Status::Refused, vec![line])
    }

    /// `attach`'s built-in part, for an unattached session: the tag test
    /// refuses it to an attached one (W17).
    fn attach(&mut self, session: SessionId, character: Option<&str>) -> Result<Answer, Failure> {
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
        // A takeover of a session still present: the character is never
        // away between them (W8). One whose lapse was committed by the settle
        // above was away, and its leaving shown, so it is seen to return.
        let takeover = self
            .accounts
            .iter()
            .any(|(&id, s)| id != session && !s.lapsed && s.attached.as_deref() == Some(character));
        // #98: an attach that brings the character into a place is a move;
        // past the account's limit it is refused, naming what may be
        // attached (W8), and nothing is done. A takeover is not a move.
        let mover = self.accounts[&session].account.clone();
        if !takeover && !self.may_move(&mover) {
            let line = refusal(Tag::Out, MOVED_TOO_MUCH);
            return Ok(self.refuse_attach(session, line));
        }
        self.commit_with(positions, vec![(character.to_string(), Some(hold))])?;
        if !takeover {
            self.count_move(&mover);
        }

        // Takeover (W8): any other session attached to it is of this account,
        // since the hold is this account's.
        let name = self.name_of(character);
        for (&id, s) in self.accounts.iter_mut() {
            if id != session && s.attached.as_deref() == Some(character) {
                s.attached = None;
                s.lapsed = false;
                s.channels.clear();
                s.queue.push(
                    queue::Scope::Session,
                    notice("Another session of this account has taken over")
                        .quoted(&name)
                        .text("This session is not attached. Give attach to play a character."),
                );
            }
        }
        if let Some(s) = self.accounts.get_mut(&session) {
            s.attached = Some(character.to_string());
            s.lapsed = false;
            s.channels.clear();
        }
        // A character taken over while present was never away, so nobody
        // sees it arrive.
        if !takeover {
            self.tell_arrival(character);
        }
        let mut events = vec![notice("This session is attached to").quoted(&name).text(
            "In character, give look or go. Out of character, give detach or a board tool: \
                 board, read, post, comment, vote or withdraw.",
        )];
        // The player is shown who they are: the character's own description.
        if let Some(c) = self.world.characters.get(character)
            && !c.description.is_empty()
        {
            events.push(notice("You are").text(c.description.clone()));
        }
        events.extend(self.place_events(character));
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
        // Those present are shown it leave, so their lapses come first (W9).
        let here = self.place_of(&character);
        self.settle(Scope::Places(vec![here]))?;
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
            s.channels.clear();
        }
        self.tell_leaving(&character);
        let line = notice("This session is no longer attached to")
            .quoted(self.name_of(&character))
            .text(
                "It is away. This account holds it for a day of world time, and may take no \
                 other character until that hold ends. Give attach with it to play again.",
            );
        Ok(self.answer(session, Status::Done, vec![line]))
    }

    /// The leaving lines of the characters a swap to `world` takes out of
    /// it, made while the old world still names them, with the places they
    /// were in: one for each an account's session plays and whose leaving has
    /// not been shown (W9: the same however it left).
    pub(crate) fn leaving_the_world(
        &self,
        world: &downdelving_content::World,
    ) -> Vec<(String, String, Event)> {
        self.accounts
            .values()
            .filter(|s| !s.lapsed)
            .filter_map(|s| s.attached.as_ref())
            .filter(|c| !world.characters.contains_key(*c))
            .filter_map(|c| {
                let place = self.live.positions.get(c)?.clone();
                Some((place, c.clone(), self.leaving(c)))
            })
            .collect()
    }

    /// Shows the lines [`leaving_the_world`](Self::leaving_the_world) made,
    /// once the swap has committed.
    pub(crate) fn tell_left(&mut self, lines: Vec<(String, String, Event)>) {
        for (place, character, line) in lines {
            self.tell_place(&place, &character, &line);
        }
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
            s.channels.clear();
            s.queue.push(queue::Scope::Session, line);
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

mod mark;

#[cfg(test)]
mod tests;
