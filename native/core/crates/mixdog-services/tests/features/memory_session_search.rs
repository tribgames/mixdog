//! Which transcript messages become searchable rows, with which position, time and text.

use mixdog_services::memory::session_search::db::{HistoryMessage, search_rows};
use serde_json::json;

#[test]
fn every_conversation_message_is_a_row_at_its_position_in_the_transcript() {
    let messages = [
        json!({"role": "user", "content": "first question", "ts": 1_700_000_000_123_i64}),
        json!({"role": "tool", "content": "trace"}),
        json!({"role": "assistant", "content": "an answer"}),
    ];
    let held: Vec<HistoryMessage> =
        messages.into_iter().enumerate().map(|(at, message)| HistoryMessage { iid: format!("m{at}"), ordinal: at as u64, message }).collect();
    let rows = search_rows("s1", &held);
    assert_eq!(
        rows.iter().map(|r| (r.ordinal, r.role, r.content.as_str(), r.ts)).collect::<Vec<_>>(),
        [(0, "user", "first question", Some(1_700_000_000_123)), (2, "assistant", "an answer", None)]
    );
    assert!(rows.iter().all(|r| r.session_id == "s1" && r.source_ref.starts_with("item:s1:m")));
}
