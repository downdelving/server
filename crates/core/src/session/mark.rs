//! `mark`: a character leaves its mark on a feature of its place, where
//! the feature takes one (its `mark` line in the content), once. Marking
//! again adds nothing and says the mark is already there, then, out of
//! character, who has marked the feature since, newest first, and what in
//! the place the character has yet to mark, so a return visit finds what
//! is new. When nothing here is left to mark, it names instead the exits to
//! a place that has something left, so a finished place is not a dead end.
//! A first mark that leaves nothing here to mark says the same; any other
//! first mark says none of this. There are no counts, rewards or limits.
//!
//! The marker is shown the feature's mark line; those present are told
//! that it made a mark. The store keeps the mark by place, feature and
//! character identifier, and `examine` of the feature then names who has
//! marked it, newest first, by the names the content gives now.
//!
//! A feature may also have a `marked` line: what a character who has
//! marked it finds of its own mark there afterward, such as a rubbing in
//! its pocket. `examine` shows it to that character alone, after the
//! feature's text, and marking again shows it after saying the mark is
//! already there.
//!
//! A feature may also have a `keepsake` line: what a character who has
//! marked it carries away. `keepsakes` shows a character each of its own,
//! oldest mark first, wherever it is, by what the content says now, each
//! after the feature and place it came from; a mark
//! the content no longer gives a keepsake shows nothing. Nothing is stored
//! but the mark. Marking such a feature, first or again, says out of
//! character that `keepsakes` shows it.

use downdelving_content::{Feature, Place};
use downdelving_store::Change;
use downdelving_store::marks::Mark;

use super::{Answer, Scope, Status, refusal};
use crate::event::{Event, Kind, Voice};
use crate::table::Tag;
use crate::{Failure, SessionId, WorldLoop};

/// The most markers `examine` names; the rest it counts.
const NAMED_MAX: usize = 12;

const NOTHING_TO_MARK: &str = "There is nothing here to mark.";

const GIVE_MARK_WITH: &str = "Give mark with one of these, written as they are, with hyphens:";

const NOTHING_KEPT: &str = "Your marks have left you nothing to carry. Marking some things leaves you something to keep, and marking says so.";

const KEPT_NOTICE: &str =
    "This mark has left you something to keep. Give keepsakes to see what you carry.";

impl WorldLoop {
    /// `mark`'s built-in part: the feature's mark line to the marker, and
    /// a line to those present, or that the mark is already there, or a
    /// refusal naming what may be marked here.
    pub(super) fn mark_as(
        &mut self,
        session: SessionId,
        character: &str,
        feature_name: &str,
    ) -> Result<Answer, Failure> {
        let here = self.place_of(character);
        self.settle(Scope::Places(vec![here]))?;
        let place = self.here(character);
        let Some(feature) = place.feature(feature_name) else {
            let line = not_here(place, feature_name);
            return Ok(self.answer(session, Status::Refused, vec![line]));
        };
        let Some(mark_line) = feature.mark.clone() else {
            let line = takes_no_mark(place, feature);
            return Ok(self.answer(session, Status::Refused, vec![line]));
        };
        let mark = Mark {
            place: place.id.clone(),
            feature: feature.name.clone(),
            character: character.to_string(),
        };
        let keeps = feature.keepsake.is_some();
        let mut answer = if self.live.marks.holds(&mark) {
            let yours = feature.marked.clone();
            self.mark_already_there(session, &mark, yours)?
        } else {
            let mut left = self.leave_mark(session, mark.clone(), mark_line)?;
            if self.unmarked_in(&mark.place, &mark.character).is_empty() {
                left.events.push(Event::new(
                    Kind::Notice,
                    Tag::Out,
                    Voice::Server,
                    self.left_to_mark(&mark),
                ));
            }
            left
        };
        if keeps {
            let notice = Event::new(Kind::Notice, Tag::Out, Voice::Server, KEPT_NOTICE);
            answer.events.push(notice);
        }
        Ok(answer)
    }

    /// `keepsakes`' built-in part: what `character`'s marks have left it to
    /// carry, oldest mark first, to this session alone. It changes nothing.
    pub(super) fn keepsakes_of(
        &mut self,
        session: SessionId,
        character: &str,
    ) -> Result<Answer, Failure> {
        self.commit(Vec::new())?;
        let kept: Vec<String> = self
            .live
            .marks
            .made
            .iter()
            .filter(|m| m.character == character)
            .filter_map(|m| {
                let place = self.world.place(&m.place)?;
                let feature = place.feature(&m.feature)?;
                let keepsake = feature.keepsake.as_ref()?;
                Some(format!(
                    "From the {} in {}: {keepsake}",
                    feature.name,
                    mid_sentence(&place.name)
                ))
            })
            .collect();
        let text = if kept.is_empty() {
            NOTHING_KEPT.to_string()
        } else {
            format!(
                "What your marks have left you to carry:\n\n{}",
                kept.join("\n\n")
            )
        };
        let event = Event::new(Kind::Keepsakes, Tag::In, Voice::World, text);
        Ok(self.answer(session, Status::Done, vec![event]))
    }

    /// Commits `mark`, tells those present, and shows the marker the
    /// feature's mark line.
    fn leave_mark(
        &mut self,
        session: SessionId,
        mark: Mark,
        mark_line: String,
    ) -> Result<Answer, Failure> {
        self.commit_change(Change {
            marks: vec![mark.clone()],
            ..Change::default()
        })?;
        let seen = in_world(format!(
            "{} makes a mark on the {}.",
            self.name_of(&mark.character),
            mark.feature
        ));
        self.tell_place(&mark.place, &mark.character, &seen);
        Ok(self.answer(session, Status::Done, vec![in_world(mark_line)]))
    }

    /// Adds nothing, as `look` changes nothing, and says so, then what the
    /// marker finds of its mark, if the content says.
    fn mark_already_there(
        &mut self,
        session: SessionId,
        mark: &Mark,
        yours: Option<String>,
    ) -> Result<Answer, Failure> {
        self.commit(Vec::new())?;
        let mut line = format!("Your mark is already on the {}.", mark.feature);
        if let Some(yours) = yours {
            line.push_str(&format!(" {yours}"));
        }
        let news = Event::new(
            Kind::Notice,
            Tag::Out,
            Voice::Server,
            format!("{} {}", self.marked_since(mark), self.left_to_mark(mark)),
        );
        Ok(self.answer(session, Status::Done, vec![in_world(line), news]))
    }

    /// Who has marked `mark`'s feature since `mark` was made, newest first,
    /// as a sentence. A character the world no longer has is not named.
    fn marked_since(&self, mark: &Mark) -> String {
        let names: Vec<String> = self
            .live
            .marks
            .makers_newest_first(&mark.place, &mark.feature)
            .into_iter()
            .take_while(|&c| c != mark.character)
            .filter_map(|c| self.world.characters.get(c))
            .map(|c| c.name.clone())
            .collect();
        if names.is_empty() {
            format!("Nobody has marked the {} since you.", mark.feature)
        } else {
            format!(
                "Since your mark, the {} has been marked by {}.",
                mark.feature,
                name_list(&names)
            )
        }
    }

    /// What in `mark`'s place takes a mark that `mark`'s character has not
    /// yet made, as a sentence. If nothing does, the exits to a place that
    /// has something left for it to mark, if any.
    fn left_to_mark(&self, mark: &Mark) -> String {
        let left = self.unmarked_in(&mark.place, &mark.character);
        if !left.is_empty() {
            return format!("Still to mark here: {}.", left.join(", "));
        }
        let done = "You have marked everything here that takes a mark.";
        let ways = self.ways_to_unmarked(&mark.place, &mark.character);
        if ways.is_empty() {
            done.to_string()
        } else {
            format!(
                "{done} Still to mark beyond the exits: {}.",
                ways.join(", ")
            )
        }
    }

    /// The features of `place` that take a mark and that `character` has
    /// not marked.
    fn unmarked_in(&self, place: &str, character: &str) -> Vec<&str> {
        self.world
            .place(place)
            .map(|p| p.markable_feature_names())
            .unwrap_or_default()
            .into_iter()
            .filter(|&feature| {
                !self.live.marks.holds(&Mark {
                    place: place.to_string(),
                    feature: feature.to_string(),
                    character: character.to_string(),
                })
            })
            .collect()
    }

    /// The names of `place`'s exits that lead to a place with something
    /// `character` has not marked, in the order the content gives them.
    fn ways_to_unmarked(&self, place: &str, character: &str) -> Vec<&str> {
        self.world
            .place(place)
            .map(|p| p.exits.as_slice())
            .unwrap_or_default()
            .iter()
            .filter(|exit| !self.unmarked_in(&exit.to, character).is_empty())
            .map(|exit| exit.name.as_str())
            .collect()
    }

    /// What `examine` adds of `feature` of `place` for `character`: its
    /// `marked` line, if it has one and `character` has marked it.
    pub(super) fn marked_line_for(
        &self,
        character: &str,
        place: &str,
        feature: &Feature,
    ) -> Option<String> {
        let yours = feature.marked.clone()?;
        let mark = Mark {
            place: place.to_string(),
            feature: feature.name.clone(),
            character: character.to_string(),
        };
        self.live.marks.holds(&mark).then_some(yours)
    }

    /// What `examine` adds of `feature` of `place`: who has marked it,
    /// newest first, or nothing if it takes no mark or none has been made.
    /// A character the world no longer has is not named.
    pub(super) fn marked_by(&self, place: &str, feature: &Feature) -> Option<String> {
        if !feature.takes_a_mark() {
            return None;
        }
        let names: Vec<String> = self
            .live
            .marks
            .makers_newest_first(place, &feature.name)
            .into_iter()
            .filter_map(|c| self.world.characters.get(c))
            .map(|c| c.name.clone())
            .collect();
        if names.is_empty() {
            return None;
        }
        Some(format!("Marked by {}.", name_list(&names)))
    }
}

/// An in-character line in the world's voice, of kind `mark`.
fn in_world(text: String) -> Event {
    Event::new(Kind::Mark, Tag::In, Voice::World, text)
}

/// The refusal of a feature not in `place`.
fn not_here(place: &Place, asked: &str) -> Event {
    if place.markable_feature_names().is_empty() {
        return refusal(Tag::In, NOTHING_TO_MARK);
    }
    let line = refusal(Tag::In, "There is nothing here called")
        .quoted(asked.trim())
        .text("to mark.");
    pointing_to_what_takes_a_mark(line, place)
}

/// The refusal of `feature`, which has no mark line.
fn takes_no_mark(place: &Place, feature: &Feature) -> Event {
    let line = refusal(Tag::In, "There is no mark to make on").quoted(feature.name.clone());
    pointing_to_what_takes_a_mark(line, place)
}

/// `line`, then what in `place` takes a mark, or that nothing does.
fn pointing_to_what_takes_a_mark(line: Event, place: &Place) -> Event {
    let names = place.markable_feature_names();
    if names.is_empty() {
        line.text(NOTHING_TO_MARK)
    } else {
        line.text(GIVE_MARK_WITH).quoted(names.join(", "))
    }
}

/// A place's `name` as it reads mid-sentence: "The Weigh Room" is "the
/// Weigh Room", and a name with no leading "The" is as written.
fn mid_sentence(name: &str) -> String {
    match name.strip_prefix("The ") {
        Some(rest) => format!("the {rest}"),
        None => name.to_string(),
    }
}

/// `names` as a list in prose: at most [`NAMED_MAX`], then how many more.
fn name_list(names: &[String]) -> String {
    let named = &names[..names.len().min(NAMED_MAX)];
    match names.len() - named.len() {
        0 => joined_with_and(named),
        1 => format!("{} and 1 other", named.join(", ")),
        others => format!("{} and {others} others", named.join(", ")),
    }
}

/// `names` joined by commas, the last by "and".
fn joined_with_and(names: &[String]) -> String {
    match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}
