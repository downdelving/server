//! The porter (RFD 0019; RFD 0008 I3): the separate process that performs
//! sign-in, reads the allowlist and has the server issue passes.
//!
//! This crate links neither the world loop nor the store (M6; RFD 0006 P3).
//! It reads the allowlist snapshot that `scripts/allowlist-snapshot` writes
//! ([`snapshot`]), in the format the server defines
//! (`crates/downdelving/src/allowlist.rs`).

pub mod snapshot;
