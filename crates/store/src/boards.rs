//! Board items in the store (RFD 0036 BD5; RFD 0035 BF1, BF3, BF5; RFD
//! 0037 E-B1): the one kind of speech the server keeps.
//!
//! *What is kept.* Each item: its number (one sequence for posts and
//! comments, from 1), its board, the post it comments on, a post's title
//! and report mark, its text, the author's name as shown, and the world
//! time it was written. Beside it, and never shown: the writing account's
//! identifier; each up-vote's post, account identifier and world time; and,
//! per account, the version of the board notice last shown it and when.
//! Never a character, DID, handle, pass or address (RFD 0008 I1).
//!
//! *Withdrawal* (BF5; BD5). The title, text and name become empty and the
//! item is marked withdrawn; its number, time, account, comments and votes
//! stay. The store runs with SQLite's `secure_delete` on, so the bytes a
//! withdrawal frees in the database file are overwritten, and it
//! checkpoints its write-ahead log with `TRUNCATE` after each commit that
//! holds a withdrawal, and again when it opens, so a kill between the two
//! leaves no copy in a live file ([`crate::SqliteStore`]). Neither reaches
//! blocks a file system or a drive keeps elsewhere, and neither touches the
//! copies made before each schema change (`snapshot_before_migrating`),
//! which BF3's notice tells of.
//!
//! These are live state, committed whole with the world clock in one
//! [`crate::Change`], as every command is (0006 P11; P12 as RFD 0037 has
//! it).

use std::collections::BTreeMap;

use rusqlite::Transaction;

use crate::StoreError;

/// One board item (BD5). `title` is `Some` for a post and `None` for a
/// comment; `report` is only ever true of a post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The board: one of `ic`, `ooc` and `outside` (RFD 0036 BD1). A
    /// comment's is its post's.
    pub board: String,
    /// The post a comment is on; `None` for a post.
    pub post: Option<u64>,
    /// A post's title; `None` for a comment. Empty once withdrawn.
    pub title: Option<String>,
    /// A post's report mark (RFD 0035 BF6). Always false for a comment.
    pub report: bool,
    /// The text. Empty once withdrawn.
    pub text: String,
    /// The author's name as shown: the account's label (RFD 0025 Z17).
    /// Empty once withdrawn.
    pub name: String,
    /// The world time it was written (0006 P15).
    pub time: u64,
    /// The writing account's identifier, never shown (BD5), never a DID.
    pub account: String,
    /// Withdrawn by its author (BF5).
    pub withdrawn: bool,
}

impl Item {
    /// Whether this is a post, not a comment.
    pub fn is_post(&self) -> bool {
        self.post.is_none()
    }

    /// The item as a withdrawal leaves it (BF5; BD5): its title, text and
    /// name empty, and the rest as it was.
    pub fn withdrawn(&self) -> Item {
        Item {
            title: self.title.as_ref().map(|_| String::new()),
            text: String::new(),
            name: String::new(),
            withdrawn: true,
            ..self.clone()
        }
    }
}

/// What the store holds of the boards (BD5), in memory as the store does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Boards {
    /// Every item by number, withdrawn ones included.
    pub items: BTreeMap<u64, Item>,
    /// Every up-vote, by post and account, to its world time. One per
    /// account per post (RFD 0036 BD3).
    pub votes: BTreeMap<(u64, String), u64>,
    /// Per account, the board notice's version last shown it, and the
    /// world time it was shown (BD4; RFD 0035 BF3).
    pub notices: BTreeMap<String, (u32, u64)>,
}

/// One command's changes to the boards, inside a [`crate::Change`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardChange {
    /// Items written, by number. A number already held is refused, so an
    /// item is never overwritten.
    pub items: Vec<(u64, Item)>,
    /// Items withdrawn, by number (BF5).
    pub withdrawals: Vec<u64>,
    /// Up-votes given: `(post, account, time)`. A second vote of one
    /// account on one post is refused.
    pub votes: Vec<(u64, String, u64)>,
    /// Notices shown: `(account, version, time)`.
    pub notices: Vec<(String, u32, u64)>,
}

impl BoardChange {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
            && self.withdrawals.is_empty()
            && self.votes.is_empty()
            && self.notices.is_empty()
    }
}

impl Boards {
    /// Applies `change` in memory, as [`crate::Store::commit`] applies it
    /// on disk.
    pub fn apply(&mut self, change: &BoardChange) {
        for (number, item) in &change.items {
            self.items.insert(*number, item.clone());
        }
        for number in &change.withdrawals {
            if let Some(item) = self.items.get_mut(number) {
                *item = item.withdrawn();
            }
        }
        for (post, account, time) in &change.votes {
            self.votes.insert((*post, account.clone()), *time);
        }
        for (account, version, time) in &change.notices {
            self.notices.insert(account.clone(), (*version, *time));
        }
    }
}

/// Migration 4 -> 5: the board tables (BD5). Their columns hold no
/// character, DID, handle, pass or address.
pub(crate) const MIGRATION: &str = "CREATE TABLE board_items (
         number INTEGER PRIMARY KEY CHECK (number >= 1),
         board TEXT NOT NULL,
         post INTEGER,
         title TEXT,
         report INTEGER NOT NULL CHECK (report IN (0, 1)),
         text TEXT NOT NULL,
         name TEXT NOT NULL,
         time INTEGER NOT NULL,
         account TEXT NOT NULL,
         withdrawn INTEGER NOT NULL CHECK (withdrawn IN (0, 1)),
         CHECK ((post IS NULL) = (title IS NOT NULL)),
         CHECK (post IS NULL OR report = 0)
     );
     CREATE TABLE board_votes (
         post INTEGER NOT NULL,
         account TEXT NOT NULL,
         time INTEGER NOT NULL,
         PRIMARY KEY (post, account)
     );
     CREATE TABLE board_notices (
         account TEXT PRIMARY KEY,
         version INTEGER NOT NULL,
         time INTEGER NOT NULL
     );";

fn int(n: u64, what: &str) -> Result<i64, StoreError> {
    i64::try_from(n).map_err(|_| StoreError(format!("{what} out of range")))
}

fn unsigned(n: i64, what: &str) -> Result<u64, StoreError> {
    u64::try_from(n).map_err(|_| StoreError(format!("store is corrupt: {what} is negative")))
}

/// Reads every board record.
pub(crate) fn load(conn: &rusqlite::Connection) -> Result<Boards, StoreError> {
    let mut boards = Boards::default();
    let mut stmt = conn.prepare(
        "SELECT number, board, post, title, report, text, name, time, account, withdrawn
         FROM board_items ORDER BY number",
    )?;
    type Row = (
        i64,
        String,
        Option<i64>,
        Option<String>,
        bool,
        String,
        String,
        i64,
        String,
        bool,
    );
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
            ))
        })?
        .collect::<Result<Vec<Row>, _>>()?;
    for (number, board, post, title, report, text, name, time, account, withdrawn) in rows {
        let item = Item {
            board,
            post: post.map(|p| unsigned(p, "a comment's post")).transpose()?,
            title,
            report,
            text,
            name,
            time: unsigned(time, "an item's time")?,
            account,
            withdrawn,
        };
        boards
            .items
            .insert(unsigned(number, "an item's number")?, item);
    }
    let mut stmt = conn.prepare("SELECT post, account, time FROM board_votes")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (post, account, time) in rows {
        boards.votes.insert(
            (unsigned(post, "a vote's post")?, account),
            unsigned(time, "a vote's time")?,
        );
    }
    let mut stmt = conn.prepare("SELECT account, version, time FROM board_notices")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (account, version, time) in rows {
        let version = u32::try_from(version).map_err(|_| {
            StoreError("store is corrupt: a notice's version is out of range".into())
        })?;
        boards
            .notices
            .insert(account, (version, unsigned(time, "a notice's time")?));
    }
    Ok(boards)
}

/// Writes `change` inside the command's transaction. An item number
/// already held, or a second vote of one account on one post, fails the
/// whole commit, so nothing is overwritten.
pub(crate) fn commit(tx: &Transaction<'_>, change: &BoardChange) -> Result<(), StoreError> {
    for (number, item) in &change.items {
        tx.execute(
            "INSERT INTO board_items
             (number, board, post, title, report, text, name, time, account, withdrawn)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                int(*number, "an item's number")?,
                item.board,
                item.post.map(|p| int(p, "a comment's post")).transpose()?,
                item.title,
                item.report,
                item.text,
                item.name,
                int(item.time, "an item's time")?,
                item.account,
                item.withdrawn,
            ],
        )?;
    }
    for number in &change.withdrawals {
        let n = tx.execute(
            "UPDATE board_items
             SET title = CASE WHEN title IS NULL THEN NULL ELSE '' END,
                 text = '', name = '', withdrawn = 1
             WHERE number = ?1",
            [int(*number, "an item's number")?],
        )?;
        if n != 1 {
            return Err(StoreError(format!("no item {number} to withdraw")));
        }
    }
    for (post, account, time) in &change.votes {
        tx.execute(
            "INSERT INTO board_votes (post, account, time) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                int(*post, "a vote's post")?,
                account,
                int(*time, "a vote's time")?
            ],
        )?;
    }
    for (account, version, time) in &change.notices {
        tx.execute(
            "INSERT INTO board_notices (account, version, time) VALUES (?1, ?2, ?3)
             ON CONFLICT (account) DO UPDATE
             SET version = excluded.version, time = excluded.time",
            rusqlite::params![account, version, int(*time, "a notice's time")?],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::{Change, MIGRATIONS, SqliteStore, Store, snapshot_path};

    /// A phrase no fixture holds, to look for wherever a withdrawn item
    /// must not be.
    const SENTINEL: &str = "cobalt-wren-sentinel-0036";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let dir = std::env::temp_dir().join(format!(
                "dd-boards-{tag}-{}",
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

    fn post(board: &str, title: &str, text: &str, account: &str, time: u64) -> Item {
        Item {
            board: board.into(),
            post: None,
            title: Some(title.into()),
            report: board == "ooc",
            text: text.into(),
            name: "a".into(),
            time,
            account: account.into(),
            withdrawn: false,
        }
    }

    fn comment(on: u64, text: &str, account: &str, time: u64) -> Item {
        Item {
            board: "ic".into(),
            post: Some(on),
            title: None,
            report: false,
            text: text.into(),
            name: "b".into(),
            time,
            account: account.into(),
            withdrawn: false,
        }
    }

    fn change(clock: u64, boards: BoardChange) -> Change {
        Change {
            clock,
            boards,
            ..Change::default()
        }
    }

    fn holds(bytes: &[u8], needle: &str) -> bool {
        bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
    }

    fn read(path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap_or_default()
    }

    fn wal(path: &Path) -> PathBuf {
        let mut p = path.as_os_str().to_owned();
        p.push("-wal");
        p.into()
    }

    /// BD5: items, votes and notices are kept, survive reopening, and a
    /// withdrawal empties the title, text and name and keeps the rest.
    #[test]
    fn items_votes_and_notices_are_kept_and_withdrawal_empties_the_words() {
        let dir = TempDir::new("kept");
        let path = dir.0.join("live.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        let mut want = crate::LiveState::default();
        let changes = [
            change(
                1,
                BoardChange {
                    notices: vec![("acct-a".into(), 1, 1)],
                    ..BoardChange::default()
                },
            ),
            change(
                2,
                BoardChange {
                    items: vec![(1, post("ic", "A tale", "It went well.", "acct-a", 2))],
                    ..BoardChange::default()
                },
            ),
            change(
                3,
                BoardChange {
                    items: vec![(2, comment(1, "Nice.", "acct-b", 3))],
                    votes: vec![(1, "acct-b".into(), 3)],
                    ..BoardChange::default()
                },
            ),
            change(
                4,
                BoardChange {
                    withdrawals: vec![1],
                    ..BoardChange::default()
                },
            ),
        ];
        for c in &changes {
            store.commit(c).unwrap();
            want.apply(c);
        }
        drop(store);
        let got = SqliteStore::open(&path).unwrap().load().unwrap();
        assert_eq!(got, want);
        let one = &got.boards.items[&1];
        assert!(one.withdrawn);
        assert_eq!(one.title.as_deref(), Some(""));
        assert_eq!((one.text.as_str(), one.name.as_str()), ("", ""));
        assert_eq!((one.time, one.account.as_str()), (2, "acct-a"));
        assert_eq!(got.boards.items[&2].text, "Nice.");
        assert_eq!(got.boards.votes[&(1, "acct-b".to_string())], 3);
        assert_eq!(got.boards.notices["acct-a"], (1, 1));
    }

    /// An item number already held, a second vote of one account on one
    /// post, or a withdrawal of no item fails the whole commit, and nothing
    /// of it is kept.
    #[test]
    fn a_commit_that_would_overwrite_keeps_nothing() {
        let dir = TempDir::new("whole");
        let path = dir.0.join("live.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        store
            .commit(&change(
                1,
                BoardChange {
                    items: vec![(1, post("ic", "t", "x", "acct-a", 1))],
                    votes: vec![(1, "acct-b".into(), 1)],
                    ..BoardChange::default()
                },
            ))
            .unwrap();
        let before = store.load().unwrap();
        for bad in [
            BoardChange {
                items: vec![
                    (2, post("ic", "t2", "y", "acct-a", 2)),
                    (1, post("ic", "again", "z", "acct-a", 2)),
                ],
                ..BoardChange::default()
            },
            BoardChange {
                items: vec![(2, post("ic", "t2", "y", "acct-a", 2))],
                votes: vec![(1, "acct-b".into(), 2)],
                ..BoardChange::default()
            },
            BoardChange {
                items: vec![(2, post("ic", "t2", "y", "acct-a", 2))],
                withdrawals: vec![9],
                ..BoardChange::default()
            },
        ] {
            assert!(store.commit(&change(2, bad)).is_err());
            assert_eq!(store.load().unwrap(), before);
        }
    }

    /// BD5, BD9 step 1: after a withdrawal commits, its sentinel is in
    /// neither the live store's file nor its write-ahead log, while the
    /// store is open and after it closes; and `secure_delete` is on.
    #[test]
    fn a_withdrawn_sentinel_is_in_no_live_file() {
        let dir = TempDir::new("sentinel");
        let path = dir.0.join("live.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        let on: i64 = store
            .conn
            .query_row("PRAGMA secure_delete", [], |r| r.get(0))
            .unwrap();
        assert_eq!(on, 1);
        let mut n = 0;
        let mut add = |store: &mut SqliteStore, text: String, title: String| {
            n += 1;
            store
                .commit(&change(
                    n,
                    BoardChange {
                        items: vec![(n, post("outside", &title, &text, "acct-a", n))],
                        ..BoardChange::default()
                    },
                ))
                .unwrap();
            n
        };
        for k in 0..40 {
            add(
                &mut store,
                format!("filler {k} {}", "y".repeat(900)),
                "f".into(),
            );
        }
        let long = format!("{SENTINEL} {}", "x".repeat(1900));
        let target = add(&mut store, long, format!("{SENTINEL} title"));
        let short = add(&mut store, SENTINEL.into(), "short".into());
        for k in 0..40 {
            add(
                &mut store,
                format!("after {k} {}", "z".repeat(900)),
                "f".into(),
            );
        }
        assert!(holds(&read(&path), SENTINEL) || holds(&read(&wal(&path)), SENTINEL));
        for (i, number) in [target, short].into_iter().enumerate() {
            store
                .commit(&change(
                    1000 + i as u64,
                    BoardChange {
                        withdrawals: vec![number],
                        ..BoardChange::default()
                    },
                ))
                .unwrap();
        }
        assert!(!holds(&read(&path), SENTINEL), "the sentinel in the store");
        assert!(
            !holds(&read(&wal(&path)), SENTINEL),
            "the sentinel in the log"
        );
        assert_eq!(read(&wal(&path)).len(), 0);
        drop(store);
        for p in [path.clone(), wal(&path)] {
            assert!(!holds(&read(&p), SENTINEL), "{}", p.display());
        }
        let state = SqliteStore::open(&path).unwrap().load().unwrap();
        assert!(state.boards.items[&target].withdrawn);
        assert_eq!(state.boards.items.len(), 82);
    }

    /// BD5: a kill between a withdrawal's commit and its checkpoint leaves
    /// the words in the log's earlier frames; the next opening empties the
    /// log, so they are then in no live file. The files are copied as the
    /// kill would leave them, while the store is open.
    #[test]
    fn opening_empties_a_log_a_kill_left() {
        let dir = TempDir::new("killed");
        let path = dir.0.join("live.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        store
            .commit(&change(
                1,
                BoardChange {
                    items: vec![(1, post("ic", "t", SENTINEL, "acct-a", 1))],
                    ..BoardChange::default()
                },
            ))
            .unwrap();
        // The withdrawal committed, and no checkpoint after it.
        store
            .conn
            .execute(
                "UPDATE board_items SET title = '', text = '', name = '', withdrawn = 1
                 WHERE number = 1",
                [],
            )
            .unwrap();
        let copy = dir.0.join("copy.sqlite");
        std::fs::write(&copy, read(&path)).unwrap();
        std::fs::write(wal(&copy), read(&wal(&path))).unwrap();
        assert!(holds(&read(&wal(&copy)), SENTINEL));
        // Held open while the files are read: closing the last connection
        // checkpoints too, and would hide an opening that did not.
        let mut opened = SqliteStore::open(&copy).unwrap();
        let state = opened.load().unwrap();
        assert!(state.boards.items[&1].withdrawn);
        assert!(!holds(&read(&copy), SENTINEL), "in the database while open");
        assert!(
            !holds(&read(&wal(&copy)), SENTINEL),
            "in the wal while open"
        );
        drop(opened);
    }

    /// RFD 0035 BF3, BD9 step 1: the copy made before a schema change keeps
    /// what the store held then, a withdrawn sentinel included, so the
    /// notice's word that such copies keep it is true. A later migration
    /// is stood in for by one more, harmless, statement.
    #[test]
    fn a_pre_migration_copy_keeps_what_was_later_withdrawn() {
        let dir = TempDir::new("copy");
        let path = dir.0.join("live.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        store
            .commit(&change(
                1,
                BoardChange {
                    items: vec![(1, post("ic", "t", SENTINEL, "acct-a", 1))],
                    ..BoardChange::default()
                },
            ))
            .unwrap();
        drop(store);
        let mut later: Vec<&str> = MIGRATIONS.to_vec();
        later.push("CREATE TABLE later (id INTEGER PRIMARY KEY);");
        let mut store = SqliteStore::open_with(&path, None, &later).unwrap();
        let copy = snapshot_path(&path, MIGRATIONS.len());
        assert!(holds(&read(&copy), SENTINEL));
        store
            .commit(&change(
                2,
                BoardChange {
                    withdrawals: vec![1],
                    ..BoardChange::default()
                },
            ))
            .unwrap();
        assert!(!holds(&read(&path), SENTINEL));
        assert!(!holds(&read(&wal(&path)), SENTINEL));
        assert!(holds(&read(&copy), SENTINEL));
    }
}
