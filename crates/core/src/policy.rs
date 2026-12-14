//! The policy (RFD 0009, Y1): the file that says which act each front-door
//! command is under, and which lines allow an act.
//!
//! Y1 puts the policy in `server`'s reviewed deployment files (0008 I18). The
//! configuration names one (`[policy] file`, read by the `downdelving`
//! binary) on the branch that carries the front door (RFD 0012 W1). The one
//! deployment policy is the scratch-instance profile's,
//! `deploy/scratch-agent.policy` (RFD 0023 U6, U8); the test fixture,
//! `tests/fixture/policy`, holds the same 0009 Y4 two `play` lines. RFD
//! 0032's `chat` and its line, `base talk account own`, are in neither
//! until a deployment pull request of its own adds them (deployment files
//! are his to review), so a scratch instance refuses `chat` as unlisted
//! till then; `tests/fixture/policy-talk` is the fixture with them added.
//!
//! # The file
//!
//! Text, one statement to a line. A blank line, or one whose first character
//! that is not a space is `#`, says nothing. Words are separated by spaces.
//!
//! ```text
//! # The commands under each act (Y1, Y2): every command, under the act the
//! # table lists it under (RFD 0012 W10, W11).
//! commands play look go attach detach say wait
//! commands talk chat
//!
//! # Lines (Y1): who, act, kind of target, condition. The base set (Y4).
//! base play character own
//! base play character free
//! base talk account own
//! ```
//!
//! - `commands <act> <command>...` lists commands under an act. Each command
//!   is a row of [`crate::table::TABLE`], written as the table writes it, and
//!   listed once in the whole file, under the act its row gives (Y2: "each
//!   front-door command is listed under exactly one act"). `quit` is never a
//!   command (W10) and is not listed. Every row is under `play` but `chat`,
//!   under `talk` (RFD 0032 CH1), so `release` and `keep` have no command to
//!   list yet.
//! - `<who> <act> <target> <condition>` is a line. `who` is `base`, the base
//!   set. The line must be one of Y4's four, as Y4 words them:
//!
//!   ```text
//!   base play character own
//!   base play character free
//!   base release personal-character own
//!   base keep draft own
//!   base talk account own
//!   ```
//!
//!   The last is RFD 0032's (0009 Y4 as CH1 replaces it: act `talk`, target
//!   the account itself, condition `own`).
//!
//! There is no wildcard and no pattern (Y1). Anything else makes the file
//! malformed, and a malformed or missing policy allows nothing: every command
//! is refused (Y17 item 4: the check fails closed). So the parser is narrower
//! than Y1 where nothing yet needs it:
//!
//! - *No role.* Fact 4 holds (0008 I15): no account holds a role, so a line
//!   for one would give nothing. A holder but `base` is refused, and the
//!   grants file (Y10) and gate 4's RFD bring roles in.
//! - *The base set is Y4's, and no wider.* Y4 is a *(gate)* default: a base
//!   line it does not state (`base build ...`, `base play draft own`) would
//!   widen the base set, which "only by leaving the role, by a `gate` RFD"
//!   may happen, so it is refused rather than read. No `ground` (Y5's
//!   `quarantine` alone uses one).
//! - *What exists is all a line grants.* The `release` and `keep` lines are
//!   read so that a deployment policy can state Y4 whole (plan B1, the first
//!   reader of a real policy file), but no command is under either act, and
//!   the check asks only about characters under `play`
//!   ([`crate::check`]), so they allow nothing today. `personal-character`
//!   is a target no character is yet: every character reads as pooled until
//!   bindings come on merge (0007 D18).
//!
//! A command the file does not list is refused when it is given. No command
//! of the binary prints the policy yet (Y1; the plan defers it, since 0011 Z1
//! closes the list of operator commands): a reviewer reads this file by hand.

use std::fmt;
use std::path::Path;

use crate::table::{Act, TABLE};

/// The kind of thing a line lets an act be done to (0009 Y1, Y4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// A character, pooled or personal (0007 D16).
    Character,
    /// A personal character (0007 D16), for `release` (Y4).
    PersonalCharacter,
    /// A draft (0007 D2), for `keep` (Y4).
    Draft,
    /// The account itself, for `talk` (RFD 0032; Y4 as CH1 replaces it).
    Account,
}

impl Target {
    pub fn name(self) -> &'static str {
        match self {
            Target::Character => "character",
            Target::PersonalCharacter => "personal-character",
            Target::Draft => "draft",
            Target::Account => "account",
        }
    }

    fn named(word: &str) -> Option<Target> {
        match word {
            "character" => Some(Target::Character),
            "personal-character" => Some(Target::PersonalCharacter),
            "draft" => Some(Target::Draft),
            "account" => Some(Target::Account),
            _ => None,
        }
    }
}

/// A line's condition, from Y1's closed list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
    /// The target is the account itself, or a workshop, draft or personal
    /// character bound to it.
    Own,
    /// A pooled character no other account holds (0007 D19).
    Free,
}

impl Condition {
    pub fn name(self) -> &'static str {
        match self {
            Condition::Own => "own",
            Condition::Free => "free",
        }
    }

    fn named(word: &str) -> Option<Condition> {
        match word {
            "own" => Some(Condition::Own),
            "free" => Some(Condition::Free),
            _ => None,
        }
    }
}

/// One line of the base set: it allows `act` on a `target` under
/// `condition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub act: Act,
    pub target: Target,
    pub condition: Condition,
}

/// RFD 0009 Y4's base set, the only lines `base` may hold: a *(gate)*
/// default, so a line it does not state is refused, never read. The fifth
/// is RFD 0032's, which replaces Y4 by name to add it.
pub const BASE_SET: [Line; 5] = [
    Line {
        act: Act::Play,
        target: Target::Character,
        condition: Condition::Own,
    },
    Line {
        act: Act::Play,
        target: Target::Character,
        condition: Condition::Free,
    },
    Line {
        act: Act::Release,
        target: Target::PersonalCharacter,
        condition: Condition::Own,
    },
    Line {
        act: Act::Keep,
        target: Target::Draft,
        condition: Condition::Own,
    },
    Line {
        act: Act::Talk,
        target: Target::Account,
        condition: Condition::Own,
    },
];

/// A policy file, read and found well formed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// Each command listed, with the act it is listed under.
    commands: Vec<(&'static str, Act)>,
    /// The base set's lines, in the file's order.
    lines: Vec<Line>,
}

/// Why a policy could not be read: missing, unreadable or malformed. Either
/// way it allows nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyError(pub String);

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PolicyError {}

impl Policy {
    /// Reads the policy file at `path`, the one the configuration names.
    pub fn load(path: &Path) -> Result<Policy, PolicyError> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            PolicyError(format!("the policy {} cannot be read: {e}", path.display()))
        })?;
        Policy::parse(&text)
            .map_err(|e| PolicyError(format!("the policy {} is malformed: {e}", path.display())))
    }

    /// Reads a policy file's text.
    pub fn parse(text: &str) -> Result<Policy, PolicyError> {
        let mut policy = Policy {
            commands: Vec::new(),
            lines: Vec::new(),
        };
        for (i, raw) in text.lines().enumerate() {
            let at = |what: String| PolicyError(format!("line {}: {what}", i + 1));
            let trimmed = raw.trim_start_matches(' ');
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(c) = raw.chars().find(|c| *c != ' ' && !c.is_ascii_graphic()) {
                return Err(at(format!(
                    "holds {c:?}; words are printable ASCII separated by spaces"
                )));
            }
            let words: Vec<&str> = raw.split(' ').filter(|w| !w.is_empty()).collect();
            match words.as_slice() {
                ["commands", act, names @ ..] => {
                    let act =
                        Act::named(act).ok_or_else(|| at(format!("`{act}` is not an act")))?;
                    if names.is_empty() {
                        return Err(at(format!("no command is listed under {}", act.name())));
                    }
                    for name in names {
                        policy.list(name, act).map_err(at)?;
                    }
                }
                [who, act, target, condition] => {
                    if *who != "base" {
                        return Err(at(format!(
                            "`{who}` is not `base`: no account holds a role (RFD 0008, fact \
                             4), so the policy has lines for the base set only"
                        )));
                    }
                    let line = Line {
                        act: Act::named(act).ok_or_else(|| at(format!("`{act}` is not an act")))?,
                        target: Target::named(target)
                            .ok_or_else(|| at(format!("`{target}` is not a kind of target")))?,
                        condition: Condition::named(condition)
                            .ok_or_else(|| at(format!("`{condition}` is not a condition")))?,
                    };
                    if !BASE_SET.contains(&line) {
                        return Err(at(format!(
                            "`base {} {} {}` is not a line of the base set (RFD 0009 Y4), \
                             which no policy file widens",
                            line.act.name(),
                            line.target.name(),
                            line.condition.name()
                        )));
                    }
                    if policy.lines.contains(&line) {
                        return Err(at("repeats an earlier line".to_string()));
                    }
                    policy.lines.push(line);
                }
                _ => {
                    return Err(at(
                        "is neither `commands <act> <command>...` nor `base <act> <target> \
                         <condition>`"
                            .to_string(),
                    ));
                }
            }
        }
        Ok(policy)
    }

    /// Lists `name` under `act`, if the table has it as a command of that act
    /// and it is not listed already.
    fn list(&mut self, name: &str, act: Act) -> Result<(), String> {
        let Some(row) = TABLE.iter().find(|row| row.name == name) else {
            return Err(format!("`{name}` is not a command of the table"));
        };
        // A row that is a command in some state is under one act in all of
        // them (W10); `quit` is a command in none.
        let Some((_, under)) = row.command(true) else {
            return Err(format!("`{name}` is never a command (RFD 0012 W10)"));
        };
        if under != act {
            return Err(format!(
                "`{name}` is listed under {}, but the table puts it under {}",
                act.name(),
                under.name()
            ));
        }
        if self.commands.iter().any(|(n, _)| *n == row.name) {
            return Err(format!("`{name}` is listed twice"));
        }
        self.commands.push((row.name, act));
        Ok(())
    }

    /// The act `command` is listed under, if the file lists it.
    pub fn act_of(&self, command: &str) -> Option<Act> {
        self.commands
            .iter()
            .find(|(n, _)| *n == command)
            .map(|(_, act)| *act)
    }

    /// The base set's lines, in the file's order.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// Whether a line of the base set allows `act` on a `target`, of the
    /// lines `holds` is true of: whose condition holds, and which no
    /// suspension sets aside (Y2). Fact 4 holds, so no account has a role and
    /// the base set is all there is.
    pub fn allows(&self, act: Act, target: Target, holds: impl Fn(&Line) -> bool) -> bool {
        self.lines
            .iter()
            .any(|l| l.act == act && l.target == target && holds(l))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/policy")
    }

    #[test]
    fn the_fixture_holds_the_base_sets_play_lines() {
        let p = Policy::load(&fixture()).unwrap();
        assert_eq!(
            p.lines(),
            [
                Line {
                    act: Act::Play,
                    target: Target::Character,
                    condition: Condition::Own,
                },
                Line {
                    act: Act::Play,
                    target: Target::Character,
                    condition: Condition::Free,
                },
            ]
        );
        // Every command of the table is listed, under its row's act, but
        // RFD 0032's `chat`, which `policy-talk` adds.
        for row in TABLE.iter().filter(|r| r.name != "chat") {
            assert_eq!(
                p.act_of(row.name),
                row.command(true).map(|(_, act)| act),
                "{}",
                row.name
            );
        }
        assert_eq!(p.act_of("chat"), None);
    }

    /// `policy-talk` is the fixture with RFD 0032's `chat` and `base talk
    /// account own` added, and every command of the table listed.
    #[test]
    fn the_talk_fixture_adds_chat_and_its_line() {
        let p = Policy::load(&fixture().with_file_name("policy-talk")).unwrap();
        let mut lines = Policy::load(&fixture()).unwrap().lines().to_vec();
        lines.push(Line {
            act: Act::Talk,
            target: Target::Account,
            condition: Condition::Own,
        });
        assert_eq!(p.lines(), lines);
        for row in TABLE {
            assert_eq!(
                p.act_of(row.name),
                row.command(true).map(|(_, act)| act),
                "{}",
                row.name
            );
        }
    }

    /// Y4's whole base set is read (plan B1's obligation: the first real
    /// policy file states it), and its `release` and `keep` lines grant
    /// nothing that exists: no command is under either act, and a
    /// character's `play` is decided by the `play` lines alone.
    #[test]
    fn the_whole_base_set_is_read_and_grants_only_what_exists() {
        let text = "commands play look go attach detach wait\n\
                    base play character own\n\
                    base play character free\n\
                    base release personal-character own\n\
                    base keep draft own\n\
                    base talk account own\n";
        let p = Policy::parse(text).unwrap();
        assert_eq!(p.lines(), BASE_SET);
        for row in TABLE {
            assert_ne!(p.act_of(row.name), Some(Act::Release), "{}", row.name);
            assert_ne!(p.act_of(row.name), Some(Act::Keep), "{}", row.name);
        }
        // Without the `play` lines, nothing about a character is allowed.
        let rest = Policy::parse(
            "commands play look\nbase release personal-character own\nbase keep draft own\n",
        )
        .unwrap();
        assert!(!rest.allows(Act::Play, Target::Character, |_| true));
        assert!(!rest.allows(Act::Release, Target::Character, |_| true));
        assert!(!rest.allows(Act::Keep, Target::Character, |_| true));
    }

    #[test]
    fn a_missing_policy_cannot_be_read() {
        let e = Policy::load(&fixture().with_file_name("no-such-policy")).unwrap_err();
        assert!(e.0.contains("cannot be read"), "{e}");
    }

    #[test]
    fn malformed_policies_are_refused() {
        for (text, says) in [
            ("commands play look\ncommands play look", "listed twice"),
            ("commands play look go\ncommands play go", "listed twice"),
            ("commands play quit", "never a command"),
            ("commands play shout", "not a command of the table"),
            ("commands play Look", "not a command of the table"),
            ("commands play", "no command is listed"),
            ("commands build look", "not an act"),
            ("wizard play character free", "not `base`"),
            ("base build character own", "not an act"),
            ("base play draft own", "not a line of the base set"),
            ("base play dragon own", "not a kind of target"),
            ("base release character own", "not a line of the base set"),
            (
                "base release personal-character free",
                "not a line of the base set",
            ),
            ("base keep draft free", "not a line of the base set"),
            ("base keep character own", "not a line of the base set"),
            ("commands release look", "the table puts it under play"),
            ("commands keep", "no command is listed"),
            ("base submit draft own", "not an act"),
            ("base quarantine draft own", "not an act"),
            ("base talk account free", "not a line of the base set"),
            ("base talk character own", "not a line of the base set"),
            ("base play account own", "not a line of the base set"),
            ("commands play chat", "the table puts it under talk"),
            ("commands talk say", "the table puts it under play"),
            ("base play character ground", "not a condition"),
            ("base play character *", "not a condition"),
            (
                "base play character free\nbase play character free",
                "repeats",
            ),
            ("base play character", "neither"),
            ("base play character free extra", "neither"),
            ("base\tplay character free", "printable ASCII"),
            ("base play character fr\u{0435}e", "printable ASCII"),
        ] {
            let e = Policy::parse(text).unwrap_err();
            assert!(e.0.contains(says), "{text:?}: {e}");
        }
        let e = Policy::parse("# a comment\n\ncommands play look\nbase play x own").unwrap_err();
        assert!(e.0.starts_with("line 4:"), "{e}");
    }

    #[test]
    fn a_line_allows_only_its_own_act_target_and_condition() {
        let p = Policy::parse("commands play look\n  # indented comment\nbase play character free")
            .unwrap();
        assert!(p.allows(Act::Play, Target::Character, |l| l.condition
            == Condition::Free));
        assert!(!p.allows(Act::Play, Target::Character, |l| l.condition
            == Condition::Own));
        assert_eq!(p.act_of("look"), Some(Act::Play));
        assert_eq!(p.act_of("go"), None);
        // An empty file is well formed and allows nothing.
        let empty = Policy::parse("").unwrap();
        assert!(!empty.allows(Act::Play, Target::Character, |_| true));
        assert_eq!(empty.act_of("look"), None);
    }
}
