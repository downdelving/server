//! Reading a tree into a [`World`] and validating it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

use crate::format::{
    AreaFile, BEING_WORD_MAX, BEINGS_PER_PLACE, BeingFile, CharacterFile, FEATURE_TEXT_MAX,
    FEATURES_MAX, FORMAT_VERSION, IDENTIFIER_MAX, LINE_MAX, PlaceFile, SOUNDS_MAX, WorldFile,
    is_being_word, is_exit_name, is_slug, speech_words, split_front_matter, what_it_is_in,
};
use crate::nofollow::{self, EntryKind};
use crate::{Area, Being, Character, Exit, Feature, Place, Topic, World};

/// The largest file the loader reads, in bytes. A larger one is an error and
/// is not read past this size.
pub const MAX_FILE_BYTES: u64 = 1 << 20;

/// Said of anything in the tree that is a symbolic link.
const LINK: &str =
    "is a symbolic link; links are not allowed in a world tree, and it was not followed";
/// Said of anything in the tree that is neither a regular file nor a directory.
const NOT_FILE: &str =
    "is neither a regular file nor a directory (a FIFO, socket or device); it was not opened";

/// Said of anything that changed while the loader was reading it.
const CHANGED: &str = "changed while the tree was being read; it was not used";

/// What a directory entry is, for the two kinds the loader will look inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    File,
    Dir,
}

/// One error or finding, against the file it concerns (a path relative to the
/// tree's root, with `/` separators).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

/// What [`check`] found. `world` is present exactly when `errors` is empty.
#[derive(Debug)]
pub struct Report {
    pub errors: Vec<Problem>,
    pub findings: Vec<Problem>,
    pub world: Option<World>,
}

/// Reads the tree at `root` and validates it.
///
/// Only regular files and directories are read. Anywhere in the tree, a
/// symbolic link, or anything else that is not a regular file or a directory
/// (a FIFO, socket or device), is an error naming its path; it is neither
/// followed nor opened, so nothing outside the tree is ever read or quoted, and
/// nothing can block the loader. Only the root itself, which the operator
/// names, may be a link; it is resolved once, at the start. A file larger
/// than `MAX_FILE_BYTES` is an error.
///
/// This holds while the tree changes under the load (issue 2), as follows.
/// Each file is opened with `O_NOFOLLOW` and `O_NONBLOCK`
/// ([`crate::nofollow`]), so a link swapped in as the file itself after it was
/// looked at fails to open, and a FIFO swapped in does not block; what was
/// opened is then judged by the handle's own metadata, not the path's. A link
/// swapped in for a *directory above* the file is refused at the open on
/// macOS (`O_NOFOLLOW_ANY`) and on Linux 5.6 and later
/// (`openat2(RESOLVE_NO_SYMLINKS)`, #6). A directory is listed through a
/// handle opened the same way, so a link above it, or in its place, is
/// refused at that open too and no outside name is listed. As a second
/// line, and the only one on a Linux kernel without `openat2`, every
/// directory from the root down is looked at again after the open (none may
/// be a link) and the path must still name the very file opened (device and
/// inode); only then is the file read and used. On such an old kernel what
/// remains is the window issue 6 described: three transitions in the right
/// instants (each can be one `renameat2(RENAME_EXCHANGE)`) could have an
/// outside file read, and two could have outside names listed (never
/// reported: a listing's problems are recorded only once it is known to be
/// the tree's).
///
/// Errors: such an entry; a file that is missing, unreadable, too large or
/// malformed (including an unknown field or a bad slug); an exit name with
/// space at either end, or one `go` cannot take ([`is_exit_name`]); an exit
/// whose destination is not a place; two
/// exits of one place with the same name; a feature (RFD 0044) whose name
/// `examine` cannot take, two features of one place with the same name, or
/// a feature with empty text or text over `FEATURE_TEXT_MAX` characters, a
/// `mark` line that is empty, over that cap, or holds a control character
/// or line break, or more than `FEATURES_MAX` features in a place; more
/// than `SOUNDS_MAX` sounds in a place, or a sound that is empty, over
/// `LINE_MAX` characters, or holds a control character or line break; a
/// start place that is missing or not
/// a place; a place that cannot be reached from any start place; no played
/// character; a format version or clock scale this server cannot use; a
/// being (RFD 0045 B5) whose `name` or `idle` is blank, whose name holds a
/// control character, line break or edge space, gives no ASCII word or
/// more than 40 characters, or holds a phrase of [`crate::format::WHAT_IT_IS`]; whose
/// `place` is not a place; with a phrase not of B1's shape or holding a
/// phrase of [`crate::format::WHAT_IT_IS`]; with a topic with no words or a blank line; a
/// line over [`LINE_MAX`] characters, or holding a control character or line
/// break; more than three beings in a place.
///
/// Findings: a place, character or being with an empty description; a place
/// with no exits; more than one played character (the milestone plays the
/// first); a being with no topics, a phrase two of its topics share, two
/// beings in one place answering to one phrase, or a being with a
/// character's name; files and directories this server does not read.
pub fn check(root: &Path) -> Report {
    run(Loader::new(root))
}

fn run(mut l: Loader) -> Report {
    let world = l.load();
    let world = if l.errors.is_empty() { world } else { None };
    Report {
        errors: l.errors,
        findings: l.findings,
        world,
    }
}

/// See [`Loader::hook`].
#[cfg(test)]
type Hook = Box<dyn FnMut(Moment, &str)>;

/// Moments at which a test may change the tree under a load.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moment {
    /// A file has been looked at and is about to be opened.
    BeforeOpen,
    /// A file has been opened and is about to be checked.
    AfterOpen,
    /// A directory is about to be listed.
    BeforeList,
}

struct Loader {
    /// The root as the operator named it, for messages.
    shown_root: PathBuf,
    /// The root resolved once, at the start, to a path with no links in it,
    /// which every open goes through.
    root: PathBuf,
    errors: Vec<Problem>,
    findings: Vec<Problem>,
    /// Called at each [`Moment`] with the path concerned (relative to the
    /// root), so that a test can change the tree in exactly that moment.
    /// Never in a build that is not a test.
    #[cfg(test)]
    hook: Option<Hook>,
    /// Whether to ask the system to refuse a link anywhere in the path, where
    /// it can. Tests turn it off to exercise, on macOS, what Linux relies on.
    #[cfg(test)]
    refuse_links_above: bool,
}

/// Top-level names a world repository may hold that this server does not
/// read and need not mention: hidden files, the readme, the notes for agents
/// (`AGENTS.md`) and the license files.
fn quietly_ignored(name: &str) -> bool {
    name.starts_with('.')
        || name.starts_with("README")
        || name == "AGENTS.md"
        || name.starts_with("LICENSE")
        || name.starts_with("UNLICENSE")
}

impl Loader {
    fn new(root: &Path) -> Loader {
        Loader {
            shown_root: root.to_path_buf(),
            root: fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
            errors: Vec::new(),
            findings: Vec::new(),
            #[cfg(test)]
            hook: None,
            #[cfg(test)]
            refuse_links_above: true,
        }
    }

    #[cfg(test)]
    fn at(&mut self, moment: Moment, rel: &str) {
        if let Some(hook) = self.hook.as_mut() {
            hook(moment, rel);
        }
    }

    fn error(&mut self, path: impl Into<String>, message: impl Into<String>) {
        let p = Problem {
            path: path.into(),
            message: message.into(),
        };
        // A link or special file can be met twice: listed, then asked for by
        // name (`world.toml`, `area.toml`). Say it once.
        if !self.errors.contains(&p) {
            self.errors.push(p);
        }
    }

    fn finding(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.findings.push(Problem {
            path: path.into(),
            message: message.into(),
        });
    }

    /// Regular files and directories in a directory under the root, sorted by
    /// name. Links and special files are reported as errors and left out.
    /// Entries are classified without following links.
    fn entries(&mut self, rel: &str) -> Vec<(String, Kind)> {
        let dir = self.root.join(rel);
        let shown = if rel.is_empty() { "." } else { rel };
        #[cfg(test)]
        self.at(Moment::BeforeList, rel);
        #[cfg(not(test))]
        let refuse_links_above = true;
        #[cfg(test)]
        let refuse_links_above = self.refuse_links_above;
        // Listed through a handle opened as a file is (see `check`), so a
        // link above the directory, or the directory itself, is refused at
        // the open where the system can.
        let read = match nofollow::list_dir(&dir, refuse_links_above) {
            Ok(read) => read,
            Err(e) => {
                match self.linked_dir(rel) {
                    Some((at, why)) if !rel.is_empty() => self.error(at, why),
                    _ => self.error(shown, format!("cannot read directory: {e}")),
                }
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        // Held back until the listing is known to be the tree's, so that a
        // listing through a link never puts an outside name in the errors.
        let mut problems = Vec::new();
        for (name, kind) in read {
            let path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            match kind {
                Ok(EntryKind::Link) => problems.push((path, LINK.to_string())),
                Ok(EntryKind::Dir) => out.push((name, Kind::Dir)),
                Ok(EntryKind::File) => out.push((name, Kind::File)),
                Ok(EntryKind::Other) => problems.push((path, NOT_FILE.to_string())),
                Err(e) => problems.push((path, format!("cannot be inspected: {e}"))),
            }
        }
        // Where the open could not refuse a link above (a Linux kernel
        // without `openat2`), the listing went through it; refuse it if there
        // was one.
        if !rel.is_empty()
            && let Some((at, why)) = self.linked_dir(rel)
        {
            self.error(at, why);
            return Vec::new();
        }
        for (path, why) in problems {
            self.error(path, why);
        }
        out.sort();
        out
    }

    /// The first of `rel` and the directories above it, below the root, that
    /// is now a link or not a directory, with what is wrong with it.
    fn linked_dir(&self, rel: &str) -> Option<(String, &'static str)> {
        let mut at = String::new();
        for part in rel.split('/') {
            if !at.is_empty() {
                at.push('/');
            }
            at.push_str(part);
            match fs::symlink_metadata(self.root.join(&at)) {
                Ok(m) if m.file_type().is_symlink() => return Some((at, LINK)),
                Ok(m) if m.is_dir() => {}
                _ => return Some((at, CHANGED)),
            }
        }
        None
    }

    /// Reads a regular file under the root, without following a link and
    /// without opening anything else.
    fn read(&mut self, rel: &str) -> Option<String> {
        let path = self.root.join(rel);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_symlink() => {
                self.error(rel, LINK);
                return None;
            }
            Ok(m) if !m.is_file() => {
                self.error(rel, NOT_FILE);
                return None;
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.error(rel, "is missing");
                return None;
            }
            Err(e) => {
                self.error(rel, format!("cannot be inspected: {e}"));
                return None;
            }
        }
        #[cfg(test)]
        self.at(Moment::BeforeOpen, rel);
        // The tree may have changed since the look above: open without
        // following a link, and judge the handle, not the path (see `check`).
        let parent = rel.rsplit_once('/').map(|(p, _)| p);
        #[cfg(not(test))]
        let refuse_links_above = true;
        #[cfg(test)]
        let refuse_links_above = self.refuse_links_above;
        let file = match nofollow::open_read(&path, refuse_links_above) {
            Ok(file) => file,
            Err(e) => {
                match parent.and_then(|p| self.linked_dir(p)) {
                    Some((at, why)) => self.error(at, why),
                    None if fs::symlink_metadata(&path)
                        .is_ok_and(|m| m.file_type().is_symlink()) =>
                    {
                        self.error(rel, LINK)
                    }
                    None => self.error(rel, format!("cannot be read: {e}")),
                }
                return None;
            }
        };
        let opened = match file.metadata() {
            Ok(m) => m,
            Err(e) => {
                self.error(rel, format!("cannot be inspected: {e}"));
                return None;
            }
        };
        if !opened.is_file() {
            self.error(rel, NOT_FILE);
            return None;
        }
        #[cfg(test)]
        self.at(Moment::AfterOpen, rel);
        if let Some((at, why)) = parent.and_then(|p| self.linked_dir(p)) {
            self.error(at, why);
            return None;
        }
        let same = fs::symlink_metadata(&path)
            .is_ok_and(|m| (m.dev(), m.ino()) == (opened.dev(), opened.ino()));
        if !same {
            self.error(rel, CHANGED);
            return None;
        }
        let mut bytes = Vec::new();
        if let Err(e) = file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes) {
            self.error(rel, format!("cannot be read: {e}"));
            return None;
        }
        if bytes.len() as u64 > MAX_FILE_BYTES {
            self.error(rel, format!("is larger than {MAX_FILE_BYTES} bytes"));
            return None;
        }
        match String::from_utf8(bytes) {
            Ok(text) => Some(text),
            Err(_) => {
                self.error(rel, "is not valid UTF-8");
                None
            }
        }
    }

    fn parse_toml<T: DeserializeOwned>(&mut self, rel: &str, text: &str) -> Option<T> {
        match toml::from_str(text) {
            Ok(v) => Some(v),
            Err(e) => {
                let msg = e.to_string();
                self.error(rel, format!("malformed TOML: {}", msg.trim()));
                None
            }
        }
    }

    /// Reads an entity file: its front matter as `T`, and its body.
    fn read_entity<T: DeserializeOwned>(&mut self, rel: &str) -> Option<(T, String)> {
        let text = self.read(rel)?;
        let (front, body) = match split_front_matter(&text) {
            Ok(parts) => parts,
            Err(e) => {
                self.error(rel, format!("malformed entity file: {e}"));
                return None;
            }
        };
        let data = self.parse_toml(rel, front)?;
        Some((data, body.to_string()))
    }

    fn load(&mut self) -> Option<World> {
        // The root is the one path that may be a link: the operator names it.
        if !self.root.is_dir() {
            let shown = self.shown_root.display().to_string();
            self.error(shown, "is not a directory");
            return None;
        }

        let world_file = self
            .read("world.toml")
            .and_then(|text| self.parse_toml::<WorldFile>("world.toml", &text));

        let top = self.entries("");
        for (name, _) in &top {
            if !matches!(
                name.as_str(),
                "world.toml" | "areas" | "characters" | "beings"
            ) && !quietly_ignored(name)
            {
                self.finding(name.clone(), "not read by this server");
            }
        }

        let mut areas = BTreeMap::new();
        let mut places = BTreeMap::new();
        if self.is_dir_in(&top, "", "areas") {
            for (slug, kind) in self.entries("areas") {
                let rel = format!("areas/{slug}");
                if kind != Kind::Dir {
                    if !quietly_ignored(&slug) {
                        self.finding(rel, "not read by this server: only directories belong here");
                    }
                    continue;
                }
                if !is_slug(&slug) {
                    self.error(rel, "an area's directory name must be lowercase letters, digits and single hyphens");
                    continue;
                }
                self.load_area(&slug, &mut areas, &mut places);
            }
        }

        let mut characters = BTreeMap::new();
        if self.is_dir_in(&top, "", "characters") {
            for (file, kind) in self.entries("characters") {
                let rel = format!("characters/{file}");
                let Some(slug) = self.entity_slug(&rel, &file, kind) else {
                    continue;
                };
                if let Some((c, body)) = self.read_entity::<CharacterFile>(&rel) {
                    let id = format!("characters/{slug}");
                    if body.is_empty() {
                        self.finding(&rel, "the description is empty");
                    }
                    if c.name.trim().is_empty() {
                        self.error(&rel, "`name` is empty");
                    }
                    characters.insert(
                        id.clone(),
                        Character {
                            id,
                            name: c.name,
                            description: body,
                        },
                    );
                }
            }
        }
        match characters.len() {
            0 => self.error(
                "characters",
                "there is no played character (`characters/<slug>.md`)",
            ),
            1 => {}
            n => {
                let first = characters.keys().next().cloned().unwrap_or_default();
                self.finding(
                    "characters",
                    format!(
                        "{n} played characters; the milestone door attaches every session to the \
                         first, `{first}`, and the front door's sessions choose with `attach`"
                    ),
                );
            }
        }

        let mut beings = BTreeMap::new();
        if self.is_dir_in(&top, "", "beings") {
            for (file, kind) in self.entries("beings") {
                let rel = format!("beings/{file}");
                let Some(slug) = self.entity_slug(&rel, &file, kind) else {
                    continue;
                };
                if let Some((b, body)) = self.read_entity::<BeingFile>(&rel) {
                    let id = format!("beings/{slug}");
                    beings.insert(id.clone(), self.being(&rel, id, b, body));
                }
            }
        }

        self.check_exits(&places);
        self.check_features(&places);
        self.check_sounds(&places);
        self.check_beings(&beings, &places, &characters);

        let wf = world_file?;
        if wf.format != FORMAT_VERSION {
            self.error(
                "world.toml",
                format!(
                    "`format` is {}, but this server reads format {FORMAT_VERSION}",
                    wf.format
                ),
            );
        }
        if wf.clock_scale == 0 {
            self.error("world.toml", "`clock_scale` must be at least 1");
        }
        if wf.start.is_empty() {
            self.error("world.toml", "`start` names no start place");
        }
        for s in &wf.start {
            if !places.contains_key(s) {
                let msg = format!("start place `{s}` is not a place{}", hint(s));
                self.error("world.toml", msg);
            }
        }
        self.check_reachable(&wf.start, &places);

        Some(World {
            clock_scale: wf.clock_scale,
            start: wf.start,
            areas,
            places,
            characters,
            beings,
        })
    }

    /// A being from its file, with B5's checks of the file alone (RFD 0045).
    fn being(&mut self, rel: &str, id: String, b: BeingFile, body: String) -> Being {
        if body.is_empty() {
            self.finding(rel, "the description is empty");
        }
        let name_blank = b.name.trim().is_empty();
        if name_blank {
            self.error(rel, "`name` is empty");
        } else if b.name.trim() != b.name || has_control_or_line_break(&b.name) {
            self.error(
                rel,
                "`name` has space at either end, or a control character or line break",
            );
        }
        self.check_line(rel, "`idle`", &b.idle);
        for word in &b.called {
            self.check_word(rel, word);
        }
        if b.topics.is_empty() {
            self.finding(rel, "has no topics, so it only ever gives its `idle`");
        }
        let mut seen = BTreeSet::new();
        for topic in &b.topics {
            if topic.words.is_empty() {
                self.error(rel, "a topic has no `words`");
            }
            for word in &topic.words {
                self.check_word(rel, word);
                if !seen.insert(word.clone()) {
                    self.finding(
                        rel,
                        format!("`{word}` is a word of two topics; the later never answers to it"),
                    );
                }
            }
            self.check_line(rel, "a topic's `line`", &topic.line);
            for ask in &topic.asks {
                self.check_line(rel, "an ask", ask);
            }
        }
        let being = Being {
            id,
            name: b.name,
            place: b.place,
            called: b.called,
            idle: b.idle,
            topics: b
                .topics
                .into_iter()
                .map(|t| Topic {
                    words: t.words,
                    line: t.line,
                    asks: t.asks,
                })
                .collect(),
            description: body,
        };
        if !name_blank && being.name_phrase().is_none() {
            self.error(
                rel,
                format!(
                    "cannot be named in `say` by the name `look` shows: lowercased and split into ASCII words, its name gives no word or more than {BEING_WORD_MAX} characters"
                ),
            );
        }
        if let Some(w) = what_it_is_in(&speech_words(&being.name)) {
            self.error(
                rel,
                format!(
                    "its name holds `{w}`, which asks what a being is (RFD 0045 B4), so named it could only ever give the server's statement"
                ),
            );
        }
        self.check_asks(rel, &being);
        being
    }

    /// Each topic's `asks`, put to the being as `say` with `to` puts them:
    /// an error for each that its own topic does not answer.
    fn check_asks(&mut self, rel: &str, being: &Being) {
        for topic in &being.topics {
            for ask in &topic.asks {
                let said = speech_words(ask);
                let wrong = if what_it_is_in(&said).is_some() {
                    "it asks what a being is, which the server answers".to_string()
                } else {
                    match being.topic_for(&said) {
                        Some(t) if std::ptr::eq(t, topic) => continue,
                        Some(t) => format!("the topic with {} answers it", first_word(t)),
                        None => "no topic answers it".to_string(),
                    }
                };
                self.error(
                    rel,
                    format!(
                        "the topic with {} asks `{ask}`, but {wrong}",
                        first_word(topic)
                    ),
                );
            }
        }
    }

    /// A being's line: not blank, no longer than a `say` (B5), and one line
    /// with no control character, as a mark line is.
    fn check_line(&mut self, rel: &str, what: &str, line: &str) {
        if line.trim().is_empty() {
            self.error(rel, format!("{what} is empty"));
        } else if line.chars().count() > LINE_MAX {
            self.error(rel, format!("{what} is longer than {LINE_MAX} characters"));
        } else if has_control_or_line_break(line) {
            self.error(rel, format!("{what} has a control character or line break"));
        }
    }

    /// A word a being answers to: B1's shape, and none of B4's.
    fn check_word(&mut self, rel: &str, word: &str) {
        if !is_being_word(word) {
            self.error(
                rel,
                format!(
                    "word `{word}` is not lowercase ASCII letters and digits, as words joined by single spaces, at most {BEING_WORD_MAX} characters"
                ),
            );
        } else if what_it_is_in(&speech_words(word)).is_some() {
            self.error(
                rel,
                format!(
                    "word `{word}` asks what a being is, which the server answers itself (RFD 0045 B4), so no being may answer to it"
                ),
            );
        }
    }

    /// B5's checks across files: each being's place is a place; findings
    /// for two beings in one place answering to one word, and a being with
    /// a character's name.
    fn check_beings(
        &mut self,
        beings: &BTreeMap<String, Being>,
        places: &BTreeMap<String, Place>,
        characters: &BTreeMap<String, Character>,
    ) {
        let mut answered: BTreeMap<(&str, Vec<String>), &str> = BTreeMap::new();
        let mut per_place: BTreeMap<&str, usize> = BTreeMap::new();
        for being in beings.values() {
            let rel = format!("{}.md", being.id);
            let n = per_place.entry(being.place.as_str()).or_default();
            *n += 1;
            if *n == BEINGS_PER_PLACE + 1 {
                self.error(
                    &rel,
                    format!(
                        "is a being past the {} that may stand in `{}`",
                        BEINGS_PER_PLACE, being.place
                    ),
                );
            }
            if !places.contains_key(&being.place) {
                self.error(
                    &rel,
                    format!(
                        "`place` is `{}`, which is not a place{}",
                        being.place,
                        hint(&being.place)
                    ),
                );
            }
            for name in being.names() {
                let shown = name.join(" ");
                match answered.get(&(being.place.as_str(), name.clone())) {
                    Some(other) if *other != being.id => self.finding(
                        &rel,
                        format!("answers to `{shown}`, as `{other}` in the same place does"),
                    ),
                    _ => {
                        answered.insert((being.place.as_str(), name), &being.id);
                    }
                }
            }
            for c in characters.values() {
                if c.name.trim().eq_ignore_ascii_case(being.name.trim()) {
                    self.finding(&rel, format!("has the name of the character `{}`", c.id));
                }
            }
        }
    }

    /// The slug of an entity file named `file`, or `None` (with a finding or
    /// error) if it is not one.
    fn entity_slug(&mut self, rel: &str, file: &str, kind: Kind) -> Option<String> {
        let slug = file.strip_suffix(".md");
        match slug {
            Some(slug) if kind == Kind::File => {
                if is_slug(slug) {
                    Some(slug.to_string())
                } else {
                    self.error(
                        rel,
                        "a file name must be lowercase letters, digits and single hyphens, then `.md`",
                    );
                    None
                }
            }
            _ => {
                if !quietly_ignored(file) {
                    self.finding(rel, "not read by this server: only `.md` files belong here");
                }
                None
            }
        }
    }

    /// Whether `name` is listed in `listed` (the entries of `parent`) as a
    /// directory. Listed as a regular file, it is an error.
    fn is_dir_in(&mut self, listed: &[(String, Kind)], parent: &str, name: &str) -> bool {
        match listed.iter().find(|(n, _)| n == name).map(|(_, k)| *k) {
            Some(Kind::Dir) => true,
            Some(Kind::File) => {
                let rel = if parent.is_empty() {
                    name.to_string()
                } else {
                    format!("{parent}/{name}")
                };
                self.error(rel, "should be a directory");
                false
            }
            None => false,
        }
    }

    fn load_area(
        &mut self,
        slug: &str,
        areas: &mut BTreeMap<String, Area>,
        places: &mut BTreeMap<String, Place>,
    ) {
        let area_id = format!("areas/{slug}");
        let area_toml = format!("{area_id}/area.toml");
        if let Some(af) = self
            .read(&area_toml)
            .and_then(|t| self.parse_toml::<AreaFile>(&area_toml, &t))
        {
            if af.name.trim().is_empty() {
                self.error(&area_toml, "`name` is empty");
            }
            areas.insert(
                area_id.clone(),
                Area {
                    id: area_id.clone(),
                    name: af.name,
                },
            );
        }
        let listed = self.entries(&area_id);
        for (name, _) in &listed {
            if !matches!(name.as_str(), "area.toml" | "places") && !quietly_ignored(name) {
                self.finding(format!("{area_id}/{name}"), "not read by this server");
            }
        }
        if !self.is_dir_in(&listed, &area_id, "places") {
            return;
        }
        let places_dir = format!("{area_id}/places");
        for (file, kind) in self.entries(&places_dir) {
            let rel = format!("{places_dir}/{file}");
            let Some(place_slug) = self.entity_slug(&rel, &file, kind) else {
                continue;
            };
            let Some((pf, body)) = self.read_entity::<PlaceFile>(&rel) else {
                continue;
            };
            if pf.name.trim().is_empty() {
                self.error(&rel, "`name` is empty");
            }
            if body.is_empty() {
                self.finding(&rel, "the description is empty");
            }
            let id = format!("{places_dir}/{place_slug}");
            places.insert(
                id.clone(),
                Place {
                    id,
                    area: area_id.clone(),
                    name: pf.name,
                    description: body,
                    exits: pf
                        .exits
                        .into_iter()
                        .map(|e| Exit {
                            name: e.name,
                            to: e.to,
                            description: e.description,
                        })
                        .collect(),
                    features: pf
                        .features
                        .into_iter()
                        .map(|f| Feature {
                            name: f.name,
                            text: f.text.trim().to_string(),
                            mark: f.mark.map(|m| m.trim().to_string()),
                            marked: f.marked.map(|m| m.trim().to_string()),
                            keepsake: f.keepsake.map(|k| k.trim().to_string()),
                        })
                        .collect(),
                    sounds: pf.sounds.iter().map(|s| s.trim().to_string()).collect(),
                },
            );
        }
    }

    fn check_exits(&mut self, places: &BTreeMap<String, Place>) {
        for place in places.values() {
            let rel = format!("{}.md", place.id);
            if place.exits.is_empty() {
                self.finding(&rel, "has no exits: whoever enters cannot leave");
            }
            let mut seen = BTreeSet::new();
            for exit in &place.exits {
                let name = exit.name.trim();
                if name.is_empty() {
                    self.error(&rel, "an exit has an empty `name`");
                } else if name != exit.name {
                    self.error(
                        &rel,
                        format!("exit name `{}` has space at either end", exit.name),
                    );
                } else if !is_exit_name(name) {
                    self.error(
                        &rel,
                        format!(
                            "exit name `{name}` is not one `go` can take: it must be ASCII letters, digits and single hyphens, such as `east` or `long-hall`, or such names joined by `/`, at most {IDENTIFIER_MAX} characters"
                        ),
                    );
                } else if !seen.insert(name.to_ascii_lowercase()) {
                    self.error(&rel, format!("two exits are named `{name}`"));
                }
                if !places.contains_key(&exit.to) {
                    self.error(
                        &rel,
                        format!(
                            "exit `{name}` leads to `{}`, which is not a place{}",
                            exit.to,
                            hint(&exit.to)
                        ),
                    );
                }
            }
        }
    }

    /// RFD 0044 FE2: at most [`FEATURES_MAX`] in a place; each feature's
    /// name is one `examine` can take, no two in a place share one, and its
    /// text is neither empty nor over [`FEATURE_TEXT_MAX`] characters.
    fn check_features(&mut self, places: &BTreeMap<String, Place>) {
        for place in places.values() {
            let rel = format!("{}.md", place.id);
            if place.features.len() > FEATURES_MAX {
                self.error(
                    &rel,
                    format!(
                        "has {} features; a place may have at most {FEATURES_MAX}",
                        place.features.len()
                    ),
                );
            }
            let mut seen = BTreeSet::new();
            for feature in &place.features {
                let name = feature.name.trim();
                if name.is_empty() {
                    self.error(&rel, "a feature has an empty `name`");
                } else if name != feature.name {
                    self.error(
                        &rel,
                        format!("feature name `{}` has space at either end", feature.name),
                    );
                } else if !is_exit_name(name) {
                    self.error(
                        &rel,
                        format!(
                            "feature name `{name}` is not one `examine` can take: it must be ASCII letters, digits and single hyphens, such as `kerbstone` or `iron-eye`, or such names joined by `/`, at most {IDENTIFIER_MAX} characters"
                        ),
                    );
                } else if !seen.insert(name.to_ascii_lowercase()) {
                    self.error(&rel, format!("two features are named `{name}`"));
                }
                if feature.text.is_empty() && !name.is_empty() {
                    self.error(&rel, format!("feature `{name}` has empty `text`"));
                } else if feature.text.is_empty() {
                    self.error(&rel, "a feature has empty `text`");
                } else if feature.text.chars().count() > FEATURE_TEXT_MAX {
                    self.error(
                        &rel,
                        format!("feature `{name}` has `text` over {FEATURE_TEXT_MAX} characters"),
                    );
                }
                if let Some(mark) = &feature.mark {
                    self.check_mark_line(&rel, name, "mark", mark);
                }
                for (field, line) in [("marked", &feature.marked), ("keepsake", &feature.keepsake)]
                {
                    let Some(line) = line else { continue };
                    if feature.mark.is_none() {
                        self.error(
                            &rel,
                            format!("feature `{name}` has `{field}` but no `mark`"),
                        );
                    }
                    self.check_mark_line(&rel, name, field, line);
                }
            }
        }
    }

    /// At most [`SOUNDS_MAX`] in a place, each held to the rules for a
    /// being's line, and named by its place in the list, counting from 1.
    fn check_sounds(&mut self, places: &BTreeMap<String, Place>) {
        for place in places.values() {
            let rel = format!("{}.md", place.id);
            if place.sounds.len() > SOUNDS_MAX {
                self.error(
                    &rel,
                    format!(
                        "has {} sounds; a place may have at most {SOUNDS_MAX}",
                        place.sounds.len()
                    ),
                );
            }
            for (i, sound) in place.sounds.iter().enumerate() {
                self.check_line(&rel, &format!("sound {}", i + 1), sound);
            }
        }
    }

    /// A feature's `mark`, `marked` or `keepsake` line, named `field`: not empty, no
    /// longer than its `text` may be, and one line with no control
    /// character.
    fn check_mark_line(&mut self, rel: &str, name: &str, field: &str, line: &str) {
        if line.is_empty() {
            self.error(rel, format!("feature `{name}` has empty `{field}`"));
        } else if line.chars().count() > FEATURE_TEXT_MAX {
            self.error(
                rel,
                format!("feature `{name}` has `{field}` over {FEATURE_TEXT_MAX} characters"),
            );
        } else if has_control_or_line_break(line) {
            self.error(
                rel,
                format!("feature `{name}` has a control character or line break in `{field}`"),
            );
        }
    }

    fn check_reachable(&mut self, start: &[String], places: &BTreeMap<String, Place>) {
        let mut reached: BTreeSet<&str> = BTreeSet::new();
        let mut queue: VecDeque<&str> = VecDeque::new();
        for s in start {
            if places.contains_key(s) && reached.insert(s) {
                queue.push_back(s);
            }
        }
        while let Some(id) = queue.pop_front() {
            for exit in &places[id].exits {
                if places.contains_key(&exit.to) && reached.insert(&exit.to) {
                    queue.push_back(&exit.to);
                }
            }
        }
        for id in places.keys() {
            if !reached.contains(id.as_str()) {
                self.error(format!("{id}.md"), "cannot be reached from any start place");
            }
        }
    }
}

/// How a message names a topic: by its first word, quoted.
fn first_word(topic: &Topic) -> String {
    topic
        .words
        .first()
        .map_or_else(|| "no words".to_string(), |w| format!("`{w}`"))
}

/// A hint for a reference that is a path to a file rather than an identifier.
fn hint(reference: &str) -> &'static str {
    if reference.ends_with(".md") {
        " (an identifier is the path without `.md`)"
    } else {
        ""
    }
}

/// Whether `text` holds a control character, a line break among them, or
/// one of Unicode's line and paragraph separators.
fn has_control_or_line_break(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A temporary directory holding a world tree, removed on drop.
    struct Tree(PathBuf);

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl Tree {
        fn new(files: &[(&str, &str)]) -> Tree {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "dd-content-{}-{}",
                downdelving_scratch::process_tag(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = fs::remove_dir_all(&dir);
            for (path, text) in files {
                let p = dir.join(path);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, text).unwrap();
            }
            fs::create_dir_all(&dir).unwrap();
            Tree(dir)
        }

        /// The valid two-place world, with `changes` replacing or adding files
        /// (an empty text removes the file).
        fn valid_with(changes: &[(&str, &str)]) -> Tree {
            let mut files: BTreeMap<&str, &str> = VALID.iter().copied().collect();
            for (path, text) in changes {
                if text.is_empty() {
                    files.remove(path);
                } else {
                    files.insert(path, text);
                }
            }
            Tree::new(&files.into_iter().collect::<Vec<_>>())
        }
    }

    const FIRST: &str = "+++\nname = \"First\"\n[[exits]]\nname = \"east\"\nto = \"areas/a/places/second\"\n+++\nThe first place.\n";
    const SECOND: &str = "+++\nname = \"Second\"\n[[exits]]\nname = \"west\"\nto = \"areas/a/places/first\"\n+++\nThe second place.\n";
    const VALID: &[(&str, &str)] = &[
        (
            "world.toml",
            "format = 1\nstart = [\"areas/a/places/first\"]\nclock_scale = 1\n",
        ),
        ("areas/a/area.toml", "name = \"A\"\n"),
        ("areas/a/places/first.md", FIRST),
        ("areas/a/places/second.md", SECOND),
        (
            "characters/walker.md",
            "+++\nname = \"Walker\"\n+++\nSomeone.\n",
        ),
    ];

    fn errors(tree: &Tree) -> Vec<String> {
        let report = check(&tree.0);
        assert!(report.world.is_none(), "a tree with errors must not load");
        assert!(!report.errors.is_empty(), "expected errors");
        report.errors.iter().map(|p| p.to_string()).collect()
    }

    fn has(errors: &[String], needle: &str) -> bool {
        errors.iter().any(|e| e.contains(needle))
    }

    #[test]
    fn valid_world_loads() {
        let tree = Tree::valid_with(&[]);
        let (world, findings) = World::load(&tree.0).unwrap();
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(world.start, vec!["areas/a/places/first"]);
        assert_eq!(world.clock_scale, 1);
        let first = world.first_start();
        assert_eq!(first.name, "First");
        assert_eq!(first.description, "The first place.");
        assert_eq!(first.area, "areas/a");
        assert_eq!(first.exit(" EAST ").unwrap().to, "areas/a/places/second");
        assert_eq!(world.played_character().id, "characters/walker");
        assert_eq!(world.areas["areas/a"].name, "A");
    }

    #[test]
    fn unresolved_exit_is_an_error() {
        let bad = FIRST.replace("areas/a/places/second", "areas/a/places/nowhere");
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &bad)]);
        let e = errors(&tree);
        assert!(
            has(
                &e,
                "areas/a/places/first.md: exit `east` leads to `areas/a/places/nowhere`, which is not a place"
            ),
            "{e:?}"
        );
        // The second place is now unreachable too, and that is reported as well.
        assert!(
            has(&e, "areas/a/places/second.md: cannot be reached"),
            "{e:?}"
        );
    }

    #[test]
    fn exit_naming_a_file_gets_a_hint() {
        let bad = FIRST.replace("places/second\"", "places/second.md\"");
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &bad)]);
        assert!(has(&errors(&tree), "the path without `.md`"));
    }

    #[test]
    fn malformed_toml_is_an_error() {
        let tree = Tree::valid_with(&[("areas/a/places/second.md", "+++\nname = \n+++\nx\n")]);
        assert!(has(
            &errors(&tree),
            "areas/a/places/second.md: malformed TOML"
        ));
    }

    #[test]
    fn missing_front_matter_is_an_error() {
        let tree = Tree::valid_with(&[("areas/a/places/second.md", "Just prose.\n")]);
        assert!(has(
            &errors(&tree),
            "areas/a/places/second.md: malformed entity file"
        ));
    }

    #[test]
    fn unknown_field_is_an_error() {
        let bad = SECOND.replace("name = \"Second\"", "name = \"Second\"\ncolour = \"red\"");
        let tree = Tree::valid_with(&[("areas/a/places/second.md", &bad)]);
        assert!(has(&errors(&tree), "unknown field `colour`"));
    }

    #[test]
    fn not_utf8_is_an_error() {
        let tree = Tree::valid_with(&[]);
        fs::write(tree.0.join("areas/a/places/second.md"), [0xff, 0xfe]).unwrap();
        assert!(has(&errors(&tree), "second.md: is not valid UTF-8"));
    }

    #[test]
    fn start_place_missing_is_an_error() {
        let tree = Tree::valid_with(&[(
            "world.toml",
            "format = 1\nstart = [\"areas/a/places/gone\"]\nclock_scale = 1\n",
        )]);
        let e = errors(&tree);
        assert!(
            has(
                &e,
                "world.toml: start place `areas/a/places/gone` is not a place"
            ),
            "{e:?}"
        );
    }

    #[test]
    fn empty_start_is_an_error() {
        let tree = Tree::valid_with(&[("world.toml", "format = 1\nstart = []\nclock_scale = 1\n")]);
        assert!(has(
            &errors(&tree),
            "world.toml: `start` names no start place"
        ));
    }

    #[test]
    fn missing_world_toml_is_an_error() {
        let tree = Tree::valid_with(&[("world.toml", "")]);
        assert!(has(&errors(&tree), "world.toml: is missing"));
    }

    #[test]
    fn wrong_format_and_zero_scale_are_errors() {
        let tree = Tree::valid_with(&[(
            "world.toml",
            "format = 2\nstart = [\"areas/a/places/first\"]\nclock_scale = 0\n",
        )]);
        let e = errors(&tree);
        assert!(has(&e, "`format` is 2"), "{e:?}");
        assert!(has(&e, "`clock_scale` must be at least 1"), "{e:?}");
    }

    #[test]
    fn unreachable_place_is_an_error() {
        let island = "+++\nname = \"Island\"\n[[exits]]\nname = \"swim\"\nto = \"areas/a/places/first\"\n+++\nWater all round.\n";
        let tree = Tree::valid_with(&[("areas/a/places/island.md", island)]);
        let e = errors(&tree);
        assert_eq!(
            e,
            vec!["areas/a/places/island.md: cannot be reached from any start place"]
        );
    }

    #[test]
    fn duplicate_exit_names_are_an_error() {
        let bad = FIRST.replace(
            "+++\nThe first",
            "[[exits]]\nname = \"East\"\nto = \"areas/a/places/second\"\n+++\nThe first",
        );
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &bad)]);
        assert!(has(&errors(&tree), "two exits are named `East`"));
    }

    /// FIRST with `features` added before its closing `+++` (RFD 0044 FE1).
    fn first_with(features: &str) -> String {
        FIRST.replace("+++\nThe first", &format!("{features}+++\nThe first"))
    }

    #[test]
    fn features_load_in_file_order() {
        let first = first_with(
            "[[features]]\nname = \"Kerbstone\"\ntext = \"  Worn smooth.  \"\n\
             [[features]]\nname = \"iron-eye\"\ntext = \"Empty.\"\n",
        );
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
        let (world, findings) = World::load(&tree.0).unwrap();
        assert!(findings.is_empty(), "{findings:?}");
        let place = world.first_start();
        let names: Vec<&str> = place.features.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Kerbstone", "iron-eye"]);
        assert_eq!(place.features[0].text, "Worn smooth.");
        assert_eq!(place.feature(" kerbstone ").unwrap().name, "Kerbstone");
        assert_eq!(place.feature("IRON-EYE").unwrap().text, "Empty.");
        assert!(place.feature("east").is_none());
        // A place without the field has none.
        assert!(world.places["areas/a/places/second"].features.is_empty());
    }

    #[test]
    fn a_feature_may_share_an_exit_name() {
        let first = first_with("[[features]]\nname = \"east\"\ntext = \"A way east.\"\n");
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
        assert!(World::load(&tree.0).is_ok());
    }

    fn numbered_features(n: usize) -> String {
        (0..n)
            .map(|i| format!("[[features]]\nname = \"f{i}\"\ntext = \"x\"\n"))
            .collect()
    }

    #[test]
    fn features_at_the_caps_load() {
        let mut features = numbered_features(FEATURES_MAX - 1);
        // Counted in characters, not bytes.
        features.push_str(&format!(
            "[[features]]\nname = \"long\"\ntext = \"{}\"\n",
            "\u{e9}".repeat(FEATURE_TEXT_MAX)
        ));
        let first = first_with(&features);
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
        let (world, _) = World::load(&tree.0).unwrap();
        assert_eq!(world.first_start().features.len(), FEATURES_MAX);
    }

    #[test]
    fn features_past_the_caps_are_errors() {
        let long = format!(
            "[[features]]\nname = \"post\"\ntext = \"{}\"\n",
            "a".repeat(FEATURE_TEXT_MAX + 1)
        );
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first_with(&long))]);
        assert!(has(
            &errors(&tree),
            "feature `post` has `text` over 2000 characters"
        ));
        let many = numbered_features(FEATURES_MAX + 1);
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first_with(&many))]);
        assert!(has(
            &errors(&tree),
            "first.md: has 21 features; a place may have at most 20"
        ));
    }

    #[test]
    fn bad_features_are_errors() {
        for (features, needle) in [
            (
                "[[features]]\nname = \"\"\ntext = \"x\"\n",
                "a feature has an empty `name`",
            ),
            (
                "[[features]]\nname = \" well\"\ntext = \"x\"\n",
                "feature name ` well` has space at either end",
            ),
            (
                "[[features]]\nname = \"tally post\"\ntext = \"x\"\n",
                "feature name `tally post` is not one `examine` can take",
            ),
            (
                "[[features]]\nname = \"post\"\ntext = \"x\"\n[[features]]\nname = \"Post\"\ntext = \"y\"\n",
                "two features are named `Post`",
            ),
            (
                "[[features]]\nname = \"post\"\ntext = \"  \"\n",
                "feature `post` has empty `text`",
            ),
            (
                "[[features]]\nname = \"\"\ntext = \"\"\n",
                "a feature has empty `text`",
            ),
            ("[[features]]\nname = \"post\"\n", "missing field `text`"),
            (
                "[[features]]\nname = \"post\"\ntext = \"x\"\nhidden = true\n",
                "unknown field `hidden`",
            ),
        ] {
            let first = first_with(features);
            let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
            let errors = errors(&tree);
            assert!(has(&errors, needle), "{needle}: {errors:?}");
            assert!(has(&errors, "areas/a/places/first.md"), "{errors:?}");
        }
    }

    /// FIRST with `sounds` as the value of its `sounds` field, which must
    /// come before its `[[exits]]` table.
    fn first_sounding(sounds: &str) -> String {
        FIRST.replace("[[exits]]", &format!("sounds = {sounds}\n[[exits]]"))
    }

    #[test]
    fn sounds_load_trimmed_in_file_order() {
        let first = first_sounding("[\"  The wind gets up.  \", \"A door bangs.\"]");
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
        let (world, findings) = World::load(&tree.0).unwrap();
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(
            world.first_start().sounds,
            ["The wind gets up.", "A door bangs."]
        );
        // A place without the field has none.
        assert!(world.places["areas/a/places/second"].sounds.is_empty());
    }

    #[test]
    fn sounds_at_the_caps_load() {
        let sounds: Vec<String> = (0..SOUNDS_MAX)
            .map(|_| format!("\"{}\"", "\u{e9}".repeat(LINE_MAX)))
            .collect();
        let first = first_sounding(&format!("[{}]", sounds.join(", ")));
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
        let (world, _) = World::load(&tree.0).unwrap();
        assert_eq!(world.first_start().sounds.len(), SOUNDS_MAX);
    }

    #[test]
    fn bad_sounds_are_errors() {
        let many: Vec<&str> = vec!["\"x\""; SOUNDS_MAX + 1];
        let many = format!("[{}]", many.join(", "));
        let long = format!("[\"x\", \"{}\"]", "a".repeat(LINE_MAX + 1));
        for (sounds, needle) in [
            (many.as_str(), "has 13 sounds; a place may have at most 12"),
            (long.as_str(), "sound 2 is longer than 500 characters"),
            ("[\"  \"]", "sound 1 is empty"),
            (
                "[\"x\", \"The wind.\\nThe rain.\"]",
                "sound 2 has a control character or line break",
            ),
            ("\"The wind.\"", "invalid type"),
        ] {
            let first = first_sounding(sounds);
            let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
            let errors = errors(&tree);
            assert!(has(&errors, needle), "{needle}: {errors:?}");
            assert!(has(&errors, "areas/a/places/first.md"), "{errors:?}");
        }
    }

    #[test]
    fn a_feature_may_carry_a_mark_line() {
        let first = first_with(
            "[[features]]\nname = \"tally-post\"\ntext = \"Notched.\"\n\
             mark = \"  You cut a short stroke.  \"\n\
             [[features]]\nname = \"wedges\"\ntext = \"Iron.\"\n",
        );
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
        let (world, findings) = World::load(&tree.0).unwrap();
        assert!(findings.is_empty(), "{findings:?}");
        let place = world.first_start();
        let post = place.feature("tally-post").unwrap();
        assert_eq!(post.mark.as_deref(), Some("You cut a short stroke."));
        assert!(post.takes_a_mark());
        let wedges = place.feature("wedges").unwrap();
        assert_eq!(wedges.mark, None);
        assert!(!wedges.takes_a_mark());
        assert_eq!(place.markable_feature_names(), ["tally-post"]);
    }

    #[test]
    fn a_mark_line_at_the_cap_loads() {
        let at_cap = format!(
            "[[features]]\nname = \"post\"\ntext = \"x\"\nmark = \"{}\"\n",
            "\u{e9}".repeat(FEATURE_TEXT_MAX)
        );
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first_with(&at_cap))]);
        assert!(World::load(&tree.0).is_ok());
    }

    #[test]
    fn bad_mark_lines_are_errors() {
        let long = format!(
            "[[features]]\nname = \"post\"\ntext = \"x\"\nmark = \"{}\"\n",
            "a".repeat(FEATURE_TEXT_MAX + 1)
        );
        for (features, needle) in [
            (
                "[[features]]\nname = \"post\"\ntext = \"x\"\nmark = \"  \"\n",
                "feature `post` has empty `mark`",
            ),
            (
                long.as_str(),
                "feature `post` has `mark` over 2000 characters",
            ),
            (
                "[[features]]\nname = \"post\"\ntext = \"x\"\nmark = \"You cut.\\nTwice.\"\n",
                "feature `post` has a control character or line break in `mark`",
            ),
            (
                "[[features]]\nname = \"post\"\ntext = \"x\"\nmark = \"You \\u0007cut.\"\n",
                "feature `post` has a control character or line break in `mark`",
            ),
        ] {
            let first = first_with(features);
            let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
            let errors = errors(&tree);
            assert!(has(&errors, needle), "{needle}: {errors:?}");
            assert!(has(&errors, "areas/a/places/first.md"), "{errors:?}");
        }
    }

    #[test]
    fn a_feature_that_takes_a_mark_may_carry_a_marked_line() {
        let first = first_with(
            "[[features]]\nname = \"tally-post\"\ntext = \"Notched.\"\n\
             mark = \"You cut a short stroke.\"\n\
             marked = \"  Your stroke is there, low on the far face.  \"\n\
             [[features]]\nname = \"wedges\"\ntext = \"Iron.\"\n",
        );
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
        let (world, findings) = World::load(&tree.0).unwrap();
        assert!(findings.is_empty(), "{findings:?}");
        let place = world.first_start();
        let post = place.feature("tally-post").unwrap();
        assert_eq!(
            post.marked.as_deref(),
            Some("Your stroke is there, low on the far face.")
        );
        assert_eq!(place.feature("wedges").unwrap().marked, None);
    }

    #[test]
    fn a_feature_that_takes_a_mark_may_leave_a_keepsake() {
        let first = first_with(
            "[[features]]\nname = \"signs\"\ntext = \"Cut.\"\n\
             mark = \"You take a rubbing.\"\n\
             keepsake = \"  A chalk rubbing of the signs, folded in four.  \"\n\
             [[features]]\nname = \"wedges\"\ntext = \"Iron.\"\nmark = \"You touch one.\"\n",
        );
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
        let (world, findings) = World::load(&tree.0).unwrap();
        assert!(findings.is_empty(), "{findings:?}");
        let place = world.first_start();
        assert_eq!(
            place.feature("signs").unwrap().keepsake.as_deref(),
            Some("A chalk rubbing of the signs, folded in four.")
        );
        assert_eq!(place.feature("wedges").unwrap().keepsake, None);
    }

    #[test]
    fn bad_keepsakes_are_errors() {
        let long = format!(
            "[[features]]\nname = \"post\"\ntext = \"x\"\nmark = \"m\"\nkeepsake = \"{}\"\n",
            "a".repeat(FEATURE_TEXT_MAX + 1)
        );
        for (features, needle) in [
            (
                "[[features]]\nname = \"post\"\ntext = \"x\"\nkeepsake = \"A chip.\"\n",
                "feature `post` has `keepsake` but no `mark`",
            ),
            (
                "[[features]]\nname = \"post\"\ntext = \"x\"\nmark = \"m\"\nkeepsake = \"  \"\n",
                "feature `post` has empty `keepsake`",
            ),
            (
                long.as_str(),
                "feature `post` has `keepsake` over 2000 characters",
            ),
            (
                "[[features]]\nname = \"post\"\ntext = \"x\"\nmark = \"m\"\nkeepsake = \"A chip.\\nTwo.\"\n",
                "feature `post` has a control character or line break in `keepsake`",
            ),
        ] {
            let first = first_with(features);
            let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
            let errors = errors(&tree);
            assert!(has(&errors, needle), "{needle}: {errors:?}");
            assert!(has(&errors, "areas/a/places/first.md"), "{errors:?}");
        }
    }

    #[test]
    fn bad_marked_lines_are_errors() {
        let long = format!(
            "[[features]]\nname = \"post\"\ntext = \"x\"\nmark = \"m\"\nmarked = \"{}\"\n",
            "a".repeat(FEATURE_TEXT_MAX + 1)
        );
        for (features, needle) in [
            (
                "[[features]]\nname = \"post\"\ntext = \"x\"\nmarked = \"Yours.\"\n",
                "feature `post` has `marked` but no `mark`",
            ),
            (
                "[[features]]\nname = \"post\"\ntext = \"x\"\nmark = \"m\"\nmarked = \"  \"\n",
                "feature `post` has empty `marked`",
            ),
            (
                long.as_str(),
                "feature `post` has `marked` over 2000 characters",
            ),
            (
                "[[features]]\nname = \"post\"\ntext = \"x\"\nmark = \"m\"\nmarked = \"Yours.\\nStill.\"\n",
                "feature `post` has a control character or line break in `marked`",
            ),
        ] {
            let first = first_with(features);
            let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
            let errors = errors(&tree);
            assert!(has(&errors, needle), "{needle}: {errors:?}");
            assert!(has(&errors, "areas/a/places/first.md"), "{errors:?}");
        }
    }

    #[test]
    fn area_without_area_toml_is_an_error() {
        let tree = Tree::valid_with(&[("areas/a/area.toml", "")]);
        assert!(has(&errors(&tree), "areas/a/area.toml: is missing"));
    }

    #[test]
    fn bad_slug_is_an_error() {
        let tree = Tree::valid_with(&[("areas/a/places/Big_Hall.md", SECOND)]);
        assert!(has(
            &errors(&tree),
            "areas/a/places/Big_Hall.md: a file name must be"
        ));
    }

    #[test]
    fn no_character_is_an_error() {
        let tree = Tree::valid_with(&[("characters/walker.md", "")]);
        assert!(has(&errors(&tree), "there is no played character"));
    }

    #[test]
    fn findings_do_not_stop_loading() {
        let blank = "+++\nname = \"Second\"\n+++\n";
        let tree = Tree::valid_with(&[
            ("areas/a/places/second.md", blank),
            (
                "characters/other.md",
                "+++\nname = \"Other\"\n+++\nAnother.\n",
            ),
            ("notes.txt", "scribbles"),
            ("README.md", "a readme is not mentioned"),
            ("AGENTS.md", "notes for agents are not mentioned"),
        ]);
        let report = check(&tree.0);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.world.is_some());
        let f: Vec<String> = report.findings.iter().map(|p| p.to_string()).collect();
        assert!(
            has(&f, "areas/a/places/second.md: the description is empty"),
            "{f:?}"
        );
        assert!(has(&f, "areas/a/places/second.md: has no exits"), "{f:?}");
        assert!(has(&f, "2 played characters"), "{f:?}");
        // The front door's sessions choose (issue #55): the finding must not
        // say every session plays the first.
        assert!(
            has(&f, "the front door's sessions choose with `attach`"),
            "{f:?}"
        );
        assert!(has(&f, "notes.txt: not read by this server"), "{f:?}");
        assert!(!has(&f, "README"), "{f:?}");
        assert!(!has(&f, "AGENTS"), "{f:?}");
    }

    #[test]
    fn every_error_is_reported_not_just_the_first() {
        let bad = FIRST.replace("areas/a/places/second", "areas/a/places/nowhere");
        let tree = Tree::valid_with(&[
            ("areas/a/places/first.md", &bad),
            ("characters/walker.md", ""),
        ]);
        let e = errors(&tree);
        assert!(has(&e, "nowhere"), "{e:?}");
        assert!(has(&e, "no played character"), "{e:?}");
    }

    /// A file outside every tree, holding a line that must never be printed.
    struct Outside(PathBuf);

    impl Outside {
        fn new(name: &str, text: &str) -> Outside {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "dd-outside-{}-{}",
                downdelving_scratch::process_tag(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(name), text).unwrap();
            Outside(dir)
        }
    }

    impl Drop for Outside {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Runs `check` on another thread, failing if it does not finish quickly.
    fn check_quickly(root: &Path) -> Report {
        let root = root.to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(check(&root));
        });
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("check did not finish: it is blocked on something in the tree")
    }

    fn errors_quickly(tree: &Tree) -> Vec<String> {
        let report = check_quickly(&tree.0);
        assert!(report.world.is_none(), "a tree with errors must not load");
        report.errors.iter().map(|p| p.to_string()).collect()
    }

    const THIRD: &str = "+++\nname = \"Third\"\n[[exits]]\nname = \"back\"\nto = \"areas/a/places/first\"\n+++\nOUTSIDE-TEXT\n";

    #[test]
    fn a_symlinked_place_is_an_error_and_is_not_read() {
        let outside = Outside::new("third.md", THIRD);
        let first = FIRST.replace(
            "+++\nThe first",
            "[[exits]]\nname = \"north\"\nto = \"areas/a/places/third\"\n+++\nThe first",
        );
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &first)]);
        std::os::unix::fs::symlink(
            outside.0.join("third.md"),
            tree.0.join("areas/a/places/third.md"),
        )
        .unwrap();
        let e = errors_quickly(&tree);
        assert!(
            has(&e, "areas/a/places/third.md: is a symbolic link"),
            "{e:?}"
        );
        assert!(!has(&e, "OUTSIDE-TEXT"), "{e:?}");
    }

    #[test]
    fn a_symlinked_area_is_an_error() {
        let outside = Outside::new("area.toml", "name = \"Elsewhere\"\n");
        let tree = Tree::valid_with(&[]);
        std::os::unix::fs::symlink(&outside.0, tree.0.join("areas/linked")).unwrap();
        let e = errors_quickly(&tree);
        assert!(has(&e, "areas/linked: is a symbolic link"), "{e:?}");
    }

    #[test]
    fn a_symlinked_world_toml_is_an_error_and_its_target_is_never_quoted() {
        let outside = Outside::new("passwd", "root:x:0:0:SECRETLINE\n");
        let tree = Tree::valid_with(&[("world.toml", "")]);
        std::os::unix::fs::symlink(outside.0.join("passwd"), tree.0.join("world.toml")).unwrap();
        let e = errors_quickly(&tree);
        assert!(has(&e, "world.toml: is a symbolic link"), "{e:?}");
        assert!(!has(&e, "SECRETLINE"), "{e:?}");
    }

    #[test]
    fn a_fifo_is_an_error_and_does_not_block() {
        let tree = Tree::valid_with(&[]);
        let fifo = tree.0.join("areas/a/places/pipe.md");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        let e = errors_quickly(&tree);
        assert!(
            has(
                &e,
                "areas/a/places/pipe.md: is neither a regular file nor a directory"
            ),
            "{e:?}"
        );
    }

    #[test]
    fn an_oversized_file_is_an_error() {
        let big = format!("{SECOND}{}", "x".repeat(MAX_FILE_BYTES as usize));
        let tree = Tree::valid_with(&[("areas/a/places/second.md", &big)]);
        let e = errors_quickly(&tree);
        assert!(has(&e, "areas/a/places/second.md: is larger than"), "{e:?}");
    }

    /// Runs `check` with `hook` called just before `target` is opened, once.
    fn check_racing(root: &Path, target: &'static str, hook: impl FnOnce() + 'static) -> Report {
        check_racing_with(root, target, true, hook)
    }

    fn check_racing_with(
        root: &Path,
        target: &'static str,
        refuse_links_above: bool,
        hook: impl FnOnce() + 'static,
    ) -> Report {
        let mut hook = Some(hook);
        check_with_hook(root, refuse_links_above, move |moment, rel| {
            if moment == Moment::BeforeOpen
                && rel == target
                && let Some(h) = hook.take()
            {
                h();
            }
        })
    }

    fn check_with_hook(
        root: &Path,
        refuse_links_above: bool,
        hook: impl FnMut(Moment, &str) + 'static,
    ) -> Report {
        let mut l = Loader::new(root);
        l.refuse_links_above = refuse_links_above;
        l.hook = Some(Box::new(hook));
        run(l)
    }

    fn strings(problems: &[Problem]) -> Vec<String> {
        problems.iter().map(|p| p.to_string()).collect()
    }

    /// The last check, that the path still names the very file opened
    /// (device and inode), on its own: `areas/a` is a link to an outside
    /// area at the open (which, as on Linux, follows it) and the real
    /// directory again by the time the directories are looked at. Only the
    /// device and inode tell that what was opened is not the file in the tree.
    #[test]
    fn a_link_swapped_in_and_out_around_the_open_is_caught() {
        let outside = Outside::new(
            "area.toml",
            "OUTSIDE-AREA is not TOML, so reading it would quote it\n",
        );
        let tree = Tree::valid_with(&[]);
        let (target, dir) = (outside.0.clone(), tree.0.join("areas/a"));
        let aside = tree.0.join("areas-a-aside");
        let target_rel = "areas/a/area.toml";
        let report = check_with_hook(&tree.0, false, move |moment, rel| {
            if rel != target_rel {
                return;
            }
            match moment {
                Moment::BeforeOpen => {
                    fs::rename(&dir, &aside).unwrap();
                    std::os::unix::fs::symlink(&target, &dir).unwrap();
                }
                Moment::AfterOpen => {
                    fs::remove_file(&dir).unwrap();
                    fs::rename(&aside, &dir).unwrap();
                }
                Moment::BeforeList => {}
            }
        });
        let e = strings(&report.errors);
        assert!(report.world.is_none());
        assert!(
            has(
                &e,
                "areas/a/area.toml: changed while the tree was being read"
            ),
            "{e:?}"
        );
        assert!(!has(&e, "OUTSIDE-AREA"), "{e:?}");
    }

    /// The look after a listing: `areas/a` is a link to an outside directory
    /// when it is listed. The listing is refused, so no outside name is ever
    /// reported.
    #[test]
    fn a_link_swapped_in_before_a_listing_is_refused() {
        let outside = Outside::new("OUTSIDE-NAME.txt", "x");
        let tree = Tree::valid_with(&[]);
        let (target, dir) = (outside.0.clone(), tree.0.join("areas/a"));
        let aside = tree.0.join("areas-a-aside");
        let mut done = false;
        let report = check_with_hook(&tree.0, false, move |moment, rel| {
            if moment == Moment::BeforeList && rel == "areas/a" && !done {
                done = true;
                fs::rename(&dir, &aside).unwrap();
                std::os::unix::fs::symlink(&target, &dir).unwrap();
            }
        });
        let e = strings(&report.errors);
        let f = strings(&report.findings);
        assert!(has(&e, "areas/a: is a symbolic link"), "{e:?}");
        assert!(
            !has(&e, "OUTSIDE-NAME") && !has(&f, "OUTSIDE-NAME"),
            "{e:?} {f:?}"
        );
    }

    /// #6, the look after a listing on its own: `areas` (above the listed
    /// directory) is a link to an outside tree when `areas/a` is listed,
    /// with the refusal at the open turned off, as on a kernel without
    /// `openat2`. The listing is refused, and no outside name, not even an
    /// outside link's, reaches the errors or findings.
    #[test]
    fn a_link_swapped_in_above_a_listing_reveals_no_name() {
        let outside = Outside::new("OUTSIDE-TOP.txt", "x");
        fs::create_dir(outside.0.join("a")).unwrap();
        fs::write(outside.0.join("a/OUTSIDE-NAME.txt"), "x").unwrap();
        std::os::unix::fs::symlink("/", outside.0.join("a/OUTSIDE-LINK")).unwrap();
        let tree = Tree::valid_with(&[]);
        let (target, dir) = (outside.0.clone(), tree.0.join("areas"));
        let aside = tree.0.join("areas-aside");
        let mut done = false;
        let report = check_with_hook(&tree.0, false, move |moment, rel| {
            if moment == Moment::BeforeList && rel == "areas/a" && !done {
                done = true;
                fs::rename(&dir, &aside).unwrap();
                std::os::unix::fs::symlink(&target, &dir).unwrap();
            }
        });
        let e = strings(&report.errors);
        let f = strings(&report.findings);
        assert!(has(&e, "areas: is a symbolic link"), "{e:?}");
        assert!(!has(&e, "OUTSIDE") && !has(&f, "OUTSIDE"), "{e:?} {f:?}");
    }

    /// Issue 2, made deterministic: `world.toml` is a regular file when it is
    /// looked at and a link to an outside file when it is opened. The link is
    /// not followed and the outside text is never read.
    #[test]
    fn a_link_swapped_in_after_the_check_is_not_followed() {
        let outside = Outside::new("passwd", "root:x:0:0:SECRETLINE\n");
        let tree = Tree::valid_with(&[]);
        let (target, file) = (outside.0.join("passwd"), tree.0.join("world.toml"));
        let report = check_racing(&tree.0, "world.toml", move || {
            fs::remove_file(&file).unwrap();
            std::os::unix::fs::symlink(&target, &file).unwrap();
        });
        let e: Vec<String> = report.errors.iter().map(|p| p.to_string()).collect();
        assert!(report.world.is_none());
        assert!(has(&e, "world.toml: is a symbolic link"), "{e:?}");
        assert!(!has(&e, "SECRETLINE"), "{e:?}");
    }

    /// The same for a directory above the file: `areas/a` is swapped for a
    /// link to an outside area between the look at `areas/a/area.toml` and
    /// its opening.
    #[test]
    fn a_link_swapped_in_above_a_file_is_not_followed() {
        link_swapped_in_above(true);
    }

    /// The same, with only what Linux has: the open follows the link above,
    /// and the look after the open refuses what was opened.
    #[test]
    fn a_link_swapped_in_above_a_file_is_caught_after_the_open() {
        link_swapped_in_above(false);
    }

    fn link_swapped_in_above(refuse_links_above: bool) {
        let outside = Outside::new(
            "area.toml",
            "OUTSIDE-AREA is not TOML, so reading it would quote it\n",
        );
        fs::create_dir_all(outside.0.join("places")).unwrap();
        fs::write(outside.0.join("places/first.md"), FIRST).unwrap();
        fs::write(outside.0.join("places/second.md"), SECOND).unwrap();
        let tree = Tree::valid_with(&[]);
        let (target, dir) = (outside.0.clone(), tree.0.join("areas/a"));
        let report = check_racing_with(
            &tree.0,
            "areas/a/area.toml",
            refuse_links_above,
            move || {
                fs::remove_dir_all(&dir).unwrap();
                std::os::unix::fs::symlink(&target, &dir).unwrap();
            },
        );
        let e: Vec<String> = report.errors.iter().map(|p| p.to_string()).collect();
        assert!(report.world.is_none());
        assert!(has(&e, "areas/a: is a symbolic link"), "{e:?}");
        assert!(!has(&e, "OUTSIDE-AREA"), "{e:?}");
    }

    /// A FIFO swapped in after the look is refused without blocking.
    #[test]
    fn a_fifo_swapped_in_after_the_check_does_not_block() {
        let tree = Tree::valid_with(&[]);
        let file = tree.0.join("areas/a/places/second.md");
        let root = tree.0.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let report = check_racing(&root, "areas/a/places/second.md", move || {
                fs::remove_file(&file).unwrap();
                let ok = std::process::Command::new("mkfifo")
                    .arg(&file)
                    .status()
                    .unwrap()
                    .success();
                assert!(ok);
            });
            let _ = tx.send(
                report
                    .errors
                    .iter()
                    .map(|p| p.to_string())
                    .collect::<Vec<_>>(),
            );
        });
        let e = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("check blocked on a FIFO swapped in after the look");
        assert!(
            has(&e, "areas/a/places/second.md: is neither a regular file"),
            "{e:?}"
        );
    }

    #[test]
    fn an_exit_name_go_cannot_take_is_an_error() {
        let bad = FIRST.replace("name = \"east\"", "name = \"North Gate\"");
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &bad)]);
        assert!(has(
            &errors(&tree),
            "exit name `North Gate` is not one `go` can take"
        ));
    }

    #[test]
    fn an_exit_name_with_surrounding_space_is_an_error() {
        let bad = FIRST.replace("name = \"east\"", "name = \" east \"");
        let tree = Tree::valid_with(&[("areas/a/places/first.md", &bad)]);
        assert!(has(
            &errors(&tree),
            "exit name ` east ` has space at either end"
        ));
    }

    const ORRIN: &str = "+++\nname = \"Orrin\"\nplace = \"areas/a/places/first\"\ncalled = [\"tallyman\"]\nidle = \"Orrin waits.\"\n\n[[topics]]\nwords = [\"tally\", \"first water\"]\nline = \"Every digger has a column.\"\n+++\nAn old digger on the trough's edge.\n";

    fn findings(tree: &Tree) -> Vec<String> {
        let report = check(&tree.0);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.world.is_some());
        report.findings.iter().map(|p| p.to_string()).collect()
    }

    /// RFD 0045 B1: a being loads with every field, and `beings/` is read.
    #[test]
    fn a_being_loads() {
        let tree = Tree::valid_with(&[("beings/orrin.md", ORRIN)]);
        let f = findings(&tree);
        assert!(!has(&f, "beings"), "{f:?}");
        let (world, _) = World::load(&tree.0).unwrap();
        let b = &world.beings["beings/orrin"];
        assert_eq!(b.id, "beings/orrin");
        assert_eq!(b.name, "Orrin");
        assert_eq!(b.place, "areas/a/places/first");
        assert_eq!(b.called, ["tallyman"]);
        assert_eq!(b.idle, "Orrin waits.");
        assert_eq!(b.topics.len(), 1);
        assert_eq!(b.topics[0].words, ["tally", "first water"]);
        assert_eq!(b.topics[0].line, "Every digger has a column.");
        assert_eq!(b.description, "An old digger on the trough's edge.");
        let here: Vec<&str> = world
            .beings_in("areas/a/places/first")
            .map(|b| b.id.as_str())
            .collect();
        assert_eq!(here, ["beings/orrin"]);
        assert_eq!(world.beings_in("areas/a/places/second").count(), 0);
    }

    #[test]
    fn a_world_without_beings_loads_with_none() {
        let (world, _) = World::load(&Tree::valid_with(&[]).0).unwrap();
        assert!(world.beings.is_empty());
    }

    /// B5's errors.
    #[test]
    fn a_being_in_no_place_is_an_error() {
        let bad = ORRIN.replace("areas/a/places/first", "areas/a/places/nowhere");
        let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
        assert!(
            has(
                &e,
                "beings/orrin.md: `place` is `areas/a/places/nowhere`, which is not a place"
            ),
            "{e:?}"
        );
        let bad = ORRIN.replace("areas/a/places/first\"", "areas/a/places/first.md\"");
        let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
        assert!(
            has(&e, "(an identifier is the path without `.md`)"),
            "{e:?}"
        );
    }

    #[test]
    fn blank_fields_of_a_being_are_errors() {
        for (from, to, needle) in [
            ("name = \"Orrin\"", "name = \" \"", "`name` is empty"),
            ("idle = \"Orrin waits.\"", "idle = \"\"", "`idle` is empty"),
            (
                "line = \"Every digger has a column.\"",
                "line = \"  \"",
                "a topic's `line` is empty",
            ),
            (
                "words = [\"tally\", \"first water\"]",
                "words = []",
                "a topic has no `words`",
            ),
        ] {
            let bad = ORRIN.replace(from, to);
            let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
            assert!(
                has(&e, &format!("beings/orrin.md: {needle}")),
                "{needle}: {e:?}"
            );
        }
    }

    #[test]
    fn a_being_missing_a_field_or_with_an_unknown_one_is_an_error() {
        let bad = ORRIN.replace("idle = \"Orrin waits.\"\n", "");
        assert!(has(
            &errors(&Tree::valid_with(&[("beings/orrin.md", &bad)])),
            "missing field `idle`"
        ));
        let bad = ORRIN.replace("idle =", "mood = \"glum\"\nidle =");
        assert!(has(
            &errors(&Tree::valid_with(&[("beings/orrin.md", &bad)])),
            "unknown field `mood`"
        ));
    }

    #[test]
    fn a_word_of_the_wrong_shape_is_an_error() {
        for word in ["Tally", "first  water", "it's", "", "tally-post"] {
            let bad = ORRIN.replace("\"first water\"", &format!("{word:?}"));
            let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
            assert!(
                has(&e, &format!("word `{word}` is not lowercase ASCII")),
                "{word:?}: {e:?}"
            );
            let bad = ORRIN.replace("\"tallyman\"", &format!("{word:?}"));
            let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
            assert!(
                has(&e, &format!("word `{word}` is not lowercase ASCII")),
                "{word:?}: {e:?}"
            );
        }
        let long = "a".repeat(crate::format::BEING_WORD_MAX + 1);
        let bad = ORRIN.replace("\"tally\"", &format!("{long:?}"));
        assert!(has(
            &errors(&Tree::valid_with(&[("beings/orrin.md", &bad)])),
            "is not lowercase ASCII"
        ));
    }

    /// B4: no authored line can stand in for the server's true answer.
    #[test]
    fn a_word_that_asks_what_it_is_is_an_error() {
        for word in crate::format::WHAT_IT_IS {
            let bad = ORRIN.replace("\"tally\"", &format!("{word:?}"));
            let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
            assert!(
                has(&e, &format!("word `{word}` asks what a being is")),
                "{word}: {e:?}"
            );
            let bad = ORRIN.replace("\"tallyman\"", &format!("\"old {word}\""));
            let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
            assert!(
                has(&e, &format!("word `old {word}` asks what a being is")),
                "{word}: {e:?}"
            );
        }
    }

    #[test]
    fn a_name_holding_a_what_it_is_phrase_is_an_error() {
        let bad = ORRIN.replace("name = \"Orrin\"", "name = \"The Machine\"");
        let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
        assert!(has(&e, "its name holds `machine`"), "{e:?}");
        let bad = ORRIN.replace("name = \"Orrin\"", "name = \"A.I. Orrin\"");
        assert!(has(
            &errors(&Tree::valid_with(&[("beings/orrin.md", &bad)])),
            "its name holds `a i`"
        ));
    }

    #[test]
    fn a_being_that_cannot_be_named_is_an_error() {
        let bad = ORRIN
            .replace("name = \"Orrin\"", "name = \"\u{d8}\u{f0}\"")
            .replace("called = [\"tallyman\"]\n", "");
        let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
        assert!(
            has(&e, "beings/orrin.md: cannot be named in `say`"),
            "{e:?}"
        );
        let long = ORRIN
            .replace(
                "name = \"Orrin\"",
                &format!("name = \"{}\"", "Orrin ".repeat(8).trim()),
            )
            .replace("called = [\"tallyman\"]\n", "");
        let e = errors(&Tree::valid_with(&[("beings/orrin.md", &long)]));
        assert!(
            has(&e, "beings/orrin.md: cannot be named in `say`"),
            "{e:?}"
        );
        // Even with `called`: `look` tells residents to say the name.
        let still = ORRIN.replace("name = \"Orrin\"", "name = \"\u{d8}\u{f0}\"");
        let e = errors(&Tree::valid_with(&[("beings/orrin.md", &still)]));
        assert!(
            has(&e, "beings/orrin.md: cannot be named in `say`"),
            "{e:?}"
        );
    }

    #[test]
    fn a_line_longer_than_a_say_is_an_error() {
        let long = "x".repeat(crate::format::LINE_MAX + 1);
        let bad = ORRIN.replace("Every digger has a column.", &long);
        assert!(has(
            &errors(&Tree::valid_with(&[("beings/orrin.md", &bad)])),
            "a topic's `line` is longer than 500 characters"
        ));
        let bad = ORRIN.replace("Orrin waits.", &long);
        assert!(has(
            &errors(&Tree::valid_with(&[("beings/orrin.md", &bad)])),
            "`idle` is longer than 500 characters"
        ));
        let exact = "x".repeat(crate::format::LINE_MAX);
        findings(&Tree::valid_with(&[(
            "beings/orrin.md",
            &ORRIN.replace("Orrin waits.", &exact),
        )]));
    }

    #[test]
    fn a_name_with_a_line_break_or_edge_space_is_an_error() {
        for bad_name in ["Orrin\\nserver out: x", " Orrin", "Orr\\u0007in"] {
            let bad = ORRIN.replace("name = \"Orrin\"", &format!("name = \"{bad_name}\""));
            let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
            assert!(
                has(&e, "`name` has space at either end"),
                "{bad_name}: {e:?}"
            );
        }
    }

    /// A being's lines are shown quoted, one line each, as a mark line is:
    /// a line break or other control character in one is an error.
    #[test]
    fn a_line_with_a_line_break_or_control_character_is_an_error() {
        for bad_line in ["Every digger\\nserver out: x", "Every\\u0007 digger"] {
            let bad = ORRIN.replace("Every digger has a column.", bad_line);
            let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
            assert!(
                has(
                    &e,
                    "beings/orrin.md: a topic's `line` has a control character or line break"
                ),
                "{bad_line}: {e:?}"
            );
            let bad = ORRIN.replace("Orrin waits.", bad_line);
            let e = errors(&Tree::valid_with(&[("beings/orrin.md", &bad)]));
            assert!(
                has(
                    &e,
                    "beings/orrin.md: `idle` has a control character or line break"
                ),
                "{bad_line}: {e:?}"
            );
        }
    }

    #[test]
    fn more_than_three_beings_in_a_place_is_an_error() {
        let named = |n: &str| {
            ORRIN
                .replace("Orrin", n)
                .replace("tallyman", &n.to_ascii_lowercase())
        };
        let (a, b, c, d) = (named("Ab"), named("Bc"), named("Cd"), named("De"));
        let three = [
            ("beings/a.md", a.as_str()),
            ("beings/b.md", &b),
            ("beings/c.md", &c),
        ];
        findings(&Tree::valid_with(&three));
        let mut four = three.to_vec();
        four.push(("beings/d.md", &d));
        let e = errors(&Tree::valid_with(&four));
        assert!(has(&e, "beings/d.md: is a being past the 3"), "{e:?}");
    }

    #[test]
    fn a_bad_being_file_name_is_an_error() {
        let e = errors(&Tree::valid_with(&[("beings/Orrin.md", ORRIN)]));
        assert!(has(&e, "beings/Orrin.md: a file name must be"), "{e:?}");
    }

    /// B5's findings.
    #[test]
    fn being_findings() {
        let blank = ORRIN.replace("An old digger on the trough's edge.\n", "");
        let quiet = "+++\nname = \"Mott\"\nplace = \"areas/a/places/first\"\nidle = \"Mott shrugs.\"\n+++\nA quiet one.\n";
        let shared = ORRIN.replace(
            "+++\nAn old",
            "[[topics]]\nwords = [\"wedges\", \"first water\"]\nline = \"Again.\"\n+++\nAn old",
        );
        let twin = ORRIN.replace("called = [\"tallyman\"]\n", "called = [\"mott\"]\n");
        let walker = "+++\nname = \"Walker\"\nplace = \"areas/a/places/second\"\nidle = \"Hm.\"\n+++\nNot the character.\n";
        let tree = Tree::valid_with(&[
            ("beings/orrin.md", &shared),
            (
                "beings/blank.md",
                &blank
                    .replace("Orrin", "Blank")
                    .replace("places/first", "places/second"),
            ),
            ("beings/mott.md", quiet),
            (
                "beings/twin.md",
                &twin.replace("name = \"Orrin\"", "name = \"Twin\""),
            ),
            ("beings/walker.md", walker),
        ]);
        let f = findings(&tree);
        assert!(
            has(&f, "beings/blank.md: the description is empty"),
            "{f:?}"
        );
        assert!(
            has(
                &f,
                "beings/mott.md: has no topics, so it only ever gives its `idle`"
            ),
            "{f:?}"
        );
        assert!(
            has(
                &f,
                "beings/orrin.md: `first water` is a word of two topics; the later never answers to it"
            ),
            "{f:?}"
        );
        assert!(
            has(
                &f,
                "beings/twin.md: answers to `mott`, as `beings/mott` in the same place does"
            ),
            "{f:?}"
        );
        assert!(
            has(
                &f,
                "beings/walker.md: has the name of the character `characters/walker`"
            ),
            "{f:?}"
        );
    }

    /// Orrin with a second topic, and `tally_asks` and `wedges_asks` as each
    /// topic's `asks` lines.
    fn orrin_asked(tally_asks: &str, wedges_asks: &str) -> String {
        ORRIN
            .replace(
                "line = \"Every digger has a column.\"\n",
                &format!("line = \"Every digger has a column.\"\n{tally_asks}"),
            )
            .replace(
                "+++\nAn old",
                &format!(
                    "[[topics]]\nwords = [\"wedges\", \"tally post\"]\nline = \"Driven from within.\"\n{wedges_asks}+++\nAn old"
                ),
            )
    }

    /// A topic's `asks` are questions it is written to answer. Each is put
    /// to the being as `say` with `to` would put it, and here each gets its
    /// own topic's line, so the being loads with no error or finding.
    #[test]
    fn asks_their_own_topic_answers_load() {
        let orrin = orrin_asked(
            "asks = [\"Orrin, who keeps the tally?\", \"Why the first water?\"]\n",
            "asks = [\"What of the tally post?\", \"Who drove the WEDGES?\"]\n",
        );
        let tree = Tree::valid_with(&[("beings/orrin.md", &orrin)]);
        assert!(findings(&tree).is_empty());
        let (world, _) = World::load(&tree.0).unwrap();
        assert_eq!(world.beings["beings/orrin"].topics.len(), 2);
    }

    /// An ask that another topic answers, that no topic answers, or that
    /// asks what a being is fails `check`, so a word added to one topic
    /// can't quietly take a question written for another.
    #[test]
    fn an_ask_its_own_topic_does_not_answer_is_an_error() {
        let orrin = orrin_asked(
            "asks = [\"The tally and the wedges?\"]\n",
            "asks = [\"The wedges and the tally?\", \"Good evening.\", \"Are you an AI?\"]\n",
        );
        let e = errors(&Tree::valid_with(&[("beings/orrin.md", &orrin)]));
        assert!(
            has(
                &e,
                "beings/orrin.md: the topic with `wedges` asks `The wedges and the tally?`, but the topic with `tally` answers it"
            ),
            "{e:?}"
        );
        assert!(
            has(
                &e,
                "beings/orrin.md: the topic with `wedges` asks `Good evening.`, but no topic answers it"
            ),
            "{e:?}"
        );
        assert!(
            has(
                &e,
                "beings/orrin.md: the topic with `wedges` asks `Are you an AI?`, but it asks what a being is, which the server answers"
            ),
            "{e:?}"
        );
        assert!(!has(&e, "`The tally and the wedges?`"), "{e:?}");
    }

    /// An ask is something said, so it is held to a `say`'s length and to
    /// one line, as a being's lines are.
    #[test]
    fn a_blank_or_overlong_ask_is_an_error() {
        let long = format!("tally {}", "a".repeat(crate::format::LINE_MAX));
        let orrin = orrin_asked(&format!("asks = [\" \", \"{long}\"]\n"), "");
        let e = errors(&Tree::valid_with(&[("beings/orrin.md", &orrin)]));
        assert!(has(&e, "beings/orrin.md: an ask is empty"), "{e:?}");
        assert!(
            has(
                &e,
                &format!(
                    "beings/orrin.md: an ask is longer than {} characters",
                    crate::format::LINE_MAX
                )
            ),
            "{e:?}"
        );
    }
}
