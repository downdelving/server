//! The one table of every door this binary exposes (RFD 0011, Z5), and what
//! `doors` prints of it.
//!
//! The code that binds the listener (`door::bind`) and the code that
//! dispatches a request (`door::serve_connection` and what it calls) take a
//! row of [`DOORS`] and nothing else, and `doors` prints the same rows: the
//! socket and its modes, the methods the dispatcher answers, and the tools
//! and arguments `tools/list` gives and `tools/call` checks. So the printed
//! table cannot claim one thing while the door does another.
//!
//! No door depends on a compile-time feature or an environment variable, and
//! none is enabled by a setting, so every row is always printed and none
//! carries `setting`.
//!
//! The table also holds the internal interfaces this binary can serve (RFD
//! 0011 Z1), [`INTERFACES`]: today the porter's (RFD 0019 M11), which
//! `interface.rs` serves and `door::bind_interface` binds, from its row and
//! nothing else. Each is printed as an `[[interface]]` table with its name
//! and its RFD's number, which is all format 1 carries (`rfd-check doors`
//! fails unless that RFD is accepted or committed, Z6). An interface is not
//! a back door and has no registry entry: Z1 makes it a class of its own,
//! with two members, and M11 is the porter's. Its socket, modes, operations
//! and the setting that turns it on are printed as comments, since format 1
//! has no keys for them; printing the setting as a key needs `rfd-check`'s
//! format to carry one, which is owned tooling (M11, "Printing it").
//! Meanwhile a reviewer checks the deployment files by hand (RFD 0008
//! I18).
//!
//! The output is format 1, which `rfd-check doors --exposed` in
//! `downdelving/rfd` reads and compares with `registry/back-doors.toml`
//! (RFD 0011, Z6; the format is defined in that repository's
//! `tools/rfd-check/src/exposed.rs`). It is TOML, keys in a fixed order and
//! lists sorted, so two builds' outputs can be compared with `diff`.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::mcp::{Method, TOOLS, Tool};
use crate::uselog::USE_LOG;

/// How a door is reached. `door::bind` matches on it, so a door reached
/// another way is a new variant there and here, and a new value in `doors`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// A Unix-domain socket in the data directory (RFD 0011, Z8).
    UnixSocket,
}

impl Transport {
    /// The name `doors` prints, from the registry's closed list.
    pub fn name(self) -> &'static str {
        match self {
            Transport::UnixSocket => "unix-socket",
        }
    }
}

/// One door: everything the listener and the dispatcher are given.
///
/// `doors` also prints `kind = "tool"`, `protocol = "mcp"` and
/// `authentication = "none"` for every door: no other kind, protocol or
/// authentication exists in this binary.
#[derive(Debug)]
pub struct Door {
    /// The id of its entry in `registry/back-doors.toml`.
    pub id: &'static str,
    pub transport: Transport,
    /// The socket's directory, under the data directory.
    pub socket_dir: &'static str,
    /// The socket's file name in `socket_dir`.
    pub socket_name: &'static str,
    /// Mode of the socket.
    pub socket_mode: u32,
    /// Mode of `socket_dir`.
    pub directory_mode: u32,
    /// The JSON-RPC methods the door answers; every other is logged and
    /// refused.
    pub methods: &'static [Method],
    /// The tools `tools/list` gives and `tools/call` reaches.
    pub tools: &'static [Tool],
}

impl Door {
    /// The socket's path under the data directory `data`.
    pub fn socket_path(&self, data: &Path) -> PathBuf {
        data.join(self.socket_dir).join(self.socket_name)
    }
}

/// The milestone's door (RFD 0006, P30): MCP over a Unix-domain socket,
/// `<data>/door/world.sock`, mode 0600, in a directory of mode 0700, with no
/// authentication. See `crate::door`.
pub static MILESTONE_SOCKET_DOOR: Door = Door {
    id: "milestone-socket-door",
    transport: Transport::UnixSocket,
    socket_dir: "door",
    socket_name: "world.sock",
    socket_mode: 0o600,
    directory_mode: 0o700,
    methods: &[
        Method::Initialize,
        Method::Ping,
        Method::ToolsList,
        Method::ToolsCall,
        Method::Notifications,
    ],
    tools: TOOLS,
};

/// Every door this binary can expose. There is no other listener but the
/// internal interfaces below: no TCP, no HTTP.
pub static DOORS: &[&Door] = &[&MILESTONE_SOCKET_DOOR];

/// One internal interface (RFD 0011 Z1): everything its listener and its
/// dispatcher are given.
#[derive(Debug)]
pub struct Interface {
    /// Its name in Z1's class: `porter` or `courier`.
    pub name: &'static str,
    /// The RFD that builds it.
    pub rfd: u32,
    /// The socket's directory, under the data directory.
    pub socket_dir: &'static str,
    /// The socket's file name in `socket_dir`.
    pub socket_name: &'static str,
    /// Mode of the socket.
    pub socket_mode: u32,
    /// Mode of `socket_dir`.
    pub directory_mode: u32,
    /// The operations it carries out; every other request is refused.
    pub operations: &'static [&'static str],
    /// The setting that turns it on; it is off without it.
    pub setting: &'static str,
}

impl Interface {
    /// The socket's path under the data directory `data`.
    pub fn socket_path(&self, data: &Path) -> PathBuf {
        data.join(self.socket_dir).join(self.socket_name)
    }
}

/// The porter's requests to the server (RFD 0019 M11): JSON, one a line, on
/// `<data>/porter/porter.sock`, mode 0600, in a directory of mode 0700, off
/// unless the configuration turns it on. See `crate::interface`.
pub static PORTER_INTERFACE: Interface = Interface {
    name: "porter",
    rfd: 19,
    socket_dir: "porter",
    socket_name: "porter.sock",
    socket_mode: 0o600,
    directory_mode: 0o700,
    operations: &["admit", "passes", "revoke", "revoke-pass"],
    setting: "[porter] interface = true, in the configuration read at start",
};

/// Every internal interface this binary can serve.
pub static INTERFACES: &[&Interface] = &[&PORTER_INTERFACE];

/// A TOML basic string. Every escape `serde_json` writes is also one of TOML's.
fn quote(s: &str) -> String {
    Value::String(s.to_string()).to_string()
}

fn list(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(", "))
}

/// Every door, as TOML at format 1.
pub fn table() -> String {
    let mut out = String::new();
    out.push_str("# Doors exposed by this build of downdelving, at format 1.\n");
    out.push_str("# Compare with registry/back-doors.toml in downdelving/rfd:\n");
    out.push_str("#   rfd-check doors --exposed <this output> --today <UTC date>\n");
    out.push_str("# There is no other listener but the internal interfaces: no TCP, no HTTP.\n\n");
    out.push_str("format = 1\n");
    for door in DOORS {
        let mut methods: Vec<&str> = door.methods.iter().map(|m| m.name()).collect();
        methods.sort_unstable();
        let _ = writeln!(out);
        let _ = writeln!(out, "[[door]]");
        let _ = writeln!(out, "id = {}", quote(door.id));
        let _ = writeln!(out, "kind = \"tool\"");
        let _ = writeln!(out, "protocol = \"mcp\"");
        let _ = writeln!(out, "transport = {}", quote(door.transport.name()));
        let _ = writeln!(
            out,
            "socket = {}",
            quote(&format!("<data>/{}/{}", door.socket_dir, door.socket_name))
        );
        let _ = writeln!(out, "socket_mode = \"{:04o}\"", door.socket_mode);
        let _ = writeln!(out, "directory_mode = \"{:04o}\"", door.directory_mode);
        let _ = writeln!(out, "authentication = \"none\"");
        let _ = writeln!(out, "use_log = {}", quote(&format!("<data>/{USE_LOG}")));
        let _ = writeln!(out, "methods = {}", list(methods.into_iter().map(quote)));
        let mut tools: Vec<&Tool> = door.tools.iter().collect();
        tools.sort_unstable_by_key(|t| t.name);
        for tool in tools {
            let arguments = tool.arguments.iter().map(|a| {
                format!(
                    "{{ name = {}, type = {} }}",
                    quote(a.name),
                    quote(a.ty.name())
                )
            });
            let _ = writeln!(out);
            let _ = writeln!(out, "[[door.tool]]");
            let _ = writeln!(out, "name = {}", quote(tool.name));
            let _ = writeln!(out, "arguments = {}", list(arguments));
        }
    }
    for iface in INTERFACES {
        let _ = writeln!(out);
        let _ = writeln!(out, "[[interface]]");
        let _ = writeln!(
            out,
            "# socket = \"<data>/{}/{}\", socket_mode = \"{:04o}\", directory_mode = \"{:04o}\"",
            iface.socket_dir, iface.socket_name, iface.socket_mode, iface.directory_mode
        );
        let _ = writeln!(
            out,
            "# operations = {}",
            list(iface.operations.iter().map(|o| quote(o)))
        );
        let _ = writeln!(out, "# off unless set: {}", iface.setting);
        let _ = writeln!(out, "name = {}", quote(iface.name));
        let _ = writeln!(out, "rfd = {}", iface.rfd);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The output in full, so that any change to what a build exposes shows
    /// in this test's diff.
    #[test]
    fn prints_format_1() {
        assert_eq!(
            table(),
            r#"# Doors exposed by this build of downdelving, at format 1.
# Compare with registry/back-doors.toml in downdelving/rfd:
#   rfd-check doors --exposed <this output> --today <UTC date>
# There is no other listener but the internal interfaces: no TCP, no HTTP.

format = 1

[[door]]
id = "milestone-socket-door"
kind = "tool"
protocol = "mcp"
transport = "unix-socket"
socket = "<data>/door/world.sock"
socket_mode = "0600"
directory_mode = "0700"
authentication = "none"
use_log = "<data>/use.log"
methods = ["initialize", "notifications/*", "ping", "tools/call", "tools/list"]

[[door.tool]]
name = "go"
arguments = [{ name = "exit", type = "identifier" }]

[[door.tool]]
name = "look"
arguments = []

[[interface]]
# socket = "<data>/porter/porter.sock", socket_mode = "0600", directory_mode = "0700"
# operations = ["admit", "passes", "revoke", "revoke-pass"]
# off unless set: [porter] interface = true, in the configuration read at start
name = "porter"
rfd = 19
"#
        );
    }
}
