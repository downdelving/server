//! Runs the store's short kill loop, `crash::kill_loop` in
//! `src/crash.rs`, alone in a process of its own, with every `cargo test`.
//!
//! The loop starts and kills many processes. Run beside the library's other
//! unit tests, each start would copy their open, locked ledger files into
//! the new process until it execs, and a test that reopened its ledger in
//! that moment would find it locked. So the loop lives in the library's
//! unit-test binary, where it can open both ledger copies on one device
//! (`open_copies`, which only tests have), and is run from here by name.
//!
//! That binary is found beside this one, in the same `deps` directory: the
//! newest `downdelving_store-*` executable. `cargo test` builds it with this
//! one. Running only this target (`cargo test --test crash`) does not
//! rebuild it, so it may then be stale or missing; the test says so if it
//! is missing.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn unit_test_binary() -> PathBuf {
    let me = std::env::current_exe().expect("current_exe");
    let deps = me.parent().expect("deps directory");
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(deps)
        .expect("read deps")
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with("downdelving_store-") && !name.contains('.')
        })
        .filter_map(|e| {
            use std::os::unix::fs::PermissionsExt;
            let m = e.metadata().ok()?;
            (m.is_file() && m.permissions().mode() & 0o111 != 0)
                .then(|| Some((m.modified().ok()?, e.path())))
                .flatten()
        })
        .collect();
    found.sort();
    match found.pop() {
        Some((_, path)) => path,
        None => panic!(
            "the store's unit-test binary is not in {}; run `cargo test -p downdelving-store`, which builds it",
            deps.display()
        ),
    }
}

#[test]
fn kill_loop() {
    let exe = unit_test_binary();
    let out = Command::new(&exe)
        .args([
            "--exact",
            "crash::kill_loop",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .output()
        .unwrap_or_else(|e| panic!("cannot run {}: {e}", exe.display()));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    println!("{}:\n{stdout}\n{stderr}", exe.display());
    assert!(out.status.success(), "the kill loop failed: {}", out.status);
    assert!(
        stdout.contains("crash test kill: Stats"),
        "the kill loop did not run"
    );
}
