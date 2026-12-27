//! The polish plan and the submission gate built from the issues of a review.

use mixdog_office_quality::pipeline::evaluate_office_submission_gate;
use serde_json::{Value, json};

fn issue(code: &str, severity: &str, path: &str) -> Value {
    json!({ "code": code, "severity": severity, "path": path, "message": format!("{code} at {path}") })
}

#[test]
fn an_error_blocks_the_submission_and_a_warning_does_not() {
    let warnings = evaluate_office_submission_gate(&[issue("a_kind", "warning", "/p")], &json!(true), &json!({ "complete": true }));
    assert_eq!(warnings["ok"], true);
    assert_eq!(warnings["criticalCount"], 0);
    let errors = evaluate_office_submission_gate(&[issue("custom_fault", "error", "/p")], &json!(true), &json!({ "complete": true }));
    assert_eq!(errors["ok"], false);
    assert_eq!(errors["criticalCount"], 1);
    assert_eq!(errors["blocking"][0]["code"], "custom_fault");
}

#[test]
fn a_saved_document_that_was_not_reopened_or_a_render_that_missed_pages_blocks_the_submission() {
    let gate = evaluate_office_submission_gate(&[], &json!(false), &json!({ "complete": false }));
    assert_eq!(gate["ok"], false);
    assert_eq!(gate["persisted"], false);
    assert_eq!(gate["criticalCount"], 2);
    let blocking = gate["blocking"].as_array().expect("blocking");
    assert_eq!(blocking[0]["code"], "post_save_reopen_missing");
    assert_eq!(blocking[0]["message"], "The saved Office document was not reopened, so persistence is unproven.");
    assert_eq!(blocking[1]["code"], "visual_coverage_incomplete");
    assert_eq!(blocking[1]["message"], "Not every rendered page or slide was reviewed.");
    // No coverage record at all is not a coverage failure.
    assert_eq!(evaluate_office_submission_gate(&[], &json!(true), &Value::Null)["ok"], true);
}
