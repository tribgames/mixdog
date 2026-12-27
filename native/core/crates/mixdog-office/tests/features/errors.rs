//! What the Office tool says when a call cannot be served: the refusal is one `Error:` text that names what to do instead.

use serde_json::json;

use crate::support::Harness;

fn refused(office: &Harness, args: serde_json::Value) -> String {
    let text = office.text_of(args, false);
    assert!(text.starts_with("Error: "), "expected a refusal, got {text}");
    text
}

#[test]
fn a_session_that_does_not_exist_or_is_closed_is_named() {
    let office = Harness::new();
    assert_eq!(refused(&office, json!({ "action": "snapshot", "session": "office_missing" })), "Error: Unknown or closed Office Use session: office_missing");
    let session = office.call(json!({ "action": "create", "path": "t.csv" }))["session"].as_str().expect("session").to_owned();
    assert_eq!(office.call(json!({ "action": "close", "session": session }))["closed"], true);
    assert_eq!(refused(&office, json!({ "action": "close", "session": session })), format!("Error: Unknown or closed Office Use session: {session}"));
}

#[test]
fn calls_missing_what_they_need_say_what_to_pass() {
    let office = Harness::new();
    assert_eq!(refused(&office, json!({ "action": "create" })), "Error: create requires path or output");
    assert_eq!(
        refused(&office, json!({ "action": "secure", "path": "a.csv", "output": "b.pdf", "security": "encrypt" })),
        "Error: secure supports PDF files only"
    );
    assert_eq!(
        refused(&office, json!({ "action": "attach", "path": "x.csv", "finalize": true })),
        "Error: attach does not support finalize:true; attach first, then use batch with finalize:true when closing the document is intended"
    );
    assert!(
        refused(&office, json!({ "action": "recover" })).starts_with("Error: recover finishes an interrupted Office transaction and needs its transaction id.")
    );
}

#[test]
fn a_document_that_is_not_there_and_an_output_that_is_a_folder_are_named() {
    let office = Harness::new();
    let missing = refused(&office, json!({ "action": "open", "path": "missing.csv" }));
    assert!(missing.starts_with("Error: Office document not found: ") && missing.replace('\\', "/").ends_with("/docs/missing.csv"), "{missing}");
    office.put("report.csv", "a,b\n");
    let folder = office.docs.join("out");
    std::fs::create_dir_all(&folder).expect("folder");
    let text = refused(&office, json!({ "action": "open", "path": "report.csv", "output": folder.display().to_string(), "mode": "portable" }));
    let shown = folder.display().to_string();
    let expected_head = format!("Error: Office output is the file to write, not a folder: {shown} is a directory. Pass a file path such as ");
    assert!(text.starts_with(&expected_head) && text.ends_with("report.mixdog-edit.csv."), "{text}");
}
