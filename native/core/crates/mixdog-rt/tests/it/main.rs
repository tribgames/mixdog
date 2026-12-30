//! One test binary for the crate's integration tests: each extra binary is one more link of the whole dependency graph.
//! nextest runs every test in its own process, so a test still runs alone in its program. mixdog-rt-feature-off
//! builds the same files (feature-off/tests/it/main.rs).

#[path = "../blocking_pool.rs"]
mod blocking_pool;
#[path = "../elastic.rs"]
mod elastic;
#[path = "../executors.rs"]
mod executors;
#[path = "../foreground.rs"]
mod foreground;
#[path = "../lane_wedged.rs"]
mod lane_wedged;
#[path = "../submit_wait.rs"]
mod submit_wait;
#[path = "../ticker.rs"]
mod ticker;
