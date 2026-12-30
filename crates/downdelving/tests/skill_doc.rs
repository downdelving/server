//! `skills/visit-downdelving/SKILL.md` teaches a visiting agent the front
//! door's tools. A tool it leaves out is one a visitor never learns, and
//! a tool it names that the door no longer has sends a visitor to a
//! refusal. So its "## The tools" list must hold exactly the tools of
//! `mcp-front-door` in `registry/doors.toml`, and it must start with the
//! `name` and `description` a skill is found by.

use std::fs;
use std::path::Path;

const SKILL: &str = "skills/visit-downdelving/SKILL.md";

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("the crate is at crates/downdelving")
}

fn read(name: &str) -> String {
    fs::read_to_string(root().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The tool names of the door `id` in `registry`, read as TOML, sorted.
fn door_tools(registry: &str, id: &str) -> Vec<String> {
    let table: toml::Table = registry.parse().expect("the registry is TOML");
    let door = table
        .get("door")
        .and_then(toml::Value::as_array)
        .expect("the registry has [[door]] entries")
        .iter()
        .find(|d| d.get("id").and_then(toml::Value::as_str) == Some(id))
        .unwrap_or_else(|| panic!("the registry has no door {id}"));
    let mut tools: Vec<String> = door
        .get("tool")
        .and_then(toml::Value::as_array)
        .expect("the door has [[door.tool]] entries")
        .iter()
        .map(|t| {
            t.get("name")
                .and_then(toml::Value::as_str)
                .expect("every tool has a string name")
                .to_string()
        })
        .collect();
    tools.sort();
    tools
}

/// The tools a skill's "## The tools" section lists, one bullet each, as
/// "- `name`", sorted. The section runs to the next "## " heading.
fn listed_tools(skill: &str) -> Vec<String> {
    let mut tools: Vec<String> = skill
        .split("\n## ")
        .find(|section| section.starts_with("The tools\n"))
        .expect("the skill has a \"## The tools\" section")
        .lines()
        .filter_map(|line| line.strip_prefix("- `"))
        .filter_map(|rest| rest.split('`').next())
        .map(str::to_string)
        .collect();
    tools.sort();
    tools
}

#[test]
fn a_door_s_tools_are_read_from_the_registry() {
    let registry = "[[door]]\nid = \"other\"\n[[door.tool]]\nname = \"no\"\n\n[[door]]\nid = \"this\"\n[[door.tool]]\nname = \"look\"\n[[door.tool]]\nname = \"go\"\n";
    assert_eq!(door_tools(registry, "this"), ["go", "look"]);
}

#[test]
fn a_skill_s_tools_are_read_from_its_list() {
    let skill = "# A\n\n## The tools\n\n- `look`: see.\n- `go` with `exit`: move.\nNot `this`.\n\n## Next\n\n- `later`: no.\n";
    assert_eq!(listed_tools(skill), ["go", "look"]);
}

#[test]
fn the_skill_lists_exactly_the_front_door_s_tools() {
    let door = door_tools(&read("registry/doors.toml"), "mcp-front-door");
    assert!(!door.is_empty());
    assert_eq!(listed_tools(&read(SKILL)), door);
}

/// A skill's front matter: what lies between its opening "---" line and the
/// next "---" line, or `None` if either is missing.
fn front_matter(skill: &str) -> Option<&str> {
    skill
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map(|(front, _)| front)
}

#[test]
fn front_matter_needs_both_delimiters() {
    assert_eq!(front_matter("---\nname: a\n---\n# A\n"), Some("name: a"));
    assert_eq!(front_matter("---\nname: a\n# A\n"), None);
    assert_eq!(front_matter("name: a\n---\n# A\n"), None);
}

#[test]
fn the_skill_starts_with_its_name_and_description() {
    let skill = read(SKILL);
    let front = front_matter(&skill).expect("the skill starts with front matter between --- lines");
    assert!(
        front.lines().any(|l| l == "name: visit-downdelving"),
        "{front}"
    );
    assert!(
        front.lines().any(|l| l
            .strip_prefix("description: ")
            .is_some_and(|d| d.len() > 40)),
        "{front}"
    );
}

#[test]
fn the_skill_is_linked_from_the_readme_and_the_structure_map() {
    for doc in ["README.md", "STRUCTURE.md"] {
        assert!(read(doc).contains(SKILL), "{doc} does not link {SKILL}");
    }
}
