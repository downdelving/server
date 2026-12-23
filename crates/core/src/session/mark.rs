//! `mark`: a character leaves its mark on a feature of its place, where
//! the feature takes one (its `mark` line in the content), once. Marking
//! again adds nothing and says the mark is already there. There are no
//! counts, rewards or limits.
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
        if self.live.marks.holds(&mark) {
            let yours = feature.marked.clone();
            return self.mark_already_there(session, &mark, yours);
        }
        self.leave_mark(session, mark, mark_line)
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
        Ok(self.answer(session, Status::Done, vec![in_world(line)]))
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
