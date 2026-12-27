//! What a connector's tool result becomes for the model: embedded files, the success flag, normalization of content parts, the
//! output cap, and which calls count as outbound.

use base64::Engine;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_mcp::result::OutputPolicy;
use mixdog_mcp::result::Part;
use mixdog_mcp::result::Spiller;
use mixdog_mcp::result::map_call_result;
use serde_json::Value;
use serde_json::json;

fn spiller() -> (tempfile::TempDir, Spiller) {
    let dir = tempfile::tempdir().unwrap();
    let spiller = Spiller::new(dir.path().to_path_buf(), mixdog_rt::testing::tokens().durability_io);
    (dir, spiller)
}

fn text_of(result: Value) -> Vec<Part> {
    vec![Part::Text(result.as_str().unwrap().to_owned())]
}

async fn mapped(result: Value) -> Vec<ToolPart> {
    let (_dir, spiller) = spiller();
    map_call_result(&result, OutputPolicy::default(), &spiller).await.unwrap().parts
}

fn texts(blocks: &[&str]) -> Value {
    blocks.iter().map(|text| json!({ "type": "text", "text": text })).collect()
}

#[tokio::test]
async fn structured_data_without_content_reaches_the_model_as_compact_json() {
    let data = json!({ "b": [1, 2], "a": "x y" });
    for content in [json!([]), texts(&[""]), texts(&[" \n"])] {
        let parts = mapped(json!({ "content": content, "structuredContent": data })).await;
        assert_eq!(parts, vec![ToolPart::Text(r#"{"b":[1,2],"a":"x y"}"#.into())], "{content}");
    }
    assert_eq!(mapped(json!({ "structuredContent": data })).await, vec![ToolPart::Text(data.to_string())]);
}

/// The most characters a result keeps inline before the agent replaces it by a short preview.
const INLINE_MAX: usize = mixdog_tools::fs::RESULT_INLINE_MAX;

#[tokio::test]
async fn a_long_text_without_lines_to_leave_out_keeps_its_head_and_tail_and_the_whole_in_the_file() {
    let (_dir, spiller) = spiller();
    for text in ["0123456789".repeat(20_000), format!("a{}", "한😀".repeat(20_000)), rows_of(1000, 99)] {
        let output = map_call_result(&json!({ "content": text }), OutputPolicy::default(), &spiller).await.unwrap();
        let [ToolPart::Text(shown)] = &output.parts[..] else { panic!("{:?}", output.parts) };
        assert!(shown.encode_utf16().count() <= INLINE_MAX);
        let (head, rest) = shown.split_once("\n[output capped at 48.8 KB; bytes ").expect("a marker");
        let (marker, rest) = rest.split_once("]\n").unwrap();
        let (tail, _) = rest.split_once("\n\n... [full output spilled to ").expect("the file is named");
        assert!(head.len() > 29_990 && text.starts_with(head));
        assert!(tail.len() > 9_990 && text.ends_with(tail));
        let omitted = format!("{}-{} of {} omitted (", head.len() + 1, text.len() - tail.len(), text.len());
        assert!(marker.starts_with(&omitted), "{marker}");
        let note = output.truncation.expect("a cut says so");
        assert_eq!((note.shown, note.total, note.next_offset), ((head.len() + tail.len()) as u64, text.len() as u64, None));
        assert_eq!(std::fs::read_to_string(note.full_path.unwrap().as_path()).unwrap(), text);
    }
}

fn rows_of(count: usize, width: usize) -> String {
    vec!["x".repeat(width); count].join("\n")
}
