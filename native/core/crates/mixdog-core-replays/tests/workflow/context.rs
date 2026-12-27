//! The pack summary and block against the Node golden (`fixtures/workflow-surface/context.json`,
//! `record-workflow-context.mjs`).

use mixdog_core_config::workflow::WorkflowPaths;

use mixdog_core::run_host::workflow_surface::context::WorkflowPacks;

/// A lane that cannot run the pack read is a typed failure, not the row of a missing pack.
#[tokio::test]
async fn a_refused_lane_read_is_a_typed_failure() {
    let lane = mixdog_rt::testing::tokens().interactive_io;
    let packs = WorkflowPacks::new(lane, WorkflowPaths { root: "root".into(), data: "data".into() });
    let _refusing = mixdog_rt::testing::refuse_jobs_on_this_thread();
    let failure = packs.active("review", true).await.expect_err("the lane refuses");
    assert!(failure.0.contains("could not be read"), "{failure}");
}
