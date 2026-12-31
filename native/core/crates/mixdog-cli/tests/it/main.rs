//! One test binary for the crate's integration tests: each extra binary is one more link of the whole dependency graph.
//! nextest runs every test in its own process, so a test still runs alone in its program.

#[path = "../acp_mcp_bridge.rs"]
mod acp_mcp_bridge;
#[path = "../core_restarts/mod.rs"]
mod core_restarts;
#[cfg(windows)]
#[path = "../crash_record.rs"]
mod crash_record;
#[path = "../graph_worker.rs"]
mod graph_worker;
#[path = "../helpers.rs"]
mod helpers;
#[path = "../left_running.rs"]
mod left_running;
#[cfg(target_os = "macos")]
#[path = "../nano_zone.rs"]
mod nano_zone;
#[path = "../search_worker.rs"]
mod search_worker;
