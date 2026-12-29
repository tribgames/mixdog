//! What goes over all the stored files of a kind at its own pace: a while after the start, and again after a week.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;

use super::Work;
use super::conversations::Conversations;
use super::millis;
use super::on_lane;

/// The start of the app comes first.
const FIRST: Duration = Duration::from_secs(10 * 60);
/// How often it is asked whether it is time, and whether the conversations of an earlier version are converted.
const LOOK: Duration = Duration::from_secs(60 * 60);
const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Runs `round` whenever the last one that came to its end, as `mark` has it, is a week ago. `round` says whether it did.
pub fn weekly<F: Future<Output = bool> + Send>(
    name: &'static str,
    mark: PathBuf,
    lane: MaintenanceIo,
    conversations: Arc<dyn Conversations>,
    work: &Arc<Work>,
    round: impl Fn() -> F + Send + Sync + 'static,
) {
    let own = work.clone();
    work.spawn(name, async move {
        let (mut pause, mut last) = (FIRST, None);
        while mixdog_rt::time::timeout(pause, own.stop.cancelled()).await.is_err() {
            pause = LOOK;
            if !conversations.is_ready() || !conversations.owns() {
                continue;
            }
            if last.is_none() {
                last = last_round(&mark, lane, &own).await;
            }
            if last.is_some_and(is_due) && round().await && conversations.owns() {
                let (mark, now) = (mark.clone(), millis(mixdog_rt::wall_clock!()));
                last = Some(Some(now));
                // Without it the next start looks at all of them again.
                let _ = on_lane(lane, &own.stop, move |lane| super::write(lane, &mark, now.to_string().as_bytes())).await;
            }
        }
    });
}

/// What one lane job of a round did.
pub struct Turn {
    pub files: u64,
    pub bytes: u64,
    /// The round came to its end.
    pub is_last: bool,
}

/// Takes `state` through one `turn` after another, `pause` apart: the files and bytes of all of them, `None` when they were cut
/// short.
pub async fn in_turns<S: Send + 'static>(
    mut state: S,
    turn: fn(&InLane<MaintenanceIo>, &mut S) -> Turn,
    pause: Duration,
    lane: MaintenanceIo,
    conversations: &dyn Conversations,
    work: &Work,
) -> Option<(u64, u64)> {
    let (mut files, mut bytes) = (0, 0);
    loop {
        if !conversations.owns() {
            return None;
        }
        let done;
        (done, state) = on_lane(lane, &work.stop, move |lane| (turn(lane, &mut state), state)).await?;
        files += done.files;
        bytes += done.bytes;
        if done.is_last {
            return Some((files, bytes));
        }
        if mixdog_rt::time::timeout(pause, work.stop.cancelled()).await.is_ok() {
            return None;
        }
    }
}

/// When the last round ended, as `mark` has it, `Some(None)` without one; `None` when it could not be asked for.
async fn last_round(mark: &Path, lane: MaintenanceIo, work: &Work) -> Option<Option<u64>> {
    let mark = mark.to_path_buf();
    on_lane(lane, &work.stop, move |lane| mixdog_fsio::read_to_string(lane, mark).ok()?.trim().parse::<u64>().ok()).await
}

fn is_due(last: Option<u64>) -> bool {
    let now = millis(mixdog_rt::wall_clock!());
    // A time to come is a clock that was set back.
    last.is_none_or(|last| now.checked_sub(last).is_none_or(|since| u128::from(since) >= WEEK.as_millis()))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "the test lays out its folder on the test thread")]
mod tests {
    use super::*;

    #[tokio::test]
    async fn it_is_due_without_a_time_after_a_week_and_when_the_clock_went_back() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("mark");
        let (lane, work) = (mixdog_rt::testing::tokens().maintenance_io, Work::new(&tokio_util::sync::CancellationToken::new()));
        assert!(is_due(last_round(&mark, lane, &work).await.unwrap()));
        let now = mixdog_rt::wall_clock!();
        for (last, due) in [(now, false), (now - WEEK, true), (now + WEEK, true)] {
            std::fs::write(&mark, millis(last).to_string()).unwrap();
            assert_eq!(is_due(last_round(&mark, lane, &work).await.unwrap()), due);
        }
    }
}
