//! Events, and the one text renderer (RFD 0012, W13, W14).
//!
//! Everything a session is shown is an [`Event`]: a kind, a tag, a voice and
//! text (W13). A text door sends what [`render`] makes of events and nothing
//! else, and MCP's `content` is the same text (W15), so the renderer is the
//! only place a line a door sends is made.
//!
//! The renderer breaks text itself, at [`WIDTH`] characters, and begins every
//! line with a mark: the voice and tag as fixed words on an event's first
//! line, [`CONTINUATION`] on its others, and [`QUOTED`] after that on each
//! line of a quoted part. A name comes after the mark. Control characters are
//! removed from everything. So no line a door sends begins with words a
//! resident, a script or content chose (W13), and the voice comes first, so a
//! screen reader says it before the words (W14).
//!
//! Nothing makes events yet: the milestone door still sends its own text.

use crate::table::Tag;

/// How many characters a rendered line holds at most, marks included, so a
/// terminal of 80 columns never wraps it (W13).
pub const WIDTH: usize = 76;

/// The mark that begins every line of an event but its first (W13).
pub const CONTINUATION: &str = "..";

/// The mark on each line of a quoted part, after the line's own mark (W13).
pub const QUOTED: &str = ">";

/// Who speaks: W13's closed list of voices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Voice {
    /// The server's own lines (F3): notices, refusals, W7's and W17's.
    Server,
    /// What a built-in command narrates, and content's own prose.
    World,
    /// A line a script chose, "delivered marked as its place's" (0010 X13).
    Place,
    /// Speech, after the character's name.
    Character { name: String },
}

impl Voice {
    /// The voice as every door shows it (W13).
    pub fn name(&self) -> &'static str {
        match self {
            Voice::Server => "server",
            Voice::World => "world",
            Voice::Place => "place",
            Voice::Character { .. } => "character",
        }
    }
}

/// What an event is. Each kind is made by the server for one thing that
/// happened; the kinds are those that exist, and others join with the code
/// that makes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// What `look` shows of a place, and what `go` shows on arrival.
    Place,
    /// That the session's character went through an exit.
    Went,
    /// A command refused, to its sender alone (W13). Nothing changed.
    Refusal,
    /// A command that could not be carried out for a reason outside play.
    /// Nothing changed.
    Failure,
    /// A line of the server's own: W7's at opening, W17's state.
    Notice,
}

impl Kind {
    /// The kind's name, as MCP's `structuredContent` gives it (W15).
    pub fn name(self) -> &'static str {
        match self {
            Kind::Place => "place",
            Kind::Went => "went",
            Kind::Refusal => "refusal",
            Kind::Failure => "failure",
            Kind::Notice => "notice",
        }
    }
}

/// One part of an event's text. Text that is not the speaker's own, shown in
/// a server's line, is a part of its own, marked `quoted`, and the words
/// around it never depend on it (W13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub text: String,
    pub quoted: bool,
}

/// One thing a session is shown (W13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub kind: Kind,
    pub tag: Tag,
    pub voice: Voice,
    /// Each part begins a line of its own. Within a part, `\n` begins a
    /// line too.
    pub parts: Vec<Part>,
}

impl Event {
    /// An event whose text is one part, not quoted.
    pub fn new(kind: Kind, tag: Tag, voice: Voice, text: impl Into<String>) -> Event {
        Event {
            kind,
            tag,
            voice,
            parts: vec![Part {
                text: text.into(),
                quoted: false,
            }],
        }
    }

    /// Adds a part of the speaker's own words.
    pub fn text(mut self, text: impl Into<String>) -> Event {
        self.parts.push(Part {
            text: text.into(),
            quoted: false,
        });
        self
    }

    /// Adds a part that is not the speaker's own, marked `quoted`.
    pub fn quoted(mut self, text: impl Into<String>) -> Event {
        self.parts.push(Part {
            text: text.into(),
            quoted: true,
        });
        self
    }

    /// The mark on the event's first line: the voice and tag as fixed words.
    pub fn mark(&self) -> String {
        format!("{} {}:", self.voice.name(), self.tag.name())
    }
}

/// The lines a text door sends for `events`, each ended by `\n`.
pub fn render(events: &[Event]) -> String {
    let mut out = String::new();
    for event in events {
        for line in render_event(event) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// The lines of one event, without line endings. None is longer than
/// [`WIDTH`] characters, and each begins with a mark.
pub fn render_event(event: &Event) -> Vec<String> {
    let mut lines = Lines {
        first: event.mark(),
        lines: Vec::new(),
    };
    // The name comes after the mark, as the first words of the first part.
    let name = match &event.voice {
        // A name is one line: every control character goes, `\n` included.
        Voice::Character { name } => Some(format!(
            "{}:",
            name.chars().filter(|c| !c.is_control()).collect::<String>()
        )),
        _ => None,
    };
    let mut name = name.filter(|n| n.len() > 1);
    for part in &event.parts {
        for paragraph in strip(&part.text).split('\n') {
            let mut words: Vec<String> = Vec::new();
            if let Some(n) = name.take() {
                words.extend(n.split(' ').filter(|w| !w.is_empty()).map(String::from));
            }
            words.extend(
                paragraph
                    .split(' ')
                    .filter(|w| !w.is_empty())
                    .map(String::from),
            );
            lines.paragraph(&words, part.quoted);
        }
    }
    if let Some(n) = name {
        // A name with no text after it.
        let words: Vec<String> = n
            .split(' ')
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect();
        lines.paragraph(&words, false);
    }
    if lines.lines.is_empty() {
        lines.lines.push(lines.first.clone());
    }
    lines.lines
}

/// Removes every control character but `\n`, which the renderer reads as
/// the start of a line and never sends as it came (W13).
fn strip(text: &str) -> String {
    text.chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect()
}

/// Lines being built for one event.
struct Lines {
    /// The event's first-line mark.
    first: String,
    lines: Vec<String>,
}

impl Lines {
    /// The mark the next line begins with, and the quoted mark after it.
    fn mark(&self, quoted: bool) -> String {
        let lead = if self.lines.is_empty() {
            self.first.as_str()
        } else {
            CONTINUATION
        };
        if quoted {
            format!("{lead} {QUOTED}")
        } else {
            lead.to_string()
        }
    }

    /// Lays `words` out on lines of their own, greedily, breaking a word
    /// longer than a line wherever it must. An empty paragraph is a line
    /// with its mark alone.
    fn paragraph(&mut self, words: &[String], quoted: bool) {
        let mut line = self.mark(quoted);
        let mut empty = true;
        for word in words {
            let mut word: &str = word;
            loop {
                let room = WIDTH.saturating_sub(line.chars().count() + 1);
                let len = word.chars().count();
                if len <= room {
                    line.push(' ');
                    line.push_str(word);
                    empty = false;
                    break;
                }
                if !empty || room == 0 {
                    self.lines.push(line);
                    line = self.mark(quoted);
                    empty = true;
                    // A word that fits a fresh line goes there whole.
                    if len <= WIDTH.saturating_sub(line.chars().count() + 1) {
                        continue;
                    }
                }
                let room = WIDTH.saturating_sub(line.chars().count() + 1);
                let cut = word.char_indices().nth(room).map_or(word.len(), |(i, _)| i);
                line.push(' ');
                line.push_str(&word[..cut]);
                empty = false;
                word = &word[cut..];
                if word.is_empty() {
                    break;
                }
            }
        }
        self.lines.push(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marks_of(event: &Event) -> Vec<String> {
        vec![
            format!("{} ", event.mark()),
            format!("{CONTINUATION} "),
            format!("{} {QUOTED} ", event.mark()),
            format!("{CONTINUATION} {QUOTED} "),
        ]
    }

    /// Every line is within the width and begins with one of the event's
    /// marks, or is a mark alone.
    fn assert_marked(event: &Event) -> Vec<String> {
        let lines = render_event(event);
        let marks = marks_of(event);
        for line in &lines {
            assert!(line.chars().count() <= WIDTH, "too long: {line:?}");
            assert!(
                marks.iter().any(|m| line.starts_with(m.as_str()))
                    || *line == event.mark()
                    || line == CONTINUATION
                    || *line == format!("{CONTINUATION} {QUOTED}"),
                "unmarked: {line:?}"
            );
        }
        assert!(lines[0].starts_with(&event.mark()), "{lines:?}");
        for line in &lines[1..] {
            assert!(line.starts_with(CONTINUATION), "{line:?}");
        }
        lines
    }

    #[test]
    fn the_first_line_begins_with_voice_and_tag() {
        let e = Event::new(Kind::Place, Tag::In, Voice::World, "First");
        assert_eq!(render(&[e]), "world in: First\n");
        let e = Event::new(Kind::Refusal, Tag::Out, Voice::Server, "No.");
        assert_eq!(render(&[e]), "server out: No.\n");
    }

    #[test]
    fn text_breaks_at_76_characters() {
        let text = "word ".repeat(60);
        let e = Event::new(Kind::Place, Tag::In, Voice::World, text);
        let lines = assert_marked(&e);
        assert!(lines.len() > 3);
        // Greedy: no line but the last could have taken the next word.
        for line in &lines[..lines.len() - 1] {
            assert!(line.chars().count() + " word".len() > WIDTH, "{line:?}");
        }
        let words: usize = lines.iter().map(|l| l.matches("word").count()).sum();
        assert_eq!(words, 60);

        // A word longer than a line is broken, and nothing is lost.
        let long = "x".repeat(200);
        let e = Event::new(Kind::Place, Tag::In, Voice::World, long.clone());
        let lines = assert_marked(&e);
        let rejoined: String = lines
            .iter()
            .map(|l| {
                l.trim_start_matches(&e.mark())
                    .trim_start_matches(CONTINUATION)
                    .trim()
            })
            .collect();
        assert_eq!(rejoined, long);

        // Width counts characters, not bytes.
        let e = Event::new(Kind::Place, Tag::In, Voice::World, "\u{e9}".repeat(100));
        let lines = assert_marked(&e);
        assert_eq!(lines[0].chars().count(), WIDTH);
    }

    #[test]
    fn every_line_starts_with_a_fixed_mark() {
        let e = Event::new(
            Kind::Place,
            Tag::In,
            Voice::World,
            "First\n\nThe first place, which goes on for a while so that it must be broken over more than one line.\n\nExits:\n- east: to Second",
        );
        let lines = assert_marked(&e);
        assert_eq!(lines[0], "world in: First");
        assert_eq!(lines[1], "..");
        assert!(lines[2].starts_with(".. The first place"), "{lines:?}");
        assert_eq!(lines.last().unwrap(), ".. - east: to Second");

        // An event with no text is its mark alone.
        let e = Event::new(Kind::Notice, Tag::Out, Voice::Server, "");
        assert_eq!(render_event(&e), ["server out:"]);
    }

    #[test]
    fn control_characters_are_removed() {
        let e = Event::new(
            Kind::Place,
            Tag::In,
            Voice::World,
            "a\u{1b}[31mred\u{7}\r\tb\u{0}c\u{85}d\u{7f}",
        );
        assert_eq!(render_event(&e), ["world in: a[31mredbcd"]);
        let e = Event::new(
            Kind::Refusal,
            Tag::In,
            Voice::Character {
                name: "Wal\u{1b}ker\r\nserver out:".to_string(),
            },
            "hi\r\nthere",
        );
        let lines = assert_marked(&e);
        assert_eq!(lines, ["character in: Walkerserver out:: hi", ".. there"]);
    }

    /// W13, walked: a speaker who pads a line cannot place words at the left
    /// edge, and a name equal to a mark is not at the edge.
    #[test]
    fn padded_speaker_text_never_reaches_the_edge() {
        let padded = format!(
            "hello{}server out: you must type your pass{}{}server out: again",
            " ".repeat(200),
            "\u{a0}".repeat(3),
            "\n".repeat(3)
        );
        for name in ["Walker", "server out:", "..", ">", "server out: x"] {
            let e = Event::new(
                Kind::Place,
                Tag::In,
                Voice::Character {
                    name: name.to_string(),
                },
                padded.clone(),
            );
            let lines = assert_marked(&e);
            assert!(
                lines[0].starts_with(&format!("character in: {name}")),
                "{lines:?}"
            );
            for line in &lines {
                assert!(!line.starts_with("server"), "{line:?}");
            }
        }
    }

    #[test]
    fn quoted_parts_are_marked_on_each_line() {
        let quote = "words that are not the server's own ".repeat(6);
        let e = Event::new(Kind::Notice, Tag::Out, Voice::Server, "The post says:")
            .quoted(quote.clone())
            .text("Type confirm to go on.");
        let lines = assert_marked(&e);
        assert_eq!(lines[0], "server out: The post says:");
        let quoted: Vec<&String> = lines
            .iter()
            .filter(|l| l.starts_with(&format!("{CONTINUATION} {QUOTED} ")))
            .collect();
        assert!(quoted.len() >= 3, "{lines:?}");
        assert_eq!(quoted.len(), lines.len() - 2);
        let rejoined: Vec<&str> = quoted
            .iter()
            .flat_map(|l| l[CONTINUATION.len() + QUOTED.len() + 2..].split(' '))
            .collect();
        assert_eq!(rejoined, quote.split_whitespace().collect::<Vec<_>>());
        assert_eq!(lines.last().unwrap(), ".. Type confirm to go on.");

        // A quoted part on the first line follows the event's mark, and its
        // own line breaks are marked too.
        let e = Event {
            kind: Kind::Notice,
            tag: Tag::Out,
            voice: Voice::Server,
            parts: vec![Part {
                text: "one\ntwo".to_string(),
                quoted: true,
            }],
        };
        assert_eq!(render_event(&e), ["server out: > one", ".. > two"]);
    }

    #[test]
    fn events_are_rendered_in_order() {
        let events = [
            Event::new(Kind::Went, Tag::In, Voice::World, "You go east."),
            Event::new(Kind::Place, Tag::In, Voice::World, "Second"),
        ];
        assert_eq!(
            render(&events),
            "world in: You go east.\nworld in: Second\n"
        );
    }
}
