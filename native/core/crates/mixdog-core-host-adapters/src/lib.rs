//! The run host's adapters of outside hosts and services to the core's seams: the process services the turn-assembly
//! seams are built from, the model proxy and quota channel over the host channel, the isolated workers' process
//! manager, and the config domain's hosts. `mixdog-core` re-exports each module under `run_host`.

pub mod accounting_scope;
pub mod builder_env;
pub mod config_hosts;
pub mod hop_bindings;
pub mod host_info;
pub mod isolated_processes;
pub mod ladder_sources;
pub mod local_models;
#[cfg(test)]
mod model_proxy_behaviour_tests;
pub mod model_proxy_pc;
pub mod process;
pub mod proxy_providers;
pub mod quota_channel;
pub mod quota_usage;
pub mod single_flight;
pub mod step_judge;
pub mod vault;

use mixdog_core_host_media::media;
