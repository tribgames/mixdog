#[cfg(all(test, not(all(feature = "assigned-pg-port", feature = "test-support"))))]
compile_error!(
    "mixdog-services' tests need its test features: run them through cargo-gate, or add `--features mixdog-services/assigned-pg-port,mixdog-services/test-support`"
);

pub mod bots;
pub mod channels;
pub mod connectors;
pub mod effort_judge;
pub mod import;
pub(crate) mod lane;
pub mod local_provider;
pub mod media;
pub mod memory;
pub(crate) mod model_host;
pub mod model_install;
pub mod native_asset;
pub(crate) mod params;
#[cfg(test)]
pub(crate) mod paused_loopback;
pub mod scheduler;
pub mod task_reports;
pub mod tidy;
pub mod tool_state;
pub mod voice;
pub mod webhooks;
