//! Who uses a session's command TEMP. A call that runs a command holds it from before the folder is made until the call
//! ends; the sweep that empties it takes entries out only while no call holds it, and a call that starts meanwhile waits
//! for that short step.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use mixdog_protocol::ThreadId;
use tokio::sync::Notify;

use super::jobs::ExecRuntime;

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
    slots: Mutex<HashMap<ThreadId, Slot>>,
    released: Notify,
}

impl TempUses {
    fn slots(&self) -> MutexGuard<'_, HashMap<ThreadId, Slot>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, owner: &ThreadId, change: impl FnOnce(&mut Slot)) {
        let mut slots = self.slots();
        if let Some(slot) = slots.get_mut(owner) {
            change(slot);
            if slot.commands == 0 && !slot.watched {
                slots.remove(owner);
            }
        }
    }

    /// `owner`'s TEMP, held by a command from here until the answer is dropped.
    pub(in crate::exec) async fn enter(self: &Arc<Self>, owner: &ThreadId) -> TempUse {
        loop {
            let mut released = std::pin::pin!(self.released.notified());
            released.as_mut().enable();
            {
                let mut slots = self.slots();
                let slot = slots.entry(owner.clone()).or_default();
                if !slot.claimed {
                    slot.commands += 1;
                    slot.entered = true;
                    return TempUse { uses: self.clone(), owner: owner.clone() };
                }
            }
            released.await;
        }
    }
}

pub(in crate::exec) struct TempUse {
    uses: Arc<TempUses>,
    owner: ThreadId,
}

impl Drop for TempUse {
    fn drop(&mut self) {
        self.uses.change(&self.owner, |slot| slot.commands -= 1);
    }
}

/// One session's TEMP as a sweep looks at it, from before it reads what lies there. One sweep looks at a session at a time.
pub struct TempWatch {
    runtime: Arc<ExecRuntime>,
    owner: ThreadId,
}

struct Claim<'a>(&'a TempWatch);

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let uses = &self.0.runtime.temp_uses;
        uses.change(&self.0.owner, |slot| slot.claimed = false);
        uses.released.notify_waiters();
    }
}

impl ExecRuntime {
    pub fn watch_temp(self: &Arc<Self>, owner: &ThreadId) -> TempWatch {
        let mut slots = self.temp_uses.slots();
        let slot = slots.entry(owner.clone()).or_default();
        (slot.watched, slot.entered) = (true, slot.commands > 0);
        drop(slots);
        TempWatch { runtime: self.clone(), owner: owner.clone() }
    }
}

impl TempWatch {
    /// Runs `work` while no command of the session runs or begins; `None`, without running it, when one runs, may have left
    /// a process, or ran since the watch began.
    pub fn while_unused<R>(&self, work: impl FnOnce() -> R) -> Option<R> {
        {
            let mut slots = self.runtime.temp_uses.slots();
            let slot = slots.get_mut(&self.owner)?;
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
        self.runtime.temp_uses.change(&self.owner, |slot| slot.watched = false);
    }
}
