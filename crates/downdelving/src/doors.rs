//! The table of every door this binary exposes, printed by `doors`.
//!
//! RFD 0006 (P30) and RFD 0011 ask that a reviewer can hold what a build
//! exposes against `registry/back-doors.toml` in `downdelving/rfd`. Until a
//! build check automates that, a reviewer runs `downdelving doors` and
//! compares by hand. The output is TOML, one `[[door]]` table per door, keys
//! in a fixed order, so two builds' outputs can be compared with `diff`.
//!
//! The values come from the constants the door itself is built from (its
//! modes, paths and tool list), so this table cannot claim one thing while
//! the door does another.

use std::fmt::Write;

use crate::door::{DIR_MODE, SOCKET_DIR, SOCKET_MODE, SOCKET_NAME};
use crate::mcp::TOOL_NAMES;
use crate::uselog::USE_LOG;

/// Every door, as TOML.
pub fn table() -> String {
    let mut tools: Vec<&str> = TOOL_NAMES.to_vec();
    tools.sort_unstable();
    let tools = tools
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(", ");

    let mut out = String::new();
    out.push_str("# Doors exposed by this build of downdelving.\n");
    out.push_str("# Compare with registry/back-doors.toml in downdelving/rfd.\n");
    out.push_str("# There is no other listener: no TCP, no HTTP.\n\n");
    let _ = writeln!(out, "[[door]]");
    let _ = writeln!(out, "id = \"milestone-socket-door\"");
    let _ = writeln!(out, "kind = \"tool\"");
    let _ = writeln!(out, "protocol = \"mcp\"");
    let _ = writeln!(out, "transport = \"unix-socket\"");
    let _ = writeln!(out, "socket = \"<data>/{SOCKET_DIR}/{SOCKET_NAME}\"");
    let _ = writeln!(out, "socket_mode = \"{SOCKET_MODE:04o}\"");
    let _ = writeln!(out, "directory_mode = \"{DIR_MODE:04o}\"");
    let _ = writeln!(out, "authentication = \"none\"");
    let _ = writeln!(out, "tools = [{tools}]");
    let _ = writeln!(out, "use_log = \"<data>/{USE_LOG}\"");
    out
}
