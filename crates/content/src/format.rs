//! The files of a world tree, field by field.
//!
//! Every file the server reads is described here, and every field it accepts is
//! documented on the struct that holds it. A field not listed is an error, not
//! something silently ignored, so a misspelt key is caught by `check`.
//!
//! Entity files (places and characters) are Markdown with TOML front matter
//! between two `+++` lines, the shape the `rfd` repository uses (RFD 0006, P5).
//! The front matter is the data; the body after it is the description a
//! visitor reads, with surrounding blank lines trimmed.
//!
//! ```text
//! +++
//! name = "The Second Room"
//!
//! [[exits]]
//! name = "west"
//! to = "areas/test/places/first"
//! +++
//!
//! A plain room. The only way out is back to the west.
//! ```

use serde::Deserialize;

/// The format version this server reads. `world.toml` must name it.
pub const FORMAT_VERSION: u32 = 1;

/// `world.toml`, at the root of the tree.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldFile {
    /// The version of this format the tree is written in. Must equal
    /// [`FORMAT_VERSION`].
    pub format: u32,
    /// Identifiers of the start places, for example
    /// `["areas/test/places/first"]`. At least one. A new character begins in
    /// the first, and every place must be reachable from one of them.
    pub start: Vec<String>,
    /// World seconds that pass for each real second while the server runs
    /// (RFD 0006, P15). A whole number, at least 1; `1` is the placeholder
    /// until canon and a rules RFD set it.
    pub clock_scale: u32,
}

/// `areas/<area>/area.toml`: one per area directory.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaFile {
    /// The area's name as a person would say it.
    pub name: String,
}

/// Front matter of `areas/<area>/places/<slug>.md`. The body is the place's
/// description.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaceFile {
    /// The place's name, shown as the heading of `look`.
    pub name: String,
    /// The exits that leave this place. An exit is one-way; a passage both
    /// ways is two exits, one in each place (RFD 0006, P16). May be empty.
    #[serde(default)]
    pub exits: Vec<ExitFile>,
    /// Things in this place a visitor may look at closely with `examine`
    /// (RFD 0044 FE1), in the order `look` names them. May be empty, and is
    /// when not given.
    #[serde(default)]
    pub features: Vec<FeatureFile>,
}

/// One `[[exits]]` table in a place's front matter.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitFile {
    /// What a visitor types to `go` through it, such as `east` or `door`.
    /// Unique within the place, ignoring case. A name `go` can take
    /// ([`is_exit_name`]): letters, digits and single hyphens, such as
    /// `long-hall`, so not `North Gate`.
    pub name: String,
    /// The identifier of the place it leads to: its path without `.md`, such
    /// as `areas/test/places/second` (RFD 0006, P6).
    pub to: String,
    /// What a visitor sees of the exit in `look`. Optional; without it `look`
    /// names the place the exit leads to.
    #[serde(default)]
    pub description: Option<String>,
}

/// One `[[features]]` table in a place's front matter (RFD 0044 FE1).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeatureFile {
    /// What a visitor gives `examine`, such as `kerbstone` or `iron-eye`.
    /// Held to the rule for an exit's name ([`is_exit_name`]), and unique
    /// within the place, ignoring case. A feature may share an exit's name.
    pub name: String,
    /// What `examine` shows: plain prose, trimmed. Must not be empty, nor
    /// longer than [`FEATURE_TEXT_MAX`] characters.
    pub text: String,
}

/// Front matter of `characters/<slug>.md`, a played character. The body is
/// the character's description.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterFile {
    /// The character's name.
    pub name: String,
}

/// Splits an entity file into its front matter (without the `+++` lines) and
/// its body, trimmed.
pub fn split_front_matter(text: &str) -> Result<(&str, &str), String> {
    let rest = text
        .strip_prefix("+++\n")
        .or_else(|| text.strip_prefix("+++\r\n"))
        .ok_or("does not begin with a `+++` line opening the front matter")?;
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "+++" {
            return Ok((&rest[..offset], rest[offset + line.len()..].trim()));
        }
        offset += line.len();
    }
    Err("the front matter is never closed by a second `+++` line".to_string())
}

/// Whether `s` is a valid slug: the name of an area directory or of an
/// entity file without `.md`. Lowercase ASCII letters, digits and single
/// hyphens, not at either end.
pub fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("--")
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether `s` is shaped as an identifier: an entity's path without `.md`
/// (RFD 0006, P6), so one or more slugs ([`is_slug`]) joined by single `/`,
/// such as `areas/test/places/first`, `characters/walker` or `east`.
///
/// This is the shape only; whether anything has that identifier is another
/// question. It is the rule for an argument a back door's registry entry
/// types `identifier` (RFD 0011, Z4): nothing in the RFDs or `rfd-check`
/// defines that type more narrowly, and this is what the content format
/// means by the word.
pub fn is_identifier(s: &str) -> bool {
    s.split('/').all(is_slug)
}

/// The longest identifier a door's argument takes, in characters. An engine
/// default, well inside W22's 4,096 bytes for a line, so a door's transport
/// takes the longest command whole. Of content, only an exit's name is held
/// to it, since `go` takes that name as an argument (server #8).
pub const IDENTIFIER_MAX: usize = 200;

/// The most features a place may have (RFD 0044 FE1): an engine default, so
/// that one place hands a resident a bounded amount to read.
pub const FEATURES_MAX: usize = 20;

/// The longest text a feature may have, in characters, after trimming (RFD
/// 0044 FE1): an engine default, as [`FEATURES_MAX`] is.
pub const FEATURE_TEXT_MAX: usize = 2000;

/// Whether `go` can take an exit with this name: `go` takes an identifier of
/// at most [`IDENTIFIER_MAX`] characters ([`is_identifier`]) and finds the
/// exit ignoring case, so the name in lowercase must be one (server #8).
pub fn is_exit_name(name: &str) -> bool {
    name.chars().count() <= IDENTIFIER_MAX && is_identifier(&name.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_front_matter_and_trims_body() {
        let (front, body) = split_front_matter("+++\nname = \"A\"\n+++\n\nText.\n\n").unwrap();
        assert_eq!(front, "name = \"A\"\n");
        assert_eq!(body, "Text.");
    }

    #[test]
    fn accepts_crlf() {
        let (front, body) = split_front_matter("+++\r\nname = \"A\"\r\n+++\r\nText.\r\n").unwrap();
        assert_eq!(front, "name = \"A\"\r\n");
        assert_eq!(body, "Text.");
    }

    #[test]
    fn rejects_missing_or_unclosed_front_matter() {
        assert!(split_front_matter("name = \"A\"\n").is_err());
        assert!(split_front_matter("+++\nname = \"A\"\n").is_err());
    }

    #[test]
    fn slugs() {
        for good in ["first", "a1", "long-hall", "x"] {
            assert!(is_slug(good), "{good}");
        }
        for bad in ["", "-a", "a-", "a--b", "Hall", "a_b", "a.b", "é"] {
            assert!(!is_slug(bad), "{bad}");
        }
    }

    #[test]
    fn identifiers() {
        for good in ["east", "long-hall", "areas/test", "areas/test/places/first"] {
            assert!(is_identifier(good), "{good}");
        }
        for bad in [
            "",
            "/",
            "/east",
            "east/",
            "a//b",
            "East",
            " east",
            "east ",
            "north gate",
            "../x",
            "a/./b",
            "a\\b",
            "a/B",
            "\u{0}",
        ] {
            assert!(!is_identifier(bad), "{bad:?}");
        }
    }

    #[test]
    fn exit_names_are_what_go_can_take() {
        for good in ["east", "East", "long-hall", "in", "a/b"] {
            assert!(is_exit_name(good), "{good}");
        }
        let longest = "a".repeat(IDENTIFIER_MAX);
        assert!(is_exit_name(&longest));
        for bad in ["North Gate", "north_gate", "", "-east", "é", "a//b"] {
            assert!(!is_exit_name(bad), "{bad:?}");
        }
        assert!(!is_exit_name(&format!("{longest}a")));
    }
}
