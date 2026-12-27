//! Running unattended: a host that restarts the server on its own, such as
//! a Kubernetes StatefulSet on Goldentooth (RFD 0040 C2), and the commands
//! a session runs in the server's own container, which has no shell
//! (`kubectl exec ... -- downdelving <command>`).
//!
//! *The hold after an unclean end.* RFD 0040 C2 replaces RFD 0026 PL1 to
//! PL4 with this: "after an unclean end, a session checks that the ledger
//! opens, runs `integrity_check` on a copy, rotates project passes, reopens
//! the world and files an issue; it does not wait for him." A host that
//! restarts the server by itself would reopen the world before any session
//! had looked. So with `[host] unattended = true` (`crate::config`), `serve`
//! first reads the use log (`crate::uselog`): if its last run has no `stop`,
//! or its last line is torn, that is an unclean end, named by the last
//! run's id and the log's length in bytes ([`unclean_end`]). Unless
//! `<data>/recovered` names that end, the server *holds*: before anything
//! in the data directory, either ledger copy or the store is opened or
//! changed, and before anything is bound, it says why on standard error
//! and waits, checking every [`POLL`] whether the end has been recovered,
//! and exiting 0 on SIGTERM or SIGINT. Holding writes nothing, so a held
//! server restarted any number of times names the same end.
//!
//! *`downdelving recover`* does the session's part, in order, and stops at
//! the first step that fails, writing nothing to `recovered`:
//!
//! 1. the ledger opens: both copies are opened (mended as a start would
//!    mend them, a torn last line cut) and replayed, and held locked until
//!    the end, so no server serves while it runs;
//! 2. SQLite's `integrity_check` passes on a copy of the store, made under
//!    `--copy-dir` and removed after (`downdelving_store::integrity_check_copy`);
//! 3. every project pass K7's setting names is rotated, as `pass issue`
//!    does it;
//! 4. the end is appended to `<data>/recovered`, synced.
//!
//! The held server then goes on by itself and reopens the world. Filing
//! the issue is the session's (with what `recover` printed). Once
//! outsiders or real persons' details are in a world, this ends and he
//! decides (C2); `[host] unattended` is for his world while it is agents
//! only.
//!
//! *`downdelving pass issue` and `pass withdraw`* are `scripts/project-pass
//! world-issue` and `world-withdraw` in the binary, so that passes are made
//! inside the container, never cross to the machine the session runs on,
//! and need no Python there. Same pass form (`ddpass1_` and 52 base32
//! characters from the operating system's CSPRNG), same pass file (read
//! with the server's own parser, `crate::project_passes`), the same
//! refusals of a scratch instance, a K7 setting that is off and a pass
//! directory in the data directory, and the same order of writes: the new
//! pass whole in a temporary file, then the pass file, then the pass in
//! place. Neither prints the pass or its hash. Like the script, neither
//! takes effect until the server is restarted.
//!
//! *`downdelving stop`* sends SIGTERM to the server, which stops cleanly
//! (its use log's `stop`), and the host starts it again: a restart, for a
//! rotation or withdrawal to take effect. In a container the server is
//! process 1, the default. On Linux it refuses a process whose executable
//! is not this one. Withdrawing every pass and stopping is how any session
//! turns play off at once in a world it cannot edit (RFD 0025 K7's
//! off-switch): the start that follows revokes every project pass.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use downdelving_content::nofollow;
use downdelving_store::enrolment::{DeclaredPass, Enrolment, new_project_pass};
use downdelving_store::ledger::{self, FirstEntry};
use downdelving_store::passes::pass_hash;
use serde_json::{Value, json};

use crate::config::{self, Config, TEST_INSTANCE_FILE};
use crate::project_passes::{self, PROJECT_PASSES_FILE};
use crate::serve::{LEDGER_FILE, STORE_FILE};
use crate::uselog::{USE_LOG, sync_dir, utc_timestamp};

/// The file in the data directory naming each unclean end a session has
/// recovered from, one JSON object per line.
pub const RECOVERED_FILE: &str = "recovered";

/// How often a held server looks at [`RECOVERED_FILE`].
pub const POLL: Duration = Duration::from_secs(2);

/// The largest use log or `recovered` file read.
const MAX_READ: u64 = 1 << 30;

/// Reads the regular file at `path`, not following a link and checking that
/// what was opened is what was looked at; `None` if there is nothing there.
fn read_regular(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let shown = path.display();
    let looked = match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() => m,
        Ok(_) => return Err(format!("{shown} is not a regular file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot inspect {shown}: {e}")),
    };
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(nofollow::NOFOLLOW | nofollow::NONBLOCK)
        .open(path)
        .map_err(|e| format!("cannot open {shown}: {e}"))?;
    let opened = file
        .metadata()
        .map_err(|e| format!("cannot inspect {shown}: {e}"))?;
    if (opened.dev(), opened.ino()) != (looked.dev(), looked.ino()) {
        return Err(format!("{shown} changed while it was being opened"));
    }
    if opened.len() > MAX_READ {
        return Err(format!("{shown} is too large to read"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read {shown}: {e}"))?;
    Ok(Some(bytes))
}

/// The unclean end the use log in `data` shows, if any: `<run>@<length>`,
/// the last run's id (`no-start` if there is none) and the log's length in
/// bytes, so that any later write names a new end. `None` if there is no
/// log, an empty one, or the last run's `stop` is its last line.
pub fn unclean_end(data: &Path) -> Result<Option<String>, String> {
    let Some(bytes) = read_regular(&data.join(USE_LOG))? else {
        return Ok(None);
    };
    if bytes.is_empty() {
        return Ok(None);
    }
    let torn = !bytes.ends_with(b"\n");
    let mut last: Option<String> = None;
    let mut stopped = false;
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let run = v.get("run").and_then(Value::as_str);
        match v.get("event").and_then(Value::as_str) {
            Some("start") => {
                last = run.map(String::from);
                stopped = false;
            }
            Some("stop") if run.is_some() && run == last.as_deref() => stopped = true,
            // Anything after a `stop` but a new `start` is not a clean end.
            _ => stopped = false,
        }
    }
    if stopped && !torn {
        return Ok(None);
    }
    Ok(Some(format!(
        "{}@{}",
        last.as_deref().unwrap_or("no-start"),
        bytes.len()
    )))
}

/// Whether `<data>/recovered` names `end`. A file that cannot be read is an
/// error, so the server goes on holding (fails closed).
pub fn is_recovered(data: &Path, end: &str) -> Result<bool, String> {
    let Some(bytes) = read_regular(&data.join(RECOVERED_FILE))? else {
        return Ok(false);
    };
    Ok(bytes.split(|b| *b == b'\n').any(|line| {
        serde_json::from_slice::<Value>(line)
            .ok()
            .and_then(|v| v.get("end").and_then(Value::as_str).map(|e| e == end))
            .unwrap_or(false)
    }))
}

/// Holds a start after the unclean end `end` (see the module's
/// documentation): `Ok(true)` once it is recovered and the start may go
/// on, `Ok(false)` on SIGTERM or SIGINT, when the server exits 0.
pub fn hold(data: &Path, end: &str) -> Result<bool, String> {
    eprintln!(
        "downdelving: the last run ended uncleanly ({end}); holding, with nothing opened or bound, until a session runs `downdelving recover` (RFD 0040 C2)"
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the runtime: {e}"))?;
    runtime.block_on(async {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term =
            signal(SignalKind::terminate()).map_err(|e| format!("cannot watch SIGTERM: {e}"))?;
        let mut int =
            signal(SignalKind::interrupt()).map_err(|e| format!("cannot watch SIGINT: {e}"))?;
        loop {
            if is_recovered(data, end)? {
                eprintln!("downdelving: {end} is recovered; starting");
                return Ok(true);
            }
            tokio::select! {
                _ = term.recv() => return Ok(false),
                _ = int.recv() => return Ok(false),
                () = tokio::time::sleep(POLL) => {}
            }
        }
    })
}

fn now() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| "the clock is before 1970".to_string())
}

/// The configuration, refusing one `pass` and `recover` must not act on: a
/// scratch-instance profile (RFD 0023 U8).
fn read_config(path: &Path) -> Result<Config, String> {
    let config = config::read(path)?;
    if config.test_instance_only {
        return Err(format!(
            "{} is a scratch-instance profile (`[test_instance]`); a served world's passes come only with K7's setting (RFD 0022 S6; RFD 0023 U8)",
            path.display()
        ));
    }
    Ok(config)
}

/// A served world's data directory, checked and locked (as the script's
/// `World.take`): a directory, not a link, closed to group and others, not
/// a scratch test instance's.
struct World {
    data: PathBuf,
    _lock: File,
}

impl World {
    fn take(data: &Path) -> Result<World, String> {
        let shown = data.display();
        let m = fs::symlink_metadata(data).map_err(|e| format!("cannot inspect {shown}: {e}"))?;
        if !m.file_type().is_dir() {
            return Err(format!(
                "the data directory {shown} is not a directory (a link there is refused)"
            ));
        }
        if m.mode() & 0o077 != 0 {
            return Err(format!(
                "the data directory {shown} is open to group or others; it must be mode 0700"
            ));
        }
        let lock = File::open(data).map_err(|e| format!("cannot open {shown}: {e}"))?;
        lock.try_lock()
            .map_err(|_| format!("another `pass` or `recover` holds {shown}"))?;
        if fs::symlink_metadata(data.join(TEST_INSTANCE_FILE)).is_ok() {
            return Err(format!(
                "{shown} holds {TEST_INSTANCE_FILE}: it is a scratch test instance's data directory, which plain `serve` refuses (RFD 0023 U2)"
            ));
        }
        match ledger::first_entry(&data.join(LEDGER_FILE)).map_err(|e| e.to_string())? {
            FirstEntry::Genesis(_) | FirstEntry::TornGenesis => {
                return Err(format!(
                    "the ledger in {shown} is marked: its first entry is a scratch test instance's genesis record, which plain `serve` refuses (RFD 0023 U2)"
                ));
            }
            FirstEntry::None | FirstEntry::Other => {}
        }
        Ok(World {
            data: data.to_path_buf(),
            _lock: lock,
        })
    }

    /// The labels of the project accounts in the data directory's own
    /// ledger copy (as the script's `recorded_labels`).
    fn recorded_labels(&self) -> Result<Vec<String>, String> {
        let Some(bytes) = read_regular(&self.data.join(LEDGER_FILE))? else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        for line in bytes.split(|b| *b == b'\n') {
            let Ok(entry) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            for r in entry
                .get("records")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if r.get("kind").and_then(Value::as_str) == Some("account")
                    && r.get("for").and_then(Value::as_str) == Some("project-sessions")
                    && let Some(label) = r.get("label").and_then(Value::as_str)
                    && !found.iter().any(|l| l == label)
                {
                    found.push(label.to_string());
                }
            }
        }
        Ok(found)
    }

    fn read(&self, labels: &[String]) -> Result<Vec<DeclaredPass>, String> {
        let recorded = self.recorded_labels()?;
        project_passes::read(&self.data.join(PROJECT_PASSES_FILE), labels, &recorded)
    }

    /// Writes the pass file in `labels`' order: a new file beside it, mode
    /// 0600, synced, renamed into place, the directory synced.
    fn write(&self, labels: &[String], passes: &[DeclaredPass]) -> Result<(), String> {
        let mut out = String::new();
        for label in labels {
            for p in passes.iter().filter(|p| &p.label == label) {
                let issued = p.issued.ok_or(project_passes::NO_ISSUED)?;
                out.push_str(&format!(
                    "[[pass]]\nlabel = \"{}\"\nhash = \"{}\"\nissued = {issued}\nnot_after = {}\n\n",
                    p.label, p.hash, p.not_after
                ));
            }
        }
        write_new(&self.data, PROJECT_PASSES_FILE, out.as_bytes(), || Ok(()))
    }
}

/// Writes `bytes` to `dir/name` as the script's `write_new`: a new file with
/// a random name beside it, opened exclusively without following a link,
/// mode 0600, synced; then `before_rename`, which may refuse, leaving
/// `name` as it was; then renamed into place and the directory synced.
fn write_new(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    before_rename: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let target = dir.join(name);
    if let Ok(m) = fs::symlink_metadata(&target)
        && !m.file_type().is_file()
    {
        return Err(format!(
            "{} is not a regular file (a link there is refused)",
            target.display()
        ));
    }
    let mut random = [0u8; 8];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut random))
        .map_err(|e| format!("cannot read /dev/urandom: {e}"))?;
    let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = dir.join(format!(".{name}.{hex}.tmp"));
    let result = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(nofollow::NOFOLLOW)
            .open(&tmp)
            .map_err(|e| format!("cannot write a new file in {}: {e}", dir.display()))?;
        f.set_permissions(fs::Permissions::from_mode(0o600))
            .and_then(|()| f.write_all(bytes))
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("cannot write a new file in {}: {e}", dir.display()))?;
        before_rename()?;
        fs::rename(&tmp, &target)
            .map_err(|e| format!("cannot put {} in place: {e}", target.display()))?;
        sync_dir(dir).map_err(|e| format!("cannot sync {}: {e}", dir.display()))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Whether `path` is the directory `top` or lies inside it, compared by
/// device and inode from its nearest existing ancestor up (as the script's
/// `inside_dir`).
fn inside_dir(path: &Path, top: &Path) -> Result<bool, String> {
    let want = fs::metadata(top).map_err(|e| format!("cannot inspect {}: {e}", top.display()))?;
    let mut here = path.to_path_buf();
    while fs::symlink_metadata(&here).is_err() {
        match here.parent() {
            Some(up) if !up.as_os_str().is_empty() => here = up.to_path_buf(),
            _ => return Ok(false),
        }
    }
    let mut here =
        fs::canonicalize(&here).map_err(|e| format!("cannot resolve {}: {e}", here.display()))?;
    loop {
        let m =
            fs::metadata(&here).map_err(|e| format!("cannot inspect {}: {e}", here.display()))?;
        if (m.dev(), m.ino()) == (want.dev(), want.ino()) {
            return Ok(true);
        }
        if !here.pop() {
            return Ok(false);
        }
    }
}

/// `--pass-dir`: never a link, never the data directory or inside it; made
/// mode 0700 if absent and its parent exists; if present, closed to group
/// and others.
fn pass_dir(path: &Path, data: &Path) -> Result<(), String> {
    let shown = path.display();
    let st = fs::symlink_metadata(path).ok();
    if st.as_ref().is_some_and(|m| m.file_type().is_symlink()) {
        return Err(format!(
            "the pass directory {shown} is a link, and is refused"
        ));
    }
    if inside_dir(path, data)? {
        return Err(format!(
            "the pass directory {shown} lies inside the data directory {} (RFD 0022 S6; RFD 0023 U3)",
            data.display()
        ));
    }
    match st {
        None => {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(path)
                .map_err(|e| format!("cannot make the pass directory {shown}: {e}"))?;
            if let Some(parent) = path.parent() {
                sync_dir(parent).map_err(|e| format!("cannot sync {}: {e}", parent.display()))?;
            }
            Ok(())
        }
        Some(m) if !m.is_dir() => Err(format!("the pass directory {shown} is not a directory")),
        Some(m) if m.mode() & 0o077 != 0 => Err(format!(
            "the pass directory {shown} is open to group or others; it must be mode 0700"
        )),
        Some(_) => Ok(()),
    }
}

/// K7's labels and lifetime in hours, or a refusal if K7 is off.
fn k7(config: &Config, path: &Path) -> Result<(Vec<String>, u64), String> {
    let k7 = config.project_accounts.as_ref().ok_or(format!(
        "the configuration {} has no `[project_accounts]`: K7's setting is off (RFD 0025 K7), so the server never reads the pass file",
        path.display()
    ))?;
    Ok((k7.labels.clone(), k7.lifetime / 3600))
}

const RESTART_ISSUE: &str = "restart the server for it to take effect (`downdelving stop`; RFD 0022 S6): it reads the pass file only at start. A rotation waits: rotate only while no non-project session is open (RFD 0025 Z18)";

const RESTART_WITHDRAW: &str = "restart the server at once for it to take effect (`downdelving stop`; RFD 0022 S6): a running server serves the withdrawn pass until then (RFD 0025 Z18; RFD 0008 G4)";

/// Makes a new pass for `label` in a world already taken (see [`pass_issue`]).
fn issue_in(
    world: &World,
    labels: &[String],
    lifetime_hours: u64,
    pass_dir_path: &Path,
    label: &str,
    hours: Option<u64>,
) -> Result<String, String> {
    if !labels.iter().any(|l| l == label) {
        return Err(
            "the label is not in `project_accounts.labels` of the configuration (RFD 0025 Z17)"
                .into(),
        );
    }
    let hours = hours.unwrap_or(lifetime_hours);
    if !(1..=lifetime_hours).contains(&hours) {
        return Err(format!(
            "--hours must be from 1 to {lifetime_hours}, the configuration's `lifetime_hours` (RFD 0025 Z18)"
        ));
    }
    let passes = world.read(labels)?;
    pass_dir(pass_dir_path, &world.data)?;
    // One reading of the clock for both: the server holds `not_after` to
    // `issued`, not to its own clock.
    let issued = now()?;
    let not_after = issued + hours * 3600;
    let mut pass = new_project_pass().map_err(|e| format!("cannot make a pass: {e}"))?;
    let hash = pass_hash(std::str::from_utf8(&pass).unwrap_or_default());
    pass.push(b'\n');
    let mut rest: Vec<DeclaredPass> = passes.into_iter().filter(|p| p.label != label).collect();
    rest.push(DeclaredPass {
        label: label.to_string(),
        hash,
        genesis: None,
        issued: Some(issued),
        not_after,
    });
    let written = write_new(pass_dir_path, &format!("{label}.pass"), &pass, || {
        world.write(labels, &rest)
    });
    pass.fill(0);
    written?;
    Ok(format!(
        "a new pass for {label} is in {}, not after {not_after}; {RESTART_ISSUE}",
        pass_dir_path.join(format!("{label}.pass")).display()
    ))
}

/// `downdelving pass issue`: a new pass for `label`, into
/// `<pass_dir>/<label>.pass`, its hash, `issued` and `not_after` into the
/// pass file in place of the label's old ones.
pub fn pass_issue(
    config_path: &Path,
    data: &Path,
    pass_dir_path: &Path,
    label: &str,
    hours: Option<u64>,
) -> Result<String, String> {
    let config = read_config(config_path)?;
    let (labels, lifetime) = k7(&config, config_path)?;
    let world = World::take(data)?;
    issue_in(&world, &labels, lifetime, pass_dir_path, label, hours)
}

/// `downdelving pass withdraw`: removes `label`'s declaration; the server
/// revokes its pass at its next start (RFD 0025 Z17). The pass's file is
/// left.
pub fn pass_withdraw(config_path: &Path, data: &Path, label: &str) -> Result<String, String> {
    let config = read_config(config_path)?;
    let (labels, _) = k7(&config, config_path)?;
    let world = World::take(data)?;
    let passes = world.read(&labels)?;
    if !passes.iter().any(|p| p.label == label) {
        return Err(format!(
            "no pass is declared for {label} in {}",
            world.data.join(PROJECT_PASSES_FILE).display()
        ));
    }
    let rest: Vec<DeclaredPass> = passes.into_iter().filter(|p| p.label != label).collect();
    world.write(&labels, &rest)?;
    Ok(format!(
        "the pass for {label} is withdrawn; at the next start the server revokes it (RFD 0025 Z17); {RESTART_WITHDRAW}"
    ))
}

/// `downdelving recover` (see the module's documentation). Returns what it
/// did, for the issue the session files.
pub fn recover(
    config_path: &Path,
    data: &Path,
    pass_dir_path: &Path,
    copy_dir: &Path,
) -> Result<String, String> {
    let config = read_config(config_path)?;
    let second = config.ledger_second.clone().ok_or(
        "the configuration names no ledger (`ledger.second`), so there is nothing to check it opens",
    )?;
    let world = World::take(data)?;
    let end = unclean_end(data)?
        .ok_or("the use log's last run ended cleanly: there is no unclean end to recover from")?;
    if is_recovered(data, &end)? {
        return Err(format!(
            "{end} is already recovered; a held server goes on by itself"
        ));
    }
    let mut report = vec![format!("unclean end: {end}")];

    // 1. The ledger opens, and replays; held until the end.
    let now = now()?;
    let opened = ledger::open(&data.join(LEDGER_FILE), &second)
        .map_err(|e| format!("the ledger does not open, so nothing is recovered: {e}"))?;
    for note in &opened.notes {
        report.push(format!("ledger: {note}"));
    }
    let entries = opened.entries.len();
    let _enrolment = Enrolment::start(opened.ledger, &opened.entries, now)
        .map_err(|e| format!("the ledger does not replay, so nothing is recovered: {e}"))?;
    report.push(format!("ledger: opens; {entries} entries replayed"));

    // 2. integrity_check on a copy of the store.
    let store = data.join(STORE_FILE);
    if fs::symlink_metadata(&store).is_ok() {
        let rows = downdelving_store::integrity_check_copy(&store, copy_dir)
            .map_err(|e| format!("integrity_check could not run, so nothing is recovered: {e}"))?;
        if rows != ["ok"] {
            return Err(format!(
                "integrity_check on a copy of the store failed, so nothing is recovered: {}",
                rows.join("; ")
            ));
        }
        report.push("store: integrity_check on a copy: ok".into());
    } else {
        report.push("store: none yet".into());
    }

    // 3. Rotate every project pass K7 names.
    match &config.project_accounts {
        Some(k7) => {
            for label in &k7.labels {
                issue_in(
                    &world,
                    &k7.labels,
                    k7.lifetime / 3600,
                    pass_dir_path,
                    label,
                    None,
                )?;
                report.push(format!("pass for {label}: rotated"));
            }
        }
        None => report.push("passes: K7 is off; none to rotate".into()),
    }

    // 4. Record the end recovered.
    let line = json!({
        "end": end,
        "time": utc_timestamp(SystemTime::now()),
        "by": "downdelving recover",
    })
    .to_string()
        + "\n";
    let path = data.join(RECOVERED_FILE);
    let existed = fs::symlink_metadata(&path).is_ok();
    let mut f = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(nofollow::NOFOLLOW | nofollow::NONBLOCK)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    if !f
        .metadata()
        .map_err(|e| format!("cannot inspect {}: {e}", path.display()))?
        .is_file()
    {
        return Err(format!("{} is not a regular file", path.display()));
    }
    f.write_all(line.as_bytes())
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    if !existed {
        sync_dir(data).map_err(|e| format!("cannot sync {}: {e}", data.display()))?;
    }
    report.push(format!(
        "recorded in {}; a held server reopens the world within {}s. Now file an issue quoting this (RFD 0040 C2).",
        path.display(),
        POLL.as_secs()
    ));
    Ok(report.join("\n"))
}

/// `downdelving stop`: SIGTERM to the server at `pid` (see the module's
/// documentation).
pub fn stop(pid: u32) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        let theirs = fs::read_link(format!("/proc/{pid}/exe"))
            .map_err(|e| format!("cannot see process {pid}'s executable: {e}"))?;
        let ours = fs::read_link("/proc/self/exe")
            .map_err(|e| format!("cannot see this executable: {e}"))?;
        if theirs != ours {
            return Err(format!(
                "process {pid} is not this server ({}), and is not signalled",
                theirs.display()
            ));
        }
    }
    let target = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or(format!("{pid} is not a process id"))?;
    rustix::process::kill_process(target, rustix::process::Signal::TERM)
        .map_err(|e| format!("cannot signal process {pid}: {e}"))?;
    Ok(format!(
        "sent SIGTERM to process {pid}: it stops cleanly, and the host starts it again"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "dd-host-{tag}-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn end_of(log: &str) -> Option<String> {
        let d = dir("end");
        fs::write(d.join(USE_LOG), log).unwrap();
        let end = unclean_end(&d).unwrap();
        let _ = fs::remove_dir_all(&d);
        end
    }

    const START: &str = r#"{"event":"start","run":"r1"}"#;
    const STOP: &str = r#"{"event":"stop","run":"r1"}"#;
    const START2: &str = r#"{"event":"start","run":"r2"}"#;

    #[test]
    fn the_unclean_end_is_read_from_the_use_log() {
        assert_eq!(unclean_end(&dir("none")).unwrap(), None, "no log");
        assert_eq!(end_of(""), None, "an empty log");
        assert_eq!(end_of(&format!("{START}\n{STOP}\n")), None, "a clean stop");
        let log = format!("{START}\n{{\"event\":\"open\",\"run\":\"r1\"}}\n");
        assert_eq!(end_of(&log), Some(format!("r1@{}", log.len())), "no stop");
        let log = format!("{START}\n{STOP}\n{START2}\n");
        assert_eq!(
            end_of(&log),
            Some(format!("r2@{}", log.len())),
            "a new run, no stop"
        );
        let log = format!("{START}\n{STOP}\n{{\"event\":\"sta");
        assert_eq!(
            end_of(&log),
            Some(format!("r1@{}", log.len())),
            "torn after a stop"
        );
        let log = format!("{START}\n{STOP}");
        assert_eq!(
            end_of(&log),
            Some(format!("r1@{}", log.len())),
            "a stop without its newline"
        );
        let log = format!("{START2}\n{STOP}\n");
        assert_eq!(
            end_of(&log),
            Some(format!("r2@{}", log.len())),
            "another run's stop"
        );
        assert_eq!(end_of("garbage\n"), Some("no-start@8".into()));
    }

    #[test]
    fn recovered_names_ends_exactly() {
        let d = dir("rec");
        assert!(!is_recovered(&d, "r1@10").unwrap());
        fs::write(d.join(RECOVERED_FILE), "{\"end\":\"r1@10\"}\nnot json\n").unwrap();
        assert!(is_recovered(&d, "r1@10").unwrap());
        assert!(!is_recovered(&d, "r1@11").unwrap());
        assert!(!is_recovered(&d, "r1@1").unwrap());
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", d.join(RECOVERED_FILE)).unwrap();
        assert!(is_recovered(&d, "r1@10").is_err(), "a link fails closed");
        let _ = fs::remove_dir_all(&d);
    }
}
