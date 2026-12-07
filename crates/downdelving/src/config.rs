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
//! ```
//!
//! Every key not shown is an error, as is the interface on without the
//! ledger or the terms version: the server does not start.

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
        .find(|k| !["ledger", "porter"].contains(&k.as_str()))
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
    if let Some(porter) = table(&t, "porter", &["interface", "terms"])? {
        let on = match porter.get("interface") {
            None => false,
            Some(Value::Boolean(on)) => *on,
            Some(_) => return Err("`porter.interface` must be true or false".into()),
        };
        let terms = match porter.get("terms") {
            None => None,
            Some(Value::String(v)) if is_terms_version(v) => Some(v.clone()),
            Some(_) => return Err("`porter.terms` must be a terms version, such as \"1\"".into()),
        };
        if on {
            let terms = terms.ok_or(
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
    Ok(config)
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
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
