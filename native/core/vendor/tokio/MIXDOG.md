# tokio 1.54.1, as modified for Mixdog

tokio 1.54.1 as published on crates.io (MIT, `LICENSE`), vendored so that a thread the OS refuses for want of memory does
not end the core. Upstream leaves a blocking task queued for the pool's running threads only when the refusal is
`WouldBlock`, which Windows never answers, and only when the pool has a thread; otherwise it panics ("OS can't spawn worker
thread"), and the core is built with `panic = "abort"`. The changes are marked `mixdog` in the sources.

## Changes

- `src/runtime/blocking/pool.rs`, `is_temporary_os_thread_error`: also true for `OutOfMemory` and, on Windows, for the
  codes 8, 14, 1450 to 1455 and 1816 (1455 is "the paging file is too small"). The task stays queued and runs on the next
  pool thread that is free. A refusal for any other reason is answered as upstream answers it.
- `src/runtime/blocking/pool.rs`, `LockedImpl::run_worker`, and `src/runtime/blocking/sharded.rs`,
  `ShardedImpl::run_worker` (a queue the environment variable `TOKIO_UNSTABLE_SHARDED_BLOCKING_QUEUE` selects): a thread
  whose keep-alive ran out ends only while another one is idle. Upstream ends all of them after 10 s without work, and the
  next task then finds a pool without a thread. The kept thread looks again after every keep-alive, so a keep-alive of zero
  would spin; nothing in the core sets one. A pool that never had a thread still starts none: `mixdog-rt` starts the first
  one of RT-C and RT-W with an empty task when it builds them (`crates/mixdog-rt/src/exec.rs`, `runtime`).
- `src/runtime/blocking/pool.rs`, `Handle::refuse_thread_starts` and its check in `Spawner::spawn_thread`: lets a test have
  thread starts refused with an OS error. Compiled with `debug_assertions` alone, so no release build has it.
- `Cargo.toml`: the test targets and dev-dependencies are dropped (`tests/`, `docs/` and `CHANGELOG.md` are not copied).

`crates/mixdog-rt/tests/blocking_pool.rs` covers the changes; without this copy it does not compile, so an update that takes
the registry's tokio instead is noticed. The copy can go when upstream queues the task for these errors and offers a way to
keep a pool thread.
