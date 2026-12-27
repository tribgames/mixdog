//! Which transcript messages are conversation, what text they contribute, and the stable identity of each.

use mixdog_services::memory::ingest_shape::stable_session_source_ref;
use serde_json::{Value, json};

fn reference(message: &Value, ordinal: usize) -> String {
    stable_session_source_ref("s1", message, "user", "hello", ordinal)
}

#[test]
fn a_message_keeps_its_source_reference_when_the_transcript_is_reindexed() {
    let stamped = json!({"ts": 1_700_000_000_000_i64});
    let r = reference(&stamped, 1);
    assert!(r.starts_with("session:s1:") && r.len() == "session:s1:".len() + 24, "{r}");
    assert_eq!(reference(&stamped, 99), r, "a timestamped message ignores its position");
    assert_eq!(reference(&json!({"timestamp": 1_700_000_000_000_i64}), 3), r, "`timestamp` is the same stamp as `ts`");
    assert_ne!(reference(&json!({"ts": 1_700_000_000_001_i64}), 1), r);
}

#[test]
fn untimestamped_repeats_stay_distinct_rows_by_their_position() {
    let bare = json!({});
    assert_ne!(reference(&bare, 1), reference(&bare, 2));
    assert_eq!(reference(&bare, 2), reference(&bare, 2));
    // The tool a message called is part of what it is.
    assert_ne!(reference(&json!({"toolCallId": "t1"}), 1), reference(&bare, 1));
    assert_ne!(stable_session_source_ref("s1", &bare, "assistant", "hello", 1), reference(&bare, 1));
    assert_ne!(stable_session_source_ref("s1", &bare, "user", "other", 1), reference(&bare, 1));
}
