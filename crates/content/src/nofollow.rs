//! Opening a file without following a link, with std alone.
//!
//! std names no `O_NOFOLLOW`, and this workspace forbids `unsafe`, so neither
//! the `libc` crate's calls (`openat`, `openat2`) nor its constants are used.
//! The flags are passed through `OpenOptionsExt::custom_flags`, with their
//! values for each supported target written out here (checked against `libc`
//! 0.2.191). A target not listed does not build, rather than build without
//! the guard; [`tests`] proves on every target the suite runs on that the
//! values do what they say.
//!
//! What these flags give:
//!
//! - [`NOFOLLOW`]: if the path's last component is a symbolic link, the open
//!   fails (`ELOOP`) instead of following it.
//! - [`NONBLOCK`]: opening a FIFO returns at once instead of waiting for a
//!   writer. It changes nothing for a regular file.
//! - [`NOFOLLOW_ANY`] (macOS only; 0 elsewhere): the open fails if *any*
//!   component of the path is a link, the last included. macOS refuses it
//!   combined with `O_NOFOLLOW` (`EINVAL`), so it is used instead of it. Linux has this only through
//!   `openat2(RESOLVE_NO_SYMLINKS)`, which std cannot reach, so there a link
//!   in a directory above the file is caught only by looking again after the
//!   open (see the loader).

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
mod values {
    pub const NOFOLLOW: i32 = 0x100;
    pub const NONBLOCK: i32 = 0x4;
}

#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )
))]
mod values {
    pub const NOFOLLOW: i32 = 0o100000;
    pub const NONBLOCK: i32 = 0o4000;
}

#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    any(
        target_arch = "x86",
        target_arch = "x86_64",
        target_arch = "riscv32",
        target_arch = "riscv64",
        target_arch = "s390x",
        target_arch = "loongarch64"
    )
))]
mod values {
    pub const NOFOLLOW: i32 = 0o400000;
    pub const NONBLOCK: i32 = 0o4000;
}

pub use values::{NOFOLLOW, NONBLOCK};

/// Refuse a link anywhere in the path (macOS 11 and later).
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub const NOFOLLOW_ANY: i32 = 0x2000_0000;
/// Not available on this target: no flag.
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub const NOFOLLOW_ANY: i32 = 0;

/// Opens `path` for reading without following a link as its last component,
/// and without blocking on a FIFO. With `anywhere`, also refuses a link in
/// any directory above it where the system can (macOS); `path` must then
/// already be free of links, such as a canonical path.
///
/// The caller must still check what it opened (`File::metadata`): this
/// returns a FIFO, socket or device as readily as a regular file.
pub fn open_read(path: &Path, anywhere: bool) -> io::Result<File> {
    // macOS refuses the two together (EINVAL); the first covers the last
    // component as well.
    let nofollow = if anywhere && NOFOLLOW_ANY != 0 {
        NOFOLLOW_ANY
    } else {
        NOFOLLOW
    };
    OpenOptions::new()
        .read(true)
        .custom_flags(nofollow | NONBLOCK)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Read;
    use std::path::PathBuf;

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn dir(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("dd-nofollow-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Dir(fs::canonicalize(&d).unwrap())
    }

    #[test]
    fn a_final_link_is_not_followed() {
        let d = dir("final");
        fs::write(d.0.join("target"), "TARGET").unwrap();
        std::os::unix::fs::symlink(d.0.join("target"), d.0.join("link")).unwrap();
        assert!(open_read(&d.0.join("link"), false).is_err());
        assert!(open_read(&d.0.join("link"), true).is_err());
        let mut text = String::new();
        open_read(&d.0.join("target"), true)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "TARGET");
    }

    #[test]
    fn a_fifo_opens_without_blocking() {
        let d = dir("fifo");
        let fifo = d.0.join("pipe");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(open_read(&fifo, false).map(|f| f.metadata().unwrap().is_file()));
        });
        let opened = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("opening a FIFO blocked");
        assert!(!opened.unwrap(), "a FIFO is not a regular file");
    }

    /// Where the system offers it, a link above the file is refused too.
    #[test]
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn a_link_above_is_not_followed_where_the_system_can() {
        let d = dir("above");
        fs::create_dir(d.0.join("real")).unwrap();
        fs::write(d.0.join("real/file"), "x").unwrap();
        std::os::unix::fs::symlink(d.0.join("real"), d.0.join("linked")).unwrap();
        assert!(open_read(&d.0.join("linked/file"), false).is_ok());
        assert!(open_read(&d.0.join("linked/file"), true).is_err());
    }
}
