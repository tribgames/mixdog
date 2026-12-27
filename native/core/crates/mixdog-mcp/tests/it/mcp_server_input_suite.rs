//! What an MCP server editor's input becomes in the stored config: the name slug, the transport a URL or a command makes, the
//! per-server timeouts, and how a partial edit merges over the stored entry.

use mixdog_mcp::mcp_server_input::merged_server_input;
use serde_json::json;

#[test]
fn a_partial_edit_keeps_the_stored_credentials_until_the_transport_itself_changes() {
    let existing = json!({"type": "http", "url": "https://x.example/", "headers": {"Authorization": "t"}, "note": "keep"});
    let patched = merged_server_input(&json!({"headers": {"X": "1"}}), &existing, "srv");
    assert_eq!(patched["headers"], json!({"Authorization": "t", "X": "1"}));
    assert_eq!((patched["url"].as_str(), patched["note"].as_str(), patched["name"].as_str()), (Some("https://x.example/"), Some("keep"), Some("srv")));
    let renamed = merged_server_input(&json!({"name": " New "}), &existing, "srv");
    assert_eq!(renamed["name"], "New");
    // A command on a server that was a URL one is a new transport: nothing of the old one is carried over.
    let switched = merged_server_input(&json!({"command": "run"}), &existing, "srv");
    assert_eq!(switched, json!({"command": "run", "name": "srv"}));
}
