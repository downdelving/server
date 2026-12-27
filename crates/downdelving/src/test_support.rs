//! Helpers shared by this crate's unit tests.
//!
//! *A second device* (RFD 0006 P32; RFD 0022 S7.1: "second-device ledger
//! tests that fail, not skip, when CI lacks the device"). Every unit test
//! that opens a ledger finds the directory for its second copy through
//! [`second_device`], and every integration test through
//! `tests/common/mod.rs`'s `second_device`; no other code says it skipped
//! for want of one. Both panic in CI (`$CI` set, as GitHub's runners set
//! it), so a test that could not run there fails rather than passes
//! unseen. `the_skip_is_said_only_by_the_two_helpers` holds that.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

/// A directory on a second device, removed on drop.
pub(crate) struct SecondDir(pub PathBuf);

impl Drop for SecondDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A fresh directory on a device other than the temporary directory's, for
/// a ledger's second copy: `$DD_TEST_SECOND_DEVICE` if set, else
/// `/dev/shm`, a tmpfs on Linux. Where there is none (macOS, by default) it
/// says the test is skipped and gives `None`; in CI it panics instead.
pub(crate) fn second_device(tag: &str) -> Option<SecondDir> {
    second_device_with(tag, |key| std::env::var_os(key))
}

/// [`second_device`], reading the environment through `env`, so that a
/// test can give it `CI` without setting the process's environment.
fn second_device_with(tag: &str, env: impl Fn(&str) -> Option<OsString>) -> Option<SecondDir> {
    let found = || -> Option<PathBuf> {
        let base = env("DD_TEST_SECOND_DEVICE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/dev/shm"));
        let here = fs::metadata(std::env::temp_dir()).ok()?.dev();
        if fs::metadata(&base).ok()?.dev() == here {
            return None;
        }
        let dir = base.join(format!(
            "dd-unit-second-{tag}-{}",
            downdelving_scratch::process_tag()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).ok()?;
        Some(dir)
    };
    match found() {
        Some(dir) => Some(SecondDir(dir)),
        None => {
            assert!(
                env("CI").is_none(),
                "no directory on a second device in CI; this test must run there"
            );
            eprintln!(
                "skipped: no directory on a second device (set DD_TEST_SECOND_DEVICE, or run on Linux with /dev/shm)"
            );
            None
        }
    }
}

mod tests {
    use super::*;
    use std::path::Path;

    /// The environment of a CI run whose `DD_TEST_SECOND_DEVICE` names the
    /// temporary directory itself, so on no second device.
    fn ci_without_a_second_device(key: &str) -> Option<OsString> {
        match key {
            "CI" => Some("1".into()),
            "DD_TEST_SECOND_DEVICE" => Some(std::env::temp_dir().into_os_string()),
            _ => None,
        }
    }

    /// RFD 0022 S7.1: in CI, a test without a second device fails.
    #[test]
    #[should_panic(expected = "no directory on a second device in CI")]
    fn in_ci_a_missing_second_device_fails_the_test() {
        let _ = second_device_with("ci-fails", ci_without_a_second_device);
    }

    /// And outside CI the same environment skips, giving `None`.
    #[test]
    fn outside_ci_a_missing_second_device_skips() {
        let got = second_device_with("no-ci-skips", |key| {
            ci_without_a_second_device(key).filter(|_| key != "CI")
        });
        assert!(got.is_none());
    }

    /// Every `.rs` file under `dir`, recursively, `target` left out.
    fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n != "target") {
                    sources(&path, out);
                }
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// RFD 0022 S7.1 (Ambiguity 13): the skip is said only by the two
    /// helpers, each of which panics first in CI; no other test can skip
    /// for want of a second device on its own terms.
    #[test]
    fn the_skip_is_said_only_by_the_two_helpers() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = Vec::new();
        sources(&crates, &mut files);
        assert!(files.len() > 20, "{files:?}");
        let skip = concat!("skipped: no directory on a ", "second device");
        let helper = concat!("fn second_", "device(");
        let mut saying = Vec::new();
        let mut defining = Vec::new();
        for file in &files {
            let text = fs::read_to_string(file).unwrap();
            let shown = file
                .strip_prefix(&crates)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            for _ in text.matches(skip) {
                saying.push(shown.clone());
            }
            for _ in text.matches(helper) {
                defining.push(shown.clone());
            }
        }
        let two = [
            "downdelving/src/test_support.rs".to_string(),
            "downdelving/tests/common/mod.rs".to_string(),
        ];
        saying.sort();
        defining.sort();
        assert_eq!(saying, two);
        assert_eq!(defining, two);
    }
}
