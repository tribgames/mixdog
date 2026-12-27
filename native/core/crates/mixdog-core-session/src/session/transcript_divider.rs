//! The compaction divider row of the display history: the constant label Node shows
//! (`COMPACTION_DIVIDER_LABEL`) with the compaction's own time and no stats.

use mixdog_protocol::ThreadItem;
use mixdog_store::schema::record::ModelSwitchEntry;
use serde_json::Value;
use serde_json::json;

use super::transcript_convert::Ctx;
use super::transcript_convert::item_of;
use super::transcript_rows::Row;

/// The one label every compaction boundary row carries (`compaction-archive.mjs`).
pub const DIVIDER_LABEL: &str = "Conversation compacted";

/// The divider of compaction `cid`. `at` is the `compacted` record's `at`: a record written
/// before it existed has none, and its row then has no `at` either (Node sets `at` only
/// when the time is finite).
pub fn divider_item(cid: &str, at: Option<i64>) -> ThreadItem {
    let mut row = Row::new();
    row.insert("id".into(), json!(format!("{DIVIDER_ID}{cid}")));
    row.insert("kind".into(), json!("statusdone"));
    row.insert("label".into(), json!(DIVIDER_LABEL));
    row.insert("status".into(), json!("compacted"));
    if let Some(at) = at {
        row.insert("at".into(), Value::from(at));
    }
    item_of(row, &Ctx { turn: None, message: None, counts_prompt: false, source: None })
}

/// What begins the id of a divider's item, before its compaction's `cid`.
const DIVIDER_ID: &str = "divider:";

/// The compaction a divider's item id names.
pub fn divider_cid(id: &str) -> Option<&str> {
    id.strip_prefix(DIVIDER_ID).filter(|cid| !cid.is_empty())
}

/// The items of one compaction boundary, in order: its divider, then the model switches anchored on its replacement.
/// They are one occurrence of the transcript, at the compaction's own record.
pub fn boundary_items(cid: &str, at: Option<i64>, switches: &[ModelSwitchEntry]) -> Vec<ThreadItem> {
    std::iter::once(divider_item(cid, at)).chain(super::transcript_boundary::divider_model_switches(cid, switches)).collect()
}
