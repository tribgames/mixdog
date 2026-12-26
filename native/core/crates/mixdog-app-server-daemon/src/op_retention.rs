//! The retention of the domain op records (P §9.5): each scope's gate keeps 7 days and its newest 10,000 ops, and this task deletes
//! the rest while the core is idle. A thread's ops end with its log.

use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use mixdog_core_base::maintenance::Clock;
use mixdog_core_base::maintenance::ErrorSink;
use mixdog_core_base::maintenance::MaintenanceSchedule;
use mixdog_core_base::maintenance::TaskOptions;
use mixdog_core_base::ops::OpGate;

const INTERVAL: Duration = Duration::from_secs(60 * 60);
const INITIAL_DELAY: Duration = Duration::from_secs(5 * 60);

pub fn register(schedule: &Arc<MaintenanceSchedule>, gates: Vec<(&'static str, OpGate)>, clock: &Clock, log: ErrorSink) {
    let now = clock();
    let clock = clock.clone();
    let run = Arc::new(move || prune(gates.clone(), u64::try_from(clock()).unwrap_or(0)).boxed());
    let _ = schedule.register_task(
        "op-retention",
        run,
        TaskOptions { interval: INTERVAL, initial_delay: INITIAL_DELAY, on_error: Some(log), needs_idle: true },
        now,
    );
}

/// Each scope drops one batch of what is over its bound, the next run the next one, so other writes get the writer between them. One
/// failing scope leaves the others their turn.
async fn prune(gates: Vec<(&'static str, OpGate)>, now_ms: u64) -> Result<(), String> {
    let mut failed = Vec::new();
    for (scope, gate) in gates {
        if let Err(error) = gate.prune_step(now_ms).await {
            failed.push(format!("{scope}: {error}"));
        }
    }
    if failed.is_empty() { Ok(()) } else { Err(format!("op record cleanup failed: {}", failed.join("; "))) }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::ops::OpScope;
    use mixdog_core_base::ops::StateOpStore;
    use mixdog_store::state::CoreState;
    use mixdog_store::state::OpRow;
    use mixdog_store::state::OpRowState;

    use super::*;

    const NOW_MS: u64 = 1_793_306_570_000;
    const KEPT: usize = 10_000;

    #[tokio::test]
    async fn the_schedule_prunes_the_op_records_of_every_scope_to_their_bound_a_batch_a_run() {
        const SCOPES: [&str; 2] = ["config", "agents"];
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let state = CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &dir.path().join("core.sqlite")).unwrap().0;
        let month_ago = NOW_MS - 30 * 24 * 60 * 60 * 1000;
        let mut gates = Vec::new();
        for scope in SCOPES {
            state
                .write(move |tx| {
                    (0..KEPT as u64 + 600).try_for_each(|n| {
                        let ms = month_ago + n;
                        let row = OpRow {
                            method: "config/set".into(),
                            payload_digest: "d".into(),
                            state: OpRowState::Applied,
                            outcome: None,
                            created_at: ms as i64,
                            completed_at: Some(ms as i64),
                        };
                        tx.put_op(scope, &format!("{:08x}-{:04x}-7000-8000-{n:012x}", ms >> 16, ms & 0xffff), &row)
                    })
                })
                .await
                .unwrap();
            let store = Arc::new(StateOpStore::new(state.clone(), scope.into()));
            gates.push((scope, OpGate::domain(OpScope::Domain(scope.into()), store).await.unwrap()));
        }

        let schedule = MaintenanceSchedule::new();
        let clock: Clock = Arc::new(|| NOW_MS as i64);
        register(&schedule, gates, &clock, Arc::new(|error: &str| panic!("{error}")));
        let over = async |scope: &str, n: usize| state.nth_newest_ms(scope, KEPT + n).await.unwrap().is_some();
        assert_eq!(schedule.run_tasks(true, NOW_MS as i64).await.ran, ["op-retention"]);
        for scope in SCOPES {
            assert_eq!([over(scope, 100).await, over(scope, 101).await], [true, false], "{scope}: one batch is gone");
        }
        assert_eq!(schedule.run_tasks(true, NOW_MS as i64).await.ran, ["op-retention"]);
        for scope in SCOPES {
            assert_eq!([over(scope, 0).await, over(scope, 1).await], [true, false], "{scope}: the newest stay, the rest are gone");
        }
    }
}
