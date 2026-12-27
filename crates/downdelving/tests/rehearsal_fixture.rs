//! The O3 fixture (RFD 0022 S7.2, phase one; S7.1 item 1's "reviewed
//! fixture"): it writes one fake DID's account, its binding, acceptance and
//! live pass record into a new, throwaway rehearsal ledger with
//! `Enrolment::admit`, the porter's record shape, with no porter, interface
//! or allowlist. The project owner answered RFD 0022's O3 yes: "reviewed
//! test code may write a fake DID account straight into a throwaway
//! rehearsal ledger, with no porter involved".
//!
//! It is one `#[ignore]` test, run only by hand for the rehearsal, with the
//! server stopped:
//!
//! ```text
//! DD_REHEARSAL_DATA=<r>/data \
//! DD_REHEARSAL_SECOND=/Volumes/dd-agent-ledger/rehearsal/ledger \
//! DD_REHEARSAL_PASS_DIR=<r>/fixture-pass \
//! cargo test --test rehearsal_fixture -- --ignored
//! ```
//!
//! `DD_REHEARSAL_SECOND` is the second copy's file, as
//! `deploy/rehearsal.toml`'s `[ledger] second` names it. Before it makes or
//! writes anything, it refuses unless:
//!
//! - all three paths are absolute, with no `..`;
//! - nothing at all is at `<data>` or at the second copy's path, not even a
//!   link, so it can never write into an existing ledger;
//! - `<pass-dir>` lies outside `<data>`, links resolved and compared by
//!   the directories' identity and the name without letter case, so a
//!   case-folding file system cannot hide it; is no link itself; and holds
//!   no `fake-did.pass`;
//! - `<data>`'s directory and the second copy's directory (or, if that is
//!   to be made, its parent) exist, and are on different devices (RFD 0006
//!   P32), so an unmounted image is refused, not written to the boot disk.
//!
//! It then makes `<data>` (mode 0700), the second copy's directory if it is
//! absent (one level only, mode 0700) and `<pass-dir>` if it is absent
//! (mode 0700); writes a new pass to `<pass-dir>/fake-did.pass` (mode
//! 0600, created new) and nothing else there; and makes one `admit` call:
//! [`FAKE_DID`], terms "1" accepted and in force, the pass's hash. It
//! prints neither the pass, its hash nor the DID. The DID is a constant of
//! the fake set the tree uses (RFD 0019 M17); nothing here reads the
//! allowlist, `registry/allowlist.toml` or the owner record.
//!
//! A failure after the checks (a refused write, say) can leave `<data>`
//! and the second copy's directory made; delete both by hand before
//! running it again, since it then refuses them as existing.
//!
//! The normal tests below pin the refusals, with temporary directories
//! only, and that a refusal changes nothing. The write itself is run only
//! in the rehearsal: its steps are those `served_world.rs` and
//! `front/tests.rs` already run (`ledger::open`, `Enrolment::start`,
//! `Enrolment::admit`).

mod common;

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use downdelving_store::enrolment::Enrolment;
use downdelving_store::ledger;
use downdelving_store::passes::pass_hash;

/// The fake DID, from the set the tree uses (RFD 0019 M17): the same one
/// `served_world.rs` and `front/tests.rs` admit.
const FAKE_DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";

/// The terms version `deploy/rehearsal.toml` names.
const TERMS: &str = "1";

/// The one file it writes in `<pass-dir>`.
const PASS_FILE: &str = "fake-did.pass";

/// What has been checked, and what is to be made.
#[derive(Debug)]
struct Checked {
    data: PathBuf,
    second: PathBuf,
    pass_dir: PathBuf,
    make_second_dir: bool,
    make_pass_dir: bool,
}

/// Checks the three paths (see the module's documentation), changing
/// nothing. The error names the path and the cause.
fn prepare(data: &Path, second: &Path, pass_dir: &Path) -> Result<Checked, String> {
    for (what, p) in [
        ("the data directory", data),
        ("the second copy", second),
        ("the pass directory", pass_dir),
    ] {
        if !p.is_absolute() {
            return Err(format!("{what} {} must be an absolute path", p.display()));
        }
        if p.components().any(|c| c == Component::ParentDir) {
            return Err(format!("{what} {} must not hold `..`", p.display()));
        }
        if p.parent().is_none() {
            return Err(format!("{what} {} must not be the root", p.display()));
        }
    }
    // Nothing at all at either ledger path: never an existing ledger.
    for (what, p) in [("the data directory", data), ("the second copy", second)] {
        match fs::symlink_metadata(p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(format!(
                    "{what} {} exists (in some form, a link included); the fixture writes only a new ledger where nothing is",
                    p.display()
                ));
            }
            Err(e) => return Err(format!("cannot inspect {what} {}: {e}", p.display())),
        }
    }
    // The pass directory no link, and outside the data directory, links
    // in its path resolved.
    if fs::symlink_metadata(pass_dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!(
            "the pass directory {} is a link, and is refused",
            pass_dir.display()
        ));
    }
    let data_real = resolve(data)?;
    let pass_real = resolve(pass_dir)?;
    if within(&pass_real, &data_real) {
        return Err(format!(
            "the pass directory {} lies inside the data directory {} (RFD 0023 U3)",
            pass_dir.display(),
            data.display()
        ));
    }
    let make_pass_dir = match fs::symlink_metadata(pass_dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            existing_dir(parent(pass_dir), "the pass directory's parent")?;
            true
        }
        Err(e) => {
            return Err(format!(
                "cannot inspect the pass directory {}: {e}",
                pass_dir.display()
            ));
        }
        Ok(m) if m.file_type().is_symlink() => {
            return Err(format!(
                "the pass directory {} is a link, and is refused",
                pass_dir.display()
            ));
        }
        Ok(m) if !m.is_dir() => {
            return Err(format!(
                "the pass directory {} is not a directory",
                pass_dir.display()
            ));
        }
        Ok(m) => {
            if m.mode() & 0o077 != 0 {
                return Err(format!(
                    "the pass directory {} is open to group or others; it must be mode 0700",
                    pass_dir.display()
                ));
            }
            if fs::symlink_metadata(pass_dir.join(PASS_FILE)).is_ok() {
                return Err(format!(
                    "the pass directory {} already holds {PASS_FILE}",
                    pass_dir.display()
                ));
            }
            false
        }
    };
    // The two copies on different devices (RFD 0006 P32). The second
    // copy's directory may be made, one level only, so an image that is
    // not attached is refused rather than written under its mount point.
    let data_dev = existing_dir(parent(data), "the data directory's parent")?.dev();
    let second_dir = parent(second);
    let (second_dev, make_second_dir) = match fs::symlink_metadata(second_dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
            existing_dir(parent(second_dir), "the second copy's directory's parent")?.dev(),
            true,
        ),
        _ => (
            existing_dir(second_dir, "the second copy's directory")?.dev(),
            false,
        ),
    };
    if data_dev == second_dev {
        return Err(format!(
            "the second copy {} would be on the data directory's device; the two copies must be on different devices (RFD 0006 P32). Is the image attached?",
            second.display()
        ));
    }
    Ok(Checked {
        data: data.to_path_buf(),
        second: second.to_path_buf(),
        pass_dir: pass_dir.to_path_buf(),
        make_second_dir,
        make_pass_dir,
    })
}

/// `p`'s parent; `prepare` has checked that it has one.
fn parent(p: &Path) -> &Path {
    p.parent().unwrap_or(Path::new("/"))
}

/// `p` resolved, links followed: its nearest existing ancestor's real
/// path, with the rest of `p` after it.
fn resolve(p: &Path) -> Result<PathBuf, String> {
    let mut base = p;
    let mut rest = Vec::new();
    while fs::symlink_metadata(base).is_err() {
        match (base.parent(), base.file_name()) {
            (Some(up), Some(name)) => {
                rest.push(name.to_os_string());
                base = up;
            }
            _ => return Err(format!("no part of {} exists", p.display())),
        }
    }
    let mut real = fs::canonicalize(base).map_err(|e| {
        format!(
            "cannot resolve {} (a dangling link is refused): {e}",
            base.display()
        )
    })?;
    real.extend(rest.iter().rev());
    Ok(real)
}

/// Whether `pass` is the new data directory `data`, or lies inside it,
/// both resolved by [`resolve`]. `data` does not exist yet, so it is known
/// by its parent's identity and its name: `pass` is within it if any of
/// its ancestors, itself included, sits in a directory with the same
/// `(dev, ino)` as `data`'s parent under the same name, letter case aside
/// (the review of #63). A file system that folds case (macOS's default)
/// shows one directory under many spellings; one that does not is refused
/// a little more than it must be.
fn within(pass: &Path, data: &Path) -> bool {
    if pass.starts_with(data) {
        return true;
    }
    let (Some(parent), Some(name)) = (data.parent(), data.file_name()) else {
        return false;
    };
    let Ok(parent) = fs::metadata(parent) else {
        return false;
    };
    let name = name.to_string_lossy().to_lowercase();
    pass.ancestors().any(|a| {
        let (Some(up), Some(n)) = (a.parent(), a.file_name()) else {
            return false;
        };
        n.to_string_lossy().to_lowercase() == name
            && fs::metadata(up).is_ok_and(|m| (m.dev(), m.ino()) == (parent.dev(), parent.ino()))
    })
}

/// `p` exists and is a directory, links followed.
fn existing_dir(p: &Path, what: &str) -> Result<fs::Metadata, String> {
    match fs::metadata(p) {
        Ok(m) if m.is_dir() => Ok(m),
        Ok(_) => Err(format!("{what} {} is not a directory", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(format!("{what} {} does not exist", p.display()))
        }
        Err(e) => Err(format!("cannot inspect {what} {}: {e}", p.display())),
    }
}

/// A new pass in the porter's form: `ddpass1_` and 256 bits from the
/// operating system, in lowercase base32 without padding, 52 characters.
fn new_pass() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("cannot draw a pass from the operating system: {e}"))?;
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::from("ddpass1_");
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((acc >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((acc << (5 - bits)) & 31) as usize] as char);
    }
    bytes.fill(0);
    Ok(out)
}

/// Makes what `prepare` checked, writes the pass and makes the one `admit`
/// call (see the module's documentation).
fn write(c: &Checked) -> Result<(), String> {
    let dir = |p: &Path| {
        DirBuilder::new()
            .mode(0o700)
            .create(p)
            .map_err(|e| format!("cannot make {}: {e}", p.display()))
    };
    dir(&c.data)?;
    if c.make_second_dir {
        dir(parent(&c.second))?;
    }
    if c.make_pass_dir {
        dir(&c.pass_dir)?;
    }
    let pass = new_pass()?;
    let hash = pass_hash(&pass);
    let file = c.pass_dir.join(PASS_FILE);
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(downdelving_content::nofollow::NOFOLLOW)
        .open(&file)
        .map_err(|e| format!("cannot make {}: {e}", file.display()))?;
    f.write_all(format!("{pass}\n").as_bytes())
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    drop(f);
    let admitted = (|| {
        let opened = ledger::open(&c.data.join("ledger"), &c.second).map_err(|e| e.0)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "the clock is before 1970".to_string())?
            .as_secs();
        let mut e = Enrolment::start(opened.ledger, &opened.entries, now).map_err(|e| e.0)?;
        e.admit(now, FAKE_DID, Some(TERMS), TERMS, &hash)
            .map(|_| ())
            .map_err(|e| format!("the ledger refused the account: {e}"))
    })();
    if admitted.is_err() {
        // No pass without its record.
        let _ = fs::remove_file(&file);
    }
    admitted
}

/// The fixture itself: run only by hand, for the rehearsal.
#[test]
#[ignore = "RFD 0022 S7.2 phase one only: needs DD_REHEARSAL_DATA, DD_REHEARSAL_SECOND and DD_REHEARSAL_PASS_DIR"]
fn write_one_fake_did_account_into_a_new_rehearsal_ledger() {
    let var = |key: &str| {
        std::env::var_os(key)
            .map(PathBuf::from)
            .unwrap_or_else(|| panic!("{key} is not set; nothing was made"))
    };
    let (data, second, pass_dir) = (
        var("DD_REHEARSAL_DATA"),
        var("DD_REHEARSAL_SECOND"),
        var("DD_REHEARSAL_PASS_DIR"),
    );
    let checked = prepare(&data, &second, &pass_dir)
        .unwrap_or_else(|why| panic!("refused, and nothing was made: {why}"));
    write(&checked).unwrap_or_else(|why| panic!("failed: {why}"));
    eprintln!(
        "one fake-DID account, its binding, acceptance and live pass record, are in the new ledger at {} and {}; its pass is in {}",
        checked.data.join("ledger").display(),
        checked.second.display(),
        checked.pass_dir.join(PASS_FILE).display()
    );
}

// --- The refusals, with temporary directories only ---------------------------

/// A temporary directory, removed on drop.
struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let root = std::env::temp_dir().join(format!(
            "dd-rf-{tag}-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = fs::remove_dir_all(&root);
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        // Links resolved, so that paths compare as `prepare` sees them.
        Tmp(fs::canonicalize(&root).unwrap())
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Every entry under `dir`, with its bytes, a link's target or a mark.
fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for e in entries {
            let e = e.unwrap();
            let path = e.path();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            let t = e.file_type().unwrap();
            if t.is_symlink() {
                out.insert(
                    rel,
                    format!("<link {}>", fs::read_link(&path).unwrap().display()).into_bytes(),
                );
            } else if t.is_dir() {
                out.insert(rel, b"<dir>".to_vec());
                walk(root, &path, out);
            } else {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// `prepare` refuses, naming `why`, and nothing under `root` changes.
#[track_caller]
fn refused(root: &Path, data: &Path, second: &Path, pass_dir: &Path, why: &str) {
    let before = tree(root);
    let e = prepare(data, second, pass_dir).expect_err(why);
    assert!(e.contains(why), "{e}");
    assert!(!e.contains(FAKE_DID) && !e.contains("ddpass1_"), "{e}");
    assert_eq!(tree(root), before, "{why}");
}

#[test]
fn an_existing_data_directory_in_any_form_is_refused() {
    let t = Tmp::new("data");
    let data = t.0.join("data");
    let second = t.0.join("second/ledger");
    let pass = t.0.join("pass");
    // A directory, empty or with a ledger.
    fs::create_dir(&data).unwrap();
    refused(&t.0, &data, &second, &pass, "exists");
    fs::write(data.join("ledger"), b"").unwrap();
    refused(&t.0, &data, &second, &pass, "exists");
    fs::remove_dir_all(&data).unwrap();
    // A file.
    fs::write(&data, b"keep").unwrap();
    refused(&t.0, &data, &second, &pass, "exists");
    fs::remove_file(&data).unwrap();
    // A dangling link (the plan's T6 review point), and one to a directory.
    symlink(t.0.join("nowhere"), &data).unwrap();
    refused(&t.0, &data, &second, &pass, "exists");
    fs::remove_file(&data).unwrap();
    fs::create_dir(t.0.join("real")).unwrap();
    symlink(t.0.join("real"), &data).unwrap();
    refused(&t.0, &data, &second, &pass, "exists");
}

#[test]
fn an_existing_second_copy_in_any_form_is_refused() {
    let t = Tmp::new("second");
    let data = t.0.join("data");
    let pass = t.0.join("pass");
    fs::create_dir(t.0.join("second")).unwrap();
    let second = t.0.join("second/ledger");
    // A copy with entries, an empty one, and a dangling link.
    fs::write(&second, b"{}\n").unwrap();
    refused(&t.0, &data, &second, &pass, "exists");
    fs::write(&second, b"").unwrap();
    refused(&t.0, &data, &second, &pass, "exists");
    fs::remove_file(&second).unwrap();
    symlink(t.0.join("nowhere"), &second).unwrap();
    refused(&t.0, &data, &second, &pass, "exists");
}

#[test]
fn a_pass_directory_inside_the_data_directory_is_refused() {
    let t = Tmp::new("within");
    let data = t.0.join("data");
    let second = t.0.join("second/ledger");
    // Inside, by its own path.
    refused(&t.0, &data, &second, &data.join("pass"), "inside");
    refused(&t.0, &data, &second, &data.join("a/b"), "inside");
    // The data directory itself.
    refused(&t.0, &data, &second, &data, "inside");
    // Inside, through a link in its path: `<t>/alias` is `<t>`.
    symlink(&t.0, t.0.join("alias")).unwrap();
    refused(&t.0, &data, &second, &t.0.join("alias/data/pass"), "inside");
    // Through a link higher up, and in another letter case (the review of
    // #63): compared by the directory's identity, and its name without
    // case, so a case-folding file system (macOS's default) cannot hide
    // it. On one that does not fold case this refuses a little more than
    // it must.
    refused(&t.0, &data, &second, &t.0.join("alias/DATA/pass"), "inside");
    refused(&t.0, &data, &second, &t.0.join("DATA/pass"), "inside");
    refused(&t.0, &data, &second, &t.0.join("Data"), "inside");
    let upper = t.0.join("DATA");
    refused(&t.0, &upper, &second, &data.join("pass"), "inside");
    // The pass directory a link, here one that would land inside.
    symlink(data.join("pass"), t.0.join("pass-link")).unwrap();
    refused(&t.0, &data, &second, &t.0.join("pass-link"), "is a link");
    // A pass directory that already holds the fixture's pass file.
    let pass = t.0.join("pass");
    DirBuilder::new().mode(0o700).create(&pass).unwrap();
    fs::write(pass.join(PASS_FILE), b"keep").unwrap();
    refused(&t.0, &data, &second, &pass, "already holds");
    // One open to others.
    fs::remove_file(pass.join(PASS_FILE)).unwrap();
    fs::set_permissions(&pass, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    refused(&t.0, &data, &second, &pass, "open to group or others");
}

#[test]
fn a_second_copy_on_the_data_directory_s_device_is_refused() {
    let t = Tmp::new("samedisk");
    let data = t.0.join("data");
    let pass = t.0.join("pass");
    // Its directory to be made, and already there.
    refused(&t.0, &data, &t.0.join("second/ledger"), &pass, "device");
    fs::create_dir(t.0.join("second")).unwrap();
    refused(&t.0, &data, &t.0.join("second/ledger"), &pass, "device");
    // An image not attached: the second copy's grandparent missing too, so
    // nothing is made on whatever is mounted (or not) there.
    refused(
        &t.0,
        &data,
        &t.0.join("unmounted/rehearsal/ledger"),
        &pass,
        "does not exist",
    );
}

#[test]
fn relative_paths_and_dot_dot_are_refused() {
    let t = Tmp::new("relative");
    let data = t.0.join("data");
    let second = t.0.join("second/ledger");
    let pass = t.0.join("pass");
    refused(&t.0, Path::new("data"), &second, &pass, "absolute");
    refused(&t.0, &data, Path::new("second/ledger"), &pass, "absolute");
    refused(&t.0, &data, &second, Path::new("pass"), "absolute");
    refused(&t.0, &t.0.join("x/../data"), &second, &pass, "..");
    refused(&t.0, &data, &second, &t.0.join("data/../pass"), "..");
}

/// The pass it would write is in the porter's form, which `connect
/// --pass-file` reads, and new each time.
#[test]
fn the_pass_is_in_the_porter_s_form() {
    let (a, b) = (new_pass().unwrap(), new_pass().unwrap());
    assert_ne!(a, b);
    for p in [a, b] {
        let rest = p.strip_prefix("ddpass1_").unwrap();
        assert_eq!(rest.len(), 52);
        assert!(rest.bytes().all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7')));
        // The last character carries one bit: `a` or `q`.
        assert!(rest.ends_with(['a', 'q']));
    }
}

/// With the second copy on another device, everything is accepted, and
/// still nothing is made: `prepare` only looks. Skipped where there is no
/// second device, and failing in CI if there is none there.
#[test]
fn prepare_alone_makes_nothing() {
    let Some(second) = common::second_device("rf-prepare") else {
        return;
    };
    let t = Tmp::new("prepare");
    let data = t.0.join("data");
    let copy = second.0.join("rehearsal/ledger");
    let pass = t.0.join("pass");
    let (here, there) = (tree(&t.0), tree(&second.0));
    let c = prepare(&data, &copy, &pass).unwrap();
    assert!(c.make_second_dir && c.make_pass_dir);
    assert_eq!((tree(&t.0), tree(&second.0)), (here, there));
}
