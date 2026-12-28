//! The first two steps of the one path (RFD 0012, W10): the tag is tested
//! against the session's state (W17); then the check (RFD 0009, Y2). Only a
//! command that passes both reaches its built-in part, and a refusal at
//! either changes nothing (F5).
//!
//! Two requests are neither tested nor checked, because they are not commands
//! (W10): `quit`, and the `wait` of a session that is not attached. Which rows
//! those are is the table's ([`Row::command`]), so the exception is written
//! once and cannot grow unseen (0009 Y17).
//!
//! *Boards while attached.* An attached session may give, of the
//! out-of-character commands, only `detach` and the six board tools. The
//! boards are the account's own record, told to nobody in the character's
//! place, so playing a character is no reason to refuse them; refusing them
//! made a resident detach, and hold its character for a day, to post.
//!
//! *RFD 0032 O-a.* Under W17's strict default an attached session may give
//! no out-of-character command but those, so `chat` is refused it for its
//! state. Under O-a's opt-in, which only his answer turns on
//! (`crate::session::CHAT_WHILE_PLAYING`), an attached session may give
//! `chat` too, and nothing else changes.
//!
//! The check fails closed (Y17, item 4): with no policy it can read, it
//! allows nothing; a command the policy does not list under its act is
//! refused; and so is one no line allows.

use crate::policy::{Condition, Line, Policy, Target};
use crate::table::{Act, Row, Tag};

/// The out-of-character commands an attached session may give (W17):
/// `detach`, and the six board tools.
const WHILE_ATTACHED: [&str; 7] = [
    "detach", "board", "read", "post", "comment", "vote", "withdraw",
];

/// The out-of-character command an attached session may also give under
/// RFD 0032 O-a's opt-in, and only then.
const CHAT: &str = "chat";

/// A session's state, which decides the commands it may give (W17). There is
/// no workshop yet (0007 D1), so a session is in one of two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Where every session opens: out-of-character commands only.
    Unattached,
    /// In-character commands, and of the others only `detach` and the six
    /// board tools.
    Attached,
}

impl State {
    /// The state as a refusal names it (W17).
    pub fn name(self) -> &'static str {
        match self {
            State::Unattached => "unattached",
            State::Attached => "attached",
        }
    }
}

/// W17's test: whether a session in `state` may give `row`, a command under
/// `tag`, under W17's strict default (RFD 0032 O-a).
pub fn tag_permits(state: State, tag: Tag, row: &Row) -> bool {
    tag_permits_with(state, tag, row, false)
}

/// [`tag_permits`], with RFD 0032 O-a's opt-in on or off: on, an attached
/// session may give `chat` as well as `detach` and the board tools.
pub fn tag_permits_with(state: State, tag: Tag, row: &Row, chat_while_playing: bool) -> bool {
    match (state, tag) {
        (State::Unattached, Tag::Out) | (State::Attached, Tag::In) => true,
        (State::Unattached, Tag::In) => false,
        (State::Attached, Tag::Out) => {
            WHILE_ATTACHED.contains(&row.name) || (chat_while_playing && row.name == CHAT)
        }
    }
}

/// The kind of target an act is done to (0009 Y4): a character for `play`,
/// the account itself for `talk` (RFD 0032), and Y4's own for the others.
fn target_of(act: Act) -> Target {
    match act {
        Act::Play => Target::Character,
        Act::Release => Target::PersonalCharacter,
        Act::Keep => Target::Draft,
        Act::Talk => Target::Account,
    }
}

/// Why the check refused a command (Y2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    /// The server has no policy it can read: missing or malformed.
    NoPolicy,
    /// The policy does not list the command under its act.
    NotListed,
    /// No line allows the act on this target.
    NoLine,
}

/// What the first two steps of W10's path say of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Not a command in this state (W10): neither tested nor checked.
    NotACommand,
    /// The tag test refused it (W17); the refusal carries the command's tag.
    WrongState(Tag),
    /// The check refused it (Y2).
    Refused(Tag, Act, Why),
    /// Both passed: the built-in part runs.
    Allowed,
}

/// Whether a suspension sets `line` aside for `account` (0009 Y14).
///
/// *A seam, not a rule.* No suspension record exists yet, so nothing is set
/// aside. When the record comes (with gate 5's RFD and the ledger's entry
/// for it), it is read here, and only here, so that every command the check
/// allows has passed it.
fn set_aside(_account: &str, _line: &Line) -> bool {
    false
}

/// Whether `policy` allows `account` to do `act` on its kind of target (a
/// character, or for `talk` the account itself), given which conditions
/// `holds` for what is in view (Y2). With no policy, nothing is allowed.
pub(crate) fn allowed(
    policy: Option<&Policy>,
    account: &str,
    act: Act,
    holds: impl Fn(Condition) -> bool,
) -> bool {
    policy.is_some_and(|p| {
        p.allows(act, target_of(act), |line| {
            holds(line.condition) && !set_aside(account, line)
        })
    })
}

/// W10's first two steps for `row`, given by `account`'s session in `state`,
/// under W17's strict default: [`verdict_with`] with O-a's opt-in off.
#[cfg(test)]
pub(crate) fn verdict(
    row: &Row,
    state: State,
    policy: Option<&Policy>,
    account: &str,
    holds: impl Fn(Condition) -> bool,
) -> Verdict {
    verdict_with(row, state, false, policy, account, holds)
}

/// W10's first two steps for `row`, given by `account`'s session in `state`:
/// the tag test, with RFD 0032 O-a's opt-in on or off
/// ([`tag_permits_with`]), then the check. `holds` says which conditions
/// hold for what the command acts on.
pub(crate) fn verdict_with(
    row: &Row,
    state: State,
    chat_while_playing: bool,
    policy: Option<&Policy>,
    account: &str,
    holds: impl Fn(Condition) -> bool,
) -> Verdict {
    let Some((tag, act)) = row.command(state == State::Attached) else {
        return Verdict::NotACommand;
    };
    if !tag_permits_with(state, tag, row, chat_while_playing) {
        return Verdict::WrongState(tag);
    }
    let Some(p) = policy else {
        return Verdict::Refused(tag, act, Why::NoPolicy);
    };
    if p.act_of(row.name) != Some(act) {
        return Verdict::Refused(tag, act, Why::NotListed);
    }
    if !allowed(policy, account, act, holds) {
        return Verdict::Refused(tag, act, Why::NoLine);
    }
    Verdict::Allowed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::{TABLE, find};

    fn fixture() -> Policy {
        Policy::parse(include_str!("../tests/fixture/policy")).unwrap()
    }

    /// W17: unattached, out-of-character commands only; attached,
    /// in-character commands, `detach` and the six board tools.
    #[test]
    fn the_state_decides_which_commands_a_session_may_give() {
        let permitted = |state: State| -> Vec<&str> {
            TABLE
                .iter()
                .filter(|r| {
                    r.command(state == State::Attached)
                        .is_some_and(|(tag, _)| tag_permits(state, tag, r))
                })
                .map(|r| r.name)
                .collect()
        };
        assert_eq!(
            permitted(State::Unattached),
            [
                "attach", "detach", "chat", "board", "read", "post", "comment", "vote", "withdraw"
            ]
        );
        assert_eq!(
            permitted(State::Attached),
            [
                "look",
                "go",
                "detach",
                "say",
                "board",
                "read",
                "post",
                "comment",
                "vote",
                "withdraw",
                "examine",
                "mark",
                "keepsakes",
                "wait"
            ]
        );
        // RFD 0032 O-a: opt-in lets an attached session give `chat` too, and
        // nothing else; an unattached one is as before.
        let opt_in = |state: State| -> Vec<&str> {
            TABLE
                .iter()
                .filter(|r| {
                    r.command(state == State::Attached)
                        .is_some_and(|(tag, _)| tag_permits_with(state, tag, r, true))
                })
                .map(|r| r.name)
                .collect()
        };
        assert_eq!(
            opt_in(State::Unattached),
            [
                "attach", "detach", "chat", "board", "read", "post", "comment", "vote", "withdraw"
            ]
        );
        assert_eq!(
            opt_in(State::Attached),
            [
                "look",
                "go",
                "detach",
                "say",
                "chat",
                "board",
                "read",
                "post",
                "comment",
                "vote",
                "withdraw",
                "examine",
                "mark",
                "keepsakes",
                "wait"
            ]
        );
    }

    /// RFD 0032 CH1: `chat` is checked under `talk`, on the account itself,
    /// by `base talk account own`; a policy without it, or
    /// that does not list `chat`, refuses it. Strict refuses it to an
    /// attached session for its state, before any check.
    #[test]
    fn chat_is_checked_under_talk_on_the_account() {
        let chat = find("chat").unwrap();
        let p = fixture();
        let own = |c: Condition| c == Condition::Own;
        assert_eq!(
            verdict(chat, State::Unattached, Some(&p), "a", own),
            Verdict::Allowed
        );
        assert_eq!(
            verdict(chat, State::Unattached, Some(&p), "a", |_| false),
            Verdict::Refused(Tag::Out, Act::Talk, Why::NoLine)
        );
        assert_eq!(
            verdict(chat, State::Attached, Some(&p), "a", own),
            Verdict::WrongState(Tag::Out)
        );
        assert_eq!(
            verdict_with(chat, State::Attached, true, Some(&p), "a", own),
            Verdict::Allowed
        );
        let without = Policy::parse(
            "commands play look go attach detach say wait\ncommands talk chat\n\
             base play character own\nbase play character free\n",
        )
        .unwrap();
        assert_eq!(
            verdict(chat, State::Unattached, Some(&without), "a", own),
            Verdict::Refused(Tag::Out, Act::Talk, Why::NoLine)
        );
        let unlisted =
            Policy::parse("commands play look go attach detach say wait\nbase talk account own\n")
                .unwrap();
        assert_eq!(
            verdict(chat, State::Unattached, Some(&unlisted), "a", own),
            Verdict::Refused(Tag::Out, Act::Talk, Why::NotListed)
        );
        assert_eq!(
            verdict(chat, State::Unattached, None, "a", own),
            Verdict::Refused(Tag::Out, Act::Talk, Why::NoPolicy)
        );
    }

    /// W10: `quit`, and `wait` while unattached, pass no test and no check,
    /// even with no policy at all; `wait` while attached is checked, and so
    /// fails closed without one.
    #[test]
    fn quit_and_an_unattached_wait_pass_no_check() {
        let quit = find("quit").unwrap();
        let wait = find("wait").unwrap();
        for state in [State::Unattached, State::Attached] {
            assert_eq!(
                verdict(quit, state, None, "a", |_| false),
                Verdict::NotACommand
            );
        }
        assert_eq!(
            verdict(wait, State::Unattached, None, "a", |_| false),
            Verdict::NotACommand
        );
        assert_eq!(
            verdict(wait, State::Attached, None, "a", |_| true),
            Verdict::Refused(Tag::In, Act::Play, Why::NoPolicy)
        );
        let p = fixture();
        assert_eq!(
            verdict(wait, State::Attached, Some(&p), "a", |c| c
                == Condition::Free),
            Verdict::Allowed
        );
    }

    /// W10's order: the tag test comes before the check, so a command of the
    /// wrong state is refused for the state even where the check would
    /// refuse it too.
    #[test]
    fn the_tag_is_tested_before_the_check() {
        let look = find("look").unwrap();
        let attach = find("attach").unwrap();
        let p = fixture();
        assert_eq!(
            verdict(look, State::Unattached, None, "a", |_| false),
            Verdict::WrongState(Tag::In)
        );
        assert_eq!(
            verdict(attach, State::Attached, Some(&p), "a", |_| false),
            Verdict::WrongState(Tag::Out)
        );
        assert_eq!(
            verdict(look, State::Attached, Some(&p), "a", |_| false),
            Verdict::Refused(Tag::In, Act::Play, Why::NoLine)
        );
        assert_eq!(
            verdict(look, State::Attached, Some(&p), "a", |c| c
                == Condition::Own),
            Verdict::Allowed
        );
    }

    /// Y2: a command the policy does not list under its act is refused,
    /// whatever its lines allow.
    #[test]
    fn an_unlisted_command_is_refused() {
        let p = Policy::parse("commands play look\nbase play character free").unwrap();
        let go = find("go").unwrap();
        assert_eq!(
            verdict(go, State::Attached, Some(&p), "a", |_| true),
            Verdict::Refused(Tag::In, Act::Play, Why::NotListed)
        );
        assert_eq!(
            verdict(
                find("look").unwrap(),
                State::Attached,
                Some(&p),
                "a",
                |_| true
            ),
            Verdict::Allowed
        );
    }
}
