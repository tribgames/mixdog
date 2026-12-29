//! What the app's data takes on disk, by kind, and deleting it by choice (`storage/*`): the sizes ([`sizes`]) and what the
//! conversations name ([`refs`]), the owners of the stores ([`keepers`], [`conversations`]), the measurement and the deletion
//! over them ([`house`]) and what is shown of it ([`view`]), and the record that carries a deletion over a stop ([`journal`]).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::TaskClass;
use tokio_util::sync::CancellationToken;

pub mod conversations;
pub mod house;
mod journal;
pub mod keepers;
#[cfg(windows)]
pub mod packed;
pub mod refs;
pub mod service;
pub mod shared_copies;
pub mod sizes;
mod view;
mod weekly;

/// The tasks that delete stored data on their own time. They end before the sessions they ask are taken down: a session that is
/// gone from the directory looks like one at rest.
pub struct Work {
    pub stop: CancellationToken,
    running: tokio::sync::watch::Sender<usize>,
}

struct Running(Arc<Work>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.running.send_modify(|running| *running -= 1);
    }
}

impl Work {
    /// Ends with `app` at the latest.
    pub fn new(app: &CancellationToken) -> Arc<Self> {
        Arc::new(Self { stop: app.child_token(), running: tokio::sync::watch::Sender::new(0) })
    }

    /// Runs `task`, which ends soon after [`Self::stop`] is cancelled.
    pub fn during<F: Future>(self: &Arc<Self>, task: F) -> impl Future<Output = F::Output> + use<F> {
        self.running.send_modify(|running| *running += 1);
        let running = Running(self.clone());
        async move {
            let _running = running;
            task.await
        }
    }

    pub fn spawn(self: &Arc<Self>, name: &'static str, task: impl Future<Output = ()> + Send + 'static) {
        drop(mixdog_rt::spawn(name, TaskClass::Work, self.during(task)));
    }

    /// Stops them and waits until they ended, `within` this long.
    pub async fn end(&self, within: Duration) {
        self.stop.cancel();
        if mixdog_rt::time::timeout(within, self.running.subscribe().wait_for(|running| *running == 0)).await.is_err() {
            tracing::warn!("a deletion of stored data did not end in time");
        }
    }
}

fn millis(at: std::time::SystemTime) -> u64 {
    u64::try_from(mixdog_rt::time::epoch_ms(at)).unwrap_or(u64::MAX)
}

fn count(of: usize) -> u32 {
    u32::try_from(of).unwrap_or(u32::MAX)
}

/// Runs `job` once the lane has a place for it; `None` when it did not run.
async fn on_lane<R: Send + 'static>(
    lane: MaintenanceIo,
    cancel: &CancellationToken,
    job: impl FnOnce(&InLane<MaintenanceIo>) -> R + Send + 'static,
) -> Option<R> {
    mixdog_core_base::support::on_lane_wait(lane, cancel, job).await.ok()
}

/// Data folders whose disk has no room but what the reserve holds: a write fails there while the reserve is.
#[cfg(test)]
static FULL: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Replaces `file` whole, on the disk when it returns.
fn write(lane: &InLane<MaintenanceIo>, file: &Path, data: &[u8]) -> std::io::Result<()> {
    #[cfg(test)]
    #[allow(clippy::disallowed_methods, reason = "a test's full disk is told by its reserve file, on the lane this runs on")]
    if FULL.lock().unwrap().iter().any(|disk| file.starts_with(disk) && disk.join(mixdog_store::reserve::RESERVE_FILE).exists()) {
        return Err(std::io::ErrorKind::StorageFull.into());
    }
    if let Some(folder) = file.parent() {
        mixdog_statefile::create_dir_all(lane, folder)?;
    }
    mixdog_statefile::write_file_stepped(lane, file, data, &mixdog_statefile::Opts::default()).map(drop).map_err(|failure| failure.error)
}
