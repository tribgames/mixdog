//! The blobs and the tool results, which are written once, are packed by the file system ([`mixdog_store::packed`]): a twentieth of
//! the time, so that neither the app nor a build has to wait for it.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::time::Instant;
use mixdog_store::blobs::BlobStore;
use mixdog_store::packed::Round;

use super::Work;
use super::conversations::Conversations;
use super::on_lane;
use super::weekly::Turn;
use super::weekly::in_turns;
use super::weekly::weekly;

const TURN: Duration = Duration::from_millis(100);
const PAUSE: Duration = Duration::from_secs(2);

pub fn pack(blobs: &BlobStore, data: PathBuf, lane: MaintenanceIo, conversations: Arc<dyn Conversations>, work: &Arc<Work>) {
    let roots = vec![blobs.root().to_path_buf(), data.join("tool-results")];
    let (own, asked) = (work.clone(), conversations.clone());
    weekly("storage-packed", data.join("storage").join("packed"), lane, conversations, work, move || {
        let (data, roots, conversations, work) = (data.clone(), roots.clone(), asked.clone(), own.clone());
        async move { round(data, roots, lane, &*conversations, &work).await.is_some() }
    });
}

/// `None` when it did not come to all.
async fn round(data: PathBuf, roots: Vec<PathBuf>, lane: MaintenanceIo, conversations: &dyn Conversations, work: &Work) -> Option<()> {
    let round = on_lane(lane, &work.stop, move |lane| Round::begin(lane, &data, roots)).await?;
    let turn = |lane: &InLane<MaintenanceIo>, round: &mut Round| {
        let packed = round.turn(lane, Instant::now() + TURN);
        Turn { files: packed.files, bytes: packed.freed, is_last: packed.unsupported || round.is_done() }
    };
    let (files, freed) = in_turns(round, turn, PAUSE, lane, conversations, work).await?;
    if files > 0 {
        mixdog_rt::node_stderr!("[storage] {files} files that are only read were packed: {freed} bytes freed");
    }
    Some(())
}
