//! `serve`'s configuration file, read once at start (`serve --config
//! <file>`).
//!
//! This is RFD 0011 Z1's "configuration read at start, which states what the
//! server is": settings, and no operation on live state or records. The file
//! a deployment uses belongs to `server`'s reviewed deployment files (RFD
//! 0008 I18), under `deploy/`, which `.github/CODEOWNERS` gives to his
//! review. The one there is the scratch-instance profile,
//! `deploy/scratch-agent.toml` (RFD 0023 U8). A relative path in the file
//! is taken from the file's own directory ([`read`]). Without
//! `--config`, every setting here is off, and the server is what it was at
//! the milestone.
//!
//! ```toml
//! [ledger]
//! # The ledger's second copy (RFD 0006 P32): a file path on a different
//! # device from the data directory, whose directory exists. The data
//! # directory's copy is <data>/ledger. When this is set the server opens
//! # and replays the ledger at start, and stays shut if it cannot (A6).
//! second = "/Volumes/second/downdelving/ledger"
//!
//! [porter]
//! # The porter's interface (RFD 0019 M11): off unless this is true. Until
//! # gate RFDs replace RFD 0008's facts 2, 3 and 5, it is turned on only for
//! # a test instance. Any project session may turn it off (set it false, or
//! # remove it, and restart the server), and reports that it did.
//! interface = true
//! # The terms version in force (RFD 0019 M13), as AGENTS.md names it; a
//! # reviewer checks the two agree. Required when the interface is on.
//! terms = "1"
//!
//! [mcp]
//! # The MCP front door (RFD 0012 W2, W5): off unless this is true. A front
//! # door is built only on a branch and run only in a test instance until a
//! # gate RFD changes RFD 0011 Z6 (W1), and anywhere but a test instance it
//! # is for a gate RFD alone to turn on (W2). Any project session may turn
//! # it off (set it false, or remove it, and restart the server), and
//! # reports that it did. When it is on, the milestone's door is not bound
//! # in that run. It needs the ledger (the passes it reads are replayed from
//! # it, RFD 0019 M14), `porter.terms` (the terms version in force, which an
//! # opening session is told of, RFD 0008 I10) and `policy.file`.
//! door = true
//!
//! [project_accounts]
//! # RFD 0025 K7: off unless this table is here, and on only by his
//! # recorded word, each time it goes on, quoted by the pull request that
//! # sets it; any project session may remove it and restart (K7). The MCP
//! # front door on plain `serve` needs it (RFD 0022 S5), and it refuses the
//! # porter's interface (Q4).
//! on = true                   # only `true`; removing the table is "off"
//! labels = ["a", "b", "c"]    # Z17 (O6, RFD 0041): one to three project accounts
//! lifetime_hours = 24         # Z18, O7: 1 to 168 (K6.3's ceiling, in code)
//!
//! [boards]
//! # The boards (RFD 0036 BD8): off unless this is true. On only in CI
//! # tests, scratch instances, a rehearsal instance, and his world by a
//! # `server` pull request he reviews. Any project session may stop the
//! # server, or set this false and restart it, at once; it then reports
//! # that in an issue and opens a pull request for his review that turns
//! # it off in the deployment files. Off, every board tool but `withdraw`
//! # is refused, saying the boards are closed; the record stays.
//! on = true
//!
//! [host]
//! # A host that restarts the server on its own, such as a Kubernetes
//! # StatefulSet (RFD 0040 C2): off unless true. On, a start after an
//! # unclean end (the use log's last run has no `stop`) binds nothing and
//! # changes nothing until `downdelving recover` has checked the ledger,
//! # run `integrity_check` on a copy of the store and rotated the project
//! # passes (`crate::host`).
//! unattended = true
//!
//! [policy]
//! # The policy (RFD 0009 Y1): the file that lists the commands under each
//! # act and the base set's lines, in the form `downdelving_core::policy`
//! # reads. Read once at start; a policy that cannot be read, or is
//! # malformed, keeps the server shut, since the check would allow nothing
//! # (Y17, item 4). Only the front door's sessions are checked against it.
//! file = "/etc/downdelving/policy"
//! ```
//!
//! Every key not shown is an error, a `did` among them, as is the interface
//! on without the ledger or the terms version, the front door on without
//! the ledger, the terms version or the policy, and `[project_accounts]`
//! without the ledger or the terms version, in a scratch-instance profile,
//! or beside `[porter] interface = true` (RFD 0022 Q4: the message names
//! both): the server does not start. The same parser reads a deployment
//! file and one written by hand. The passes' hashes are never here: they
//! are in the world's pass file (`crate::project_passes`; RFD 0022 S6).
//!
//! *A scratch test instance's own file* (RFD 0023 U1, U3; controller's
//! ruling 2). Under `serve --test-instance` two files are read: the
//! configuration above, which for a scratch instance is the reviewed
//! profile in `server` (U8), and the instance's own file,
//! `<data>/test-instance.toml` ([`TEST_INSTANCE_FILE`]), which the pass
//! script writes and which holds only this:
//!
//! ```toml
//! [test_instance]
//! # The project accounts, by label (ruling 3): one or two (U1, RFD 0023's
//! # O2). Created at the start that first finds each; permanent after.
//! accounts = ["a", "b"]
//!
//! # At most one pass per account (U3.3), naming a declared label. Only the
//! # pass's SHA-256 is here, never the pass (J3).
//! [[test_instance.pass]]
//! label = "a"
//! hash = "<64 lowercase hex>"
//! genesis = "inst-<32 base32>"   # the ledger's genesis it was made for
//! not_after = 1765000000          # seconds since the Unix epoch
//! ```
//!
//! The profile owns every other setting, and the instance's file sets none
//! of them. The profile's only `[test_instance]` key is `profile`, never
//! the instance's `accounts` or `pass`:
//!
//! ```toml
//! [test_instance]
//! # This configuration is a scratch-instance profile (RFD 0023 U8; J1):
//! # plain `serve` refuses it outright, before anything is read, made or
//! # bound, so it can never start the front door on an ordinary data
//! # directory. Only `true` is accepted.
//! profile = true
//! ```
//!
//! Each is refused where it does not belong. No error quotes a value from the instance's file,
//! and its parser's own message, which quotes the line, is not passed on;
//! its `Debug` holds no hash. Plain `serve` refuses to start while the
//! file exists (U2). The server reads it once, at start, as it reads the
//! configuration: a file rewritten while the server runs takes effect at
//! the next start.

use std::path::{Path, PathBuf};

use downdelving_store::enrolment::{
    DeclaredPass, PROJECT_PASS_CEILING, is_instance_id, is_label, is_pass_hash,
};
use toml::{Table, Value};

use crate::allowlist::is_terms_version;

/// A scratch test instance's own file's name in the data directory (RFD
/// 0023; controller's ruling 2).
pub const TEST_INSTANCE_FILE: &str = "test-instance.toml";

/// The largest instance file read: far more than two accounts and two
/// passes need.
const TEST_INSTANCE_MAX: u64 = 64 * 1024;

/// What the configuration file says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    /// The ledger's second copy, if the ledger is configured.
    pub ledger_second: Option<PathBuf>,
    /// The porter's interface, if it is turned on.
    pub porter: Option<Porter>,
    /// The MCP front door (RFD 0012 W2), if it is turned on.
    pub mcp: Option<Mcp>,
    /// The policy file (RFD 0009 Y1), if one is named.
    pub policy: Option<PathBuf>,
    /// `porter.terms`, the terms version in force, whether or not the
    /// interface is on: a test instance's project accounts are created
    /// with it, and a start under another version is refused (RFD 0023 U1;
    /// controller's ruling 12).
    pub terms: Option<String>,
    /// `test_instance.profile`: this is a scratch-instance profile, which
    /// only `serve --test-instance` may start with (RFD 0023 U8, J1).
    pub test_instance_only: bool,
    /// RFD 0025 K7's setting, `[project_accounts]`, if it is on.
    pub project_accounts: Option<ProjectAccounts>,
    /// The boards' switch, `[boards] on` (RFD 0036 BD8): off unless true.
    pub boards: bool,
    /// `[host] unattended`: the host restarts the server on its own
    /// (Kubernetes), so a start after an unclean end holds until a session
    /// has run `downdelving recover` (RFD 0040 C2; `crate::host`).
    pub unattended: bool,
}

/// RFD 0025 K7's setting, when it is on: the project accounts of a served
/// world, by label (Z17; the project owner's O6), and the lifetime of a pass
/// the server issues them (Z18; his O7), at most RFD 0025 K6.3's seven
/// days, which is fixed in code ([`PROJECT_PASS_CEILING`]). Their passes'
/// hashes are not here: they are in `<data>/project-passes.toml`
/// (`crate::project_passes`; RFD 0022 S6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAccounts {
    /// One to three labels, in the file's order (Z17, RFD 0041).
    pub labels: Vec<String>,
    /// The longest a pass issued at a start may live, in seconds.
    pub lifetime: u64,
}

/// A scratch test instance's own file (RFD 0023 U1, U3): its project
/// accounts by label, and their declared passes. Its `Debug` holds no hash
/// or genesis identifier ([`DeclaredPass`]'s own).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestInstance {
    /// The project accounts' labels, one or two, in the file's order.
    pub accounts: Vec<String>,
    /// The declared passes, at most one per account.
    pub passes: Vec<DeclaredPass>,
}

/// The MCP front door's settings, when it is on (RFD 0012 W2, W5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mcp {
    /// The terms version in force (RFD 0019 M13; RFD 0008 I10), from
    /// `porter.terms`: one version, whichever of the porter's interface and
    /// the door reads it.
    pub terms: String,
}

/// The porter's interface's settings, when it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Porter {
    /// The terms version in force (M13).
    pub terms: String,
}

fn table<'a>(t: &'a Table, key: &str, known: &[&str]) -> Result<Option<&'a Table>, String> {
    let Some(v) = t.get(key) else {
        return Ok(None);
    };
    let inner = v.as_table().ok_or(format!("`{key}` is not a table"))?;
    if let Some(k) = inner.keys().find(|k| !known.contains(&k.as_str())) {
        return Err(format!("`{key}.{k}` is not a setting this server knows"));
    }
    Ok(Some(inner))
}

/// Parses a configuration file's text.
pub fn parse(text: &str) -> Result<Config, String> {
    let t: Table = text
        .parse()
        .map_err(|e| format!("the configuration is not TOML: {e}"))?;
    let mut config = Config::default();
    if let Some(ti) = t.get("test_instance") {
        // Only the profile's mark; the instance's own keys go in its file.
        let ti = ti.as_table().ok_or("`test_instance` is not a table")?;
        if ti.keys().any(|k| k != "profile") {
            return Err(format!(
                "`test_instance`'s accounts and passes are a scratch test instance's own, and go only in <data>/{TEST_INSTANCE_FILE}, never in this configuration (RFD 0023; controller's ruling 2)"
            ));
        }
        match ti.get("profile") {
            Some(Value::Boolean(true)) => config.test_instance_only = true,
            _ => {
                return Err(
                    "`test_instance.profile` may only be true: it marks a scratch-instance profile (RFD 0023 U8)"
                        .into(),
                );
            }
        }
    }
    if let Some(k) = t.keys().find(|k| {
        ![
            "ledger",
            "porter",
            "mcp",
            "policy",
            "test_instance",
            "project_accounts",
            "boards",
            "host",
        ]
        .contains(&k.as_str())
    }) {
        return Err(format!("`{k}` is not a setting this server knows"));
    }
    if let Some(ledger) = table(&t, "ledger", &["second"])? {
        let second = ledger
            .get("second")
            .and_then(Value::as_str)
            .ok_or("`ledger.second` must be a path")?;
        if second.is_empty() {
            return Err("`ledger.second` must be a path".into());
        }
        config.ledger_second = Some(PathBuf::from(second));
    }
    let mut terms = None;
    if let Some(porter) = table(&t, "porter", &["interface", "terms"])? {
        let on = switch(porter, "porter.interface", "interface")?;
        terms = match porter.get("terms") {
            None => None,
            Some(Value::String(v)) if is_terms_version(v) => Some(v.clone()),
            Some(_) => return Err("`porter.terms` must be a terms version, such as \"1\"".into()),
        };
        config.terms.clone_from(&terms);
        if on {
            let terms = terms.clone().ok_or(
                "the porter's interface is on, and `porter.terms` names no terms version (RFD 0019 M13)",
            )?;
            if config.ledger_second.is_none() {
                return Err(
                    "the porter's interface is on, and no ledger is configured (`ledger.second`); it writes to the ledger (RFD 0019 M11, M14)"
                        .into(),
                );
            }
            config.porter = Some(Porter { terms });
        }
    }
    if let Some(policy) = table(&t, "policy", &["file"])? {
        let file = policy
            .get("file")
            .and_then(Value::as_str)
            .filter(|f| !f.is_empty())
            .ok_or("`policy.file` must be a path")?;
        config.policy = Some(PathBuf::from(file));
    }
    if let Some(mcp) = table(&t, "mcp", &["door"])?
        && switch(mcp, "mcp.door", "door")?
    {
        let terms = terms.ok_or(
            "the MCP front door is on, and `porter.terms` names no terms version (RFD 0019 M13; RFD 0008 I10)",
        )?;
        if config.ledger_second.is_none() {
            return Err(
                "the MCP front door is on, and no ledger is configured (`ledger.second`); its passes are replayed from it (RFD 0019 M14)"
                    .into(),
            );
        }
        if config.policy.is_none() {
            return Err(
                "the MCP front door is on, and `policy.file` names no policy; the check would allow nothing (RFD 0009 Y1, Y17)"
                    .into(),
            );
        }
        config.mcp = Some(Mcp { terms });
    }
    if let Some(boards) = table(&t, "boards", &["on"])? {
        config.boards = switch(boards, "boards.on", "on")?;
    }
    if let Some(host) = table(&t, "host", &["unattended"])? {
        config.unattended = switch(host, "host.unattended", "unattended")?;
    }
    config.project_accounts = project_accounts(&t, &config)?;
    Ok(config)
}

/// The words K7's setting is named by in refusals.
const K7: &str = "`[project_accounts] on = true` (RFD 0025 K7)";

/// Parses `[project_accounts]`, RFD 0025 K7's setting, given the rest of
/// the configuration, and refuses it where it cannot stand (see the
/// module's documentation).
fn project_accounts(t: &Table, config: &Config) -> Result<Option<ProjectAccounts>, String> {
    let Some(k7) = table(t, "project_accounts", &["on", "labels", "lifetime_hours"])? else {
        return Ok(None);
    };
    if k7.get("on") != Some(&Value::Boolean(true)) {
        return Err(
            "`project_accounts.on` may only be true: K7's setting is turned off by removing the `[project_accounts]` table (RFD 0025 K7)"
                .into(),
        );
    }
    let labels = match k7.get("labels") {
        Some(Value::Array(a)) if (1..=3).contains(&a.len()) => a,
        _ => {
            return Err(
                "`project_accounts.labels` must list one to three project accounts' labels (RFD 0025 Z17; O6; RFD 0041)"
                    .into(),
            );
        }
    };
    let mut named: Vec<String> = Vec::new();
    for v in labels {
        let label = v
            .as_str()
            .filter(|l| is_label(l))
            .ok_or("a label in `project_accounts.labels` is not one to sixteen lowercase letters and digits, starting with a letter")?;
        if named.iter().any(|l| l == label) {
            return Err("a label is given twice in `project_accounts.labels`".into());
        }
        named.push(label.to_string());
    }
    let most = PROJECT_PASS_CEILING / 3600;
    let lifetime = match k7.get("lifetime_hours") {
        Some(Value::Integer(h)) => u64::try_from(*h).ok().filter(|h| (1..=most).contains(h)),
        _ => None,
    }
    .ok_or(format!(
        "`project_accounts.lifetime_hours` must be a whole number of hours from 1 to {most}, RFD 0025 K6.3's seven days (Z18)"
    ))?;
    // RFD 0022 Q4: never with the porter's interface.
    if config.porter.is_some() {
        return Err(format!(
            "{K7} and `[porter] interface = true` (RFD 0019 M11) are both set; the server does not start with both on (RFD 0022 Q4). Remove one and start again"
        ));
    }
    if config.test_instance_only {
        return Err(format!(
            "{K7} is set in a scratch-instance profile (`[test_instance] profile = true`); a test instance's project accounts are its own file's (RFD 0023 U1; RFD 0022 S6)"
        ));
    }
    if config.ledger_second.is_none() {
        return Err(format!(
            "{K7} is set, and no ledger is configured (`ledger.second`); project accounts and their passes are ledger records (RFD 0025 Z17)"
        ));
    }
    if config.terms.is_none() {
        return Err(format!(
            "{K7} is set, and `porter.terms` names no terms version; project accounts are created with it (RFD 0025 Z17; RFD 0008 I9)"
        ));
    }
    Ok(Some(ProjectAccounts {
        labels: named,
        lifetime: lifetime * 3600,
    }))
}

/// A setting that turns something on: true or false, and false if absent.
fn switch(t: &Table, shown: &str, key: &str) -> Result<bool, String> {
    match t.get(key) {
        None => Ok(false),
        Some(Value::Boolean(on)) => Ok(*on),
        Some(_) => Err(format!("`{shown}` must be true or false")),
    }
}

/// Parses a scratch test instance's own file's text (see the module's
/// documentation). No error quotes a value from it.
pub fn parse_test_instance(text: &str) -> Result<TestInstance, String> {
    // The parser's message quotes the offending line, which may hold a
    // hash: only where it is is kept.
    let t: Table = text.parse().map_err(|e: toml::de::Error| {
        let line = e
            .span()
            .map(|s| text[..s.start.min(text.len())].matches('\n').count() + 1);
        match line {
            Some(n) => format!("the test instance's file is not TOML, or repeats a key (line {n})"),
            None => "the test instance's file is not TOML, or repeats a key".into(),
        }
    })?;
    if let Some(k) = t.keys().find(|k| *k != "test_instance") {
        return Err(
            if ["ledger", "porter", "mcp", "policy"].contains(&k.as_str()) {
                format!(
                    "the test instance's file sets `{k}`, which the profile owns (controller's ruling 2)"
                )
            } else {
                format!("`{k}` is not a setting this server knows")
            },
        );
    }
    if t.get("test_instance")
        .and_then(Value::as_table)
        .is_some_and(|ti| ti.contains_key("profile"))
    {
        return Err(
            "the test instance's file sets `test_instance.profile`, which the profile owns (controller's ruling 2)"
                .into(),
        );
    }
    let ti = table(&t, "test_instance", &["accounts", "pass"])?
        .ok_or("the test instance's file has no `test_instance` table")?;
    let accounts = match ti.get("accounts") {
        Some(Value::Array(a)) if (1..=2).contains(&a.len()) => a,
        _ => {
            return Err(
                "`test_instance.accounts` must list one or two project accounts' labels (RFD 0023 U1)"
                    .into(),
            );
        }
    };
    let mut labels: Vec<String> = Vec::new();
    for v in accounts {
        let label = v
            .as_str()
            .filter(|l| is_label(l))
            .ok_or("a label in `test_instance.accounts` is not one to sixteen lowercase letters and digits, starting with a letter")?;
        if labels.iter().any(|l| l == label) {
            return Err("a label is given twice in `test_instance.accounts`".into());
        }
        labels.push(label.to_string());
    }
    let mut passes: Vec<DeclaredPass> = Vec::new();
    let declared = match ti.get("pass") {
        None => &[][..],
        Some(Value::Array(a)) => &a[..],
        Some(_) => return Err("`test_instance.pass` must be a list of tables".into()),
    };
    for (n, v) in declared.iter().enumerate() {
        let at = format!("`test_instance.pass` number {}", n + 1);
        let p = v.as_table().ok_or(format!("{at} is not a table"))?;
        if let Some(k) = p
            .keys()
            .find(|k| !["label", "hash", "genesis", "not_after"].contains(&k.as_str()))
        {
            return Err(format!("{at}: `{k}` is not a setting this server knows"));
        }
        let label = p
            .get("label")
            .and_then(Value::as_str)
            .filter(|l| is_label(l))
            .ok_or(format!("{at}: its `label` is not a label"))?;
        if !labels.iter().any(|l| l == label) {
            return Err(format!(
                "{at} names an account not declared in `test_instance.accounts`"
            ));
        }
        let hash = p
            .get("hash")
            .and_then(Value::as_str)
            .filter(|h| is_pass_hash(h))
            .ok_or(format!(
                "{at}: its `hash` is not a SHA-256 in 64 lowercase hex digits"
            ))?;
        let genesis = p
            .get("genesis")
            .and_then(Value::as_str)
            .filter(|g| is_instance_id(g))
            .ok_or(format!(
                "{at}: its `genesis` is not an instance identifier (`inst-` and 32 base32 characters)"
            ))?;
        let not_after = match p.get("not_after") {
            Some(Value::Integer(t)) => u64::try_from(*t).ok(),
            _ => None,
        }
        .ok_or(format!(
            "{at}: its `not_after` is not a whole number of seconds since the Unix epoch"
        ))?;
        if passes.iter().any(|q| q.label == label) {
            return Err(format!(
                "{at}: an account has at most one pass declared (RFD 0023 U3.3)"
            ));
        }
        if passes.iter().any(|q| q.hash == hash) {
            return Err(format!("{at}: two declared passes share a hash"));
        }
        passes.push(DeclaredPass {
            label: label.to_string(),
            hash: hash.to_string(),
            genesis: Some(genesis.to_string()),
            issued: None,
            not_after,
        });
    }
    Ok(TestInstance {
        accounts: labels,
        passes,
    })
}

/// Reads a scratch test instance's own file at `path`, or `None` if there
/// is none. It must be a regular file, not a link, with no access for
/// group or others (it is in the data directory, where every file is mode
/// 0600), and no larger than any such file needs; what is read is what was
/// looked at.
pub fn read_test_instance(path: &Path) -> Result<Option<TestInstance>, String> {
    use std::os::unix::fs::MetadataExt;
    // The data directory's owner: the file must be its, as the directory
    // (mode 0700) is the server's.
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let owner = match std::fs::metadata(dir) {
        Ok(m) => m.uid(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot inspect {}: {e}", dir.display())),
    };
    read_test_instance_owned_by(path, owner)
}

/// [`read_test_instance`], with the owner the file must have: the data
/// directory's, as the opened handle's `fstat` gives it.
fn read_test_instance_owned_by(path: &Path, owner: u32) -> Result<Option<TestInstance>, String> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let shown = path.display();
    let looked = match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot inspect {shown}: {e}")),
        Ok(m) if !m.file_type().is_file() => {
            return Err(format!(
                "{shown} is not a regular file; a test instance's own file must be one"
            ));
        }
        Ok(m) => m,
    };
    let mode = looked.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(format!(
            "{shown} is open to group or others (mode {mode:04o}); it must be mode 0600"
        ));
    }
    if looked.len() > TEST_INSTANCE_MAX {
        return Err(format!(
            "{shown} is too large to be a test instance's own file"
        ));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("cannot open {shown}: {e}"))?;
    let opened = file
        .metadata()
        .map_err(|e| format!("cannot inspect {shown}: {e}"))?;
    if (opened.dev(), opened.ino()) != (looked.dev(), looked.ino()) {
        return Err(format!("{shown} changed while it was being opened"));
    }
    if opened.uid() != owner {
        return Err(format!(
            "{shown} is not owned by the data directory's owner; a test instance's own file must be"
        ));
    }
    let mut text = String::new();
    file.take(TEST_INSTANCE_MAX + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("cannot read {shown}: {e}"))?;
    if text.len() as u64 > TEST_INSTANCE_MAX {
        return Err(format!(
            "{shown} is too large to be a test instance's own file"
        ));
    }
    parse_test_instance(&text)
        .map(Some)
        .map_err(|e| format!("{shown}: {e}"))
}

/// Reads and parses the configuration file at `path`.
///
/// A relative path in it (`ledger.second`, `policy.file`) is taken from the
/// directory of the configuration file itself, every link in `path`
/// resolved first, not from wherever the server was started nor from
/// where a link to the file sits: the reviewed scratch-instance profile
/// names its policy beside it (`deploy/scratch-agent.toml`, RFD 0023 U8),
/// and so reads that policy, the one reviewed with it, whichever checkout
/// or directory it is served from and by whatever link it is named.
pub fn read(path: &Path) -> Result<Config, String> {
    let real = std::fs::canonicalize(path)
        .map_err(|e| format!("cannot read the configuration {}: {e}", path.display()))?;
    let text = std::fs::read_to_string(&real)
        .map_err(|e| format!("cannot read the configuration {}: {e}", path.display()))?;
    let mut config = parse(&text).map_err(|e| format!("configuration {}: {e}", path.display()))?;
    let here = real.parent().unwrap_or(Path::new("/"));
    for p in [&mut config.ledger_second, &mut config.policy]
        .into_iter()
        .flatten()
    {
        if p.is_relative() {
            *p = here.join(&*p);
        }
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_on_unless_set() {
        assert_eq!(parse("").unwrap(), Config::default());
        assert_eq!(
            parse("[porter]\nterms = \"1\"\n").unwrap(),
            Config {
                terms: Some("1".into()),
                ..Config::default()
            }
        );
        let off =
            parse("[ledger]\nsecond = \"/s/ledger\"\n[porter]\ninterface = false\nterms = \"1\"\n")
                .unwrap();
        assert_eq!(off.porter, None);
        assert_eq!(off.ledger_second, Some(PathBuf::from("/s/ledger")));
    }

    #[test]
    fn the_interface_is_on_when_set() {
        let on =
            parse("[ledger]\nsecond = \"/s/ledger\"\n[porter]\ninterface = true\nterms = \"1\"\n")
                .unwrap();
        assert_eq!(on.porter, Some(Porter { terms: "1".into() }));
    }

    #[test]
    fn the_interface_needs_the_ledger_and_the_terms_version() {
        assert!(
            parse("[porter]\ninterface = true\nterms = \"1\"\n")
                .unwrap_err()
                .contains("no ledger")
        );
        assert!(
            parse("[ledger]\nsecond = \"/s\"\n[porter]\ninterface = true\n")
                .unwrap_err()
                .contains("terms")
        );
    }

    const DOOR_ON: &str = "[ledger]\nsecond = \"/s/ledger\"\n[porter]\nterms = \"1\"\n\
                           [policy]\nfile = \"/p/policy\"\n[mcp]\ndoor = true\n";

    /// RFD 0012 W2: the front door is off unless set, and needs the ledger,
    /// the terms version and the policy.
    #[test]
    fn the_front_door_is_off_unless_set() {
        assert_eq!(parse("").unwrap().mcp, None);
        assert_eq!(parse("[mcp]\n").unwrap().mcp, None);
        assert_eq!(parse("[mcp]\ndoor = false\n").unwrap().mcp, None);
        let on = parse(DOOR_ON).unwrap();
        assert_eq!(on.mcp, Some(Mcp { terms: "1".into() }));
        assert_eq!(on.policy, Some(PathBuf::from("/p/policy")));
        // The porter's interface stays off: the door does not turn it on.
        assert_eq!(on.porter, None);
    }

    /// The `[table] key = true` that a setting `doors` prints names, as
    /// TOML (RFD 0011 Z5; RFD 0022 S2).
    fn printed_setting_as_toml(setting: &str) -> String {
        let (named, rest) = setting
            .split_once(", ")
            .expect("a printed setting names `[table] key = true`, then where it is read");
        assert_eq!(rest, "in the configuration read at start", "{setting}");
        let (table, key) = named
            .strip_prefix('[')
            .and_then(|s| s.split_once("] "))
            .expect("a printed setting starts with `[table] `");
        format!("[{table}]\n{key}\n")
    }

    /// What `doors` prints as a door's or an interface's `setting` is a key
    /// this parser reads, and turns that door or interface on: a renamed key
    /// would otherwise leave `doors` printing a setting that does not exist.
    #[test]
    fn the_settings_doors_prints_are_the_ones_this_parser_reads() {
        let base = "[ledger]\nsecond = \"/s/ledger\"\n[policy]\nfile = \"/p/policy\"\n";
        let porter_terms = "[porter]\nterms = \"1\"\n";

        let mcp = printed_setting_as_toml(crate::doors::MCP_SETTING);
        assert_eq!(mcp, "[mcp]\ndoor = true\n");
        assert_eq!(parse(&format!("{base}{porter_terms}")).unwrap().mcp, None);
        let on = parse(&format!("{base}{porter_terms}{mcp}")).unwrap();
        assert_eq!(on.mcp, Some(Mcp { terms: "1".into() }));

        let porter = printed_setting_as_toml(crate::doors::PORTER_INTERFACE.setting);
        assert_eq!(porter, "[porter]\ninterface = true\n");
        let on = parse(&format!("{base}{porter}terms = \"1\"\n")).unwrap();
        assert_eq!(on.porter, Some(Porter { terms: "1".into() }));
    }

    #[test]
    fn the_front_door_needs_the_ledger_the_terms_version_and_the_policy() {
        for (drop, says) in [
            ("[ledger]\nsecond = \"/s/ledger\"\n", "no ledger"),
            ("[porter]\nterms = \"1\"\n", "terms"),
            ("[policy]\nfile = \"/p/policy\"\n", "policy"),
        ] {
            let text = DOOR_ON.replace(drop, "");
            let e = parse(&text).unwrap_err();
            assert!(e.contains("front door is on") && e.contains(says), "{e}");
        }
    }

    #[test]
    fn anything_unknown_or_malformed_is_refused() {
        for bad in [
            "x = 1",
            "[porter]\nsocket = \"/tmp/x\"\n",
            "[ledger]\nprimary = \"/x\"\n",
            "[ledger]\nsecond = 3\n",
            "[ledger]\nsecond = \"\"\n",
            "[porter]\ninterface = \"yes\"\n",
            "[porter]\nterms = \"../x\"\n",
            "[porter]\nterms = 1\n",
            "porter = 1",
            "not toml [",
            "[mcp]\ndoor = \"yes\"\n",
            "[mcp]\nsocket = \"/tmp/x\"\n",
            "[mcp]\nlisten = \"127.0.0.1:80\"\n",
            "mcp = true",
            "[policy]\nfile = \"\"\n",
            "[policy]\nfile = 3\n",
            "[policy]\npath = \"/p\"\n",
            "[host]\nunattended = \"yes\"\n",
            "[host]\nrestart = true\n",
            "host = true",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unattended_is_off_unless_set() {
        // RFD 0040 C2: the hold after an unclean end (`crate::host`).
        assert!(!parse("").unwrap().unattended);
        assert!(!parse("[host]\n").unwrap().unattended);
        assert!(!parse("[host]\nunattended = false\n").unwrap().unattended);
        assert!(parse("[host]\nunattended = true\n").unwrap().unattended);
    }

    // --- RFD 0025 K7, Z17, Z18; RFD 0022 Q4, S5, S6: `[project_accounts]` ---

    const K7_ON: &str =
        "[project_accounts]\non = true\nlabels = [\"a\", \"b\"]\nlifetime_hours = 24\n";
    const SERVED: &str = "[ledger]\nsecond = \"/s/ledger\"\n[porter]\nterms = \"1\"\n";

    #[test]
    fn k7_is_off_unless_set() {
        assert_eq!(parse("").unwrap().project_accounts, None);
        assert_eq!(parse(SERVED).unwrap().project_accounts, None);
        assert_eq!(parse(DOOR_ON).unwrap().project_accounts, None);
    }

    #[test]
    fn k7_on_names_its_labels_and_lifetime() {
        let c = parse(&format!("{SERVED}{K7_ON}")).unwrap();
        assert_eq!(
            c.project_accounts,
            Some(ProjectAccounts {
                labels: vec!["a".into(), "b".into()],
                lifetime: 24 * 3600,
            })
        );
        // With the door, as his world's file and the rehearsal profile have
        // it; the interface stays off.
        let c = parse(&format!("{DOOR_ON}{K7_ON}")).unwrap();
        assert!(c.project_accounts.is_some() && c.mcp.is_some());
        assert_eq!(c.porter, None);
        // One label; the lifetime's bounds, 1 hour and K6.3's 7 days.
        for (labels, hours) in [
            ("[\"a\"]", 1),
            ("[\"b\"]", 168),
            ("[\"a\", \"b\"]", 24),
            ("[\"a\", \"b\", \"c\"]", 24),
        ] {
            let text = format!(
                "{SERVED}[project_accounts]\non = true\nlabels = {labels}\nlifetime_hours = {hours}\n"
            );
            let k = parse(&text).unwrap().project_accounts.unwrap();
            assert_eq!(k.lifetime, hours * 3600, "{text}");
        }
    }

    /// RFD 0022 Q4: the server does not start with K7 and the porter's
    /// interface both on; the message names both settings.
    #[test]
    fn k7_with_the_interface_is_refused_naming_both() {
        let text = format!(
            "[ledger]\nsecond = \"/s/ledger\"\n[porter]\ninterface = true\nterms = \"1\"\n{K7_ON}"
        );
        let e = parse(&text).unwrap_err();
        assert!(e.contains("[project_accounts] on = true"), "{e}");
        assert!(e.contains("[porter] interface = true"), "{e}");
        assert!(e.contains("Q4"), "{e}");
        // Whatever the order of the tables.
        let text = format!(
            "{K7_ON}[porter]\nterms = \"1\"\ninterface = true\n[ledger]\nsecond = \"/s/ledger\"\n"
        );
        let e = parse(&text).unwrap_err();
        assert!(e.contains("[porter] interface = true"), "{e}");
        // `interface = false` is off.
        let text = format!("{SERVED}interface = false\n{K7_ON}");
        assert!(parse(&text).is_ok());
    }

    #[test]
    fn k7_needs_the_ledger_and_the_terms_version_and_no_profile() {
        let e = parse(&format!("[porter]\nterms = \"1\"\n{K7_ON}")).unwrap_err();
        assert!(e.contains("no ledger"), "{e}");
        let e = parse(&format!("[ledger]\nsecond = \"/s/ledger\"\n{K7_ON}")).unwrap_err();
        assert!(e.contains("terms"), "{e}");
        let e = parse(&format!("{SERVED}{K7_ON}[test_instance]\nprofile = true\n")).unwrap_err();
        assert!(e.contains("scratch-instance profile"), "{e}");
        assert!(e.contains("[project_accounts]"), "{e}");
    }

    #[test]
    fn a_malformed_k7_setting_is_refused() {
        for (bad, says) in [
            (
                "on = false\nlabels = [\"a\"]\nlifetime_hours = 24\n",
                "may only be true",
            ),
            (
                "labels = [\"a\"]\nlifetime_hours = 24\n",
                "may only be true",
            ),
            (
                "on = \"yes\"\nlabels = [\"a\"]\nlifetime_hours = 24\n",
                "may only be true",
            ),
            ("on = true\nlifetime_hours = 24\n", "labels"),
            ("on = true\nlabels = []\nlifetime_hours = 24\n", "labels"),
            (
                "on = true\nlabels = [\"a\", \"b\", \"c\", \"d\"]\nlifetime_hours = 24\n",
                "labels",
            ),
            (
                "on = true\nlabels = [\"a\", \"a\"]\nlifetime_hours = 24\n",
                "twice",
            ),
            (
                "on = true\nlabels = [\"A\"]\nlifetime_hours = 24\n",
                "label",
            ),
            ("on = true\nlabels = [1]\nlifetime_hours = 24\n", "label"),
            ("on = true\nlabels = \"a\"\nlifetime_hours = 24\n", "labels"),
            ("on = true\nlabels = [\"a\"]\n", "lifetime_hours"),
            (
                "on = true\nlabels = [\"a\"]\nlifetime_hours = 0\n",
                "lifetime_hours",
            ),
            (
                "on = true\nlabels = [\"a\"]\nlifetime_hours = 169\n",
                "lifetime_hours",
            ),
            (
                "on = true\nlabels = [\"a\"]\nlifetime_hours = -1\n",
                "lifetime_hours",
            ),
            (
                "on = true\nlabels = [\"a\"]\nlifetime_hours = 1.5\n",
                "lifetime_hours",
            ),
            (
                "on = true\nlabels = [\"a\"]\nlifetime_hours = \"24\"\n",
                "lifetime_hours",
            ),
            // Unknown keys, a DID first among them; a hash or pass too.
            (
                "on = true\nlabels = [\"a\"]\nlifetime_hours = 24\ndid = \"did:plc:abcdefghijklmnopqrstuvwx\"\n",
                "`project_accounts.did` is not a setting",
            ),
            (
                "on = true\nlabels = [\"a\"]\nlifetime_hours = 24\nhash = \"00\"\n",
                "not a setting",
            ),
            (
                "on = true\nlabels = [\"a\"]\nlifetime_hours = 24\n[[project_accounts.pass]]\nlabel = \"a\"\n",
                "not a setting",
            ),
        ] {
            let text = format!("{SERVED}[project_accounts]\n{bad}");
            let e = parse(&text).unwrap_err();
            assert!(e.contains(says), "{e} (for {bad})");
            assert!(!e.contains("did:plc:"), "{e}");
        }
        assert!(parse(&format!("{SERVED}project_accounts = true\n")).is_err());
    }

    /// What `doors` prints as the front row's `project_accounts` is the key
    /// this parser reads as K7's setting (RFD 0022 S2).
    #[test]
    fn the_k7_setting_doors_prints_is_the_one_this_parser_reads() {
        let k7 = printed_setting_as_toml(crate::doors::PROJECT_ACCOUNTS_SETTING);
        assert_eq!(k7, "[project_accounts]\non = true\n");
        let text = format!("{SERVED}{k7}labels = [\"a\"]\nlifetime_hours = 24\n");
        assert!(parse(&text).unwrap().project_accounts.is_some());
    }

    // --- RFD 0023: the test instance's own file (controller's ruling 2) ---

    const GENESIS: &str = "inst-abcdefghijklmnopqrstuvwxyz234567";
    const HASH_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const HASH_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    fn pass(label: &str, hash: &str) -> String {
        format!(
            "[[test_instance.pass]]\nlabel = \"{label}\"\nhash = \"{hash}\"\ngenesis = \"{GENESIS}\"\nnot_after = 1765000000\n"
        )
    }

    fn instance(accounts: &str, passes: &[String]) -> String {
        format!(
            "[test_instance]\naccounts = {accounts}\n{}",
            passes.join("")
        )
    }

    #[test]
    fn the_test_instance_file_parses() {
        let t = parse_test_instance(&instance(
            r#"["a", "b"]"#,
            &[pass("a", HASH_A), pass("b", HASH_B)],
        ))
        .unwrap();
        assert_eq!(t.accounts, ["a", "b"]);
        assert_eq!(
            t.passes,
            vec![
                DeclaredPass {
                    label: "a".into(),
                    hash: HASH_A.into(),
                    genesis: Some(GENESIS.into()),
                    issued: None,
                    not_after: 1_765_000_000,
                },
                DeclaredPass {
                    label: "b".into(),
                    hash: HASH_B.into(),
                    genesis: Some(GENESIS.into()),
                    issued: None,
                    not_after: 1_765_000_000,
                },
            ]
        );
        // Accounts with no pass yet, as before the script's first `issue`.
        let t = parse_test_instance(&instance(r#"["a"]"#, &[])).unwrap();
        assert_eq!(t.accounts, ["a"]);
        assert!(t.passes.is_empty());
    }

    #[test]
    fn a_malformed_test_instance_file_is_refused_without_quoting_it() {
        let ok = pass("a", HASH_A);
        let cases: Vec<(String, &str)> =
            vec![
            // Accounts: one or two labels, in their form, each once.
            (instance("[]", &[]), "accounts"),
            (instance(r#"["a", "b", "c"]"#, &[]), "accounts"),
            (instance("2", &[]), "accounts"),
            (instance("2.0", &[]), "accounts"),
            (instance(r#"["a", "a"]"#, &[]), "twice"),
            (instance(r#"["A"]"#, &[]), "label"),
            (instance(r#"["\u0430"]"#, &[]), "label"),
            (instance(r#"["a1234567890123456"]"#, &[]), "label"),
            (instance("[1]", &[]), "label"),
            ("[test_instance]\n".into(), "accounts"),
            // Passes: each field in its form; each label and hash once; for
            // a declared account.
            (
                instance(r#"["a"]"#, &[ok.replace(HASH_A, &HASH_A[1..])]),
                "hash",
            ),
            (
                instance(r#"["a"]"#, &[ok.replace(HASH_A, &HASH_A.to_uppercase())]),
                "hash",
            ),
            (
                instance(r#"["a"]"#, &[ok.replace(GENESIS, "inst-1")]),
                "genesis",
            ),
            (
                instance(r#"["a"]"#, &[ok.replace("1765000000", "-1")]),
                "not_after",
            ),
            (
                instance(r#"["a"]"#, &[ok.replace("1765000000", "1.5")]),
                "not_after",
            ),
            (
                instance(r#"["a"]"#, &[ok.replace("1765000000", "\"1765000000\"")]),
                "not_after",
            ),
            (
                instance(
                    r#"["a"]"#,
                    &[ok.replace(&format!("genesis = \"{GENESIS}\"\n"), "")],
                ),
                "genesis",
            ),
            (instance(r#"["a"]"#, &[ok.clone(), ok.clone()]), "one pass"),
            (
                instance(r#"["a", "b"]"#, &[ok.clone(), pass("b", HASH_A)]),
                "share a hash",
            ),
            (instance(r#"["b"]"#, std::slice::from_ref(&ok)), "not declared"),
            // Unknown keys, a DID first among them (RFD 0023 J2, J6).
            (
                instance(
                    r#"["a"]"#,
                    &[format!("{ok}did = \"did:plc:abcdefghijklmnopqrstuvwx\"\n")],
                ),
                "not a setting",
            ),
            (
                "[test_instance]\naccounts = [\"a\"]\ndid = \"did:plc:abcdefghijklmnopqrstuvwx\"\n"
                    .into(),
                "not a setting",
            ),
            (
                format!(
                    "did = \"did:plc:abcdefghijklmnopqrstuvwx\"\n{}",
                    instance(r#"["a"]"#, &[])
                ),
                "not a setting",
            ),
            (
                instance(r#"["a"]"#, &[format!("{ok}account = \"acct-x\"\n")]),
                "not a setting",
            ),
            // The profile's settings (ruling 2).
            (
                format!(
                    "{}[ledger]\nsecond = \"/s/ledger\"\n",
                    instance(r#"["a"]"#, &[])
                ),
                "profile",
            ),
            (
                format!("{}[mcp]\ndoor = true\n", instance(r#"["a"]"#, &[])),
                "profile",
            ),
            (
                format!("[porter]\nterms = \"1\"\n{}", instance(r#"["a"]"#, &[])),
                "profile",
            ),
            // Not TOML, or a key given twice; the parser's own message,
            // which quotes the line, is not passed on.
            (
                format!(
                    "{}hash = \"{HASH_A}\"\n",
                    instance(r#"["a"]"#, std::slice::from_ref(&ok))
                ),
                "TOML",
            ),
            (format!("{ok}{HASH_A}"), "TOML"),
            ("".into(), "test_instance"),
        ];
        for (text, says) in cases {
            let e = parse_test_instance(&text)
                .err()
                .unwrap_or_else(|| panic!("must refuse: {text}"));
            assert!(e.contains(says), "{e} (for {text})");
            for value in [
                HASH_A,
                HASH_B,
                &HASH_A[..16],
                &HASH_A[1..17],
                GENESIS,
                "did:plc:",
            ] {
                assert!(!e.contains(value), "{e}");
            }
        }
    }

    #[test]
    fn the_test_instance_s_debug_holds_no_hash() {
        let t = parse_test_instance(&instance(
            r#"["a", "b"]"#,
            &[pass("a", HASH_A), pass("b", HASH_B)],
        ))
        .unwrap();
        let shown = format!("{t:?}");
        for value in [HASH_A, HASH_B, GENESIS] {
            assert!(!shown.contains(value), "{shown}");
        }
    }

    #[test]
    fn the_profile_owns_everything_but_the_test_instance() {
        // `[test_instance]` is the instance's own file's, never the
        // profile's: the configuration refuses it by name.
        let e = parse(&instance(r#"["a"]"#, &[])).unwrap_err();
        assert!(e.contains("test-instance.toml"), "{e}");
        // The terms version is read whether or not the interface is on, as
        // project accounts are created with it (ruling 12).
        assert_eq!(
            parse("[porter]\nterms = \"1\"\n").unwrap().terms.as_deref(),
            Some("1")
        );
        assert_eq!(parse(DOOR_ON).unwrap().terms.as_deref(), Some("1"));
        assert_eq!(parse("").unwrap().terms, None);
    }

    #[test]
    fn the_test_instance_file_is_read_only_as_a_private_regular_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "dd-config-ti-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test-instance.toml");
        assert_eq!(read_test_instance(&path).unwrap(), None);
        let text = instance(r#"["a"]"#, &[pass("a", HASH_A)]);
        std::fs::write(&path, &text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_test_instance(&path).unwrap().unwrap().accounts, ["a"]);
        // Readable by others.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(read_test_instance(&path).unwrap_err().contains("0640"));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        // A link, even to a good file; a directory.
        let link = dir.join("link.toml");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(
            read_test_instance(&link)
                .unwrap_err()
                .contains("regular file")
        );
        let sub = dir.join("sub.toml");
        std::fs::create_dir(&sub).unwrap();
        assert!(
            read_test_instance(&sub)
                .unwrap_err()
                .contains("regular file")
        );
        // Owned by someone other than the data directory's owner. Making
        // such a file needs root, so the owner expected is changed instead.
        use std::os::unix::fs::MetadataExt;
        let uid = std::fs::metadata(&path).unwrap().uid();
        assert!(read_test_instance_owned_by(&path, uid).unwrap().is_some());
        assert!(
            read_test_instance_owned_by(&path, uid.wrapping_add(1))
                .unwrap_err()
                .contains("not owned by the data directory's owner")
        );
        // Too large to be one.
        std::fs::write(&path, " ".repeat(70_000) + &text).unwrap();
        assert!(read_test_instance(&path).unwrap_err().contains("large"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- RFD 0023 U8: the reviewed scratch-instance profile ----------------

    fn deploy() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy")
    }

    /// U8, 0012 W2, 0019 M11: the profile turns the front door on and
    /// nothing else; the porter's interface is off; the ledger's second
    /// copies' root is his answer to O3; the terms version is set; and its
    /// policy resolves to the file beside it in the repository, whichever
    /// directory the server starts in.
    #[test]
    fn the_profile_turns_on_the_front_door_and_nothing_else() {
        let path = deploy().join("scratch-agent.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let config = read(&path).unwrap();
        assert_eq!(config.mcp, Some(Mcp { terms: "1".into() }));
        assert_eq!(config.porter, None);
        assert_eq!(config.terms.as_deref(), Some("1"));
        assert_eq!(
            config.ledger_second,
            Some(PathBuf::from("/Volumes/dd-agent-ledger"))
        );
        let policy = config.policy.unwrap();
        assert_eq!(
            policy,
            std::fs::canonicalize(deploy().join("scratch-agent.policy")).unwrap()
        );
        assert!(policy.is_file());
        // Exactly these tables and keys: no `interface` (off by its
        // absence), no `[test_instance]` key but the profile's mark, no
        // allowlist.
        let t: Table = text.parse().unwrap();
        let mut keys: Vec<String> = t
            .iter()
            .flat_map(|(k, v)| {
                v.as_table()
                    .unwrap()
                    .keys()
                    .map(move |inner| format!("{k}.{inner}"))
            })
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "ledger.second",
                "mcp.door",
                "policy.file",
                "porter.terms",
                "test_instance.profile"
            ]
        );
        // Marked as a profile, which plain `serve` refuses (J1).
        assert!(config.test_instance_only);
    }

    /// His world on Goldentooth, `deploy/goldentooth-world.toml` (RFD 0040
    /// C2): the front door, K7's setting (`a`, `b` and `c`, RFD 0041; 24 hours), the boards
    /// and `[host] unattended` on; the porter's interface off by its
    /// absence; the second copy on the SD card's mount; the policy beside it
    /// and the same lines as the scratch profile's.
    #[test]
    fn his_goldentooth_world_turns_on_the_door_k7_boards_and_the_hold() {
        let path = deploy().join("goldentooth-world.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let config = read(&path).unwrap();
        assert_eq!(config.mcp, Some(Mcp { terms: "1".into() }));
        assert_eq!(
            config.project_accounts,
            Some(ProjectAccounts {
                labels: vec!["a".into(), "b".into(), "c".into()],
                lifetime: 24 * 3600,
            })
        );
        assert!(config.boards && config.unattended);
        assert_eq!(config.porter, None);
        assert!(!config.test_instance_only);
        assert_eq!(config.ledger_second, Some(PathBuf::from("/second/ledger")));
        let policy = config.policy.unwrap();
        assert_eq!(
            policy,
            std::fs::canonicalize(deploy().join("goldentooth-world.policy")).unwrap()
        );
        let lines = |p: &Path| -> Vec<String> {
            std::fs::read_to_string(p)
                .unwrap()
                .lines()
                .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
                .map(String::from)
                .collect()
        };
        assert_eq!(
            lines(&policy),
            lines(&deploy().join("scratch-agent.policy"))
        );
        let t: Table = text.parse().unwrap();
        let mut keys: Vec<String> = t
            .iter()
            .flat_map(|(k, v)| {
                v.as_table()
                    .unwrap()
                    .keys()
                    .map(move |inner| format!("{k}.{inner}"))
            })
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "boards.on",
                "host.unattended",
                "ledger.second",
                "mcp.door",
                "policy.file",
                "porter.terms",
                "project_accounts.labels",
                "project_accounts.lifetime_hours",
                "project_accounts.on",
            ]
        );
    }

    /// RFD 0022 S7.2 phase two, Ambiguity 17: the rehearsal profile,
    /// `deploy/rehearsal.toml`, is plain `serve`'s served-world profile. It
    /// turns on the front door and K7's setting, labels `a` and `b` with a
    /// 24-hour lifetime, and nothing else: the porter's interface is off by
    /// its absence (Q4), it is no scratch-instance profile, its second copy
    /// is on the agent-only image (RFD 0023 O3), and its policy is the
    /// scratch profile's, beside it.
    #[test]
    fn the_rehearsal_profile_turns_on_the_door_and_k7_and_not_the_interface() {
        let path = deploy().join("rehearsal.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let config = read(&path).unwrap();
        assert_eq!(config.mcp, Some(Mcp { terms: "1".into() }));
        assert_eq!(
            config.project_accounts,
            Some(ProjectAccounts {
                labels: vec!["a".into(), "b".into()],
                lifetime: 24 * 3600,
            })
        );
        assert_eq!(config.porter, None);
        assert_eq!(config.terms.as_deref(), Some("1"));
        assert!(!config.test_instance_only);
        assert_eq!(
            config.ledger_second,
            Some(PathBuf::from("/Volumes/dd-agent-ledger/rehearsal/ledger"))
        );
        assert_eq!(
            config.policy.unwrap(),
            std::fs::canonicalize(deploy().join("scratch-agent.policy")).unwrap()
        );
        // Exactly these tables and keys: no `interface`, no
        // `[test_instance]`, no allowlist, no DID.
        let t: Table = text.parse().unwrap();
        let mut keys: Vec<String> = t
            .iter()
            .flat_map(|(k, v)| {
                v.as_table()
                    .unwrap()
                    .keys()
                    .map(move |inner| format!("{k}.{inner}"))
            })
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "ledger.second",
                "mcp.door",
                "policy.file",
                "porter.terms",
                "project_accounts.labels",
                "project_accounts.lifetime_hours",
                "project_accounts.on",
            ]
        );
        assert!(!text.contains("did:"));
        // Its header says what it is for, and what it is not.
        let header: String = text
            .lines()
            .take_while(|l| l.starts_with('#') || l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(header.contains("S7.2"), "{header}");
        assert!(header.contains("S5"), "{header}");
    }

    /// RFD 0023 U8, J1: `test_instance.profile` marks a scratch-instance
    /// profile; it may only be true, and the instance's own keys still
    /// never go in the configuration, nor the profile's in the instance's
    /// file (ruling 2).
    #[test]
    fn the_profile_mark_is_the_configuration_s_only_test_instance_key() {
        assert!(!parse("").unwrap().test_instance_only);
        assert!(
            parse("[test_instance]\nprofile = true\n")
                .unwrap()
                .test_instance_only
        );
        for bad in [
            "[test_instance]\nprofile = false\n",
            "[test_instance]\nprofile = \"yes\"\n",
            "[test_instance]\n",
            "test_instance = true\n",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let e = parse("[test_instance]\nprofile = true\naccounts = [\"a\"]\n").unwrap_err();
        assert!(e.contains("test-instance.toml"), "{e}");
        let e = parse_test_instance(&format!("{}profile = true\n", instance(r#"["a"]"#, &[])))
            .unwrap_err();
        assert!(e.contains("profile owns"), "{e}");
    }

    /// U6: the profile's policy grants the base set's two `play` lines and
    /// RFD 0032's `talk` line, and nothing more: the reviewed fixture's
    /// content, RFD 0036's six board tools under `talk` with `chat`.
    #[test]
    fn the_profile_s_policy_is_the_base_set_s_play_lines() {
        use downdelving_core::policy::Policy;
        let policy = Policy::load(&deploy().join("scratch-agent.policy")).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/tests/fixture/policy");
        let fixture = std::fs::read_to_string(fixture).unwrap();
        assert_eq!(policy, Policy::parse(&fixture).unwrap());
        assert_eq!(
            policy,
            Policy::parse(
                "commands play look go attach detach say examine mark keepsakes wait\n\
                 commands talk chat board read post comment vote withdraw\n\
                 base play character own\n\
                 base play character free\n\
                 base talk account own\n"
            )
            .unwrap()
        );
    }

    /// RFD 0036 BD8: the boards are off unless `[boards] on = true`; only
    /// a boolean is taken, and no other key.
    #[test]
    fn the_boards_are_off_unless_set() {
        assert!(!parse("").unwrap().boards);
        assert!(!parse("[boards]\n").unwrap().boards);
        assert!(!parse("[boards]\non = false\n").unwrap().boards);
        assert!(parse("[boards]\non = true\n").unwrap().boards);
        for bad in [
            "[boards]\non = \"yes\"\n",
            "[boards]\non = 1\n",
            "[boards]\nopen = true\n",
            "boards = true\n",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_relative_path_is_taken_from_the_configuration_s_directory() {
        let dir = std::env::temp_dir().join(format!(
            "dd-config-rel-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let path = dir.join("sub/c.toml");
        std::fs::write(
            &path,
            "[ledger]\nsecond = \"../second\"\n[policy]\nfile = \"p\"\n",
        )
        .unwrap();
        let config = read(&path).unwrap();
        let dir = std::fs::canonicalize(&dir).unwrap();
        assert_eq!(config.ledger_second, Some(dir.join("sub/../second")));
        assert_eq!(config.policy, Some(dir.join("sub/p")));
        // Named by a link elsewhere, the file's own directory still
        // decides, not the link's (the review of #51, N1).
        std::fs::create_dir(dir.join("elsewhere")).unwrap();
        let link = dir.join("elsewhere/c.toml");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(read(&link).unwrap().policy, Some(dir.join("sub/p")));
        // An absolute path is kept as it is.
        std::fs::write(&path, "[policy]\nfile = \"/p/policy\"\n").unwrap();
        assert_eq!(
            read(&path).unwrap().policy,
            Some(PathBuf::from("/p/policy"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
