#![allow(clippy::disallowed_methods, reason = "fixtures are written and read directly")]

use super::*;

const ID_A: &str = "11111111-1111-4111-8111-111111111111";
const ID_B: &str = "22222222-2222-4222-8222-222222222222";
const PROVIDER: &str = "command-code-oauth";

#[test]
fn account_ids_are_uuids_or_default() {
    let id = new_account_id();
    assert!(valid_account_id(&id) && id.as_bytes()[14] == b'4');
    assert!(valid_account_id("default") && !valid_account_id("Default") && !valid_account_id("../x"));
}

struct Override(String);

fn store(dir: &tempfile::TempDir) -> AccountStore {
    let tokens = mixdog_rt::testing::tokens();
    AccountStore::new(dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io })
}
#[tokio::test]
async fn an_unregistered_provider_has_no_accounts_and_no_credential() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    assert!(s.accounts(PROVIDER).await.unwrap().is_empty());
    assert!(!s.has_credential(PROVIDER, "default").await.unwrap());
    assert!(matches!(s.pool("nope").await, Err(AccountError::Invalid(_))));
    assert!(!s.roster_path().exists(), "reading writes nothing");
}
#[tokio::test]
async fn register_labels_selects_first_and_keeps_the_previous_roster_as_bak() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let pool = s.register(PROVIDER, ID_A, "", true).await.unwrap();
    let ids: Vec<_> = pool.accounts.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["default", ID_A]);
    assert_eq!(pool.accounts[0].label.as_deref(), Some("Account 1"));
    assert_eq!(pool.accounts[1].label.as_deref(), Some("Account 2"));
    assert_eq!(pool.selected_id.as_deref(), Some("default"));
    assert!(!dir.path().join("provider-accounts.json.bak").exists());
    s.register(PROVIDER, ID_B, "Work", false).await.unwrap();
    assert!(dir.path().join("provider-accounts.json.bak").exists());
    assert_eq!(s.accounts(PROVIDER).await.unwrap().len(), 3);
}
#[tokio::test]
async fn has_credential_reads_the_slots_file() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    std::fs::write(dir.path().join("command-code-oauth.json"), r#"{"access_token":"t"}"#).unwrap();
    assert!(s.has_credential(PROVIDER, "default").await.unwrap());
    assert!(!s.has_credential(PROVIDER, ID_A).await.unwrap());
    let path = s.account_path(PROVIDER, ID_A).unwrap().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{}").unwrap();
    assert!(!s.has_credential(PROVIDER, ID_A).await.unwrap(), "an empty document is logged out");
    std::fs::write(&path, "{ not json").unwrap();
    assert!(s.has_credential(PROVIDER, ID_A).await.unwrap(), "unreadable is never a logout");
}
/// `anthropic-oauth-credentials.mjs` `loadCredentials()` returns null before reading the file when
/// `MIXDOG_MODEL_PROXY=client`; `refreshOAuthCredentials` throws instead of writing.
#[tokio::test]
async fn a_remote_client_store_holds_no_oauth_credentials() {
    use crate::oauth::Probe;
    let dir = tempfile::tempdir().unwrap();
    let credential = r#"{"claudeAiOauth":{"accessToken":"t","refreshToken":"r","expiresAt":9999999999999,"scopes":["user:inference"]}}"#;
    std::fs::write(dir.path().join("anthropic-oauth-credentials.json"), credential).unwrap();
    let open = store(&dir);
    assert!(open.has_credential("anthropic-oauth", "default").await.unwrap());
    let remote = store(&dir).remote_client(true);
    assert!(!remote.has_credential("anthropic-oauth", "default").await.unwrap());
    let file = remote.credential_file("anthropic-oauth", "default").unwrap();
    assert!(matches!(file.load_document().await, Probe::Absent));
    let refused = file.save(&serde_json::json!({"claudeAiOauth": {"accessToken": "new"}})).await.unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(std::fs::read_to_string(dir.path().join("anthropic-oauth-credentials.json")).unwrap(), credential);
}
#[tokio::test]
async fn change_validates_and_select_if_loses_to_a_newer_selection() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.register(PROVIDER, ID_A, "A", true).await.unwrap();
    s.register(PROVIDER, ID_B, "B", false).await.unwrap();
    let ordered = s
        .change(
            PROVIDER,
            AccountChange {
                order: Some(vec![ID_B.into(), "default".into(), ID_A.into()]),
                selected_id: Some(ID_B.into()),
                policy: Some(Policy::Headroom),
                ..AccountChange::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(ordered.accounts[0].id, ID_B);
    assert_eq!((ordered.policy(), ordered.auto), (Policy::Headroom, Some(true)));
    let bad = s.change(PROVIDER, AccountChange { order: Some(vec![ID_B.into()]), ..AccountChange::default() }).await;
    assert!(matches!(bad, Err(AccountError::Invalid(_))));
    let gone = s.change(PROVIDER, AccountChange { selected_id: Some("33333333-3333-4333-8333-333333333333".into()), ..AccountChange::default() }).await;
    assert!(matches!(gone, Err(AccountError::Rejected(_))));
    assert!(s.select_if(PROVIDER, Some("default"), ID_A, None).await.unwrap().is_none(), "selection is B, not default");
    let moved = s.select_if(PROVIDER, Some(ID_B), ID_A, Some(Policy::Headroom)).await.unwrap().unwrap();
    assert_eq!(moved.selected_id.as_deref(), Some(ID_A));
    let off = s.change(PROVIDER, AccountChange { auto: Some(false), ..AccountChange::default() }).await.unwrap();
    assert_eq!(off.policy(), Policy::Manual);
    let on = s.change(PROVIDER, AccountChange { auto: Some(true), ..AccountChange::default() }).await.unwrap();
    assert_eq!(on.policy(), Policy::Limit, "on from manual is switch-at-limit");
    let removed = s.remove(PROVIDER, ID_A).await.unwrap();
    assert_eq!(removed.selected_id.as_deref(), Some(ID_B), "selection falls to the first remaining");
}
#[tokio::test]
async fn a_selection_move_calls_the_hook_and_other_writes_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = calls.clone();
    let s = store(&dir).on_selection_change(move || {
        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    s.register(PROVIDER, ID_A, "A", false).await.unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1, "first registration selects");
    s.block(PROVIDER, ID_A, s.now_ms() + 1000, "", BlockOptions::default()).await.unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}
#[tokio::test]
async fn blocks_cap_replace_per_model_and_a_free_reading_lifts_them() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.register(PROVIDER, ID_A, "A", false).await.unwrap();
    let far = s.now_ms() + 3 * MAX_BLOCK_MS;
    let pool = s.block(PROVIDER, ID_A, far, "m1", BlockOptions::default()).await.unwrap();
    assert!(pool.accounts[0].blocked_until.unwrap() < far, "inferred blocks are capped");
    let pool = s.block(PROVIDER, ID_A, far, "", BlockOptions { reset: true, quota: true, server_scheduled: true, ..BlockOptions::default() }).await.unwrap();
    let blocks = pool.accounts[0].blocks();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[1].blocked_until, far, "a named reset is kept as given");
    let pool = s.block(PROVIDER, ID_A, far, "m1", BlockOptions::default()).await.unwrap();
    assert_eq!(pool.accounts[0].blocks().len(), 2, "same-model refusal replaces its own block");
    // A withdrawn meter retires the usage its own sign-in measured, read back from the stored row (so after a restart),
    // never another sign-in's or an unstamped one, and never the refusal blocks.
    let stamped = |stamp: Option<&str>| {
        vec![QuotaWindowInput { label: "5H".into(), used_pct: Some(100.0), credential: stamp.map(str::to_owned), ..QuotaWindowInput::default() }]
    };
    s.record_usage(PROVIDER, ID_A, stamped(Some("mine"))).await.unwrap();
    assert!(!s.retire_usage(PROVIDER, ID_A, "someone else").await.unwrap(), "another credential's stamp retires nothing");
    assert_eq!(s.pool(PROVIDER).await.unwrap().account(ID_A).unwrap().usage.as_ref().unwrap().windows.len(), 1);
    assert!(s.retire_usage(PROVIDER, ID_A, "mine").await.unwrap());
    let kept = s.pool(PROVIDER).await.unwrap();
    assert!(kept.account(ID_A).unwrap().usage.as_ref().unwrap().windows.is_empty());
    assert_eq!(kept.account(ID_A).unwrap().blocks().len(), 2, "the independent refusals stay");
    s.record_usage(PROVIDER, ID_A, stamped(None)).await.unwrap();
    assert!(!s.retire_usage(PROVIDER, ID_A, "mine").await.unwrap(), "an unstamped reading is not attributed to any sign-in");
    let free = |used| QuotaWindowInput { label: "5H".into(), used_pct: Some(used), ..QuotaWindowInput::default() };
    s.record_usage(PROVIDER, ID_A, vec![free(100.0)]).await.unwrap();
    assert_eq!(s.accounts(PROVIDER).await.unwrap()[0].blocks().len(), 2, "a full meter lifts nothing");
    s.record_usage(PROVIDER, ID_A, vec![free(99.74)]).await.unwrap();
    assert!(s.accounts(PROVIDER).await.unwrap()[0].blocks().is_empty(), "a meter that fell below what it read since the refusal lifts both");
    s.block(PROVIDER, ID_A, far, "m1", BlockOptions::default()).await.unwrap();
    s.block(PROVIDER, ID_A, far, "", BlockOptions { reset: true, quota: true, server_scheduled: true, ..BlockOptions::default() }).await.unwrap();
    s.record_usage(PROVIDER, ID_A, vec![free(99.74)]).await.unwrap();
    let row = &s.accounts(PROVIDER).await.unwrap()[0];
    assert_eq!(row.blocks().len(), 1, "a meter under 100% lifts the inferred block");
    assert_eq!((row.blocks()[0].blocked_until, row.blocks()[0].blocked_reset), (far, Some(true)), "a refusal's named reset outlasts the lagging meter");
    let cycle = |used, reset_at| vec![QuotaWindowInput { reset_at: Some(reset_at), ..free(used) }];
    s.record_usage(PROVIDER, ID_A, cycle(99.74, far + 30_000)).await.unwrap();
    assert_eq!(s.accounts(PROVIDER).await.unwrap()[0].blocks().len(), 1, "the same cycle read seconds apart keeps it");
    s.record_usage(PROVIDER, ID_A, cycle(10.0, far + MAX_BLOCK_MS)).await.unwrap();
    let row = &s.accounts(PROVIDER).await.unwrap()[0];
    assert!(row.blocks().is_empty(), "a free reading of a later cycle lifts it");
    assert_eq!(row.usage.as_ref().unwrap().windows[0].used_pct, Some(10.0));
    s.block(PROVIDER, ID_A, far, "", BlockOptions { reset: true, quota: true, server_scheduled: true, ..BlockOptions::default() }).await.unwrap();
    s.clear_quota_state(PROVIDER, ID_A).await.unwrap();
    let row = &s.accounts(PROVIDER).await.unwrap()[0];
    assert!(row.usage.is_none() && row.blocks().is_empty(), "a hand-pick clears the reset block too");
}
#[tokio::test]
async fn a_named_reset_holds_while_the_refused_window_reads_no_lower_and_not_another_window() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.register(PROVIDER, ID_A, "A", false).await.unwrap();
    let reset_5h = s.now_ms() + 3_600_000;
    let reset_7d = reset_5h + 4 * 86_400_000;
    let model = "claude-sonnet-4-5";
    s.block(PROVIDER, ID_A, reset_5h, model, BlockOptions { reset: true, quota: true, server_scheduled: true, ..BlockOptions::default() }).await.unwrap();
    let reading = |five_reset, five_used| {
        vec![
            QuotaWindowInput { label: "5H".into(), used_pct: Some(five_used), reset_at: Some(five_reset), ..QuotaWindowInput::default() },
            QuotaWindowInput { label: "7D".into(), used_pct: Some(40.0), reset_at: Some(reset_7d), ..QuotaWindowInput::default() },
        ]
    };
    for used in [99.74, 99.74, 99.8] {
        s.record_usage(PROVIDER, ID_A, reading(reset_5h + 30_000, used)).await.unwrap();
        assert_eq!(s.accounts(PROVIDER).await.unwrap()[0].blocks().len(), 1, "the lagging refused 5H window holds it though 7D resets later");
    }
    s.record_usage(PROVIDER, ID_A, reading(reset_5h + 5 * 3_600_000, 99.9)).await.unwrap();
    assert!(s.accounts(PROVIDER).await.unwrap()[0].blocks().is_empty(), "a 5H reading of a later cycle lifts it, however much of that cycle is used");
}

const AGY: &str = "acp-antigravity";
const NEON: &str = "gemini-4-neon";

fn at(text: &str) -> i64 {
    mixdog_js::time::date_parse(text) as i64
}

fn store_at(dir: &tempfile::TempDir, now: i64) -> AccountStore {
    store(dir).with_clock(Arc::new(crate::oauth::pace::FakePace { now: std::sync::atomic::AtomicU64::new(now as u64), ..Default::default() }))
}

/// The Gemini pair as Antigravity states it: `(used, reset)` of 5H and 7D.
fn gemini(five: (f64, Option<i64>), seven: (f64, Option<i64>)) -> Vec<QuotaWindowInput> {
    [("5H", five), ("7D", seven)]
        .map(|(label, (used, reset_at))| QuotaWindowInput {
            label: label.into(),
            used_pct: Some(used),
            reset_at,
            models: Some(vec!["gemini".into()]),
            ..QuotaWindowInput::default()
        })
        .into()
}

fn named_reset() -> BlockOptions {
    BlockOptions { reset: true, quota: true, server_scheduled: true, ..BlockOptions::default() }
}

async fn held(s: &AccountStore, id: &str) -> bool {
    let pool = s.pool(AGY).await.unwrap();
    let row = pool.account(id).unwrap();
    let exhausted = policy::account_exhausted(row, s.now_ms(), NEON, false);
    assert_eq!(policy::account_exhausted(row, s.now_ms(), "gemini-4-hydrogen", false), exhausted, "the Gemini models share the meters");
    assert_eq!(policy::account_limit(row, s.now_ms(), false).is_some(), exhausted, "the surfaces show what a send meets");
    assert_eq!(policy::account_holds(row, s.now_ms(), false).is_empty(), !exhausted);
    exhausted
}

/// Two accounts as 1.5.9 stored them: refused with a named reset, their quota refilled inside the cycle, so the 7D reset
/// did not move.
#[tokio::test]
async fn a_block_an_older_build_stored_goes_at_the_first_reading_with_room() {
    let dir = tempfile::tempdir().unwrap();
    let s = store_at(&dir, at("2026-12-25T00:00:00Z"));
    let block = |id: &str, until: &str| serde_json::json!({ "id": id, "blockedUntil": at(until), "blockedModel": NEON, "blockedSource": "retry-after", "blockedQuota": true, "blockedReset": true });
    let roster = serde_json::json!({ "version": 1, "providers": { AGY: { "selectedId": ID_A, "accounts": [
        block(ID_A, "2026-12-28T03:46:33Z"),
        block(ID_B, "2026-12-26T13:29:38Z"),
    ] } } });
    std::fs::write(s.roster_path(), roster.to_string()).unwrap();
    let (reset_a, reset_b) = (at("2026-12-28T03:46:32Z"), at("2026-12-26T13:29:42Z"));
    s.record_usage(AGY, ID_A, gemini((0.0, None), (100.0, Some(reset_a)))).await.unwrap();
    assert!(held(&s, ID_A).await, "a full window still holds it");
    s.record_usage(AGY, ID_A, gemini((0.0, None), (0.0, Some(reset_a)))).await.unwrap();
    s.record_usage(AGY, ID_B, gemini((0.0, Some(at("2026-12-25T05:00:00Z"))), (0.0, Some(reset_b)))).await.unwrap();
    assert!(!held(&s, ID_A).await && !held(&s, ID_B).await);
    assert!(!std::fs::read_to_string(s.roster_path()).unwrap().contains("blocked"), "nothing of the block stays stored");
}

#[tokio::test]
async fn a_refill_inside_the_running_cycle_frees_the_account_and_a_lagging_meter_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let now = at("2026-12-25T00:00:00Z");
    let s = store_at(&dir, now);
    s.register(AGY, ID_A, "A", false).await.unwrap();
    let (reset_5h, reset_7d) = (now + 3_600_000, now + 3 * 86_400_000);
    let read = |windows| s.record_usage(AGY, ID_A, windows);
    let lagging = || gemini((40.0, Some(reset_5h)), (99.74, Some(reset_7d - 1_000)));

    // Known at the refusal, and the same height again after it.
    read(lagging()).await.unwrap();
    s.block(AGY, ID_A, reset_7d, NEON, named_reset()).await.unwrap();
    read(lagging()).await.unwrap();
    assert!(held(&s, ID_A).await);
    // Raised by a later reading, across a restart; the 5H window filling up and rolling over is not the 7D's refill.
    read(gemini((100.0, Some(reset_5h)), (99.8, Some(reset_7d)))).await.unwrap();
    let s = store_at(&dir, now);
    let read = |windows| s.record_usage(AGY, ID_A, windows);
    read(gemini((0.0, None), (99.8, Some(reset_7d)))).await.unwrap();
    assert!(held(&s, ID_A).await);
    read(gemini((0.0, None), (0.0, Some(reset_7d)))).await.unwrap();
    assert!(!held(&s, ID_A).await);

    // Refilled with no window started: no reset time at all.
    read(lagging()).await.unwrap();
    s.block(AGY, ID_A, reset_7d, NEON, named_reset()).await.unwrap();
    read(gemini((0.0, None), (0.0, None))).await.unwrap();
    assert!(!held(&s, ID_A).await);

    // A block lifted by mistake: the refusal records it again, and the reading that lifted it lifts it no more.
    read(lagging()).await.unwrap();
    s.block(AGY, ID_A, reset_7d, NEON, named_reset()).await.unwrap();
    let lower = || gemini((40.0, Some(reset_5h)), (60.0, Some(reset_7d)));
    read(lower()).await.unwrap();
    assert!(!held(&s, ID_A).await);
    s.block(AGY, ID_A, reset_7d, NEON, named_reset()).await.unwrap();
    for _ in 0..2 {
        read(lower()).await.unwrap();
        assert!(held(&s, ID_A).await);
    }
}

#[tokio::test]
async fn a_block_recorded_with_no_reading_of_its_cycle_waits_for_one_to_fall_from() {
    let dir = tempfile::tempdir().unwrap();
    let now = at("2026-12-25T00:00:00Z");
    let s = store_at(&dir, now);
    s.register(AGY, ID_A, "A", false).await.unwrap();
    let reset_7d = now + 3 * 86_400_000;
    let read = |used| s.record_usage(AGY, ID_A, gemini((0.0, None), (used, Some(reset_7d))));
    s.block(AGY, ID_A, reset_7d, NEON, named_reset()).await.unwrap();
    read(99.74).await.unwrap();
    assert!(held(&s, ID_A).await, "no reading known is not an older build's block");
    read(12.0).await.unwrap();
    assert!(!held(&s, ID_A).await);

    // Refilled before the first reading: a window that ran out in this cycle cannot read unused.
    s.clear_quota_state(AGY, ID_A).await.unwrap();
    s.block(AGY, ID_A, reset_7d, NEON, named_reset()).await.unwrap();
    read(0.0).await.unwrap();
    assert!(!held(&s, ID_A).await);
    // A meter that reads unused through a refusal does not lift the block again.
    s.block(AGY, ID_A, reset_7d, NEON, named_reset()).await.unwrap();
    read(0.0).await.unwrap();
    assert!(held(&s, ID_A).await);

    // The reading known at the refusal is of the cycle before: no height of this one.
    s.record_usage(AGY, ID_A, gemini((0.0, None), (100.0, Some(now - 1_000)))).await.unwrap();
    s.block(AGY, ID_A, reset_7d, NEON, named_reset()).await.unwrap();
    s.record_usage(AGY, ID_A, gemini((0.0, None), (99.74, Some(reset_7d)))).await.unwrap();
    assert!(held(&s, ID_A).await);
}

/// Only the window that refused tells of its refill, not the others read beside it.
#[tokio::test]
async fn a_refill_is_read_on_the_window_that_refused() {
    let dir = tempfile::tempdir().unwrap();
    let now = at("2026-12-25T00:00:00Z");
    let s = store_at(&dir, now);
    s.register(AGY, ID_A, "A", false).await.unwrap();
    let (reset_5h, reset_7d) = (now + 3_600_000, now + 3 * 86_400_000);

    // Known at the refusal: an unused 5H window and the weekly one of the cycle before.
    s.record_usage(AGY, ID_A, gemini((0.0, None), (100.0, Some(now - 1_000)))).await.unwrap();
    s.block(AGY, ID_A, reset_7d, NEON, named_reset()).await.unwrap();
    s.record_usage(AGY, ID_A, gemini((0.0, None), (0.0, Some(reset_7d)))).await.unwrap();
    assert!(!held(&s, ID_A).await);

    // Known: the weekly window alone, fuller than the lagging 5H window that refused.
    s.record_usage(AGY, ID_A, gemini((0.0, None), (98.0, Some(reset_7d)))).await.unwrap();
    s.block(AGY, ID_A, reset_5h, NEON, named_reset()).await.unwrap();
    s.record_usage(AGY, ID_A, gemini((95.0, Some(reset_5h)), (99.0, Some(reset_7d)))).await.unwrap();
    assert!(held(&s, ID_A).await);

    // Refilled while the 5H window is full: free once that one has room, whatever was used since.
    s.clear_quota_state(AGY, ID_A).await.unwrap();
    s.block(AGY, ID_A, reset_7d, NEON, named_reset()).await.unwrap();
    s.record_usage(AGY, ID_A, gemini((100.0, Some(reset_5h)), (0.0, Some(reset_7d)))).await.unwrap();
    assert!(held(&s, ID_A).await);
    s.record_usage(AGY, ID_A, gemini((0.0, None), (3.0, Some(reset_7d)))).await.unwrap();
    assert!(!held(&s, ID_A).await);

    // Refused with nothing used on any window: the meters do not tell of this refusal, and free it no sooner.
    s.record_usage(AGY, ID_A, gemini((0.0, None), (0.0, None))).await.unwrap();
    s.block(AGY, ID_A, reset_7d, NEON, named_reset()).await.unwrap();
    s.record_usage(AGY, ID_A, gemini((0.0, None), (0.0, None))).await.unwrap();
    assert!(held(&s, ID_A).await);
}

/// An older build keeps the row's unknown fields when it records a block of its own: the height beside it is another
/// block's.
#[tokio::test]
async fn a_height_left_beside_an_older_builds_block_is_not_that_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let now = at("2026-12-25T00:00:00Z");
    let s = store_at(&dir, now);
    s.register(AGY, ID_A, "A", false).await.unwrap();
    let reset_7d = now + 3 * 86_400_000;
    s.record_usage(AGY, ID_A, gemini((0.0, None), (5.5, Some(now + 3_600_000)))).await.unwrap();
    s.block(AGY, ID_A, now + 3_600_000, NEON, named_reset()).await.unwrap();
    let mut roster: Value = serde_json::from_str(&std::fs::read_to_string(s.roster_path()).unwrap()).unwrap();
    let row = &mut roster["providers"][AGY]["accounts"][0];
    assert_eq!(row["blockedPeak"], serde_json::json!({ "until": now + 3_600_000, "usedPct": 5.5 }));
    row["blockedUntil"] = reset_7d.into();
    std::fs::write(s.roster_path(), roster.to_string()).unwrap();
    s.record_usage(AGY, ID_A, gemini((0.0, None), (8.0, Some(reset_7d)))).await.unwrap();
    assert!(!held(&s, ID_A).await);
}
#[tokio::test]
async fn a_withdrawn_go_cap_frees_the_full_meter_it_measured_but_not_an_independent_refusal() {
    const GO: &str = "opencode-go-oauth";
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.register(GO, ID_A, "A", false).await.unwrap();
    let now = s.now_ms();
    let model = "kimi-k2";
    let full = || vec![QuotaWindowInput { label: "M".into(), used_pct: Some(100.0), reset_at: Some(now + 3_600_000), ..QuotaWindowInput::default() }];
    let served = |row: &Account| !policy::account_exhausted(row, now, model, false);

    // Full: the account is refused for every Go model; the status then states no cap: eligible again.
    s.record_usage(GO, ID_A, full()).await.unwrap();
    assert!(!served(&s.accounts(GO).await.unwrap()[0]));
    s.record_usage(GO, ID_A, Vec::new()).await.unwrap();
    let row = &s.accounts(GO).await.unwrap()[0];
    assert!(row.usage.as_ref().unwrap().windows.is_empty(), "the measured window is retired");
    assert!(served(row), "no meter and no refusal: dispatch is eligible");

    // A refusal the provider gave on its own survives the retirement of the meter.
    s.block(GO, ID_A, now + 600_000, model, BlockOptions { server_scheduled: true, ..BlockOptions::default() }).await.unwrap();
    s.record_usage(GO, ID_A, full()).await.unwrap();
    s.record_usage(GO, ID_A, Vec::new()).await.unwrap();
    let row = &s.accounts(GO).await.unwrap()[0];
    assert_eq!(row.blocks().len(), 1, "the refusal is not cleared");
    assert!(!served(row), "and still holds the account until it lifts");
}
#[tokio::test]
async fn a_damaged_roster_is_set_aside_and_the_last_good_copy_restored() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.register(PROVIDER, ID_A, "A", false).await.unwrap();
    s.register(PROVIDER, ID_B, "B", false).await.unwrap();
    std::fs::write(s.roster_path(), "{ truncated").unwrap();
    let accounts = s.accounts(PROVIDER).await.unwrap();
    assert_eq!(accounts.len(), 1, "the .bak holds the roster before the second write");
    let aside: Vec<_> =
        std::fs::read_dir(dir.path()).unwrap().filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().contains(".corrupt-")).collect();
    assert_eq!(aside.len(), 1);
    std::fs::write(s.roster_path(), "").unwrap();
    std::fs::remove_file(dir.path().join("provider-accounts.json.bak")).unwrap();
    assert!(s.accounts(PROVIDER).await.unwrap().is_empty(), "no good copy: start empty");
}
/// A peek at the roster reads it as it is and recovers nothing: a damaged one answers `None` and stays in place, its last
/// good copy unrestored. Before, the doctor's read of the roster set the damaged file aside and restored the backup.
#[tokio::test]
async fn a_peek_at_a_damaged_roster_moves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.register(PROVIDER, ID_A, "A", false).await.unwrap();
    s.register(PROVIDER, ID_B, "B", false).await.unwrap();
    assert_eq!(s.peek_pool(PROVIDER).await.unwrap().expect("an intact roster reads").accounts.len(), 2);
    std::fs::write(s.roster_path(), "{ truncated").unwrap();
    let names = || {
        let mut names: Vec<String> =
            std::fs::read_dir(dir.path()).unwrap().filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    };
    let before = names();
    assert!(s.peek_pool(PROVIDER).await.unwrap().is_none());
    assert_eq!(names(), before, "nothing is set aside or restored");
    assert_eq!(std::fs::read_to_string(s.roster_path()).unwrap(), "{ truncated");
}

/// A peek at a roster a newer build wrote says so: a send reads it as empty and its accounts go unused, which is not a
/// provider without a roster. Before, the peek answered the empty roster, and the doctor called the route one credential.
#[tokio::test]
async fn a_peek_at_a_newer_builds_roster_says_it_is_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let newer = r#"{"version":2,"providers":{}}"#;
    std::fs::write(s.roster_path(), newer).unwrap();
    assert!(matches!(s.peek_pool(PROVIDER).await, Err(AccountError::Unsupported(_))));
    assert_eq!(std::fs::read_to_string(s.roster_path()).unwrap(), newer);
}
#[tokio::test]
async fn a_newer_builds_roster_is_never_overwritten_and_unknown_fields_survive() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let newer = r#"{"version":2,"providers":{}}"#;
    std::fs::write(s.roster_path(), newer).unwrap();
    assert!(s.accounts(PROVIDER).await.unwrap().is_empty());
    assert!(matches!(s.register(PROVIDER, ID_A, "A", false).await, Err(AccountError::Unsupported(_))));
    assert_eq!(std::fs::read_to_string(s.roster_path()).unwrap(), newer);
    std::fs::write(
        s.roster_path(),
        format!(r#"{{"version":1,"providers":{{"future-oauth":{{"x":1}},"{PROVIDER}":{{"accounts":[{{"id":"default","extra":true}}],"selectedId":"default","note":"keep"}}}}}}"#),
    )
    .unwrap();
    s.register(PROVIDER, ID_A, "A", false).await.unwrap();
    let text = std::fs::read_to_string(s.roster_path()).unwrap();
    assert!(text.contains("future-oauth") && text.contains("\"extra\": true") && text.contains("\"note\": \"keep\""));
}
#[tokio::test]
async fn custom_provider_key_rosters_follow_the_ids_and_vanish_when_empty() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    assert_eq!(s.set_custom_key_ids("custom-x", vec![ID_A.into(), ID_B.into()]).await.unwrap(), [ID_A, ID_B]);
    let pool = s.pool("custom-x").await.unwrap();
    assert_eq!((pool.selected_id.as_deref(), pool.uses_credits()), (Some("default"), true));
    assert_eq!(s.set_custom_key_ids("custom-x", vec![ID_B.into()]).await.unwrap(), [ID_B]);
    assert!(s.set_custom_key_ids("custom-x", vec!["default".into()]).await.is_err());
    assert!(s.set_custom_key_ids(PROVIDER, vec![]).await.is_err(), "only custom providers");
    s.set_custom_key_ids("custom-x", vec![]).await.unwrap();
    assert!(s.accounts("custom-x").await.unwrap().is_empty());
}
impl crate::registry::keys::Environment for Override {
    fn var(&self, name: &str) -> Option<String> {
        (name == "ANTIGRAVITY_OAUTH_CREDENTIALS_PATH").then(|| self.0.clone())
    }
}
/// A credential file moved out of the data folder by its variable does not move the model caches: `data_dir` stays
/// the plugin data folder, where Node's `makeModelCache` always keeps them.
#[tokio::test]
async fn the_data_dir_stays_put_when_a_credential_file_is_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let moved = elsewhere.path().join("ag.json").display().to_string();
    let s = store(&dir).with_env(std::sync::Arc::new(Override(moved)));
    let file = s.credential_file("antigravity-oauth", "default").unwrap();
    assert_eq!(file.path().parent(), Some(elsewhere.path()));
    assert_eq!(s.data_dir(), dir.path());
}

/// A reset-only Gemini bucket persists with its `except`, so the persisted decision exhausts Gemini models and leaves
/// the separately metered Argon alone.
#[tokio::test]
async fn a_persisted_gemini_window_keeps_its_except_and_spares_argon() {
    let provider = "antigravity-oauth";
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.register(provider, ID_A, "", true).await.unwrap();
    let summary = serde_json::json!({ "groups": [{ "buckets": [
        { "bucketId": "gemini-5h", "window": "5h", "resetTime": "2099-01-01T00:00:00Z" },
        { "bucketId": "gemini-argon-wtu-weekly", "window": "weekly", "remainingFraction": 0.5 },
    ] }] });
    let strings =
        |row: &Value, key: &str| row.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>());
    let windows: Vec<QuotaWindowInput> = crate::service::usage_antigravity::quota_windows(&summary)
        .iter()
        .map(|row| QuotaWindowInput {
            label: row["label"].as_str().unwrap().to_owned(),
            used_pct: row["usedPct"].as_f64(),
            reset_at: row["resetAt"].as_f64().map(|at| at as i64),
            models: strings(row, "models"),
            except: strings(row, "except"),
            ..QuotaWindowInput::default()
        })
        .collect();
    s.record_usage(provider, ID_A, windows).await.unwrap();
    let row = s.accounts(provider).await.unwrap().into_iter().find(|r| r.id == ID_A).unwrap();
    let now = row.usage.as_ref().unwrap().checked_at;
    assert!(policy::account_exhausted(&row, now, "gemini-3.8-flash", false));
    assert!(!policy::account_exhausted(&row, now, "gemini-4-argon", false));
}
