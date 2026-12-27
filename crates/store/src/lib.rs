//! Live state storage (RFD 0006, P11).
//!
//! Live state is what play changes; content is what authors write, and the two
//! are kept apart (A2): live state names content by identifier and never holds
//! its text. At the milestone live state is two things, both *durable* in P12's
//! sense: where each played character is, and the world clock. A third waits
//! for the front doors (RFD 0012): which account holds which pooled character
//! (0007 D19), so that a restart does not hand a character on. A fourth is
//! for the front doors too: which accounts have a pass found in the clear
//! and revoked to be told of at their next opening (RFD 0008 G4; RFD 0012
//! W7 step 4, W12; RFD 0019 M14).
//!
//! A fifth is the boards (RFD 0036 BD5; RFD 0037 E-B1): board items,
//! their up-votes and which board notice each account was shown, the one
//! speech the server keeps, with withdrawal that erases an item's words
//! from the live store ([`boards`]).
//!
//! A sixth is the marks characters have left on features of places
//! through `mark` ([`marks`]): which character marked which feature of
//! which place, by identifier, in the order made.
//!
//! A scratch test instance's store also holds its *instance mark* (RFD
//! 0023 U2): the instance identifier of its ledger's genesis record, set
//! once at the instance's first start by [`SqliteStore::mark_instance`], so
//! that `serve` can refuse a store from another ledger, or an unmarked one,
//! beside a marked ledger, and refuse a marked store without
//! `--test-instance` even when no ledger is configured.
//!
//! The world loop is the only caller. It holds live state in memory and hands
//! every change to [`Store::commit`] before it replies, so a killed process
//! never leaves a half-applied command (P20 a). [`Store`] is the whole
//! interface, so that another database can replace SQLite.

pub mod boards;
pub mod enrolment;
pub mod ledger;
pub mod marks;
pub mod passes;

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};

/// Live state as the store holds it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveState {
    /// World time in seconds (P15).
    pub clock: u64,
    /// Character identifier to the identifier of the place it is in.
    pub positions: BTreeMap<String, String>,
    /// Character identifier to the account that holds it (0007 D19).
    pub holds: BTreeMap<String, Hold>,
    /// Account identifier to the generation of its notice that a pass of
    /// it was found in the clear and revoked (RFD 0008 G4; RFD 0012 W12),
    /// shown at its next opening (W7 step 4; RFD 0019 M14) and cleared once
    /// a session has had it. The generation grows with each finding, so a
    /// finding after the one shown is not cleared with it. Only the account
    /// identifier is kept: never a DID (0008 I1), a pass, its hash or where
    /// it was found. The revocation itself is the ledger's record (M14).
    pub found: BTreeMap<String, u64>,
    /// The boards (RFD 0036 BD5).
    pub boards: boards::Boards,
    /// The marks left on features, oldest first ([`marks`]).
    pub marks: marks::Marks,
}

impl LiveState {
    /// Applies `change` in memory, as [`Store::commit`] applies it on
    /// disk: the one rule for both, so the world loop's memory, a test's
    /// fake store and the crash tests' model agree.
    pub fn apply(&mut self, change: &Change) {
        self.clock = change.clock;
        for (character, place) in &change.positions {
            self.positions.insert(character.clone(), place.clone());
        }
        for (character, hold) in &change.holds {
            match hold {
                Some(hold) => self.holds.insert(character.clone(), hold.clone()),
                None => self.holds.remove(character),
            };
        }
        for (account, generation) in &change.found {
            match generation {
                Some(g) => self.found.insert(account.clone(), *g),
                None => self.found.remove(account),
            };
        }
        self.boards.apply(&change.boards);
        self.marks.apply(&change.marks);
    }
}

/// An account's hold on a pooled character (RFD 0007, D19): "it stays that
/// account's to re-attach to for a day of world time after its session went
/// away". Live state, not a binding: a binding of a personal character is
/// permanent and kept in the ledger (0006 P12, 0007 D16), and a hold ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    /// The account identifier, never a DID (0008 I1).
    pub account: String,
    /// The world time (P15) at which the character went away (0006 P33), or
    /// `None` while a session of the account is attached and its lease runs.
    pub away_since: Option<u64>,
}

/// One command's changes, committed together or not at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    /// World time as of this command. Every commit carries the clock.
    pub clock: u64,
    /// New positions: `(character, place)`.
    pub positions: Vec<(String, String)>,
    /// Holds set, `(character, Some(hold))`, or ended, `(character, None)`,
    /// in order.
    pub holds: Vec<(String, Option<Hold>)>,
    /// Found-pass notices set, `(account, Some(generation))`, or cleared,
    /// `(account, None)`, in order ([`LiveState::found`]).
    pub found: Vec<(String, Option<u64>)>,
    /// Board items written and withdrawn, up-votes and notices shown (RFD
    /// 0036 BD5).
    pub boards: boards::BoardChange,
    /// Marks made, in order ([`marks`]). One already made is refused.
    pub marks: Vec<marks::Mark>,
}

/// A failure of the store. Its text is for an operator's log.
#[derive(Debug)]
pub struct StoreError(pub String);

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError(format!("store: {e}"))
    }
}

/// What the world loop needs of a store.
pub trait Store: Send {
    /// Reads all live state, as at the last commit.
    fn load(&mut self) -> Result<LiveState, StoreError>;
    /// Makes `change` durable, all of it or none of it. When this returns
    /// `Ok`, the change survives the process being killed.
    fn commit(&mut self, change: &Change) -> Result<(), StoreError>;
}

/// Schema migrations, numbered by position: entry `n` takes the store from
/// version `n` to `n + 1`. Forward only (P20 f): a migration is never edited
/// once released, only followed by another.
const MIGRATIONS: &[&str] = &[
    // 0 -> 1
    "CREATE TABLE clock (
         id INTEGER PRIMARY KEY CHECK (id = 1),
         seconds INTEGER NOT NULL
     );
     INSERT INTO clock (id, seconds) VALUES (1, 0);
     CREATE TABLE positions (
         character TEXT PRIMARY KEY,
         place TEXT NOT NULL
     );",
    // 1 -> 2: holds on pooled characters (RFD 0007 D19; RFD 0012 W8, W9).
    "CREATE TABLE holds (
         character TEXT PRIMARY KEY,
         account TEXT NOT NULL,
         away_since INTEGER
     );",
    // 2 -> 3: notices of a pass found in the clear and revoked, for the
    // account's next opening (RFD 0008 G4; RFD 0012 W7 step 4, W12; RFD
    // 0019 M14). Written on the branch `front-door/mcp` with the front door,
    // and on `main` since that door was admitted (RFD 0022); its number is
    // fixed now that served stores hold it.
    "CREATE TABLE found (
         account TEXT PRIMARY KEY,
         generation INTEGER NOT NULL
     );",
    // 3 -> 4: a scratch test instance's mark, its ledger's genesis
    // identifier (RFD 0023 U2). One row at most, set once. Written on the
    // branch `front-door/agent-passes`, and on `main` since; its number is
    // fixed now that served stores hold it.
    "CREATE TABLE instance (
         id INTEGER PRIMARY KEY CHECK (id = 1),
         genesis TEXT NOT NULL
     );",
    // 4 -> 5: the boards (RFD 0036 BD5). A store at version 4 is copied
    // whole first, as every migrated store is (P20 f), and that copy keeps
    // whatever it held; RFD 0035 BF3's notice says so.
    boards::MIGRATION,
    // 5 -> 6: the marks left on features of places through `mark`.
    marks::MIGRATION,
];

/// The SQLite store: one file in the data directory, opened by one process.
pub struct SqliteStore {
    conn: Connection,
}

impl SqliteStore {
    /// Opens or creates the store at `path` and brings its schema up to date.
    ///
    /// The file is held with an exclusive lock for as long as the store is
    /// open, so a second server pointed at the same data directory fails here
    /// rather than sharing it. The lock goes with the process, however it
    /// ends.
    ///
    /// The file, and the write-ahead log and shared-memory files SQLite keeps
    /// beside it, are made mode 0600 whatever the umask.
    pub fn open(path: &Path) -> Result<SqliteStore, StoreError> {
        Self::open_marking(path, None)
    }

    /// Creates the store at `path` as a scratch test instance's, marked
    /// with its ledger's genesis identifier `genesis` in the same
    /// transaction that gives it its schema (RFD 0023 U2), so that no crash
    /// leaves it with a schema and no mark. Only a new store is taken:
    /// nothing at `path`, or a file with no schema, as a crash before that
    /// transaction leaves ([`StoreLook::Empty`]). A store with a schema,
    /// marked or not, is refused and left as it was, with no copy made. An
    /// identifier not in its form is refused before anything is created.
    /// Errors hold no identifier.
    pub fn create_marked(path: &Path, genesis: &str) -> Result<SqliteStore, StoreError> {
        if !enrolment::is_instance_id(genesis) {
            return Err(StoreError(
                "store: an instance mark not in its form is refused".into(),
            ));
        }
        Self::open_marking(path, Some(genesis))
    }

    fn open_marking(path: &Path, mark: Option<&str>) -> Result<SqliteStore, StoreError> {
        Self::open_with(path, mark, MIGRATIONS)
    }

    fn open_with(
        path: &Path,
        mark: Option<&str>,
        migrations: &[&str],
    ) -> Result<SqliteStore, StoreError> {
        Self::open_inner(path, mark, migrations).map_err(|e| match e {
            Opening::Sqlite(rusqlite::Error::SqliteFailure(f, _))
                if matches!(
                    f.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                ) =>
            {
                StoreError(format!(
                    "store {} is in use by another process (is a server already running on this data directory?)",
                    path.display()
                ))
            }
            Opening::Sqlite(e) => e.into(),
            Opening::Other(e) => e,
        })
    }

    fn open_inner(
        path: &Path,
        mark: Option<&str>,
        migrations: &[&str],
    ) -> Result<SqliteStore, Opening> {
        let other = |e: std::io::Error| {
            Opening::Other(StoreError(format!("store {}: {e}", path.display())))
        };
        // Create the file owner-only before SQLite opens it; SQLite gives the
        // files it adds beside it the same mode.
        let existed = fs::symlink_metadata(path).is_ok();
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
            .map_err(other)?;
        // A new file's name is made durable in its directory, so that a
        // power loss cannot take the whole store with it once commits to it
        // have been answered (P20 b). SQLite does this for the write-ahead
        // log it creates, not for the database file.
        if !existed {
            let dir = match path.parent() {
                Some(d) if !d.as_os_str().is_empty() => d,
                _ => Path::new("."),
            };
            fs::File::open(dir)
                .and_then(|d| d.sync_all())
                .map_err(other)?;
        }
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_millis(200))?;
        // Exclusive locking before WAL, so that no shared-memory file is used
        // and no other process can open the file while this one has it.
        conn.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // FULL: a commit is on disk, as far as the storage honours a flush,
        // before `commit` returns (P20 b).
        conn.pragma_update(None, "synchronous", "FULL")?;
        // On macOS a plain `fsync` leaves the write in the drive's cache;
        // only `F_FULLFSYNC` asks the drive to flush it, and SQLite uses it
        // only when this is on (the use log and the ledger get it from std's
        // `sync_data` and `sync_all`). Elsewhere it does nothing (issue 4).
        conn.pragma_update(None, "fullfsync", "ON")?;
        // RFD 0036 BD5: what a withdrawal frees in the database file is
        // overwritten with zeros, not left in free space. It does not reach
        // blocks a file system or a drive keeps elsewhere.
        conn.pragma_update(None, "secure_delete", "ON")?;

        // P20 (f): "Schema changes are numbered, forward-only, and preceded
        // by a snapshot." A store that has a schema and is about to change
        // it is first copied whole, beside itself, before any migration.
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        // A store born marked is a new one: refused, before any copy or
        // migration, if it already has a schema.
        if mark.is_some() && version != 0 {
            return Err(Opening::Other(StoreError(format!(
                "store {}: only a new store is marked as a test instance's, and this one has a schema already",
                path.display()
            ))));
        }
        if let Ok(version) = usize::try_from(version)
            && version > 0
            && version < migrations.len()
        {
            snapshot_before_migrating(&conn, path, version)?;
        }

        let tx = conn.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let version = usize::try_from(version).map_err(|_| {
            Opening::Other(StoreError(format!(
                "store schema version {version} is not valid"
            )))
        })?;
        if version > migrations.len() {
            return Err(Opening::Other(StoreError(format!(
                "store schema version {version} is newer than this server knows ({})",
                migrations.len()
            ))));
        }
        for sql in &migrations[version..] {
            tx.execute_batch(sql)?;
        }
        tx.pragma_update(None, "user_version", migrations.len() as i64)?;
        if let Some(genesis) = mark {
            // Checked again under the transaction's lock.
            if version != 0 {
                return Err(Opening::Other(StoreError(format!(
                    "store {}: only a new store is marked as a test instance's, and this one has a schema already",
                    path.display()
                ))));
            }
            tx.execute(
                "INSERT INTO instance (id, genesis) VALUES (1, ?1)",
                [genesis],
            )?;
        }
        tx.commit()?;
        // RFD 0036 BD5: a withdrawal's commit is followed by a checkpoint
        // that empties the write-ahead log; a kill between the two leaves
        // the withdrawn words in the log's earlier frames, so the log is
        // emptied here too, before anything is served.
        checkpoint(&conn).map_err(Opening::Other)?;
        for suffix in ["", "-wal", "-shm"] {
            let mut p = path.as_os_str().to_owned();
            p.push(suffix);
            let p = Path::new(&p);
            if suffix.is_empty() || p.exists() {
                fs::set_permissions(p, fs::Permissions::from_mode(0o600)).map_err(other)?;
            }
        }
        Ok(SqliteStore { conn })
    }
}

/// SQLite's `integrity_check` on a copy of the store at `path`, made in a
/// new directory of its own under `dir` and removed afterwards, so the
/// store itself is neither opened nor changed (RFD 0040 C2: after an
/// unclean end, a session "runs `integrity_check` on a copy"). The copy
/// takes the store's write-ahead log with it, if there is one, so what is
/// checked is what the server would open. Returns SQLite's rows: `["ok"]`
/// for a store that passes. The caller must hold the store still (no
/// server serving it) while the copy is made.
pub fn integrity_check_copy(path: &Path, dir: &Path) -> Result<Vec<String>, StoreError> {
    use std::os::unix::fs::DirBuilderExt;
    let io = |what: &str, e: std::io::Error| StoreError(format!("store: {what}: {e}"));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = dir.join(format!("integrity-{}-{nanos}", std::process::id()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&tmp)
        .map_err(|e| io(&format!("cannot make {}", tmp.display()), e))?;
    let name = path
        .file_name()
        .ok_or_else(|| StoreError(format!("store: {} names no file", path.display())))?;
    let result = (|| {
        for suffix in ["", "-wal"] {
            let mut from = path.as_os_str().to_owned();
            from.push(suffix);
            let mut to = name.to_owned();
            to.push(suffix);
            let from = Path::new(&from);
            if suffix.is_empty() || from.exists() {
                fs::copy(from, tmp.join(&to))
                    .map_err(|e| io(&format!("cannot copy {}", from.display()), e))?;
            }
        }
        let conn = Connection::open(tmp.join(name))?;
        let mut stmt = conn.prepare("PRAGMA integrity_check")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })();
    let _ = fs::remove_dir_all(&tmp);
    result
}

/// Copies every frame of the write-ahead log into the database file and
/// truncates the log to nothing (RFD 0036 BD5). The store holds its file
/// with exclusive locking and has no other reader, so the checkpoint is
/// never left part done; if SQLite says it was, that is an error.
fn checkpoint(conn: &Connection) -> Result<(), StoreError> {
    let (busy, _, _): (i64, i64, i64) =
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    if busy != 0 {
        return Err(StoreError(
            "store: the write-ahead log could not be checkpointed and emptied".into(),
        ));
    }
    Ok(())
}

/// What a look at a store found, changing nothing in it (RFD 0023 U2;
/// [`SqliteStore::look`]). Its `Debug` holds no identifier.
#[derive(Clone, PartialEq, Eq)]
pub enum StoreLook {
    /// Nothing at the path.
    Absent,
    /// A file with no schema: a store whose first transaction never
    /// committed.
    Empty,
    /// A store with a schema and no instance mark.
    Unmarked,
    /// A scratch test instance's store, marked with this genesis
    /// identifier.
    Marked(String),
}

impl fmt::Debug for StoreLook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            StoreLook::Absent => "Absent",
            StoreLook::Empty => "Empty",
            StoreLook::Unmarked => "Unmarked",
            StoreLook::Marked(_) => "Marked(..)",
        })
    }
}

impl SqliteStore {
    /// Looks at the store at `path` without opening it as [`open`] does:
    /// it creates nothing, migrates nothing, copies nothing and sets no
    /// mode, so that `serve` can decide, before anything in the data
    /// directory changes, whether this store may be served (RFD 0023 U2:
    /// plain `serve` refuses a marked store; `--test-instance` refuses an
    /// unmarked one, or one marked for another ledger).
    ///
    /// The file is opened for reading and writing, with the same exclusive
    /// locking a server takes, so a store held by a running server is
    /// refused here. It must be a regular file, not a link, both before and
    /// after it is read. (SQLite's own refusal of links refuses any link in
    /// the path, macOS's `/var` included, so it is not used.) Nothing is written. One
    /// thing may change on disk, never in content: a write-ahead log left
    /// by a crash is read, and SQLite folds it into the file and removes it
    /// when this closes, as any open would.
    ///
    /// Refused: a link or anything but a regular file, a file that is not a
    /// SQLite database, and a schema newer than this server knows.
    ///
    /// [`open`]: SqliteStore::open
    pub fn look(path: &Path) -> Result<StoreLook, StoreError> {
        let shown = path.display();
        let looked = || match fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StoreError(format!("store {shown}: {e}"))),
            Ok(m) if !m.file_type().is_file() => {
                Err(StoreError(format!("store {shown} is not a regular file")))
            }
            Ok(m) => Ok(Some((m.dev(), m.ino()))),
        };
        let Some(before) = looked()? else {
            return Ok(StoreLook::Absent);
        };
        let found = Self::look_inner(path)?;
        // What was read must be what was looked at: a link or another file
        // put in its place meanwhile is refused.
        if looked()? != Some(before) {
            return Err(StoreError(format!(
                "store {shown} changed while it was being looked at"
            )));
        }
        Ok(found)
    }

    fn look_inner(path: &Path) -> Result<StoreLook, StoreError> {
        let shown = path.display();
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let fail = |e: rusqlite::Error| match e {
            rusqlite::Error::SqliteFailure(f, _)
                if matches!(
                    f.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                ) =>
            {
                StoreError(format!(
                    "store {shown} is in use by another process (is a server already running on this data directory?)"
                ))
            }
            e => StoreError(format!("store {shown} cannot be read: {e}")),
        };
        let conn = Connection::open_with_flags(path, flags).map_err(fail)?;
        conn.busy_timeout(Duration::from_millis(200))
            .map_err(fail)?;
        conn.pragma_update(None, "locking_mode", "EXCLUSIVE")
            .map_err(fail)?;
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(fail)?;
        if usize::try_from(version).map_or(true, |v| v > MIGRATIONS.len()) {
            return Err(StoreError(format!(
                "store {shown} has schema version {version}, newer than this server knows ({})",
                MIGRATIONS.len()
            )));
        }
        let tables: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
            .map_err(fail)?;
        if version == 0 && tables == 0 {
            return Ok(StoreLook::Empty);
        }
        let has_instance: bool = conn
            .query_row(
                "SELECT count(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'instance'",
                [],
                |r| r.get(0),
            )
            .map_err(fail)?;
        if !has_instance {
            return Ok(StoreLook::Unmarked);
        }
        let mark: Option<String> = conn
            .query_row("SELECT genesis FROM instance WHERE id = 1", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(fail)?;
        Ok(mark.map_or(StoreLook::Unmarked, StoreLook::Marked))
    }

    /// The instance mark: the genesis identifier of the test instance whose
    /// store this is, or `None` for a store not marked (RFD 0023 U2).
    pub fn instance(&self) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT genesis FROM instance WHERE id = 1", [], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Marks the store as the test instance's whose genesis identifier is
    /// `genesis`, durably, at the instance's first start. Refused on a store
    /// already marked, whatever the mark, and for an identifier not in its
    /// form. Errors hold no identifier.
    pub fn mark_instance(&mut self, genesis: &str) -> Result<(), StoreError> {
        if !enrolment::is_instance_id(genesis) {
            return Err(StoreError(
                "store: an instance mark not in its form is refused".into(),
            ));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Exclusive)?;
        let marked: bool = tx.query_row("SELECT count(*) > 0 FROM instance", [], |r| r.get(0))?;
        if marked {
            return Err(StoreError(
                "store: the store is already marked as a test instance's; a mark is set once"
                    .into(),
            ));
        }
        tx.execute(
            "INSERT INTO instance (id, genesis) VALUES (1, ?1)",
            [genesis],
        )?;
        tx.commit()?;
        Ok(())
    }
}

/// Where the copy of a store at schema `version` is kept before it is
/// migrated: `<path>.v<version>`.
pub fn snapshot_path(path: &Path, version: usize) -> std::path::PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(format!(".v{version}"));
    p.into()
}

/// Copies the store whole to [`snapshot_path`], mode 0600, before a
/// migration (P20 f). Fails closed: if the copy cannot be made, or one is
/// already there, the store is not migrated and does not open. An operator
/// who finds a copy left by a migration that failed moves it aside first.
fn snapshot_before_migrating(
    conn: &Connection,
    path: &Path,
    version: usize,
) -> Result<(), Opening> {
    let copy = snapshot_path(path, version);
    let fail = |what: String| {
        Opening::Other(StoreError(format!(
            "store {} was not migrated from schema version {version}: {what}",
            path.display()
        )))
    };
    // Made empty and owner-only first, so the copy is never readable by
    // others; VACUUM INTO writes into an empty file.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&copy)
        .map_err(|e| {
            fail(format!(
                "its copy {} could not be made: {e}",
                copy.display()
            ))
        })?;
    let target = copy
        .to_str()
        .ok_or_else(|| fail(format!("its copy's path {} is not UTF-8", copy.display())))?;
    conn.execute("VACUUM INTO ?1", [target]).map_err(|e| {
        fail(format!(
            "its copy {} could not be written: {e}",
            copy.display()
        ))
    })?;
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o600)).map_err(|e| {
        fail(format!(
            "its copy {} could not be made owner-only: {e}",
            copy.display()
        ))
    })?;
    // The copy, and its name in the directory, are made durable before the
    // migration changes the store (P20 b, f; issue 4).
    let dir = match copy.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    fs::File::open(&copy)
        .and_then(|f| f.sync_all())
        .and_then(|()| fs::File::open(dir))
        .and_then(|d| d.sync_all())
        .map_err(|e| {
            fail(format!(
                "its copy {} could not be synced: {e}",
                copy.display()
            ))
        })?;
    Ok(())
}

/// Why opening failed, before it is turned into a [`StoreError`].
enum Opening {
    Sqlite(rusqlite::Error),
    Other(StoreError),
}

impl From<rusqlite::Error> for Opening {
    fn from(e: rusqlite::Error) -> Self {
        Opening::Sqlite(e)
    }
}

impl Store for SqliteStore {
    fn load(&mut self) -> Result<LiveState, StoreError> {
        let clock: i64 = self
            .conn
            .query_row("SELECT seconds FROM clock WHERE id = 1", [], |r| r.get(0))
            .optional()?
            .unwrap_or(0);
        let clock = u64::try_from(clock).map_err(|_| {
            StoreError(format!(
                "store is corrupt: the stored world clock is negative ({clock})"
            ))
        })?;
        let mut stmt = self
            .conn
            .prepare("SELECT character, place FROM positions ORDER BY character")?;
        let positions = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<BTreeMap<String, String>, _>>()?;
        let mut stmt = self
            .conn
            .prepare("SELECT character, account, away_since FROM holds ORDER BY character")?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut holds = BTreeMap::new();
        for (character, account, away_since) in rows {
            let away_since = away_since.map(u64::try_from).transpose().map_err(|_| {
                StoreError(format!(
                    "store is corrupt: a hold's time away is negative ({character})"
                ))
            })?;
            holds.insert(
                character,
                Hold {
                    account,
                    away_since,
                },
            );
        }
        let mut stmt = self
            .conn
            .prepare("SELECT account, generation FROM found ORDER BY account")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        let mut found = BTreeMap::new();
        for (account, generation) in rows {
            let generation = u64::try_from(generation).map_err(|_| {
                StoreError("store is corrupt: a found-pass notice's generation is negative".into())
            })?;
            found.insert(account, generation);
        }
        let boards = boards::load(&self.conn)?;
        let marks = marks::load(&self.conn)?;
        Ok(LiveState {
            clock,
            positions,
            holds,
            found,
            boards,
            marks,
        })
    }

    fn commit(&mut self, change: &Change) -> Result<(), StoreError> {
        let clock = i64::try_from(change.clock)
            .map_err(|_| StoreError("world clock out of range".to_string()))?;
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE clock SET seconds = ?1 WHERE id = 1", [clock])?;
        for (character, place) in &change.positions {
            tx.execute(
                "INSERT INTO positions (character, place) VALUES (?1, ?2)
                 ON CONFLICT (character) DO UPDATE SET place = excluded.place",
                [character, place],
            )?;
        }
        for (character, hold) in &change.holds {
            match hold {
                Some(hold) => {
                    let away_since = hold
                        .away_since
                        .map(i64::try_from)
                        .transpose()
                        .map_err(|_| StoreError("time away out of range".to_string()))?;
                    tx.execute(
                        "INSERT INTO holds (character, account, away_since) VALUES (?1, ?2, ?3)
                         ON CONFLICT (character) DO UPDATE
                         SET account = excluded.account, away_since = excluded.away_since",
                        rusqlite::params![character, hold.account, away_since],
                    )?;
                }
                None => {
                    tx.execute("DELETE FROM holds WHERE character = ?1", [character])?;
                }
            }
        }
        for (account, generation) in &change.found {
            match generation {
                Some(g) => {
                    let g = i64::try_from(*g)
                        .map_err(|_| StoreError("generation out of range".to_string()))?;
                    tx.execute(
                        "INSERT INTO found (account, generation) VALUES (?1, ?2)
                         ON CONFLICT (account) DO UPDATE SET generation = excluded.generation",
                        rusqlite::params![account, g],
                    )?;
                }
                None => {
                    tx.execute("DELETE FROM found WHERE account = ?1", [account])?;
                }
            }
        }
        boards::commit(&tx, &change.boards)?;
        marks::commit(&tx, &change.marks)?;
        tx.commit()?;
        // RFD 0036 BD5: once a withdrawal is committed, the log's frames
        // that held the words are copied over and the log emptied. The
        // withdrawal stands whether or not this succeeds; if it does not,
        // the next opening empties the log.
        if !change.boards.withdrawals.is_empty()
            && let Err(e) = checkpoint(&self.conn)
        {
            eprintln!("downdelving: after a withdrawal, {e}; it is emptied at the next start");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let dir = std::env::temp_dir().join(format!(
                "dd-store-{tag}-{}",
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

    #[test]
    fn new_store_is_empty() {
        let dir = TempDir::new("empty");
        let mut store = SqliteStore::open(&dir.0.join("live.sqlite")).unwrap();
        assert_eq!(store.load().unwrap(), LiveState::default());
    }

    /// What "durably" rests on for the store (P20 b; issue 4): a commit is
    /// in the write-ahead log and synced before it returns (`synchronous`
    /// FULL, 2), and on macOS synced with `F_FULLFSYNC` (`fullfsync` on).
    #[test]
    fn the_store_syncs_every_commit_fully() {
        let dir = TempDir::new("durable");
        let store = SqliteStore::open(&dir.0.join("live.sqlite")).unwrap();
        let pragma = |name: &str| -> String {
            store
                .conn
                .query_row(&format!("PRAGMA {name}"), [], |r| {
                    r.get::<_, rusqlite::types::Value>(0)
                })
                .map(|v| format!("{v:?}"))
                .unwrap()
        };
        assert_eq!(pragma("journal_mode"), "Text(\"wal\")");
        assert_eq!(pragma("synchronous"), "Integer(2)");
        assert_eq!(pragma("fullfsync"), "Integer(1)");
        assert_eq!(pragma("locking_mode"), "Text(\"exclusive\")");
    }

    /// A commit SQLite cannot find room for fails with SQLITE_FULL, as on a
    /// full disk, and leaves nothing of itself, in memory or on disk; the
    /// next commit that fits goes through (issue 4). The room is cut with
    /// `max_page_count`, which fails the commit by SQLite's own path for a
    /// full database; a full disk was filled by hand.
    #[test]
    fn a_full_database_commits_nothing() {
        let dir = TempDir::new("fulldb");
        let path = dir.0.join("live.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        let one = |clock, place: &str| Change {
            clock,
            positions: vec![("characters/w".into(), place.into())],
            ..Change::default()
        };
        store.commit(&one(1, "areas/a/places/one")).unwrap();
        let pages: i64 = store
            .conn
            .query_row("PRAGMA page_count", [], |r| r.get(0))
            .unwrap();
        store
            .conn
            .query_row(&format!("PRAGMA max_page_count = {pages}"), [], |_| Ok(()))
            .unwrap();
        let mut big = one(2, "areas/a/places/two");
        for n in 0..2000 {
            big.positions
                .push((format!("characters/c{n:04}"), "x".repeat(64)));
        }
        let err = store.commit(&big).unwrap_err();
        assert!(err.0.contains("full"), "{err}");
        let state = store.load().unwrap();
        assert_eq!((state.clock, state.positions.len()), (1, 1));
        assert_eq!(state.positions["characters/w"], "areas/a/places/one");
        store.commit(&one(3, "areas/a/places/three")).unwrap();
        drop(store);
        let state = SqliteStore::open(&path).unwrap().load().unwrap();
        assert_eq!((state.clock, state.positions.len()), (3, 1));
        assert_eq!(state.positions["characters/w"], "areas/a/places/three");
    }

    #[test]
    fn commits_survive_reopening() {
        let dir = TempDir::new("reopen");
        let path = dir.0.join("live.sqlite");
        {
            let mut store = SqliteStore::open(&path).unwrap();
            store
                .commit(&Change {
                    clock: 5,
                    positions: vec![("characters/w".into(), "areas/a/places/one".into())],
                    ..Change::default()
                })
                .unwrap();
            store
                .commit(&Change {
                    clock: 9,
                    positions: vec![("characters/w".into(), "areas/a/places/two".into())],
                    ..Change::default()
                })
                .unwrap();
        }
        let mut store = SqliteStore::open(&path).unwrap();
        let state = store.load().unwrap();
        assert_eq!(state.clock, 9);
        assert_eq!(state.positions["characters/w"], "areas/a/places/two");
    }

    #[test]
    fn files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("modes");
        let path = dir.0.join("live.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        store.commit(&Change::default()).unwrap();
        for name in ["live.sqlite", "live.sqlite-wal", "live.sqlite-shm"] {
            let p = dir.0.join(name);
            if p.exists() {
                let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{name}");
            }
        }
    }

    #[test]
    fn a_negative_clock_is_corruption() {
        let dir = TempDir::new("negative");
        let path = dir.0.join("live.sqlite");
        drop(SqliteStore::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE clock SET seconds = -5 WHERE id = 1", [])
            .unwrap();
        drop(conn);
        let err = SqliteStore::open(&path).unwrap().load().unwrap_err();
        assert!(err.0.contains("negative"), "{err}");
    }

    #[test]
    fn holds_are_set_ended_and_survive_reopening() {
        let dir = TempDir::new("holds");
        let path = dir.0.join("live.sqlite");
        let held = |account: &str, away_since| {
            Some(Hold {
                account: account.to_string(),
                away_since,
            })
        };
        {
            let mut store = SqliteStore::open(&path).unwrap();
            store
                .commit(&Change {
                    clock: 3,
                    holds: vec![
                        ("characters/w".into(), held("acct-a", None)),
                        ("characters/r".into(), held("acct-b", Some(2))),
                        ("characters/x".into(), held("acct-c", None)),
                    ],
                    ..Change::default()
                })
                .unwrap();
            store
                .commit(&Change {
                    clock: 4,
                    holds: vec![
                        ("characters/w".into(), held("acct-a", Some(4))),
                        ("characters/x".into(), None),
                    ],
                    ..Change::default()
                })
                .unwrap();
        }
        let state = SqliteStore::open(&path).unwrap().load().unwrap();
        assert_eq!(state.holds.len(), 2);
        assert_eq!(
            state.holds["characters/w"],
            held("acct-a", Some(4)).unwrap()
        );
        assert_eq!(
            state.holds["characters/r"],
            held("acct-b", Some(2)).unwrap()
        );
    }

    #[test]
    fn a_store_of_version_1_gains_holds() {
        let dir = TempDir::new("migrate");
        let path = dir.0.join("live.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.execute(
                "INSERT INTO positions (character, place) VALUES ('characters/w', 'areas/a/places/one')",
                [],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
        }
        let mut store = SqliteStore::open(&path).unwrap();
        let state = store.load().unwrap();
        assert_eq!(state.positions["characters/w"], "areas/a/places/one");
        assert!(state.holds.is_empty());
        drop(store);

        // P20 (f): the version-1 store was copied first, owner-only.
        let copy = snapshot_path(&path, 1);
        assert_eq!(copy, dir.0.join("live.sqlite.v1"));
        let mode = std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let old = Connection::open(&copy).unwrap();
        let version: i64 = old
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 1);
        let place: String = old
            .query_row("SELECT place FROM positions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(place, "areas/a/places/one");
        let holds: i64 = old
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'holds'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(holds, 0);

        // Opening again migrates nothing and copies nothing more.
        drop(old);
        std::fs::remove_file(&copy).unwrap();
        drop(SqliteStore::open(&path).unwrap());
        assert!(!copy.exists());
    }

    /// A store whose schema is newer than this server knows is refused and
    /// left as it was: no migration, no copy, no version written back. A
    /// build that has a later migration, such as one that marks a scratch
    /// test instance's store (RFD 0023 U2), can therefore never have its
    /// store served by an older build.
    #[test]
    fn a_newer_store_is_refused_and_left_alone() {
        let dir = TempDir::new("newer");
        let path = dir.0.join("live.sqlite");
        drop(SqliteStore::open(&path).unwrap());
        let newer = MIGRATIONS.len() as i64 + 2;
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", newer).unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let err = SqliteStore::open(&path).err().expect("must refuse");
        assert!(err.0.contains("newer than this server knows"), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        for version in 0..=MIGRATIONS.len() + 2 {
            assert!(!snapshot_path(&path, version).exists());
        }
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, newer);
    }

    #[test]
    fn a_new_store_is_not_copied() {
        let dir = TempDir::new("fresh");
        let path = dir.0.join("live.sqlite");
        drop(SqliteStore::open(&path).unwrap());
        assert!(!snapshot_path(&path, 0).exists());
    }

    #[test]
    fn no_migration_without_its_copy() {
        let dir = TempDir::new("nocopy");
        let path = dir.0.join("live.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
        }
        // A copy already there is never overwritten: the store refuses.
        std::fs::write(snapshot_path(&path, 1), b"left from before").unwrap();
        let err = SqliteStore::open(&path).err().expect("must refuse");
        assert!(err.0.contains("was not migrated"), "{err}");
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 1);
        assert_eq!(
            std::fs::read(snapshot_path(&path, 1)).unwrap(),
            b"left from before"
        );
    }

    /// RFD 0012 W12, W7 step 4: a found-pass notice is kept by account
    /// identifier and generation alone, survives reopening, and is cleared.
    #[test]
    fn found_notices_are_set_cleared_and_survive_reopening() {
        let dir = TempDir::new("found");
        let path = dir.0.join("live.sqlite");
        {
            let mut store = SqliteStore::open(&path).unwrap();
            store
                .commit(&Change {
                    clock: 1,
                    found: vec![("acct-a".into(), Some(1)), ("acct-b".into(), Some(1))],
                    ..Change::default()
                })
                .unwrap();
            store
                .commit(&Change {
                    clock: 2,
                    found: vec![("acct-a".into(), Some(2)), ("acct-b".into(), None)],
                    ..Change::default()
                })
                .unwrap();
        }
        let state = SqliteStore::open(&path).unwrap().load().unwrap();
        assert_eq!(state.found.len(), 1);
        assert_eq!(state.found["acct-a"], 2);
        // The table has the account and the generation, and nothing else.
        let conn = Connection::open(&path).unwrap();
        let columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('found') ORDER BY cid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(columns, ["account", "generation"]);
    }

    #[test]
    fn a_negative_time_away_is_corruption() {
        let dir = TempDir::new("negative-hold");
        let path = dir.0.join("live.sqlite");
        drop(SqliteStore::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO holds (character, account, away_since) VALUES ('characters/w', 'acct-a', -1)",
            [],
        )
        .unwrap();
        drop(conn);
        let err = SqliteStore::open(&path).unwrap().load().unwrap_err();
        assert!(err.0.contains("negative"), "{err}");
    }

    // --- RFD 0023: the store's instance mark --------------------------------

    const INSTANCE: &str = "inst-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER: &str = "inst-zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";

    #[test]
    fn a_new_store_has_no_instance_mark() {
        let dir = TempDir::new("no-mark");
        let store = SqliteStore::open(&dir.0.join("live.sqlite")).unwrap();
        assert_eq!(store.instance().unwrap(), None);
    }

    #[test]
    fn an_instance_mark_survives_reopening() {
        let dir = TempDir::new("mark");
        let path = dir.0.join("live.sqlite");
        {
            let mut store = SqliteStore::open(&path).unwrap();
            store.mark_instance(INSTANCE).unwrap();
            assert_eq!(store.instance().unwrap().as_deref(), Some(INSTANCE));
        }
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.instance().unwrap().as_deref(), Some(INSTANCE));
    }

    #[test]
    fn a_second_instance_mark_is_refused() {
        let dir = TempDir::new("mark-twice");
        let path = dir.0.join("live.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        store.mark_instance(INSTANCE).unwrap();
        for genesis in [INSTANCE, OTHER] {
            let err = store.mark_instance(genesis).unwrap_err();
            assert!(err.0.contains("already marked"), "{err}");
            assert!(!err.0.contains(INSTANCE) && !err.0.contains(OTHER), "{err}");
        }
        drop(store);
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.instance().unwrap().as_deref(), Some(INSTANCE));
    }

    #[test]
    fn an_instance_mark_not_in_its_form_is_refused() {
        let dir = TempDir::new("mark-form");
        let mut store = SqliteStore::open(&dir.0.join("live.sqlite")).unwrap();
        for bad in ["", "inst-1", "acct-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"] {
            let err = store.mark_instance(bad).unwrap_err();
            assert!(err.0.contains("not in its form"), "{err}");
        }
        assert_eq!(store.instance().unwrap(), None);
    }

    #[test]
    fn a_version_3_store_migrates_with_no_mark() {
        let dir = TempDir::new("migrate-3");
        let path = dir.0.join("live.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            for sql in &MIGRATIONS[..3] {
                conn.execute_batch(sql).unwrap();
            }
            conn.execute(
                "INSERT INTO found (account, generation) VALUES ('acct-a', 1)",
                [],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 3).unwrap();
        }
        let mut store = SqliteStore::open(&path).unwrap();
        // 4, RFD 0036's boards after it, then the marks.
        assert_eq!(MIGRATIONS.len(), 6);
        assert_eq!(store.instance().unwrap(), None);
        assert_eq!(store.load().unwrap().found["acct-a"], 1);
        // Its copy, kept before the migration, is version 3 and has no
        // instance table: copied back, it opens unmarked, which `serve`
        // refuses beside a marked ledger as a store from another ledger.
        let old = Connection::open(snapshot_path(&path, 3)).unwrap();
        let tables: i64 = old
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'instance'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0);
        // A mark can then be set, once.
        store.mark_instance(INSTANCE).unwrap();
        assert_eq!(store.instance().unwrap().as_deref(), Some(INSTANCE));
    }

    #[test]
    fn the_instance_table_holds_one_row_of_the_genesis_identifier() {
        let dir = TempDir::new("mark-table");
        let path = dir.0.join("live.sqlite");
        let mut store = SqliteStore::open(&path).unwrap();
        store.mark_instance(INSTANCE).unwrap();
        drop(store);
        let conn = Connection::open(&path).unwrap();
        let columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('instance') ORDER BY cid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(columns, ["id", "genesis"]);
        // The schema itself refuses a second row.
        assert!(
            conn.execute("INSERT INTO instance (id, genesis) VALUES (2, ?1)", [OTHER])
                .is_err()
        );
    }

    #[test]
    fn a_second_opener_is_refused() {
        let dir = TempDir::new("lock");
        let path = dir.0.join("live.sqlite");
        let _first = SqliteStore::open(&path).unwrap();
        let err = SqliteStore::open(&path)
            .err()
            .expect("second open must fail");
        assert!(err.0.contains("in use by another process"), "{err}");
    }

    // --- RFD 0023 B2: looking before opening, and a store born marked -------

    #[test]
    fn a_look_at_a_store_changes_nothing() {
        let dir = TempDir::new("look");
        let path = dir.0.join("live.sqlite");
        // Nothing there: nothing is created.
        assert_eq!(SqliteStore::look(&path).unwrap(), StoreLook::Absent);
        assert!(!path.exists());
        // An empty file, as a crash before the first transaction leaves.
        std::fs::write(&path, b"").unwrap();
        assert_eq!(SqliteStore::look(&path).unwrap(), StoreLook::Empty);
        std::fs::remove_file(&path).unwrap();
        // Unmarked, then marked; each left byte for byte.
        drop(SqliteStore::open(&path).unwrap());
        let before = std::fs::read(&path).unwrap();
        assert_eq!(SqliteStore::look(&path).unwrap(), StoreLook::Unmarked);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let mut store = SqliteStore::open(&path).unwrap();
        store.mark_instance(INSTANCE).unwrap();
        drop(store);
        let before = std::fs::read(&path).unwrap();
        assert_eq!(
            SqliteStore::look(&path).unwrap(),
            StoreLook::Marked(INSTANCE.into())
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // Its `Debug` holds no identifier.
        let shown = format!("{:?}", StoreLook::Marked(INSTANCE.into()));
        assert!(!shown.contains(INSTANCE), "{shown}");
    }

    #[test]
    fn a_look_at_an_older_store_migrates_nothing() {
        // The old version 2, and version 3 (the front door's snapshot):
        // unmarked, and neither migrated nor copied by the look.
        for version in [1usize, 2, 3] {
            let dir = TempDir::new("look-old");
            let path = dir.0.join("live.sqlite");
            {
                let conn = Connection::open(&path).unwrap();
                for sql in &MIGRATIONS[..version] {
                    conn.execute_batch(sql).unwrap();
                }
                conn.pragma_update(None, "user_version", version as i64)
                    .unwrap();
            }
            let before = std::fs::read(&path).unwrap();
            assert_eq!(SqliteStore::look(&path).unwrap(), StoreLook::Unmarked);
            assert_eq!(std::fs::read(&path).unwrap(), before);
            assert!(!snapshot_path(&path, version).exists());
        }
    }

    #[test]
    fn a_look_refuses_what_is_not_a_store_it_knows() {
        let dir = TempDir::new("look-bad");
        let path = dir.0.join("live.sqlite");
        std::fs::write(&path, b"not a database, and long enough to say so").unwrap();
        assert!(SqliteStore::look(&path).is_err());
        std::fs::remove_file(&path).unwrap();
        // A link, even to a real store.
        let real = dir.0.join("real.sqlite");
        drop(SqliteStore::open(&real).unwrap());
        std::os::unix::fs::symlink(&real, &path).unwrap();
        assert!(SqliteStore::look(&path).is_err());
        std::fs::remove_file(&path).unwrap();
        // Newer than this server knows.
        drop(SqliteStore::open(&path).unwrap());
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", MIGRATIONS.len() as i64 + 1)
                .unwrap();
        }
        let err = SqliteStore::look(&path).unwrap_err();
        assert!(err.0.contains("newer"), "{err}");
        // Held by a running server.
        std::fs::remove_file(&path).unwrap();
        let _held = SqliteStore::open(&path).unwrap();
        let err = SqliteStore::look(&path).unwrap_err();
        assert!(err.0.contains("in use by another process"), "{err}");
    }

    #[test]
    fn a_store_born_marked_has_its_mark_from_its_first_transaction() {
        let dir = TempDir::new("born");
        let path = dir.0.join("live.sqlite");
        let store = SqliteStore::create_marked(&path, INSTANCE).unwrap();
        assert_eq!(store.instance().unwrap().as_deref(), Some(INSTANCE));
        drop(store);
        assert_eq!(
            SqliteStore::look(&path).unwrap(),
            StoreLook::Marked(INSTANCE.into())
        );
        // Over an empty file, as a crash before that transaction leaves.
        let path = dir.0.join("empty.sqlite");
        std::fs::write(&path, b"").unwrap();
        drop(SqliteStore::create_marked(&path, INSTANCE).unwrap());
        assert_eq!(
            SqliteStore::look(&path).unwrap(),
            StoreLook::Marked(INSTANCE.into())
        );
    }

    #[test]
    fn a_store_with_a_schema_is_never_born_marked() {
        // Unmarked or marked, a store that has a schema is not new: it is
        // refused and left alone, with no migration copy made.
        let dir = TempDir::new("born-old");
        let path = dir.0.join("live.sqlite");
        drop(SqliteStore::open(&path).unwrap());
        let before = std::fs::read(&path).unwrap();
        for genesis in [INSTANCE, OTHER] {
            let err = SqliteStore::create_marked(&path, genesis)
                .err()
                .expect("must refuse");
            assert!(err.0.contains("only a new store"), "{err}");
            assert!(!err.0.contains(genesis), "{err}");
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(SqliteStore::look(&path).unwrap(), StoreLook::Unmarked);
        // A mark not in its form is refused before anything is made.
        let path = dir.0.join("new.sqlite");
        assert!(SqliteStore::create_marked(&path, "inst-1").is_err());
        assert!(!path.exists());
    }

    #[test]
    fn a_version_2_store_migrates_through_3_and_4_with_no_mark() {
        // A store at version 2, from before the front door, opened by this
        // build: migrations 3 and 4 in one open, one copy kept, no mark; and
        // the boards' migration after them (RFD 0036 BD5), then the marks'.
        let dir = TempDir::new("migrate-2");
        let path = dir.0.join("live.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            for sql in &MIGRATIONS[..2] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 2).unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.instance().unwrap(), None);
        drop(store);
        assert!(snapshot_path(&path, 2).exists());
        assert!(!snapshot_path(&path, 3).exists());
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 6);
    }
}
