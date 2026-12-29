//! The folder that is TEMP of a session's commands, below the session's scratch folder. All it holds is disposable; what lies
//! beside it (downloads, captures, produced files, and everything of a session from before the two were told apart) is kept for
//! as long as the session's record is; of a finished sub-agent's that rested for a day only documents, and what its answers or
//! those of a conversation above it name.
//!
//! Only a folder this app made is ever emptied: both folders are created under a name nothing had, and the record beside
//! them says which they are. The name is short, as what builds in TEMP is near Windows' path limit.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;
use std::time::SystemTime;

use mixdog_fsio::ReadProof;
use mixdog_fsio::WriteProof;

/// The name, and the start of the staged copy's, of the record in a scratch folder that says which folders are its TEMP.
pub const TEMP_RECORD: &str = ".mixdog-temp.json";
const VERSION: u32 = 1;
/// Held while a record is read to be written.
static RECORDS: Mutex<()> = Mutex::new(());

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Record {
    v: u32,
    temp: String,
    /// When a sweep first saw each entry (epoch ms): a file system that tells no change time shows a file moved in as old as it was.
    #[serde(default)]
    seen: BTreeMap<String, u64>,
}

pub struct CommandTemp {
    /// The session's scratch folder.
    folder: PathBuf,
    record: Record,
}

fn is_name(name: &str) -> bool {
    name.strip_prefix('t').is_some_and(|hex| hex.len() == 4 && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

fn millis(at: SystemTime) -> u64 {
    at.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

impl CommandTemp {
    /// The TEMP this app made in the scratch folder `folder`; `None` when none is on record.
    pub fn of<P: ReadProof>(lane: &P, folder: &Path) -> Option<Self> {
        let record: Record = serde_json::from_str(&mixdog_fsio::read_to_string(lane, folder.join(TEMP_RECORD)).ok()?).ok()?;
        (record.v == VERSION && is_name(&record.temp)).then(|| Self { folder: folder.to_path_buf(), record })
    }

    /// The TEMP of the scratch folder `folder`, made when there is none; `None` when it cannot be made.
    pub fn ensure<P: WriteProof>(lane: &P, folder: &Path) -> Option<Self> {
        Self::ensure_named(lane, folder, || format!("t{}", &super::spill::fresh_token()[..4]))
    }

    pub(in crate::exec) fn ensure_named<P: WriteProof>(lane: &P, folder: &Path, mut name: impl FnMut() -> String) -> Option<Self> {
        let _one = RECORDS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(made) = Self::of(lane, folder) {
            return mixdog_fsio::create_dir_all(lane, made.dir()).is_ok().then_some(made);
        }
        mixdog_fsio::create_dir_all(lane, folder).ok()?;
        loop {
            let made = Self { folder: folder.to_path_buf(), record: Record { v: VERSION, temp: name(), seen: BTreeMap::new() } };
            let created = mixdog_fsio::create_dir(lane, made.dir()).and_then(|()| {
                mixdog_fsio::create_dir(lane, made.taken_out()).inspect_err(|_| {
                    let _ = mixdog_fsio::remove_dir(lane, made.dir());
                })
            });
            match created {
                Ok(()) => {
                    // Without its record the folder still serves this command, and nothing sweeps it.
                    let _ = made.write(lane);
                    return Some(made);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => return None,
            }
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.folder.join(&self.record.temp)
    }

    /// Where the entries a sweep takes out of TEMP lie until they are deleted.
    pub fn taken_out(&self) -> PathBuf {
        self.folder.join(format!("{}x", self.record.temp))
    }

    /// Since when each of `names`, the entries of TEMP now, was seen there; one not seen before is, at `now`.
    pub fn seen<P: WriteProof>(&mut self, lane: &P, names: &[String], now: SystemTime) -> BTreeMap<String, SystemTime> {
        let at = |name: &String| self.record.seen.get(name).copied().unwrap_or_else(|| millis(now));
        let seen: BTreeMap<String, u64> = names.iter().map(|name| (name.clone(), at(name))).collect();
        if seen != self.record.seen {
            let _one = RECORDS.lock().unwrap_or_else(PoisonError::into_inner);
            self.record.seen.clone_from(&seen);
            if Self::of(lane, &self.folder).is_some_and(|stored| stored.record.temp == self.record.temp) {
                let _ = self.write(lane);
            }
        }
        seen.into_iter().map(|(name, at)| (name, SystemTime::UNIX_EPOCH + Duration::from_millis(at))).collect()
    }

    fn write<P: WriteProof>(&self, lane: &P) -> io::Result<()> {
        let staged = self.folder.join(format!("{TEMP_RECORD}.new"));
        mixdog_fsio::write(lane, &staged, serde_json::to_vec(&self.record)?)?;
        mixdog_fsio::rename(lane, &staged, self.folder.join(TEMP_RECORD))
    }
}
