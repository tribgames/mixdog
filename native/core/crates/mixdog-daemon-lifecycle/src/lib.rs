//! Daemon lifecycle, ownership, prior-owner verdict, discovery, control server, logging,
//! startup gating, crash records, and `server-ensure`.

// The core's stderr is a file: on a full disk `eprintln!` panics and ends the process.
#![cfg_attr(not(any(test, feature = "test-support")), deny(clippy::print_stderr))]

pub mod acquired;
pub mod barrier;
pub mod compat;
pub mod control;
pub mod crash_record;
pub mod daemon_log;
pub mod discovery;
pub mod lifecycle;
pub mod ownership;
#[cfg(any(test, feature = "test-support"))]
pub mod program_folder;
pub mod server_ensure;
pub mod signals;
pub mod stale_temps;
pub mod startup;
pub mod stop_watch;
pub mod telemetry;
pub mod verdict;
