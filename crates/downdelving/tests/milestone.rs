//! The first milestone's definition of done (RFD 0006, P30), driven through
//! the real binary: one `connect` process, as an agent's harness would run
//! it, talking to `serve` for all four steps.

mod common;

use common::{Client, Scratch, Server, wait_for};
use serde_json::{Value, json};

const CHANGED: &str = "A changed room, rewritten while the server ran.";
const NEVER: &str = "This text belongs to a world that must not load.";

/// The run and session of the newest tool call in the use log.
fn last_session(s: &Scratch) -> (Value, Value) {
    let log = s.use_log();
    let call = log
        .iter()
        .rev()
        .find(|e| e["event"] == "call")
        .expect("the use log has calls");
    (call["run"].clone(), call["session"].clone())
}

#[test]
fn milestone_four_steps() {
    let s = Scratch::new("ms");
    assert_eq!(std::fs::read_dir(s.data()).unwrap().count(), 0);

    let mut server = Server::start(&s);
    let mut client = Client::start(&s);
    let connect_pid = client.child.id();
    client.initialize();
    let tools = client.request("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["look", "go"]);

    // Step 1. From an empty data directory: `look` shows the first place;
    // `go` and `look` show the second.
    let here = client.look();
    assert!(here.starts_with("First Room\n"), "{here}");
    assert!(here.contains("- east: A doorway to the east."), "{here}");
    let (went, is_error) = client.call("go", json!({ "exit": "east" }));
    assert!(!is_error, "{went}");
    assert!(went.starts_with("You go east.\n\nSecond Room\n"), "{went}");
    let here = client.look();
    assert!(here.starts_with("Second Room\n"), "{here}");

    // Step 2. The server is killed without warning and restarted; `look`
    // shows the second place. The killed server leaves its socket behind,
    // which the new one must clear.
    server.kill();
    assert!(s.socket().exists(), "a SIGKILLed server leaves its socket");
    drop(server);
    let server = Server::start(&s);
    let here = client.look();
    assert!(here.starts_with("Second Room\n"), "{here}");
    assert!(here.contains("A second plain room"), "{here}");

    // Step 3. A description is changed in the world directory and the server
    // is signalled to reload; `look` shows the new text, and the session was
    // never dropped: the same `connect` process, and the same server-side
    // session in the use log before and after.
    let session = last_session(&s);
    s.edit_world(
        "areas/test/places/second.md",
        "A second plain room, also used for testing.",
        CHANGED,
    );
    server.signal("HUP");
    wait_for("the reload to take effect", || {
        client.look().contains(CHANGED)
    });
    assert_eq!(last_session(&s), session, "the session was dropped");
    assert!(client.is_running());
    assert_eq!(client.child.id(), connect_pid);

    // Step 4. An exit is pointed at nothing; `check` fails, the reload is
    // refused, and the server goes on serving the old world.
    s.edit_world(
        "areas/test/places/first.md",
        "to = \"areas/test/places/second\"",
        "to = \"areas/test/places/nowhere\"",
    );
    s.edit_world("areas/test/places/second.md", CHANGED, NEVER);
    let out = std::process::Command::new(common::bin())
        .arg("check")
        .arg(s.world())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success(),
        "check passed a broken world:\n{stdout}"
    );
    assert!(
        stdout.contains("error: areas/test/places/first.md: exit `east` leads to `areas/test/places/nowhere`, which is not a place"),
        "{stdout}"
    );

    let refusals = || s.server_log().matches("reload refused").count();
    let before = refusals();
    server.signal("HUP");
    wait_for("the reload to be refused", || refusals() > before);
    let here = client.look();
    assert!(here.contains(CHANGED), "{here}");
    assert!(!here.contains(NEVER), "{here}");
    // The old world's exits still work: west, then the first room's exit
    // east, which in the refused world would lead nowhere.
    let (went, is_error) = client.call("go", json!({ "exit": "west" }));
    assert!(!is_error && went.contains("First Room"), "{went}");
    let (went, is_error) = client.call("go", json!({ "exit": "east" }));
    assert!(!is_error && went.contains(CHANGED), "{went}");
    assert_eq!(last_session(&s), session, "the session was dropped");
    assert!(client.is_running());
}
