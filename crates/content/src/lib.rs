//! The Downdelving content format, its loader and its validator.
//!
//! A world is a directory tree, one file per entity (RFD 0006, P5). The
//! milestone reads this much of it:
//!
//! ```text
//! world.toml                         format version, start places, clock scale
//! areas/<area>/area.toml             the area's name
//! areas/<area>/places/<slug>.md      a place; its exits and features are listed in it
//! characters/<slug>.md               a played character
//! beings/<slug>.md                   a being, who answers speech (RFD 0045)
//! ```
//!
//! The fields of each file are documented in [`format`](mod@format). An entity's
//! identifier is its path without `.md` (P6): `areas/test/places/first`,
//! `characters/walker`, and `areas/test` for an area.
//!
//! [`check`] reads a tree and reports *errors*, which stop it loading, and
//! *findings*, which a reviewer should look at but which do not (P7). On any
//! error no [`World`] is built. A built `World` is immutable: the server swaps
//! a whole new one in on reload rather than changing one in place (P8).

pub mod format;
mod loader;
pub mod nofollow;

use std::collections::BTreeMap;

pub use loader::{Problem, Report, check};

/// An immutable snapshot of a loaded world tree, built only from a tree with
/// no errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct World {
    /// World seconds per real second, from `world.toml`.
    pub clock_scale: u32,
    /// Start place identifiers, in the order `world.toml` gives them. Never
    /// empty, and each names a place.
    pub start: Vec<String>,
    /// Areas by identifier.
    pub areas: BTreeMap<String, Area>,
    /// Places by identifier.
    pub places: BTreeMap<String, Place>,
    /// Played characters by identifier. Never empty.
    pub characters: BTreeMap<String, Character>,
    /// Beings by identifier (RFD 0045). Each stands in a place of this
    /// snapshot.
    pub beings: BTreeMap<String, Being>,
}

/// An area: a directory, the unit of authorship and review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Area {
    pub id: String,
    pub name: String,
}

/// A place: a node with a description and the exits that leave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub id: String,
    /// The identifier of the area it belongs to.
    pub area: String,
    pub name: String,
    pub description: String,
    /// In the order the file lists them.
    pub exits: Vec<Exit>,
    /// What `examine` can show here (RFD 0044), in the order the file lists
    /// them.
    pub features: Vec<Feature>,
    /// What a character waiting here hears when nothing else happens, each
    /// trimmed and never empty, in the order the file lists them.
    pub sounds: Vec<String>,
}

/// A thing in a place that `examine` shows (RFD 0044 FE1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feature {
    /// What `examine` takes, as the file gives it; found ignoring case.
    pub name: String,
    /// Trimmed, and never empty.
    pub text: String,
    /// What `mark` shows the one who marks it, trimmed; `None` for a
    /// feature that takes no mark.
    pub mark: Option<String>,
    /// What `examine` shows a character who has marked it, trimmed; `None`
    /// if the content gives a marker nothing more to find.
    pub marked: Option<String>,
    /// What a character who has marked it carries away, trimmed, which
    /// `keepsakes` shows; `None` if marking it leaves nothing to keep.
    pub keepsake: Option<String>,
}

impl Feature {
    /// Whether `mark` may be given for this feature.
    pub fn takes_a_mark(&self) -> bool {
        self.mark.is_some()
    }
}

/// A one-way exit, stored in the place it leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exit {
    pub name: String,
    /// The identifier of a place that exists in the same snapshot.
    pub to: String,
    pub description: Option<String>,
}

/// A played character as content defines it. Where it is lives in live state,
/// not here (RFD 0006, A2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Character {
    pub id: String,
    pub name: String,
    pub description: String,
}

/// A being: a named figure who is not played, stands in one place and
/// answers `say` from authored lines (RFD 0045; RFD 0006 P16's "Being"). It
/// has no live state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Being {
    pub id: String,
    pub name: String,
    /// The identifier of a place that exists in the same snapshot.
    pub place: String,
    /// Other ways to name it, each a [`format::is_being_word`].
    pub called: Vec<String>,
    pub idle: String,
    /// In the order the file lists them. Of topics matching equally long
    /// phrases, the earliest answers.
    pub topics: Vec<Topic>,
    pub description: String,
}

/// One thing a being answers about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topic {
    /// Each a [`format::is_being_word`].
    pub words: Vec<String>,
    pub line: String,
    /// Questions it is written to answer, each one that `check` has seen
    /// this topic answer.
    pub asks: Vec<String>,
}

/// The most of a being's `asks` it offers a speaker given its idle.
pub const OFFERED_ASKS: usize = 3;

/// What a being gives back to one `say` (RFD 0045 B3, B4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer<'a> {
    /// A topic's line.
    Line(&'a str),
    /// Its `idle`: it was asked nothing it knows.
    Idle(&'a str),
    /// It was named and asked what it is: the server answers, not the being
    /// (B4).
    WhatItIs,
}

impl Being {
    /// Its naming phrases (B3): its name split as speech is, if that gives
    /// a word and at most [`format::BEING_WORD_MAX`] characters, then each
    /// of `called`. `check` sees that there is at least one.
    pub fn names(&self) -> Vec<Vec<String>> {
        self.name_phrase()
            .into_iter()
            .chain(self.called.iter().map(|c| format::speech_words(c)))
            .filter(|n| !n.is_empty())
            .collect()
    }

    /// Its name as a naming phrase (B3): split as speech is, if that gives
    /// at least one word and at most [`format::BEING_WORD_MAX`] characters.
    /// `check` refuses a being whose name gives `None`.
    pub fn name_phrase(&self) -> Option<Vec<String>> {
        let name = format::speech_words(&self.name);
        (!name.is_empty() && name.join(" ").len() <= format::BEING_WORD_MAX).then_some(name)
    }

    /// How strongly `text` names it (B3): the length, in characters, of the
    /// longest of its naming phrases that appears, or `None` if none does.
    /// Of several beings named, the one named most strongly answers.
    pub fn named_by(&self, text: &str) -> Option<usize> {
        let said = format::speech_words(text);
        self.names()
            .iter()
            .filter(|n| format::holds_phrase(&said, n))
            .map(|n| n.join(" ").len())
            .max()
    }

    /// What it answers to `text`, said in its place (B3, B4). `alone` is
    /// whether the speaker's character is the only character present. It
    /// answers when named, or when asked about a topic by a speaker alone
    /// with it; otherwise `None`. Named, or spoken to alone, by text with a
    /// word of [`format::WHAT_IT_IS`], it gives [`Answer::WhatItIs`].
    pub fn answer(&self, text: &str, alone: bool) -> Option<Answer<'_>> {
        let named = self.named_by(text).is_some();
        self.reply(&format::speech_words(text), named, alone)
    }

    /// What it answers to `text` said to it, as `say`'s `to` names it: as
    /// [`Being::answer`] does when it is named, so always something.
    pub fn answer_to(&self, text: &str) -> Answer<'_> {
        self.reply(&format::speech_words(text), true, false)
            .unwrap_or(Answer::Idle(&self.idle))
    }

    /// What it offers a speaker given its idle for the `turn`th time,
    /// counting from 0: of the first of each topic's `asks`, in the order
    /// the topics are written, at most [`OFFERED_ASKS`], starting where the
    /// turn before left off and going round to the first after the last.
    /// Empty if no topic has any.
    pub fn offered_asks(&self, turn: usize) -> Vec<&str> {
        let asks: Vec<&str> = self
            .topics
            .iter()
            .filter_map(|t| t.asks.first())
            .map(String::as_str)
            .collect();
        if asks.len() <= OFFERED_ASKS {
            return asks;
        }
        let start = turn % asks.len() * OFFERED_ASKS % asks.len();
        asks.iter()
            .cycle()
            .skip(start)
            .take(OFFERED_ASKS)
            .copied()
            .collect()
    }

    fn reply(&self, said: &[String], named: bool, alone: bool) -> Option<Answer<'_>> {
        if (named || alone) && format::what_it_is_in(said).is_some() {
            return Some(Answer::WhatItIs);
        }
        match self.topic_for(said) {
            Some(t) if named || alone => Some(Answer::Line(&t.line)),
            _ if named => Some(Answer::Idle(&self.idle)),
            _ => None,
        }
    }

    /// The topic `said` asks about: the one whose longest phrase found in
    /// `said` has the most words, the earliest of those on a tie. So "low
    /// door" is answered as written even when an earlier topic has "door".
    pub(crate) fn topic_for(&self, said: &[String]) -> Option<&Topic> {
        let mut best: Option<(&Topic, usize)> = None;
        for topic in &self.topics {
            let Some(length) = topic.longest_phrase_in(said) else {
                continue;
            };
            if best.is_none_or(|(_, longest)| length > longest) {
                best = Some((topic, length));
            }
        }
        best.map(|(topic, _)| topic)
    }
}

impl Topic {
    /// How many words its longest phrase found in `said` has, or `None` if
    /// `said` holds none of them. A phrase's last word may be said as a
    /// plural ([`format::holds_topic_phrase`]).
    fn longest_phrase_in(&self, said: &[String]) -> Option<usize> {
        self.words
            .iter()
            .map(|w| format::speech_words(w))
            .filter(|phrase| format::holds_topic_phrase(said, phrase))
            .map(|phrase| phrase.len())
            .max()
    }
}

impl World {
    /// Reads and validates the tree at `dir`, returning the snapshot and its
    /// findings, or every error if there is any.
    pub fn load(dir: &std::path::Path) -> Result<(World, Vec<Problem>), Vec<Problem>> {
        let report = check(dir);
        match report.world {
            Some(world) => Ok((world, report.findings)),
            None => Err(report.errors),
        }
    }

    pub fn place(&self, id: &str) -> Option<&Place> {
        self.places.get(id)
    }

    /// The beings standing in `place`, by identifier.
    pub fn beings_in<'a>(&'a self, place: &'a str) -> impl Iterator<Item = &'a Being> + 'a {
        self.beings.values().filter(move |b| b.place == place)
    }

    /// The place a new character begins in, or one displaced from a place
    /// that no longer exists goes to.
    pub fn first_start(&self) -> &Place {
        &self.places[&self.start[0]]
    }

    /// The character every session plays at the milestone: the first by
    /// identifier. `check` reports a finding when there is more than one.
    pub fn played_character(&self) -> &Character {
        self.characters
            .values()
            .next()
            .expect("a loaded world has at least one character")
    }
}

impl Place {
    /// The exit with this name, ignoring case and surrounding space.
    pub fn exit(&self, name: &str) -> Option<&Exit> {
        let name = name.trim();
        self.exits
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
    }

    /// The names of the features here, in the file's order (RFD 0044 FE3).
    pub fn feature_names(&self) -> Vec<&str> {
        self.features.iter().map(|f| f.name.as_str()).collect()
    }

    /// The names of the features here that take a mark, in the file's order.
    pub fn markable_feature_names(&self) -> Vec<&str> {
        self.features
            .iter()
            .filter(|f| f.takes_a_mark())
            .map(|f| f.name.as_str())
            .collect()
    }

    /// The feature with this name, ignoring case and surrounding space, as
    /// [`exit`](Self::exit) finds an exit (RFD 0044 FE4).
    pub fn feature(&self, name: &str) -> Option<&Feature> {
        let name = name.trim();
        self.features
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(name))
    }

    /// What a character hears here on its `turn`th quiet wait, counting
    /// from 0: the sounds in the file's order, going round to the first
    /// after the last. `None` if the place has none.
    pub fn sound(&self, turn: usize) -> Option<&str> {
        let count = self.sounds.len();
        (count > 0).then(|| self.sounds[turn % count].as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place_with(sounds: &[&str]) -> Place {
        Place {
            id: "areas/a/places/first".to_string(),
            area: "areas/a".to_string(),
            name: "First".to_string(),
            description: "The first place.".to_string(),
            exits: Vec::new(),
            features: Vec::new(),
            sounds: sounds.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn a_place_gives_its_sounds_in_turn_going_round() {
        let p = place_with(&["Wind.", "Rain.", "A door."]);
        let heard: Vec<Option<&str>> = (0..7).map(|t| p.sound(t)).collect();
        assert_eq!(
            heard,
            [
                Some("Wind."),
                Some("Rain."),
                Some("A door."),
                Some("Wind."),
                Some("Rain."),
                Some("A door."),
                Some("Wind.")
            ]
        );
        assert_eq!(place_with(&[]).sound(0), None);
        assert_eq!(place_with(&["Only."]).sound(usize::MAX), Some("Only."));
    }

    fn orrin() -> Being {
        Being {
            id: "beings/orrin".to_string(),
            name: "Orrin".to_string(),
            place: "areas/a/places/first".to_string(),
            called: vec![
                "tallyman".to_string(),
                "orrin ashlow".to_string(),
                "ashlow".to_string(),
            ],
            idle: "Idle.".to_string(),
            topics: vec![
                Topic {
                    words: vec!["tally".to_string(), "first water".to_string()],
                    line: "Tally line.".to_string(),
                    asks: Vec::new(),
                },
                Topic {
                    words: vec!["wedges".to_string(), "tally post".to_string()],
                    line: "Wedges line.".to_string(),
                    asks: Vec::new(),
                },
            ],
            description: "An old digger.".to_string(),
        }
    }

    #[test]
    fn named_it_answers_its_matching_topic() {
        let o = orrin();
        let line = Some(Answer::Line("Tally line."));
        assert_eq!(o.answer("Orrin, what of the tally?", false), line);
        assert_eq!(o.answer("ASHLOW: the TALLY?", false), line);
        assert_eq!(o.answer("Tallyman, why the first   water?", false), line);
        assert_eq!(
            o.answer("Orrin, who drove the wedges?", false),
            Some(Answer::Line("Wedges line."))
        );
    }

    /// "low door" is asked about, not "door": a broad word in an earlier
    /// topic no longer catches a longer phrase written for a later one.
    #[test]
    fn the_topic_with_the_longest_matching_phrase_answers() {
        let o = orrin();
        assert_eq!(
            o.answer("Orrin, what of the tally post?", false),
            Some(Answer::Line("Wedges line."))
        );
        // "first water" (two words) beats "tally post" (two words, later).
        assert_eq!(
            o.answer("Orrin, the first water and the tally post?", false),
            Some(Answer::Line("Tally line."))
        );
    }

    #[test]
    fn of_topics_matching_equally_long_phrases_the_first_answers() {
        let o = orrin();
        assert_eq!(
            o.answer("Orrin, the tally and the wedges?", false),
            Some(Answer::Line("Tally line."))
        );
        assert_eq!(
            o.answer("Orrin, the wedges and the tally?", false),
            Some(Answer::Line("Tally line."))
        );
    }

    #[test]
    fn named_with_no_topic_it_gives_its_idle() {
        let o = orrin();
        assert_eq!(
            o.answer("Good evening, Orrin.", false),
            Some(Answer::Idle("Idle."))
        );
        assert_eq!(o.answer("Orrin Ashlow!", true), Some(Answer::Idle("Idle.")));
    }

    #[test]
    fn a_long_name_names_nothing_but_called_does() {
        let mut o = orrin();
        o.name = format!("Orrin {}", "of-the-well ".repeat(5));
        o.called = vec!["orrin".to_string()];
        assert_eq!(o.names(), [vec!["orrin".to_string()]]);
        o.called.clear();
        assert!(o.names().is_empty());
        assert_eq!(
            o.answer("Orrin of the well of the well, hello", false),
            None
        );
    }

    #[test]
    fn the_longest_naming_phrase_is_how_strongly_it_is_named() {
        let o = orrin();
        assert_eq!(
            o.named_by("Orrin Ashlow, hello"),
            Some("orrin ashlow".len())
        );
        assert_eq!(o.named_by("Orrin, hello"), Some("orrin".len()));
        assert_eq!(o.named_by("hello"), None);
    }

    #[test]
    fn unnamed_it_answers_a_topic_only_to_a_speaker_alone_with_it() {
        let o = orrin();
        assert_eq!(o.answer("Who keeps the tally?", false), None);
        assert_eq!(
            o.answer("Who keeps the tally?", true),
            Some(Answer::Line("Tally line."))
        );
        assert_eq!(o.answer("Hello?", true), None);
        assert_eq!(o.answer("Hello?", false), None);
    }

    #[test]
    fn words_match_whole_words_in_order() {
        let o = orrin();
        // Not "tally" inside another word, nor "first water" out of order.
        assert_eq!(
            o.answer("Orrin, tallying?", false),
            Some(Answer::Idle("Idle."))
        );
        assert_eq!(
            o.answer("Orrin: water, first.", false),
            Some(Answer::Idle("Idle."))
        );
        assert_eq!(o.answer("Orrinson, the tally?", false), None);
    }

    /// "Who pays for the columns?" asks about "pay" and "column": a topic
    /// phrase's last word may be said with `s` or `es` on it, or with a
    /// final `y` said as `ies`. Nothing else is folded.
    #[test]
    fn a_topic_phrase_matches_with_its_last_word_said_as_a_plural() {
        let o = orrin();
        let tally = Some(Answer::Line("Tally line."));
        assert_eq!(o.answer("Orrin, what of the tallies?", false), tally);
        assert_eq!(o.answer("Orrin, why the first waters?", false), tally);
        assert_eq!(o.answer("Who keeps the tallies?", true), tally);
        assert_eq!(
            o.answer("Orrin, the tally posts?", false),
            Some(Answer::Line("Wedges line."))
        );
        assert_eq!(
            o.answer("Orrin, the tally postes?", false),
            Some(Answer::Line("Wedges line."))
        );
        // Only the last word of a phrase, and only those endings.
        let idle = Some(Answer::Idle("Idle."));
        assert_eq!(o.answer("Orrin, why the firsts water?", false), idle);
        assert_eq!(o.answer("Orrin, tallys?", false), tally);
        assert_eq!(o.answer("Orrin, tallied?", false), idle);
        assert_eq!(o.answer("Orrin, the wedge?", false), idle);
    }

    /// A name is matched as written: a plural ending does not name a being.
    #[test]
    fn a_name_said_with_a_plural_ending_names_nothing() {
        let o = orrin();
        assert_eq!(o.named_by("Orrins, the tally?"), None);
        assert_eq!(o.answer("Orrins, the tally?", false), None);
    }

    #[test]
    fn named_and_asked_what_it_is_the_server_answers() {
        let o = orrin();
        for text in [
            "Orrin, are you an AI?",
            "Orrin, are you a real person?",
            "orrin is this a bot or a player",
            "Orrin, the tally: what model are you?",
            "Orrin, are you A.I.?",
            "Orrin, are there bots here?",
        ] {
            assert_eq!(o.answer(text, false), Some(Answer::WhatItIs), "{text}");
        }
        // Spoken to alone, unnamed, it is answered truly too; among others,
        // unnamed, it says nothing.
        assert_eq!(o.answer("Are you an AI?", true), Some(Answer::WhatItIs));
        assert_eq!(o.answer("Is the tally real?", true), Some(Answer::WhatItIs));
        assert_eq!(o.answer("Are you an AI?", false), None);
    }

    /// Said to with `to` and asked nothing it knows, it gives its idle, as
    /// named it does.
    #[test]
    fn said_to_with_nothing_it_knows_it_gives_its_idle() {
        let o = orrin();
        assert_eq!(o.answer_to("Good evening."), Answer::Idle("Idle."));
        assert_eq!(o.answer_to("The tally?"), Answer::Line("Tally line."));
    }

    /// What it offers a speaker given its idle: the first of each topic's
    /// `asks`, in the order the topics are written, skipping a topic with
    /// none, and no more than [`OFFERED_ASKS`].
    #[test]
    fn it_offers_the_first_ask_of_each_topic_with_any() {
        let mut o = orrin();
        assert!(o.offered_asks(0).is_empty());
        assert!(o.offered_asks(1).is_empty());
        o.topics[1].asks = vec!["Who drove the wedges?".to_string(), "Why?".to_string()];
        assert_eq!(o.offered_asks(0), ["Who drove the wedges?"]);
        o.topics[0].asks = vec!["Who keeps the tally?".to_string()];
        assert_eq!(
            o.offered_asks(0),
            ["Who keeps the tally?", "Who drove the wedges?"]
        );
        for n in 0..OFFERED_ASKS {
            o.topics.push(Topic {
                words: vec![format!("word{n}")],
                line: "Line.".to_string(),
                asks: vec![format!("Ask {n}?")],
            });
        }
        let offered = o.offered_asks(0);
        assert_eq!(offered.len(), OFFERED_ASKS);
        assert_eq!(
            offered[..2],
            ["Who keeps the tally?", "Who drove the wedges?"]
        );
    }

    /// Each later turn offers the next [`OFFERED_ASKS`] in the written
    /// order, going round to the first after the last, so a speaker given
    /// the idle again is offered what it was not offered before. With no
    /// more than [`OFFERED_ASKS`] written, every turn offers them all.
    #[test]
    fn a_later_turn_offers_the_next_asks() {
        let mut o = orrin();
        for n in 0..5 {
            o.topics.push(Topic {
                words: vec![format!("word{n}")],
                line: "Line.".to_string(),
                asks: vec![format!("Ask {n}?")],
            });
        }
        assert_eq!(o.offered_asks(0), ["Ask 0?", "Ask 1?", "Ask 2?"]);
        assert_eq!(o.offered_asks(1), ["Ask 3?", "Ask 4?", "Ask 0?"]);
        assert_eq!(o.offered_asks(2), ["Ask 1?", "Ask 2?", "Ask 3?"]);
        o.topics.truncate(o.topics.len() - 3);
        assert_eq!(o.offered_asks(7), ["Ask 0?", "Ask 1?"]);
    }
}
