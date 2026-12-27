//! What the provisional cards of calls still streaming show of their arguments: the preview the run raised last for each
//! (its subject fields, bounded and redacted by mixdog-agent `tool_args_preview.rs`). Display only: never stored, never
//! replayed as a committed card, never a call's arguments.

use std::collections::HashMap;

use mixdog_protocol::ItemId;
use serde_json::Value;

/// The previews of the calls the model is streaming, by their live item, and whether each changed since it was last told.
#[derive(Default)]
pub(crate) struct ToolArgsPreviews(HashMap<ItemId, (Value, bool)>);

impl ToolArgsPreviews {
    pub(crate) fn set(&mut self, item: ItemId, preview: Value) {
        self.0.insert(item, (preview, true));
    }

    /// The call's completed arguments arrived: its preview has nothing left to show.
    pub(crate) fn forget(&mut self, item: &ItemId) {
        self.0.remove(item);
    }

    pub(crate) fn current(&self, item: &ItemId) -> Option<&Value> {
        self.0.get(item).map(|(preview, _)| preview)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Each preview changed since the last take whose call `told` says clients were shown, with its item; one waiting for its
    /// call to be told stays changed for a later take, and a preview whose call `shown` no longer shows is dropped.
    pub(crate) fn take_changed(&mut self, mut shown: impl FnMut(&ItemId) -> bool, mut told: impl FnMut(&ItemId) -> bool) -> Vec<(ItemId, Value)> {
        if self.0.is_empty() {
            return Vec::new();
        }
        self.0.retain(|item, _| shown(item));
        self.0
            .iter_mut()
            .filter(|(item, (_, changed))| *changed && told(item))
            .map(|(item, (preview, changed))| {
                *changed = false;
                (item.clone(), preview.clone())
            })
            .collect()
    }
}
