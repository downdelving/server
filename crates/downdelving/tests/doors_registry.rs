//! What this build exposes is what `registry/doors.toml` lists. A door, tool
//! or argument the binary prints must appear in the registry with the same
//! value for every key it prints; the registry may add `why` notes and
//! nothing else. So nothing widens without a registry diff in its pull
//! request (CONSTITUTION.md, "Nothing reachable from outside").

mod common;

use std::path::Path;
use std::process::Command;

use common::bin;
use toml::Value;

/// The keys the registry may hold that `doors` never prints.
const NOTES: &[&str] = &["why"];

/// Every difference between what the binary prints and the registry, as
/// readable paths. Empty when they agree.
fn differences(printed: &Value, registry: &Value, at: &str, out: &mut Vec<String>) {
    match (printed, registry) {
        (Value::Table(p), Value::Table(r)) => {
            for (key, value) in p {
                match r.get(key) {
                    Some(listed) => differences(value, listed, &format!("{at}.{key}"), out),
                    None => out.push(format!("{at}.{key}: printed but not in the registry")),
                }
            }
            for key in r.keys() {
                if !p.contains_key(key) && !NOTES.contains(&key.as_str()) {
                    out.push(format!("{at}.{key}: in the registry but not printed"));
                }
            }
        }
        (Value::Array(p), Value::Array(r)) => {
            if p.len() != r.len() {
                out.push(format!(
                    "{at}: {} printed, {} in the registry",
                    p.len(),
                    r.len()
                ));
            }
            for (i, (pv, rv)) in p.iter().zip(r).enumerate() {
                differences(pv, rv, &format!("{at}[{i}]"), out);
            }
        }
        (p, r) if p == r => {}
        (p, r) => out.push(format!("{at}: printed {p:?}, registry has {r:?}")),
    }
}

/// A TOML document as one table value.
fn doc(text: &str) -> Value {
    Value::Table(text.parse::<toml::Table>().unwrap())
}

fn registry() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/doors.toml");
    doc(&std::fs::read_to_string(&path).unwrap())
}

fn printed() -> Value {
    let out = Command::new(bin()).arg("doors").output().unwrap();
    assert!(out.status.success());
    doc(&String::from_utf8(out.stdout).unwrap())
}

#[test]
fn the_registry_lists_exactly_what_this_build_exposes() {
    let mut found = Vec::new();
    differences(&printed(), &registry(), "doors", &mut found);
    assert!(
        found.is_empty(),
        "registry/doors.toml and `downdelving doors` differ:\n{}",
        found.join("\n")
    );
}

#[test]
fn a_tool_missing_from_the_registry_is_a_difference() {
    let mut registry = registry();
    let tools = registry["door"][1]["tool"].as_array_mut().unwrap();
    tools.pop();
    let mut found = Vec::new();
    differences(&printed(), &registry, "doors", &mut found);
    assert!(!found.is_empty());
}

#[test]
fn a_widened_argument_is_a_difference() {
    let printed = doc("a = [{ name = \"x\", type = \"identifier\" }]");
    let registry = doc("a = [{ name = \"x\", type = \"text\" }]");
    let mut found = Vec::new();
    differences(&printed, &registry, "doors", &mut found);
    assert_eq!(
        found,
        ["doors.a[0].type: printed String(\"identifier\"), registry has String(\"text\")"]
    );
}

#[test]
fn a_why_note_is_allowed_and_nothing_else() {
    let printed = doc("id = \"d\"");
    let noted = doc("id = \"d\"\nwhy = \"because\"");
    let extra = doc("id = \"d\"\nrfd = 22");
    let mut found = Vec::new();
    differences(&printed, &noted, "doors", &mut found);
    assert!(found.is_empty(), "{found:?}");
    differences(&printed, &extra, "doors", &mut found);
    assert_eq!(found, ["doors.rfd: in the registry but not printed"]);
}
