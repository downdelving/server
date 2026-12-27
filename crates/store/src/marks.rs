//! Marks left on features of places, through `mark`.
//!
//! *What is kept.* Each mark: the identifier of the place, the name of the
//! feature as the content gives it, and the identifier of the character
//! who made it, in the order they were made. Never a name, an account or
//! any words: the text of a mark is the content's, and a character's name
//! is read from the content when it is shown.
//!
//! A character leaves one mark on a feature at most; a second of the same
//! is refused by the schema, so the world loop adds none.
//!
//! These are live state, committed whole with the world clock in one
//! [`crate::Change`], as every command is.

use rusqlite::Transaction;

use crate::StoreError;

/// One mark: who made it, and on what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    /// The place's identifier, such as `areas/a/places/well`.
    pub place: String,
    /// The feature's name, as the place's file gives it.
    pub feature: String,
    /// The character's identifier, such as `characters/yoss`.
    pub character: String,
}

impl Mark {
    /// Whether this mark is on `feature` of `place`, the feature's name
    /// compared ignoring ASCII case, as `examine` finds a feature.
    pub fn is_on(&self, place: &str, feature: &str) -> bool {
        self.place == place && self.feature.eq_ignore_ascii_case(feature)
    }

    /// Whether this mark is the same as `other`: the same character's, on
    /// the same feature.
    pub fn is_same_as(&self, other: &Mark) -> bool {
        self.character == other.character && self.is_on(&other.place, &other.feature)
    }
}

/// Every mark made, oldest first, in memory as the store holds them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    pub made: Vec<Mark>,
}

impl Marks {
    /// Applies the marks of a change in memory, as [`crate::Store::commit`]
    /// applies them on disk.
    pub fn apply(&mut self, marks: &[Mark]) {
        self.made.extend(marks.iter().cloned());
    }

    /// Whether `mark` has been made already.
    pub fn holds(&self, mark: &Mark) -> bool {
        self.made.iter().any(|m| m.is_same_as(mark))
    }

    /// The characters who have marked `feature` of `place`, newest first.
    pub fn makers_newest_first(&self, place: &str, feature: &str) -> Vec<&str> {
        self.made
            .iter()
            .rev()
            .filter(|m| m.is_on(place, feature))
            .map(|m| m.character.as_str())
            .collect()
    }
}

/// Migration 5 -> 6: the marks. `number` keeps the order they were made.
pub(crate) const MIGRATION: &str = "CREATE TABLE marks (
         number INTEGER PRIMARY KEY,
         place TEXT NOT NULL,
         feature TEXT NOT NULL COLLATE NOCASE,
         character TEXT NOT NULL,
         UNIQUE (place, feature, character)
     );";

/// Reads every mark, oldest first.
pub(crate) fn load(conn: &rusqlite::Connection) -> Result<Marks, StoreError> {
    let mut stmt = conn.prepare("SELECT place, feature, character FROM marks ORDER BY number")?;
    let made = stmt
        .query_map([], |r| {
            Ok(Mark {
                place: r.get(0)?,
                feature: r.get(1)?,
                character: r.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Marks { made })
}

/// Writes `marks` inside the command's transaction, in order. A mark
/// already made fails the whole commit.
pub(crate) fn commit(tx: &Transaction<'_>, marks: &[Mark]) -> Result<(), StoreError> {
    for mark in marks {
        tx.execute(
            "INSERT INTO marks (place, feature, character) VALUES (?1, ?2, ?3)",
            [&mark.place, &mark.feature, &mark.character],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rusqlite::Connection;

    use super::*;
    use crate::{Change, MIGRATIONS, SqliteStore, Store};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let dir = std::env::temp_dir().join(format!(
                "dd-marks-{tag}-{}",
                downdelving_scratch::process_tag()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const WELL: &str = "areas/a/places/well";

    fn mark(feature: &str, character: &str) -> Mark {
        Mark {
            place: WELL.into(),
            feature: feature.into(),
            character: character.into(),
        }
    }

    fn change(clock: u64, marks: Vec<Mark>) -> Change {
        Change {
            clock,
            marks,
            ..Change::default()
        }
    }

    #[test]
    fn marks_are_kept_in_order_and_survive_reopening() {
        let dir = TempDir::new("kept");
        let path = dir.0.join("live.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        let mut want = crate::LiveState::default();
        for c in [
            change(1, vec![mark("tally-post", "characters/zenna")]),
            change(2, vec![mark("tally-post", "characters/yoss")]),
            change(3, vec![mark("kerbstone", "characters/yoss")]),
        ] {
            store.commit(&c).unwrap();
            want.apply(&c);
        }
        drop(store);
        let got = SqliteStore::open(&path).unwrap().load().unwrap();
        assert_eq!(got, want);
        assert_eq!(
            got.marks.makers_newest_first(WELL, "Tally-Post"),
            ["characters/yoss", "characters/zenna"]
        );
        assert_eq!(
            got.marks.makers_newest_first(WELL, "kerbstone"),
            ["characters/yoss"]
        );
        assert!(got.marks.makers_newest_first(WELL, "wedges").is_empty());
        assert!(got.marks.holds(&mark("TALLY-POST", "characters/zenna")));
        assert!(!got.marks.holds(&mark("kerbstone", "characters/zenna")));
    }

    /// The same character's mark on the same feature, its name in any
    /// case, fails the whole commit, and nothing of it is kept.
    #[test]
    fn a_second_of_the_same_mark_keeps_nothing() {
        let dir = TempDir::new("twice");
        let path = dir.0.join("live.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        store
            .commit(&change(1, vec![mark("tally-post", "characters/yoss")]))
            .unwrap();
        let before = store.load().unwrap();
        let again = change(
            2,
            vec![
                mark("kerbstone", "characters/yoss"),
                mark("Tally-Post", "characters/yoss"),
            ],
        );
        assert!(store.commit(&again).is_err());
        assert_eq!(store.load().unwrap(), before);
    }

    /// The table holds the place, feature and character, and the order.
    #[test]
    fn the_marks_table_holds_no_name_or_account() {
        let dir = TempDir::new("columns");
        let path = dir.0.join("live.sqlite");
        drop(SqliteStore::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        let columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('marks') ORDER BY cid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(columns, ["number", "place", "feature", "character"]);
    }

    /// A store at version 5, from before marks, gains the table and keeps
    /// what it held.
    #[test]
    fn a_version_5_store_gains_marks() {
        let dir = TempDir::new("migrate-5");
        let path = dir.0.join("live.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            for sql in &MIGRATIONS[..5] {
                conn.execute_batch(sql).unwrap();
            }
            conn.execute(
                "INSERT INTO positions (character, place) VALUES ('characters/yoss', ?1)",
                [WELL],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 5).unwrap();
        }
        let mut store = SqliteStore::open(&path).unwrap();
        let state = store.load().unwrap();
        assert_eq!(state.positions["characters/yoss"], WELL);
        assert!(state.marks.made.is_empty());
        store
            .commit(&change(1, vec![mark("tally-post", "characters/yoss")]))
            .unwrap();
        assert_eq!(store.load().unwrap().marks.made.len(), 1);
        assert!(crate::snapshot_path(&path, 5).exists());
    }
}
