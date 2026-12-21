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
}

/// A thing in a place that `examine` shows (RFD 0044 FE1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feature {
    /// What `examine` takes, as the file gives it; found ignoring case.
    pub name: String,
    /// Trimmed, and never empty.
    pub text: String,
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

    /// The feature with this name, ignoring case and surrounding space, as
    /// [`exit`](Self::exit) finds an exit (RFD 0044 FE4).
    pub fn feature(&self, name: &str) -> Option<&Feature> {
        let name = name.trim();
        self.features
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(name))
    }
}
