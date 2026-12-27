//! The catalog row the store builds from a session header ([`catalog_row`], the one builder of the live upsert and of
//! `project_index`): the workspace record it carries and the visibility it gives an agent-owned session.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::summary::CatalogHead;
use crate::summary::MessageStats;
use crate::summary::catalog_row;
use crate::summary::session_visibility;

fn header(value: Value) -> Map<String, Value> {
    value.as_object().expect("a header object").clone()
}

fn row(header: Map<String, Value>) -> (crate::sqlite::CatalogRow, Value) {
    let id = header.get("id").and_then(Value::as_str).expect("an id").to_owned();
    let head = CatalogHead { session: id, log_id: String::new(), base_session: None, header: header.into() };
    let row = catalog_row(&head, &MessageStats::default(), 0.0);
    let summary = serde_json::from_str(&row.summary).expect("the summary is JSON");
    (row, summary)
}

#[test]
fn a_session_an_agent_owns_under_another_session_is_agent_only() {
    for h in [
        json!({"id": "c", "owner": "agent", "parentSessionId": "p"}),
        json!({"id": "c", "owner": "Agent", "ownerSessionId": "p"}),
        json!({"id": "c", "visibility": "agent-only"}),
        json!({"id": "c", "sessionVisibility": " Agent-Only "}),
        json!({"id": "c", "agent": "lead", "owner": "agent", "parentSessionId": "p"}),
    ] {
        assert_eq!(session_visibility(&header(h.clone())), "agent-only", "{h}");
    }
    // A parent link that is not a stored session id is no parent.
    assert_eq!(session_visibility(&header(json!({"id": "c", "owner": "agent", "parentSessionId": "not an id"}))), "ordinary");
}

#[test]
fn the_row_keeps_the_visibility_and_the_owner_link_of_a_legacy_agent_child() {
    let (row, summary) = row(header(json!({"id": "c", "owner": "agent", "parentSessionId": "p", "agent": "worker"})));
    assert_eq!(summary["visibility"], "agent-only");
    assert_eq!(row.visibility.as_deref(), Some("agent-only"));
    assert_eq!(summary["parentSessionId"], "p");
    assert_eq!(summary["ownerSessionId"], "p", "the parent stands in when no owner is recorded");
    assert_eq!(row.owner_session_id.as_deref(), Some("p"));

    let (_, root) = row_of(json!({"id": "r", "agent": "lead"}));
    assert_eq!(root["visibility"], "ordinary");
    assert_eq!(root["owner"], "user", "an unowned session is the user's");
}

fn row_of(h: Value) -> (crate::sqlite::CatalogRow, Value) {
    row(header(h))
}

#[test]
fn a_catalog_cursor_names_the_activity_and_id_of_a_row_and_refuses_anything_else() {
    use crate::sqlite::lead::decode_catalog_cursor;
    use crate::sqlite::lead::encode_catalog_cursor;
    // The activity is the last use when there is one, else the last update; the cursor is base64url of `[activity,id]`.
    let used = header(json!({"id": "e", "updatedAt": 1, "lastUsedAt": 40}));
    assert_eq!(encode_catalog_cursor(&used), "WzQwLCJlIl0");
    let cursor = decode_catalog_cursor(Some("WzQwLCJlIl0")).unwrap().unwrap();
    assert_eq!((cursor.activity, cursor.id.as_str()), (40.0, "e"));
    assert_eq!(encode_catalog_cursor(&header(json!({"id": "e", "updatedAt": 40}))), "WzQwLCJlIl0");
    // Extra elements are ignored; no cursor is none.
    let extra = decode_catalog_cursor(Some("WzMwLjUsImIiLCJleHRyYSJd")).unwrap().unwrap();
    assert_eq!((extra.activity, extra.id.as_str()), (30.5, "b"));
    assert!(decode_catalog_cursor(None).unwrap().is_none() && decode_catalog_cursor(Some("")).unwrap().is_none());
    for bad in ["not base64!!", "e30", "WyJ4IiwiaWQiXQ", "WzFd"] {
        assert!(decode_catalog_cursor(Some(bad)).is_err(), "{bad}");
    }
}

#[test]
fn the_lead_list_shows_the_users_and_leads_sessions_and_hides_scratch_and_exec_runs() {
    use crate::sqlite::lead::is_lead_visible_row;
    let visible = |row: Value| is_lead_visible_row(&header(row));
    assert!(visible(json!({"id": "a", "preview": "hi", "messageCount": 1})), "an unattributed user session");
    assert!(visible(json!({"id": "a", "agent": "Lead", "sourceType": "other", "preview": "x"})));
    for source in ["lead", "cli", "schedule", "webhook"] {
        assert!(visible(json!({"id": "a", "sourceType": source, "preview": "x"})), "{source}");
    }
    assert!(visible(json!({"id": "c", "owner": "agent", "parentSessionId": "p", "preview": "x"})), "an agent's session is listed");
    assert!(!visible(json!({"id": "a", "preview": "", "messageCount": 0})), "no preview, no messages, no title: scratch");
    assert!(visible(json!({"id": "a", "preview": "", "messageCount": 0, "title": "named"})));
    assert!(!visible(json!({"id": "a", "sourceType": "exec", "agent": "lead", "preview": "x"})));
    assert!(!visible(json!({"id": "a", "owner": "plugin", "preview": "x"})), "another owner's session");
    assert!(!visible(json!({"id": "a", "sourceType": "bridge", "preview": "x"})), "a session of some other source");
    assert!(!visible(json!({"id": "a", "sourceName": "bot", "preview": "x"})), "a named source that is not the user's");
}
