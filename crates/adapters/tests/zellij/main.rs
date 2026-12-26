//! The Zellij adapter: parsers and the layout against saved `list-panes` output, and the command lines it sends, through a
//! recording runner.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on a bad fixture"
)]

#[path = "../common/mod.rs"]
mod common;
mod hidden;
mod host;
mod late;
mod notify;
mod parse;
mod sessions;
mod sidebar;
mod snapshot;
mod support;
mod tabs;
mod unread;
