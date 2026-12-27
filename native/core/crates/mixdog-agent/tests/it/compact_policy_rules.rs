//! How the compaction policy turns a session's settings into its numbers: the boundary, the trigger
//! (boundary minus a buffer, the buffer capped at a quarter of the boundary), the reserve, the target and
//! the budget a summary is asked to fit. Each table row names the rule it exercises.

use mixdog_agent::boundary::CompactPolicy;
use mixdog_agent::boundary::CompactSettings;

/// A delegated agent's session over `window` tokens with exact token counts.
fn agent(window: u64) -> CompactSettings {
    CompactSettings { auto: true, agent_owner: true, context_window: Some(window), token_calibration: 1.0, ..CompactSettings::default() }
}

fn main_session(window: u64) -> CompactSettings {
    CompactSettings { agent_owner: false, ..agent(window) }
}

fn policy(settings: &CompactSettings) -> CompactPolicy {
    CompactPolicy::resolve(settings).expect("a policy")
}

#[test]
fn there_is_no_policy_when_automatic_compaction_is_off_or_no_boundary_is_known() {
    assert!(CompactPolicy::resolve(&CompactSettings { auto: false, ..agent(100_000) }).is_none());
    assert!(CompactPolicy::resolve(&CompactSettings { auto: true, ..CompactSettings::default() }).is_none());
    assert!(
        CompactPolicy::resolve(&CompactSettings { context_window: Some(0), explicit_boundary: Some(0), auto_limit: Some(0), ..agent(0) }).is_none(),
        "zero is not a size"
    );
}

#[test]
fn the_boundary_is_the_explicit_one_capped_by_the_window_else_either_else_the_explicit_limit() {
    let rows: [(&str, Option<u64>, Option<u64>, Option<u64>, u64); 8] = [
        ("window alone", Some(100_000), None, None, 100_000),
        ("explicit below the window", Some(100_000), Some(60_000), None, 60_000),
        ("explicit above the window", Some(100_000), Some(150_000), None, 100_000),
        ("explicit equal to the window", Some(100_000), Some(100_000), None, 100_000),
        ("explicit without a window", None, Some(70_000), None, 70_000),
        ("window zero reads as none", Some(0), Some(70_000), None, 70_000),
        ("only an explicit limit", None, None, Some(50_000), 50_000),
        ("window beats the limit", Some(100_000), None, Some(50_000), 100_000),
    ];
    for (label, window, explicit, limit, want) in rows {
        let settings = CompactSettings { context_window: window, explicit_boundary: explicit, auto_limit: limit, ..agent(1) };
        assert_eq!(policy(&settings).boundary_tokens, want, "{label}");
    }
}

#[test]
fn a_main_session_never_triggers_inside_the_target_it_just_compacted_to() {
    // Buffer 25,000 would trigger at 75,000, below a target of 80,000: the main session keeps a 1% gap over the target.
    let narrow = CompactSettings { buffer_tokens: 25_000, target_tokens: Some(80_000), ..main_session(100_000) };
    assert_eq!(policy(&narrow).trigger_tokens, 81_000);
    assert_eq!(policy(&CompactSettings { agent_owner: true, ..narrow.clone() }).trigger_tokens, 75_000, "a delegated agent keeps its established trigger");
    // The gap is 1% of the boundary, at most 1,024 tokens.
    let large = CompactSettings { buffer_tokens: 250_000, target_tokens: Some(900_000), ..main_session(1_000_000) };
    assert_eq!(policy(&large).trigger_tokens, 901_024);
    // Never above the boundary itself.
    let at_top = CompactSettings { buffer_tokens: 1, target_tokens: Some(100_000), ..main_session(100_000) };
    assert_eq!(policy(&at_top).trigger_tokens, 100_000);
}

/// A chosen window that reaches into the model's headroom (the larger of 5% of its whole window and 30,000 tokens; 5% alone
/// when 30,000 would take half of it) triggers before it, for Lead and agents alike; a reduced window triggers at its own
/// boundary, and a larger buffer or a lower limit the user set still wins.
#[test]
fn a_full_window_keeps_the_models_headroom_free() {
    let on_model = |max: u64, settings: CompactSettings| CompactSettings { model_window: Some(max), ..settings };
    assert_eq!(policy(&on_model(200_000, agent(200_000))).trigger_tokens, 170_000, "an agent on a 200k model keeps 30k free");
    assert_eq!(policy(&on_model(200_000, main_session(200_000))).trigger_tokens, 170_000, "Lead on a 200k model keeps 30k free");
    assert_eq!(policy(&on_model(200_000, main_session(180_000))).trigger_tokens, 170_000, "a window inside the headroom");
    assert_eq!(policy(&on_model(1_000_000, agent(1_000_000))).trigger_tokens, 950_000, "a 1M model keeps its 5%, 50k");
    assert_eq!(policy(&on_model(50_000, agent(50_000))).trigger_tokens, 47_500, "a window the floor would halve keeps 5%");
    assert_eq!(policy(&on_model(60_000, agent(60_000))).trigger_tokens, 57_000, "30k of a 60k window is half: 5%");
    assert_eq!(policy(&on_model(200_000, agent(120_000))).trigger_tokens, 120_000, "a 60% window keeps its own trigger");
    assert_eq!(policy(&on_model(200_000, main_session(60_000))).trigger_tokens, 60_000, "a 30% window keeps its own trigger");
    let buffered = CompactSettings { buffer_tokens: 40_000, ..agent(200_000) };
    assert_eq!(policy(&on_model(200_000, buffered)).trigger_tokens, 160_000, "a larger buffer wins");
    let limited = CompactSettings { auto_limit: Some(150_000), ..agent(200_000) };
    assert_eq!(policy(&on_model(200_000, limited)).trigger_tokens, 150_000, "a lower limit wins");
    assert_eq!(policy(&agent(200_000)).trigger_tokens, 200_000, "an unknown model window adds no headroom");
}

/// The headroom cap never sits below what a compaction leaves plus its gap (a lower trigger compacts on every send), never
/// follows a stated window smaller than the session's own, and wins over the floor a small buffer keeps above the target.
#[test]
fn the_headroom_cap_stays_above_the_target_and_wins_over_the_buffer_floor() {
    let on_model = |max: u64, settings: CompactSettings| CompactSettings { model_window: Some(max), ..settings };
    let big_target = CompactSettings { target_tokens: Some(180_000), ..agent(200_000) };
    assert_eq!(policy(&on_model(200_000, big_target)).trigger_tokens, 181_024, "the target plus the 1% gap, not 170k");
    assert_eq!(policy(&on_model(128_000, agent(400_000))).trigger_tokens, 370_000, "a stated window below the session's is stale");
    let floored = CompactSettings { target_tokens: Some(175_000), request_reserve_tokens: 5_000, ..main_session(200_000) };
    assert_eq!(policy(&on_model(200_000, floored)).trigger_tokens, 176_024, "the cap wins over the target-plus-reserve floor");
}
