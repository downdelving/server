//! The MCP front door: the listener, the switch and the pass (RFD 0012 W2,
//! W5, W7 steps 1 to 3, W21, W22); the tools, their results and `wait` (W7
//! step 4, W10, W12, W15, W16).
//!
//! *On `main` since RFD 0022.* RFD 0012 W1 kept a front door on a branch,
//! run only in a test instance, because RFD 0011 Z6's `doors` job failed any
//! build of `main` that printed a door with no registry entry. RFD 0022
//! admitted this door by its `id`, `mcp-front-door`, in
//! `registry/front-doors.toml` (S1 to S3), so `rfd-check doors` passes its
//! row only while that entry stands and nothing printed is wider than it.
//! RFD 0040 C2 lets the owner's world on the owner's machines serve it.
//!
//! # The switch (W2)
//!
//! Off unless the configuration read at start says `[mcp] door = true`
//! (`crate::config`), which anywhere but a test instance is for a gate RFD
//! alone. It needs the ledger, the terms version and the policy, or the
//! server does not start. When it is on, the milestone's door is not bound
//! in that run (`crate::serve`), so a back-door session never meets a front
//! door's on one character (W8; 0011 Z10). Any project session may turn it
//! off, by removing the setting and restarting the server, and reports it.
//! `doors` prints its row, [`crate::doors::MCP_FRONT_DOOR`], with the
//! setting.
//!
//! # The socket (W5; RFD 0008 I14)
//!
//! `<data>/mcp/mcp.sock`, mode 0600, in a directory of mode 0700, bound by
//! `crate::door::bind` from the row. At each connection the server reads the
//! peer's user from the operating system and closes, unanswered, a
//! connection from any user but its own or the superuser, logging it (as
//! RFD 0011 Z8 asks of back doors and the porter's interface does). So,
//! today, every peer is the server's own user, and all of them count as one
//! "address" for W22's limit on wrong credentials from one address.
//!
//! # The pass (W5, W7 step 2; RFD 0008 I3, I4, I13; RFD 0019 M14)
//!
//! The connection's first line is the pass alone, `ddpass1_` and its
//! base32, ended by `\n` (a `\r` before it is dropped). It is never JSON, so
//! nothing parses it, and it is never logged, echoed, put in an error, an
//! argument, an environment variable or a result: it is read byte by byte
//! from the socket into one buffer, so no buffered reader holds it, hashed
//! with SHA-256 as the porter hashes it (`downdelving_store::passes::
//! pass_hash`), and the buffer is zeroed. Only the hash is kept, for the
//! session's life, to re-check the pass. The zeroing is best effort: the
//! hash function's own state and the kernel's socket buffer are not this
//! module's, and `zeroize` is no dependency of this crate.
//!
//! *Project passes* (RFD 0023 U3; its change to RFD 0008 I14). On a
//! scratch test instance (`serve --test-instance`, `crate::test_instance`)
//! the table also holds project passes, which the server issued at start
//! from hashes the instance's own file declares, never from the porter.
//! Such a pass proves only a local anchor: whoever wrote the file could act
//! as the server's user, up to a day before. Read plainly, I14 would make a
//! door accepting one a back door; RFD 0023 changes I14 so that it does not
//! reach this door accepting a project pass on a test instance, and only
//! there. This door treats a project pass exactly as any other: the same
//! lookup, refusals, limits and log. Nothing here tells the two apart, and
//! the door's row and `doors`'s output are unchanged (J4).
//!
//! *On a served world* (RFD 0022 S5, S6; RFD 0025 K7), plain `serve` binds
//! this door only while K7's setting, `[project_accounts]`, is on, and K7
//! refuses the porter's interface (Q4), so no pass is admitted through it
//! in that run. The project passes are issued at start from the world's
//! pass file (`crate::project_passes`). Plain `serve` still refuses a
//! marked ledger, a marked store and a test instance's own file (U2).
//! [`Front::project_only`] carries the accounts the door may open a session
//! for, set at every start that binds it, plain or `--test-instance`.
//!
//! *Q4 at the door* (RFD 0022 S7.1, Q4). Once a pass line's hash matches
//! a live pass record, the door opens a session only if the record's
//! account is in that set: a project account, `for = "project-sessions"`,
//! whose label has a pass in the pass file (`crate::project_passes::gate`).
//! Any other account, a DID-bound one's or a local one's with no account
//! record, is refused exactly as an unknown pass is: the same [`REFUSED`]
//! bytes, after the same delay from the line, with the same strike against
//! the address and the same count of wrong lines on the connection, and
//! the same close. It is logged `failed`, with the class `not-project`
//! (RFD 0022, Ambiguity 5) and, as for every class, no account or hash.
//! The check is in [`Front::lookup`], so it runs inside the lookup's time
//! window and on every re-check of an open session's pass alike: the pass
//! line and a session's pass are held to one gate. It is a lookup in a set
//! in memory, so it adds nothing a delay could show. Every start that
//! binds the door sets the set, so on plain `serve` no DID-bound pass
//! opens a session through this door. Only this module's tests build a
//! door with none, which checks nothing.
//!
//! The hash is looked up in the run's one live-pass table,
//! [`crate::interface::SharedEnrolment`], the table the porter's interface
//! admits to and revokes from (M14), so a revocation through the interface
//! is seen at the next lookup. That table's lock is a `std` mutex the
//! interface holds across the ledger's fsyncs, so every lookup here runs in
//! `spawn_blocking`, never on the runtime's one thread (obligation from the
//! review of server #39).
//!
//! *Every failure is answered alike* (I13; W7 step 2): unknown, expired,
//! revoked, a line too long to be a pass, a line that is not UTF-8. Each
//! gets the same bytes, [`REFUSED`], sent [`FAILURE_DELAY`] after the line
//! was read, whatever the lookup took (up to that delay: a lookup stalled
//! longer than it, behind a ledger write, shows). The class is logged for
//! the operator (`downdelving_store::passes`: "The refusal's class is for
//! the operator's log"); the line never is. A wrong line may be followed by
//! another on the same connection; the third closes it (W22). One case
//! differs, by necessity: a line longer than any pass closes the connection
//! after its answer, since the rest of it is never read, and that says
//! nothing about any pass.
//!
//! A right pass is answered with nothing: the client goes on to
//! `initialize`. Past ten wrong lines in an hour, from any peer, every
//! answer to the pass line waits [`SLOWED_DELAY`], a right one's included
//! (W22).
//!
//! # Opening (W7 step 3) and the session
//!
//! A proved account asks the world loop to open a session for it
//! (`WorldHandle::open_for_with`), giving the terms version its pass
//! carries and the version in force. Past capacity, or past the account's
//! own four (W22, 0013's handoff; `downdelving_core::session`), the loop
//! refuses and changes nothing, and the door sends its refusal and closes
//! (F5). The session opens unattached.
//!
//! *W7 step 4.* What an opening session is told, in the server's voice, the
//! loop queues for it: an older terms version (RFD 0008 I10), a pass of its
//! account found in the clear (W12, below), its state (W17) and the table's
//! command names (W10). Before `initialize` there is no channel for it, so
//! it comes with the session's first call, and `initialize`'s instructions
//! say to call `wait` with a timeout of 0 first (plan conflict 7). Nothing
//! is sent but events (W14).
//!
//! # The tools (W10, W15, W16)
//!
//! `tools/list` gives one tool for each command of `core`'s table and
//! `wait`, with their typed arguments and limits, the same for every session
//! (`crate::mcp::table_tool_definitions`). Closing the connection is `quit`.
//! A `tools/call` is taken apart against the table (`crate::mcp::
//! parse_table_call`): a name no tool has, or arguments outside the table's
//! types and limits, are refused by the door with a refusal in the server's
//! voice that says what may be given, and nothing reaches the world.
//! Otherwise the command goes to the loop by W10's one path.
//!
//! *A result.* `content` is the text a text door would send: the events
//! queued for the session before the command, then the command's own, in
//! the loop's order, rendered by `core`'s one renderer. `structuredContent`
//! holds the same events as fields (kind, tag, voice, a character's name,
//! and the text's parts, each marked `quoted` or not, stripped of control
//! characters as the renderer strips them) and an `outcome`: `done`,
//! `refused` or `failed`. It holds no identifier, count or time (F1): no
//! number at all. `isError` is true only for `failed`, which is a failure
//! outside play (the store, or the loop stopped), told in fixed words that
//! carry nothing of the failure's own text.
//!
//! *`wait`* goes to `WorldHandle::wait`, which sends the loop one request
//! and then sleeps here, in the door, on the session's own queue, with
//! `tokio::time::sleep` as its timer, never in the loop (W16). While it
//! sleeps the door also watches the pass, as it does between requests, and
//! the server's stop: a pass no longer live ends the wait and the session
//! with [`ENDED`] (I4), a stop ends them with [`STOPPED`], and a client
//! that closes the connection ends them at once (W7: "A connection lost
//! after step 3 closes the session"), so it holds no session, and no
//! place under the capacity or its account's four, for the rest of the
//! timeout. A future
//! suspension (RFD 0009 Y14) that sets `play` aside must end a wait in
//! flight too, "with the reason" (W16): when that record exists, the door
//! watches it here as it watches the pass. The watch point is `call`'s
//! `select!` on the pass's lapse (`pass_lapses`, which re-reads the run's
//! one live-pass table every [`RECHECK`]): a pass revoked in that table
//! mid-`wait`, by the interface or by W12, ends the wait with [`ENDED`],
//! and a Y14 record would join that watch (RFD 0022 S7.1; Ambiguity 11:
//! no suspension code yet). K7's restart ends a wait otherwise: the stop
//! ends it with [`STOPPED`], and the start after it revokes the pass.
//!
//! Requests are taken *one at a time* (W5, W16): a request is read only once
//! the previous one is answered, which `WorldHandle::request` and `wait`
//! rely on (a concurrent wait and request on one session could duplicate
//! events; obligation from the review of server #38). And the door cancels
//! nothing in flight but a `wait`: a command once handed to the loop is
//! awaited to its answer, even past a stop or a pass that lapses, since a
//! dropped command loses its own events (obligation from the same review).
//!
//! # A pass where none was asked for (W12; RFD 0008 G4; RFD 0019 M14)
//!
//! Every message after the pass line, whatever it is (a request, a
//! notification, one past the rate or the size limit), and whatever a
//! closing refusal drains after it, is read for the pass prefix `ddpass1_`
//! before anything else is done with it, without regard to case: in its
//! bytes as sent; in those bytes with JSON's escapes read, so that a line
//! that is not JSON cannot hide it with one; and in every string of each
//! of its lines once read as JSON. A cheap test on the runtime's thread
//! rules most messages out; any other is read off it, in time linear in
//! its length (`Front::scan`). One that holds the prefix is refused with
//! [`HELD_A_PASS`], which repeats nothing of it (not even its id, if the id
//! holds the prefix), is shown to nobody else, and is logged nowhere: no
//! line of `door.log` says it came, not even a limit it reached. What
//! follows the prefix, as written and lowercased, is hashed, and each hash
//! is revoked through the run's one live-pass table (`Enrolment::
//! revoke_pass`, a ledger record, M14), at once. If the project issued it,
//! live, expired or already revoked (G4: "tells its account either way"),
//! its account is told at its next opening (W7 step 4), by a notice the
//! world loop keeps in the store under the account identifier alone: never
//! a DID, the pass, its hash or the message (`WorldHandle::pass_found`). If
//! the session's own pass was the one found, the session ends at once (I4).
//!
//! The answer waits the one fixed delay from the message ([`FAILURE_DELAY`]),
//! so that its time does not tell a live pass, whose revocation writes the
//! ledger, from one that writes nothing (a revocation slower than the delay
//! shows, as a slow lookup does at the pass line). The message counts
//! toward the session's rate (W22) once it has been revoked: the
//! revocation is never held back by the rate, and the delay bounds such
//! messages to one a delay on a connection.
//!
//! The message's buffer, and every copy the reading makes of it, is zeroed;
//! best effort, as for the pass line: the strings `serde_json` builds while
//! reading it, and a reply id taken from it, are freed unzeroed.
//!
//! One thing is said on standard error, in fixed words: that a pass was
//! found and the ledger refused its revocation, so that it is refused only
//! until the server restarts (`downdelving_store::passes`). The operator
//! must know that, and it says nothing of which pass or account.
//!
//! *Every request re-checks the pass* (RFD 0008 I4: "Expiry and revocation
//! end sessions and take nothing else"), and so does a watch every
//! [`RECHECK`] while the connection is idle. A pass no longer live ends the
//! session: the door says so in words that do not say why (expired and
//! revoked alike), closes the session in the world, where the character is
//! away and still held (F5; 0006 P33), and closes the connection.
//!
//! # Limits (W22)
//!
//! Before anything is read (W7 step 1): at most [`MAX_UNPROVED`]
//! connections that have not proved an account; a further one is told so,
//! and closed. Then [`PRESENT_TIME`] to present a pass; [`WRONG_PER_CONNECTION`]
//! wrong lines and the connection is closed; past [`WRONG_PER_ADDRESS`] in
//! [`ADDRESS_WINDOW`], each answer to the pass line waits [`SLOWED_DELAY`].
//! Once open: a message is at most [`MAX_MESSAGE`] bytes, and a longer one
//! is refused and the connection closed; at most [`PER_SECOND`] requests in
//! any second and [`PER_MINUTE`] in any minute, each further one refused,
//! having done nothing. Reaching a limit refuses or delays, and takes
//! nothing (F5). The log keeps a run of refusals by the rate as two lines,
//! not one a refusal ([`Refusals`]; server #96).
//!
//! *Only a connection's first line counts toward the hourly tally.* A
//! client that presents a stale pass and then, without waiting, sends
//! `initialize` has given two wrong lines on its connection, but one
//! attempt: so the per-connection limit counts every wrong line, and the
//! address's tally only the first line of each connection.
//!
//! *What the limits cost, and why that is accepted* (RFD 0019 M18: the
//! server's user and the superuser are trusted, and nothing here defends
//! against them). Every peer counts as one address, so ten wrong first
//! lines in an hour from any process of the server's user make every
//! answer to the owner's own pass wait [`SLOWED_DELAY`] for the rest of
//! that hour; and [`MAX_UNPROVED`] idle connections from such a process
//! fill the cap of unproved connections, each for up to [`PRESENT_TIME`],
//! during which every other connection is refused. Only the server's own
//! user or the superuser can connect at all (the socket's modes and the
//! peer check), and either can already stop the server, so this locks out
//! nobody who could not do worse; it fails closed.
//!
//! *Closing with an answer.* A refusal that closes the connection writes
//! its line, shuts the writing side, then reads and discards whatever the
//! client had already sent, up to [`MAX_MESSAGE`] bytes and for at most
//! [`CLOSE_DRAIN`], before the socket is dropped. A socket closed with
//! unread data is reset, and on Linux a reset can make the client lose the
//! answer it had not read yet; a client sends its pass and `initialize`
//! together, so there is often unread data. What is discarded is parsed
//! and logged nowhere.
//!
//! # The log (W21; RFD 0011 Z11)
//!
//! `<data>/door.log`, mode 0600, apart from the use log, never published,
//! kept [`LOG_KEPT`]: older lines are dropped when the log is opened, and
//! again whenever its oldest line is a day past that. One JSON object a
//! line. Logged: each connection, with the door and the time; each failed
//! attempt, with its class; each session's opening and close, with the
//! account identifier and, for a project account, its label (RFD 0025
//! K8.1: "a door's log names its label"); each request's method, if it is
//! one this door answers, or `unmatched`, and its outcome, and for a
//! `tools/call` the command's name from the table, or `unmatched`; each
//! limit reached, but a run of refusals by the request rate as its first
//! refusal and then one line with the count and the times of the rest
//! ([`Refusals`]). Never logged: a pass, or any line read where a pass was
//! asked for; a message W12 refuses, nor that one came; a request's line,
//! words or arguments; the text of any event; a DID or a handle; an
//! address (none exists on a Unix socket). A line that cannot be written is said on standard error
//! and the connection goes on, as with the porter's interface. A line is
//! written on the runtime's thread, unsynced, as the interface's log is; the
//! prune, at most about once a day, rewrites and syncs the file there too,
//! a stall of the door for as long as that takes, which is accepted for a
//! log of 30 days of a test instance's connections. RFD 0011's
//! use log and its K3 bind back doors, and this is not one.

use std::collections::{HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::future::Future;
use std::io::{BufRead, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use downdelving_content::nofollow;
use downdelving_core::event::{Event, Kind, Voice, render, strip};
use downdelving_core::session::{Answer, AtOpening, Opening, Status, Terms};
use downdelving_core::table::{self, Row, Tag};
use downdelving_core::{SessionId, WorldHandle};
use downdelving_store::enrolment::Enrolment;
use downdelving_store::passes::{Lookup, Refusal, pass_hash};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::door::stopping;
use crate::doors::{Door, MCP_FRONT_DOOR};
use crate::mcp::{self, Incoming, Method, TableCall, TableCallError};
use crate::project_passes::Gate;
use crate::uselog::{sync_dir, utc_timestamp};

/// The door's log's name in the data directory (W21).
pub const DOOR_LOG: &str = "door.log";

/// How long the log keeps a line: 30 days (W21).
pub const LOG_KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The longest message once a session is open: 64 KiB (W22), above the
/// longest command.
pub const MAX_MESSAGE: usize = 64 * 1024;

/// The longest pass line, its `\n` included: a pass is 60 bytes (M14), so
/// this is room and no more. A longer line is no pass.
pub const MAX_PASS_LINE: usize = 128;

/// Time to present a pass, from the connection's acceptance (W22).
pub const PRESENT_TIME: Duration = Duration::from_secs(60);

/// Wrong pass lines on one connection before it is closed (W22).
pub const WRONG_PER_CONNECTION: usize = 3;

/// Wrong pass lines from one address after which every answer to it waits
/// [`SLOWED_DELAY`] (W22).
pub const WRONG_PER_ADDRESS: usize = 10;

/// The window [`WRONG_PER_ADDRESS`] is counted over (W22: "in an hour").
pub const ADDRESS_WINDOW: Duration = Duration::from_secs(60 * 60);

/// The one delay before every failure's answer: 1 second, a guess (plan B1).
pub const FAILURE_DELAY: Duration = Duration::from_secs(1);

/// The delay before every answer to a slowed address (W22).
pub const SLOWED_DELAY: Duration = Duration::from_secs(5);

/// Connections that have not yet proved an account (W22: 32 for each door).
pub const MAX_UNPROVED: usize = 32;

/// Requests from one session in any second, and in any minute, `wait`
/// included (W22).
pub const PER_SECOND: usize = 5;
pub const PER_MINUTE: usize = 60;

/// How often an idle session's pass is re-checked: 60 seconds, a guess.
pub const RECHECK: Duration = Duration::from_secs(60);

/// How long a closing refusal reads and discards what the client had sent
/// (see "Closing with an answer" above).
pub const CLOSE_DRAIN: Duration = Duration::from_secs(1);

/// The JSON-RPC error code of every refusal this door sends.
pub const REFUSAL_CODE: i64 = -32001;

/// The answer to every failed pass line, whatever failed (I13): fixed
/// bytes, ending in `\n`, holding nothing of the line. Its last sentence,
/// as [`ENDED`]'s and [`HELD_A_PASS`]'s, is true of every session alike: a
/// project pass comes from whoever runs the instance or world, not from a
/// sign-in (server #55; RFD 0022 S7.1, Ambiguity 7).
pub const REFUSED: &str = concat!(
    r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32001,"message":"#,
    r#""That was not a live pass, and nothing was done. Send a live pass alone on the first line; a new pass comes only from whoever issued this one.""#,
    "}}\n"
);

/// What a connection is told past [`MAX_UNPROVED`] (W7 step 1).
pub const BUSY: &str = "Too many connections are waiting to present a pass, and nothing was done. Connect again in a moment.";

/// What a session is told when its pass is no longer live (I4). The words
/// do not say whether it expired or was revoked (I13).
pub const ENDED: &str = "This session has ended, because its pass is no longer live. Nothing else changed: its character, if any, is away and still held. A new pass comes only from whoever issued this one.";

/// What a request past [`PER_SECOND`] or [`PER_MINUTE`] is told (W22).
pub const TOO_MANY: &str = "Too many requests: at most 5 in any second and 60 in any minute. Nothing was done; send it again in a moment.";

/// What a message past [`MAX_MESSAGE`] is told, before the connection
/// closes (W22).
pub const TOO_LONG: &str =
    "A message may be at most 65536 bytes, and nothing was done. The connection is closing.";

/// What a request for a method this door does not answer is told. It does
/// not repeat the method (W12, W21: a line's words go nowhere).
pub const UNMATCHED: &str =
    "This door answers initialize, ping, tools/list and tools/call only, and nothing was done.";

/// The pass prefix (RFD 0008 I4; RFD 0019 M14), which W12 refuses anywhere
/// but where a door asked for a pass.
pub const PASS_PREFIX: &str = "ddpass1_";

/// What a message holding [`PASS_PREFIX`] is told (W12). It says the same
/// whether a pass was live, and repeats nothing of the message.
pub const HELD_A_PASS: &str = "That message held the beginning of a pass, and nothing was done with it. A pass is sent only alone, on a connection's first line; anywhere else it is refused, and a live one is revoked at once. A new pass comes only from whoever issued this one.";

/// What a session is told when the server stops while it waits (W16: a
/// wait ends "when the session ends, with the reason").
pub const STOPPED: &str = "The server is stopping, so this session has ended. Nothing else changed: its character, if any, is away and still held.";

/// The words of a `failed` result (W15): fixed, so that nothing of a
/// failure's own text, which may name a session, reaches a result.
pub const FAILED: &str = "The world could not carry that out, for a reason outside play, and nothing changed. Try again later.";

/// What a line that is not one JSON-RPC message is told.
pub const NOT_A_MESSAGE: &str =
    "That line is not one JSON-RPC request, and nothing was done. Send one JSON object a line.";

/// What a session is told when the world cannot open it.
pub const NOT_OPENED: &str =
    "The world could not open a session, and nothing changed. Connect again later.";

/// The door's limits and delays: the constants above, and in tests shorter
/// delays, so that no test waits a real second for each failure.
#[derive(Debug, Clone)]
pub struct Limits {
    pub present: Duration,
    pub failure_delay: Duration,
    pub slowed_delay: Duration,
    pub recheck: Duration,
    pub max_unproved: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            present: PRESENT_TIME,
            failure_delay: FAILURE_DELAY,
            slowed_delay: SLOWED_DELAY,
            recheck: RECHECK,
            max_unproved: MAX_UNPROVED,
        }
    }
}

/// A live pass, as the door holds it for a session: the account it proves,
/// and the terms version it carries (RFD 0008 I10, for W7 step 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proved {
    pub account: String,
    pub terms: String,
}

/// What revoking a pass found in the clear came to (W12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The account of the pass record, if the project issued it, live,
    /// expired or revoked: the one to tell (RFD 0008 G4: "tells its account
    /// either way"; RFD 0019 M14).
    pub account: Option<String>,
    /// Whether the ledger took the revocation, or had nothing to write; if
    /// not, the pass is refused only until the server restarts.
    pub recorded: bool,
}

/// What the door needs of the live-pass table: one lookup by hash, answered
/// with the account, or the refusal's class for the log; and the revocation
/// of a pass found in the clear (W12). The run's
/// [`crate::interface::SharedEnrolment`] is the only implementation outside
/// tests. Called only from `spawn_blocking` (see the module's
/// documentation).
pub trait Passes: Send + Sync + 'static {
    fn live(&self, hash: &str, now: u64) -> Result<Proved, &'static str>;

    /// Revokes the pass whose hash is `hash` at `now`, if a pass record has
    /// it, expired or not (RFD 0008 G4: "revokes it at once if the project
    /// issued it"; `downdelving_store::passes`), and says whose it was,
    /// whatever its state. A hash no record has changes nothing.
    fn found(&self, hash: &str, now: u64) -> Found;
}

impl Passes for Mutex<Enrolment> {
    /// A poisoned lock refuses every pass (as `SharedEnrolment` says a door
    /// must): it fails closed rather than read a table another holder left
    /// half-changed.
    fn live(&self, hash: &str, now: u64) -> Result<Proved, &'static str> {
        let Ok(table) = self.lock() else {
            return Err("unavailable");
        };
        classify(table.lookup_hash(hash, now))
    }

    /// Through `Enrolment::revoke_pass`, the interface's `revoke-pass` (RFD
    /// 0019 M11, M14): one ledger record, and nothing of the account kept
    /// here. A poisoned lock revokes nothing, and every pass is refused
    /// while it lasts.
    fn found(&self, hash: &str, now: u64) -> Found {
        let Ok(mut table) = self.lock() else {
            return Found {
                account: None,
                recorded: false,
            };
        };
        // Whatever the pass's state: G4 "tells its account either way".
        let account = table.account_of_hash(hash).map(str::to_string);
        let recorded = table.revoke_pass(now, hash).is_ok();
        Found { account, recorded }
    }
}

/// The class logged for a live pass whose account is not in the gate set
/// (RFD 0022 S7.1, Q4 at the door; Ambiguity 5): `failed`, as every pass
/// failure, never `refused`, and with no account.
pub const NOT_PROJECT: &str = "not-project";

/// A lookup, as the door answers it.
pub fn classify(lookup: Lookup) -> Result<Proved, &'static str> {
    match lookup {
        Lookup::Live(p) => Ok(Proved {
            account: p.account,
            terms: p.terms,
        }),
        Lookup::Refused(Refusal::Unknown) => Err("unknown"),
        Lookup::Refused(Refusal::Expired) => Err("expired"),
        Lookup::Refused(Refusal::Revoked) => Err("revoked"),
    }
}

/// Seconds since the Unix epoch, by the server's clock (RFD 0006 P22),
/// against which a pass's expiry is read.
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Wrong pass lines from the one address (all peers, see the module's
/// documentation), within [`ADDRESS_WINDOW`].
#[derive(Debug, Default)]
pub struct Strikes {
    at: VecDeque<Instant>,
}

impl Strikes {
    fn forget_before(&mut self, now: Instant) {
        while self
            .at
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= ADDRESS_WINDOW)
        {
            self.at.pop_front();
        }
    }

    /// Whether answers to the address are slowed at `now`: it has given
    /// [`WRONG_PER_ADDRESS`] wrong lines within the window.
    pub fn slowed(&mut self, now: Instant) -> bool {
        self.forget_before(now);
        self.at.len() >= WRONG_PER_ADDRESS
    }

    /// Counts a wrong line at `now`.
    pub fn strike(&mut self, now: Instant) {
        self.forget_before(now);
        self.at.push_back(now);
    }
}

/// One session's requests within the last minute (W22).
#[derive(Debug, Default)]
pub struct Rate {
    at: VecDeque<Instant>,
}

impl Rate {
    /// Counts a request at `now` and says yes, or says no and counts
    /// nothing: at most [`PER_SECOND`] in any second and [`PER_MINUTE`] in
    /// any minute.
    pub fn admit(&mut self, now: Instant) -> bool {
        let minute = Duration::from_secs(60);
        let second = Duration::from_secs(1);
        while self
            .at
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= minute)
        {
            self.at.pop_front();
        }
        let in_second = self
            .at
            .iter()
            .rev()
            .take_while(|t| now.saturating_duration_since(**t) < second)
            .count();
        if self.at.len() >= PER_MINUTE || in_second >= PER_SECOND {
            return false;
        }
        self.at.push_back(now);
        true
    }
}

/// A session's run of requests refused by its rate (W22), as the log
/// keeps it (server #96). The first refusal of a run is logged as it
/// happens, `{"limit":"requests"}`, so the log says at once that the limit
/// was reached. Those after it, until a request is next admitted, are only
/// counted here; when the run ends, by an admitted request or by the
/// session's end, whatever ended it, one more line says how many there were
/// and when the first and last of them came: `{"limit":"requests",
/// "repeated":K,"first":..,"last":..}`. So a flood of refusals on one
/// session writes two lines a run, not one a refusal, and a run ends only
/// when the rate admits a request, which it does at most [`PER_MINUTE`]
/// times a minute, each admitted request writing its own line already.
/// Nothing is refused or admitted differently: this changes the log alone.
#[derive(Debug, Default)]
pub struct Refusals {
    /// Refusals in the run after its first, not yet logged.
    repeated: u64,
    /// When the first and last of them came, as the log writes a time.
    first: Option<String>,
    last: Option<String>,
    /// Whether a run is under way: its first refusal is logged.
    running: bool,
}

impl Refusals {
    /// Counts a refusal at `now`. True if it is the first of a run, to be
    /// logged as it happens; false if only counted.
    pub fn refused(&mut self, now: SystemTime) -> bool {
        if !self.running {
            self.running = true;
            return true;
        }
        let at = utc_timestamp(now);
        self.first.get_or_insert_with(|| at.clone());
        self.last = Some(at);
        self.repeated += 1;
        false
    }

    /// Ends the run, if any: the fields of the line that says what was only
    /// counted, if anything was.
    pub fn end(&mut self) -> Option<Value> {
        let run = std::mem::take(self);
        (run.repeated > 0).then(|| {
            json!({
                "limit": "requests",
                "repeated": run.repeated,
                "first": run.first,
                "last": run.last,
            })
        })
    }
}

/// The door's log (W21): `<data>/door.log`.
pub struct DoorLog {
    path: PathBuf,
    inner: Mutex<LogFile>,
}

struct LogFile {
    file: File,
    /// The oldest line's time, seconds since the Unix epoch, if any.
    oldest: Option<u64>,
}

/// Opens `path` for appending, owner-only, without following a link, and
/// refuses anything but a regular file (as the use log and the interface's
/// log do).
fn open_append(path: &Path) -> Result<File, String> {
    let shown = path.display();
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(nofollow::NOFOLLOW | nofollow::NONBLOCK)
        .open(path)
        .map_err(|e| format!("cannot open {shown} (a link there is refused): {e}"))?;
    let m = file
        .metadata()
        .map_err(|e| format!("cannot inspect {shown}: {e}"))?;
    if !m.is_file() {
        return Err(format!(
            "{shown} exists and is not a regular file; move it aside and start again"
        ));
    }
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .map_err(|e| format!("cannot set the mode of {shown}: {e}"))?;
    Ok(file)
}

/// A line's time, if it is a line this log wrote.
fn line_time(line: &str) -> Option<u64> {
    serde_json::from_str::<Value>(line)
        .ok()?
        .get("at")?
        .as_u64()
}

impl DoorLog {
    /// Opens the log in the data directory, dropping lines older than
    /// [`LOG_KEPT`].
    pub fn open(data: &Path) -> Result<DoorLog, String> {
        DoorLog::open_at(data, unix_now())
    }

    fn open_at(data: &Path, now: u64) -> Result<DoorLog, String> {
        let path = data.join(DOOR_LOG);
        let file = open_append(&path)?;
        let log = DoorLog {
            path,
            inner: Mutex::new(LogFile { file, oldest: None }),
        };
        {
            let mut inner = log.inner.lock().map_err(|_| "poisoned".to_string())?;
            log.prune(&mut inner, now)?;
        }
        Ok(log)
    }

    /// Rewrites the log without its lines older than [`LOG_KEPT`] at `now`,
    /// then reopens it. A line it cannot read a time from is dropped with
    /// them: only a line torn by a crash is such a line. The new file is
    /// written beside the old, synced, and renamed over it, so a crash
    /// leaves one or the other.
    fn prune(&self, inner: &mut LogFile, now: u64) -> Result<(), String> {
        let shown = self.path.display();
        let cut = now.saturating_sub(LOG_KEPT.as_secs());
        let file = File::open(&self.path).map_err(|e| format!("cannot read {shown}: {e}"))?;
        let mut kept = String::new();
        let mut oldest = None;
        let mut dropped = false;
        for line in std::io::BufReader::new(file).lines() {
            let line = line.map_err(|e| format!("cannot read {shown}: {e}"))?;
            match line_time(&line) {
                Some(t) if t >= cut => {
                    oldest = Some(oldest.map_or(t, |o: u64| o.min(t)));
                    kept.push_str(&line);
                    kept.push('\n');
                }
                _ => dropped = true,
            }
        }
        if dropped {
            let new = self.path.with_extension("log.new");
            let _ = fs::remove_file(&new);
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(nofollow::NOFOLLOW)
                .open(&new)
                .map_err(|e| format!("cannot write {}: {e}", new.display()))?;
            f.write_all(kept.as_bytes())
                .and_then(|()| f.sync_all())
                .map_err(|e| format!("cannot write {}: {e}", new.display()))?;
            fs::rename(&new, &self.path).map_err(|e| format!("cannot replace {shown}: {e}"))?;
            if let Some(dir) = self.path.parent() {
                let _ = sync_dir(dir);
            }
            inner.file = open_append(&self.path)?;
        }
        inner.oldest = oldest;
        Ok(())
    }

    /// Appends `record` with the time. A failure is said on standard error.
    pub fn write(&self, record: Value) {
        self.write_at(record, unix_now());
    }

    fn write_at(&self, mut record: Value, now: u64) {
        record["at"] = json!(now);
        record["time"] = json!(utc_timestamp(UNIX_EPOCH + Duration::from_secs(now)));
        let mut line = record.to_string();
        line.push('\n');
        let written = match self.inner.lock() {
            Ok(mut inner) => {
                let due = inner
                    .oldest
                    .is_some_and(|o| now.saturating_sub(o) > LOG_KEPT.as_secs() + 86_400);
                let pruned = if due {
                    self.prune(&mut inner, now)
                } else {
                    Ok(())
                };
                if inner.oldest.is_none() {
                    inner.oldest = Some(now);
                }
                pruned.and(
                    inner
                        .file
                        .write_all(line.as_bytes())
                        .map_err(|e| e.to_string()),
                )
            }
            Err(_) => Err("the log's lock is poisoned".to_string()),
        };
        if let Err(e) = written {
            eprintln!("downdelving: the front door's log could not be written: {e}");
        }
    }
}

/// What every connection to the front door shares.
pub struct Front {
    pub door: &'static Door,
    pub passes: Arc<dyn Passes>,
    pub log: DoorLog,
    pub limits: Limits,
    /// The server's own user, read from the socket it bound.
    pub own_uid: u32,
    /// The terms version in force (RFD 0019 M13), for W7 step 4.
    pub terms: String,
    /// The gate set (RFD 0022 Q4, S6, S7.1): the project accounts a session
    /// may open for, each with its label, by `crate::project_passes::gate`.
    /// `serve` sets it at every start that binds the door, plain or
    /// `--test-instance`; [`Front::lookup`] refuses every other account as
    /// an unknown pass ("Q4 at the door" in the module's documentation),
    /// and the log names each one's label (RFD 0025 K8.1). `None`, which
    /// only this module's tests give, checks nothing and names no label.
    pub project_only: Option<Gate>,
    unproved: AtomicUsize,
    strikes: Mutex<Strikes>,
    connections: AtomicU64,
}

impl Front {
    pub fn new(
        passes: Arc<dyn Passes>,
        log: DoorLog,
        own_uid: u32,
        terms: &str,
        limits: Limits,
        project_only: Option<Gate>,
    ) -> Front {
        Front {
            door: &MCP_FRONT_DOOR,
            passes,
            log,
            limits,
            own_uid,
            terms: terms.to_string(),
            project_only,
            unproved: AtomicUsize::new(0),
            strikes: Mutex::new(Strikes::default()),
            connections: AtomicU64::new(0),
        }
    }

    /// The log's fields for `account`: its identifier, and its label if it
    /// is a project account of the gate set (RFD 0025 K8.1: "a door's log
    /// names its label"). Never a pass, a hash or a DID.
    fn who(&self, account: &str) -> Value {
        match self.project_only.as_ref().and_then(|g| g.get(account)) {
            Some(label) => json!({ "account": account, "label": label }),
            None => json!({ "account": account }),
        }
    }

    fn record(&self, connection: u64, event: &str, mut fields: Value) {
        fields["event"] = json!(event);
        fields["door"] = json!(self.door.id);
        fields["connection"] = json!(connection);
        self.log.write(fields);
    }

    /// Whether answers are slowed now; a poisoned count slows them (fails
    /// closed).
    fn slowed(&self, now: Instant) -> bool {
        self.strikes.lock().map_or(true, |mut s| s.slowed(now))
    }

    fn strike(&self, now: Instant) {
        if let Ok(mut s) = self.strikes.lock() {
            s.strike(now);
        }
    }

    /// Looks `hash` up, off the runtime's thread, and holds the account it
    /// proves to the gate set (RFD 0022 Q4 at the door): one outside it is
    /// [`NOT_PROJECT`], a failure like any other. Both the pass line and
    /// every re-check of a session's pass come here.
    async fn lookup(&self, hash: String) -> Result<Proved, &'static str> {
        let passes = self.passes.clone();
        tokio::task::spawn_blocking(move || passes.live(&hash, unix_now()))
            .await
            .unwrap_or(Err("unavailable"))
            .and_then(|proved| self.gate(proved))
    }

    /// The gate (RFD 0022 Q4, S7.1): `proved` if its account is in
    /// [`Front::project_only`], or no set is given; [`NOT_PROJECT`]
    /// otherwise. A lookup in memory, with nothing to tell by its time.
    fn gate(&self, proved: Proved) -> Result<Proved, &'static str> {
        match &self.project_only {
            Some(accounts) if !accounts.contains_key(&proved.account) => Err(NOT_PROJECT),
            _ => Ok(proved),
        }
    }

    /// W12's reading of `message`, sent or drained: `None` if it holds no
    /// pass prefix; otherwise every candidate in it is revoked, and each
    /// account whose pass it was is told at its next opening, before this
    /// returns `Some` with the reply id the message gets, if it gets one
    /// ([`held_reply_id`]). The message is zeroed if it held the prefix,
    /// and given back untouched otherwise. Reading it is linear in its
    /// length, and off the runtime's thread whenever the cheap test on it
    /// ([`might_hold_a_pass`]) cannot rule a pass out.
    async fn scan(&self, world: &WorldHandle, message: &mut Vec<u8>) -> Option<Option<Value>> {
        if !might_hold_a_pass(message) {
            return None;
        }
        let taken = std::mem::take(message);
        let (mut taken, found) = tokio::task::spawn_blocking(move || {
            let found = pass_candidates(&taken).map(|h| (h, held_reply_id(&taken)));
            (taken, found)
        })
        .await
        .unwrap_or_else(|_| (Vec::new(), None));
        let Some((hashes, reply)) = found else {
            *message = taken;
            return None;
        };
        wipe(&mut taken);
        self.revoke_found(world, hashes).await;
        Some(reply)
    }

    /// Revokes each of `hashes` (W12), off the runtime's thread, and tells
    /// the world loop to keep a notice for each account whose pass it was,
    /// in whatever state. Logs nothing; see the module's documentation for
    /// the one thing said on standard error.
    async fn revoke_found(&self, world: &WorldHandle, hashes: Vec<String>) {
        let passes = self.passes.clone();
        let found = tokio::task::spawn_blocking(move || {
            let now = unix_now();
            hashes
                .iter()
                .map(|h| passes.found(h, now))
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        for f in found {
            let Some(account) = f.account else {
                continue;
            };
            if !f.recorded {
                eprintln!(
                    "downdelving: the front door found a pass in the clear and the ledger refused its revocation; it is refused until the server restarts, and must be revoked again after it"
                );
            }
            if world.pass_found(&account).await.is_err() {
                eprintln!(
                    "downdelving: the front door found a pass in the clear and revoked it, but the store refused the notice to its account"
                );
            }
        }
    }
}

/// Counts a connection as unproved while it lives, or until it is proved.
struct Unproved<'a>(&'a AtomicUsize);

impl Drop for Unproved<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A JSON-RPC error line from this door.
fn refusal_line(id: Value, message: &str) -> String {
    let mut line = mcp::error(id, REFUSAL_CODE, message).to_string();
    line.push('\n');
    line
}

/// Sends `bytes`, the last line of a connection, and closes it so that the
/// client gets them (see "Closing with an answer" in the module's
/// documentation): shuts the writing side, then reads what the client had
/// sent, capped and timed, and returns, which drops the socket. What is
/// read is answered and logged nowhere. Once the pass line is behind it
/// (`scan`, the door and the world), it is first read for a pass, as any
/// message is (W12): a pass the client sent just before the close is
/// revoked all the same. Before then it is where a pass was asked for, and
/// is only discarded.
async fn refuse_and_close<R: AsyncRead + Unpin>(
    read: &mut R,
    write: &mut OwnedWriteHalf,
    bytes: &[u8],
    scan: Option<(&Front, &WorldHandle)>,
) {
    let _ = write.write_all(bytes).await;
    let _ = write.shutdown().await;
    let mut capped = read.take(MAX_MESSAGE as u64);
    let mut drained = Vec::new();
    let _ = tokio::time::timeout(CLOSE_DRAIN, capped.read_to_end(&mut drained)).await;
    if let Some((front, world)) = scan {
        let _ = front.scan(world, &mut drained).await;
    }
    wipe(&mut drained);
}

/// Zeroes a buffer that held a pass line (best effort, see the module's
/// documentation).
fn wipe(buf: &mut [u8]) {
    buf.fill(0);
    std::hint::black_box(&*buf);
}

/// Sleeps until `until`, or returns false at once if the server stops.
async fn pause(until: Instant, stop: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        biased;
        () = stopping(stop) => false,
        () = tokio::time::sleep_until(until) => true,
    }
}

/// How reading a pass line ended.
enum PassLine {
    /// A line, at most [`MAX_PASS_LINE`] bytes with its `\n`, which is
    /// dropped (and a `\r` before it).
    Line,
    /// Longer than any pass: the rest is not read.
    TooLong,
    /// The connection closed, or failed, before a line.
    Closed,
}

/// Reads one pass line into `buf`, byte by byte from the socket, so that no
/// buffered reader holds the pass or reads past it.
async fn read_pass_line(read: &mut OwnedReadHalf, buf: &mut Vec<u8>) -> PassLine {
    let mut byte = [0u8; 1];
    let line = loop {
        match read.read(&mut byte).await {
            Ok(0) | Err(_) if buf.is_empty() => break PassLine::Closed,
            // A last line without its `\n` is still a line.
            Ok(0) | Err(_) => break PassLine::Line,
            Ok(_) if byte[0] == b'\n' => {
                if buf.last() == Some(&b'\r') {
                    buf.pop();
                }
                break PassLine::Line;
            }
            Ok(_) => {
                buf.push(byte[0]);
                if buf.len() >= MAX_PASS_LINE {
                    break PassLine::TooLong;
                }
            }
        }
    };
    wipe(&mut byte);
    line
}

/// Serves one connection to the front door: W7's steps 1 to 3, then the
/// session's requests, one at a time, until the client closes it, its pass
/// is no longer live, or the server stops.
pub async fn serve_connection(
    stream: UnixStream,
    front: Arc<Front>,
    world: WorldHandle,
    mut stop: watch::Receiver<bool>,
) {
    let n = front.connections.fetch_add(1, Ordering::SeqCst) + 1;
    front.record(n, "connection", json!({}));
    // Only the server's own user, or the superuser (RFD 0011 Z8, as the
    // porter's interface does).
    match stream.peer_cred() {
        Ok(cred) if cred.uid() == front.own_uid || cred.uid() == 0 => {}
        Ok(cred) => {
            front.record(n, "refused-peer", json!({ "uid": cred.uid() }));
            return;
        }
        Err(_) => {
            front.record(n, "refused-peer", json!({ "uid": null }));
            return;
        }
    }
    let (mut read, mut write) = stream.into_split();

    // W7 step 1: over the limit, refused before anything is read.
    if front.unproved.fetch_add(1, Ordering::SeqCst) >= front.limits.max_unproved {
        front.unproved.fetch_sub(1, Ordering::SeqCst);
        front.record(n, "limit", json!({ "limit": "unproved-connections" }));
        refuse_and_close(
            &mut read,
            &mut write,
            refusal_line(Value::Null, BUSY).as_bytes(),
            None,
        )
        .await;
        return;
    }
    let unproved = Unproved(&front.unproved);

    // W7 step 2.
    let Some(proved) = prove(n, &front, &mut read, &mut write, &mut stop).await else {
        return;
    };
    drop(unproved);
    let mut reader = BufReader::new(read);

    // W7 step 3, and what step 4 needs of the door: the pass's terms
    // version against the one in force (RFD 0008 I10); and the account's
    // label from the gate set, the name `chat` speaks under (RFD 0032 CH1;
    // RFD 0025 Z17). An account with none is refused `chat` by the loop.
    let at_opening = AtOpening {
        terms: Some(Terms {
            pass: proved.proved.terms.clone(),
            in_force: front.terms.clone(),
        }),
        label: front
            .project_only
            .as_ref()
            .and_then(|g| g.get(&proved.proved.account))
            .cloned(),
    };
    let session = match world
        .open_for_with(&proved.proved.account, at_opening)
        .await
    {
        Ok(Opening::Opened(s)) => s,
        Ok(Opening::Refused(event)) => {
            front.record(n, "refused-opening", front.who(&proved.proved.account));
            let line = refusal_line(Value::Null, &render(&[event]));
            refuse_and_close(
                &mut reader,
                &mut write,
                line.as_bytes(),
                Some((&*front, &world)),
            )
            .await;
            return;
        }
        Err(_) => {
            front.record(n, "failed-opening", front.who(&proved.proved.account));
            let line = refusal_line(Value::Null, NOT_OPENED);
            refuse_and_close(
                &mut reader,
                &mut write,
                line.as_bytes(),
                Some((&*front, &world)),
            )
            .await;
            return;
        }
    };
    front.record(n, "opened", front.who(&proved.proved.account));
    let why = serve_session(
        n,
        &front,
        &world,
        session,
        &mut reader,
        &mut write,
        &proved,
        &mut stop,
    )
    .await;
    world.close(session).await;
    let mut closed = front.who(&proved.proved.account);
    closed["why"] = json!(why);
    front.record(n, "closed", closed);
}

/// A proved connection: the account, and the pass's hash, kept to re-check
/// it (I4).
struct Session {
    proved: Proved,
    hash: String,
}

/// W7 step 2: reads pass lines until one is live, the connection's wrong
/// lines or time run out, or it closes. Every failure is answered alike.
async fn prove(
    n: u64,
    front: &Front,
    read: &mut OwnedReadHalf,
    write: &mut OwnedWriteHalf,
    stop: &mut watch::Receiver<bool>,
) -> Option<Session> {
    let deadline = Instant::now() + front.limits.present;
    let mut wrong = 0;
    loop {
        let mut buf = Vec::with_capacity(MAX_PASS_LINE);
        let got = tokio::select! {
            biased;
            () = stopping(stop) => None,
            got = tokio::time::timeout_at(deadline, read_pass_line(read, &mut buf)) => Some(got),
        };
        let received = Instant::now();
        let ended = match got {
            None => true,
            Some(Err(_)) => {
                wipe(&mut buf);
                front.record(n, "limit", json!({ "limit": "present-time" }));
                refuse_and_close(read, write, REFUSED.as_bytes(), None).await;
                return None;
            }
            Some(Ok(PassLine::Closed)) => true,
            Some(Ok(_)) => false,
        };
        if ended {
            wipe(&mut buf);
            front.record(n, "closed-unproved", json!({}));
            return None;
        }
        let too_long = buf.len() >= MAX_PASS_LINE;
        let hash = match std::str::from_utf8(&buf) {
            Ok(line) if !too_long => Some(pass_hash(line)),
            _ => None,
        };
        wipe(&mut buf);
        drop(buf);
        let slowed = front.slowed(received);
        let delay = if slowed {
            front.limits.slowed_delay
        } else {
            front.limits.failure_delay
        };
        // The lookup has until the answer is due, so the fixed delay hides
        // how long it took; one that runs out is refused, failing closed.
        let looked = match hash {
            Some(h) => {
                match tokio::time::timeout_at(received + delay, front.lookup(h.clone())).await {
                    Ok(found) => found.map(|p| (p, h)),
                    Err(_) => Err("unavailable"),
                }
            }
            None => Err("malformed"),
        };
        match looked {
            Ok((proved, hash)) => {
                if slowed && !pause(received + front.limits.slowed_delay, stop).await {
                    return None;
                }
                return Some(Session { proved, hash });
            }
            Err(class) => {
                // Only the connection's first line counts toward the
                // address's tally (see "Limits" above), and not a lookup
                // that could not be made in time: that was the server's
                // stall, not a wrong pass (B1's review).
                if wrong == 0 && class != "unavailable" {
                    front.strike(received);
                }
                wrong += 1;
                front.record(n, "failed", json!({ "class": class, "attempt": wrong }));
                if slowed {
                    front.record(n, "limit", json!({ "limit": "slowed" }));
                }
                if !pause(received + delay, stop).await {
                    return None;
                }
                if wrong >= WRONG_PER_CONNECTION {
                    front.record(n, "limit", json!({ "limit": "wrong-on-connection" }));
                    refuse_and_close(read, write, REFUSED.as_bytes(), None).await;
                    return None;
                }
                if too_long {
                    refuse_and_close(read, write, REFUSED.as_bytes(), None).await;
                    return None;
                }
                if write.write_all(REFUSED.as_bytes()).await.is_err() {
                    return None;
                }
            }
        }
    }
}

/// Resolves once the session's pass is no longer live, checking every
/// `every`.
async fn pass_lapses(front: &Front, hash: &str, account: &str, every: Duration) {
    loop {
        tokio::time::sleep(every).await;
        if !still_live(front, hash, account).await {
            return;
        }
    }
}

/// Whether the pass `hash` is live and still proves `account`.
async fn still_live(front: &Front, hash: &str, account: &str) -> bool {
    front
        .lookup(hash.to_string())
        .await
        .is_ok_and(|p| p.account == account)
}

/// Serves an open session's requests, one at a time. Returns why it ended,
/// for the log. A run of refusals by the rate still being counted when it
/// ends, by any path, is logged by then ([`Refusals`], [`end_run`]).
#[allow(clippy::too_many_arguments)]
async fn serve_session(
    n: u64,
    front: &Front,
    world: &WorldHandle,
    id: SessionId,
    reader: &mut BufReader<OwnedReadHalf>,
    write: &mut OwnedWriteHalf,
    session: &Session,
    stop: &mut watch::Receiver<bool>,
) -> &'static str {
    let mut refusals = Refusals::default();
    let why = serve_requests(
        n,
        front,
        world,
        id,
        reader,
        write,
        session,
        stop,
        &mut refusals,
    )
    .await;
    end_run(front, n, &mut refusals);
    why
}

/// Ends `refusals`' run, if any, logging its count if it has one. Called
/// when a request is admitted, before any line a closing session writes
/// (`ended`, a `message-size` limit), and at the session's end, so that a
/// run's count comes before every line after the run (#103, M4).
fn end_run(front: &Front, n: u64, refusals: &mut Refusals) {
    if let Some(run) = refusals.end() {
        front.record(n, "limit", run);
    }
}

/// [`serve_session`]'s loop.
#[allow(clippy::too_many_arguments)]
async fn serve_requests(
    n: u64,
    front: &Front,
    world: &WorldHandle,
    id: SessionId,
    reader: &mut BufReader<OwnedReadHalf>,
    write: &mut OwnedWriteHalf,
    session: &Session,
    stop: &mut watch::Receiver<bool>,
    refusals: &mut Refusals,
) -> &'static str {
    let account = session.proved.account.as_str();
    let mut rate = Rate::default();
    let mut lapsed = pin!(pass_lapses(
        front,
        &session.hash,
        account,
        front.limits.recheck
    ));
    let mut buf = Vec::new();
    loop {
        wipe(&mut buf);
        buf.clear();
        let mut limited = (&mut *reader).take(MAX_MESSAGE as u64 + 1);
        let read = tokio::select! {
            biased;
            () = stopping(stop) => return "stopping",
            () = &mut lapsed => {
                end_run(front, n, refusals);
                front.record(n, "ended", front.who(account));
                let line = refusal_line(Value::Null, ENDED);
                refuse_and_close(reader, write, line.as_bytes(), Some((front, world))).await;
                return "pass-not-live";
            }
            read = limited.read_until(b'\n', &mut buf) => read,
        };
        match read {
            Ok(0) | Err(_) => return "client",
            Ok(_) => {}
        }
        let received = Instant::now();
        let too_long = buf.strip_suffix(b"\n").unwrap_or(&buf).len() > MAX_MESSAGE;
        // W12, before anything else is done with the message, whatever it
        // is: refused, revoked, its account told, logged nowhere.
        if let Some(id) = front.scan(world, &mut buf).await {
            // Counted toward the rate (W22), after the revocation, which is
            // never held back by it; the fixed delay below bounds them too.
            let _ = rate.admit(received);
            // Every answer waits the one fixed delay from the message, so
            // its time does not tell a live pass from an expired, revoked
            // or unknown one (whose revocation writes nothing). A revocation
            // slower than the delay, behind a ledger write, shows.
            if !pause(received + front.limits.failure_delay, stop).await {
                return "stopping";
            }
            if too_long {
                // The rest of the line is drained, and read for a pass too.
                // Not logged as a limit reached: that would say it came.
                let line = refusal_line(Value::Null, TOO_LONG);
                refuse_and_close(reader, write, line.as_bytes(), Some((front, world))).await;
                return "message-size";
            }
            // The session's own pass may have been the one found.
            if !still_live(front, &session.hash, account).await {
                end_run(front, n, refusals);
                front.record(n, "ended", front.who(account));
                let line = refusal_line(id.unwrap_or(Value::Null), ENDED);
                refuse_and_close(reader, write, line.as_bytes(), Some((front, world))).await;
                return "pass-not-live";
            }
            // A notification or a response gets no reply, as ever.
            if let Some(id) = id
                && write
                    .write_all(refusal_line(id, HELD_A_PASS).as_bytes())
                    .await
                    .is_err()
            {
                return "client";
            }
            continue;
        }
        // The limit is the message's, without its `\n`.
        if too_long {
            end_run(front, n, refusals);
            front.record(n, "limit", json!({ "limit": "message-size" }));
            let line = refusal_line(Value::Null, TOO_LONG);
            refuse_and_close(reader, write, line.as_bytes(), Some((front, world))).await;
            return "message-size";
        }
        let incoming = match std::str::from_utf8(&buf) {
            Ok(line) => mcp::classify(line.trim_end_matches('\n')),
            Err(_) => Incoming::Invalid {
                id: Value::Null,
                code: mcp::PARSE_ERROR,
                message: String::new(),
            },
        };
        if !incoming.expects_reply() {
            // Blank lines, responses and notifications: no reply, nothing
            // done. MCP's notifications are accepted; any other is not acted
            // on either.
            continue;
        }
        let reply_id = incoming.reply_id();
        if !rate.admit(Instant::now()) {
            // One line a run, and one when it ends (server #96).
            if refusals.refused(SystemTime::now()) {
                front.record(n, "limit", json!({ "limit": "requests" }));
            }
            if write
                .write_all(refusal_line(reply_id, TOO_MANY).as_bytes())
                .await
                .is_err()
            {
                return "client";
            }
            continue;
        }
        end_run(front, n, refusals);
        // RFD 0008 I4: expiry and revocation end sessions.
        if !still_live(front, &session.hash, account).await {
            front.record(n, "ended", front.who(account));
            let line = refusal_line(reply_id, ENDED);
            refuse_and_close(reader, write, line.as_bytes(), Some((front, world))).await;
            return "pass-not-live";
        }
        let reply = match tools_call(front.door, incoming) {
            Ok((call_id, params)) => match call(world, id, &params, lapsed.as_mut(), stop, reader)
                .await
            {
                Called::Answered {
                    command,
                    outcome,
                    result,
                } => {
                    front.record(
                        n,
                        "request",
                        json!({ "method": "tools/call", "command": command, "outcome": outcome }),
                    );
                    mcp::result(call_id, result)
                }
                Called::BadParams(message) => {
                    front.record(
                            n,
                            "request",
                            json!({ "method": "tools/call", "command": "unmatched", "outcome": "refused" }),
                        );
                    mcp::error(call_id, mcp::INVALID_PARAMS, message)
                }
                Called::Ended => {
                    front.record(
                        n,
                        "request",
                        json!({ "method": "tools/call", "command": "wait", "outcome": "failed" }),
                    );
                    front.record(n, "ended", front.who(account));
                    let line = refusal_line(call_id, ENDED);
                    refuse_and_close(reader, write, line.as_bytes(), Some((front, world))).await;
                    return "pass-not-live";
                }
                Called::Gone => {
                    front.record(
                        n,
                        "request",
                        json!({ "method": "tools/call", "command": "wait", "outcome": "failed" }),
                    );
                    return "client";
                }
                Called::Stopped => {
                    front.record(
                        n,
                        "request",
                        json!({ "method": "tools/call", "command": "wait", "outcome": "failed" }),
                    );
                    let _ = write
                        .write_all(refusal_line(call_id, STOPPED).as_bytes())
                        .await;
                    return "stopping";
                }
            },
            Err(incoming) => {
                let (method, outcome, reply) = respond(front.door, incoming);
                front.record(
                    n,
                    "request",
                    json!({ "method": method, "outcome": outcome }),
                );
                reply
            }
        };
        let mut line = reply.to_string();
        line.push('\n');
        if write.write_all(line.as_bytes()).await.is_err() {
            return "client";
        }
    }
}

/// Whether `message` might hold [`PASS_PREFIX`]: it holds it, without
/// regard to case, or it holds a `\u` escape, which could spell any of it
/// (W12). A pass over the bytes, cheap enough for the runtime's thread;
/// only a message for which this is true is read by [`pass_candidates`],
/// off it.
fn might_hold_a_pass(message: &[u8]) -> bool {
    let prefix = PASS_PREFIX.as_bytes();
    message
        .windows(prefix.len())
        .any(|w| w.eq_ignore_ascii_case(prefix))
        || message
            .windows(2)
            .any(|w| w[0] == b'\\' && (w[1] == b'u' || w[1] == b'U'))
}

/// W12: if `message` holds [`PASS_PREFIX`], without regard to case, in its
/// bytes as sent, in those bytes with JSON's escapes read (so that a line
/// that is not JSON cannot hide it with one), or in any string of any of
/// its lines once read as JSON, the hashes of what might be a pass there:
/// the prefix and the run of letters and digits after it, as written and
/// lowercased, and, where that run is longer than a pass's, its first 52
/// characters too (M14: 256 bits in base32). `None` if it holds no prefix.
/// Nothing is kept but the hashes; every copy made is zeroed, best effort.
/// Linear in the message: run off the runtime's thread all the same.
fn pass_candidates(message: &[u8]) -> Option<Vec<String>> {
    let mut texts: Vec<Vec<u8>> = vec![message.to_vec(), unescaped(message)];
    for line in message.split(|b| *b == b'\n') {
        if let Ok(value) = serde_json::from_slice::<Value>(line) {
            strings_of(&value, &mut texts);
        }
    }
    let prefix = PASS_PREFIX.as_bytes();
    let mut held = false;
    let mut hashes = HashSet::new();
    for text in &mut texts {
        let mut at = 0;
        while let Some(i) = text[at..]
            .windows(prefix.len())
            .position(|w| w.eq_ignore_ascii_case(prefix))
            .map(|i| at + i)
        {
            held = true;
            let body = text[i + prefix.len()..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric())
                .count();
            let end = i + prefix.len() + body;
            let mut cut = vec![&text[i + prefix.len()..end]];
            if body > 52 {
                cut.push(&text[i + prefix.len()..i + prefix.len() + 52]);
            }
            for c in cut {
                let mut as_written = prefix.to_vec();
                as_written.extend_from_slice(c);
                let lowered = as_written.to_ascii_lowercase();
                for mut candidate in [as_written, lowered] {
                    if let Ok(p) = std::str::from_utf8(&candidate) {
                        hashes.insert(pass_hash(p));
                    }
                    wipe(&mut candidate);
                }
            }
            at = end.max(i + 1);
        }
        wipe(text);
    }
    held.then(|| hashes.into_iter().collect())
}

/// `message` with JSON's escapes read wherever they appear, whether or not
/// it is JSON: `\uXXXX` as its character (one that names no character is
/// dropped), and a backslash before anything else as that thing. Used only
/// to look for the pass prefix (W12).
fn unescaped(message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(message.len());
    let mut i = 0;
    while i < message.len() {
        let b = message[i];
        if b != b'\\' || i + 1 >= message.len() {
            out.push(b);
            i += 1;
            continue;
        }
        let next = message[i + 1];
        if (next == b'u' || next == b'U') && i + 6 <= message.len() {
            let hex = std::str::from_utf8(&message[i + 2..i + 6])
                .ok()
                .and_then(|h| u32::from_str_radix(h, 16).ok());
            if let Some(code) = hex {
                if let Some(c) = char::from_u32(code) {
                    let mut utf8 = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
                }
                i += 6;
                continue;
            }
        }
        out.push(next);
        i += 2;
    }
    out
}

/// Every string in `value`, keys included, as bytes.
fn strings_of(value: &Value, out: &mut Vec<Vec<u8>>) {
    match value {
        Value::String(s) => out.push(s.as_bytes().to_vec()),
        Value::Array(items) => items.iter().for_each(|v| strings_of(v, out)),
        Value::Object(map) => {
            for (k, v) in map {
                out.push(k.as_bytes().to_vec());
                strings_of(v, out);
            }
        }
        _ => {}
    }
}

/// The id to answer a message W12 refuses with, if it is one that gets a
/// reply (`mcp::Incoming::expects_reply`): its own, unless that holds the
/// pass prefix, and then null. `None` for a notification, a response or a
/// blank line, which get none.
fn held_reply_id(message: &[u8]) -> Option<Value> {
    let incoming = match std::str::from_utf8(message) {
        Ok(line) => mcp::classify(line.trim_end_matches('\n')),
        Err(_) => return Some(Value::Null),
    };
    if !incoming.expects_reply() {
        return None;
    }
    let id = incoming.reply_id();
    let holds = id
        .as_str()
        .is_some_and(|s| s.to_ascii_lowercase().contains(PASS_PREFIX));
    Some(if holds { Value::Null } else { id })
}
/// A request that is a `tools/call` this door answers: its id and its
/// params; anything else is given back.
fn tools_call(door: &Door, incoming: Incoming) -> Result<(Value, Value), Incoming> {
    match incoming {
        Incoming::Request { id, method, params }
            if door.methods.contains(&Method::ToolsCall)
                && Method::ToolsCall.is_request(&method) =>
        {
            Ok((id, params))
        }
        other => Err(other),
    }
}

/// How a `tools/call` ended.
enum Called {
    /// Answered with a result (W15): the command's name from the table, or
    /// `unmatched`, and its outcome, for the log.
    Answered {
        command: &'static str,
        outcome: &'static str,
        result: Value,
    },
    /// Its params were not a call: a JSON-RPC error, in fixed words.
    BadParams(&'static str),
    /// The pass stopped being live while it waited (I4).
    Ended,
    /// The server stopped while it waited.
    Stopped,
    /// The client closed the connection while it waited (W7).
    Gone,
}

/// Takes up one `tools/call` (W10, W15, W16): taken apart against the
/// table, then handed to the loop. A command is awaited to its answer
/// whatever happens meanwhile; only `wait` is given up, when the pass stops
/// being live or the server stops (see the module's documentation).
async fn call<F: Future<Output = ()>>(
    world: &WorldHandle,
    session: SessionId,
    params: &Value,
    mut lapsed: Pin<&mut F>,
    stop: &mut watch::Receiver<bool>,
    reader: &mut BufReader<OwnedReadHalf>,
) -> Called {
    let (row, call) = match mcp::parse_table_call(params) {
        Ok(parsed) => parsed,
        Err(TableCallError::BadParams(message)) => return Called::BadParams(message),
        Err(TableCallError::UnknownTool) => {
            let names = table::tool_names();
            let (last, rest) = names.split_last().expect("the table has tools");
            let line = Event::new(
                Kind::Refusal,
                Tag::Out,
                Voice::Server,
                format!(
                    "There is no tool of that name, and nothing was done. The tools are {} and \
                     {last}; closing the connection is quit.",
                    rest.join(", ")
                ),
            );
            return answered("unmatched", Status::Refused, &[line]);
        }
        Err(TableCallError::BadArguments(row, why)) => {
            let line = Event::new(
                Kind::Refusal,
                tag_of(row),
                Voice::Server,
                format!("{why} Nothing was done."),
            );
            return answered(row.name, Status::Refused, &[line]);
        }
    };
    let answer = match call {
        TableCall::Request(request) => world.request(session, request).await,
        TableCall::Wait(timeout) => {
            let mut waiting = pin!(world.wait(session, timeout, tokio::time::sleep));
            // A wait is the one request given up part way: it loses nothing
            // while it sleeps (`WorldHandle::wait`). It ends with the
            // server's stop, the pass's lapse, and the connection's close
            // (W7: "A connection lost after step 3 closes the session";
            // W16: a wait ends "when the session ends"), so a client gone
            // mid-wait holds no session for the rest of its timeout. The
            // close is seen by peeking at the connection, which loses
            // nothing: a request the client sends meanwhile stays buffered,
            // is read after the wait is answered (one at a time, W5), and
            // stops the peeking. When suspensions exist (RFD 0009 Y14), one
            // that sets `play` aside ends a wait here too, with the reason,
            // as the pass's lapse does (W16).
            let mut peeked = false;
            let answer = loop {
                tokio::select! {
                    biased;
                    () = stopping(stop) => return Called::Stopped,
                    () = lapsed.as_mut() => return Called::Ended,
                    answer = waiting.as_mut() => break answer,
                    gone = async { reader.fill_buf().await.map_or(true, |b| b.is_empty()) },
                        if !peeked =>
                    {
                        if gone {
                            return Called::Gone;
                        }
                        peeked = true;
                    }
                }
            };
            answer.map(|a| said_if_nothing_happened(a, timeout))
        }
    };
    match answer {
        Ok(a) => answered(row.name, a.status, &a.events),
        Err(_) => {
            let line = Event::new(Kind::Failure, tag_of(row), Voice::Server, FAILED);
            Called::Answered {
                command: row.name,
                outcome: "failed",
                result: tool_result("failed", &[line]),
            }
        }
    }
}

/// What a wait that took no event says: an empty answer reads as a broken
/// tool, so the door says that nothing happened and what to give next.
const NOTHING_HAPPENED: &str = "Nothing happened that you would be told of. Give look to see who and what is here, or wait again.";

/// What a wait of 0 that took no event says instead: such a wait never
/// sleeps, so it never hears its place's sounds, and a resident who gives
/// 0 each time would hear nothing however long it stayed.
fn nothing_happened_at_once() -> String {
    let table::ArgType::Seconds { default, .. } = table::WAIT else {
        unreachable!("wait's timeout is a number of seconds");
    };
    format!(
        "Nothing happened that you would be told of. A wait of 0 seconds takes only what has \
         already happened, and never hears the place around you. To listen, give wait a longer \
         timeout, or none for {default} seconds. Give look to see who and what is here."
    )
}

/// `answer`, a wait's for `timeout`, with [`NOTHING_HAPPENED`] in the
/// server's voice if it was carried out and took no event, or
/// [`nothing_happened_at_once`] if its timeout was 0. The world's own answer
/// stays empty, so its queue and every other door read a wait as before.
fn said_if_nothing_happened(mut answer: Answer, timeout: Option<u32>) -> Answer {
    if answer.status == Status::Done && answer.events.is_empty() {
        let said = if timeout == Some(0) {
            nothing_happened_at_once()
        } else {
            NOTHING_HAPPENED.to_string()
        };
        answer
            .events
            .push(Event::new(Kind::Notice, Tag::Out, Voice::Server, said));
    }
    answer
}

/// The tag a door's own refusal of a row carries (F2): the row's, as it is
/// while attached, which is the one tag every row but `quit` has.
fn tag_of(row: &Row) -> Tag {
    row.command(true).map_or(Tag::Out, |(tag, _)| tag)
}

fn answered(command: &'static str, status: Status, events: &[Event]) -> Called {
    let outcome = match status {
        Status::Done => "done",
        Status::Refused => "refused",
    };
    Called::Answered {
        command,
        outcome,
        result: tool_result(outcome, events),
    }
}

/// A `tools/call` result (W15): `content`, the text a text door would send
/// for `events`, by `core`'s one renderer; `structuredContent`, the same
/// events as fields, and the outcome; `isError` only for `failed`.
pub fn tool_result(outcome: &str, events: &[Event]) -> Value {
    let content = if events.is_empty() {
        Vec::new()
    } else {
        vec![json!({ "type": "text", "text": render(events) })]
    };
    json!({
        "content": content,
        "structuredContent": {
            "outcome": outcome,
            "events": events.iter().map(event_fields).collect::<Vec<_>>(),
        },
        "isError": outcome == "failed",
    })
}

/// One event as fields (W13: "In a result, voice, tag and `quoted` are
/// fields, which no text can set"; W15): kind, tag, voice, a character's or
/// an account's name (a board item's author's, RFD 0036 BD6), a channel
/// line's channel (RFD 0032 CH3), and the
/// text's parts, each stripped as the renderer strips it.
/// Nothing the rendered text does not say: no identifier, count or time.
fn event_fields(event: &Event) -> Value {
    let parts: Vec<Value> = event
        .parts
        .iter()
        .map(|p| json!({ "text": strip(&p.text), "quoted": p.quoted }))
        .collect();
    let mut fields = json!({
        "kind": event.kind.name(),
        "tag": event.tag.name(),
        "voice": event.voice.name(),
        "parts": parts,
    });
    match &event.voice {
        Voice::Character { name } => fields["name"] = json!(name.as_str()),
        Voice::Account { name, channel } => {
            fields["name"] = json!(name.as_str());
            if let Some(channel) = channel {
                fields["channel"] = json!(channel);
            }
        }
        _ => {}
    }
    fields
}

/// The reply to one request to `door` that is not a `tools/call`: the
/// method's name for the log, or `unmatched`, the outcome, and the reply. No
/// reply repeats the request.
fn respond(door: &Door, incoming: Incoming) -> (&'static str, &'static str, Value) {
    let (id, method, params) = match incoming {
        Incoming::Request { id, method, params } => (id, method, params),
        other => {
            return (
                "unmatched",
                "refused",
                mcp::error(other.reply_id(), mcp::INVALID_REQUEST, NOT_A_MESSAGE),
            );
        }
    };
    match door.methods.iter().find(|m| m.is_request(&method)) {
        Some(Method::Initialize) => (
            "initialize",
            "done",
            mcp::result(id, mcp::initialize_result(&params, door.instructions)),
        ),
        Some(Method::Ping) => ("ping", "done", mcp::result(id, json!({}))),
        Some(Method::ToolsList) => {
            let tools = if door.table_tools {
                mcp::table_tool_definitions()
            } else {
                mcp::tool_definitions(door.tools)
            };
            (
                "tools/list",
                "done",
                mcp::result(id, json!({ "tools": tools })),
            )
        }
        _ => (
            "unmatched",
            "refused",
            mcp::error(id, mcp::METHOD_NOT_FOUND, UNMATCHED),
        ),
    }
}

#[cfg(test)]
mod tests;
