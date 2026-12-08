//! The pass file's checks and the reading of the front door's lines (RFD
//! 0012 W5; RFD 0008 I6, step 6). Every pass here is fake.

use std::fs::{self, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::Command;

use serde_json::json;

use super::*;

const PASS: &str = "ddpass1_0000000000000000000000000000000000000000000000000001";

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("dd-connect-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    /// Writes `bytes` to `name`, created with `mode`.
    fn file(&self, name: &str, bytes: &[u8], mode: u32) -> PathBuf {
        let path = self.0.join(name);
        let _ = fs::remove_file(&path);
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&path)
            .unwrap();
        f.write_all(bytes).unwrap();
        // The process's umask may have narrowed the mode asked for.
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let mut pass = Pass::new();
    pass.read(path).map(|()| pass.bytes().to_vec())
}

#[test]
fn a_pass_alone_in_an_owner_only_file_is_read() {
    let d = Dir::new("ok");
    for (name, bytes) in [
        ("bare", PASS.to_string()),
        ("lf", format!("{PASS}\n")),
        ("crlf", format!("{PASS}\r\n")),
    ] {
        for mode in [0o600, 0o400] {
            let path = d.file(name, bytes.as_bytes(), mode);
            assert_eq!(read(&path).unwrap(), PASS.as_bytes(), "{name} {mode:o}");
        }
    }
}

#[test]
fn a_file_others_may_read_or_change_is_refused_without_its_contents() {
    let d = Dir::new("mode");
    for mode in [0o644, 0o640, 0o604, 0o620, 0o602, 0o660, 0o666] {
        let path = d.file("pass", PASS.as_bytes(), mode);
        let e = read(&path).unwrap_err();
        assert!(e.contains(&format!("mode {mode:04o}")), "{e}");
        assert!(e.contains("nothing was sent"), "{e}");
        assert!(!e.contains("0000001"), "{e}");
    }
}

#[test]
fn a_link_a_directory_or_a_fifo_is_refused() {
    let d = Dir::new("kinds");
    let target = d.file("real", PASS.as_bytes(), 0o600);
    let link = d.0.join("link");
    symlink(&target, &link).unwrap();
    assert!(read(&link).unwrap_err().contains("symbolic link"));

    let dir = d.0.join("dir");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let e = read(&dir).unwrap_err();
    assert!(e.contains("not a regular file"), "{e}");

    // Opened without waiting for a writer, then refused on what was opened.
    let fifo = d.0.join("fifo");
    assert!(
        Command::new("mkfifo")
            .arg("-m")
            .arg("600")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let e = read(&fifo).unwrap_err();
    assert!(e.contains("not a regular file"), "{e}");

    let e = read(&d.0.join("missing")).unwrap_err();
    assert!(e.contains("cannot be opened"), "{e}");
}

#[test]
fn a_file_that_is_not_one_pass_alone_is_refused_without_its_contents() {
    let d = Dir::new("shape");
    let long = format!("ddpass1_{}", "a".repeat(200));
    for bytes in [
        "",
        "\n",
        "ddpass1_",
        "ddpass1_\n",
        "secret-thing-not-a-pass",
        "ddpass1_abc def",
        "ddpass1_abc\nddpass1_def\n",
        "ddpass1_abc\n\n",
        " ddpass1_abc",
        "ddpass1_abc-def",
        long.as_str(),
    ] {
        let path = d.file("pass", bytes.as_bytes(), 0o600);
        let e = read(&path).unwrap_err();
        assert!(e.contains("nothing was sent"), "{bytes:?}: {e}");
        assert!(!e.contains("secret-thing") && !e.contains("abc"), "{e}");
    }
}

#[test]
fn a_refused_read_leaves_nothing_in_the_buffer() {
    let d = Dir::new("wipe");
    let path = d.file("pass", format!("{PASS} trailing").as_bytes(), 0o600);
    let mut pass = Pass::new();
    assert!(pass.read(&path).is_err());
    assert!(pass.bytes().is_empty());
}

#[test]
fn the_front_doors_lines_are_read_against_the_request() {
    let id = json!(7);
    let reply = r#"{"jsonrpc":"2.0","id":7,"result":{}}"#;
    assert_eq!(door_line(reply, &id), DoorLine::Reply);
    let tool_error =
        r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32001,"message":"Too many requests"}}"#;
    assert_eq!(door_line(tool_error, &id), DoorLine::Reply);

    assert_eq!(
        door_line(front::REFUSED.trim_end(), &id),
        DoorLine::PassRefused
    );
    for ended_id in [json!(7), Value::Null] {
        let line = mcp::error(ended_id, REFUSAL_CODE, front::ENDED).to_string();
        assert_eq!(door_line(&line, &id), DoorLine::Ended(REFUSAL_CODE));
    }
    for said in [
        front::BUSY,
        front::NOT_OPENED,
        front::TOO_LONG,
        front::STOPPED,
    ] {
        for with in [json!(7), Value::Null] {
            let line = mcp::error(with, REFUSAL_CODE, said).to_string();
            assert_eq!(
                door_line(&line, &id),
                DoorLine::Closing(REFUSAL_CODE, said.to_string())
            );
        }
    }
    // A refused opening carries a rendered event, and no id.
    let opening = mcp::error(Value::Null, REFUSAL_CODE, "server out: Too many.").to_string();
    assert_eq!(
        door_line(&opening, &id),
        DoorLine::Closing(REFUSAL_CODE, "server out: Too many.".to_string())
    );
    // A request the harness sent with no usable id is answered with none.
    let invalid = mcp::error(Value::Null, mcp::INVALID_REQUEST, front::NOT_A_MESSAGE).to_string();
    assert_eq!(door_line(&invalid, &Value::Null), DoorLine::Reply);

    assert_eq!(
        door_line(r#"{"jsonrpc":"2.0","id":8,"result":{}}"#, &id),
        DoorLine::OutOfStep
    );
    assert_eq!(door_line("not json", &id), DoorLine::OutOfStep);
}

#[test]
fn only_a_dead_pass_line_left_unasked_marks_the_pass() {
    let ended = format!("{}\n", mcp::error(Value::Null, REFUSAL_CODE, front::ENDED));
    assert!(says_pass_dead(ended.as_bytes()));
    assert!(says_pass_dead(front::REFUSED.as_bytes()));
    assert!(!says_pass_dead(b""));
    let busy = format!("{}\n", mcp::error(Value::Null, REFUSAL_CODE, front::BUSY));
    assert!(!says_pass_dead(busy.as_bytes()));
    assert!(!says_pass_dead(
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n"
    ));
}

#[test]
fn a_refused_pass_is_answered_per_request_and_not_presented_again() {
    let d = Dir::new("answer");
    let file = d.file("pass", PASS.as_bytes(), 0o600);
    let mut target = Target::Front {
        pass_file: file.clone(),
        dead: None,
    };
    let (a, b) = UnixStream::pair().unwrap();
    drop(b);
    let c = Connection {
        reader: BufReader::new(a.try_clone().unwrap()),
        writer: a,
        presented: Some(pass_hash(PASS)),
    };
    let (told, open) = target.answer(&c, json!(3), front::REFUSED.trim_end().to_string());
    assert!(!open);
    let told: Value = serde_json::from_str(&told).unwrap();
    assert_eq!(told["id"], 3);
    assert_eq!(told["error"]["code"], REFUSAL_CODE);
    let message = told["error"]["message"].as_str().unwrap();
    assert!(message.contains("refused the pass in"), "{message}");
    assert!(!message.contains("0000001"), "{message}");

    // The same pass is not presented again: the socket is not even dialled.
    let nowhere = d.0.join("no.sock");
    match target.open(&nowhere) {
        Err(Unopened::Pass(m)) => assert!(m.contains("does not present it again"), "{m}"),
        _ => panic!("the refused pass was presented again"),
    }
    // Another pass in the file is.
    d.file("pass", format!("{PASS}2").as_bytes(), 0o600);
    assert!(matches!(
        target.open(&nowhere),
        Err(Unopened::Unreachable(_))
    ));
}

#[test]
fn the_milestone_door_relays_every_line_as_it_is() {
    let mut target = Target::Milestone;
    let (a, _b) = UnixStream::pair().unwrap();
    let c = Connection {
        reader: BufReader::new(a.try_clone().unwrap()),
        writer: a,
        presented: None,
    };
    let line = front::REFUSED.trim_end().to_string();
    assert_eq!(target.answer(&c, json!(1), line.clone()), (line, true));
}
