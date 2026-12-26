//! The record of the deletion under way: what was chosen, and each item before it is touched and once it had its turn. A line
//! is on the disk before what it tells of begins.

use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use mixdog_app_protocol::v2::storage::StorageCleanFailure;
use mixdog_app_protocol::v2::storage::StorageCleanRun;
use mixdog_app_protocol::v2::storage::StorageCleanState;
use mixdog_app_protocol::v2::storage::StorageKind;
use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use serde::Deserialize;
use serde::Serialize;

/// The work the person was told goes with a worktree, and agreed to lose.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loss {
    /// Files with uncommitted changes, and the ignored ones nothing restores.
    pub uncommitted: u64,
    /// Commits the merge target lacks. Their branch, or a recovery ref, stays.
    pub unmerged: u64,
    /// Stands for the very work.
    #[serde(default)]
    pub stamp: Option<String>,
}

/// One chosen item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub id: String,
    /// What its keeper finds it by; none for an id nothing was listed under.
    pub subject: Option<String>,
    pub kind: Option<StorageKind>,
    pub name: String,
    /// What the person agreed to lose with it.
    #[serde(default)]
    pub loss: Loss,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Line {
    Run {
        run: String,
        kind: Option<StorageKind>,
        at: i64,
        items: Vec<Chosen>,
        /// What the choice left of its place.
        #[serde(default)]
        left: u32,
    },
    /// The blobs to take back once nothing names them: those of the conversations about to go.
    Blobs(Vec<String>),
    Begin(usize),
    End {
        item: usize,
        freed: u64,
        failure: Option<StorageCleanFailure>,
    },
    /// The blobs told so far were looked at; what they freed.
    Collected(u64),
    Finish {
        state: StorageCleanState,
        at: i64,
    },
}

/// What the lines tell of the last run.
pub struct Told {
    pub run: StorageCleanRun,
    pub items: Vec<Chosen>,
    pub left: u32,
    pub finished: bool,
    /// Items without an end, that were begun.
    pub begun: Option<usize>,
    pub blobs: Vec<String>,
}

#[derive(Clone)]
pub struct Journal(PathBuf);

impl Journal {
    pub fn new(folder: &Path) -> Self {
        Self(folder.join("clean.journal"))
    }

    /// Starts the record of a run over, with the blobs an earlier one still owes.
    pub fn start(&self, lane: &InLane<MaintenanceIo>, line: &Line, owed: Vec<String>) -> std::io::Result<()> {
        let mut text = serde_json::to_vec(line)?;
        text.push(b'\n');
        if !owed.is_empty() {
            text.extend(serde_json::to_vec(&Line::Blobs(owed))?);
            text.push(b'\n');
        }
        super::write(lane, &self.0, &text)
    }

    pub fn add(&self, lane: &InLane<MaintenanceIo>, line: &Line) -> std::io::Result<()> {
        let mut text = serde_json::to_vec(line)?;
        text.push(b'\n');
        let mut file = mixdog_fsio::OpenOptions::new().append(true).open(lane, &self.0)?;
        file.write_all(&text)?;
        file.sync_data(lane)
    }

    /// `None` without a record of a run.
    pub fn read(&self, lane: &InLane<MaintenanceIo>) -> Option<Told> {
        let text = mixdog_fsio::read(lane, &self.0).ok()?;
        // The last line may be cut off: what it was to tell of had not begun.
        let mut lines = text.split(|byte| *byte == b'\n').map_while(|line| serde_json::from_slice::<Line>(line).ok());
        let Some(Line::Run { run, kind, at, items, left }) = lines.next() else { return None };
        let total = u32::try_from(items.len()).unwrap_or(u32::MAX);
        let run = StorageCleanRun {
            run_id: run,
            kind,
            seq: 0,
            state: StorageCleanState::Interrupted,
            total,
            done: 0,
            freed_bytes: 0,
            current: None,
            failed: 0,
            failures: Vec::new(),
            started_at: at,
            finished_at: None,
        };
        let mut told = Told { run, items, left, finished: false, begun: None, blobs: Vec::new() };
        for line in lines {
            told.run.seq += 1;
            match line {
                Line::Run { .. } => return None,
                Line::Blobs(blobs) => told.blobs.extend(blobs),
                Line::Begin(item) => told.begun = Some(item),
                Line::End { freed, failure, .. } => {
                    told.begun = None;
                    told.run.done += 1;
                    told.run.freed_bytes += freed;
                    super::house::add_failure(&mut told.run, failure);
                }
                Line::Collected(freed) => {
                    told.blobs.clear();
                    told.run.freed_bytes += freed;
                }
                Line::Finish { state, at } => {
                    told.finished = true;
                    told.run.state = state;
                    told.run.finished_at = Some(at);
                }
            }
        }
        Some(told)
    }
}
