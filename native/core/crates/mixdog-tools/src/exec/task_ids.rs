//! The numbers background work is named by (`b344`, `c345`): counted up over the whole data directory, so no session, sub-agent,
//! fork or later run ever sees one again.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "lane job bodies are the sanctioned home of blocking file I/O (clippy.toml)")]

use std::io::Read;
use std::io::Seek;
use std::io::Write;
use std::ops::Range;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::PoisonError;

use mixdog_rt::DurabilityIo;
use mixdog_rt::LaneToken;
use tokio_util::sync::CancellationToken;

/// Numbers taken from the file at a time; what a process does not use is skipped.
const BLOCK: u64 = 100;

pub struct TaskIds {
    file: PathBuf,
    lane: DurabilityIo,
    left: Mutex<Range<u64>>,
    refill: tokio::sync::Semaphore,
}

impl TaskIds {
    /// `file` holds the last number any process has taken; it is made with the first one.
    pub fn new(file: PathBuf, lane: DurabilityIo) -> Self {
        Self { file, lane, left: Mutex::new(0..0), refill: tokio::sync::Semaphore::new(1) }
    }

    fn take(&self) -> Option<u64> {
        self.left.lock().unwrap_or_else(PoisonError::into_inner).next()
    }

    pub async fn next(&self) -> u64 {
        loop {
            if let Some(number) = self.take() {
                return number;
            }
            let _one = self.refill.acquire().await;
            if let Some(number) = self.take() {
                return number;
            }
            let file = self.file.clone();
            let reserved = match self.lane.submit(&CancellationToken::new(), move |_| reserve(&file)) {
                Ok(job) => job.await.ok().and_then(Result::ok),
                Err(_) => None,
            };
            *self.left.lock().unwrap_or_else(PoisonError::into_inner) = reserved.unwrap_or_else(from_clock);
        }
    }
}

/// Numbers no count reaches, for a count that cannot be read or kept: a longer name, never one given before.
fn from_clock() -> Range<u64> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_micros());
    let now = u64::try_from(now).unwrap_or(u64::MAX - BLOCK);
    now..now + BLOCK
}

fn reserve(path: &Path) -> std::io::Result<Range<u64>> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::File::options().read(true).write(true).create(true).truncate(false).open(path)?;
    // Another process of the same data directory counts on from here.
    file.lock()?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let last = match text.trim() {
        "" => 0,
        text => text.parse::<u64>().map_err(std::io::Error::other)?,
    };
    file.rewind()?;
    file.write_all((last + BLOCK).to_string().as_bytes())?;
    file.sync_data()?;
    Ok(last + 1..last + BLOCK + 1)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// Two processes over one data directory, and a later one, never give a number twice; a damaged count is left as it is and
    /// what is given then is new too.
    #[tokio::test]
    async fn a_number_is_given_once_across_processes_and_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data").join("task-ids");
        let lane = mixdog_rt::testing::tokens().durability_io;
        let mut seen = HashSet::new();
        let (one, two) = (TaskIds::new(file.clone(), lane), TaskIds::new(file.clone(), lane));
        assert_eq!(one.next().await, 1);
        seen.insert(1);
        for _ in 0..150 {
            let (a, b) = tokio::join!(one.next(), two.next());
            assert!(seen.insert(a) && seen.insert(b), "{a} {b}");
        }
        let after = TaskIds::new(file.clone(), lane).next().await;
        assert!(after > *seen.iter().max().unwrap(), "{after}");
        std::fs::write(&file, "x").unwrap();
        assert!(TaskIds::new(file.clone(), lane).next().await > 1_000_000_000_000);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "x");
    }
}
