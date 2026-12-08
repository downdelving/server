//! `serve`'s configuration file, read once at start (`serve --config
//! <file>`).
//!
//! This is RFD 0011 Z1's "configuration read at start, which states what the
//! server is": settings, and no operation on live state or records. The file
//! a deployment uses belongs to `server`'s reviewed deployment files (RFD
//! 0008 I18); none exists yet, and the first one's path is added to
//! `.github/CODEOWNERS` in the pull request that adds it. Without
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
//! [policy]
//! # The policy (RFD 0009 Y1): the file that lists the commands under each
//! # act and the base set's lines, in the form `downdelving_core::policy`
//! # reads. Read once at start; a policy that cannot be read, or is
//! # malformed, keeps the server shut, since the check would allow nothing
//! # (Y17, item 4). Only the front door's sessions are checked against it.
//! file = "/etc/downdelving/policy"
//! ```
//!
//! Every key not shown is an error, as is the interface on without the
//! ledger or the terms version, and the front door on without the ledger,
//! the terms version or the policy: the server does not start.

use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::allowlist::is_terms_version;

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
    if let Some(k) = t
        .keys()
        .find(|k| !["ledger", "porter", "mcp", "policy"].contains(&k.as_str()))
    {
        return Err(format!("`{k}` is not a setting this server knows"));
    }
    let mut config = Config::default();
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
    Ok(config)
}

/// A setting that turns something on: true or false, and false if absent.
fn switch(t: &Table, shown: &str, key: &str) -> Result<bool, String> {
    match t.get(key) {
        None => Ok(false),
        Some(Value::Boolean(on)) => Ok(*on),
        Some(_) => Err(format!("`{shown}` must be true or false")),
    }
}

/// Reads and parses the configuration file at `path`.
pub fn read(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read the configuration {}: {e}", path.display()))?;
    parse(&text).map_err(|e| format!("configuration {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_on_unless_set() {
        assert_eq!(parse("").unwrap(), Config::default());
        assert_eq!(
            parse("[porter]\nterms = \"1\"\n").unwrap(),
            Config::default()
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
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
