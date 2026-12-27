use mixdog_ai::claude_floors::Feature;
use mixdog_ai::claude_floors::enabled;
use mixdog_ai::claude_floors::mark_unsupported;
use mixdog_ai::claude_floors::rejection;
use mixdog_ai::claude_floors::supports_turn_scoped_system_messages;
use mixdog_ai::claude_floors::threads_support_model;

#[test]
fn turn_scoped_system_messages_start_at_each_familys_floor_and_every_later_version_inherits_them() {
    for (id, on) in [
        ("claude-opus-4-7", false),
        ("claude-opus-4-8", true),
        ("claude-opus-5", true),
        ("claude-sonnet-5-4", false),
        ("claude-sonnet-5-5", true),
        ("claude-haiku-5-5-20260101", true),
        ("claude-haiku-4-5", false),
        ("claude-fable-5", true),
        ("claude-mythos-5", true),
        ("claude-zeta-9", false),
        ("gpt-5", false),
    ] {
        assert_eq!(supports_turn_scoped_system_messages(id), on, "{id}");
    }
}

#[test]
fn message_threads_start_at_four_five_and_the_unversioned_mythos_preview_is_named() {
    for (id, on) in [
        ("claude-opus-4-4", false),
        ("claude-opus-4-5", true),
        ("claude-sonnet-4-5-20250929", true),
        ("claude-haiku-4-5", true),
        ("claude-fable-4-9", false),
        ("claude-fable-5", true),
        ("claude-mythos-preview", true),
        ("Claude-Mythos-Preview", true),
        ("claude-mythos-4", false),
        ("claude-3-5-sonnet", false),
    ] {
        assert_eq!(threads_support_model(id), on, "{id}");
    }
}

#[test]
fn only_a_400_naming_the_field_or_beta_is_a_floor_feature_rejection() {
    assert_eq!(rejection(Some(400), "messages.1.clear_at: Extra inputs are not permitted"), Some(Feature::TurnScopedSystem));
    assert_eq!(rejection(Some(400), "Unknown beta: turn-scoped-system"), Some(Feature::TurnScopedSystem));
    assert_eq!(rejection(Some(400), "CLEAR-AT is not accepted"), Some(Feature::TurnScopedSystem), "matching ignores case");
    assert_eq!(rejection(Some(400), "thinking.adaptive.display: Extra inputs are not permitted"), Some(Feature::ProgressUpdates));
    assert_eq!(rejection(Some(400), "thinking.display: Extra inputs are not permitted"), Some(Feature::ProgressUpdates));
    assert_eq!(rejection(Some(400), "unknown beta header thinking-display-updates"), Some(Feature::ProgressUpdates));
    assert_eq!(rejection(Some(400), "context_management: Extra inputs are not permitted"), Some(Feature::ContextManagement));
    assert_eq!(rejection(Some(400), "unknown beta context-management-2025-06-27"), Some(Feature::ContextManagement));
    assert_eq!(rejection(Some(400), "unknown beta per-turn-control-2026-07-01"), Some(Feature::EffortUpdates));
    assert_eq!(
        rejection(Some(400), "Unexpected value(s) `thinking-token-count-2026-05-13` for the `anthropic-beta` header"),
        Some(Feature::ThinkingTokenCount)
    );
    assert_eq!(rejection(Some(400), "invalid beta flag"), Some(Feature::ThinkingTokenCount), "a refused beta left unnamed");
    assert_eq!(rejection(Some(400), "invalid beta flag: clear-at"), Some(Feature::TurnScopedSystem), "a named one is its own feature's");
    assert_eq!(rejection(Some(400), "clear_at and thinking.display both"), Some(Feature::ProgressUpdates), "the progress field is named first");
    assert_eq!(
        rejection(Some(400), "messages.1.clear_at: a turn-scoped message supports text blocks only"),
        None,
        "a rule about the content is the model taking the message"
    );
    assert_eq!(rejection(Some(400), "not permitted on a turn-scoped message: clear_at"), None);
    assert_eq!(rejection(Some(400), "max_tokens: too large"), None);
    assert_eq!(rejection(Some(400), "thinkingxdisplay"), None);
    for status in [None, Some(200), Some(401), Some(429), Some(500)] {
        assert_eq!(rejection(status, "messages.1.clear_at: Extra inputs are not permitted"), None, "{status:?}");
    }
}

#[test]
fn a_refused_feature_is_off_for_that_model_on_that_provider_whatever_the_dating_of_its_id() {
    let model = "claude-sonnet-9-1-20991231";
    assert!(enabled(Feature::TurnScopedSystem, "anthropic", model));
    mark_unsupported(Feature::TurnScopedSystem, "anthropic", model);
    assert!(!enabled(Feature::TurnScopedSystem, "anthropic", "claude-sonnet-9-1"), "the key is the undated, lowercase id");
    assert!(!enabled(Feature::TurnScopedSystem, "anthropic", " Claude-Sonnet-9.1 "));
    assert!(enabled(Feature::ProgressUpdates, "anthropic", model), "another feature is unaffected");
    assert!(enabled(Feature::TurnScopedSystem, "anthropic-oauth", model), "another provider is unaffected");
    assert!(enabled(Feature::TurnScopedSystem, "anthropic", "claude-sonnet-9-2"), "another model is unaffected");
}
