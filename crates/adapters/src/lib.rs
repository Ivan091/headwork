//! Everything headwork does to the outside world: process trees, the terminal host, the Claude runtime and worktrees.
//!
//! Each concern sits behind a small type or trait, so the binary's lifecycle code can be tested with
//! [`host::fake::FakeHost`] and temporary folders.

pub mod branches;
pub mod disk;
pub mod elevation;
pub mod forge;
pub mod gate;
pub mod git;
pub mod gitfiles;
pub mod host;
pub mod host_close_log;
pub mod jobhold;
pub mod notes;
mod pr_files;
pub mod proc;
pub mod release;
pub mod runtime;
pub mod shell;
pub mod spawn;
pub mod spawns;
pub mod ssh;
pub mod std_handles;
pub mod test_guard;
#[cfg(test)]
mod test_tmp;
pub mod timed;
pub mod trust;
pub mod workflows;
pub mod worktree;
