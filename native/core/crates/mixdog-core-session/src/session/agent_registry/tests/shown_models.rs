//! The model a worker row shows while idle, running and closed.

use super::*;

/// An idle worker moved onto another model for its next turn shows that model before the turn starts: on its card and
/// on its row, with the pick's effort and Fast.
#[tokio::test(start_paused = true)]
async fn an_idle_worker_shows_the_model_held_for_its_next_turn() {
    let world = ShownWorld::up().await;
    assert_eq!(world.shown().await, ((Some("m-a".into()), Some("high".into()), false), json!("m-a")));
    world.hold("m-b").await;
    assert_eq!(world.shown().await, ((Some("m-b".into()), Some("low".into()), true), json!("m-b")));
}

/// A running worker shows the model its turn was admitted with, from the turn's start, even before the session took it; a
/// model picked meanwhile shows only once that turn is over.
#[tokio::test(start_paused = true)]
async fn a_running_worker_shows_its_turns_model_until_the_turn_ends() {
    use crate::eventually_on;
    use crate::session::tests::idle;
    use crate::session::tests::turn;

    let world = ShownWorld::up().await;
    let handle = &world.handle;
    world.hold("m-b").await;
    turn(handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(handle)).then_some(())).await;
    assert_eq!(world.shown().await.1, json!("m-b"), "the admitted pick, before the session switched to it");
    // The session takes the admitted pick (`apply_admitted`), then another model is picked while the turn runs.
    world.patch(json!({ "model": "m-b", "effort": "low", "fast": true }), &["pendingRoute"]).await;
    world.hold("m-c").await;
    assert_eq!(world.shown().await, ((Some("m-b".into()), Some("low".into()), true), json!("m-b")));
    world.release.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(handle).then_some(())).await;
    assert_eq!(world.shown().await.1, json!("m-c"), "idle, it shows the model its next turn runs on");
    assert_eq!(world.shown().await.0.0.as_deref(), Some("m-c"));
}

/// A model picked after a turn was admitted, before the session took the turn's own pick, leaves the turn's model shown:
/// the turn switches to the pick it was admitted with. Once the session took it, a quota hop moves what the turn shows.
#[tokio::test(start_paused = true)]
async fn a_pick_held_before_the_running_turn_took_its_own_leaves_the_turns_model_shown() {
    use crate::eventually_on;
    use crate::session::tests::idle;
    use crate::session::tests::turn;

    let world = ShownWorld::up().await;
    let handle = &world.handle;
    world.hold("m-b").await;
    turn(handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(handle)).then_some(())).await;
    world.hold("m-c").await;
    assert_eq!(world.shown().await, ((Some("m-b".into()), Some("low".into()), true), json!("m-b")), "the turn's pick, not yet taken");
    // The session takes the turn's pick (`apply_admitted` leaves the later pick held), then a quota hop moves it.
    world.patch(json!({ "model": "m-b", "effort": "low", "fast": true }), &[]).await;
    world.patch(json!({ "model": "m-f" }), &[]).await;
    assert_eq!(world.shown().await.1, json!("m-f"), "the turn runs on the hop's model");
    world.release.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(handle).then_some(())).await;
    assert_eq!(world.shown().await.1, json!("m-c"), "idle, it shows the model its next turn runs on");
}

/// A turn admitted with Fast and another effort on the model already seated shows that pick's effort and Fast until the
/// session carries the whole pick, not the seated ones the session still holds.
#[tokio::test(start_paused = true)]
async fn a_turn_admitted_with_fast_on_the_seated_model_shows_fast_before_the_session_took_it() {
    use crate::eventually_on;
    use crate::session::tests::idle;
    use crate::session::tests::turn;

    let world = ShownWorld::up().await;
    let handle = &world.handle;
    world.patch(json!({ "pendingRoute": { "provider": "p", "model": "m-a", "effortAuto": false, "effectiveEffort": "low", "fast": true } }), &[]).await;
    turn(handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(handle)).then_some(())).await;
    world.hold("m-c").await;
    assert_eq!(world.shown().await.0, (Some("m-a".into()), Some("low".into()), true), "the turn's pick, not yet taken");
    // The session takes the whole pick, then a quota hop moves what the turn runs on.
    world.patch(json!({ "effort": "low", "fast": true }), &[]).await;
    world.patch(json!({ "model": "m-f" }), &[]).await;
    assert_eq!(world.shown().await.1, json!("m-f"), "the turn runs on the hop's model");
    world.release.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(handle).then_some(())).await;
}

/// A closed worker runs no next turn: its card and row show the model its last turn ran on, not one held for it.
#[tokio::test(start_paused = true)]
async fn a_closed_worker_shows_the_model_its_last_turn_ran_on_not_a_held_one() {
    let world = ShownWorld::up().await;
    world.hold("m-b").await;
    assert!(crate::session::close::write_close(&*world.threads, &world.handle.id, "test", NOW).await.expect("the close"));
    assert_eq!(world.shown().await, ((Some("m-a".into()), Some("high".into()), false), json!("m-a")));
}

/// The commands a session has running are shown to its lead, and looked after by the check-ins, as left ones once no turn of the
/// agent runs.
#[tokio::test(start_paused = true)]
async fn an_agents_commands_are_left_only_while_no_turn_of_it_runs() {
    use crate::eventually_on;
    use crate::session::tests::idle;
    use crate::session::tests::turn;
    use mixdog_agent::agent_tool::views::Workers;

    let world = ShownWorld::up().await;
    let handle = &world.handle;
    let sessions = ["sess_other".to_owned(), handle.id.as_str().to_owned()];
    let left = async || {
        let commands = world.workers.left_commands(&sessions).await;
        assert_eq!(commands[0], ["task-1 of sess_other"]);
        (commands[1].len(), world._srig.wakes.agent_left(&handle.id))
    };
    assert_eq!(left().await, (1, false), "a person's own session");
    world.patch(json!({ "owner": "agent" }), &[]).await;
    assert_eq!(left().await, (1, true));
    turn(handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_some().then_some(())).await;
    assert_eq!(left().await, (0, false), "its turn looks after them");
    world.release.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(handle).then_some(())).await;
    assert_eq!(left().await, (1, true));
}

/// A worker restarted with a model held for its next turn, its session not loaded, is written by the scan with that model:
/// the scan reads the session as the index summarizes its header.
#[tokio::test]
async fn a_scan_after_a_restart_writes_an_idle_worker_with_the_model_held_for_its_next_turn() {
    let rig = Rig::new();
    let header = obj(json!({
        "owner": "agent", "agent": "worker", "agentTag": "w1", "parentSessionId": "lead-a", "ownerSessionId": "lead-a",
        "status": "idle", "createdAt": at(NOW - HOUR), "provider": "p", "model": "m-a", "effort": "high", "fast": false,
        "pendingRoute": { "provider": "p", "model": "m-b", "effortAuto": false, "effectiveEffort": "low", "fast": true },
    }));
    let summary = mixdog_store::summary::catalog_row_of("sess_w1", "log", None, &header, &Default::default(), NOW as f64).summary;
    rig.store.sessions.lock().unwrap().push(serde_json::from_str(&summary).expect("the summary is a row"));
    rig.store.touch_sessions();
    let registry = rig.registry();
    registry.refresh_tags_from_sessions(true, &lead("lead-a")).await.unwrap();
    let row = registry.lock().map("sess_w1").cloned().expect("the scan wrote the worker's row");
    assert_eq!((&row["model"], &row["effort"], &row["fast"]), (&json!("m-b"), &json!("low"), &json!(true)));
}
