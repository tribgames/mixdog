//! The operation contracts the batch applies before anything is written (`contracts/`), and the shape the digest gives every
//! answer (`digest/`), observed through `Engine::execute`.

use serde_json::{Value, json};

use crate::support::Harness;

const SET_CELL_HINT: &str = r#"Call office with {"action":"describe","format":"xlsx","backend":"mixdog-ooxml","operation":"set_cell"}."#;

fn created(office: &Harness, path: &str, operations: Value) -> String {
    let answer = office.call(json!({ "action": "create", "path": path, "mode": "portable", "operations": operations }));
    answer["session"].as_str().expect("session").to_owned()
}

/// The references of the cells the first sheet holds, from the snapshot (an unwritten cell is not in it).
fn written_refs(office: &Harness, session: &str) -> Vec<String> {
    let snapshot = office.call(json!({ "action": "snapshot", "session": session }));
    snapshot["document"]["sheets"][0]["cells"].as_array().expect("cells").iter().map(|cell| cell["ref"].as_str().expect("ref").to_owned()).collect()
}

fn batch_text(office: &Harness, session: &str, operations: Value) -> String {
    office.text_of(json!({ "action": "batch", "session": session, "operations": operations }), false)
}

#[test]
fn a_single_cell_written_as_a_range_is_taken_as_the_cell_and_a_wide_range_is_refused_with_what_to_use() {
    let office = Harness::new();
    let session = created(&office, "contract.xlsx", json!([{ "op": "set_cell", "cell": "A1", "value": "keep" }]));
    let accepted = office.call(json!({ "action": "batch", "session": session, "operations": [{ "op": "set_cell", "range": "D5", "value": 620 }] }));
    assert_eq!(accepted["ok"], true, "{accepted}");
    let leaf = office.call(json!({ "action": "get", "session": session, "target": "/sheet[Sheet1]/cell[D5]" }));
    assert_eq!(leaf["element"]["value"], 620);
    assert_eq!(
        batch_text(&office, &session, json!([{ "op": "set_cell", "range": "B2:E2", "value": 4 }])),
        format!(
            "Error: XLSX operation \"set_cell\" at operation 1 writes one cell: pass cell instead of range. For B2:E2 use set_range (values) or set_style (formatting). {SET_CELL_HINT}"
        )
    );
    assert!(!written_refs(&office, &session).contains(&"B2".to_owned()), "a refused batch wrote nothing");
}

#[test]
fn a_field_the_operation_does_not_take_is_named_and_the_fault_says_which_operation_of_the_batch_it_is() {
    let office = Harness::new();
    let session = created(&office, "fields.xlsx", json!([{ "op": "set_cell", "cell": "A1", "value": 1 }]));
    let text =
        batch_text(&office, &session, json!([{ "op": "set_cell", "cell": "A2", "value": 2 }, { "op": "set_cell", "cell": "A3", "value": 3, "frob": true }]));
    assert!(text.starts_with("Error: XLSX operation \"set_cell\" at operation 2 has unknown field(s): frob."), "{text}");
    assert!(text.ends_with(SET_CELL_HINT), "{text}");
    assert_eq!(written_refs(&office, &session), ["A1"], "the valid first operation was not applied either");
}

fn deck(office: &Harness) -> String {
    created(
        office,
        "contract.pptx",
        json!([{ "op": "add_slide" }, { "op": "add_textbox", "slide": 1, "text": "Hello deck", "left": 60, "top": 60, "width": 400, "height": 60, "fontSize": 24 }]),
    )
}

fn describe_call(format: &str, operation: Option<&str>) -> String {
    let mut call = json!({ "action": "describe", "format": format, "backend": "mixdog-ooxml" });
    if let Some(operation) = operation {
        call["operation"] = json!(operation);
    }
    call.to_string()
}

#[test]
fn an_unknown_operation_is_refused_by_its_place_in_a_deck_and_in_a_document_alike() {
    let office = Harness::new();
    let slides = deck(&office);
    let words = created(&office, "contract.docx", json!([{ "op": "append_text", "text": "first" }]));
    for (session, format) in [(&slides, "pptx"), (&words, "docx")] {
        let text = batch_text(&office, session, json!([{ "op": "zzzzzz" }]));
        assert_eq!(
            text,
            format!(
                "Error: Unknown {} operation \"zzzzzz\" at operation 1. Call office with {} to list operations.",
                format.to_uppercase(),
                describe_call(format, None)
            )
        );
    }
}

#[test]
fn a_deck_operation_with_a_field_it_does_not_take_or_without_what_it_needs_is_refused_before_anything_is_written() {
    let office = Harness::new();
    let session = deck(&office);
    let hint = describe_call("pptx", Some("add_textbox"));
    let extra = batch_text(&office, &session, json!([{ "op": "add_textbox", "slide": 1, "text": "x", "frob": true }]));
    assert!(extra.starts_with("Error: PPTX operation \"add_textbox\" at operation 1 has unknown field(s): frob."), "{extra}");
    assert!(extra.ends_with(&format!("Call office with {hint}.")), "{extra}");
    let bare = batch_text(&office, &session, json!([{ "op": "add_textbox", "text": "no slide" }]));
    assert!(bare.starts_with("Error: PPTX operation \"add_textbox\" at operation 1 has invalid input ("), "{bare}");
    assert!(bare.contains("missing: slide"), "{bare}");
    let snapshot = office.call(json!({ "action": "snapshot", "session": session }));
    assert!(!snapshot.to_string().contains("no slide"), "a refused batch wrote nothing");
}
