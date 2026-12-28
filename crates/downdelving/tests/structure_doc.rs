//! `STRUCTURE.md` is the map of this repository. A crate it does not name
//! is a crate a newcomer cannot find, so every directory under `crates/`
//! must appear in it, as `crates/<name>`, and every crate it names must exist.

use std::fs;
use std::path::Path;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("the crate is at crates/downdelving")
}

fn crates_on_disk() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root().join("crates"))
        .expect("crates/ is readable")
        .map(|entry| entry.expect("a crates/ entry").path())
        .filter(|path| path.join("Cargo.toml").is_file())
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn structure() -> String {
    fs::read_to_string(root().join("STRUCTURE.md")).expect("STRUCTURE.md is at the root")
}

#[test]
fn structure_names_every_crate() {
    let doc = structure();
    let missing: Vec<String> = crates_on_disk()
        .into_iter()
        .filter(|name| !doc.contains(&format!("`crates/{name}`")))
        .collect();
    assert!(missing.is_empty(), "STRUCTURE.md does not name {missing:?}");
}

#[test]
fn structure_names_no_crate_that_is_gone() {
    let doc = structure();
    let on_disk = crates_on_disk();
    let gone: Vec<&str> = doc
        .split("`crates/")
        .skip(1)
        .filter_map(|rest| rest.split('`').next())
        .map(|path| path.split('/').next().unwrap_or(path))
        .filter(|name| !name.is_empty())
        .filter(|name| !on_disk.iter().any(|c| c == name))
        .collect();
    assert!(
        gone.is_empty(),
        "STRUCTURE.md names {gone:?}, not in crates/"
    );
}
