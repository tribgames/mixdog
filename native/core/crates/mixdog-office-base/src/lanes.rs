//! A job of the office engines on a runtime lane.

use mixdog_rt::{CancellationToken, InLane, LaneToken};

/// Puts `job` on `lane` and waits for its answer; a lane that cannot take it, or drops it unrun, is the error text.
pub async fn lane_job<L, R, F>(lane: L, cancel: &CancellationToken, job: F) -> Result<R, String>
where
    L: LaneToken,
    R: Send + 'static,
    F: FnOnce(&InLane<L>) -> R + Send + 'static,
{
    let handle = lane.submit_wait(cancel, job).await.map_err(|error| error.to_string())?;
    handle.await.map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_answers_through_its_lane() {
        let lanes = mixdog_rt::testing::tokens();
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        let cases: [(&str, Result<usize, String>); 3] = [("", Ok(0)), ("lane", Ok(4)), ("레인", Ok(6))];
        for (text, expected) in cases {
            let owned = text.to_owned();
            let answer = runtime.block_on(lane_job(lanes.cpu_bulk, &CancellationToken::new(), move |_| owned.len()));
            assert_eq!(answer, expected, "{text}");
        }
    }
}
