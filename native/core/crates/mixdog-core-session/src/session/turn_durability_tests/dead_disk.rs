//! A disk that refuses every write is asked again when there is something new to write or its wait is over, never in a loop, and
//! nothing a run waits for stays behind what it refused.

use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use tokio::sync::Notify;

use super::super::room_log::{RoomLog, SessionRoomLog};
use super::super::testing::{MemStore, awaiting, lock};
use super::*;

/// How long a loop is given to show itself: one commits thousands of times in it.
const WATCHED: Duration = Duration::from_millis(300);
/// Every commit of an order below, with room for one more per record: none asks the disk again on its own.
const MOST: usize = 8;

/// The store refuses every write from here; the returned count is of the records it was asked to write.
fn full(store: &MemStore) -> Arc<AtomicUsize> {
    let asked = Arc::new(AtomicUsize::new(0));
    let counts = asked.clone();
    *lock(&store.indeterminate_when) = Some(Box::new(move |_| {
        counts.fetch_add(1, SeqCst);
        false
    }));
    *lock(&store.failing) = Some(mixdog_store::log::DISK_FULL.into());
    asked
}

fn texts_of(rig: &Rig, handle: &SessionHandle) -> Vec<String> {
    stored(rig, &handle.id).into_iter().filter(|text| !text.is_empty()).collect()
}

/// A room post is refused and kept while a running turn's draft waits behind it, with a row behind the draft where `with_row`.
async fn a_draft_behind_a_kept_post(with_row: bool) {
    let rig = Rig::new();
    let (ready, drafts) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let answered = Arc::new(Notify::new());
    let (is_ready, may_draft, answers) = (ready.clone(), drafts.clone(), answered.clone());
    rig.set_script(Arc::new(move |run| {
        let (is_ready, may_draft, answers) = (is_ready.clone(), may_draft.clone(), answers.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            is_ready.notify_one();
            may_draft.notified().await;
            let drafted = run.port.queue_draft(json!({ "text": "streamed" })).await.expect("handed on");
            if with_row {
                let (drafted, kept) = tokio::join!(run.port.saved(drafted), run.port.commit_item(row("c")));
                assert!(matches!((&drafted, &kept), (Ok(()), Ok(()))), "{drafted:?} {kept:?}");
            } else {
                run.port.saved(drafted).await.expect("drafted");
            }
            answers.notify_one();
            may_draft.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    turn(&handle, "first task", "op-1").await;
    awaiting(|| "the run".to_owned(), ready.notified()).await;
    crate::eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let (commit_tx, commit_rx) = std::sync::mpsc::channel();
    let commit_arrived = Arc::new(Notify::new());
    let asked = full(&rig.store);
    *lock(&rig.store.commit_gate) = Some((commit_arrived.clone(), commit_rx));
    let posting = tokio::spawn({
        let (directory, id) = (directory.clone(), handle.id.clone());
        let post = json!({ "role": "user", "content": "posted", "meta": { "transcript": { "messageId": "m1" } } });
        async move { SessionRoomLog::new(directory).append_rows(id.as_str(), vec![post]).await }
    });
    awaiting(|| "the post's write".to_owned(), commit_arrived.notified()).await;
    drafts.notify_one();
    super::super::tests::caught_up(&handle).await;
    if with_row {
        crate::eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) > 1).then_some(())).await;
    }
    commit_tx.send(()).expect("the write waits");
    awaiting(|| "the post's answer".to_owned(), posting).await.expect("it ran").expect_err("the post hears that it is not saved");
    awaiting(|| format!("the draft's answer, {} records asked for", asked.load(SeqCst)), answered.notified()).await;
    tokio::time::sleep(WATCHED).await;
    assert!(asked.load(SeqCst) <= MOST, "{} records asked for", asked.load(SeqCst));
    *lock(&rig.store.failing) = None;
    drafts.notify_one();
    let expected: &[&str] = if with_row { &["first task", "posted", "c"] } else { &["first task", "posted"] };
    crate::eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || (texts_of(&rig, &handle).len() == expected.len()).then_some(())).await;
    assert_eq!(texts_of(&rig, &handle), expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_draft_and_a_row_behind_a_post_the_disk_refused_are_answered_without_a_loop() {
    a_draft_behind_a_kept_post(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_draft_alone_behind_a_post_the_disk_refused_is_written() {
    a_draft_behind_a_kept_post(false).await;
}
