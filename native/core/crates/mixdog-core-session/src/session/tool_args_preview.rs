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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_preview_is_told_once_kept_while_shown_and_dropped_after() {
        let mut previews = ToolArgsPreviews::default();
        let (a, b) = (ItemId::from("call:a"), ItemId::from("call:b"));
        previews.set(a.clone(), json!({ "path": "x" }));
        previews.set(b.clone(), json!({ "command": "ls" }));
        let mut taken = previews.take_changed(|_| true, |_| true);
        taken.sort_by(|l, r| l.0.cmp(&r.0));
        assert_eq!(taken, vec![(a.clone(), json!({ "path": "x" })), (b.clone(), json!({ "command": "ls" }))]);
        assert!(previews.take_changed(|_| true, |_| true).is_empty(), "nothing changed since");
        assert_eq!(previews.current(&a), Some(&json!({ "path": "x" })), "a told preview stays current");
        previews.set(b.clone(), json!({ "command": "ls -l" }));
        assert!(previews.take_changed(|_| true, |item| item != &b).is_empty(), "a call not told yet waits");
        assert_eq!(previews.take_changed(|_| true, |_| true), vec![(b.clone(), json!({ "command": "ls -l" }))], "and is told once it is");
        previews.set(a.clone(), json!({ "path": "xy" }));
        assert!(previews.take_changed(|item| item != &a, |_| true).is_empty(), "a withdrawn call's preview is dropped");
        assert_eq!(previews.current(&a), None);
        previews.forget(&b);
        assert!(previews.is_empty(), "a completed call's preview is not kept");
    }
}
