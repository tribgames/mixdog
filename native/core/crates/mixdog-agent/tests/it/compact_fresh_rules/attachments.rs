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

#[tokio::test]
async fn the_latest_requests_attachments_go_by_reference_when_they_are_what_does_not_fit_and_otherwise_the_error_names_them() {
    let latest = format!("ATTACHMENT {}", "word ".repeat(10_000));
    let messages = vec![AgentMessage::user("hello"), AgentMessage::assistant("hi", Vec::new()), AgentMessage::user(latest)];
    {
        fresh!(_meter, ctx, &Stored { referencable: true });
        let result = fresh_context_compact_messages(&ctx, &messages, 5_000, &options("")).await.expect("by reference it fits");
        assert_eq!(result.messages.last().map(AgentMessage::text).as_deref(), Some("[attachment by reference]"));
    }
    {
        fresh!(_meter, ctx, &Stored { referencable: false });
        let Err(FreshError::LatestTurnExceeds(text)) = fresh_context_compact_messages(&ctx, &messages, 5_000, &options("")).await else {
            panic!("not refused")
        };
        assert!(text.contains("Its attachments alone are about 7,000 tokens."), "{text}");
    }
}
