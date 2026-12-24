use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;

use mixdog_core_api::domain::mock::MockOwnership;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::ids::TurnId;
use mixdog_rt::CancellationToken;
use mixdog_rt::LaneToken;
use mixdog_rt::LaneTokens;
use mixdog_store::schema::record::Record;
use mixdog_store::sqlite::SqliteStore;
use serde_json::Value;
use serde_json::json;

use super::SessionLanes;
use super::ThreadStore;
use super::seams::CommitRecord;
use super::seams::EncodedRecord;
use super::seams::SessionLog;
use super::store::StoreThreads;
use super::window::UndoIneligibleReason;
use super::window::UndoNoReviewProof;
use super::window::UndoRead;
use super::window::UndoTurnReview;
use super::window::read_undo_scope_on;

const LOG_ID_BASE: &str = "4f1c2a9e0b7d3c5a6e8f9012";
const LOG_ID_CHILD: &str = "5e2d3b0f1c8e4d6b7f9a0123";

type Log = Arc<Mutex<Box<dyn SessionLog>>>;

fn commit(value: Value) -> CommitRecord {
    let record: Record = serde_json::from_value(value).expect("valid record");
    let encoded = EncodedRecord(mixdog_store::encode::encode_record(record.clone()).expect("encodes"));
    CommitRecord { record: Arc::new(record), encoded }
}

fn lanes(tokens: LaneTokens) -> SessionLanes {
    SessionLanes { cpu: tokens.cpu_interactive, io: tokens.interactive_io, durability: tokens.durability_io }
}

async fn index_over(data: &Path, tokens: LaneTokens) -> SqliteStore {
    let root = data.to_path_buf();
    LaneToken::submit(tokens.maintenance_io, &CancellationToken::new(), move |lane| {
        SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
    })
    .expect("lane")
    .await
    .expect("job ran")
    .expect("index")
}

async fn open_store(data: &Path, tokens: LaneTokens) -> Arc<StoreThreads> {
    Arc::new(
        StoreThreads::over_data_dir(data, index_over(data, tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("thread store"),
    )
}

async fn create_thread(threads: &Arc<StoreThreads>, tokens: LaneTokens, thread: &str, log_id: &str, base: Option<Value>, rows: Vec<CommitRecord>) -> Log {
    let (threads, thread) = (threads.clone(), ThreadId::from(thread));
    let mut header = json!({
        "k": "session",
        "v": 2,
        "id": thread.as_str(),
        "log_id": log_id,
        "header": { "inline": { "title": thread.as_str() } }
    });
    if let Some(base) = base {
        header["base"] = base;
    }
    let session = commit(header);
    LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
        let (mut log, _) = threads.create_log(lane, &thread, &session).expect("created");
        if !rows.is_empty() {
            log.commit(lane, &rows).expect("appended");
        }
        Arc::new(Mutex::new(log))
    })
    .expect("lane")
    .await
    .expect("job ran")
}

async fn append_rows(tokens: LaneTokens, log: &Log, rows: Vec<CommitRecord>) {
    let log = log.clone();
    LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
        log.lock().expect("lock").commit(lane, &rows).expect("appended");
    })
    .expect("lane")
    .await
    .expect("job ran");
}

fn user_prompt(iid: &str, turn: &str, text: &str, submission: Option<&str>, checkpoint: Option<&str>) -> CommitRecord {
    let mut transcript = serde_json::Map::new();
    transcript.insert("messageId".into(), json!(format!("msg_{iid}")));
    if let Some(sub) = submission {
        transcript.insert("clientSubmissionId".into(), json!(sub));
    }
    if let Some(cp) = checkpoint {
        transcript.insert("checkpointId".into(), json!(cp));
    }
    commit(json!({
        "k": "item",
        "iid": iid,
        "turn": turn,
        "role": "user",
        "form": "message",
        "model": true,
        "visible": true,
        "prompt": { "inline": text },
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": text,
                "meta": { "transcript": transcript }
            }
        }
    }))
}

fn assistant_msg(iid: &str, turn: &str, text: &str) -> CommitRecord {
    commit(json!({
        "k": "item",
        "iid": iid,
        "turn": turn,
        "role": "assistant",
        "form": "message",
        "model": true,
        "visible": true,
        "refs": [],
        "body": { "inline": { "role": "assistant", "content": text } }
    }))
}

fn turndone(iid: &str, turn: &str, status: &str, checkpoint: Option<&str>, cause: Option<&str>) -> CommitRecord {
    let mut body = json!({
        "kind": "turndone",
        "id": iid,
        "status": status,
        "elapsedMs": 12
    });
    if let Some(cp) = checkpoint {
        body["checkpointId"] = json!(cp);
    }
    if let Some(cause) = cause {
        body["cause"] = json!(cause);
    }
    commit(json!({
        "k": "item",
        "iid": iid,
        "turn": turn,
        "form": "display",
        "model": false,
        "visible": true,
        "refs": [],
        "body": { "inline": body }
    }))
}

fn run_started(rid: &str) -> CommitRecord {
    commit(json!({ "k": "run", "rid": rid, "phase": "started", "end": "display", "at": 100 }))
}

fn run_ended(rid: &str, phase: &str) -> CommitRecord {
    commit(json!({ "k": "run", "rid": rid, "phase": phase, "at": 200 }))
}

fn hidden_wake_input(iid: &str, turn: &str, card_id: &str) -> CommitRecord {
    commit(json!({
        "k": "item",
        "iid": iid,
        "turn": turn,
        "role": "user",
        "form": "message",
        "model": true,
        "visible": false,
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": "Async shell task job-1 finished.",
                "meta": {
                    "source": "task-notification",
                    "execution": { "id": "job-1", "surface": "shell", "status": "completed" },
                    "transcript": {
                        "messageId": format!("msg_{iid}"),
                        "cardId": card_id,
                        "consumedExecutionIds": ["job-1"]
                    }
                }
            }
        }
    }))
}

/// Real store: hidden wake turns with a review (`turndone.checkpointId`), without a review
/// (settled `turndone` lacking `checkpointId`), and crashed (`cause: "restart"`) all appear in the
/// undo suffix without changing normal visible-only `history_rows`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hidden_wake_with_and_without_review_on_real_store() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = open_store(data.path(), tokens).await;
    let thread = ThreadId::from("thr-wake");

    let rows = vec![
        user_prompt("u1", "t1", "first prompt", Some("sub-1"), Some("sub-1")),
        run_started("t1"),
        assistant_msg("a1", "t1", "reply 1"),
        turndone("end-1", "t1", "done", Some("sub-1"), None),
        run_ended("t1", "completed"),
        // Hidden wake WITH a review (`run_end.rs:236-241` stamped checkpointId = input_iid).
        hidden_wake_input("wake-in-1", "t-wake-1", "card-1"),
        run_started("t-wake-1"),
        assistant_msg("a-wake-1", "t-wake-1", "wake reply"),
        turndone("end-wake-1", "t-wake-1", "done", Some("wake-in-1"), None),
        run_ended("t-wake-1", "completed"),
        // Hidden wake WITHOUT a review (blocked before `review.start`, settled `turndone` with no checkpointId).
        hidden_wake_input("wake-in-2", "t-wake-2", "card-2"),
        run_started("t-wake-2"),
        turndone("end-wake-2", "t-wake-2", "failed", None, None),
        run_ended("t-wake-2", "failed"),
        // Hidden wake closed by crash recovery (`cause: "restart"`): cannot prove no review opened,
        // so checkpoint id derives from `input_iid` matching `SessionActor::start_run_read` (`actor/turn_start.rs`).
        hidden_wake_input("wake-in-3", "t-wake-3", "card-3"),
        run_started("t-wake-3"),
        turndone("end-wake-3", "t-wake-3", "cancelled", None, Some("restart")),
        run_ended("t-wake-3", "interrupted"),
    ];
    let _log = create_thread(&threads, tokens, thread.as_str(), LOG_ID_BASE, None, rows).await;

    // Normal transcript reads still exclude hidden wake input rows.
    let store: Arc<dyn ThreadStore> = threads.clone();
    let (visible_store, visible_thread) = (store.clone(), thread.clone());
    let (_, visible_rows) = tokens
        .interactive_io
        .submit(&CancellationToken::new(), move |lane| visible_store.history_rows(lane, &visible_thread))
        .expect("lane")
        .await
        .expect("job ran")
        .expect("history_rows");
    assert!(!visible_rows.iter().any(|r| r.iid.as_str().starts_with("wake-in-")), "normal history_rows must not return hidden wake rows");

    let UndoRead::Eligible(scope) = read_undo_scope_on(&store, lanes(tokens), &thread, "sub-1", &CancellationToken::new()).await.expect("undo read") else {
        panic!("expected eligible undo scope");
    };
    assert_eq!(scope.occurrence.iid, ItemId::from("u1"));
    assert_eq!(scope.occurrence.turn_id, TurnId::from("t1"));
    assert_eq!(scope.occurrence.text, "first prompt");
    assert_eq!(scope.occurrence.owner, thread);
    assert!(!scope.occurrence.archived);
    assert_eq!(scope.cut_ordinal, scope.occurrence.ordinal);

    assert_eq!(scope.turns.len(), 4, "turns={:?}", scope.turns);
    assert_eq!(scope.turns[0].turn_id, TurnId::from("t1"));
    assert!(!scope.turns[0].wake);
    assert!(!scope.turns[0].hidden_input);
    assert_eq!(scope.turns[0].review, UndoTurnReview::Checkpoint { checkpoint_id: "sub-1".into(), owner: thread.clone() });

    assert_eq!(scope.turns[1].turn_id, TurnId::from("t-wake-1"));
    assert!(scope.turns[1].wake);
    assert!(scope.turns[1].hidden_input);
    assert_eq!(scope.turns[1].review, UndoTurnReview::Checkpoint { checkpoint_id: "wake-in-1".into(), owner: thread.clone() });

    assert_eq!(scope.turns[2].turn_id, TurnId::from("t-wake-2"));
    assert!(scope.turns[2].wake);
    assert!(scope.turns[2].hidden_input);
    assert_eq!(scope.turns[2].review, UndoTurnReview::NoReview(UndoNoReviewProof::WakeSettledWithoutCheckpoint));

    assert_eq!(scope.turns[3].turn_id, TurnId::from("t-wake-3"));
    assert!(scope.turns[3].wake);
    assert!(scope.turns[3].hidden_input);
    assert_eq!(scope.turns[3].review, UndoTurnReview::Checkpoint { checkpoint_id: "wake-in-3".into(), owner: thread.clone() });
}

/// Real store: a prompt archived by compaction remains eligible, is flagged `archived = true`,
/// and includes all turns from that prompt through the post-compaction tail.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archived_target_prompt_is_eligible_and_marked_archived() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = open_store(data.path(), tokens).await;
    let thread = ThreadId::from("thr-archived");

    let rows = vec![
        user_prompt("u1", "t1", "archived prompt", Some("sub-arch-1"), Some("sub-arch-1")),
        run_started("t1"),
        assistant_msg("a1", "t1", "old reply"),
        turndone("end-1", "t1", "done", Some("sub-arch-1"), None),
        run_ended("t1", "completed"),
        user_prompt("u2", "t2", "kept prompt", Some("sub-arch-2"), Some("sub-arch-2")),
        run_started("t2"),
        assistant_msg("a2", "t2", "kept reply"),
        turndone("end-2", "t2", "done", Some("sub-arch-2"), None),
        run_ended("t2", "completed"),
        commit(json!({
            "k": "compacted",
            "cid": "c1",
            "dropped_count": 2,
            "dropped": { "messageIds": ["msg_u1", "a1"], "callIds": [] },
            "replacement": {
                "inline": [
                    { "iid": "c1-summary", "body": { "role": "user", "content": "summary" } },
                    { "iid": "u2", "body": { "role": "user", "content": "kept prompt" } }
                ]
            }
        })),
        user_prompt("u3", "t3", "newest prompt", Some("sub-arch-3"), Some("sub-arch-3")),
        run_started("t3"),
        assistant_msg("a3", "t3", "newest reply"),
        turndone("end-3", "t3", "done", Some("sub-arch-3"), None),
        run_ended("t3", "completed"),
    ];
    let _log = create_thread(&threads, tokens, thread.as_str(), LOG_ID_BASE, None, rows).await;
    let store: Arc<dyn ThreadStore> = threads.clone();

    let UndoRead::Eligible(scope) = read_undo_scope_on(&store, lanes(tokens), &thread, "h1:0:u1", &CancellationToken::new()).await.expect("undo read") else {
        panic!("expected archived target to be eligible");
    };
    assert_eq!(scope.occurrence.iid, ItemId::from("u1"));
    assert_eq!(scope.occurrence.text, "archived prompt");
    assert!(scope.occurrence.archived, "compacted prompt must report archived=true");
    assert_eq!(scope.cut_ordinal, scope.occurrence.ordinal);
    let turn_ids: Vec<&str> = scope.turns.iter().map(|t| t.turn_id.as_str()).collect();
    assert_eq!(turn_ids, vec!["t1", "t2", "t3"]);
}

/// Real store: a forked child targeting an inherited base prompt returns ancestor checkpoint
/// ownership for base turns, child ownership for post-fork turns (including hidden wakes), and
/// excludes base turns written after the fork point.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forked_lineage_reports_ancestor_checkpoint_ownership_and_respects_fork_bound() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = open_store(data.path(), tokens).await;
    let base = ThreadId::from("thr-base");
    let child = ThreadId::from("thr-child");

    // Session frame is ordinal 0; 10 records below occupy ordinals 1..=10, so fork point is 11.
    let base_before_fork = vec![
        user_prompt("b-u1", "t-b1", "base one", Some("base-sub-1"), Some("base-sub-1")),
        run_started("t-b1"),
        assistant_msg("b-a1", "t-b1", "base reply 1"),
        turndone("b-end-1", "t-b1", "done", Some("base-sub-1"), None),
        run_ended("t-b1", "completed"),
        // No clientSubmissionId and no pre-stamped checkpointId -> derives from input iid `b-u2`.
        user_prompt("b-u2", "t-b2", "base two", None, None),
        run_started("t-b2"),
        assistant_msg("b-a2", "t-b2", "base reply 2"),
        turndone("b-end-2", "t-b2", "done", None, None),
        run_ended("t-b2", "completed"),
    ];
    let base_log = create_thread(&threads, tokens, base.as_str(), LOG_ID_BASE, None, base_before_fork).await;

    // Append another turn to `base` AFTER the fork point (ordinals >= 11): `child` must not see it.
    append_rows(
        tokens,
        &base_log,
        vec![
            user_prompt("b-u3", "t-b3-after-fork", "base after fork", Some("base-sub-3"), Some("base-sub-3")),
            run_started("t-b3-after-fork"),
            assistant_msg("b-a3", "t-b3-after-fork", "base reply 3"),
            turndone("b-end-3", "t-b3-after-fork", "done", Some("base-sub-3"), None),
            run_ended("t-b3-after-fork", "completed"),
        ],
    )
    .await;

    let child_rows = vec![
        user_prompt("c-u1", "t-c1", "child one", Some("child-sub-1"), Some("child-sub-1")),
        run_started("t-c1"),
        assistant_msg("c-a1", "t-c1", "child reply 1"),
        turndone("c-end-1", "t-c1", "done", Some("child-sub-1"), None),
        run_ended("t-c1", "completed"),
        hidden_wake_input("c-wake-in", "t-c-wake", "c-card"),
        run_started("t-c-wake"),
        turndone("c-wake-end", "t-c-wake", "done", Some("c-wake-in"), None),
        run_ended("t-c-wake", "completed"),
    ];
    let fork_base = json!({ "session": base.as_str(), "log_id": LOG_ID_BASE, "end_ordinal_exclusive": 11 });
    let _child_log = create_thread(&threads, tokens, child.as_str(), LOG_ID_CHILD, Some(fork_base), child_rows).await;

    let store: Arc<dyn ThreadStore> = threads.clone();
    let UndoRead::Eligible(scope) = read_undo_scope_on(&store, lanes(tokens), &child, "base-sub-1", &CancellationToken::new()).await.expect("undo read") else {
        panic!("expected inherited base prompt to be eligible");
    };
    assert_eq!(scope.thread_id, child);
    assert_eq!(scope.occurrence.level, 1);
    assert_eq!(scope.occurrence.owner, base);
    assert_eq!(scope.occurrence.iid, ItemId::from("b-u1"));
    assert_eq!(scope.cut_ordinal, 1);

    let turn_ids: Vec<&str> = scope.turns.iter().map(|t| t.turn_id.as_str()).collect();
    assert_eq!(turn_ids, vec!["t-b1", "t-b2", "t-c1", "t-c-wake"], "must exclude post-fork base turn t-b3-after-fork");

    assert_eq!(scope.turns[0].owner, base);
    assert_eq!(scope.turns[0].review, UndoTurnReview::Checkpoint { checkpoint_id: "base-sub-1".into(), owner: base.clone() });

    assert_eq!(scope.turns[1].owner, base);
    assert_eq!(scope.turns[1].review, UndoTurnReview::Checkpoint { checkpoint_id: "b-u2".into(), owner: base.clone() });

    assert_eq!(scope.turns[2].owner, child);
    assert_eq!(scope.turns[2].review, UndoTurnReview::Checkpoint { checkpoint_id: "child-sub-1".into(), owner: child.clone() });

    assert_eq!(scope.turns[3].owner, child);
    assert!(scope.turns[3].wake);
    assert!(scope.turns[3].hidden_input);
    assert_eq!(scope.turns[3].review, UndoTurnReview::Checkpoint { checkpoint_id: "c-wake-in".into(), owner: child.clone() });
}

/// Real store: a write its base still waits to have indexed holds no read of a fork of a fork, and what its base had given
/// up of its own base by then stays out of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_of_a_rewound_fork_is_read_while_a_write_of_its_base_waits_for_the_index() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = open_store(data.path(), tokens).await;
    let oldest = vec![
        user_prompt("o-u1", "t-o1", "one", None, None),
        assistant_msg("o-a1", "t-o1", "re: one"),
        user_prompt("o-u2", "t-o2", "two", None, None),
        assistant_msg("o-a2", "t-o2", "re: two"),
    ];
    create_thread(&threads, tokens, "thr-oldest", LOG_ID_BASE, None, oldest).await;
    let on = |session: &str, log_id: &str, end: u64| Some(json!({ "session": session, "log_id": log_id, "end_ordinal_exclusive": end }));
    // The base's session frame is ordinal 5; it is forked at 9, past the rewind that takes `o-u2` and `o-a2`.
    let middle = vec![
        commit(json!({ "k": "rewind", "to_ordinal": 3, "reason": "rewind" })),
        user_prompt("m-u", "t-m", "three", None, None),
        assistant_msg("m-a", "t-m", "re: three"),
    ];
    let middle = create_thread(&threads, tokens, "thr-middle", LOG_ID_CHILD, on("thr-oldest", LOG_ID_BASE, 5), middle).await;
    let newest = vec![user_prompt("n-u", "t-n", "four", None, None)];
    create_thread(&threads, tokens, "thr-newest", "6f3e4c1a2d9f5e7c8a0b1234", on("thr-middle", LOG_ID_CHILD, 9), newest).await;
    threads.projected().await;

    let (reached, release) = threads.hold_index();
    reached.await.expect("the index is held");
    append_rows(tokens, &middle, vec![user_prompt("m-u2", "t-m2", "later", None, None)]).await;

    let (store, id): (Arc<dyn ThreadStore>, _) = (threads.clone(), ThreadId::from("thr-newest"));
    let undo = {
        let (store, id) = (store.clone(), id.clone());
        let position = super::reads::record_position("o-u1");
        LaneToken::submit(tokens.interactive_io, &CancellationToken::new(), move |lane| store.undo_history(lane, &id, &position)).expect("lane")
    };
    let super::seams::StoredUndoTarget::Found { suffix, .. } = undo.await.expect("job ran").expect("the undo read").target else { panic!("the row is found") };
    let expected = ["o-u1", "o-a1", "m-u", "m-a", "n-u"];
    assert_eq!(suffix.iter().map(|row| row.record.iid.as_str()).collect::<Vec<_>>(), expected);
    let context = super::run::read_context(&store, &lanes(tokens), &id).await.expect("the model context");
    assert_eq!(context.iter().map(|(iid, _)| iid.as_str()).collect::<Vec<_>>(), expected);
    drop(release);
}

/// Real store: each ineligible row kind is rejected with its specific reason, while a queued
/// prompt once delivered as its own turn qualifies.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eligibility_rejects_each_ineligible_row_kind_and_accepts_delivered_queued_prompt() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = open_store(data.path(), tokens).await;
    let thread = ThreadId::from("thr-elig");

    let steer_row = commit(json!({
        "k": "item",
        "iid": "u-steer",
        "turn": "t1",
        "role": "user",
        "form": "message",
        "model": true,
        "visible": true,
        "prompt": { "inline": "mid-turn steer" },
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": "mid-turn steer",
                "meta": {
                    "source": "steering",
                    "transcript": { "messageId": "msg_steer", "clientSubmissionId": "sub-steer" }
                }
            }
        }
    }));
    let delivered_queued = commit(json!({
        "k": "item",
        "iid": "u-queued",
        "turn": "t-queued",
        "role": "user",
        "form": "message",
        "model": true,
        "visible": true,
        "prompt": { "inline": "queued then delivered" },
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": "queued then delivered",
                "meta": {
                    "deliveryIds": ["q-done"],
                    "transcript": {
                        "messageId": "msg_queued",
                        "clientSubmissionId": "sub-queued",
                        "checkpointId": "sub-queued",
                        "fromQueue": true,
                        "typed": true
                    }
                }
            }
        }
    }));
    let git_display = "\u{2063}git-request:commit-push\u{2063}Commit · push\nSession changes · Files 2";
    let git_content = format!("{git_display}\n\nIsland Git request: commit-push. The user pressed \"Commit · push\"; carry it out end to end.");
    let git_request = commit(json!({
        "k": "item",
        "iid": "u-git",
        "turn": "t-git",
        "role": "user",
        "form": "message",
        "model": true,
        "visible": true,
        "prompt": { "inline": git_display },
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": git_content,
                "meta": {
                    "transcript": {
                        "messageId": "msg_git",
                        "clientSubmissionId": "sub-git",
                        "displayText": git_display
                    }
                }
            }
        }
    }));
    let room_row = commit(json!({
        "k": "item",
        "iid": "u-room",
        "turn": "t-room",
        "role": "user",
        "form": "message",
        "model": true,
        "visible": true,
        "prompt": { "inline": "room message" },
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": "room message",
                "meta": {
                    "source": "agent-room",
                    "room": { "kind": "user", "roomId": "room-1" },
                    "transcript": { "messageId": "msg_room" }
                }
            }
        }
    }));
    let agent_sender = commit(json!({
        "k": "item",
        "iid": "u-agent-sender",
        "turn": "t-agent-1",
        "role": "user",
        "form": "message",
        "model": true,
        "visible": true,
        "prompt": { "inline": "from lead" },
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": "from lead",
                "meta": { "transcript": { "messageId": "msg_as", "sender": "lead" } }
            }
        }
    }));
    let agent_from = commit(json!({
        "k": "item",
        "iid": "u-agent-from",
        "turn": "t-agent-2",
        "role": "user",
        "form": "message",
        "model": true,
        "visible": true,
        "prompt": { "inline": "from worker" },
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": "from worker",
                "meta": { "transcript": { "messageId": "msg_af", "fromAgent": "worker-1" } }
            }
        }
    }));
    let agent_routine = commit(json!({
        "k": "item",
        "iid": "u-agent-routine",
        "turn": "t-agent-3",
        "role": "user",
        "form": "message",
        "model": true,
        "visible": true,
        "prompt": { "inline": "routine fire" },
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": "routine fire",
                "meta": { "transcript": { "messageId": "msg_ar", "routineTrigger": { "id": "r1" } } }
            }
        }
    }));
    let not_turn_start = user_prompt("u-late", "t1", "second user row in same turn", Some("sub-late"), None);
    let no_occurrence = commit(json!({
        "k": "item",
        "iid": "u-no-occ",
        "turn": "t-no-occ",
        "role": "user",
        "form": "message",
        "model": true,
        "visible": true,
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": "user row without prompt occurrence",
                "meta": { "transcript": { "messageId": "msg_no_occ", "typed": true } }
            }
        }
    }));
    let pending_queue = commit(json!({
        "k": "queue",
        "action": "enqueue",
        "qid": "q-pending",
        "entry": {
            "inline": {
                "message": "still waiting",
                "options": { "clientSubmissionId": "sub-pending" }
            }
        }
    }));

    let rows = vec![
        user_prompt("u1", "t1", "turn 1 prompt", Some("sub-1"), Some("sub-1")),
        run_started("t1"),
        steer_row,
        not_turn_start,
        assistant_msg("a1", "t1", "reply 1"),
        turndone("end-1", "t1", "done", Some("sub-1"), None),
        run_ended("t1", "completed"),
        delivered_queued,
        run_started("t-queued"),
        assistant_msg("a-queued", "t-queued", "queued reply"),
        turndone("end-queued", "t-queued", "done", Some("sub-queued"), None),
        run_ended("t-queued", "completed"),
        git_request,
        room_row,
        hidden_wake_input("u-wake", "t-wake", "card-wake"),
        agent_sender,
        agent_from,
        agent_routine,
        no_occurrence,
        pending_queue,
    ];
    let _log = create_thread(&threads, tokens, thread.as_str(), LOG_ID_BASE, None, rows).await;
    let store: Arc<dyn ThreadStore> = threads.clone();
    let cancel = CancellationToken::new();

    // Delivered queued prompt qualifies as its own turn.
    let UndoRead::Eligible(queued_scope) = read_undo_scope_on(&store, lanes(tokens), &thread, "sub-queued", &cancel).await.expect("queued read") else {
        panic!("delivered queued prompt must be eligible");
    };
    assert_eq!(queued_scope.occurrence.iid, ItemId::from("u-queued"));
    assert_eq!(queued_scope.occurrence.turn_id, TurnId::from("t-queued"));
    assert_eq!(queued_scope.occurrence.text, "queued then delivered");

    // Every ineligible kind is rejected with its exact reason.
    for (position, expected) in [
        ("sub-steer", UndoIneligibleReason::MidTurnSteer),
        ("sub-late", UndoIneligibleReason::NotTurnStart),
        ("u-no-occ", UndoIneligibleReason::NoLiveOccurrence),
        ("q-pending", UndoIneligibleReason::PendingQueue),
        ("sub-pending", UndoIneligibleReason::PendingQueue),
        ("sub-git", UndoIneligibleReason::SyntheticGitRequest),
        ("u-room", UndoIneligibleReason::RoomRow),
        ("u-wake", UndoIneligibleReason::Wake),
        ("u-agent-sender", UndoIneligibleReason::AgentAuthored),
        ("u-agent-from", UndoIneligibleReason::AgentAuthored),
        ("u-agent-routine", UndoIneligibleReason::AgentAuthored),
        ("a1", UndoIneligibleReason::NotUserPrompt),
        ("end-1", UndoIneligibleReason::NotUserPrompt),
        ("missing-id", UndoIneligibleReason::NotFound),
    ] {
        let got = read_undo_scope_on(&store, lanes(tokens), &thread, position, &cancel).await.expect("read");
        assert_eq!(got, UndoRead::Ineligible(expected), "position={position}");
    }
}

/// Real store: the revision-bound scope token is stable across identical reads, and changes when a
/// new tail row lands or the review scope changes even when `history_rev` is unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scope_token_changes_on_new_tail_row_and_review_scope_without_history_rev_change() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = open_store(data.path(), tokens).await;
    let thread = ThreadId::from("thr-token");

    let log = create_thread(
        &threads,
        tokens,
        thread.as_str(),
        LOG_ID_BASE,
        None,
        vec![
            user_prompt("u1", "t1", "initial", Some("sub-1"), Some("sub-1")),
            run_started("t1"),
            assistant_msg("a1", "t1", "reply"),
            turndone("end-1", "t1", "done", Some("sub-1"), None),
            run_ended("t1", "completed"),
        ],
    )
    .await;
    let store: Arc<dyn ThreadStore> = threads.clone();
    let cancel = CancellationToken::new();

    let UndoRead::Eligible(first) = read_undo_scope_on(&store, lanes(tokens), &thread, "sub-1", &cancel).await.expect("first") else {
        panic!("expected eligible");
    };
    let UndoRead::Eligible(repeat) = read_undo_scope_on(&store, lanes(tokens), &thread, "sub-1", &cancel).await.expect("repeat") else {
        panic!("expected eligible");
    };
    assert_eq!(first.token, repeat.token, "token must be deterministic across identical reads");
    assert_eq!(first.history_rev, 0);

    // Append a new hidden wake input row at the tail: `history_rev` stays 0, token must change.
    append_rows(tokens, &log, vec![hidden_wake_input("wake-tail", "t-wake", "card-tail"), run_started("t-wake")]).await;
    let UndoRead::Eligible(after_wake_start) = read_undo_scope_on(&store, lanes(tokens), &thread, "sub-1", &cancel).await.expect("after wake start") else {
        panic!("expected eligible");
    };
    assert_eq!(after_wake_start.history_rev, first.history_rev);
    assert!(after_wake_start.observed_tail_ordinal > first.observed_tail_ordinal);
    assert_ne!(after_wake_start.token, first.token, "new tail row must change scope token");
    assert_eq!(after_wake_start.turns[1].review, UndoTurnReview::Checkpoint { checkpoint_id: "wake-tail".into(), owner: thread.clone() });

    // Settle the wake without a review (`turndone` lacking `checkpointId`): review scope changes to
    // `NoReview` while `history_rev` stays 0, so token must change again.
    append_rows(tokens, &log, vec![turndone("end-wake", "t-wake", "failed", None, None), run_ended("t-wake", "failed")]).await;
    let UndoRead::Eligible(after_wake_settled) = read_undo_scope_on(&store, lanes(tokens), &thread, "sub-1", &cancel).await.expect("after wake settled") else {
        panic!("expected eligible");
    };
    assert_eq!(after_wake_settled.history_rev, first.history_rev);
    assert_eq!(after_wake_settled.turns[1].review, UndoTurnReview::NoReview(UndoNoReviewProof::WakeSettledWithoutCheckpoint));
    assert_ne!(after_wake_settled.token, after_wake_start.token, "review scope transition must change scope token");

    // Append a turnless notice display row at the tail: `turns` unchanged and `history_rev` still 0,
    // but suffix and observed tail changed, so token must change again.
    append_rows(
        tokens,
        &log,
        vec![commit(json!({
            "k": "item",
            "iid": "notice-tail",
            "form": "display",
            "model": false,
            "visible": true,
            "refs": [],
            "body": { "inline": { "kind": "notice", "id": "notice-tail", "text": "tail note", "tone": "info" } }
        }))],
    )
    .await;
    let UndoRead::Eligible(after_notice) = read_undo_scope_on(&store, lanes(tokens), &thread, "sub-1", &cancel).await.expect("after notice") else {
        panic!("expected eligible");
    };
    assert_eq!(after_notice.history_rev, first.history_rev);
    assert_eq!(after_notice.turns, after_wake_settled.turns);
    assert_ne!(after_notice.token, after_wake_settled.token, "tail display row must change scope token");
}

/// Defect 12: `is_agent_authored` must classify `sender` from the typed sender kinds writers
/// stamp (`"bot"`, `"lead"`), not treat every non-`"user"`/`"human"` string as agent-authored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repro_defect12_typed_sender_kind_does_not_guess_unknown_sender_as_agent() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let store = open_store(dir.path(), tokens).await;
    let thread = ThreadId::from("sess_sender_kind");

    let unknown_sender = commit(json!({
        "k": "item",
        "iid": "u-unknown-sender",
        "turn": "t-1",
        "role": "user",
        "form": "message",
        "model": true,
        "visible": true,
        "prompt": { "inline": "from custom ui" },
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": "from custom ui",
                "meta": { "transcript": { "messageId": "msg_custom", "clientSubmissionId": "sub-custom", "sender": "desktop-client" } }
            }
        }
    }));
    let bot_sender = commit(json!({
        "k": "item",
        "iid": "u-bot-sender",
        "turn": "t-2",
        "role": "user",
        "form": "message",
        "model": true,
        "visible": true,
        "prompt": { "inline": "from bot" },
        "refs": [],
        "body": {
            "inline": {
                "role": "user",
                "content": "from bot",
                "meta": { "transcript": { "messageId": "msg_bot", "clientSubmissionId": "sub-bot", "sender": "bot" } }
            }
        }
    }));
    let _log = create_thread(&store, tokens, thread.as_str(), LOG_ID_BASE, None, vec![unknown_sender, bot_sender]).await;

    let dyn_store: Arc<dyn ThreadStore> = store.clone();
    let cancel = CancellationToken::new();
    let custom_read = read_undo_scope_on(&dyn_store, lanes(tokens), &thread, "sub-custom", &cancel).await.unwrap();
    assert!(matches!(custom_read, UndoRead::Eligible(_)), "unknown sender string must not be guessed as agent-authored, got {custom_read:?}");
    let bot_read = read_undo_scope_on(&dyn_store, lanes(tokens), &thread, "sub-bot", &cancel).await.unwrap();
    assert!(matches!(bot_read, UndoRead::Ineligible(UndoIneligibleReason::AgentAuthored)), "typed sender 'bot' must be agent-authored, got {bot_read:?}");
}
