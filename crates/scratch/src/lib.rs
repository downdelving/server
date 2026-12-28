//! Names for tests' scratch directories.
//!
//! A test names its scratch directory after its process, so that two test
//! binaries running at once are very unlikely to share one. The pid alone
//! does not do that in a sandbox: each sandboxed command has its own pid
//! namespace, pids there are small, and two commands running at once can
//! both be pid 3. They then share `dd-front-open-3`, and one finds the
//! other's ledger locked.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// This process's tag: its pid and a stamp of when it first asked. The same
/// for every call in one process. Another process with the same pid almost
/// always gets a different one: the stamp wraps every 4.29 seconds, so two
/// share a tag only if they first ask a whole number of wraps apart, to the
/// nanosecond.
pub fn process_tag() -> String {
    static TAG: OnceLock<String> = OnceLock::new();
    TAG.get_or_init(|| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        tag_for(std::process::id(), now.as_nanos())
    })
    .clone()
}

/// The tag for `pid`, first asked at `nanos` past the epoch. The stamp keeps
/// only the low 32 bits of the nanoseconds, as eight hex digits, because a
/// Unix socket's path is limited to about 100 bytes.
fn tag_for(pid: u32, nanos: u128) -> String {
    format!("{pid}-{:08x}", nanos as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_process_gives_one_tag() {
        assert_eq!(process_tag(), process_tag());
    }

    #[test]
    fn the_tag_begins_with_the_pid() {
        let pid = std::process::id().to_string();
        assert!(process_tag().starts_with(&format!("{pid}-")));
    }

    #[test]
    fn one_pid_asking_a_nanosecond_apart_gets_two_tags() {
        assert_ne!(tag_for(3, 1_000_000_000), tag_for(3, 1_000_000_001));
    }

    /// The stamp is 32 bits of nanoseconds, so it wraps every 4.29 seconds.
    #[test]
    fn one_pid_asking_a_whole_wrap_apart_gets_one_tag() {
        let wrap = 1u128 << 32;
        assert_eq!(tag_for(3, 1_000_000_000), tag_for(3, 1_000_000_000 + wrap));
    }

    #[test]
    fn the_stamp_is_eight_hex_digits() {
        assert_eq!(tag_for(3, 0x1_2345_6789_abcd), "3-6789abcd");
        assert_eq!(tag_for(3, 1), "3-00000001");
    }
}
