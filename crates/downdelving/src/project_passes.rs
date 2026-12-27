//! A served world's pass file, `<data>/project-passes.toml` (RFD 0022 S6,
//! carrying out RFD 0025 Z18): the hash, `issued` time and `not_after` of
//! each project account's pass, by label. The reviewed script writes it; the server
//! reads it once, at start, and only while RFD 0025 K7's setting,
//! `[project_accounts]`, is on (`crate::config`). With K7 off it is never
//! opened, whatever it holds: a malformed one does not stop the start.
//!
//! ```toml
//! [[pass]]
//! label = "a"                 # in `project_accounts.labels`; one per label
//! hash = "<64 lowercase hex>" # the pass's SHA-256, never the pass (J3)
//! issued = 1764913600         # when it was made, seconds since the epoch
//! not_after = 1765000000      # seconds since the Unix epoch
//! ```
//!
//! `not_after` is held to `issued`, not to the server's clock: no earlier,
//! and no more than K7's lifetime later (`Enrolment::check_project_passes`;
//! the controller's ruling superseding the skew rulings for project
//! passes). A pass with no `issued` time is refused by a fixed message:
//! every pass `scripts/project-pass world-issue` writes has one, and none
//! was issued before it did.
//!
//! It is refused, and the server stays shut, unless it is a regular file,
//! not a link, mode 0600, owned by the data directory's owner (the server's
//! user, whose directory is mode 0700), at most [`MAX_LEN`] bytes, and holds
//! only these keys, each in its form: any other key is refused, by name if
//! it is a DID, a genesis or an account and by its line otherwise, never
//! quoted, since a key too could be a pass or a hash. A file with another
//! hard link is refused. A label given twice and a hash given twice are
//! refused too, and so is a label not in `project_accounts.labels` that no
//! project account in the ledger has. A declaration for a label removed
//! from `project_accounts.labels`, whose project account the ledger holds,
//! is checked in its form and then set aside, so that account's pass is
//! revoked and the start goes on (RFD 0025 Z17; see [`parse`]). It is opened without
//! following a link and without blocking, and what is read is checked
//! against what was looked at, so neither a link nor a FIFO put in its place
//! after the look is read. No error quotes a value from it, and the TOML
//! parser's own message, which quotes the line, is not passed on;
//! [`DeclaredPass`]'s `Debug` holds no hash.
//!
//! A file that is absent declares nothing, so every project pass is revoked
//! at that start (RFD 0025 Z17; ruling 10). The checks against the ledger
//! (revoked, expired, over-long, another account's) are
//! `Enrolment::check_project_passes`'s, by the server's clock.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use downdelving_content::nofollow;
use downdelving_store::enrolment::{
    DeclaredPass, Enrolment, ProjectAccount, is_label, is_pass_hash,
};
use toml::{Table, Value};

use crate::config::ProjectAccounts;

/// The pass file's name in the data directory (RFD 0022 S6).
pub const PROJECT_PASSES_FILE: &str = "project-passes.toml";

/// The largest pass file read: far more than two passes need.
pub const MAX_LEN: u64 = 16 * 1024;

/// Parses the pass file's text, given K7's labels and `recorded`, the
/// labels of the project accounts the ledger already holds (see the
/// module's documentation). No error quotes a value from it.
pub fn parse(
    text: &str,
    labels: &[String],
    recorded: &[String],
) -> Result<Vec<DeclaredPass>, String> {
    // The parser's message quotes the offending line, which may hold a
    // hash: only where it is is kept.
    let t: Table = text.parse().map_err(|e: toml::de::Error| {
        let line = e
            .span()
            .map(|s| text[..s.start.min(text.len())].matches('\n').count() + 1);
        match line {
            Some(n) => format!("it is not TOML, or repeats a key (line {n})"),
            None => "it is not TOML, or repeats a key".into(),
        }
    })?;
    if let Some(k) = t.keys().find(|k| *k != "pass") {
        return Err(format!(
            "{}; the pass file holds only `[[pass]]` tables",
            unknown_key(text, k)
        ));
    }
    let declared = match t.get("pass") {
        None => &[][..],
        Some(Value::Array(a)) => &a[..],
        Some(_) => return Err("`pass` must be a list of tables, `[[pass]]`".into()),
    };
    let mut passes: Vec<DeclaredPass> = Vec::new();
    for (n, v) in declared.iter().enumerate() {
        let at = format!("pass number {}", n + 1);
        let p = v.as_table().ok_or(format!("{at} is not a table"))?;
        if let Some(k) = p
            .keys()
            .find(|k| !["label", "hash", "issued", "not_after"].contains(&k.as_str()))
        {
            return Err(format!("{at}: {}", unknown_key(text, k)));
        }
        let label = p
            .get("label")
            .and_then(Value::as_str)
            .filter(|l| is_label(l))
            .ok_or(format!("{at}: its `label` is not a label"))?;
        // A label K7 does not name is refused unless the ledger holds a
        // project account of that label: one removed from `labels`, whose
        // declaration is set aside below (RFD 0025 Z17). A label never
        // declared, such as a third, stays refused (#75 item 4).
        if !labels.iter().any(|l| l == label) && !recorded.iter().any(|l| l == label) {
            return Err(format!(
                "{at} names a label not in `project_accounts.labels` (RFD 0025 Z17)"
            ));
        }
        let hash = p
            .get("hash")
            .and_then(Value::as_str)
            .filter(|h| is_pass_hash(h))
            .ok_or(format!(
                "{at}: its `hash` is not a SHA-256 in 64 lowercase hex digits"
            ))?;
        let time = |key: &str| match p.get(key) {
            Some(Value::Integer(t)) => u64::try_from(*t).ok(),
            _ => None,
        };
        if !p.contains_key("issued") {
            return Err(format!("{at}: {NO_ISSUED}"));
        }
        let issued = time("issued").ok_or(format!(
            "{at}: its `issued` is not a whole number of seconds since the Unix epoch"
        ))?;
        let not_after = time("not_after").ok_or(format!(
            "{at}: its `not_after` is not a whole number of seconds since the Unix epoch"
        ))?;
        if passes.iter().any(|q| q.label == label) {
            return Err(format!(
                "{at}: an account has at most one pass declared (RFD 0025 K6.3)"
            ));
        }
        if passes.iter().any(|q| q.hash == hash) {
            return Err(format!("{at}: two declared passes share a hash"));
        }
        passes.push(DeclaredPass {
            label: label.to_string(),
            hash: hash.to_string(),
            genesis: None,
            issued: Some(issued),
            not_after,
        });
    }
    // RFD 0025 Z17, as the S7.3 rulings read it (server issues #75, #76
    // W2): a label removed from `labels` has its pass revoked at the next
    // start and its record kept, and the start goes on. So a declaration
    // for a removed label, its account recorded in the ledger and checked
    // in its form above like any other, is set aside here: its account is
    // left with no declaration, so `Enrolment::settle_project_passes`
    // revokes its pass, and `gate` leaves it out of the door's set. Put
    // back in `labels`, the label's old declaration names a revoked hash,
    // which is refused, so it needs a new pass from
    // `scripts/project-pass world-issue`.
    passes.retain(|d| labels.contains(&d.label));
    Ok(passes)
}

/// What the server says of a pass with no `issued` time: fixed, quoting
/// nothing from the file.
/// `scripts/project-pass` refuses such a file the same way, so it says to
/// remove the entry by hand first (issue #67).
pub const NO_ISSUED: &str = "it has no `issued` time, so its `not_after` cannot be held to the seven-day cap from when it was made (RFD 0025 K6.3); `scripts/project-pass` refuses this file too, so remove this pass's `[[pass]]` table from the pass file by hand, then make the pass again with `scripts/project-pass world-issue`";

/// Keys refused by name: a DID or another world's or account's identifier,
/// which have no place here (RFD 0023 J2, J6; RFD 0022 Ambiguity 3). The
/// name shown is this constant, never the file's text.
const NAMED: [&str; 3] = ["did", "genesis", "account"];

/// What a refusal says of an unknown key `k` of the pass file's `text`:
/// its name only if it is one of [`NAMED`], and otherwise the line it is
/// on. Never the key as written, which could be a pass or a hash (the
/// review of #60).
fn unknown_key(text: &str, k: &str) -> String {
    if let Some(named) = NAMED.iter().find(|n| **n == k) {
        return format!("`{named}` is not a setting this server knows");
    }
    match line_of(text, k) {
        Some(n) => format!("the key on line {n} is not a setting this server knows"),
        None => "a key is not a setting this server knows".into(),
    }
}

/// The first line of `text` on which `k` stands as a key, bare or quoted,
/// before `=` or `.`, or as a table's name.
fn line_of(text: &str, k: &str) -> Option<usize> {
    text.lines()
        .position(|line| {
            let rest = line.trim_start().trim_start_matches('[').trim_start();
            let rest = ["\"", "'"]
                .iter()
                .find_map(|q| {
                    rest.strip_prefix(q)
                        .and_then(|r| r.strip_prefix(k))
                        .and_then(|r| r.strip_prefix(q))
                })
                .or_else(|| rest.strip_prefix(k));
            rest.is_some_and(|r| matches!(r.trim_start().chars().next(), Some('=' | '.' | ']')))
        })
        .map(|i| i + 1)
}

/// Reads the pass file at `path`, given K7's labels and the labels of the
/// project accounts the ledger holds (as [`parse`]): no declarations if it
/// is absent (see the module's documentation).
pub fn read(
    path: &Path,
    labels: &[String],
    recorded: &[String],
) -> Result<Vec<DeclaredPass>, String> {
    // The data directory's owner: the file must be its, as the directory
    // (mode 0700) is the server's.
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let owner = match std::fs::metadata(dir) {
        Ok(m) => m.uid(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot inspect {}: {e}", dir.display())),
    };
    read_owned_by(path, owner, labels, recorded)
}

/// [`read`], with the owner the file must have.
fn read_owned_by(
    path: &Path,
    owner: u32,
    labels: &[String],
    recorded: &[String],
) -> Result<Vec<DeclaredPass>, String> {
    let shown = path.display();
    let refuse = |why: &str| Err(format!("the pass file {shown} {why}"));
    let looked = match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot inspect the pass file {shown}: {e}")),
        Ok(m) if m.file_type().is_symlink() => {
            return refuse("is a link; it must be a regular file");
        }
        Ok(m) if !m.file_type().is_file() => return refuse("is not a regular file"),
        Ok(m) => m,
    };
    // Without following a link, and without waiting on a FIFO put here
    // since the look.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nofollow::NOFOLLOW | nofollow::NONBLOCK)
        .open(path)
        .map_err(|e| format!("cannot open the pass file {shown} (a link there is refused): {e}"))?;
    let opened = file
        .metadata()
        .map_err(|e| format!("cannot inspect the pass file {shown}: {e}"))?;
    if !opened.is_file() || (opened.dev(), opened.ino()) != (looked.dev(), looked.ino()) {
        return refuse("changed while it was being opened");
    }
    let mode = opened.permissions().mode() & 0o7777;
    if mode != 0o600 {
        return refuse(&format!("is mode {mode:04o}; it must be mode 0600"));
    }
    if opened.nlink() != 1 {
        return refuse("has another hard link; it must be the data directory's own file");
    }
    if opened.uid() != owner {
        return refuse("is not owned by the data directory's owner, the server's user");
    }
    if opened.len() > MAX_LEN {
        return refuse("is too large to be one");
    }
    let mut text = String::new();
    file.take(MAX_LEN + 1)
        .read_to_string(&mut text)
        .map_err(|_| format!("the pass file {shown} cannot be read as UTF-8 text"))?;
    if text.len() as u64 > MAX_LEN {
        return refuse("is too large to be one");
    }
    parse(&text, labels, recorded).map_err(|e| format!("the pass file {shown}: {e}"))
}

/// The door's gate set: each account identifier in it, with its label.
pub type Gate = HashMap<String, String>;

/// The door's gate set (RFD 0022 S7.1, Q4 at the door): the project
/// accounts whose label is in `labels` and has a declaration in `declared`,
/// each with its label, which the door's log names beside the identifier
/// (RFD 0025 K8.1). The same rule on a served world and a test instance. A
/// session opens at the MCP front door only for an account in it; the
/// check is the door's (`crate::front`).
pub fn gate(enrolment: &Enrolment, labels: &[String], declared: &[DeclaredPass]) -> Gate {
    enrolment
        .project_accounts()
        .iter()
        .filter(|p| labels.contains(&p.label) && declared.iter().any(|d| d.label == p.label))
        .map(|p| (p.account.clone(), p.label.clone()))
        .collect()
}

/// RFD 0025 K7 on, at a plain `serve` start, after the ledger is replayed
/// and before the store is opened or anything listens (RFD 0022 S6; RFD
/// 0025 Z17, Z18). In order, each step refusing, with the server shut,
/// before any entry is written:
///
/// 1. every declaration is checked by the server's clock, with the
///    configured lifetime, a label whose account is still to be made
///    included (`Enrolment::check_project_passes`);
/// 2. a terms version in force other than the one the existing project
///    accounts were created with is refused by name: no RFD yet says how a
///    project account accepts new terms (the controller's ruling 12);
///
/// then:
///
/// 3. the accounts of `labels` not yet in the ledger are created, `for =
///    "project-sessions"`, with the terms in force;
/// 4. the declared passes are settled: a new hash issued, capped by the
///    lifetime on the server's clock; every other pass of each project
///    account revoked, so that each holds at most one; an account whose
///    label is left out of `labels`, or has no declaration, has every pass
///    revoked and its record kept (Z17; ruling 10).
///
/// Returns the door's gate set ([`gate`]) and one line to log, naming
/// labels and account identifiers, never a hash.
pub fn start(
    enrolment: &mut Enrolment,
    now: u64,
    k7: &ProjectAccounts,
    declared: &[DeclaredPass],
    terms: &str,
) -> Result<(Gate, String), String> {
    let shut = |e: &dyn std::fmt::Display| format!("{e}; the server stays shut");
    let labels: Vec<&str> = k7.labels.iter().map(String::as_str).collect();
    let pending: Vec<&str> = labels
        .iter()
        .copied()
        .filter(|l| !enrolment.project_accounts().iter().any(|p| p.label == *l))
        .collect();
    enrolment
        .check_project_passes(now, declared, &pending, k7.lifetime)
        .map_err(|e| shut(&e))?;
    if enrolment
        .project_accounts()
        .iter()
        .any(|p| p.terms != terms)
    {
        return Err(
            "the terms version in force (`porter.terms`) differs from the one this world's project accounts were created with, and no RFD yet says how a project account accepts new terms (RFD 0022, the controller's ruling 12). The server stays shut, and no entry was written"
                .into(),
        );
    }
    enrolment
        .create_project_accounts(now, &labels, terms)
        .map_err(|e| shut(&e))?;
    let settled = enrolment
        .settle_project_passes(now, declared, k7.lifetime)
        .map_err(|e| shut(&e))?;
    let gate = gate(enrolment, &k7.labels, declared);
    let named = |p: &ProjectAccount| format!("{} {}", p.label, p.account);
    let list = |v: Vec<String>| {
        if v.is_empty() {
            "none".to_string()
        } else {
            v.join(", ")
        }
    };
    let accounts = list(enrolment.project_accounts().iter().map(named).collect());
    let served = list(
        enrolment
            .project_accounts()
            .iter()
            .filter(|p| gate.contains_key(&p.account))
            .map(named)
            .collect(),
    );
    // Z17: the labels removed from K7's setting whose pass was revoked at
    // this start, each with its account, which stays (the S7.3 rulings).
    let removed = list(
        enrolment
            .project_accounts()
            .iter()
            .filter(|p| !k7.labels.contains(&p.label) && settled.revoked_from.contains(&p.account))
            .map(named)
            .collect(),
    );
    let line = format!(
        "RFD 0025 K7's setting is on: project accounts {accounts}; holding a declared pass: {served}; passes issued at this start: {}; revoked: {}; removed from the setting, pass revoked at this start (Z17): {removed}",
        list(settled.issued.clone()),
        settled.revoked
    );
    Ok((gate, line))
}

/// RFD 0025 K7 off, at a plain `serve` start with a ledger: every project
/// pass not yet revoked is revoked, before anything listens, whatever the
/// pass file says, which is not read. Returns the line to log. As F2 noted,
/// this, or [`start`], runs on every plain start that opens a ledger, so no
/// project account holds more than one live pass, and none at all while
/// K7 is off.
pub fn revoke_all(enrolment: &mut Enrolment, now: u64) -> Result<String, String> {
    let revoked = enrolment.revoke_project_passes(now).map_err(|e| {
        format!("{e}; RFD 0025 K7's setting is off, so every project pass must be revoked at start, and the server stays shut")
    })?;
    Ok(format!(
        "RFD 0025 K7's setting is off: {revoked} project pass(es) revoked at this start; the pass file is not read"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    const HASH_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const HASH_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    fn labels() -> Vec<String> {
        vec!["a".into(), "b".into()]
    }

    fn pass(label: &str, hash: &str) -> String {
        format!(
            "[[pass]]\nlabel = \"{label}\"\nhash = \"{hash}\"\nissued = 1764913600\nnot_after = 1765000000\n"
        )
    }

    #[test]
    fn the_pass_file_parses() {
        let got = parse(
            &format!("{}{}", pass("a", HASH_A), pass("b", HASH_B)),
            &labels(),
            &[],
        )
        .unwrap();
        assert_eq!(
            got,
            vec![
                DeclaredPass {
                    label: "a".into(),
                    hash: HASH_A.into(),
                    genesis: None,
                    issued: Some(1_764_913_600),
                    not_after: 1_765_000_000,
                },
                DeclaredPass {
                    label: "b".into(),
                    hash: HASH_B.into(),
                    genesis: None,
                    issued: Some(1_764_913_600),
                    not_after: 1_765_000_000,
                },
            ]
        );
        // An empty file declares nothing.
        assert!(parse("", &labels(), &[]).unwrap().is_empty());
        // Its `Debug` holds no hash.
        let shown = format!("{got:?}");
        assert!(
            !shown.contains(HASH_A) && !shown.contains(HASH_B),
            "{shown}"
        );
    }

    /// The review of #60: an unknown key is never quoted, even one shaped
    /// as a pass or a hash, bare or quoted, at the top or in a pass.
    #[test]
    fn an_unknown_key_is_named_by_its_line_never_quoted() {
        let pass_key = "ddpass1_0000000000000000000000000000000000000000000000000007";
        let ok = pass("a", HASH_A);
        for (text, line) in [
            (format!("{pass_key} = 1\n{ok}"), 1),
            (format!("{HASH_B} = 1\n{ok}"), 1),
            (format!("\"{pass_key}\" = 1\n{ok}"), 1),
            (format!("{ok}{pass_key} = 1\n"), 6),
            (format!("{ok}{HASH_B} = \"x\"\n"), 6),
            (format!("{ok}'{HASH_B}' = 1\n"), 6),
            (format!("{ok}[{pass_key}]\nx = 1\n"), 6),
        ] {
            let e = parse(&text, &labels(), &[]).unwrap_err();
            assert!(e.contains(&format!("the key on line {line}")), "{e}");
            for value in [pass_key, "ddpass1", HASH_B, &HASH_B[..16], &HASH_B[20..36]] {
                assert!(!e.contains(value), "{e}");
            }
        }
    }

    #[test]
    fn a_malformed_pass_file_is_refused_without_quoting_it() {
        let ok = pass("a", HASH_A);
        let cases: Vec<(String, &str)> = vec![
            // A DID, a genesis, an account or anything else: by name.
            (
                format!("{ok}did = \"did:plc:abcdefghijklmnopqrstuvwx\"\n"),
                "`did` is not a setting",
            ),
            (
                format!("did = \"did:plc:abcdefghijklmnopqrstuvwx\"\n{ok}"),
                "`did` is not a setting",
            ),
            (
                format!("{ok}genesis = \"inst-abcdefghijklmnopqrstuvwxyz234567\"\n"),
                "`genesis` is not a setting",
            ),
            (
                format!("{ok}account = \"acct-x\"\n"),
                "`account` is not a setting",
            ),
            (
                "[project_accounts]\non = true\n".into(),
                "the key on line 1",
            ),
            ("pass = 1\n".into(), "list of tables"),
            ("pass = [1]\n".into(), "not a table"),
            // A label not in K7's that no project account in the ledger
            // has (a third, never declared), one out of its form, a label
            // given twice.
            (pass("c", HASH_A), "not in `project_accounts.labels`"),
            (pass("A", HASH_A), "label"),
            (format!("{}{ok}", pass("A", HASH_B)), "label"),
            (format!("{ok}{}", pass("a", HASH_B)), "at most one pass"),
            (format!("{ok}{}", pass("b", HASH_A)), "share a hash"),
            // Each field in its form.
            (ok.replace(HASH_A, &HASH_A[1..]), "hash"),
            (ok.replace(HASH_A, &HASH_A.to_uppercase()), "hash"),
            (ok.replace("1765000000", "-1"), "not_after"),
            (ok.replace("1765000000", "1.5"), "not_after"),
            (ok.replace("1765000000", "\"1765000000\""), "not_after"),
            (ok.replace("not_after = 1765000000\n", ""), "not_after"),
            (ok.replace("1764913600", "-1"), "`issued` is not"),
            (ok.replace("1764913600", "1.5"), "`issued` is not"),
            (
                ok.replace("1764913600", "\"1764913600\""),
                "`issued` is not",
            ),
            // No `issued` time: the fixed message (the controller's ruling
            // superseding the skew rulings for project passes).
            (ok.replace("issued = 1764913600\n", ""), NO_ISSUED),
            // The script refuses such a file too, so the way out is by
            // hand (issue #67).
            (
                ok.replace("issued = 1764913600\n", ""),
                "remove this pass's `[[pass]]` table from the pass file by hand",
            ),
            (ok.replace(&format!("hash = \"{HASH_A}\"\n"), ""), "hash"),
            // Not TOML, or a key given twice.
            (format!("{ok}hash = \"{HASH_A}\"\n"), "TOML"),
            (format!("{ok}{HASH_A}"), "TOML"),
        ];
        for (text, says) in cases {
            let e = parse(&text, &labels(), &[])
                .err()
                .unwrap_or_else(|| panic!("must refuse: {text}"));
            assert!(e.contains(says), "{e} (for {text})");
            for value in [
                HASH_A,
                HASH_B,
                &HASH_A[..16],
                &HASH_A[1..17],
                "did:plc:",
                "inst-",
            ] {
                assert!(!e.contains(value), "{e}");
            }
        }
    }

    /// RFD 0025 Z17, as the S7.3 rulings read it: a declaration for a label
    /// removed from K7's, whose project account the ledger holds, is set
    /// aside, not refused, once it is in its form; one out of its form is
    /// still refused, and so is a hash it shares. A label K7 does not name
    /// and the ledger does not hold is refused (#75 item 4).
    #[test]
    fn a_removed_label_is_set_aside_and_a_never_declared_one_refused() {
        let a = vec!["a".to_string()];
        let recorded = vec!["a".to_string(), "b".to_string()];
        let both = format!("{}{}", pass("a", HASH_A), pass("b", HASH_B));
        let got = parse(&both, &a, &recorded).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].label, "a");
        assert!(parse(&pass("b", HASH_B), &a, &recorded).unwrap().is_empty());
        for (text, rec) in [(both.clone(), &[][..]), (pass("c", HASH_B), &recorded[..])] {
            let e = parse(&text, &a, rec).unwrap_err();
            assert!(e.contains("not in `project_accounts.labels`"), "{e}");
        }
        let bad = pass("b", HASH_B).replace("1765000000", "-1");
        assert!(
            parse(&bad, &a, &recorded)
                .unwrap_err()
                .contains("not_after")
        );
        let shared = format!("{}{}", pass("a", HASH_A), pass("b", HASH_A));
        assert!(
            parse(&shared, &a, &recorded)
                .unwrap_err()
                .contains("share a hash")
        );
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dd-pp-{tag}-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str, mode: u32) {
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn the_pass_file_is_read_only_as_a_private_regular_file() {
        let dir = scratch("read");
        let path = dir.join(PROJECT_PASSES_FILE);
        // Absent: nothing declared.
        assert!(read(&path, &labels(), &[]).unwrap().is_empty());
        let text = pass("a", HASH_A);
        write(&path, &text, 0o600);
        assert_eq!(read(&path, &labels(), &[]).unwrap().len(), 1);
        // Any mode but 0600.
        for mode in [0o640, 0o644, 0o604, 0o400, 0o700] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            let e = read(&path, &labels(), &[]).unwrap_err();
            assert!(e.contains(&format!("mode {mode:04o}")), "{e}");
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        // A link, even to a good file; a dangling link; a directory; a FIFO.
        let link = dir.join("link.toml");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(
            read(&link, &labels(), &[])
                .unwrap_err()
                .contains("is a link")
        );
        let dangling = dir.join("dangling.toml");
        std::os::unix::fs::symlink(dir.join("nothing"), &dangling).unwrap();
        assert!(
            read(&dangling, &labels(), &[])
                .unwrap_err()
                .contains("is a link")
        );
        let sub = dir.join("sub.toml");
        fs::create_dir(&sub).unwrap();
        assert!(
            read(&sub, &labels(), &[])
                .unwrap_err()
                .contains("regular file")
        );
        let fifo = dir.join("fifo.toml");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        assert!(
            read(&fifo, &labels(), &[])
                .unwrap_err()
                .contains("regular file")
        );
        // Owned by someone other than the data directory's owner. Making
        // such a file needs root, so the owner expected is changed instead.
        let uid = fs::metadata(&path).unwrap().uid();
        assert!(read_owned_by(&path, uid, &labels(), &[]).is_ok());
        assert!(
            read_owned_by(&path, uid.wrapping_add(1), &labels(), &[])
                .unwrap_err()
                .contains("not owned by the data directory's owner")
        );
        // A second hard link, wherever it is.
        let other = dir.join("other.toml");
        fs::hard_link(&path, &other).unwrap();
        assert!(
            read(&path, &labels(), &[])
                .unwrap_err()
                .contains("hard link")
        );
        fs::remove_file(&other).unwrap();
        assert!(read(&path, &labels(), &[]).is_ok());
        // Too large to be one.
        write(&path, &(" ".repeat(17_000) + &text), 0o600);
        assert!(
            read(&path, &labels(), &[])
                .unwrap_err()
                .contains("too large")
        );
        // Malformed: named by its path, quoting nothing.
        write(
            &path,
            &format!("{text}did = \"did:plc:abcdefghijklmnopqrstuvwx\"\n"),
            0o600,
        );
        let e = read(&path, &labels(), &[]).unwrap_err();
        assert!(
            e.contains(PROJECT_PASSES_FILE) && e.contains("`did`"),
            "{e}"
        );
        assert!(!e.contains("did:plc:"), "{e}");
        let _ = fs::remove_dir_all(&dir);
    }
}
