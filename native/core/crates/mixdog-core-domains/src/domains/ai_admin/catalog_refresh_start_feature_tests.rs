//! The catalog refresh the readiness starts when providers are made ready: it runs once, a second ready call during it joins it,
//! a change of the provider set during it starts another, and its completion re-warms the model list.

use std::sync::atomic::Ordering;

use serde_json::json;

use super::model_list_rig::{custom_discovery, rig, seeds};

/// Lets the work the refresh started run to its end (the re-warm's load, and a refresh that load started): the endpoint's
/// arrivals as they stand once nothing is left to run.
async fn quiet(rig: &super::model_list_rig::Rig) -> usize {
    // A timer that just became due starts its refresh on its own task.
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    rig.readiness.settle_refreshes().await;
    rig.service.settle_warm().await;
    rig.readiness.settle_refreshes().await;
    rig.hits.load(Ordering::SeqCst)
}

#[tokio::test]
async fn a_refresh_whose_endpoint_fails_still_re_warms_once_and_a_later_read_asks_the_endpoint_again() {
    let mut scenario = custom_discovery();
    scenario["stub"] = json!({ "/c/v1/models": { "__status": 500 } });
    // No model of its own: a failed discovery with a manual model still lists that one, which is an answer.
    scenario["agent"]["providers"]["custom-dddd"].as_object_mut().unwrap().remove("modelOverrides");
    let rig = rig(&scenario, &seeds(), false).await;
    rig.bind_rewarm();
    rig.readiness.ensure_providers_ready(None).await.unwrap();
    let settled = quiet(&rig).await;
    assert!(settled >= 1, "the refresh asked the endpoint");
    assert_eq!(rig.rewarms.load(Ordering::SeqCst), 1, "a failed refresh settles and re-warms like a good one");
    if let Ok(rows) = rig.service.rows(false, false).await {
        assert!(rows.iter().all(|row| row["id"] != "disc-a"), "nothing the failed endpoint did not list: {rows:?}");
    }
    assert!(rig.hits.load(Ordering::SeqCst) > settled, "the failed models were not cached: the read asked again");
}
