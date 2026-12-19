//! Queue entries restored or refused and handed back.

use super::*;

/// A queue entry an earlier build wrote (its `{"type":"text"}` part beside an image, which this build's intake would have
/// cleaned) is delivered under the one rule on resume: the image reaches the turn's input row, the entry is delivered.
#[tokio::test(start_paused = true)]
async fn a_restored_queue_entry_keeps_its_image_beside_an_empty_text_part() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::bounded::Text;
    use mixdog_store::schema::record::{DequeueReason, QueueAction, QueueRecord, Record};
    let rig = Rig::new();
    let inputs: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = inputs.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            lock(&seen).push(serde_json::to_value(&run.input.prompt).unwrap());
            RunOutcome::Completed(Default::default())
        })
    }));
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    let reference = "c".repeat(64);
    let entry = json!({
        "message": [
            { "type": "text", "text": "look" },
            { "type": "image", "mimeType": "image/png", "attachmentRef": reference, "sizeBytes": 5 },
            { "type": "text" }
        ],
        "enqueuedAt": 1,
        "priority": "next"
    });
    rig.store.append_record(
        &handle.id,
        Record::Queue(QueueRecord {
            qid: Text::try_from("restored-1").unwrap(),
            action: QueueAction::Enqueue,
            reason: None,
            op: None,
            entry: Some(Slot::Inline(entry)),
        }),
    );
    let second = SessionDirectory::new(rig.deps());
    let reopened = second.open_handle(&handle.id, &CallContext::internal("test")).await.expect("open");
    reopened.cell.deliver(super::super::control::Ctl::Resumed);
    eventually_on!(&[&reopened.cell.stepped], || (!lock(&inputs).is_empty()).then_some(())).await;
    let content = lock(&inputs)[0].clone();
    assert_eq!(content[0]["text"], "look");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["attachmentRef"], json!(reference));
    assert_eq!(content.as_array().map(Vec::len), Some(2), "the empty text part is left out: {content}");
    let dequeued: Vec<DequeueReason> = rig
        .store
        .records(&handle.id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::Queue(queue) if queue.action == QueueAction::Dequeue => queue.reason,
            _ => None,
        })
        .collect();
    assert_eq!(dequeued, [DequeueReason::Delivered]);
}

/// A restored queue entry that cannot be delivered is handed back to its sender under the submission id the sender registered
/// (`options.clientSubmissionId`, what a composer's `wasSubmittedHere` knows), and leaves the queue as cancelled, not delivered.
#[tokio::test(start_paused = true)]
async fn a_refused_queue_entry_is_handed_back_under_its_client_submission_id() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::bounded::Text;
    use mixdog_store::schema::record::{DequeueReason, QueueAction, QueueRecord, Record};
    let rig = Rig::new();
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    let entry = json!({
        "message": [{ "type": "text", "text": "look" }, { "type": "text", "attachmentRef": 5 }],
        "options": { "clientSubmissionId": "desktop-submit-abc", "displayText": "look" },
        "enqueuedAt": 1,
        "priority": "next"
    });
    rig.store.append_record(
        &handle.id,
        Record::Queue(QueueRecord {
            qid: Text::try_from("restored-2").unwrap(),
            action: QueueAction::Enqueue,
            reason: None,
            op: None,
            entry: Some(Slot::Inline(entry)),
        }),
    );
    let second = SessionDirectory::new(rig.deps());
    let reopened = second.open_handle(&handle.id, &CallContext::internal("test")).await.expect("open");
    reopened.cell.deliver(super::super::control::Ctl::Resumed);
    let restores = || -> Vec<Value> {
        rig.feeds.frames(handle.id.as_str()).into_iter().filter(|(_, method, _)| method == "thread/promptRestore").map(|(_, _, value)| value).collect()
    };
    eventually_on!(&[&reopened.cell.stepped, &*rig.feeds.published], || (!restores().is_empty()).then_some(())).await;
    let restore = restores().pop().unwrap();
    assert_eq!(restore["value"]["ids"], json!(["desktop-submit-abc"]), "{restore}");
    assert_eq!(restore["value"]["text"], "look", "{restore}");
    let dequeued: Vec<DequeueReason> = rig
        .store
        .records(&handle.id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::Queue(queue) if queue.action == QueueAction::Dequeue => queue.reason,
            _ => None,
        })
        .collect();
    assert_eq!(dequeued, [DequeueReason::Cancelled]);
}

/// One drain that refuses a prompt and hands back a slash command publishes one hand-back holding both, in queue order: the
/// command's hand-back does not replace the refused prompt's in the session state's one slot.
#[tokio::test(start_paused = true)]
async fn a_drain_hands_back_a_refused_prompt_and_a_command_together() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::bounded::Text;
    use mixdog_store::schema::record::{DequeueReason, QueueAction, QueueRecord, Record};
    let rig = Rig::new();
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    let command = json!({ "message": "/usage", "options": { "clientSubmissionId": "sub-usage" }, "enqueuedAt": 1, "priority": "next" });
    let refused = json!({
        "message": [{ "type": "text", "text": "look" }, { "type": "text", "attachmentRef": 5 }],
        "options": { "clientSubmissionId": "desktop-submit-abc", "displayText": "look" },
        "enqueuedAt": 2,
        "priority": "next"
    });
    for (qid, entry) in [("restored-command", command), ("restored-refused", refused)] {
        rig.store.append_record(
            &handle.id,
            Record::Queue(QueueRecord {
                qid: Text::try_from(qid).unwrap(),
                action: QueueAction::Enqueue,
                reason: None,
                op: None,
                entry: Some(Slot::Inline(entry)),
            }),
        );
    }
    let second = SessionDirectory::new(rig.deps());
    let reopened = second.open_handle(&handle.id, &CallContext::internal("test")).await.expect("open");
    reopened.cell.deliver(super::super::control::Ctl::Resumed);
    let restores = || -> Vec<Value> {
        rig.feeds.frames(handle.id.as_str()).into_iter().filter(|(_, method, _)| method == "thread/promptRestore").map(|(_, _, value)| value).collect()
    };
    eventually_on!(&[&reopened.cell.stepped, &*rig.feeds.published], || (reopened.cell.queued.load().is_empty() && !restores().is_empty()).then_some(())).await;
    let restores = restores();
    assert_eq!(restores.len(), 1, "one hand-back for the drain: {restores:?}");
    assert_eq!(restores[0]["value"]["ids"], json!(["sub-usage", "desktop-submit-abc"]), "{restores:?}");
    assert_eq!(restores[0]["value"]["text"], "/usage\nlook", "{restores:?}");
    let dequeued: Vec<DequeueReason> = rig
        .store
        .records(&handle.id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::Queue(queue) if queue.action == QueueAction::Dequeue => queue.reason,
            _ => None,
        })
        .collect();
    assert_eq!(dequeued, [DequeueReason::Cancelled, DequeueReason::Cancelled]);
}
