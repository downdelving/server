//! `SECURITY.md` says what the server exposes. A door it does not name is
//! a door nobody reviewing it would look at, so every door in
//! `registry/doors.toml` must appear in it by its id, as `` `<id>` ``, and
//! every door id it names must still be in the registry. The README links it.

use std::fs;
use std::path::Path;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("the crate is at crates/downdelving")
}

fn read(name: &str) -> String {
    fs::read_to_string(root().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The `id` of every `[[door]]` in `registry`, read as TOML. A door with
/// no string `id` fails here rather than going unchecked.
fn door_ids(registry: &str) -> Vec<String> {
    let table: toml::Table = registry.parse().expect("the registry is TOML");
    table
        .get("door")
        .and_then(toml::Value::as_array)
        .expect("the registry has [[door]] entries")
        .iter()
        .map(|door| {
            door.get("id")
                .and_then(toml::Value::as_str)
                .expect("every [[door]] has a string id")
                .to_string()
        })
        .collect()
}

fn registered_doors() -> Vec<String> {
    door_ids(&read("registry/doors.toml"))
}

#[test]
fn the_registry_has_doors_to_name() {
    assert!(!registered_doors().is_empty());
}

#[test]
fn a_door_is_read_however_its_id_is_spelled() {
    let registry =
        "[[door]]\nid = \"first-door\"\n\n[[door]]\n  id   =   \"second-door\" # a note\n";
    assert_eq!(door_ids(registry), ["first-door", "second-door"]);
}

#[test]
fn security_names_every_registered_door() {
    let doc = read("SECURITY.md");
    let missing: Vec<String> = registered_doors()
        .into_iter()
        .filter(|id| !doc.contains(&format!("`{id}`")))
        .collect();
    assert!(missing.is_empty(), "SECURITY.md does not name {missing:?}");
}

#[test]
fn security_names_no_door_that_is_gone() {
    let doc = read("SECURITY.md");
    let doors = registered_doors();
    let gone: Vec<&str> = doc
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|code| code.ends_with("-door"))
        .filter(|code| !doors.iter().any(|d| d == code))
        .collect();
    assert!(
        gone.is_empty(),
        "SECURITY.md names {gone:?}, not in the registry"
    );
}

#[test]
fn the_readme_links_security() {
    assert!(read("README.md").contains("(SECURITY.md)"));
}
