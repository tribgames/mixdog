//! What reads learned of a large file's lines: how many it has, and where some of them start, so that a later window
//! begins near its first line instead of at byte 0. It is kept for one version of the file and answers for no other.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::SystemTime;

use mixdog_core_api::domain::fs::FileStat;

use super::read_state::FileVersion;
use super::read_state::same_version;

/// What all the files' entries may hold together.
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Marks lie at least this far apart, and farther where a file would hold more than `MAX_MARKS` of them.
const MARK_GAP: u64 = 64 * 1024;
const MAX_MARKS: u64 = 4096;
/// An entry not used for this long is dropped.
const IDLE: Duration = Duration::from_secs(600);
/// A file changed less than this ago can change again under the same timestamps (FAT keeps them to 2 s).
const SETTLE: Duration = Duration::from_secs(2);

/// The version `stat` names when equal versions prove equal bytes: `None` for a file without all of its stamps, or one
/// changed so recently that its next change may leave them as they are. A file system that keeps no change time (FAT)
/// gives 0, which reads as 1601.
pub(super) fn settled(stat: &FileStat) -> Option<FileVersion> {
    let version = FileVersion::of(stat).filter(|version| same_version(version, version))?;
    let changed = stat.modified?.max(stat.ctime.filter(|ctime| *ctime > SystemTime::UNIX_EPOCH)?);
    let now = SystemTime::UNIX_EPOCH + Duration::from_millis(mixdog_rt::time::now_ms_u64());
    now.duration_since(changed).is_ok_and(|age| age >= SETTLE).then_some(version)
}

/// `line` lines end before byte `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Mark {
    pub line: u64,
    pub at: u64,
}

pub(super) const FILE_START: Mark = Mark { line: 0, at: 0 };

/// The newlines of `bytes`, summed in bytes, which hold 255 of them: a wider sum costs several times as much.
pub(super) fn newlines(bytes: &[u8]) -> u64 {
    bytes.chunks(255).map(|part| u64::from(part.iter().map(|byte| u8::from(*byte == b'\n')).sum::<u8>())).sum()
}

/// The marks of a pass over a file of `size` bytes.
pub(super) struct Marks {
    gap: u64,
    list: Vec<Mark>,
}

impl Marks {
    pub(super) fn new(size: u64, from: Mark) -> Self {
        Self { gap: MARK_GAP.max(size / MAX_MARKS), list: vec![from] }
    }

    pub(super) fn pass(&mut self, line: u64, at: u64) {
        if self.list.last().is_none_or(|last| at >= last.at + self.gap) {
            self.list.push(Mark { line, at });
        }
    }

    /// The marks of `text`, and its lines. Whole stretches are counted between two marks, at a tenth of what a look at
    /// every line costs.
    pub(super) fn of(text: &str) -> (Self, u64) {
        let bytes = text.as_bytes();
        let mut marks = Self::new(bytes.len() as u64, FILE_START);
        let (mut line, mut at) = (0, 0);
        // The first line that starts a gap or more past the last mark begins behind this newline.
        while let Some(rest) = bytes.get(at + marks.gap as usize - 1..)
            && let Some(newline) = rest.iter().position(|byte| *byte == b'\n')
        {
            let next = bytes.len() - rest.len() + newline + 1;
            line += newlines(&bytes[at..next]);
            marks.pass(line, next as u64);
            at = next;
        }
        line += newlines(&bytes[at..]);
        (marks, line + u64::from(!text.is_empty() && !text.ends_with('\n')))
    }

    fn join(&mut self, others: Vec<Mark>) {
        self.list.extend(others);
        self.list.sort_unstable_by_key(|mark| mark.at);
        let gap = self.gap;
        let mut next = 0;
        self.list.retain(|mark| {
            let kept = mark.at >= next;
            if kept {
                next = mark.at + gap;
            }
            kept
        });
    }
}

struct Entry {
    path: String,
    version: FileVersion,
    marks: Vec<Mark>,
    lines: Option<u64>,
    used: tokio::time::Instant,
}

impl Entry {
    fn bytes(&self) -> usize {
        size_of::<Self>() + self.path.len() + self.marks.len() * size_of::<Mark>()
    }
}

/// Least recently used first.
#[derive(Default)]
struct Entries {
    list: Vec<Entry>,
    sweeping: bool,
}

#[derive(Default)]
pub(super) struct LineIndex {
    entries: Arc<Mutex<Entries>>,
}

fn locked(entries: &Mutex<Entries>) -> std::sync::MutexGuard<'_, Entries> {
    entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl LineIndex {
    fn with<R>(&self, path: &str, version: &FileVersion, read: impl FnOnce(&Entry) -> R) -> Option<R> {
        let mut entries = locked(&self.entries);
        let at = entries.list.iter().position(|entry| entry.path == path)?;
        let mut entry = entries.list.remove(at);
        if !same_version(&entry.version, version) {
            return None;
        }
        entry.used = tokio::time::Instant::now();
        let out = read(&entry);
        entries.list.push(entry);
        Some(out)
    }

    /// The lines of the file at `path`, when a read of this version went through all of it.
    pub(super) fn lines(&self, path: &str, version: &FileVersion) -> Option<u64> {
        self.with(path, version, |entry| entry.lines).flatten()
    }

    /// The last known line start at or before line `line` (0-based).
    pub(super) fn before(&self, path: &str, version: &FileVersion, line: u64) -> Option<Mark> {
        self.with(path, version, |entry| entry.marks.iter().rev().find(|mark| mark.line <= line).copied()).flatten()
    }

    /// Keeps what a read of `version` learned. The caller has checked that the file still was that version after the read.
    pub(super) fn note(&self, path: &str, version: FileVersion, marks: Option<Marks>, lines: Option<u64>) {
        let mut entries = locked(&self.entries);
        let (mut known, mut kept) = (None, Vec::new());
        if let Some(at) = entries.list.iter().position(|entry| entry.path == path) {
            let old = entries.list.remove(at);
            if same_version(&old.version, &version) {
                known = old.lines;
                kept = old.marks;
            }
        }
        if let Some(mut marks) = marks {
            marks.join(kept);
            kept = marks.list;
        }
        let entry = Entry { path: path.to_owned(), version, marks: kept, lines: lines.or(known), used: tokio::time::Instant::now() };
        entries.list.push(entry);
        let mut held: usize = entries.list.iter().map(Entry::bytes).sum();
        let mut gone = 0;
        while held > MAX_BYTES {
            held -= entries.list[gone].bytes();
            gone += 1;
        }
        entries.list.drain(..gone);
        self.sweep(&mut entries);
    }

    /// Drops what is not used any more, also when no read comes to look.
    fn sweep(&self, entries: &mut Entries) {
        if entries.sweeping {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        entries.sweeping = true;
        let weak = Arc::downgrade(&self.entries);
        runtime.spawn(async move {
            loop {
                mixdog_rt::time::sleep(IDLE).await;
                let Some(entries) = weak.upgrade() else { return };
                let mut entries = locked(&entries);
                entries.list.retain(|entry| entry.used.elapsed() < IDLE);
                if entries.list.is_empty() {
                    *entries = Entries::default();
                    return;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::fs::EntryKind;

    use super::*;

    fn stat(age: Duration) -> FileStat {
        let changed = SystemTime::now() - age;
        FileStat { kind: EntryKind::File, len: 9, modified: Some(changed), ctime: Some(changed), inode: 1, device: 1, readonly: false }
    }

    fn marks(at: &[u64]) -> Marks {
        Marks { gap: 1, list: at.iter().map(|&at| Mark { line: at, at }).collect() }
    }

    #[test]
    fn the_marks_and_lines_of_a_text_are_those_of_a_pass_over_its_lines() {
        assert_eq!(newlines(&[b'\n'; 1000]), 1000);
        for end in ["", "\n", "tail"] {
            let text: String = (0..20_000).map(|n| format!("{}\n", "x".repeat(n * 7 % 90))).collect::<String>() + &"y".repeat(200_000) + end;
            let (marks, lines) = Marks::of(&text);
            let mut passed = Marks::new(text.len() as u64, FILE_START);
            for (line, (at, _)) in text.match_indices('\n').enumerate() {
                passed.pass(line as u64 + 1, at as u64 + 1);
            }
            assert_eq!((marks.list, lines), (passed.list, text.lines().count() as u64));
        }
        assert_eq!(Marks::of("").1, 0);
    }

    /// Two writes inside the clock's granularity leave the same stamps, so a file just written has no version to keep by.
    #[test]
    fn a_file_changed_just_now_or_without_a_change_time_is_not_settled() {
        assert!(settled(&stat(Duration::from_secs(60))).is_some());
        assert!(settled(&stat(Duration::from_millis(500))).is_none());
        assert!(settled(&FileStat { ctime: None, ..stat(Duration::from_secs(60)) }).is_none());
        let fat = SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs(11_644_473_600)).unwrap();
        assert!(settled(&FileStat { ctime: Some(fat), ..stat(Duration::from_secs(60)) }).is_none(), "a change time of 0");
        // The modification time can be set back; the change time cannot.
        let old = SystemTime::now() - Duration::from_secs(60);
        assert!(settled(&FileStat { modified: Some(old), ..stat(Duration::ZERO) }).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn an_entry_answers_for_its_version_alone_and_ends_unused() {
        let index = LineIndex::default();
        let version = settled(&stat(Duration::from_secs(60))).unwrap();
        index.note("a", version, Some(marks(&[0, 5, 9])), Some(12));
        index.note("a", version, Some(marks(&[0, 7])), None);
        assert_eq!(index.lines("a", &version), Some(12));
        assert_eq!(index.before("a", &version, 8), Some(Mark { line: 7, at: 7 }));
        let changed = FileVersion { ctime_ms: Some(1.0), ..version };
        assert_eq!(index.lines("a", &changed), None);
        assert_eq!(index.lines("a", &version), None, "the entry of a changed file is dropped");

        index.note("b", version, None, Some(1));
        mixdog_rt::time::sleep(IDLE * 2 + Duration::from_secs(1)).await;
        assert!(locked(&index.entries).list.is_empty());
    }

    #[test]
    fn the_entries_stay_within_their_bytes() {
        let index = LineIndex::default();
        let version = settled(&stat(Duration::from_secs(60))).unwrap();
        for file in 0..200 {
            index.note(&file.to_string(), version, Some(marks(&(0..MAX_MARKS).collect::<Vec<_>>())), None);
        }
        assert!(locked(&index.entries).list.iter().map(Entry::bytes).sum::<usize>() <= MAX_BYTES);
        assert!(index.before("199", &version, 3).is_some() && index.before("0", &version, 3).is_none());
    }
}
