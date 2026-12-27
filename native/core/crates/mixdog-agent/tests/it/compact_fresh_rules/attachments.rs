//! Attachments across a rebuild.

use super::*;

#[tokio::test]
async fn earlier_requests_travel_their_attachments_by_reference_and_the_latest_keeps_them_while_it_fits() {
    fresh!(_meter, ctx, &Stored { referencable: true });
    let messages =
        vec![AgentMessage::user("first ATTACHMENT inline"), AgentMessage::assistant("seen", Vec::new()), AgentMessage::user("second ATTACHMENT inline")];
    let kept = options("");
    let result = fresh_context_compact_messages(&ctx, &messages, 50_000, &kept).await.unwrap();
    assert_eq!(texts(&result.messages), ["[attachment by reference]", "seen", "second ATTACHMENT inline"], "only the earlier request is projected");
}
