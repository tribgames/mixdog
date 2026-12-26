//! What the app's data takes on disk, by kind, and deleting it by choice (`storage/*`): the sizes ([`sizes`]) and what the
//! conversations name ([`refs`]), the owners of the stores ([`keepers`], [`conversations`]), the measurement and the deletion
//! over them ([`house`]), and the record that carries a deletion over a stop ([`journal`]).

use std::path::Path;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use tokio_util::sync::CancellationToken;

pub mod conversations;
pub mod house;
mod journal;
pub mod keepers;
pub mod refs;
pub mod service;
pub mod sizes;

/// Runs `job` once the lane has a place for it; `None` when it did not run.
async fn on_lane<R: Send + 'static>(
    lane: MaintenanceIo,
    cancel: &CancellationToken,
    job: impl FnOnce(&InLane<MaintenanceIo>) -> R + Send + 'static,
) -> Option<R> {
    mixdog_core_base::support::on_lane_wait(lane, cancel, job).await.ok()
}

/// Replaces `file` whole, on the disk when it returns.
fn write(lane: &InLane<MaintenanceIo>, file: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        mixdog_statefile::create_dir_all(lane, folder)?;
    }
    mixdog_statefile::write_file_stepped(lane, file, data, &mixdog_statefile::Opts::default()).map(drop).map_err(|failure| failure.error)
}
