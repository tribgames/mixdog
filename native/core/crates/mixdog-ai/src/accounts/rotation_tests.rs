use std::collections::HashMap;
use std::collections::VecDeque;

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use tokio_util::sync::CancellationToken;

use super::rotation::*;
use super::*;
use crate::oauth::pace::FakePace;

const ID_A: &str = "11111111-1111-4111-8111-111111111111";
const ID_B: &str = "22222222-2222-4222-8222-222222222222";
const PROVIDER: &str = "grok-oauth";

fn store(dir: &tempfile::TempDir) -> AccountStore {
    let tokens = mixdog_rt::testing::tokens();
    AccountStore::new(dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io })
}

fn refusal(kind: ErrorKind, status: u16) -> Failed {
    let mut error = ProviderError::new(kind, DeliveryState::Accepted);
    error.status = Some(status);
    Failed::new(error)
}

struct Script {
    by_account: Mutex<HashMap<String, VecDeque<Result<&'static str, Failed>>>>,
    calls: Mutex<Vec<String>>,
    stages: Mutex<Vec<Stage>>,
    cooldown: Option<CooldownPolicy>,
    /// The clock and how far one attempt moves it.
    attempt: Option<(Arc<FakePace>, u64)>,
    /// How many calls are out before any is answered.
    together: Option<tokio::sync::Barrier>,
}

impl Script {
    fn new(script: Vec<(&str, Vec<Result<&'static str, Failed>>)>) -> Self {
        Self {
            by_account: Mutex::new(script.into_iter().map(|(id, replies)| (id.to_owned(), replies.into())).collect()),
            calls: Mutex::default(),
            stages: Mutex::default(),
            cooldown: None,
            attempt: None,
            together: None,
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl AccountSender<String> for Script {
    fn cooldown_policy(&self, _: &str) -> Option<CooldownPolicy> {
        self.cooldown.clone()
    }

    async fn send(&self, account_id: &str, _scoped: bool) -> Result<String, Failed> {
        self.calls.lock().unwrap().push(account_id.to_owned());
        if let Some(together) = &self.together {
            together.wait().await;
        }
        if let Some((pace, ms)) = &self.attempt {
            pace.now.fetch_add(*ms, std::sync::atomic::Ordering::SeqCst);
        }
        let reply = self.by_account.lock().unwrap().get_mut(account_id).and_then(VecDeque::pop_front);
        reply.expect("a scripted reply").map(str::to_owned)
    }

    fn stamp(&self, result: &mut String, account_id: &str, binding_id: &str) {
        result.push_str(&format!("@{}/{}", &account_id[..2], &binding_id[..2]));
    }

    fn notify(&self, stage: Stage) {
        self.stages.lock().unwrap().push(stage);
    }
}

pub(super) struct NoProbe;

#[async_trait]
impl UsageProbe for NoProbe {
    async fn measure(&self, _: &str, _: &str, _: bool) {}
}

/// A manual clock at a realistic wall time.
fn clock() -> Arc<FakePace> {
    Arc::new(FakePace { now: std::sync::atomic::AtomicU64::new(1_800_000_000_000), ..FakePace::default() })
}

async fn rotation(dir: &tempfile::TempDir, pace: Arc<FakePace>) -> (AccountRotation, AccountStore) {
    let s = store(dir);
    s.register(PROVIDER, ID_A, "A", false).await.unwrap();
    s.register(PROVIDER, ID_B, "B", false).await.unwrap();
    (AccountRotation::new(s.clone(), Arc::new(NoProbe), pace), s)
}

fn ctx() -> SendContext {
    SendContext {
        model: "grok-4".into(),
        session_id: None,
        bound_hint: None,
        cancel: CancellationToken::new(),
        implicit_plan_usage: None,
        plan_meters_apply: true,
        account_pin: None,
    }
}

#[tokio::test]
async fn a_quota_refusal_blocks_the_account_rotates_and_commits_the_fallback() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (rotation, s) = rotation(&dir, clock()).await;
    let script = Script::new(vec![(ID_A, vec![Err(refusal(ErrorKind::QuotaExhausted, 429))]), (ID_B, vec![Ok("answer")])]);
    let got = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap();
    assert_eq!(got, "answer@22/22");
    assert_eq!(script.calls(), [ID_A, ID_B]);
    let pool = s.pool(PROVIDER).await.unwrap();
    let a = pool.account(ID_A).unwrap();
    assert_eq!(a.blocked_quota, Some(true), "a typed quota refusal is quota evidence");
    assert_eq!(pool.selected_id.as_deref(), Some(ID_B), "the fallback that answered becomes the account of record");
    let stages = script.stages.lock().unwrap();
    assert!(stages.iter().any(|s| matches!(s, Stage::AccountChanged { account_id, .. } if account_id == ID_B)));
    assert!(stages.iter().any(|s| matches!(s, Stage::Reconnecting { message, .. } if message.starts_with("Quota exhausted"))));
}

/// Calls under way together that meet one quota without a reset time are one strike, those refused as time goes on too; a call
/// refused after the pause is the next.
#[tokio::test]
async fn calls_refused_together_count_one_strike() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.register(PROVIDER, ID_A, "A", false).await.unwrap();
    let pace = clock();
    let rotation = AccountRotation::new(s.clone(), Arc::new(NoProbe), pace.clone());
    let refused = |count: usize| {
        let mut script = Script::new(vec![(ID_A, (0..count).map(|_| Err(refusal(ErrorKind::QuotaExhausted, 429))).collect())]);
        script.cooldown = Some(CooldownPolicy { quota_steps_ms: vec![60_000, 300_000, 1_800_000], ..CooldownPolicy::default() });
        script.attempt = Some((pace.clone(), 500));
        script.together = Some(tokio::sync::Barrier::new(count));
        script
    };
    let blocked_until = async || s.pool(PROVIDER).await.unwrap().account(ID_A).unwrap().blocked_until.expect("blocked");
    let began = pace.now_ms() as i64;
    let (four, context) = (refused(4), ctx());
    let sends = futures::future::join_all((0..4).map(|_| rotation.pool_send(PROVIDER, &context, &four))).await;
    assert!(sends.iter().all(Result::is_err) && four.calls().len() == 4, "{:?}", four.calls());
    let until = blocked_until().await;
    assert!((60_500..=62_000).contains(&(until - began)), "{}", until - began);

    pace.now.store(until as u64, std::sync::atomic::Ordering::SeqCst);
    assert!(rotation.pool_send(PROVIDER, &context, &refused(1)).await.is_err());
    assert_eq!(blocked_until().await, until + 500 + 300_000);
}

fn pinned(id: &str) -> SendContext {
    SendContext { account_pin: Some(id.to_owned()), ..ctx() }
}

/// A pinned route sends on its account alone: a refusal there is the route's stop, never a hop to the sibling, and
/// neither an answer nor a refusal moves the provider's selected account.
#[tokio::test]
async fn a_pinned_send_never_borrows_a_sibling_nor_moves_the_selection() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (rotation, s) = rotation(&dir, clock()).await;
    let selected = s.pool(PROVIDER).await.unwrap().selected_id;
    let script = Script::new(vec![(ID_B, vec![Ok("answer"), Err(refusal(ErrorKind::QuotaExhausted, 429))]), (ID_A, vec![Ok("unused")])]);
    assert_eq!(rotation.pool_send(PROVIDER, &pinned(ID_B), &script).await.unwrap(), "answer@22/22");
    let err = rotation.pool_send(PROVIDER, &pinned(ID_B), &script).await.unwrap_err();
    assert!(err.quota_exhausted.is_some(), "the pinned account's refusal is the route's quota stop");
    assert_eq!(script.calls(), [ID_B, ID_B], "the sibling is never tried");
    assert_eq!(s.pool(PROVIDER).await.unwrap().selected_id, selected, "the pool's selection is untouched");
    assert!(!script.stages.lock().unwrap().iter().any(|stage| matches!(stage, Stage::AccountChanged { .. })));
}

/// A pin naming an account the roster no longer has stops the route as an exhausted one does, saying why, and sends
/// nothing on any account; the read-only verdict the hop asks agrees.
#[tokio::test]
async fn a_pin_to_a_removed_account_stops_the_route_without_sending() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (rotation, _) = rotation(&dir, clock()).await;
    let gone = pinned("33333333-3333-4333-8333-333333333333");
    let script = Script::new(vec![]);
    let err = rotation.pool_send(PROVIDER, &gone, &script).await.unwrap_err();
    assert!(matches!(err.cause, Cause::PinMissing));
    assert_eq!(err.quota_exhausted.and_then(|proof| proof.hold), Some(mixdog_core_api::domain::provider::QuotaHold::PinMissing));
    assert!(script.calls().is_empty());
    assert_eq!(rotation.quota_eligibility(PROVIDER, &gone).await, Some(false));
    assert_eq!(
        rotation.quota_exhaustion_info(PROVIDER, &gone).await.and_then(|info| info.hold),
        Some(mixdog_core_api::domain::provider::QuotaHold::PinMissing)
    );
}

/// An account at its cap is passed over like a spent one; with every account at its cap the stop is the cap's.
#[tokio::test]
async fn an_account_at_its_cap_is_skipped_and_all_capped_stop_on_the_cap() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let pace = clock();
    let now = pace.now_ms() as i64;
    let (rotation, s) = rotation(&dir, pace).await;
    let reading = |used: f64| vec![QuotaWindowInput { label: "5H".into(), used_pct: Some(used), reset_at: Some(now + 600_000), ..QuotaWindowInput::default() }];
    s.change(PROVIDER, AccountChange { usage_cap: Some((ID_A.into(), Some(80))), ..AccountChange::default() }).await.unwrap();
    s.record_usage(PROVIDER, ID_A, reading(85.0)).await.unwrap();
    s.record_usage(PROVIDER, ID_B, reading(10.0)).await.unwrap();
    let script = Script::new(vec![(ID_B, vec![Ok("answer")])]);
    assert_eq!(rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap(), "answer@22/22");
    assert_eq!(script.calls(), [ID_B], "the capped account is not tried");

    s.change(PROVIDER, AccountChange { usage_cap: Some((ID_B.into(), Some(90))), ..AccountChange::default() }).await.unwrap();
    s.record_usage(PROVIDER, ID_B, reading(95.0)).await.unwrap();
    let err = rotation.pool_send(PROVIDER, &ctx(), &Script::new(vec![])).await.unwrap_err();
    let proof = err.quota_exhausted.expect("quota proof");
    assert_eq!(proof.hold, Some(mixdog_core_api::domain::provider::QuotaHold::Cap { percent: 80 }));
    assert_eq!(proof.reset_at, Some(now + 600_000));
}

/// A pinned account at the provider's limit stops its route as the pinned account's limit, though a sibling has room.
#[tokio::test]
async fn a_pinned_accounts_limit_stops_the_route_as_the_pins_own() {
    use mixdog_core_api::domain::provider::QuotaHold;
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (rotation, s) = rotation(&dir, clock()).await;
    // The read-only verdict holds only for an account that is signed in.
    let sign_in = serde_json::json!({ "access_token": "tok-b", "refresh_token": "ref-b" });
    s.credential_file(PROVIDER, ID_B).unwrap().save(&sign_in).await.unwrap();
    let script = Script::new(vec![(ID_B, vec![Err(refusal(ErrorKind::QuotaExhausted, 429))])]);
    let err = rotation.pool_send(PROVIDER, &pinned(ID_B), &script).await.unwrap_err();
    assert_eq!(err.quota_exhausted.and_then(|proof| proof.hold), Some(QuotaHold::PinnedLimit));
    assert_eq!(rotation.quota_exhaustion_info(PROVIDER, &pinned(ID_B)).await.and_then(|info| info.hold), Some(QuotaHold::PinnedLimit));
    assert_eq!(rotation.quota_exhaustion_info(PROVIDER, &ctx()).await, None, "unpinned, the sibling with room serves");
}

/// A probe whose fresh reading of A shows `used` percent of its window.
struct ReadsA {
    store: AccountStore,
    used: f64,
    reset_at: i64,
}

#[async_trait]
impl UsageProbe for ReadsA {
    async fn measure(&self, provider: &str, account_id: &str, _force: bool) {
        if account_id == ID_A {
            let window = QuotaWindowInput { label: "5H".into(), used_pct: Some(self.used), reset_at: Some(self.reset_at), ..QuotaWindowInput::default() };
            self.store.record_usage(provider, account_id, vec![window]).await.unwrap();
        }
    }
}

/// A plain 429 whose fresh reading first shows the cap crossed is the cap's hold, not the provider's refusal: the send
/// moves on, and no block outlives a raised cap.
#[tokio::test]
async fn a_rate_limit_that_reveals_a_crossed_cap_holds_on_the_cap_and_keeps_no_block() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let pace = clock();
    let now = pace.now_ms() as i64;
    let s = store(&dir);
    s.register(PROVIDER, ID_A, "A", false).await.unwrap();
    s.register(PROVIDER, ID_B, "B", false).await.unwrap();
    s.change(PROVIDER, AccountChange { usage_cap: Some((ID_A.into(), Some(80))), ..AccountChange::default() }).await.unwrap();
    let rotation = AccountRotation::new(s.clone(), Arc::new(ReadsA { store: s.clone(), used: 85.0, reset_at: now + 600_000 }), pace);
    let script = Script::new(vec![(ID_A, vec![Err(refusal(ErrorKind::RateLimited, 429))]), (ID_B, vec![Ok("answer")])]);
    assert_eq!(rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap(), "answer@22/22");
    assert!(s.pool(PROVIDER).await.unwrap().account(ID_A).unwrap().blocks().is_empty(), "the cap holds A, no refusal block");
    s.change(PROVIDER, AccountChange { usage_cap: Some((ID_A.into(), None)), ..AccountChange::default() }).await.unwrap();
    let a = s.pool(PROVIDER).await.unwrap().account(ID_A).unwrap().clone();
    assert!(!policy::account_exhausted(&a, now, "grok-4", false), "raising the cap frees A at once");
}

#[tokio::test]
async fn every_account_spent_proves_quota_exhaustion_with_the_last_error() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (rotation, _) = rotation(&dir, clock()).await;
    let script = Script::new(vec![(ID_A, vec![Err(refusal(ErrorKind::QuotaExhausted, 429))]), (ID_B, vec![Err(refusal(ErrorKind::Billing, 402))])]);
    let err = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
    assert!(matches!(&err.cause, Cause::Provider(e) if e.kind == ErrorKind::Billing));
    let proof = err.quota_exhausted.expect("quota proof");
    assert_eq!((proof.provider.as_str(), proof.model.as_str()), (PROVIDER, "grok-4"));
}

#[tokio::test]
async fn refusals_that_are_not_about_usage_or_auth_never_block_or_rotate() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (rotation, s) = rotation(&dir, clock()).await;
    // The meters of this account show no spent window: a long advised wait alone is not the quota.
    let mut long_wait = refusal(ErrorKind::RateLimited, 429);
    long_wait.error.retry_after = Some(std::time::Duration::from_secs(600));
    for failed in [refusal(ErrorKind::Overloaded, 529), refusal(ErrorKind::Policy, 403), refusal(ErrorKind::InvalidRequest, 400), long_wait] {
        let script = Script::new(vec![(ID_A, vec![Err(failed)])]);
        let err = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
        assert!(matches!(err.cause, Cause::Provider(_)) && err.quota_exhausted.is_none());
        assert_eq!(script.calls(), [ID_A]);
    }
    assert!(s.pool(PROVIDER).await.unwrap().accounts.iter().all(|a| a.blocks().is_empty()));
}

#[tokio::test]
async fn automatic_pool_rotates_on_401_and_403_auth_entitlement_failures() {
    mixdog_rt::testing::tokens();
    let mut expired = refusal(ErrorKind::Auth, 401);
    expired.error.reauth_required = true;
    let mut service_blocked = refusal(ErrorKind::Permission, 403);
    service_blocked.error.code = Some("api_key_service_blocked".into());
    let mut model_blocked = refusal(ErrorKind::Permission, 403);
    model_blocked.error.code = Some("MODEL_BLOCKED".into());
    let mut entitlement = refusal(ErrorKind::Entitlement, 403);
    entitlement.error.code = Some("usage_not_included".into());
    let cases = [
        ("401-reauth", Policy::Limit, expired, true),
        ("403-api-key-service-blocked", Policy::Limit, service_blocked, true),
        ("403-model-blocked", Policy::Limit, model_blocked, false),
        ("403-entitlement", Policy::Headroom, entitlement, false),
        ("403-quota-status", Policy::Limit, refusal(ErrorKind::QuotaExhausted, 403), false),
    ];
    for (case, pool_policy, failed, account_wide) in cases {
        let dir = tempfile::tempdir().unwrap();
        let pace = clock();
        let (rotation, s) = rotation(&dir, pace.clone()).await;
        s.change(PROVIDER, AccountChange { policy: Some(pool_policy), ..AccountChange::default() }).await.unwrap();

        let script = Script::new(vec![(ID_A, vec![Err(failed)]), (ID_B, vec![Ok("answer")])]);
        let got = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap();
        assert_eq!(got, "answer@22/22", "{case}: healthy sibling must serve the same model");
        assert_eq!(script.calls(), [ID_A, ID_B], "{case}: must rotate from failing A to healthy B");

        let pool = s.pool(PROVIDER).await.unwrap();
        let a = pool.account(ID_A).unwrap();
        assert_eq!(a.blocked_quota, None, "{case}: auth/entitlement failure is not quota evidence");
        assert_eq!(a.blocked_limit.as_deref(), Some(policy::AUTH_BLOCK_LIMIT), "{case}: auth block recorded");
        assert_eq!(a.blocked_model.as_deref(), (!account_wide).then_some("grok-4"), "{case}: block scope");
        let expected_selected = if account_wide { ID_B } else { ID_A };
        assert_eq!(pool.selected_id.as_deref(), Some(expected_selected), "{case}: account-wide commits B, model-scoped keeps A");

        // A usage reading showing plenty of quota room must NOT lift the auth block.
        let room = QuotaWindowInput { label: "7D".into(), used_pct: Some(10.0), reset_at: Some(1_900_000_000_000), ..QuotaWindowInput::default() };
        s.record_usage(PROVIDER, ID_A, vec![room]).await.unwrap();
        let after_usage = s.pool(PROVIDER).await.unwrap();
        assert!(policy::account_auth_blocked(after_usage.account(ID_A).unwrap(), pace.now_ms() as i64, "grok-4"), "{case}: auth block survives usage refresh");

        let stages = script.stages.lock().unwrap();
        assert!(stages.iter().any(|st| matches!(st, Stage::Reconnecting { message, .. } if message.starts_with("Authentication failed"))), "{case}");
        let changed = stages.iter().any(|st| matches!(st, Stage::AccountChanged { account_id, .. } if account_id == ID_B));
        assert_eq!(changed, account_wide, "{case}: AccountChanged only for account-wide failover");
    }
}

#[tokio::test]
async fn request_specific_or_generic_403_permission_does_not_rotate_or_block_accounts() {
    mixdog_rt::testing::tokens();
    for code in [
        None,
        Some("permission_error"),
        Some("permission_denied"),
        Some("forbidden"),
        Some("GITHUB_MULTIPLE_OWNERS"),
        Some("GITHUB_USER_NO_ACCESS"),
        Some("GITHUB_APP_NO_ACCESS"),
        Some("UNSUPPORTED_REGION"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (rotation, s) = rotation(&dir, clock()).await;
        let mut failed = refusal(ErrorKind::Permission, 403);
        failed.error.code = code.map(str::to_owned);
        let script = Script::new(vec![(ID_A, vec![Err(failed)]), (ID_B, vec![Ok("should-not-run")])]);

        let err = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
        assert!(matches!(&err.cause, Cause::Provider(e) if e.kind == ErrorKind::Permission && e.code.as_deref() == code), "{code:?}");
        assert!(err.quota_exhausted.is_none(), "{code:?}");
        assert_eq!(script.calls(), [ID_A], "{code:?}: generic/request-specific 403 must not rotate");
        assert!(s.pool(PROVIDER).await.unwrap().accounts.iter().all(|a| a.blocks().is_empty()), "{code:?}: must not block any account");
    }
}

#[tokio::test]
async fn model_scoped_403_does_not_permanently_move_unrelated_models_off_selected_account() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (rotation, s) = rotation(&dir, clock()).await;
    let mut denied = refusal(ErrorKind::Permission, 403);
    denied.error.code = Some("MODEL_BLOCKED".into());
    let first = Script::new(vec![(ID_A, vec![Err(denied)]), (ID_B, vec![Ok("from-b")])]);
    assert_eq!(rotation.pool_send(PROVIDER, &ctx(), &first).await.unwrap(), "from-b@22/22");
    assert_eq!(first.calls(), [ID_A, ID_B]);
    assert_eq!(s.pool(PROVIDER).await.unwrap().selected_id.as_deref(), Some(ID_A), "selected account remains A");

    // Unrelated model stays on A without touching B.
    let mut other_model = ctx();
    other_model.model = "grok-3".into();
    let second = Script::new(vec![(ID_A, vec![Ok("from-a")])]);
    assert_eq!(rotation.pool_send(PROVIDER, &other_model, &second).await.unwrap(), "from-a@11/11");
    assert_eq!(second.calls(), [ID_A]);

    // Blocked model continues routing to B while still leaving A selected for other models.
    let third = Script::new(vec![(ID_B, vec![Ok("still-b")])]);
    assert_eq!(rotation.pool_send(PROVIDER, &ctx(), &third).await.unwrap(), "still-b@22/22");
    assert_eq!(third.calls(), [ID_B]);
    assert_eq!(s.pool(PROVIDER).await.unwrap().selected_id.as_deref(), Some(ID_A));
}

#[tokio::test]
async fn account_wide_403_api_key_service_blocked_blocks_account_across_all_models() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let pace = clock();
    let (rotation, s) = rotation(&dir, pace.clone()).await;
    let mut blocked = refusal(ErrorKind::Permission, 403);
    blocked.error.code = Some("api_key_service_blocked".into());
    let first = Script::new(vec![(ID_A, vec![Err(blocked)]), (ID_B, vec![Ok("from-b")])]);
    assert_eq!(rotation.pool_send(PROVIDER, &ctx(), &first).await.unwrap(), "from-b@22/22");
    assert_eq!(first.calls(), [ID_A, ID_B]);

    let pool = s.pool(PROVIDER).await.unwrap();
    let a = pool.account(ID_A).unwrap();
    let now = pace.now_ms() as i64;
    assert_eq!(a.blocked_model, None, "account-wide 403 must not scope to a single model");
    assert!(policy::account_wide_auth_blocked(a, now));
    assert!(policy::account_exhausted(a, now, "grok-3", true), "disabled account must be blocked for unrelated models too");
    assert_eq!(pool.selected_id.as_deref(), Some(ID_B), "account-wide block commits healthy sibling B");

    // Sending an unrelated model while A is selected manually? Even if A is checked, B serves directly.
    let mut other_model = ctx();
    other_model.model = "grok-3".into();
    let second = Script::new(vec![(ID_B, vec![Ok("b-other")])]);
    assert_eq!(rotation.pool_send(PROVIDER, &other_model, &second).await.unwrap(), "b-other@22/22");
    assert_eq!(second.calls(), [ID_B]);
}

#[tokio::test]
async fn manual_policy_never_rotates_or_blocks_on_401_or_403() {
    mixdog_rt::testing::tokens();
    let mut expired = refusal(ErrorKind::Auth, 401);
    expired.error.reauth_required = true;
    let mut service_blocked = refusal(ErrorKind::Permission, 403);
    service_blocked.error.code = Some("api_key_service_blocked".into());
    let mut model_blocked = refusal(ErrorKind::Permission, 403);
    model_blocked.error.code = Some("MODEL_BLOCKED".into());
    for failed in [expired, service_blocked, model_blocked, refusal(ErrorKind::Entitlement, 403), refusal(ErrorKind::QuotaExhausted, 403)] {
        let dir = tempfile::tempdir().unwrap();
        let pace = clock();
        let (rotation, s) = rotation(&dir, pace.clone()).await;
        s.change(PROVIDER, AccountChange { policy: Some(Policy::Manual), ..AccountChange::default() }).await.unwrap();

        let expected_kind = failed.error.kind;
        let expected_status = failed.error.status;
        let expected_reauth = failed.error.reauth_required;
        let mut script = Script::new(vec![(ID_A, vec![Err(failed)]), (ID_B, vec![Ok("should-not-run")])]);
        script.cooldown = Some(CooldownPolicy { wait_for_cooldown_ms: Some(300_000), ..CooldownPolicy::default() });

        let err = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
        assert!(matches!(&err.cause, Cause::Provider(e) if e.kind == expected_kind && e.status == expected_status && e.reauth_required == expected_reauth));
        assert!(err.quota_exhausted.is_none());
        assert_eq!(script.calls(), [ID_A], "manual policy must stay strictly pinned to A");
        assert!(pace.waits.lock().unwrap().is_empty(), "manual auth failure must never sleep/wait");
        assert!(s.pool(PROVIDER).await.unwrap().account(ID_A).unwrap().blocks().is_empty(), "manual auth failure must not lock out A");
    }
}

#[tokio::test]
async fn all_automatic_pool_accounts_failing_auth_terminates_after_trying_each_once() {
    mixdog_rt::testing::tokens();
    const ID_C: &str = "33333333-3333-4333-8333-333333333333";
    let dir = tempfile::tempdir().unwrap();
    let pace = clock();
    let (rotation, s) = rotation(&dir, pace.clone()).await;
    s.register(PROVIDER, ID_C, "C", false).await.unwrap();

    let mut expired_a = refusal(ErrorKind::Auth, 401);
    expired_a.error.reauth_required = true;
    let mut expired_b = refusal(ErrorKind::Auth, 401);
    expired_b.error.reauth_required = true;
    let mut expired_c = refusal(ErrorKind::Auth, 401);
    expired_c.error.reauth_required = true;
    let mut script = Script::new(vec![(ID_A, vec![Err(expired_a)]), (ID_B, vec![Err(expired_b)]), (ID_C, vec![Err(expired_c)])]);
    // Even with a wait policy enabled (e.g. Antigravity), auth failures must never wait or loop.
    script.cooldown = Some(CooldownPolicy { rotate_on_rate_limit: true, wait_for_cooldown_ms: Some(300_000), ..CooldownPolicy::default() });

    let err = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
    assert_eq!(script.calls(), [ID_A, ID_B, ID_C], "each eligible account is tried exactly once");
    assert!(pace.waits.lock().unwrap().is_empty(), "must not sleep waiting on auth failures");
    assert!(matches!(&err.cause, Cause::Provider(e) if e.kind == ErrorKind::Auth && e.status == Some(401) && e.reauth_required));
    assert!(err.quota_exhausted.is_none(), "auth failure must not be misreported as quota exhaustion");

    // Follow-up send while all accounts remain account-wide auth-cooled must surface Auth with reauth_required without looping.
    let second = Script::new(vec![]);
    let err2 = rotation.pool_send(PROVIDER, &ctx(), &second).await.unwrap_err();
    assert!(second.calls().is_empty());
    assert!(matches!(&err2.cause, Cause::Provider(e) if e.kind == ErrorKind::Auth && e.reauth_required));
    assert!(err2.quota_exhausted.is_none());
}

#[tokio::test]
async fn mixed_model_entitlement_block_and_quota_exhausted_sibling_never_sets_reauth_required() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let pace = clock();
    let now = pace.now_ms() as i64;
    let reset_at = now + 3_600_000;
    let (rot, s) = rotation(&dir, pace).await;

    // Account B has a full usage window; Account A only lacks entitlement for grok-4.
    let full = QuotaWindowInput { label: "7D".into(), used_pct: Some(100.0), reset_at: Some(reset_at), ..QuotaWindowInput::default() };
    s.record_usage(PROVIDER, ID_B, vec![full]).await.unwrap();

    let mut model_denied = refusal(ErrorKind::Permission, 403);
    model_denied.error.code = Some("MODEL_BLOCKED".into());
    let first = Script::new(vec![(ID_A, vec![Err(model_denied)])]);
    let err1 = rot.pool_send(PROVIDER, &ctx(), &first).await.unwrap_err();
    assert_eq!(first.calls(), [ID_A]);
    assert!(matches!(&err1.cause, Cause::Provider(e) if e.kind == ErrorKind::Permission && !e.reauth_required));

    // Follow-up send while A is model-entitlement blocked and B is usage-window exhausted
    // must NOT falsely claim reauth_required.
    let second = Script::new(vec![]);
    let err2 = rot.pool_send(PROVIDER, &ctx(), &second).await.unwrap_err();
    assert!(second.calls().is_empty());
    assert!(
        !matches!(&err2.cause, Cause::Provider(e) if e.reauth_required || e.kind == ErrorKind::Auth),
        "mixed entitlement + quota exhaustion must never set reauth_required: {:?}",
        err2.cause
    );
    assert!(matches!(err2.cause, Cause::AccountsExhausted { .. }));
    assert_eq!(err2.quota_exhausted.expect("quota proof from B").reset_at, Some(reset_at));

    // Also verify all-model-entitlement-blocked (A 401 + B model-only 403) does NOT set reauth_required on follow-up.
    let dir2 = tempfile::tempdir().unwrap();
    let (rotation2, _) = rotation(&dir2, clock()).await;
    let mut expired_a = refusal(ErrorKind::Auth, 401);
    expired_a.error.reauth_required = true;
    let mut denied_b = refusal(ErrorKind::Permission, 403);
    denied_b.error.code = Some("PRO_USER_ONLY".into());
    let turn1 = Script::new(vec![(ID_A, vec![Err(expired_a)]), (ID_B, vec![Err(denied_b)])]);
    let _ = rotation2.pool_send(PROVIDER, &ctx(), &turn1).await.unwrap_err();
    let turn2 = Script::new(vec![]);
    let err3 = rotation2.pool_send(PROVIDER, &ctx(), &turn2).await.unwrap_err();
    assert!(matches!(&err3.cause, Cause::Provider(e) if e.kind == ErrorKind::Permission && !e.reauth_required));
    assert!(err3.quota_exhausted.is_none());
}

/// A refusal whose claim names no meter, surfaced without a roster-wide proof, still says which models it holds.
#[tokio::test]
async fn a_quota_refusal_naming_no_meter_reports_the_refused_models_own_limit() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let pace = clock();
    let now = pace.now_ms() as i64;
    let (rot, s) = rotation(&dir, pace.clone()).await;
    let own = QuotaWindowInput { label: "7D Grok".into(), used_pct: Some(99.0), reset_at: Some(now + 3_600_000), ..QuotaWindowInput::default() };
    let s = s.with_clock(pace);
    s.record_usage(PROVIDER, ID_A, vec![own]).await.unwrap();
    s.block(PROVIDER, ID_B, now + 300_000, "grok-4", BlockOptions { limit: policy::AUTH_BLOCK_LIMIT.into(), ..BlockOptions::default() }).await.unwrap();
    let mut spent = refusal(ErrorKind::QuotaExhausted, 429);
    spent.error.quota_limit = Some("seven_day_overage_included".into());
    let script = Script::new(vec![(ID_A, vec![Err(spent)])]);
    let err = rot.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
    assert_eq!(script.calls(), [ID_A]);
    assert!(err.quota_exhausted.is_none(), "the other account is not quota-spent: {:?}", err.cause);
    let Cause::Provider(error) = &err.cause else { panic!("{:?}", err.cause) };
    let scope = error.quota_limit_scope.as_ref().expect("a stated scope");
    assert!(policy::scope_covers(scope, "grok-4") && !policy::scope_covers(scope, "other-9"), "{scope:?}");
}

/// A quota block is not a cooldown: auth-blocked plus quota-spent reports exhaustion, a rate-limit block still cools.
#[tokio::test]
async fn a_quota_block_beside_an_auth_block_reports_exhaustion_not_a_cooldown() {
    mixdog_rt::testing::tokens();
    for quota in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let pace = clock();
        let now = pace.now_ms() as i64;
        let (rot, s) = rotation(&dir, pace.clone()).await;
        let s = s.with_clock(pace);
        s.block(PROVIDER, ID_A, now + 300_000, "grok-4", BlockOptions { limit: policy::AUTH_BLOCK_LIMIT.into(), ..BlockOptions::default() }).await.unwrap();
        s.block(PROVIDER, ID_B, now + 3_600_000, "", BlockOptions { quota, server_scheduled: quota, ..BlockOptions::default() }).await.unwrap();
        let script = Script::new(vec![]);
        let err = rot.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
        assert!(script.calls().is_empty());
        if quota {
            assert!(matches!(err.cause, Cause::AccountsExhausted { .. }), "{:?}", err.cause);
            assert!(err.quota_exhausted.is_some());
        } else {
            assert!(matches!(err.cause, Cause::CoolingDown { retry_after_ms: Some(_) }), "{:?}", err.cause);
            assert!(err.quota_exhausted.is_none());
        }
    }
}

#[tokio::test]
async fn mixed_roster_reauth_required_is_false_regardless_of_attempt_order() {
    mixdog_rt::testing::tokens();

    // Order 1 (live): A fails with MODEL_BLOCKED (model-only), rotates to B, B fails with 401 (reauth_required = true).
    // A is still signed in for other models, so the aggregate pool error must NOT set reauth_required = true.
    let dir1 = tempfile::tempdir().unwrap();
    let (rot1, _) = rotation(&dir1, clock()).await;
    let mut model_blocked_a = refusal(ErrorKind::Permission, 403);
    model_blocked_a.error.code = Some("MODEL_BLOCKED".into());
    let mut expired_b = refusal(ErrorKind::Auth, 401);
    expired_b.error.reauth_required = true;
    let live = Script::new(vec![(ID_A, vec![Err(model_blocked_a)]), (ID_B, vec![Err(expired_b.clone())])]);
    let err1 = rot1.pool_send(PROVIDER, &ctx(), &live).await.unwrap_err();
    assert_eq!(live.calls(), [ID_A, ID_B]);
    assert!(
        matches!(&err1.cause, Cause::Provider(e) if !e.reauth_required),
        "live A MODEL_BLOCKED -> B 401 must not surface reauth_required = true: {:?}",
        err1.cause
    );
    assert!(err1.quota_exhausted.is_none());

    // Order 2 (pre-blocked): A is already model-blocked before the send; send tries B, B fails with 401 (reauth_required = true).
    // Even though only B was attempted in this send, A is still signed in, so reauth_required must be false.
    let dir2 = tempfile::tempdir().unwrap();
    let pace2 = clock();
    let now2 = pace2.now_ms() as i64;
    let (rot2, s2) = rotation(&dir2, pace2.clone()).await;
    s2.with_clock(pace2)
        .block(PROVIDER, ID_A, now2 + 300_000, "grok-4", BlockOptions { limit: policy::AUTH_BLOCK_LIMIT.into(), ..BlockOptions::default() })
        .await
        .unwrap();
    let pre_blocked = Script::new(vec![(ID_B, vec![Err(expired_b.clone())])]);
    let err2 = rot2.pool_send(PROVIDER, &ctx(), &pre_blocked).await.unwrap_err();
    assert_eq!(pre_blocked.calls(), [ID_B]);
    assert!(
        matches!(&err2.cause, Cause::Provider(e) if !e.reauth_required),
        "pre-blocked A -> B 401 must not surface reauth_required = true: {:?}",
        err2.cause
    );
    assert!(err2.quota_exhausted.is_none());

    // Order 3 (pre-exhausted): A is usage-window exhausted before the send; send tries B, B fails with 401 (reauth_required = true).
    let dir3 = tempfile::tempdir().unwrap();
    let pace3 = clock();
    let now3 = pace3.now_ms() as i64;
    let (rot3, s3) = rotation(&dir3, pace3.clone()).await;
    let full = QuotaWindowInput { label: "7D".into(), used_pct: Some(100.0), reset_at: Some(now3 + 3_600_000), ..QuotaWindowInput::default() };
    s3.with_clock(pace3).record_usage(PROVIDER, ID_A, vec![full]).await.unwrap();
    let pre_exhausted = Script::new(vec![(ID_B, vec![Err(expired_b)])]);
    let err3 = rot3.pool_send(PROVIDER, &ctx(), &pre_exhausted).await.unwrap_err();
    assert_eq!(pre_exhausted.calls(), [ID_B]);
    assert!(
        matches!(&err3.cause, Cause::Provider(e) if !e.reauth_required),
        "usage-exhausted A -> B 401 must not surface reauth_required = true: {:?}",
        err3.cause
    );
    assert!(err3.quota_exhausted.is_none());
}

#[tokio::test]
async fn all_wide_auth_reauth_required_is_true_regardless_of_attempt_order() {
    mixdog_rt::testing::tokens();

    let mut expired_401 = refusal(ErrorKind::Auth, 401);
    expired_401.error.reauth_required = true;
    let mut blocked_403 = refusal(ErrorKind::Permission, 403);
    blocked_403.error.code = Some("api_key_service_blocked".into());
    blocked_403.error.reauth_required = false;

    // Order 1: A fails with 401 (reauth_required = true), rotates to B, B fails with 403 api_key_service_blocked (reauth_required = false).
    let dir1 = tempfile::tempdir().unwrap();
    let (rot1, _) = rotation(&dir1, clock()).await;
    let s1 = Script::new(vec![(ID_A, vec![Err(expired_401.clone())]), (ID_B, vec![Err(blocked_403.clone())])]);
    let err1 = rot1.pool_send(PROVIDER, &ctx(), &s1).await.unwrap_err();
    assert_eq!(s1.calls(), [ID_A, ID_B]);
    assert!(
        matches!(&err1.cause, Cause::Provider(e) if e.reauth_required),
        "A(401) -> B(api_key_service_blocked) must set reauth_required = true: {:?}",
        err1.cause
    );
    let follow1 = Script::new(vec![]);
    let err1_follow = rot1.pool_send(PROVIDER, &ctx(), &follow1).await.unwrap_err();
    assert!(follow1.calls().is_empty());
    assert!(
        matches!(&err1_follow.cause, Cause::Provider(e) if e.reauth_required),
        "follow-up send after A(401) -> B(api_key_service_blocked) must match reauth_required = true: {:?}",
        err1_follow.cause
    );

    // Order 2: A fails with 403 api_key_service_blocked (reauth_required = false), rotates to B, B fails with 401 (reauth_required = true).
    let dir2 = tempfile::tempdir().unwrap();
    let (rot2, _) = rotation(&dir2, clock()).await;
    let s2 = Script::new(vec![(ID_A, vec![Err(blocked_403)]), (ID_B, vec![Err(expired_401)])]);
    let err2 = rot2.pool_send(PROVIDER, &ctx(), &s2).await.unwrap_err();
    assert_eq!(s2.calls(), [ID_A, ID_B]);
    assert!(
        matches!(&err2.cause, Cause::Provider(e) if e.reauth_required),
        "A(api_key_service_blocked) -> B(401) must set reauth_required = true: {:?}",
        err2.cause
    );
    let follow2 = Script::new(vec![]);
    let err2_follow = rot2.pool_send(PROVIDER, &ctx(), &follow2).await.unwrap_err();
    assert!(follow2.calls().is_empty());
    assert!(
        matches!(&err2_follow.cause, Cause::Provider(e) if e.reauth_required),
        "follow-up send after A(api_key_service_blocked) -> B(401) must match reauth_required = true: {:?}",
        err2_follow.cause
    );
}

#[tokio::test]
async fn auth_failure_after_visible_output_never_rotates() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (rotation, _) = rotation(&dir, clock()).await;
    let mut failed = refusal(ErrorKind::Auth, 401);
    failed.emitted = true;
    let script = Script::new(vec![(ID_A, vec![Err(failed)]), (ID_B, vec![Ok("should-not-run")])]);
    let err = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
    assert!(matches!(&err.cause, Cause::Provider(e) if e.kind == ErrorKind::Auth));
    assert_eq!(script.calls(), [ID_A], "must not replay after visible output");
}

#[tokio::test]
async fn manual_policy_serves_the_selected_account_only() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (rotation, s) = rotation(&dir, clock()).await;
    s.change(PROVIDER, AccountChange { policy: Some(Policy::Manual), ..AccountChange::default() }).await.unwrap();
    let script = Script::new(vec![(ID_A, vec![Err(refusal(ErrorKind::QuotaExhausted, 429))])]);
    let err = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
    assert!(err.quota_exhausted.is_some());
    assert_eq!(script.calls(), [ID_A], "B is never tried");
}

/// A manual clock: the stored cooldown and the wait read it, and the wait
/// moves it, so the cooldown ends exactly when the wait does, with no real time.
#[tokio::test]
async fn a_cooldown_only_roster_waits_within_the_policy_bound_then_retries() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.register(PROVIDER, ID_A, "A", false).await.unwrap();
    let pace = clock();
    let rotation = AccountRotation::new(s, Arc::new(NoProbe), pace.clone());
    let started = pace.now_ms();
    let mut script = Script::new(vec![(ID_A, vec![Err(refusal(ErrorKind::RateLimited, 429)), Ok("late")])]);
    script.cooldown =
        Some(CooldownPolicy { rotate_on_rate_limit: true, rate_limited_ms: Some(40), wait_for_cooldown_ms: Some(10_000), ..CooldownPolicy::default() });
    assert_eq!(rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap(), "late@11/11");
    assert_eq!(script.calls(), [ID_A, ID_A]);
    let waits: Vec<i64> =
        script.stages.lock().unwrap().iter().filter_map(|s| if let Stage::Reconnecting { wait_ms: Some(w), .. } = s { Some(*w) } else { None }).collect();
    assert_eq!(waits, [40], "waited once, for the cooldown");
    let told: Vec<Option<i64>> =
        script.stages.lock().unwrap().iter().filter_map(|s| if let Stage::Reconnecting { retry_at, .. } = s { Some(*retry_at) } else { None }).collect();
    assert_eq!(told[1..], [Some(started as i64 + 40), Some(0)], "the wait's end is told, and that it is over");
    assert_eq!(pace.now_ms() - started, 40);
    assert_eq!(*pace.waits.lock().unwrap(), [std::time::Duration::from_millis(40)]);
}

/// The Antigravity CLI repeats a 429 for over two minutes before it reports it, longer than the account's cooldown: the
/// send tries each account once and tells the rate limit, instead of going round until a watchdog ends the run.
#[tokio::test]
async fn a_rate_limit_the_attempt_itself_waited_out_ends_the_send_after_each_account_once() {
    mixdog_rt::testing::tokens();
    for policy in [Policy::Limit, Policy::Headroom, Policy::Manual] {
        let dir = tempfile::tempdir().unwrap();
        let pace = clock();
        let (rotation, s) = rotation(&dir, pace.clone()).await;
        s.change(PROVIDER, AccountChange { policy: Some(policy), ..AccountChange::default() }).await.unwrap();
        let mut script = Script::new(vec![
            (ID_A, vec![Err(refusal(ErrorKind::RateLimited, 429)), Ok("never asked")]),
            (ID_B, vec![Err(refusal(ErrorKind::RateLimited, 429)), Ok("never asked")]),
        ]);
        script.cooldown = Some(CooldownPolicy {
            rotate_on_rate_limit: true,
            rate_limited_ms: Some(30_000),
            wait_for_cooldown_ms: Some(300_000),
            ..CooldownPolicy::default()
        });
        script.attempt = Some((pace.clone(), 141_000));
        let error = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
        let tried: &[&str] = if policy == Policy::Manual { &[ID_A] } else { &[ID_A, ID_B] };
        assert_eq!(script.calls(), tried, "{policy:?}");
        assert!(matches!(&error.cause, Cause::Provider(e) if e.kind == ErrorKind::RateLimited && e.should_retry == Some(false)), "{policy:?}: {error:?}");
        assert!(pace.waits.lock().unwrap().is_empty(), "{policy:?}: nothing is left to wait for");
    }
}

/// A probe that takes its time.
struct SlowProbe(Arc<FakePace>, u64);

#[async_trait]
impl UsageProbe for SlowProbe {
    async fn measure(&self, _: &str, _: &str, _: bool) {
        self.0.now.fetch_add(self.1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The reading taken to judge a refusal is no part of the attempt: a quick 429 is still waited out and sent again.
#[tokio::test]
async fn a_quick_rate_limit_is_waited_out_however_long_its_reading_took() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.register(PROVIDER, ID_A, "A", false).await.unwrap();
    let pace = clock();
    let rotation = AccountRotation::new(s, Arc::new(SlowProbe(pace.clone(), 20_000)), pace.clone());
    let mut script = Script::new(vec![(ID_A, vec![Err(refusal(ErrorKind::RateLimited, 429)), Ok("late")])]);
    script.cooldown =
        Some(CooldownPolicy { rotate_on_rate_limit: true, rate_limited_ms: Some(30_000), wait_for_cooldown_ms: Some(300_000), ..CooldownPolicy::default() });
    script.attempt = Some((pace, 400));
    assert_eq!(rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap(), "late@11/11");
}

#[tokio::test]
async fn output_already_emitted_is_never_re_sent_to_another_account() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (rotation, _) = rotation(&dir, clock()).await;
    let mut failed = refusal(ErrorKind::QuotaExhausted, 429);
    failed.emitted = true;
    let script = Script::new(vec![(ID_A, vec![Err(failed)])]);
    let err = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
    assert!(matches!(err.cause, Cause::Provider(_)));
    assert_eq!(script.calls(), [ID_A]);
}

fn implicit_reading(used_pct: f64, reset_at: Option<i64>, checked_at: i64) -> Account {
    let window = Window { label: "7D".into(), used_pct: Some(used_pct), reset_at, ..Window::default() };
    Account { usage: Some(Usage { windows: vec![window], checked_at }), ..Account::new("default") }
}

/// A provider with no roster is refused before the wire only on a reading that proves its window spent now; a stale
/// reading with no reset, a reading whose reset has passed and a recovered one all leave the send to go out.
#[tokio::test]
async fn a_provider_without_a_roster_is_refused_only_on_a_proven_spent_plan_window() {
    mixdog_rt::testing::tokens();
    let now = 1_800_000_000_000;
    let dir = tempfile::tempdir().unwrap();
    let rotation = AccountRotation::new(store(&dir), Arc::new(NoProbe), clock());

    let mut spent = ctx();
    spent.implicit_plan_usage = Some(implicit_reading(100.0, Some(now + 60_000), now - 1_000));
    let script = Script::new(vec![]);
    let err = rotation.pool_send(PROVIDER, &spent, &script).await.unwrap_err();
    assert_eq!(err.quota_exhausted.expect("quota proof").reset_at, Some(now + 60_000));
    assert!(script.calls().is_empty(), "no wire call for a proven exhaustion");

    for (used, reset, checked) in [(100.0, None, now - 24 * 60 * 60 * 1_000), (100.0, Some(now - 1), now - 1_000), (40.0, Some(now + 60_000), now - 1_000)] {
        let mut ordinary = ctx();
        ordinary.implicit_plan_usage = Some(implicit_reading(used, reset, checked));
        let script = Script::new(vec![("default", vec![Ok("plain")])]);
        assert_eq!(rotation.pool_send(PROVIDER, &ordinary, &script).await.unwrap(), "plain");
    }
}

/// The stored plan meters steer a roster as they do no roster: full meters refuse before the wire; a full percent that
/// states credit remaining does not (the percent is stored as observed); and where the meters were not proven for the
/// destination they steer nothing.
#[tokio::test]
async fn full_plan_meters_refuse_a_roster_only_where_they_apply_and_state_no_credit_left() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (rotation, s) = rotation(&dir, clock()).await;
    let full = |remaining: Option<f64>| QuotaWindowInput {
        label: "7D".into(),
        used_pct: Some(100.0),
        reset_at: Some(1_900_000_000_000),
        remaining,
        ..QuotaWindowInput::default()
    };
    for id in [ID_A, ID_B] {
        s.record_usage(PROVIDER, id, vec![full(None)]).await.unwrap();
    }

    let script = Script::new(vec![]);
    let err = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap_err();
    assert_eq!(err.quota_exhausted.expect("proof").reset_at, Some(1_900_000_000_000));
    assert!(script.calls().is_empty(), "no wire call for proven exhaustion");

    let mut elsewhere = ctx();
    elsewhere.plan_meters_apply = false;
    let script = Script::new(vec![(ID_A, vec![Ok("sent")])]);
    assert!(rotation.pool_send(PROVIDER, &elsewhere, &script).await.unwrap().starts_with("sent"));

    for id in [ID_A, ID_B] {
        s.record_usage(PROVIDER, id, vec![full(Some(2.5))]).await.unwrap();
    }
    let script = Script::new(vec![(ID_A, vec![Ok("sent")])]);
    assert!(rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap().starts_with("sent"));
    let stored = s.pool(PROVIDER).await.unwrap();
    assert_eq!(stored.account(ID_A).unwrap().usage.as_ref().unwrap().windows[0].used_pct, Some(100.0));
}

/// A refusal is classified against the same service as admission: a full plan meter makes a plain 429 quota evidence
/// where the meters describe the destination, and says nothing where they do not. The full meter is the reading the
/// refusal itself takes: one stored before the send would keep the account from being chosen at all.
#[tokio::test]
async fn a_refusal_takes_quota_evidence_from_plan_meters_only_where_they_apply() {
    mixdog_rt::testing::tokens();
    for (applies, evidence) in [(true, Some(true)), (false, None)] {
        let dir = tempfile::tempdir().unwrap();
        let s = store(&dir);
        s.register(PROVIDER, ID_A, "A", false).await.unwrap();
        s.register(PROVIDER, ID_B, "B", false).await.unwrap();
        let probe = Arc::new(FullReading { store: s.clone(), full: ID_A, measured: Mutex::default() });
        let rotation = AccountRotation::new(s.clone(), probe, clock());
        let mut send = ctx();
        send.plan_meters_apply = applies;
        let script = Script::new(vec![(ID_A, vec![Err(refusal(ErrorKind::RateLimited, 429))]), (ID_B, vec![Ok("answer")])]);
        let _ = rotation.pool_send(PROVIDER, &send, &script).await;
        let blocked = s.pool(PROVIDER).await.unwrap();
        assert_eq!(blocked.account(ID_A).unwrap().blocked_quota, evidence, "meters apply: {applies}");
    }
}

/// A probe whose reading of one account shows a full window; it keeps which accounts it was asked to measure.
struct FullReading {
    store: AccountStore,
    full: &'static str,
    measured: Mutex<Vec<String>>,
}

#[async_trait]
impl UsageProbe for FullReading {
    async fn measure(&self, provider: &str, account_id: &str, _force: bool) {
        self.measured.lock().unwrap().push(account_id.to_owned());
        let used_pct = if account_id == self.full { 100.0 } else { 10.0 };
        let window = QuotaWindowInput { label: "7D".into(), used_pct: Some(used_pct), reset_at: Some(1_900_000_000_000), ..QuotaWindowInput::default() };
        self.store.record_usage(provider, account_id, vec![window]).await.unwrap();
    }
}

#[tokio::test]
async fn a_fallback_is_chosen_on_readings_taken_as_the_pool_switches() {
    mixdog_rt::testing::tokens();
    const ID_C: &str = "33333333-3333-4333-8333-333333333333";
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    for (id, label) in [(ID_A, "A"), (ID_B, "B"), (ID_C, "C")] {
        s.register(PROVIDER, id, label, false).await.unwrap();
    }
    let probe = Arc::new(FullReading { store: s.clone(), full: ID_B, measured: Mutex::default() });
    let rotation = AccountRotation::new(s.clone(), probe.clone(), clock());
    let script = Script::new(vec![(ID_A, vec![Err(refusal(ErrorKind::QuotaExhausted, 429))]), (ID_C, vec![Ok("answer")])]);

    let got = rotation.pool_send(PROVIDER, &ctx(), &script).await.unwrap();

    // B was next in the roster, but the reading taken before the switch shows it full: no request is spent on it.
    assert_eq!(script.calls(), [ID_A, ID_C]);
    assert!(got.starts_with("answer@33"));
    let mut measured = probe.measured.lock().unwrap().clone();
    measured.retain(|id| id != ID_A);
    measured.sort();
    assert_eq!(measured, [ID_B, ID_C], "the accounts it could switch to are measured, once");
}

struct CreditReadingProbe {
    store: AccountStore,
    has_credits: Arc<std::sync::atomic::AtomicBool>,
    fail_probe: Arc<std::sync::atomic::AtomicBool>,
    reset_at: i64,
}

#[async_trait]
impl UsageProbe for CreditReadingProbe {
    async fn measure(&self, provider: &str, account_id: &str, force: bool) {
        let _ = self.measure_recorded(provider, account_id, force).await;
    }

    async fn measure_recorded(&self, provider: &str, account_id: &str, _force: bool) -> bool {
        if self.fail_probe.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        let window = QuotaWindowInput {
            label: "7D".into(),
            limit: Some("codex".into()),
            used_pct: Some(100.0),
            reset_at: Some(self.reset_at),
            ..QuotaWindowInput::default()
        };
        let has_credits = self.has_credits.load(std::sync::atomic::Ordering::SeqCst);
        self.store.record_usage_with_credits(provider, account_id, vec![window], Some(has_credits)).await.unwrap();
        true
    }
}

#[tokio::test]
async fn a_wire_quota_refusal_recorded_with_usable_credits_survives_next_turn_refreshes_and_resume_checks() {
    use crate::service::quota_usable::{AccountReading, Measurement, quota_measurement_serves_model};

    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let pace = clock();
    let now = pace.now_ms() as i64;
    let reset_at = now + 18_000_000;
    s.register("openai-oauth", ID_A, "Default", false).await.unwrap();
    s.change("openai-oauth", AccountChange { use_credits: Some(true), ..AccountChange::default() }).await.unwrap();

    let has_credits = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let fail_probe = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let probe = Arc::new(CreditReadingProbe { store: s.clone(), has_credits: has_credits.clone(), fail_probe: fail_probe.clone(), reset_at });
    let rotation = AccountRotation::new(s.clone(), probe.clone(), pace.clone());
    let mut send_ctx = ctx();
    send_ctx.model = "gpt-6.2-astra".into();

    // Turn 1: server returns 429 QuotaExhausted even though readings already show usable credits.
    let mut quota_429 = refusal(ErrorKind::QuotaExhausted, 429);
    quota_429.error.reset_at = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(reset_at as u64));
    let turn1 = Script::new(vec![(ID_A, vec![Err(quota_429)])]);
    let err = rotation.pool_send("openai-oauth", &send_ctx, &turn1).await.unwrap_err();
    assert!(err.quota_exhausted.is_some());
    assert_eq!(turn1.calls(), [ID_A]);
    let row = s.pool("openai-oauth").await.unwrap().account(ID_A).unwrap().clone();
    assert_eq!(row.blocked_with_credits, Some(true));

    // Turn 2: begin_loop resets probe pacing; the next send must not clear the block or hit the wire again.
    rotation.reset_probe_pacing();
    let turn2 = Script::new(vec![]);
    let err = rotation.pool_send("openai-oauth", &send_ctx, &turn2).await.unwrap_err();
    assert!(err.quota_exhausted.is_some());
    assert!(turn2.calls().is_empty(), "a wire refusal taken under usable credits must not be re-sent next turn");

    // Sidebar/statusline refresh with the same credit reading must keep the block.
    probe.measure("openai-oauth", ID_A, true).await;
    let pool = s.pool("openai-oauth").await.unwrap();
    assert!(policy::account_exhausted(pool.account(ID_A).unwrap(), now, "gpt-6.2-astra", true));

    // Quota-resume check must not wake a paused session into the same 429.
    let reading = serde_json::json!({
        "quotaWindows": [{ "label": "7D", "limit": "codex", "usedPct": 100.0, "resetAt": reset_at }],
        "balance": { "source": "openai-codex-credits", "hasCredits": true, "unlimited": false, "remainingCredits": 570.84 }
    });
    assert!(
        !quota_measurement_serves_model(
            &Measurement::Roster { use_credits: true, accounts: vec![AccountReading { id: ID_A, reading: Some(&reading) }], pool: &pool },
            "gpt-6.2-astra",
            now,
        ),
        "quota-resume must stay paused while the server's credit-mode block holds"
    );

    // Manual policy (`auto: false`) with `use_credits: true` must also honor `blocked_with_credits`.
    s.change("openai-oauth", AccountChange { auto: Some(false), ..AccountChange::default() }).await.unwrap();
    let manual_pool = s.pool("openai-oauth").await.unwrap();
    assert!(
        !quota_measurement_serves_model(
            &Measurement::Roster { use_credits: true, accounts: vec![AccountReading { id: ID_A, reading: Some(&reading) }], pool: &manual_pool },
            "gpt-6.2-astra",
            now,
        ),
        "manual policy must not wake paused session into a credit-mode block"
    );
    rotation.reset_probe_pacing();
    let manual_turn = Script::new(vec![]);
    assert!(rotation.pool_send("openai-oauth", &send_ctx, &manual_turn).await.is_err());
    assert!(manual_turn.calls().is_empty());
    s.change("openai-oauth", AccountChange { auto: Some(true), ..AccountChange::default() }).await.unwrap();

    // Contrast 1: if the refusal-time usage probe fails while stale `has_credits = Some(true)` is on disk,
    // `blocked_with_credits` must NOT be stamped so a later credit refill/measurement lifts the block.
    s.clear_quota_state("openai-oauth", ID_A).await.unwrap();
    probe.measure("openai-oauth", ID_A, true).await;
    assert_eq!(s.pool("openai-oauth").await.unwrap().account(ID_A).unwrap().has_credits, Some(true));
    fail_probe.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut unmeasured_429 = refusal(ErrorKind::QuotaExhausted, 429);
    unmeasured_429.error.reset_at = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(reset_at as u64));
    let unmeasured_turn = Script::new(vec![(ID_A, vec![Err(unmeasured_429)])]);
    assert!(rotation.pool_send("openai-oauth", &send_ctx, &unmeasured_turn).await.is_err());
    assert_eq!(
        s.pool("openai-oauth").await.unwrap().account(ID_A).unwrap().blocked_with_credits,
        None,
        "stale pre-refusal has_credits must not stamp blocked_with_credits when refusal probe fails"
    );
    fail_probe.store(false, std::sync::atomic::Ordering::SeqCst);
    rotation.reset_probe_pacing();
    let recovered_after_probe = Script::new(vec![(ID_A, vec![Ok("recovered-after-probe")])]);
    assert!(rotation.pool_send("openai-oauth", &send_ctx, &recovered_after_probe).await.unwrap().starts_with("recovered-after-probe"));

    // Contrast 2: a 429 recorded while credits were NOT usable IS contradicted and lifted once credits become usable.
    s.clear_quota_state("openai-oauth", ID_A).await.unwrap();
    has_credits.store(false, std::sync::atomic::Ordering::SeqCst);
    let mut depleted_429 = refusal(ErrorKind::QuotaExhausted, 429);
    depleted_429.error.reset_at = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(reset_at as u64));
    let turn3 = Script::new(vec![(ID_A, vec![Err(depleted_429)])]);
    assert!(rotation.pool_send("openai-oauth", &send_ctx, &turn3).await.is_err());
    assert_eq!(s.pool("openai-oauth").await.unwrap().account(ID_A).unwrap().blocked_with_credits, None);

    has_credits.store(true, std::sync::atomic::Ordering::SeqCst);
    rotation.reset_probe_pacing();
    let turn4 = Script::new(vec![(ID_A, vec![Ok("recovered")])]);
    assert!(rotation.pool_send("openai-oauth", &send_ctx, &turn4).await.unwrap().starts_with("recovered"));
    assert_eq!(turn4.calls(), [ID_A]);
}

#[tokio::test]
async fn implicit_account_with_credits_still_pre_blocks_non_credit_model_buckets() {
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let pace = clock();
    let now = pace.now_ms() as i64;
    let reset_at = now + 18_000_000;
    s.change("openai-oauth", AccountChange { use_credits: Some(true), ..AccountChange::default() }).await.unwrap();
    let rotation = AccountRotation::new(s, Arc::new(NoProbe), pace);

    let spark_full = super::model::Window {
        label: "7D Spark".into(),
        limit: Some("codex_bengalfox".into()),
        models: Some(vec!["spark".into()]),
        used_pct: Some(100.0),
        reset_at: Some(reset_at),
        ..super::model::Window::default()
    };
    let mut send_ctx = ctx();
    send_ctx.model = "gpt-5-codex-spark".into();
    send_ctx.implicit_plan_usage = Some(Account { usage: Some(super::model::Usage { windows: vec![spark_full], checked_at: now }), ..Account::new("default") });

    let script = Script::new(vec![]);
    let err = rotation.pool_send("openai-oauth", &send_ctx, &script).await.unwrap_err();
    assert!(err.quota_exhausted.is_some());
    assert!(script.calls().is_empty());
}
