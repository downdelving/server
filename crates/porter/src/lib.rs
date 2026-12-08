//! The porter (RFD 0019; RFD 0008 I3): the separate process that performs
//! sign-in, reads the allowlist and has the server issue passes.
//!
//! It is `downdelving-porter`, this crate's one binary (M6). It links
//! neither the world loop nor the store (M6; RFD 0006 P3), and runs or
//! links no git: it reads the allowlist snapshot that
//! `scripts/allowlist-snapshot` writes ([`snapshot`]), and reaches the
//! server only through the interface ([`interface`]), whose wire format the
//! server defines (`crates/downdelving/src/interface.rs`).
//!
//! What it does, in one pass (M8 to M14): it serves its four pages on
//! `127.0.0.1:<port>` alone ([`serve`], [`porter`], [`pages`], [`http`]);
//! takes a listed `did:plc`; signs the visitor in at their own provider by
//! atproto OAuth with the `atproto` scope alone, as a localhost public
//! client ([`oauth`], [`jose`], [`fetch`]); checks that the provider that
//! answered is that DID's; ends the provider session where it is offered,
//! and drops every token and the DPoP key; then has the server `admit` a
//! new pass's hash, and shows the pass once, in the page that finished the
//! sign-in ([`secret`]). Its only file is its log ([`log`]).
//!
//! # What it is not
//!
//! It is no front door, operator command or back door (M9, approved by name
//! in RFD 0019's Decision, item 4): it opens no world session, takes no
//! command, and has no page beyond `/`, `/callback`, `/passes` and
//! `/revoke`. Nothing is hosted, and it calls out only as M8 says (M10).
//!
//! # What still rests on honesty (M5, M16, M18)
//!
//! No project session may enter a sign-in at a porter, drive or read a
//! browser on its pages or the provider's, connect to the server's socket
//! or read the porter's memory or data, where a real provider is used or
//! his DID is listed (M5). While any session can run as the porter's user,
//! nothing here enforces that. The tests use a fake provider and fake DIDs
//! only.

pub mod config;
pub mod fetch;
pub mod harden;
pub mod http;
pub mod interface;
pub mod jose;
pub mod log;
pub mod oauth;
pub mod pages;
pub mod porter;
pub mod secret;
pub mod serve;
pub mod snapshot;
