//! mixdog-rt's integration tests without `virtual-clock`, in one binary as mixdog-rt builds them (tests/it/main.rs there).

#[path = "../../../tests/blocking_pool.rs"]
mod blocking_pool;
#[path = "../../../tests/elastic.rs"]
mod elastic;
#[path = "../../../tests/executors.rs"]
mod executors;
#[path = "../../../tests/lane_wedged.rs"]
mod lane_wedged;
#[path = "../../../tests/submit_wait.rs"]
mod submit_wait;
#[path = "../../../tests/ticker.rs"]
mod ticker;
