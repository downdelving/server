//! "The porter sets no core dumps" (RFD 0019 M7).
//!
//! At start, before it reads anything, the porter sets its core-file limit
//! to zero, soft and hard, so a crash writes no image of its memory, which
//! may hold a sign-in's DPoP key or tokens. On Linux it also marks itself
//! not dumpable, which besides stops another process of its user, short of
//! the superuser, from attaching to it with `ptrace` and reading its memory.
//! That narrows M16's "reading the porter's memory", but does not close it,
//! and no enforcement is claimed (M16): a process of its user can still
//! replace its binary or stop it. This workspace forbids `unsafe`, so the
//! calls are made through `rustix`'s safe wrappers.

/// Sets no core dumps (see the module's documentation).
pub fn no_core_dumps() -> Result<(), String> {
    use rustix::process::{Resource, Rlimit, setrlimit};
    setrlimit(
        Resource::Core,
        Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    )
    .map_err(|e| format!("cannot turn core dumps off: {e}"))?;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
        .map_err(|e| format!("cannot mark the porter not dumpable: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn core_dumps_are_off_after() {
        super::no_core_dumps().unwrap();
        let limit = rustix::process::getrlimit(rustix::process::Resource::Core);
        assert_eq!(limit.current, Some(0));
        assert_eq!(limit.maximum, Some(0));
    }
}
