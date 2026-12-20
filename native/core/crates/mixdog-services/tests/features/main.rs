//! Feature tests of `mixdog-services` through its public API (and its `test-support` feature).

#[cfg(not(all(feature = "assigned-pg-port", feature = "test-support")))]
compile_error!(
    "mixdog-services' tests need its test features: run them through cargo-gate, or add `--features mixdog-services/assigned-pg-port,mixdog-services/test-support`"
);

mod bots_delivery;
mod channels;
mod connectors;
mod hugging_face;
mod import;
mod local_provider;
mod media_adapters;
mod media_catalog;
mod media_lanes;
mod media_provider_layer;
mod media_store;
mod media_tool;
mod media_upstream;
mod memory_cycle_rules;
mod memory_cycles;
mod memory_ingest_shape;
mod memory_session_search;
mod native_asset;
mod scheduler;
mod tidy;
mod voice;

#[path = "../auto_effort_label_matches_judge.rs"]
mod auto_effort_label_matches_judge;
