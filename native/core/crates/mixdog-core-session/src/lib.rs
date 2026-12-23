// The core's stderr is a file: on a full disk `eprintln!` panics and ends the process.
#![cfg_attr(not(any(test, feature = "test-support")), deny(clippy::print_stderr))]

pub mod project;
pub mod session;

// The test features come from the invocation: a dev-dependency on itself would first build the library a second time.
#[cfg(all(test, not(all(feature = "crash-gates", feature = "replay-settled", feature = "test-support", feature = "virtual-clock"))))]
compile_error!(
    "mixdog-core-session's tests need its test features ([package.metadata.mixdog] test-features in its Cargo.toml): run them through cargo-gate, or add `--features mixdog-core-session/crash-gates,mixdog-core-session/replay-settled,mixdog-core-session/test-support,mixdog-core-session/virtual-clock`"
);

/// What the replays in `crates/mixdog-core-session-replays` reach that no `pub` path offers: items declared `pub` in
/// modules that stay private, re-exported here only. Absent from every build without `test-support`, which build.rs
/// refuses in a release build.
#[cfg(feature = "test-support")]
pub mod replay_access {
    pub use crate::session::transcript::transcript_rows::{Restored, restore};
    pub use crate::session::worktree::worktree_reroot::{PromptReroot, PromptView, presented_workspace};
    pub use crate::session::worktree::worktree_setup_run::{OutputWindow, output_tail};
    pub use crate::session::worktree::worktree_state::plain;
}
