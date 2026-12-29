//! Which conversation each kept command log belongs to, so that a look at one conversation's commands never goes through the
//! whole folder. In memory: the records beside the logs say it on disk ([`super::spill`]), and one pass over the folder reads
//! them into here (`ExecRuntime::tidy_logs`); a job this runtime runs is added as its record is written.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::MutexGuard;

use mixdog_protocol::short_note::names_task;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::spill::job_file;

/// How long after one pass over the folder a command starts the next.
const PASS_EVERY_MS: u64 = 24 * 60 * 60 * 1000;
/// The same after a pass that could not read everything.
const PASS_AGAIN_MS: u64 = 60 * 60 * 1000;

/// What is known of one job without its record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LogEntry {
    pub(super) background: bool,
    /// Its record does not say that its whole process tree is gone.
    pub(super) open: bool,
    /// Its own process; 0 when the record names none.
    pub(super) pid: u32,
    /// Its files are named by its id, as an earlier version did, whatever the id.
    pub(super) id_named: bool,
}

impl LogEntry {
    /// What the files of the job `id` are named by.
    fn file(&self, id: &str) -> String {
        if self.id_named { id.to_owned() } else { job_file(id) }
    }
}

/// How far the passes got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Known {
    Nothing,
    /// The records written lately, among them every ended job that still answers a read.
    Fresh,
    /// A pass ended; whether it read every record.
    All {
        whole: bool,
    },
}

struct State {
    owners: HashMap<String, HashMap<String, LogEntry>>,
    /// What the files of the jobs are named by which the pass found and has not read yet.
    unread: HashSet<String>,
    /// The deleted conversations whose files a pass may still find.
    purged: HashSet<String>,
    begun_ms: Option<u64>,
    /// A pass counts as begun and has not listed the folder.
    asked: bool,
}

pub(super) struct LogIndex {
    state: Mutex<State>,
    known: watch::Sender<Known>,
}

impl Default for LogIndex {
    fn default() -> Self {
        let state = State { owners: HashMap::new(), unread: HashSet::new(), purged: HashSet::new(), begun_ms: None, asked: false };
        Self { state: Mutex::new(state), known: watch::Sender::new(Known::Nothing) }
    }
}

impl LogIndex {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a pass is due at `now_ms`, which then counts as begun.
    pub(super) fn take_due(&self, now_ms: u64) -> bool {
        let every = if *self.known.borrow() == (Known::All { whole: false }) { PASS_AGAIN_MS } else { PASS_EVERY_MS };
        let mut state = self.state();
        let due = state.begun_ms.is_none_or(|begun| now_ms.abs_diff(begun) >= every);
        if due {
            state.begun_ms = Some(now_ms);
            state.asked = true;
        }
        due
    }

    /// Whether the pass [`Self::take_due`] asked for has not begun, by whoever asked.
    pub(super) fn awaits_pass(&self) -> bool {
        self.state().asked
    }

    /// A pass begins: the jobs known before it lists the folder, by what their files are named by, and whether each is a background
    /// one not known to be over.
    pub(super) fn begin(&self, now_ms: u64) -> HashMap<String, (String, bool)> {
        let mut state = self.state();
        state.begun_ms = Some(now_ms);
        state.asked = false;
        if *self.known.borrow() == (Known::All { whole: true }) {
            state.purged.clear();
        }
        let entries = state.owners.values().flatten();
        entries.map(|(id, entry)| (entry.file(id), (id.clone(), entry.background && entry.open))).collect()
    }

    pub(super) fn expect(&self, files: impl Iterator<Item = String>) {
        self.state().unread = files.collect();
    }

    pub(super) fn fresh_known(&self) {
        self.known.send_if_modified(|known| {
            let first = *known == Known::Nothing;
            if first {
                *known = Known::Fresh;
            }
            first
        });
    }

    /// The pass ended; `gone`: the ids whose record the folder no longer has.
    pub(super) fn end(&self, whole: bool, gone: &HashSet<String>) {
        {
            let mut state = self.state();
            state.unread = HashSet::new();
            if !gone.is_empty() {
                state.owners.retain(|_, jobs| {
                    jobs.retain(|id, _| !gone.contains(id));
                    !jobs.is_empty()
                });
            }
        }
        self.known.send_replace(Known::All { whole });
    }

    pub(super) fn known(&self) -> Known {
        *self.known.borrow()
    }

    /// Waits until at least `wanted` is known or `cancel`; what is known then.
    pub(super) async fn reached(&self, wanted: Known, cancel: &CancellationToken) -> Known {
        let mut known = self.known.subscribe();
        tokio::select! {
            biased;
            reached = known.wait_for(|known| *known >= wanted) => reached.map_or(Known::Nothing, |known| *known),
            () = cancel.cancelled() => Known::Nothing,
        }
    }

    /// The record of `owner`'s job `id` is written.
    pub(super) fn put(&self, owner: &str, id: &str, entry: LogEntry) {
        self.state().owners.entry(owner.to_owned()).or_default().insert(id.to_owned(), entry);
    }

    /// The pass read `id`'s record; `false` when its conversation was deleted meanwhile, whose files go.
    pub(super) fn found(&self, owner: &str, id: &str, entry: LogEntry) -> bool {
        let mut state = self.state();
        state.unread.remove(&entry.file(id));
        if state.purged.contains(owner) {
            return false;
        }
        state.owners.entry(owner.to_owned()).or_default().insert(id.to_owned(), entry);
        true
    }

    pub(super) fn remove(&self, owner: &str, id: &str) {
        let mut state = self.state();
        state.unread.remove(id);
        state.unread.remove(&job_file(id));
        if let Some(jobs) = state.owners.get_mut(owner) {
            jobs.remove(id);
            if jobs.is_empty() {
                state.owners.remove(owner);
            }
        }
    }

    /// `owner` is deleted: what the files of its jobs are named by, which are forgotten here.
    pub(super) fn purge(&self, owner: &str) -> Vec<String> {
        let mut state = self.state();
        state.purged.insert(owner.to_owned());
        state.owners.remove(owner).into_iter().flatten().map(|(id, entry)| entry.file(&id)).collect()
    }

    pub(super) fn is_purged(&self, owner: &str) -> bool {
        self.state().purged.contains(owner)
    }

    /// `owner`'s background jobs, by id, with what their files are named by.
    pub(super) fn background(&self, owner: &str) -> Vec<(String, String)> {
        let state = self.state();
        let own = state.owners.get(owner).into_iter().flatten().filter(|(_, entry)| entry.background);
        let mut jobs: Vec<_> = own.map(|(id, entry)| (id.clone(), entry.file(id))).collect();
        jobs.sort_unstable();
        jobs
    }

    /// The jobs the short id `given` names, as [`Self::background`] has them: `owner`'s, and those whose record is not read yet and
    /// whose files are named by their id.
    pub(super) fn named(&self, owner: &str, given: &str) -> Vec<(String, String)> {
        let state = self.state();
        let own = state.owners.get(owner).into_iter().flatten().map(|(id, entry)| (id.clone(), entry.file(id)));
        own.chain(state.unread.iter().map(|file| (file.clone(), file.clone()))).filter(|(id, _)| names_task(id, given)).collect()
    }

    /// The jobs that may have left a process, by id, with their owner and that process.
    pub(super) fn open(&self) -> Vec<(String, String, u32)> {
        let state = self.state();
        let jobs = state.owners.iter().flat_map(|(owner, jobs)| jobs.iter().map(move |(id, entry)| (owner, id, entry)));
        jobs.filter(|(_, _, entry)| entry.open && entry.pid > 0).map(|(owner, id, entry)| (id.clone(), owner.clone(), entry.pid)).collect()
    }
}
