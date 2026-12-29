//! The copies of pictures that do not share the bytes of their blobs ([`mixdog_store::named_copies`]) come to share them, a part at
//! a time: those made before copies did, by an older core since, or by a move or a restore that made each file anew.

use std::sync::Arc;
use std::time::Duration;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::time::Instant;
use mixdog_store::blobs::BlobStore;

use super::Work;
use super::conversations::Conversations;
use super::on_lane;
use super::weekly::Turn;
use super::weekly::in_turns;
use super::weekly::weekly;

const TURN: Duration = Duration::from_millis(500);
const PAUSE: Duration = Duration::from_millis(500);

pub fn share(blobs: BlobStore, lane: MaintenanceIo, conversations: Arc<dyn Conversations>, work: &Arc<Work>) {
    let (mark, own, asked) = (blobs.shared_mark(), work.clone(), conversations.clone());
    weekly("storage-shared-copies", mark, lane, conversations, work, move || {
        let (blobs, conversations, work) = (blobs.clone(), asked.clone(), own.clone());
        async move { round(&blobs, lane, &*conversations, &work, PAUSE).await.is_some() }
    });
}

/// How many copies came to share their bytes, and the bytes; `None` when it did not come to all.
async fn round(blobs: &BlobStore, lane: MaintenanceIo, conversations: &dyn Conversations, work: &Work, pause: Duration) -> Option<(u64, u64)> {
    let store = blobs.clone();
    let listed = on_lane(lane, &work.stop, move |lane| mixdog_statefile::list_dir(lane, &store.copies_dir())).await?;
    let names = match listed {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        listed => listed.ok()?,
    };
    let turn = |lane: &InLane<MaintenanceIo>, (store, names): &mut (BlobStore, Vec<String>)| {
        let shared = store.share_copies(lane, names, Instant::now() + TURN);
        Turn { files: shared.copies, bytes: shared.bytes, is_last: shared.unsupported || names.is_empty() }
    };
    let (copies, bytes) = in_turns((blobs.clone(), names), turn, pause, lane, conversations, work).await?;
    if copies > 0 {
        mixdog_rt::node_stderr!("[storage] {copies} copies of pictures share the bytes of their originals now: {bytes} bytes freed");
    }
    Some((copies, bytes))
}

#[cfg(test)]
#[path = "shared_copies_tests.rs"]
mod tests;
