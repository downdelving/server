//! What `serve` decides at start about scratch test instances (RFD 0023 U1
//! to U4; J1, J5), before anything in the data directory, either ledger
//! copy or the store is created or changed; and, once it has decided, how
//! it makes or reopens one.
//!
//! [`decide`] only looks. It reads the instance's own file
//! (`crate::config`'s [`TEST_INSTANCE_FILE`]), looks at both ledger copies
//! with [`ledger::look`], which holds them locked and changes nothing, and
//! looks at the store with [`SqliteStore::look`], which creates, migrates
//! and copies nothing. Every refusal below is made there, with the cause
//! named and no pass, hash or DID in it. Only then does `serve` create the
//! data directory, mend and open the ledger, and open the store.
//!
//! *Plain `serve`* refuses, by name:
//!
//! - project accounts declared, that is, an instance's own file in the data
//!   directory (U2: "Plain `serve` refuses to start … with any project
//!   account declared");
//! - a marked ledger, whether `[ledger]` names its second copy or not, a
//!   torn genesis line included (U2; controller's ruling 7);
//! - a marked store, with or without `[ledger]` (U2; ruling 7).
//!
//! *`serve --test-instance` on a path that does not exist* (ruling 6)
//! makes a new instance. It refuses first, creating nothing: without
//! `[ledger]`, with the porter's interface on (J5), when the second copy
//! holds anything or is not a regular file (J1: never another ledger's), or
//! when the second copy's directory is on the data directory's device (P32).
//! Then [`begin`] writes the genesis, durably in both copies and their
//! directories, before any other instance data (the M1 review's J1
//! reasoning rests on this order), and then the store, born marked with
//! the genesis identifier in its first transaction. A new instance has no
//! project accounts: its own file cannot exist yet, since it lives in the
//! data directory, so the pass script names the genesis only after this
//! first start (ruling 4).
//!
//! *`serve --test-instance` on an existing path* reopens an instance. It
//! refuses, changing nothing:
//!
//! - without `[ledger]`, or with the porter's interface on (J5);
//! - an `allowlist` in the data directory, in any form, a link included
//!   (J5);
//! - an instance's own file that cannot be read or is malformed;
//! - a ledger with no mark: an unmarked directory never becomes an
//!   instance (U2, J1), and if accounts are declared the refusal says so;
//! - a torn genesis: a first start that stopped while writing its mark, so
//!   the directory never became an instance, and is deleted, not reopened;
//! - a store whose mark is not this ledger's genesis, or that has none: a
//!   store from another ledger, or a copy from before the mark, such as a
//!   migration's `live.sqlite.v3` copied back (U2; ruling 8; B1 review);
//! - no store, or one with no schema, beside a ledger holding more than its
//!   genesis (a first start stopped between the genesis and the store
//!   reopens, ruling 6, and nothing else does);
//! - a terms version other than the one its accounts were created with,
//!   or none when accounts are declared (ruling 12; I9's reading).
//!
//! Then [`reopen`] mends and replays the ledger (replay refuses a DID
//! binding, an acceptance and any record this code does not write, J5),
//! opens the store, creates any declared account still missing, and
//! settles the declared passes by the server's clock (U3 step 2, U4). It
//! does the last two at every start, with an empty list when nothing is
//! declared, so that a changed terms version is refused even with no new
//! account (ruling 12) and a removed declaration revokes (ruling 10).
//!
//! A start that stops part way leaves what was written: the genesis, then
//! the store, then each account entry and pass entry, each durable before
//! the next. The next `--test-instance` start picks up from there, as the
//! list above says, and repeats nothing.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use downdelving_store::enrolment::{Enrolment, Settled};
use downdelving_store::ledger::{self, Looked, Record};
use downdelving_store::{SqliteStore, StoreLook};

use crate::config::{Config, TEST_INSTANCE_FILE, TestInstance, read_test_instance};
use crate::serve::{LEDGER_FILE, STORE_FILE};
use crate::uselog::sync_dir;

/// Why plain `serve` refuses a scratch test instance's ledger (RFD 0023
/// J1, U2). Names no instance or account.
pub const MARKED_PLAIN: &str = "the data directory is a scratch test instance's (RFD 0023 U2): its ledger is marked, and plain `serve` never serves a test instance (J1); start it with `--test-instance`, or use another data directory. The server stays shut";

/// Why plain `serve` refuses a scratch test instance's store.
const MARKED_STORE_PLAIN: &str = "the data directory is a scratch test instance's (RFD 0023 U2): its store is marked, and plain `serve` never serves a test instance (J1); start it with `--test-instance`, or use another data directory. The server stays shut";

/// The allowlist's directory in the data directory (RFD 0019 M12).
const ALLOWLIST: &str = "allowlist";

/// What [`decide`] found, for `serve` to act on.
pub enum Start {
    /// Plain `serve`. The ledger, if `[ledger]` names its second copy and
    /// the data directory exists, looked at and held, not yet opened.
    Plain { looked: Option<Box<Looked>> },
    /// A new test instance at a path that does not exist.
    New { second: PathBuf },
    /// An existing test instance.
    Reopen(Box<Reopen>),
}

/// An existing test instance, checked and not yet changed.
pub struct Reopen {
    looked: Looked,
    instance: String,
    /// Whether its store is still to be made: a first start stopped between
    /// the genesis and the store.
    store_missing: bool,
    declared: Option<TestInstance>,
    terms: Option<String>,
}

fn path_exists(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot inspect {}: {e}", path.display())),
    }
}

/// Decides how `serve` starts, changing nothing (see the module's
/// documentation).
pub fn decide(data: &Path, config: &Config, test_instance: bool) -> Result<Start, String> {
    if test_instance {
        decide_test_instance(data, config)
    } else {
        decide_plain(data, config)
    }
}

fn decide_plain(data: &Path, config: &Config) -> Result<Start, String> {
    let own = data.join(TEST_INSTANCE_FILE);
    if path_exists(&own)? {
        return Err(format!(
            "project accounts are declared, in {} (RFD 0023 U1): they are a scratch test instance's, and plain `serve` never starts with one declared (U2); they need `serve --test-instance`. The server stays shut",
            own.display()
        ));
    }
    let data_exists = fs::metadata(data).is_ok_and(|m| m.is_dir());
    let looked = match &config.ledger_second {
        None => {
            let look = ledger::check_unopened(&data.join(LEDGER_FILE))
                .map_err(|e| format!("the ledger cannot be checked: {e}"))?;
            if look.is_marked() {
                return Err(MARKED_PLAIN.into());
            }
            None
        }
        Some(second) if data_exists => {
            let looked = ledger::look(&data.join(LEDGER_FILE), second).map_err(|e| {
                format!("the ledger cannot be opened, so the server stays shut: {e}")
            })?;
            if looked.look.is_marked() {
                return Err(MARKED_PLAIN.into());
            }
            Some(Box::new(looked))
        }
        Some(second) => {
            // No data directory yet, so no first copy: only the second can
            // hold a mark, and with entries in it `open` would refuse the
            // ledger anyway.
            let look = ledger::check_unopened(second).map_err(|e| {
                format!("the ledger's second copy cannot be checked, so the server stays shut: {e}")
            })?;
            if look.is_marked() {
                return Err(MARKED_PLAIN.into());
            }
            None
        }
    };
    if data_exists
        && let StoreLook::Marked(_) = SqliteStore::look(&data.join(STORE_FILE))
            .map_err(|e| format!("{e}; the server stays shut"))?
    {
        return Err(MARKED_STORE_PLAIN.into());
    }
    Ok(Start::Plain { looked })
}

/// The device of `path`, or of its nearest ancestor that exists.
fn device_of_nearest(path: &Path) -> Option<u64> {
    path.ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .find_map(|p| fs::metadata(p).ok())
        .or_else(|| fs::metadata(".").ok())
        .map(|m| m.dev())
}

fn decide_test_instance(data: &Path, config: &Config) -> Result<Start, String> {
    let own = data.join(TEST_INSTANCE_FILE);
    if config.porter.is_some() {
        return Err(
            "the porter's interface is on (`[porter] interface = true`), and a scratch test instance never has it (RFD 0023 J5, U2). The server stays shut"
                .into(),
        );
    }
    let Some(second) = config.ledger_second.clone() else {
        return Err(if path_exists(&own)? {
            format!(
                "project accounts are declared, in {}, but no ledger is configured (`[ledger] second`), so there is no test instance's mark for them to stand on (RFD 0023 U2). The server stays shut",
                own.display()
            )
        } else {
            "`--test-instance` needs the ledger (`[ledger] second`): a test instance is marked by its ledger's genesis record (RFD 0023 U2). The server stays shut".into()
        });
    };

    // A path that does not exist is a new instance (ruling 6). A link to
    // nothing exists, and is refused below as not a directory.
    if !path_exists(data)? {
        match fs::symlink_metadata(&second) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(m) if m.file_type().is_file() && m.len() == 0 => {}
            Ok(_) => {
                return Err(format!(
                    "the ledger's second copy, {}, already holds something, or is not a regular file; a new test instance starts only on an empty ledger, so it never takes in another ledger (RFD 0023 J1). The server stays shut, and nothing was created",
                    second.display()
                ));
            }
            Err(e) => return Err(format!("cannot inspect {}: {e}", second.display())),
        }
        let second_dir = second.parent().filter(|p| !p.as_os_str().is_empty());
        let second_dev = fs::metadata(second_dir.unwrap_or(Path::new(".")))
            .map_err(|e| {
                format!(
                    "the ledger's second copy's directory cannot be used: {e}; nothing was created"
                )
            })?
            .dev();
        if device_of_nearest(data) == Some(second_dev) {
            return Err(format!(
                "the ledger's second copy, {}, would be on the data directory's device; RFD 0006 P32 requires another. The server stays shut, and nothing was created",
                second.display()
            ));
        }
        return Ok(Start::New { second });
    }

    match fs::metadata(data) {
        Ok(m) if m.is_dir() => {}
        _ => {
            return Err(format!(
                "{} is not a directory, or is a link to nothing. The server stays shut",
                data.display()
            ));
        }
    }
    let allowlist = data.join(ALLOWLIST);
    if path_exists(&allowlist)? {
        return Err(format!(
            "{} exists, and a scratch test instance never has an allowlist (RFD 0023 J5). The server stays shut",
            allowlist.display()
        ));
    }
    let declared = read_test_instance(&own).map_err(|e| {
        format!("the test instance's own file cannot be used: {e}. The server stays shut")
    })?;
    let looked = ledger::look(&data.join(LEDGER_FILE), &second)
        .map_err(|e| format!("the ledger cannot be opened, so the server stays shut: {e}"))?;
    if !looked.look.is_marked() {
        return Err(if declared.is_some() {
            format!(
                "project accounts are declared, in {}, and the ledger carries no test instance's mark (RFD 0023 U2). The server stays shut, and nothing was changed",
                own.display()
            )
        } else {
            format!(
                "`--test-instance` on {}, an existing data directory whose ledger carries no test instance's mark: a directory not born a test instance never becomes one (RFD 0023 U2, J1). The server stays shut, and nothing was changed",
                data.display()
            )
        });
    }
    if looked.look.torn_genesis {
        return Err(format!(
            "the ledger ends in a torn genesis record: this instance's first start stopped while writing its mark, so it never became a test instance. Delete {} and the ledger's second copy, and start again. The server stays shut",
            data.display()
        ));
    }
    let Some(instance) = looked.look.instance().map(str::to_string) else {
        return Err(
            "the ledger holds a genesis record, but not alone in its first entry, where a test instance's stands (RFD 0023 U2). The server stays shut"
                .into(),
        );
    };
    let store_missing = match SqliteStore::look(&data.join(STORE_FILE))
        .map_err(|e| format!("{e}; the server stays shut"))?
    {
        StoreLook::Marked(mark) if mark == instance => false,
        StoreLook::Marked(_) => {
            return Err(
                "the store is another test instance's: its mark is not this ledger's genesis, and a store from another ledger is refused (RFD 0023 U2, J1). The server stays shut"
                    .into(),
            );
        }
        StoreLook::Unmarked => {
            return Err(
                "the store carries no test instance's mark, beside a marked ledger: it is from another ledger, or a copy from before the mark, and is refused (RFD 0023 U2, J1). The server stays shut"
                    .into(),
            );
        }
        StoreLook::Absent | StoreLook::Empty if looked.look.entries.len() == 1 => true,
        StoreLook::Absent | StoreLook::Empty => {
            return Err(
                "the store is missing, or has no schema, beside a test instance's ledger that holds more than its genesis; only a first start that stopped before its store is finished this way (RFD 0023 U2). The server stays shut"
                    .into(),
            );
        }
    };
    // Ruling 12: a new terms version takes a new instance.
    let created_with = looked
        .look
        .entries
        .iter()
        .flat_map(|e| &e.records)
        .find_map(|r| match r {
            Record::Account { terms, .. } => Some(terms.clone()),
            _ => None,
        });
    match (&created_with, &config.terms) {
        (Some(was), Some(now)) if was != now => {
            return Err(
                "the terms version in force (`porter.terms`) differs from the one this instance's project accounts were created with; a new terms version takes a new instance (RFD 0023 U1; RFD 0008 I9's reading). The server stays shut"
                    .into(),
            );
        }
        (Some(_), None) => {
            return Err(
                "this instance has project accounts, and `porter.terms` names no terms version to check them against (RFD 0023 U1). The server stays shut"
                    .into(),
            );
        }
        (None, None) if declared.is_some() => {
            return Err(
                "project accounts are declared, and `porter.terms` names no terms version to create them with (RFD 0023 U1). The server stays shut"
                    .into(),
            );
        }
        _ => {}
    }
    Ok(Start::Reopen(Box::new(Reopen {
        looked,
        instance,
        store_missing,
        declared,
        terms: config.terms.clone(),
    })))
}

/// Makes a new test instance in `data`, which `serve` has just created:
/// the ledger, marked by its genesis, durably in both copies and their
/// directories, then the store, born marked. Returns the replayed ledger,
/// the store and the instance identifier.
pub fn begin(
    data: &Path,
    second: &Path,
    now: u64,
) -> Result<(Enrolment, SqliteStore, String), String> {
    let opened = ledger::open(&data.join(LEDGER_FILE), second)
        .map_err(|e| format!("the ledger cannot be opened, so the server stays shut: {e}"))?;
    if !opened.entries.is_empty() {
        return Err(
            "the new test instance's ledger is not empty; a new instance starts only on an empty ledger (RFD 0023 J1). The server stays shut"
                .into(),
        );
    }
    let mut enrolment = Enrolment::start(opened.ledger, &opened.entries)
        .map_err(|e| format!("the ledger cannot be replayed, so the server stays shut: {e}"))?;
    let instance = mark_durably(&mut enrolment, data, second, now)?;
    let store = SqliteStore::create_marked(&data.join(STORE_FILE), &instance)
        .map_err(|e| format!("{e}; the test instance {instance} is marked, and the next `--test-instance` start makes its store"))?;
    Ok((enrolment, store, instance))
}

/// Writes the genesis (RFD 0023 U2) and makes it durable before anything
/// else of the instance is written: the ledger syncs each copy's data as
/// it appends, and each copy's name in its directory when it creates it;
/// both directories are synced again here, so that a second copy made
/// empty beforehand is covered too.
fn mark_durably(
    enrolment: &mut Enrolment,
    data: &Path,
    second: &Path,
    now: u64,
) -> Result<String, String> {
    let instance = enrolment.mark(now).map_err(|e| {
        format!("the ledger refused the test instance's genesis, so the server stays shut: {e}")
    })?;
    for dir in [Some(data), second.parent()] {
        let dir = dir
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        sync_dir(dir).map_err(|e| {
            format!(
                "cannot sync {}, which holds a copy of the ledger: {e}; the server stays shut",
                dir.display()
            )
        })?;
    }
    Ok(instance)
}

/// Reopens the test instance [`decide`] checked: mends and replays the
/// ledger, checks every declared pass, creates the declared accounts still
/// missing, settles the declared passes at `now`, and then opens the
/// store. Returns the replayed ledger,
/// the store and what settling wrote.
pub fn reopen(
    r: Reopen,
    data: &Path,
    now: u64,
    say: impl Fn(String),
) -> Result<(Enrolment, SqliteStore, Settled), String> {
    let Reopen {
        looked,
        instance,
        store_missing,
        declared,
        terms,
    } = r;
    let opened = looked
        .open()
        .map_err(|e| format!("the ledger cannot be opened, so the server stays shut: {e}"))?;
    for note in &opened.notes {
        say(format!("ledger: {note}"));
    }
    let mut enrolment = Enrolment::start(opened.ledger, &opened.entries)
        .map_err(|e| format!("the ledger cannot be replayed, so the server stays shut: {e}"))?;
    if enrolment.instance() != Some(instance.as_str()) {
        return Err(
            "the ledger's replay does not show the genesis it was checked for; the server stays shut"
                .into(),
        );
    }
    let (labels, passes): (Vec<&str>, &[_]) = match &declared {
        Some(t) => (
            t.accounts.iter().map(String::as_str).collect(),
            &t.passes[..],
        ),
        None => (Vec::new(), &[]),
    };
    // Every declaration is checked before any account is created or pass
    // settled, so a refused one leaves the ledger as it was.
    let pending: Vec<&str> = labels
        .iter()
        .copied()
        .filter(|l| !enrolment.project_accounts().iter().any(|p| p.label == *l))
        .collect();
    enrolment
        .check_project_passes(now, passes, &pending)
        .map_err(|e| format!("{e}; the server stays shut"))?;
    if !labels.is_empty() || !enrolment.project_accounts().is_empty() {
        let terms = terms.as_deref().ok_or(
            "`porter.terms` names no terms version for the project accounts (RFD 0023 U1); the server stays shut",
        )?;
        enrolment
            .create_project_accounts(now, &labels, terms)
            .map_err(|e| format!("{e}; the server stays shut"))?;
    }
    let settled = enrolment
        .settle_project_passes(now, passes)
        .map_err(|e| format!("{e}; the server stays shut"))?;
    // The store last: opening it may touch its files, so it comes after
    // every refusal above.
    let path = data.join(STORE_FILE);
    let store = if store_missing {
        SqliteStore::create_marked(&path, &instance)
    } else {
        SqliteStore::open(&path)
    }
    .map_err(|e| e.to_string())?;
    if store.instance().map_err(|e| e.to_string())?.as_deref() != Some(instance.as_str()) {
        return Err(
            "the store's mark is not this ledger's genesis (RFD 0023 U2); the server stays shut"
                .into(),
        );
    }
    Ok((enrolment, store, settled))
}

/// The line `serve` logs for a test instance: its identifier and its
/// project accounts' labels and identifiers (U7), never a hash.
pub fn describe(enrolment: &Enrolment, settled: &Settled) -> String {
    let instance = enrolment.instance().unwrap_or("?");
    let accounts: Vec<String> = enrolment
        .project_accounts()
        .iter()
        .map(|p| format!("{} {}", p.label, p.account))
        .collect();
    let accounts = if accounts.is_empty() {
        "none yet".to_string()
    } else {
        accounts.join(", ")
    };
    format!(
        "scratch test instance {instance} (RFD 0023); project accounts: {accounts}; passes issued at this start: {}; revoked: {}",
        if settled.issued.is_empty() {
            "none".to_string()
        } else {
            settled.issued.join(", ")
        },
        settled.revoked
    )
}

#[cfg(test)]
mod tests {
    //! The order of a new instance's first writes. The rest is tested
    //! through the binary, in `tests/test_instance.rs`.

    use super::*;

    /// A directory on a device other than the temporary directory's, as
    /// the integration tests find one; `None` where there is none, and a
    /// panic in CI.
    fn second_device(tag: &str) -> Option<PathBuf> {
        let base = std::env::var_os("DD_TEST_SECOND_DEVICE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/dev/shm"));
        let here = fs::metadata(std::env::temp_dir()).ok().map(|m| m.dev());
        let found = fs::metadata(&base)
            .ok()
            .filter(|m| Some(m.dev()) != here)
            .map(|_| base.join(format!("dd-unit-second-{tag}-{}", std::process::id())));
        if found.is_none() {
            assert!(
                std::env::var_os("CI").is_none(),
                "no directory on a second device in CI; this test must run there"
            );
            eprintln!("skipped: no directory on a second device");
        }
        let dir = found?;
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Some(dir)
    }

    #[test]
    fn the_genesis_is_durable_in_both_copies_before_the_store_is_made() {
        // The store cannot be made (a directory stands where it goes), so
        // `begin` stops there: both copies already hold the genesis, alone
        // and whole, and nothing else of the instance was written.
        let Some(second_dir) = second_device("begin") else {
            return;
        };
        let root = std::env::temp_dir().join(format!("dd-begin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        fs::create_dir_all(data.join(STORE_FILE)).unwrap();
        let second = second_dir.join("ledger");
        let err = begin(&data, &second, 1_765_000_000)
            .err()
            .expect("the store cannot be made here");
        assert!(
            err.contains("the next `--test-instance` start makes its store"),
            "{err}"
        );
        for copy in [data.join(LEDGER_FILE), second.clone()] {
            let text = fs::read_to_string(&copy).unwrap();
            let look = ledger::check_unopened(&copy).unwrap();
            assert!(text.ends_with('\n'), "{text}");
            assert_eq!(look.entries.len(), 1);
            assert!(look.instance().is_some_and(|i| err.contains(i)), "{err}");
        }
        let mut names: Vec<String> = fs::read_dir(&data)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, [LEDGER_FILE, STORE_FILE]);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&second_dir);
    }
}
