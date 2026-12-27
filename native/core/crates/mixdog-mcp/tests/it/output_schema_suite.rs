//! A tool's `outputSchema` is enforced on its results: a result must carry structured content that fits the schema, an error result
//! is let through, a tool with no schema is never checked, and a listing whose schema is not an object schema is refused.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mixdog_mcp::output_schema::OutputValidators;
use mixdog_mcp::rpc::RpcError;
use serde_json::Value;
use serde_json::json;

fn validators() -> OutputValidators {
    let schema = json!({"type": "object", "properties": {"n": {"type": "integer"}, "tag": {"type": "string"}}, "required": ["n"]});
    OutputValidators::of(&[
        json!({"name": "counted", "inputSchema": {"type": "object"}, "outputSchema": schema}),
        json!({"name": "free", "inputSchema": {"type": "object"}}),
    ])
    .expect("the listing is valid")
}

fn check(tool: &str, result: Value) -> Result<(), RpcError> {
    validators().check(tool, &result, &Arc::new(AtomicBool::new(false)))
}

fn refusal(outcome: Result<(), RpcError>) -> (i64, String) {
    match outcome {
        Err(RpcError::Server { code, message, .. }) => (code, message),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn structured_content_that_does_not_fit_is_refused_with_where_it_failed() {
    let prefix = "Structured content does not match the tool's output schema: ";
    let (code, message) = refusal(check("counted", json!({"structuredContent": {"n": "three"}})));
    assert_eq!(code, -32602);
    assert!(message.starts_with(prefix) && message.contains("/n") && message.contains("integer"), "{message}");
    let (code, message) = refusal(check("counted", json!({"structuredContent": {"tag": "x"}})));
    assert_eq!(code, -32602);
    assert!(message.starts_with(prefix) && message.contains("required") && message.contains("n"), "{message}");
    let (_, message) = refusal(check("counted", json!({"structuredContent": "not an object"})));
    assert!(message.starts_with(prefix), "{message}");
}
