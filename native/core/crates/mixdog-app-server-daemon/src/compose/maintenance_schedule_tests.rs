#![allow(clippy::disallowed_methods, reason = "test setup under a tempdir, on the test thread")]
use std::time::Duration;

use futures::FutureExt;
use mixdog_core_base::maintenance::TaskOptions;

use super::*;

/// The composed core keeps its maintenance schedule, and lets go of it once it has stopped. The test holds no schedule itself, and the
/// core's own tasks, due by the real clock, stay out of its tick at 0.
#[test]
fn a_composed_core_runs_a_due_maintenance_task() {
    crate::compose_test_support::on_marked_runtime(async {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let stop = mixdog_rt::CancellationToken::new();
        let log = crate::daemon_log::DaemonLog::new(data.join("daemon.log"), tokens.maintenance_io, stop.clone());
        let config = tests::config_without_postgres(&data, dir.path(), log, stop, "the maintenance test must not install PostgreSQL");
        let core = mixdog_rt::time::timeout(Duration::from_secs(60), compose(&tokens, config)).await.expect("composed in time").unwrap();

        let schedule = || core.real.worktree_task.schedule().expect("the core keeps its schedule");
        let due = TaskOptions { interval: Duration::from_secs(3600), initial_delay: Duration::ZERO, on_error: None, needs_idle: false };
        let registration = schedule().register_task("due", Arc::new(|| async { Ok(()) }.boxed()), due, 0);
        let ticked = schedule().run_tasks(false, 0);
        assert_eq!(mixdog_rt::time::timeout(Duration::from_secs(30), ticked).await.expect("the tick ended").ran, ["due"]);

        mixdog_rt::time::timeout(Duration::from_secs(30), core.stop("maintenance test")).await.expect("the core stopped in time");
        core.close_data_files();
        drop(core);
        assert!(registration.schedule().is_none(), "nothing keeps the schedule after the core");
    });
}
