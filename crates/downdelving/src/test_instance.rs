//! What `serve` decides at start about scratch test instances (RFD 0023 U1
//! to U4; J1, J5), before anything in the data directory, either ledger
//! copy or the store is created or changed; and, once it has decided, how
//! it makes or reopens one.
//!
//! *The second copy.* Under `--test-instance`, the profile's
//! `[ledger] second` names a root directory on the second device, not a
//! file. Each instance's second copy is `<root>/<instance id>/ledger`, in a
//! directory of its own made at its genesis, mode 0700, and refused if it
//! exists. That directory is looked at without following a link when it
//! is made and at every reopen, and refused unless it is a real directory
//! with no access for group or others ([`own_second_dir`]). An instance finds its second copy by the genesis in the data
//! directory's own copy, and only there: the second copy may repair the
//! first, never supply its mark, so a directory never marked cannot take
//! another instance's genesis, and two instances never share a copy (the
//! review of #48).
//!
//! [`decide`] only looks. It reads the instance's own file
//! (`crate::config`'s [`TEST_INSTANCE_FILE`]), reads the data directory's
//! own copy's first line with [`ledger::first_entry`], looks at both
//! ledger copies with [`ledger::look`], which holds them locked and
//! changes nothing, and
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
//! - a marked store, with or without `[ledger]` (U2; ruling 7);
//! - the MCP front door without RFD 0025 K7's setting (RFD 0022 S5, Q4;
//!   the controller's ruling 1);
//! - with K7's setting on, a pass file that cannot be read or is not in its
//!   form (`crate::project_passes`; RFD 0022 S6). The first three refusals
//!   stand whatever K7's setting says.
//!
//! `serve --test-instance` refuses K7's setting outright: a test
//! instance's project accounts are its own file's (RFD 0022 S6).
//!
//! *`serve --test-instance` on a path that does not exist* (ruling 6)
//! makes a new instance. It refuses first, creating nothing: without
//! `[ledger]`, with the porter's interface on (J5), when the root is not a
//! directory, when it is on the data directory's device (P32), or when the
//! new path's parent looks like a data directory. Then [`begin`] makes the
//! instance's own second directory and the data directory, each refused if
//! it exists, removing both if it fails before the genesis is in both
//! copies; it writes the genesis, durably in both copies and their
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
//! - a data directory whose own ledger copy has no genesis in its first
//!   entry, whatever any second copy holds: an unmarked directory never
//!   becomes an instance (U2, J1), and if accounts are declared the
//!   refusal says so;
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
//! checks every declaration, makes a missing store before the ledger gains
//! anything, creates any declared account still missing, and
//! settles the declared passes by the server's clock (U3 step 2, U4). It
//! does the last two at every start, with an empty list when nothing is
//! declared, so that a changed terms version is refused even with no new
//! account (ruling 12) and a removed declaration revokes (ruling 10). Its
//! log line names any account no longer declared, which holds no pass.
//!
//! A start that stops part way leaves what was written: the genesis, then
//! the store, then each account entry and pass entry, each durable before
//! the next. The next `--test-instance` start picks up from there, as the
//! list above says, and repeats nothing.

use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use downdelving_store::enrolment::{
    DeclaredPass, Enrolment, PROJECT_PASS_LIFETIME, Settled, check_declared_time, is_instance_id,
    new_instance,
};
use downdelving_store::ledger::{self, FOR_PROJECT_SESSIONS, FirstEntry, Looked, Record};
use downdelving_store::{SqliteStore, StoreLook};

use crate::config::{Config, TEST_INSTANCE_FILE, TestInstance, read_test_instance};
use crate::project_passes::{self, PROJECT_PASSES_FILE};
use crate::serve::{LEDGER_FILE, STORE_FILE};
use crate::uselog::sync_dir;

/// Why plain `serve` refuses a scratch test instance's ledger (RFD 0023
/// J1, U2). Names no instance or account.
pub const MARKED_PLAIN: &str = "the data directory is a scratch test instance's (RFD 0023 U2): its ledger is marked, and plain `serve` never serves a test instance (J1); start it with `--test-instance`, or use another data directory. The server stays shut";

/// Why plain `serve` refuses a ledger whose only line is torn where a
/// scratch test instance's mark would stand (RFD 0023 J1). The ledger
/// cannot tell a test instance's first start from an ordinary first entry
/// stopped mid-write, so this says both, and does not call the directory a
/// test instance's (the review of #80). Names no instance or account.
pub const TORN_FIRST_PLAIN: &str = "the ledger's only line is torn where a scratch test instance's mark would stand (RFD 0023 J1): either a test instance's first start or an ordinary first entry stopped while it was being written, and it was never answered. As plain `serve` never serves a test instance, it will not cut a line that may be one's mark. If this data directory is a served world's, cut the torn line from both ledger copies by hand and start again; if it was made by `--test-instance`, delete it and its second copy, and start again. The server stays shut";

/// Why plain `serve` refuses a data directory whose own ledger copy holds
/// only a torn line where a scratch test instance's mark would stand (RFD
/// 0023 J1), found before the second copy is looked at. That copy may be
/// empty, torn the same way, or hold whole entries, so this does not call
/// the line the ledger's only one (server issue #84 W2): with whole entries
/// in the second copy no crash leaves this, as the data directory's copy is
/// written first, and cutting the torn line would leave an empty copy
/// beside them, which a start refuses too (RFD 0006 A6). Names no instance
/// or account.
pub const TORN_OWN_COPY_PLAIN: &str = "the data directory's ledger copy holds only a torn line, where a scratch test instance's mark would stand (RFD 0023 J1). As plain `serve` never serves a test instance, it will not cut a line that may be one's mark. If the second copy is empty or holds only that torn line, a test instance's first start or an ordinary first entry stopped while it was being written, and it was never answered: if this data directory is a served world's, cut the torn line from both ledger copies by hand and start again; if it was made by `--test-instance`, delete it and its second copy, and start again. If the second copy holds whole entries, no crash leaves this, as the data directory's copy is written first: check that `--data` and `ledger.second` name the copies of one ledger. The server stays shut";

/// Plain `serve`'s refusal of a ledger [`ledger::Look`] shows marked:
/// [`TORN_FIRST_PLAIN`] where only a torn line shows the mark, else
/// [`MARKED_PLAIN`].
fn marked_plain(look: &ledger::Look) -> String {
    if look.torn_genesis && !ledger::is_marked(&look.entries) {
        TORN_FIRST_PLAIN.into()
    } else {
        MARKED_PLAIN.into()
    }
}

/// Why plain `serve` refuses a scratch-instance profile
/// (`[test_instance] profile = true`, RFD 0023 U8), on any data directory.
pub const PROFILE_PLAIN: &str = "the configuration is a scratch-instance profile (`[test_instance] profile = true`, RFD 0023 U8), and plain `serve` never starts with one (J1); start it with `--test-instance`, or use another configuration. The server stays shut";

/// Why plain `serve` refuses a scratch test instance's store.
const MARKED_STORE_PLAIN: &str = "the data directory is a scratch test instance's (RFD 0023 U2): its store is marked, and plain `serve` never serves a test instance (J1); start it with `--test-instance`, or use another data directory. The server stays shut";

/// Why plain `serve` refuses the MCP front door without RFD 0025 K7's
/// setting: the door is on only while K7's is (RFD 0022 S5), so that it
/// serves project accounts alone on every plain `serve` (Q4; the
/// controller's ruling 1).
pub const DOOR_WITHOUT_K7: &str = "the MCP front door is on (`[mcp] door = true`), and RFD 0025 K7's setting (`[project_accounts] on = true`) is not: on plain `serve` the door is on only while K7's setting is (RFD 0022 S5, Q4). Add K7's setting on his recorded word, or remove the door's, and start again. The server stays shut";

/// Why plain `serve` refuses a start that opens no ledger (no `[ledger]`,
/// so K7's setting is off: the configuration refuses K7 without it) on a
/// data directory holding a ledger or a project pass file. RFD 0025 K7
/// (founding) revokes every live project pass at every start with its
/// setting off, which binds over RFD 0022 S6's narrower "every start that
/// opens the ledger" (the S7.3 rulings; server issue #76, B1). A start
/// that cannot revoke them does not start, and names the off switch that
/// does.
pub const K7_OFF_NO_LEDGER: &str = "the data directory holds a ledger or a project pass file, and this start's configuration opens no ledger (it has no `[ledger]`), so it cannot revoke the live project passes that RFD 0025 K7 revokes at every start with its setting off. To turn K7 off, keep `[ledger]` and remove `[project_accounts]` and `[mcp]` from the configuration, then start again (RFD 0022, \"The way back\"). The server stays shut, and nothing was changed";

/// Why `serve --test-instance` refuses RFD 0025 K7's setting: a test
/// instance's project accounts are its own file's (RFD 0023 U1), and K7's
/// are a served world's (RFD 0022 S6).
pub const K7_TEST_INSTANCE: &str = "RFD 0025 K7's setting (`[project_accounts] on = true`) is a served world's, and `--test-instance` never starts with it: a test instance's project accounts are declared in its own file (RFD 0023 U1; RFD 0022 S6). The server stays shut";

/// The allowlist's directory in the data directory (RFD 0019 M12).
const ALLOWLIST: &str = "allowlist";

/// What [`decide`] found, for `serve` to act on.
pub enum Start {
    /// Plain `serve`. The ledger, if `[ledger]` names its second copy and
    /// the data directory exists, looked at and held, not yet opened; and,
    /// when RFD 0025 K7's setting is on, the pass file's declarations, read
    /// and checked in their form (RFD 0022 S6; `crate::project_passes`).
    Plain {
        looked: Option<Box<Looked>>,
        declared: Option<Vec<DeclaredPass>>,
    },
    /// A new test instance at a path that does not exist. `root` is the
    /// directory under which its second copy gets a directory of its own.
    New { root: PathBuf },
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
pub fn decide(
    data: &Path,
    config: &Config,
    test_instance: bool,
    now: u64,
) -> Result<Start, String> {
    if test_instance {
        if config.project_accounts.is_some() {
            return Err(K7_TEST_INSTANCE.into());
        }
        decide_test_instance(data, config)
    } else {
        decide_plain(data, config, now)
    }
}

fn decide_plain(data: &Path, config: &Config, now: u64) -> Result<Start, String> {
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
                return Err(marked_plain(&look));
            }
            // K7 is off here, and no ledger is opened, so nothing could
            // revoke a project pass this ledger, or a pass file's
            // declarations, may hold: refused, whatever they hold (see
            // [`K7_OFF_NO_LEDGER`]).
            if path_exists(&data.join(LEDGER_FILE))?
                || path_exists(&data.join(PROJECT_PASSES_FILE))?
            {
                return Err(K7_OFF_NO_LEDGER.into());
            }
            None
        }
        Some(second) if data_exists => {
            let primary = data.join(LEDGER_FILE);
            // A test instance's own copy is marked whatever its second copy
            // is: under a test instance's profile `ledger.second` names a
            // directory, so the look below cannot get that far.
            match ledger::first_entry(&primary) {
                Ok(FirstEntry::Genesis(_)) => return Err(MARKED_PLAIN.into()),
                Ok(FirstEntry::TornGenesis) => return Err(TORN_OWN_COPY_PLAIN.into()),
                _ => {}
            }
            let looked = ledger::look(&primary, second).map_err(|e| {
                format!("the ledger cannot be opened, so the server stays shut: {e}")
            })?;
            if looked.look.is_marked() {
                return Err(marked_plain(&looked.look));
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
                return Err(marked_plain(&look));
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
    // After a test instance's refusals, which name what the directory is,
    // and before anything is changed.
    if config.mcp.is_some() && config.project_accounts.is_none() {
        return Err(DOOR_WITHOUT_K7.into());
    }
    // RFD 0022 S6: the pass file is read only with K7's setting on, and
    // refused in its form here, before anything is changed. With K7 off it
    // is never opened, whatever it holds.
    // So are the checks that need only the server's clock, a `not_after`
    // past or too far ahead, so that a refused first start creates no
    // ledger file (the review of #60). `Enrolment::check_project_passes`
    // makes them again after replay, with the checks that need the ledger.
    let declared = match &config.project_accounts {
        None => None,
        Some(k7) => {
            // The labels of the project accounts the ledger already holds,
            // from what was looked at (the longer copy's entries): a label
            // removed from K7's has its declaration set aside, and one never
            // declared is refused (RFD 0025 Z17; the S7.3 rulings). With no
            // ledger yet, none.
            let recorded: Vec<String> = looked
                .iter()
                .flat_map(|l| &l.look.entries)
                .flat_map(|e| &e.records)
                .filter_map(|r| match r {
                    Record::Account { label, for_, .. } if for_ == FOR_PROJECT_SESSIONS => {
                        Some(label.clone())
                    }
                    _ => None,
                })
                .collect();
            let declared =
                project_passes::read(&data.join(PROJECT_PASSES_FILE), &k7.labels, &recorded)
                    .map_err(|e| format!("{e}. The server stays shut, and nothing was changed"))?;
            // Plain `serve` refuses a marked ledger, so this is a served
            // world's pass file, held to each pass's own `issued` time.
            for d in &declared {
                check_declared_time(now, d, k7.lifetime, false)
                    .map_err(|e| format!("{e}. The server stays shut, and nothing was changed"))?;
            }
            Some(declared)
        }
    };
    Ok(Start::Plain { looked, declared })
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

    // Under `--test-instance`, `ledger.second` names a root directory on
    // the second device. Each instance's second copy is
    // `<root>/<instance id>/ledger`, in a directory of its own, mode 0700,
    // made at its genesis, so that no instance can find, take in or write
    // another's (RFD 0023 J1; the review of #48).
    let root = second;
    match fs::symlink_metadata(&root) {
        Ok(m) if m.file_type().is_dir() => {}
        _ => {
            return Err(format!(
                "under `--test-instance`, `ledger.second` ({}) must name an existing directory on the second device, not a link, under which each instance's second copy gets a directory of its own. The server stays shut, and nothing was created",
                root.display()
            ));
        }
    }

    // A path that does not exist is a new instance (ruling 6). A link to
    // nothing exists, and is refused below as not a directory.
    if !path_exists(data)? {
        if device_of_nearest(data) == fs::metadata(&root).ok().map(|m| m.dev()) {
            return Err(format!(
                "the ledger's second copies' directory, {}, is on the data directory's device; RFD 0006 P32 requires another. The server stays shut, and nothing was created",
                root.display()
            ));
        }
        // A slip such as `--data <a data directory>/x`: a new instance is
        // never made inside a data directory.
        if let Some(parent) = data.parent().filter(|p| !p.as_os_str().is_empty())
            && [LEDGER_FILE, STORE_FILE, TEST_INSTANCE_FILE]
                .iter()
                .any(|f| fs::symlink_metadata(parent.join(f)).is_ok())
        {
            return Err(format!(
                "{} is inside what looks like a data directory (it holds a ledger, a store or a test instance's file); a new test instance is never made there. The server stays shut, and nothing was created",
                parent.display()
            ));
        }
        return Ok(Start::New { root });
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
    // The instance is known by the data directory's own copy of its
    // genesis, never by the second copy alone: the second copy may repair
    // the first, never supply its mark (the review of #48). The first copy
    // is written first, so no crash leaves it without a genesis the second
    // has.
    let primary = data.join(LEDGER_FILE);
    let own_genesis = ledger::first_entry(&primary)
        .map_err(|e| format!("the ledger cannot be read: {e}; the server stays shut"))?;
    let id = match own_genesis {
        FirstEntry::Genesis(id) if is_instance_id(&id) => Some(id),
        FirstEntry::Genesis(_) => {
            return Err(
                "the ledger's genesis record holds an instance identifier not in its form (RFD 0023 U2). The server stays shut"
                    .into(),
            );
        }
        FirstEntry::TornGenesis => {
            return Err(format!(
                "the ledger's only line may be a torn genesis record (RFD 0023 J1): a first start stopped while writing it, and it was never answered. It is either a test instance's mark, so that instance never came to be, or an ordinary first entry. Only if {} was made by `--test-instance`, delete it and its second copy's directory, and start again; if it is a served world's, do not delete it: cut the torn line from both ledger copies by hand. The server stays shut",
                data.display()
            ));
        }
        FirstEntry::None | FirstEntry::Other => None,
    };
    let Some(id) = id else {
        return Err(if declared.is_some() {
            format!(
                "project accounts are declared, in {}, and the data directory's ledger carries no test instance's mark (RFD 0023 U2). The server stays shut, and nothing was changed",
                own.display()
            )
        } else {
            format!(
                "`--test-instance` on {}, an existing data directory whose own ledger copy carries no test instance's mark: a directory not born a test instance never becomes one, and a second copy never makes it one (RFD 0023 U2, J1). The server stays shut, and nothing was changed",
                data.display()
            )
        });
    };
    own_second_dir(&root.join(&id))?;
    let second = second_copy(&root, &id);
    let looked = ledger::look(&primary, &second)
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
    // A guard, effectively unreachable (the review of #80, M1): only a copy
    // whose torn line is its entry 0 shows a torn genesis. The data
    // directory's copy is refused above as `FirstEntry::TornGenesis`, and a
    // second copy holding only a torn line beside a whole genesis is refused
    // by `ledger::look` first, as holding no entry (A6).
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
    if instance != id {
        return Err(
            "the ledger's two copies begin with different genesis records. The server stays shut"
                .into(),
        );
    }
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

/// Refuses an instance's own second directory, `<root>/<id>`, unless it is
/// a real directory, looked at without following a link, with no access
/// for group or others: a link there would carry the second copy, and the
/// mend that catches it up, to wherever it points (the re-review of #48).
/// It is checked when it is made and at every reopen.
fn own_second_dir(own: &Path) -> Result<(), String> {
    let refuse = |why: &str| {
        Err(format!(
            "the instance's second copy's own directory, {}, {why}; it must be a real directory, mode 0700, made at the instance's genesis. The server stays shut",
            own.display()
        ))
    };
    match fs::symlink_metadata(own) {
        Ok(m) if m.file_type().is_symlink() => refuse("is a link"),
        Ok(m) if !m.file_type().is_dir() => refuse("is not a directory"),
        Ok(m) if m.mode() & 0o077 != 0 => refuse("is open to group or others"),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => refuse("is missing"),
        Err(e) => Err(format!(
            "cannot inspect {}: {e}; the server stays shut",
            own.display()
        )),
    }
}

/// The second copy of the instance `id` under the root `root`.
pub fn second_copy(root: &Path, id: &str) -> PathBuf {
    root.join(id).join(LEDGER_FILE)
}

/// Makes a new test instance at `data`, which does not exist: draws its
/// identifier; makes the second copy's own directory, `<root>/<id>`, mode
/// 0700, refusing one that exists; makes `data` itself, refusing one that
/// appeared since [`decide`] looked; then the ledger, marked by its
/// genesis, durably in both copies and their directories; and only then
/// the store, born marked. Should anything before the genesis fail, what
/// it made is removed, so no half-made directory is left to be taken for
/// an instance. Returns the replayed ledger, the store and the instance
/// identifier.
pub fn begin(
    data: &Path,
    root: &Path,
    now: u64,
) -> Result<(Enrolment, SqliteStore, String), String> {
    let id = new_instance()
        .map_err(|e| format!("cannot draw an instance identifier: {e}; the server stays shut"))?;
    begin_as(data, root, &id, now)
}

fn begin_as(
    data: &Path,
    root: &Path,
    id: &str,
    now: u64,
) -> Result<(Enrolment, SqliteStore, String), String> {
    let enrolment = mark_new(data, root, id, now)?;
    let store = SqliteStore::create_marked(&data.join(STORE_FILE), id)
        .map_err(|e| format!("{e}; the test instance {id} is marked, and the next `--test-instance` start makes its store"))?;
    Ok((enrolment, store, id.to_string()))
}

/// Everything of [`begin`] before the store: the directories and the
/// ledger, marked durably in both copies.
fn mark_new(data: &Path, root: &Path, id: &str, now: u64) -> Result<Enrolment, String> {
    let own = root.join(id);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&own)
        .map_err(|e| {
            format!(
                "cannot make the second copy's own directory {}: {e}; a new instance never shares one. The server stays shut, and nothing was created",
                own.display()
            )
        })?;
    let made = |dir_made: bool| Made {
        data: dir_made.then_some(data),
        own: &own,
    };
    // What was made is looked at without following a link, before its mode
    // is set (which follows one) and again after.
    if let Err(e) = own_second_dir(&own) {
        // Not what was made: only an empty directory is removed, and
        // nothing through a link.
        let _ = fs::remove_dir(&own);
        return Err(e);
    }
    if let Err(e) =
        fs::set_permissions(&own, fs::Permissions::from_mode(0o700)).and_then(|()| sync_dir(root))
    {
        made(false).undo();
        return Err(format!(
            "cannot make {} private and durable: {e}; the server stays shut, and nothing was left",
            own.display()
        ));
    }
    if let Err(e) = own_second_dir(&own) {
        // Not what was made: only an empty directory is removed, and
        // nothing through a link.
        let _ = fs::remove_dir(&own);
        return Err(e);
    }
    if let Err(e) = make_new_data_dir(data) {
        made(false).undo();
        return Err(e);
    }
    let marked = (|| {
        let opened = ledger::open(&data.join(LEDGER_FILE), &own.join(LEDGER_FILE))
            .map_err(|e| format!("the ledger cannot be opened, so the server stays shut: {e}"))?;
        if !opened.entries.is_empty() {
            return Err(
                "the new test instance's ledger is not empty; a new instance starts only on an empty ledger (RFD 0023 J1). The server stays shut"
                    .to_string(),
            );
        }
        let mut enrolment = Enrolment::start(opened.ledger, &opened.entries, now)
            .map_err(|e| format!("the ledger cannot be replayed, so the server stays shut: {e}"))?;
        mark_durably(&mut enrolment, data, &own, id, now)?;
        Ok(enrolment)
    })();
    let enrolment = match marked {
        Ok(e) => e,
        Err(e) if is_marked_in_both(data, &own) => return Err(e),
        Err(e) => {
            made(true).undo();
            return Err(format!("{e}; nothing was left"));
        }
    };
    Ok(enrolment)
}

/// Whether both copies hold a whole genesis: once they do, the instance
/// exists, and nothing is removed.
fn is_marked_in_both(data: &Path, own: &Path) -> bool {
    [data.join(LEDGER_FILE), own.join(LEDGER_FILE)]
        .iter()
        .all(|c| matches!(ledger::first_entry(c), Ok(FirstEntry::Genesis(_))))
}

/// What a new instance's start made before its genesis was durable, to be
/// removed if it fails. Only what it made: the files it creates in
/// directories it created.
struct Made<'a> {
    data: Option<&'a Path>,
    own: &'a Path,
}

impl Made<'_> {
    fn undo(&self) {
        for dir in [self.data, Some(self.own)].into_iter().flatten() {
            // Never through a link: a directory replaced by one since it
            // was made is left, and so is what it points to.
            if fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_dir()) {
                let _ = fs::remove_file(dir.join(LEDGER_FILE));
            }
            let _ = fs::remove_dir(dir);
        }
    }
}

/// Makes a new data directory, mode 0700: its parents as needed, and the
/// directory itself only if nothing is there, so that a directory made by
/// another process since [`decide`] looked is refused, not taken over.
fn make_new_data_dir(data: &Path) -> Result<(), String> {
    let shown = data.display();
    if let Some(parent) = data.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(|e| {
                format!(
                    "cannot create {}: {e}; the server stays shut",
                    parent.display()
                )
            })?;
    }
    fs::DirBuilder::new()
        .mode(0o700)
        .create(data)
        .map_err(|e| {
            format!("cannot create {shown}: {e}; a new test instance is made only where nothing is. The server stays shut")
        })?;
    let parent = data
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::set_permissions(data, fs::Permissions::from_mode(0o700))
        .and_then(|()| sync_dir(parent))
        .map_err(|e| {
            let _ = fs::remove_dir(data);
            format!("cannot make {shown} private and durable: {e}; the server stays shut")
        })
}

/// Writes the genesis (RFD 0023 U2) and makes it durable before anything
/// else of the instance is written: the ledger syncs each copy's data as
/// it appends, and each copy's name in its directory when it creates it;
/// both directories are synced again here, so that a second copy made
/// empty beforehand is covered too.
fn mark_durably(
    enrolment: &mut Enrolment,
    data: &Path,
    own: &Path,
    id: &str,
    now: u64,
) -> Result<(), String> {
    enrolment.mark_with(now, id).map_err(|e| {
        format!("the ledger refused the test instance's genesis, so the server stays shut: {e}")
    })?;
    for dir in [Some(data), Some(own)] {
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
    Ok(())
}

/// Reopens the test instance [`decide`] checked: mends and replays the
/// ledger, checks every declared pass, creates the declared accounts still
/// missing, settles the declared passes at `now`, and then opens the
/// store. Returns the replayed ledger,
/// the store, what settling wrote, and the door's gate set: the accounts
/// whose label is declared with a pass (`crate::project_passes::gate`, the
/// same rule as a served world's; RFD 0022 S6).
pub fn reopen(
    r: Reopen,
    data: &Path,
    now: u64,
    say: impl Fn(String),
) -> Result<(Enrolment, SqliteStore, String, project_passes::Gate), String> {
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
    let mut enrolment = Enrolment::start(opened.ledger, &opened.entries, now)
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
        .check_project_passes(now, passes, &pending, PROJECT_PASS_LIFETIME)
        .map_err(|e| format!("{e}; the server stays shut"))?;
    // A first start that stopped before its store: the store is made now,
    // before the ledger gains anything but its genesis, so that a failure
    // here leaves the instance as it was, reopenable (the review of #48).
    let path = data.join(STORE_FILE);
    let made = if store_missing {
        Some(
            SqliteStore::create_marked(&path, &instance)
                .map_err(|e| format!("{e}; the ledger is as it was, and the server stays shut"))?,
        )
    } else {
        None
    };
    if !labels.is_empty() || !enrolment.project_accounts().is_empty() {
        let terms = terms.as_deref().ok_or(
            "`porter.terms` names no terms version for the project accounts (RFD 0023 U1); the server stays shut",
        )?;
        enrolment
            .create_project_accounts(now, &labels, terms)
            .map_err(|e| format!("{e}; the server stays shut"))?;
    }
    let settled = enrolment
        .settle_project_passes(now, passes, PROJECT_PASS_LIFETIME)
        .map_err(|e| format!("{e}; the server stays shut"))?;
    // An existing store last: opening it may touch its files, so it comes
    // after every refusal above.
    let store = match made {
        Some(store) => store,
        None => SqliteStore::open(&path).map_err(|e| e.to_string())?,
    };
    if store.instance().map_err(|e| e.to_string())?.as_deref() != Some(instance.as_str()) {
        return Err(
            "the store's mark is not this ledger's genesis (RFD 0023 U2); the server stays shut"
                .into(),
        );
    }
    let declared: Vec<String> = labels.iter().map(|l| l.to_string()).collect();
    let line = describe(&enrolment, &settled, &declared);
    let gate = project_passes::gate(&enrolment, &declared, passes);
    Ok((enrolment, store, line, gate))
}

/// The line `serve` logs for a test instance: its identifier and its
/// project accounts' labels and identifiers (U7), never a hash.
fn describe(enrolment: &Enrolment, settled: &Settled, declared: &[String]) -> String {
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
    // Accounts are permanent: one no longer declared keeps no pass, and is
    // named so that a dropped or renamed label is seen.
    let undeclared: Vec<String> = enrolment
        .project_accounts()
        .iter()
        .filter(|p| !declared.contains(&p.label))
        .map(|p| format!("{} {}", p.label, p.account))
        .collect();
    let undeclared = if undeclared.is_empty() || enrolment.project_accounts().is_empty() {
        String::new()
    } else {
        format!(
            "; not declared, so holding no pass: {}",
            undeclared.join(", ")
        )
    };
    format!(
        "scratch test instance {instance} (RFD 0023); project accounts: {accounts}{undeclared}; passes issued at this start: {}; revoked: {}",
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
    use crate::test_support::second_device;

    const ID: &str = "inst-abcdefghijklmnopqrstuvwxyz234567";

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_genesis_is_durable_in_both_copies_before_the_store_is_made() {
        // `begin` makes the store only after this returns: both copies
        // then hold the genesis, alone and whole, the second in its own
        // private directory, and nothing else of the instance is written.
        let Some(second) = second_device("begin") else {
            return;
        };
        let root = second.0.clone();
        let base =
            std::env::temp_dir().join(format!("dd-begin-{}", downdelving_scratch::process_tag()));
        let _ = fs::remove_dir_all(&base);
        let data = base.join("data");
        mark_new(&data, &root, ID, 1_765_000_000).unwrap();
        let second = second_copy(&root, ID);
        for copy in [data.join(LEDGER_FILE), second.clone()] {
            let text = fs::read_to_string(&copy).unwrap();
            let look = ledger::check_unopened(&copy).unwrap();
            assert!(text.ends_with('\n'), "{text}");
            assert_eq!(look.entries.len(), 1);
            assert_eq!(look.instance(), Some(ID));
        }
        assert_eq!(names(&data), [LEDGER_FILE]);
        for dir in [&data, &root.join(ID)] {
            assert_eq!(fs::metadata(dir).unwrap().mode() & 0o777, 0o700);
        }
        // A second instance with the same directory is refused, and makes
        // nothing.
        let other = base.join("other");
        let err = mark_new(&other, &root, ID, 1_765_000_001).unwrap_err();
        assert!(err.contains("never shares one"), "{err}");
        assert!(!other.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_refused_new_instance_leaves_nothing_behind() {
        // The second copies' root on the data directory's device: the
        // ledger refuses it (P32) after both directories were made, and
        // `begin` removes them, so no half-made instance is left (the
        // review of #48).
        let base = std::env::temp_dir().join(format!(
            "dd-begin-undo-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("root");
        fs::create_dir_all(&root).unwrap();
        let data = base.join("data");
        let err = begin_as(&data, &root, ID, 1_765_000_000)
            .err()
            .expect("one device is refused");
        assert!(err.contains("nothing was left"), "{err}");
        assert!(!data.exists());
        assert_eq!(names(&root), Vec::<String>::new());
        // And a data directory that appeared since `decide` looked is
        // refused, untouched.
        fs::create_dir_all(&data).unwrap();
        let err = begin_as(&data, &root, ID, 1_765_000_000)
            .err()
            .expect("an existing directory is refused");
        assert!(err.contains("only where nothing is"), "{err}");
        assert_eq!(names(&data), Vec::<String>::new());
        assert_eq!(names(&root), Vec::<String>::new());
        let _ = fs::remove_dir_all(&base);
    }
}
