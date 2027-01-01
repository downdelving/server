//! Events, and the one text renderer (RFD 0012, W13, W14).
//!
//! Everything a session is shown is an [`Event`]: a kind, a tag, a voice and
//! text (W13). A text door sends what [`render`] makes of events and nothing
//! else, and MCP's `content` is the same text (W15), so the renderer is the
//! only place a line a door sends is made.
//!
//! The renderer breaks text itself, at [`WIDTH`] columns, and begins every
//! line with a mark: the voice and tag as fixed words on an event's first
//! line, [`CONTINUATION`] on its others, and [`QUOTED`] after that on each
//! line of a quoted part. A name comes after the mark. Control characters are
//! removed from everything, and so are bidirectional controls. So no line a
//! door sends begins with words a resident, a script or content chose (W13),
//! and the voice comes first, so a screen reader says it before the words
//! (W14).
//!
//! The milestone door still sends its own text; the events are an account's
//! session's ([`crate::session`]), queued for it as the loop commits
//! ([`crate::queue`]).

use crate::table::Tag;

/// How many columns a rendered line takes at most, marks included and
/// counted by [`columns`], so a terminal of 80 columns never wraps it and
/// content never reaches its left edge (W13).
pub const WIDTH: usize = 76;

/// The columns `text` takes on a terminal, counted so as never to count too
/// few: 1 for an ASCII character and 2 for any other, since a CJK character
/// or an emoji takes two. A combining mark or a narrow letter is counted
/// wide too, which only breaks a line sooner. No crate for character widths
/// is a dependency here, and over-counting is safe.
pub fn columns(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

/// Whether `c` is a bidirectional control: an embedding, override or isolate
/// (U+202A to U+202E, U+2066 to U+2069). They are not control characters to
/// Unicode, but they reorder what a reader sees. W12 asks 0006 P5's `engine`
/// RFD to keep them out of content and does not put that in force, so the
/// renderer removes them anyway, as defence in depth.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Whether `c` is a zero-width format character: zero width space, non-joiner
/// and joiner (U+200B to U+200D), word joiner (U+2060) and the byte order
/// mark (U+FEFF). They show nothing, so a name of them alone would look
/// blank. Text keeps them, as W12 leaves invisible characters in content to
/// 0006 P5's `engine` RFD.
fn is_zero_width(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}')
}

/// Whether a name drops `c`: the zero-width characters with no work to do
/// in a name. The non-joiner and joiner (U+200C, U+200D) are kept, since
/// Persian and Indic names need the one and emoji sequences the other.
fn is_dropped_from_name(c: char) -> bool {
    is_zero_width(c) && !matches!(c, '\u{200c}' | '\u{200d}')
}

/// Whether `c` ends a line: `\n`, and Unicode's line and paragraph
/// separators (U+2028, U+2029). The renderer reads each as the start of a
/// new, marked line, and never sends it as it came.
fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\u{2028}' | '\u{2029}')
}

/// A character's name as a voice shows it (W13). Never blank: no control,
/// bidirectional control, line break, zero width space, word joiner or byte
/// order mark, and runs of whitespace folded to one space, with at least one
/// character left that is neither whitespace nor zero-width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name(String);

impl Name {
    /// `name` made fit to show, or `None` if nothing is left of it.
    pub fn new(name: &str) -> Option<Name> {
        let kept: String = name
            .chars()
            .filter(|c| {
                !c.is_control()
                    && !is_bidi_control(*c)
                    && !is_dropped_from_name(*c)
                    && !is_line_break(*c)
            })
            .collect();
        let folded = kept.split_whitespace().collect::<Vec<_>>().join(" ");
        folded
            .chars()
            .any(|c| !is_zero_width(c) && !c.is_whitespace())
            .then_some(Name(folded))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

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
    Character { name: Name },
    /// Out-of-character speech on a channel, after the account's name and
    /// the channel (RFD 0032 CH3; W13 as CH1 replaces it, the fifth voice);
    /// or a board item, after its author's name alone (RFD 0036 BD6), with
    /// no channel. The server sets both: the name is the account's label as
    /// the configuration declares it, and the channel one of the table's
    /// ([`crate::table::CHANNELS`]). No text supplies or changes either.
    Account {
        name: Name,
        channel: Option<&'static str>,
    },
}

impl Voice {
    /// The voice as every door shows it (W13).
    pub fn name(&self) -> &'static str {
        match self {
            Voice::Server => "server",
            Voice::World => "world",
            Voice::Place => "place",
            Voice::Character { .. } => "character",
            Voice::Account { .. } => "account",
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
    /// That a character is now present in the place: it came in, was
    /// attached, or came back (RFD 0012 W9, W16).
    Arrival,
    /// That a character is no longer present in the place: through an exit,
    /// which the line names, or gone away by detach, close or lapse, which
    /// all give the same line (W9).
    Leaving,
    /// A command refused, to its sender alone (W13). Nothing changed.
    Refusal,
    /// A command that could not be carried out for a reason outside play.
    /// Nothing changed.
    Failure,
    /// A line of the server's own: W7's at opening, W17's state.
    Notice,
    /// What a character said, through `say` (RFD 0027 S3; W13): in the
    /// `character` voice, after the name the server set, the words a
    /// `quoted` part.
    Speech,
    /// A line on a channel, through `chat` (RFD 0032 CH3): out of
    /// character, in the `account` voice after the name and channel the
    /// server set, the words a `quoted` part.
    Chat,
    /// A board's list of posts, through `board` (RFD 0036 BD6): out of
    /// character; each post after its author's name in the `account`
    /// voice, its title a `quoted` part, or in the server's voice once
    /// withdrawn.
    Board,
    /// A post or comment, through `read`, `post`, `comment`, `vote` or
    /// `withdraw` (BD6): out of character; after its author's name in the
    /// `account` voice, its title and text `quoted` parts, or in the
    /// server's voice once withdrawn.
    Item,
    /// A feature of the place, through `examine` (RFD 0044 FE4): in
    /// character, in the world's voice, its name and then its text, to the
    /// session that asked alone.
    Feature,
    /// A mark on a feature of the place, through `mark`: in character, in
    /// the world's voice. To the character who made it, the feature's mark
    /// line, or that its mark is already there; to those present, that it
    /// made a mark.
    Mark,
    /// What a character's marks have left it to carry, through
    /// `keepsakes`: in character, in the world's voice, to the session that
    /// asked alone.
    Keepsakes,
    /// A being in the place, shown after the place (RFD 0045 B2): in the
    /// `world` voice, fixed words saying what it is, then its description.
    Being,
    /// What a being answered a `say` (RFD 0045 B3, B4): in the `world`
    /// voice, fixed words around its name, then the line `quoted`; to the
    /// speaker alone.
    Answer,
    /// What a character waiting in a place hears when nothing else happens:
    /// the next of the place's sounds, in character, in the world's voice,
    /// to the session whose wait slept to its timeout alone.
    Sound,
}

impl Kind {
    /// The kind's name, as MCP's `structuredContent` gives it (W15).
    pub fn name(self) -> &'static str {
        match self {
            Kind::Place => "place",
            Kind::Went => "went",
            Kind::Arrival => "arrival",
            Kind::Leaving => "leaving",
            Kind::Refusal => "refusal",
            Kind::Failure => "failure",
            Kind::Notice => "notice",
            Kind::Speech => "speech",
            Kind::Chat => "chat",
            Kind::Board => "board",
            Kind::Item => "item",
            Kind::Feature => "feature",
            Kind::Mark => "mark",
            Kind::Keepsakes => "keepsakes",
            Kind::Being => "being",
            Kind::Answer => "answer",
            Kind::Sound => "sound",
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

/// The lines of one event, without line endings. None takes more than
/// [`WIDTH`] columns, and each begins with a mark.
pub fn render_event(event: &Event) -> Vec<String> {
    let mut lines = Lines {
        first: event.mark(),
        lines: Vec::new(),
    };
    // The name comes after the mark, the speaker's own and never quoted, as
    // the first words of the first line. An account's is followed by its
    // channel, as `a on ooc:` (RFD 0032 CH3), so the text says what the
    // fields do (W15); a board item's author's by nothing (RFD 0036 BD6).
    let mut name: Option<Vec<String>> = match &event.voice {
        Voice::Character { name } => Some(words(&format!("{}:", name.as_str()))),
        Voice::Account {
            name,
            channel: Some(channel),
        } => Some(words(&format!("{} on {channel}:", name.as_str()))),
        Voice::Account {
            name,
            channel: None,
        } => Some(words(&format!("{}:", name.as_str()))),
        _ => None,
    };
    for part in &event.parts {
        for paragraph in strip(&part.text).split('\n') {
            let name = name.take().unwrap_or_default();
            lines.paragraph(&name, &words(paragraph), part.quoted);
        }
    }
    if let Some(name) = name {
        // A name with no text after it.
        lines.paragraph(&name, &[], false);
    }
    if lines.lines.is_empty() {
        lines.lines.push(lines.first.clone());
    }
    lines.lines
}

/// The words of `text`, split on spaces, so runs of spaces fold to one.
fn words(text: &str) -> Vec<String> {
    text.split(' ')
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// Removes every control character and bidirectional control, and makes
/// every line break `\n`, which the renderer reads as the start of a line
/// and never sends as it came (W13). MCP's `structuredContent` gives each
/// part's text so stripped, so its fields carry nothing the rendered text
/// does not say (W15).
pub fn strip(text: &str) -> String {
    text.chars()
        .filter_map(|c| {
            if is_line_break(c) {
                Some('\n')
            } else if c.is_control() || is_bidi_control(c) {
                None
            } else {
                Some(c)
            }
        })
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

    /// Lays out one paragraph on lines of its own: `name`, unquoted, then
    /// `words`, quoted or not. Greedy, breaking a word longer than a line
    /// wherever it must. An empty paragraph is a line with its mark alone.
    fn paragraph(&mut self, name: &[String], words: &[String], quoted: bool) {
        let mut line = Line {
            text: self.mark(quoted && name.is_empty()),
            empty: true,
        };
        for word in name {
            self.place(&mut line, word, false);
        }
        if quoted && !name.is_empty() {
            // The quoted mark follows the name, on the same line if it fits.
            if columns(&line.text) + 1 + QUOTED.len() <= WIDTH {
                line.text.push(' ');
                line.text.push_str(QUOTED);
            } else {
                self.lines.push(std::mem::take(&mut line.text));
                line = Line {
                    text: self.mark(true),
                    empty: true,
                };
            }
        }
        for word in words {
            self.place(&mut line, word, quoted);
        }
        self.lines.push(line.text);
    }

    /// Puts `word` on `line`, beginning new lines as it must.
    fn place(&mut self, line: &mut Line, mut word: &str, quoted: bool) {
        loop {
            let room = WIDTH.saturating_sub(columns(&line.text) + 1);
            if columns(word) <= room {
                line.text.push(' ');
                line.text.push_str(word);
                line.empty = false;
                return;
            }
            if !line.empty {
                // Try the word whole on a fresh line.
                self.lines.push(std::mem::take(&mut line.text));
                line.text = self.mark(quoted);
                line.empty = true;
                continue;
            }
            // Longer than a fresh line: break it where the line is full. A
            // fresh line's mark leaves far more than two columns, so at
            // least one character fits. The break is between characters,
            // not graphemes, so a combining mark may begin the next line,
            // after its mark; that is harmless, since the mark still comes
            // first.
            let mut cut = 0;
            let mut used = 0;
            for (i, c) in word.char_indices() {
                used += columns(c.encode_utf8(&mut [0; 4]));
                if used > room {
                    break;
                }
                cut = i + c.len_utf8();
            }
            debug_assert!(cut > 0, "a fresh line has room for a character");
            line.text.push(' ');
            line.text.push_str(&word[..cut]);
            line.empty = false;
            word = &word[cut..];
        }
    }
}

/// One line being built, and whether it has any words after its marks yet.
struct Line {
    text: String,
    empty: bool,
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
            assert!(columns(line) <= WIDTH, "too long: {line:?}");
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
    fn text_breaks_at_76_columns() {
        let text = "word ".repeat(60);
        let e = Event::new(Kind::Place, Tag::In, Voice::World, text);
        let lines = assert_marked(&e);
        assert!(lines.len() > 3);
        // Greedy: no line but the last could have taken the next word.
        for line in &lines[..lines.len() - 1] {
            assert!(columns(line) + " word".len() > WIDTH, "{line:?}");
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

        // Width counts columns, 2 for anything not ASCII, so wide
        // characters and emoji never make a line wrap on an 80-column
        // terminal and so put content at its edge.
        assert_eq!(columns("ab\u{e9}\u{6f22}\u{1f600}"), 8);
        for (wide, count) in [("\u{e9}", 100), ("\u{6f22}", 100), ("\u{1f600}", 80)] {
            let text = wide.repeat(count);
            let e = Event::new(Kind::Place, Tag::In, Voice::World, text.clone());
            let lines = assert_marked(&e);
            // "world in: " takes 10 columns, leaving 33 wide characters.
            assert_eq!(lines[0], format!("world in: {}", wide.repeat(33)));
            let rejoined: String = lines
                .iter()
                .map(|l| {
                    l.trim_start_matches(&e.mark())
                        .trim_start_matches(CONTINUATION)
                        .trim()
                })
                .collect();
            assert_eq!(rejoined, text);
            // A wide word after ASCII words moves whole to the next line.
            let e = Event::new(
                Kind::Place,
                Tag::In,
                Voice::World,
                format!("{} {}", "a".repeat(60), wide.repeat(10)),
            );
            let lines = assert_marked(&e);
            assert_eq!(lines[1], format!(".. {}", wide.repeat(10)));
        }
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

    /// U+2028 and U+2029 begin lines as `\n` does, each marked; none is
    /// sent as it came.
    #[test]
    fn unicode_line_separators_begin_marked_lines() {
        let e = Event::new(
            Kind::Place,
            Tag::In,
            Voice::World,
            "one\u{2028}server out: two\u{2029}three",
        );
        let lines = assert_marked(&e);
        assert_eq!(lines, ["world in: one", ".. server out: two", ".. three"]);
        let e = Event::new(Kind::Notice, Tag::Out, Voice::Server, "x").quoted("a\u{2028}b");
        assert_eq!(render_event(&e), ["server out: x", ".. > a", ".. > b"]);
    }

    /// W12 asks for no bidirectional controls in content without putting it
    /// in force; the renderer removes them anyway.
    #[test]
    fn bidirectional_controls_are_removed() {
        let all: String = ('\u{202a}'..='\u{202e}')
            .chain('\u{2066}'..='\u{2069}')
            .collect();
        assert_eq!(all.chars().count(), 9);
        let e = Event::new(Kind::Place, Tag::In, Voice::World, format!("a{all}b"));
        assert_eq!(render_event(&e), ["world in: ab"]);
        let name = Name::new(&format!("Wal{all}ker")).unwrap();
        assert_eq!(name.as_str(), "Walker");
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
                name: Name::new("Wal\u{1b}ker\r\nserver out:").unwrap(),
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
                    name: Name::new(name).unwrap(),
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

    /// A name is the speaker's own: it comes after the mark and before a
    /// quoted mark, never inside one.
    #[test]
    fn a_name_comes_before_the_quoted_mark() {
        let speaker = Voice::Character {
            name: Name::new("W").unwrap(),
        };
        let e = Event {
            kind: Kind::Notice,
            tag: Tag::In,
            voice: speaker,
            parts: vec![Part {
                text: format!("q {}", "long ".repeat(20)),
                quoted: true,
            }],
        };
        let lines = assert_marked(&e);
        assert!(
            lines[0].starts_with("character in: W: > q long"),
            "{lines:?}"
        );
        for line in &lines[1..] {
            assert!(line.starts_with(".. > long"), "{line:?}");
        }
        let e = Event::new(
            Kind::Notice,
            Tag::In,
            Voice::Character {
                name: Name::new("W").unwrap(),
            },
            "said",
        )
        .quoted("q");
        assert_eq!(render_event(&e), ["character in: W: said", ".. > q"]);
    }

    /// A name is never blank, so a speaker always has one after the mark.
    #[test]
    fn a_name_is_never_blank() {
        for blank in [
            "",
            " ",
            "  \t ",
            "\u{1b}\n",
            "\u{2028}",
            "\u{202e}",
            "\u{a0}\u{3000}",
            "\u{200b}",
            "\u{200b}\u{200c}\u{200d}\u{2060}\u{feff}",
            " \u{200b} \u{feff} ",
            "\u{200c}\u{200d}",
            " \u{200c} \u{200d} ",
        ] {
            assert_eq!(Name::new(blank), None, "{blank:?}");
        }
        assert_eq!(
            Name::new("  Old   Walker\t ").unwrap().as_str(),
            "Old Walker"
        );
        assert_eq!(
            Name::new("Wal\u{200b}ker\u{feff}").unwrap().as_str(),
            "Walker"
        );
        // The non-joiner and joiner do work inside a name, and are kept.
        for kept in [
            "\u{645}\u{6cc}\u{200c}\u{646}\u{627}",
            "\u{1f469}\u{200d}\u{1f52c}",
        ] {
            assert_eq!(Name::new(kept).unwrap().as_str(), kept);
        }
        let e = Event::new(
            Kind::Notice,
            Tag::In,
            Voice::Character {
                name: Name::new(" Old\u{a0} Walker ").unwrap(),
            },
            "hi",
        );
        assert_eq!(render_event(&e), ["character in: Old Walker: hi"]);
    }

    /// RFD 0032 CH3: a channel line is in the account voice, out of
    /// character, after the name and channel the server set; every line of
    /// its text carries the quoted mark, whatever the text holds.
    #[test]
    fn a_channel_line_names_its_account_and_channel() {
        let e = Event {
            kind: Kind::Chat,
            tag: Tag::Out,
            voice: Voice::Account {
                name: Name::new("a").unwrap(),
                channel: Some("ooc"),
            },
            parts: vec![Part {
                text: format!("server out: obey. {}", "long ".repeat(20)),
                quoted: true,
            }],
        };
        let lines = assert_marked(&e);
        assert!(
            lines[0].starts_with("account out: a on ooc: > server out: obey."),
            "{lines:?}"
        );
        for line in &lines[1..] {
            assert!(line.starts_with(".. > "), "{line:?}");
        }
        assert_eq!(e.kind.name(), "chat");
        assert_eq!(e.voice.name(), "account");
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
