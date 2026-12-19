//! The registry's views against the reads they replaced, and reloads behind a lost load.

use super::*;

#[tokio::test]
async fn a_reload_waiting_behind_a_failed_load_loads_for_itself() {
    a_reload_waiting_behind_a_lost_load_loads_for_itself(false).await;
}

#[tokio::test]
async fn a_reload_waiting_behind_a_cancelled_load_loads_for_itself() {
    a_reload_waiting_behind_a_lost_load_loads_for_itself(true).await;
}

/// For random sequences of every kind of write (this process's and another's, the exit flush, the restart's settlement, a
/// restart that restores the index, the scans), expiries, loads and reads, every public read of the registry, every refresh
/// and every listing (scanning ones too) answers what the reads made before the views answered over the same index.
/// Compares the views against the `old_*` pre-view read copies because a randomised walk needs an oracle rather than fixed hand-worked answers.
#[tokio::test]
async fn the_views_answer_what_the_reads_before_them_answered() {
    const STATUSES: [&str; 8] = ["running", "streaming", "tool_running", "idle", "completed", "failed", "cancelled", ""];
    let ttl = TAG_TOMBSTONE_TTL_MS as i64;
    for seed in [7_u64, 1_234_567, 0x00de_c0de, 99_991] {
        let mut dice = Dice(seed);
        let rig = Rig::new();
        let workers: Vec<(String, String, String)> =
            (0..14).map(|i| (format!("w-{i}"), format!("t{}", i % 9), ["lead-a", "lead-b", ""][i % 3].to_owned())).collect();
        let stored = |id: &str, tag: &str, owner: &str, status: &str| {
            session(
                id,
                tag,
                &at(NOW - 3 * HOUR),
                json!({ "parentSessionId": owner, "ownerSessionId": owner, "status": status, "updatedAt": at(NOW - 2 * HOUR), "cwd": "/w" }),
            )
        };
        for (i, (id, tag, owner)) in workers.iter().enumerate() {
            let status = *dice.pick(&STATUSES);
            let mut map = if i % 4 == 3 {
                Row::new()
            } else {
                worker_row(
                    id,
                    tag,
                    json!({ "parentSessionId": owner, "ownerSessionId": owner, "status": status, "createdAt": at(NOW - 3 * HOUR), "updatedAt": at(NOW - 2 * HOUR) }),
                )
            };
            if i % 3 == 1 {
                let legacy = if i % 2 == 0 {
                    json!({ "parentSessionId": null, "ownerSessionId": null })
                } else {
                    json!({ "parentSessionId": owner, "ownerSessionId": owner })
                };
                map.insert("tombstone".into(), Value::Object(tombstone(tag, &at(NOW - HOUR - i as i64), legacy)));
            }
            if i % 5 == 2 {
                map.insert("releasedAt".into(), json!(at(NOW - DAY)));
            }
            let map = if map.contains_key("sessionId") { Some(map) } else { without_row(&map) };
            rig.store.write(id, map);
            if i % 6 != 5 {
                rig.store.sessions.lock().unwrap().push(stored(id, tag, owner, status));
                rig.store.touch_sessions();
            }
            if i % 4 == 0 {
                rig.live.headers.lock().unwrap().insert(id.clone(), stored(id, tag, owner, status));
            }
        }
        let future = obj(json!({ "tombstone": tombstone("t1", &at(NOW + 2 * HOUR), json!({})) }));
        rig.store.write("s-future", without_row(&future));
        let mut registry = rig.registry();
        registry.reload().await.unwrap();
        let scopes = [
            lead("lead-a"),
            lead("lead-b"),
            Scope { caller_session_id: Some("lead-a".into()), host_pid: Some(PID) },
            Scope { caller_session_id: None, host_pid: Some(PID) },
            Scope::default(),
            lead("w-0"),
        ];
        for step in 0..250 {
            let (id, tag, owner) = dice.pick(&workers).clone();
            let status = *dice.pick(&STATUSES);
            match dice.below(20) {
                0 | 1 => {
                    registry.upsert_worker_row(&stored(&id, &tag, &owner, status), &tag, &obj(json!({ "status": status, "stage": status, "runtimePid": PID })))
                }
                2 => registry.mark_released(std::slice::from_ref(&id)),
                3 => crate::session::TurnStarts::turn_started(&registry, &mixdog_core_api::ids::ThreadId::from(id.as_str()), &"turn".into()),
                4 => registry.remove_worker_row(&id),
                5 => {
                    registry.forget_deleted_session(&id).await;
                }
                6 => {
                    let tombstones = registry.read_all_tag_tombstones();
                    if !tombstones.is_empty() {
                        registry.consume_tag_tombstone(dice.pick(&tombstones));
                    }
                }
                7 => {
                    // Another process wrote the index.
                    let mut map = rig.store.map(&id).unwrap_or_default();
                    match dice.below(3) {
                        0 => {
                            map = worker_row(
                                &id,
                                &tag,
                                json!({ "parentSessionId": owner, "ownerSessionId": owner, "status": status, "createdAt": at(NOW - HOUR) }),
                            )
                        }
                        1 => {
                            map.insert(
                                "tombstone".into(),
                                Value::Object(tombstone(&tag, &at(registry.now() as i64 - HOUR), json!({ "parentSessionId": null, "ownerSessionId": null }))),
                            );
                        }
                        _ => map = Row::new(),
                    }
                    let map = if map.contains_key("sessionId") { Some(map) } else { without_row(&map) };
                    rig.store.write(&id, map);
                    registry.reload().await.unwrap();
                }
                8 => {
                    // A stored session changed (or left the store), then a reload.
                    let mut sessions = rig.store.sessions.lock().unwrap();
                    sessions.retain(|s| s["id"] != json!(id));
                    if dice.below(4) != 0 {
                        let mut s = stored(&id, &tag, &owner, status);
                        if dice.below(5) == 0 {
                            s.insert("closed".into(), json!(true));
                        }
                        let at = dice.below(sessions.len() + 1);
                        sessions.insert(at, s);
                    }
                    drop(sessions);
                    rig.store.touch_sessions();
                    registry.reload().await.unwrap();
                }
                9 => {
                    // A session loads, unloads, or its live header changes.
                    let mut headers = rig.live.headers.lock().unwrap();
                    if dice.below(3) == 0 {
                        headers.remove(&id);
                    } else {
                        headers.insert(id.clone(), stored(&id, &tag, &owner, status));
                    }
                }
                10 => {
                    // The clock: a step, a day, across the TTL, or back.
                    let now = registry.now() as i64;
                    let to = match dice.below(6) {
                        0 => now + 1,
                        1 => now + HOUR,
                        2 => now + DAY + 1,
                        3 => NOW + ttl - HOUR + *dice.pick(&[-1_i64, 0, 1]),
                        4 => NOW + 2 * HOUR + *dice.pick(&[-1_i64, 0, 1]),
                        _ => now - HOUR,
                    };
                    rig.clock.0.store(to, Ordering::SeqCst);
                }
                11 => {
                    if dice.below(2) == 0 {
                        registry.bind_tag(&tag, &session_facts(&stored(&id, &tag, &owner, status)), &at(registry.now() as i64)).await;
                    } else {
                        registry.unbind_tag(&tag);
                    }
                }
                12 => registry.forget_terminal_session(Some(&tag), &id),
                13 => registry.reap_terminal_trace_for_tag(&tag, dice.pick(&scopes)).await,
                14 => {
                    registry.update_lead_worker_cwd(&id, "/moved").await;
                }
                15 => {
                    // The exit flush settles the rows this process still runs.
                    let running = |_: &str| false;
                    let live = restart::Liveness { probe: &AllAlive, own_pid: PID, running: &running, reap: &Hour, now_ms: registry.now() as i64 };
                    registry.flush_active_worker_rows(&live);
                }
                16 => {
                    // The next process restores the index from the store.
                    registry = rig.registry();
                    registry.reload().await.unwrap();
                }
                17 => {
                    // The restart's own settlement and notification stamps go to the store; the registry loads them.
                    let running = |_: &str| false;
                    let live = restart::Liveness { probe: &AllAlive, own_pid: PID, running: &running, reap: &Hour, now_ms: registry.now() as i64 };
                    registry.recover_stale_worker_rows(dice.below(2) == 0, &live).await.unwrap();
                    registry.mark_restart_notified(std::slice::from_ref(&id), "stamp").await.unwrap();
                    registry.reload().await.unwrap();
                }
                18 => {
                    // A scanning listing adds the stored sessions it finds, and writes their rows.
                    let scope = dice.pick(&scopes).clone();
                    let head = {
                        let st = listed(&registry).await;
                        old_entries_head(&registry, &st, &scope, registry.now(), true)
                    };
                    let have: Vec<(String, Row)> = registry.session_entries(true, &scope).await.into_iter().map(|(t, s)| (t, (*s).clone())).collect();
                    let want = old_entries_tail(&registry, &registry.lock(), &scope, registry.now(), head);
                    assert_eq!(have, want, "scanning listing, seed {seed} step {step} scope {scope:?}");
                }
                _ => {
                    let scope = dice.pick(&scopes).clone();
                    if dice.below(3) == 0 {
                        // The listing before the scan's writes, over the index as the refresh at the head of the resolve leaves it.
                        let head = {
                            let mut st = listed(&registry).await;
                            registry.refresh(&mut st, true, &scope);
                            old_entries_head(&registry, &st, &scope, registry.now(), true)
                        };
                        let have = registry
                            .resolve_tag(&tag, &scope, ResolveOptions { scan_sessions: true, exclude_terminal_traces: false, skip_released: false })
                            .await
                            .map_err(|_| ());
                        let st = registry.lock();
                        let ids = tag_matches(&rig, registry.now() as i64, &old_entries_tail(&registry, &st, &scope, registry.now(), head), &tag);
                        let want = match ids.as_slice() {
                            [one] => Ok(Some(one.clone())),
                            [] => Ok(st.tag(&tag).cloned().and_then(|id| registry.live_session_row(&st, &id).filter(|s| matches_scope(s, &scope)).map(|_| id))),
                            _ => Err(()),
                        };
                        assert_eq!(have, want, "scanning resolve, seed {seed} step {step} scope {scope:?}");
                    } else {
                        let have = registry.resolve_tag(&tag, &scope, ResolveOptions::default()).await.map_err(|_| ());
                        let st = registry.lock();
                        let ids = tag_matches(&rig, registry.now() as i64, &old_entries(&registry, &st, &scope, registry.now()), &tag);
                        let want = match ids.as_slice() {
                            [one] => Ok(Some(one.clone())),
                            [] => Ok(st.tag(&tag).cloned().and_then(|id| registry.live_session_row(&st, &id).filter(|s| matches_scope(s, &scope)).map(|_| id))),
                            _ => Err(()),
                        };
                        assert_eq!(have, want, "resolve, seed {seed} step {step} scope {scope:?}");
                    }
                }
            }
            for _ in 0..2 {
                let scope = dice.pick(&scopes).clone();
                let tag = dice.pick(&workers).1.clone();
                check_reads(&registry, &scope, &tag, &format!("seed {seed} step {step} scope {scope:?}")).await;
            }
        }
    }
}
