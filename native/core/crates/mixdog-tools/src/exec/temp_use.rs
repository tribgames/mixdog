//! Who uses a session's scratch folder, its command TEMP among it. A call that runs a command holds its own session's, and any
//! other its working folder lies in, from before the folder is made until the call ends; the sweep that empties it takes
//! entries out only while no call holds it, and a call that starts meanwhile waits for that short step.

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use mixdog_protocol::ThreadId;
use tokio::sync::Notify;

use super::env::session_scratch_dir;
use super::jobs::ExecRuntime;

/// The name of `owner`'s scratch folder.
fn folder_of(owner: &ThreadId) -> String {
    let folder = session_scratch_dir(Path::new(""), owner.as_str());
    folder.and_then(|folder| Some(folder.file_name()?.to_string_lossy().into_owned())).unwrap_or_else(|| owner.as_str().to_owned())
}

/// The names in `cwd`, a path in any spelling, that may be scratch folders': no two sessions' are the same.
fn folders_in(cwd: &str) -> impl Iterator<Item = String> + '_ {
    cwd.split(['/', '\\']).map(str::to_lowercase).filter(|name| name.starts_with("s."))
}

/// Whether the working folder `cwd` lies in the scratch folder of `owner`.
pub fn lies_in_scratch(cwd: &str, owner: &ThreadId) -> bool {
    let folder = folder_of(owner);
    folders_in(cwd).any(|name| name == folder)
}

#[derive(Default)]
struct Slot {
    commands: usize,
    watched: bool,
    /// A command ran at some moment since the watch began.
    entered: bool,
    /// Entries are being taken out: no command begins.
    claimed: bool,
}

#[derive(Default)]
pub(in crate::exec) struct TempUses {
    /// By the name of the scratch folder.
    slots: Mutex<HashMap<String, Slot>>,
    released: Notify,
}

impl TempUses {
    fn slots(&self) -> MutexGuard<'_, HashMap<String, Slot>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, folder: &str, change: impl FnOnce(&mut Slot)) {
        let mut slots = self.slots();
        if let Some(slot) = slots.get_mut(folder) {
            change(slot);
            if slot.commands == 0 && !slot.watched {
                slots.remove(folder);
            }
        }
    }

    /// The scratch folder of `owner`, and any `cwd` lies in, held by a command from here until the answer is dropped.
    pub(in crate::exec) async fn enter(self: &Arc<Self>, owner: &ThreadId, cwd: &str) -> TempUse {
        let folders: BTreeSet<String> = folders_in(cwd).chain([folder_of(owner)]).collect();
        loop {
            let mut released = std::pin::pin!(self.released.notified());
            released.as_mut().enable();
            {
                let mut slots = self.slots();
                if !folders.iter().any(|folder| slots.get(folder).is_some_and(|slot| slot.claimed)) {
                    for folder in &folders {
                        let slot = slots.entry(folder.clone()).or_default();
                        slot.commands += 1;
                        slot.entered = true;
                    }
                    return TempUse { uses: self.clone(), folders };
                }
            }
            released.await;
        }
    }
}

pub(in crate::exec) struct TempUse {
    uses: Arc<TempUses>,
    folders: BTreeSet<String>,
}

impl Drop for TempUse {
    fn drop(&mut self) {
        for folder in &self.folders {
            self.uses.change(folder, |slot| slot.commands -= 1);
        }
    }
}

/// One session's TEMP as a sweep looks at it, from before it reads what lies there. One sweep looks at a session at a time.
pub struct TempWatch {
    runtime: Arc<ExecRuntime>,
    owner: ThreadId,
    folder: String,
}

struct Claim<'a>(&'a TempWatch);

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let uses = &self.0.runtime.temp_uses;
        uses.change(&self.0.folder, |slot| slot.claimed = false);
        uses.released.notify_waiters();
    }
}

impl ExecRuntime {
    pub fn watch_temp(self: &Arc<Self>, owner: &ThreadId) -> TempWatch {
        let folder = folder_of(owner);
        let mut slots = self.temp_uses.slots();
        let slot = slots.entry(folder.clone()).or_default();
        (slot.watched, slot.entered) = (true, slot.commands > 0);
        drop(slots);
        TempWatch { runtime: self.clone(), owner: owner.clone(), folder }
    }
}

impl TempWatch {
    /// Runs `work` while no command of the session, or whose working folder lies in its scratch folder, runs or begins; `None`,
    /// without running it, when one runs, may have left a process, or ran since the watch began.
    pub fn while_unused<R>(&self, work: impl FnOnce() -> R) -> Option<R> {
        {
            let mut slots = self.runtime.temp_uses.slots();
            let slot = slots.get_mut(&self.folder)?;
            if slot.commands > 0 || slot.entered {
                return None;
            }
            slot.claimed = true;
        }
        let _claim = Claim(self);
        (!self.runtime.may_use_temp(&self.owner)).then(work)
    }
}

impl Drop for TempWatch {
    fn drop(&mut self) {
        self.runtime.temp_uses.change(&self.folder, |slot| slot.watched = false);
    }
}
