//! What the room supervisor reads each step: the window of rows (the user's latest message, at most six messages before it, the
//! newest thirty after it), the fields and bounds the rows keep, and the prompt's framing of that window.

use serde_json::json;

use super::supervisor::supervisor_rows;

#[test]
fn a_row_keeps_only_who_said_what_each_value_bounded() {
    let long_text = "a".repeat(700);
    let long_id = "i".repeat(100);
    let row = json!({ "id": long_id, "kind": "speech", "speaker": "bench", "text": long_text, "files": ["a.txt"], "toolResult": "big" });
    let kept = supervisor_rows(&[row]);
    assert_eq!(kept.len(), 1);
    let kept = kept[0].as_object().unwrap();
    assert_eq!(kept.keys().map(String::as_str).collect::<Vec<_>>(), ["id", "kind", "speaker", "text"]);
    assert_eq!(kept["id"], json!(format!("{}…", "i".repeat(79))));
    assert_eq!(kept["text"], json!(format!("{}…", "a".repeat(599))));
}
