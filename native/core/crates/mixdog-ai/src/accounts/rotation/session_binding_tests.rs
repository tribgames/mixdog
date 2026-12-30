use std::collections::HashMap;
use std::collections::VecDeque;

use super::*;
use crate::accounts::AccountChange;
use crate::oauth::CredentialIo;
use crate::oauth::pace::FakePace;

const ID_A: &str = "11111111-1111-4111-8111-111111111111";
const ID_B: &str = "22222222-2222-4222-8222-222222222222";
const PROVIDER: &str = "grok-oauth";

struct Script {
    by_account: Mutex<HashMap<String, VecDeque<Result<&'static str, Failed>>>>,
    stages: Mutex<Vec<Stage>>,
    cooldown: Option<CooldownPolicy>,
    /// While the first account is asked, the user picks the second.
    picks: Option<(AccountStore, &'static str, &'static str)>,
}

impl Script {
    fn new(script: Vec<(&str, Vec<Result<&'static str, Failed>>)>) -> Self {
        Self {
            by_account: Mutex::new(script.into_iter().map(|(id, replies)| (id.to_owned(), replies.into())).collect()),
            stages: Mutex::default(),
            cooldown: None,
            picks: None,
        }
    }

    fn account_changes(&self) -> usize {
        self.stages.lock().unwrap().iter().filter(|stage| matches!(stage, Stage::AccountChanged { .. })).count()
    }
}

#[async_trait]
impl AccountSender<String> for Script {
    fn cooldown_policy(&self, _: &str) -> Option<CooldownPolicy> {
        self.cooldown.clone()
    }

    async fn send(&self, account_id: &str, _scoped: bool) -> Result<String, Failed> {
        if let Some((store, _, picked)) = self.picks.as_ref().filter(|(_, asked, _)| *asked == account_id) {
            store.change(AGY, AccountChange { selected_id: Some((*picked).into()), ..AccountChange::default() }).await.unwrap();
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

struct NoProbe;

#[async_trait]
impl UsageProbe for NoProbe {
    async fn measure(&self, _: &str, _: &str, _: bool) {}
}

async fn headroom(dir: &tempfile::TempDir, selected: &str) -> (AccountRotation, AccountStore) {
    roster(dir, PROVIDER, Policy::Headroom, selected).await
}

async fn roster(dir: &tempfile::TempDir, provider: &str, policy: Policy, selected: &str) -> (AccountRotation, AccountStore) {
    let tokens = mixdog_rt::testing::tokens();
    let store = AccountStore::new(dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
    store.register(provider, ID_A, "A", false).await.unwrap();
    store.register(provider, ID_B, "B", false).await.unwrap();
    store.change(provider, AccountChange { policy: Some(policy), selected_id: Some(selected.into()), ..AccountChange::default() }).await.unwrap();
    let pace = Arc::new(FakePace { now: std::sync::atomic::AtomicU64::new(1_800_000_000_000), ..FakePace::default() });
    (AccountRotation::new(store.clone(), Arc::new(NoProbe), pace), store)
}

fn session(id: &str, hint: Option<&str>) -> SendContext {
    SendContext {
        model: "grok-4".into(),
        session_id: Some(id.into()),
        bound_hint: hint.map(str::to_owned),
        cancel: CancellationToken::new(),
        implicit_plan_usage: None,
        plan_meters_apply: true,
        account_pin: None,
    }
}

/// Under headroom a session continuing on the account its history names stays bound to it without moving the
/// provider's selection, and later sends of that session plan on the remembered account; other sessions do not.
#[tokio::test]
async fn a_headroom_session_stays_on_its_served_account_without_moving_the_selection() {
    let dir = tempfile::tempdir().unwrap();
    let (rotation, store) = headroom(&dir, ID_A).await;
    assert_eq!(rotation.planned_account_id(PROVIDER, &session("s1", Some(ID_B))).await.unwrap().as_deref(), Some(ID_B), "the hint binds");
    let script = Script::new(vec![(ID_B, vec![Ok("answer")])]);
    assert_eq!(rotation.pool_send(PROVIDER, &session("s1", Some(ID_B)), &script).await.unwrap(), "answer@22/22");
    assert_eq!(store.pool(PROVIDER).await.unwrap().selected_id.as_deref(), Some(ID_A), "continuing on the bound account commits nothing");
    assert_eq!(script.account_changes(), 0);
    assert_eq!(rotation.planned_account_id(PROVIDER, &session("s1", None)).await.unwrap().as_deref(), Some(ID_B), "the binding is remembered");
    assert_eq!(rotation.peeked_planned_account_id(PROVIDER, &session("s1", None)).await.unwrap(), Some(Some(ID_B.to_owned())));
    assert_eq!(rotation.planned_account_id(PROVIDER, &session("s2", None)).await.unwrap().as_deref(), Some(ID_A), "another session is unbound");
}

/// A session refused off its bound account rebinds to the account that served it, and that fallback becomes the selection.
#[tokio::test]
async fn a_headroom_session_moved_by_a_refusal_rebinds_and_commits_the_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let (rotation, store) = headroom(&dir, ID_B).await;
    let mut refused = ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::Accepted);
    refused.status = Some(429);
    let script = Script::new(vec![(ID_B, vec![Err(Failed::new(refused))]), (ID_A, vec![Ok("answer")])]);
    assert_eq!(rotation.pool_send(PROVIDER, &session("s3", Some(ID_B)), &script).await.unwrap(), "answer@11/11");
    assert_eq!(store.pool(PROVIDER).await.unwrap().selected_id.as_deref(), Some(ID_A), "the fallback that answered is committed");
    assert_eq!(script.account_changes(), 1);
    assert_eq!(rotation.planned_account_id(PROVIDER, &session("s3", Some(ID_B))).await.unwrap().as_deref(), Some(ID_A), "the session is rebound");
}

fn limited() -> ProviderError {
    let mut error = ProviderError::new(ErrorKind::RateLimited, DeliveryState::Accepted);
    error.status = Some(429);
    error
}

const AGY: &str = "acp-antigravity";

fn agy_cooldown() -> Option<CooldownPolicy> {
    Some(CooldownPolicy { rotate_on_rate_limit: true, rate_limited_ms: Some(30_000), wait_for_cooldown_ms: Some(300_000), ..CooldownPolicy::default() })
}

/// Google turning one request down says nothing about the account: the send ends there, the account keeps serving and no
/// session moves, which would replay its transcript and may compact it.
#[tokio::test]
async fn a_refused_antigravity_request_tries_one_account_and_moves_no_session() {
    for policy in [Policy::Limit, Policy::Headroom] {
        let dir = tempfile::tempdir().unwrap();
        let (rotation, store) = roster(&dir, AGY, policy, ID_A).await;
        let mut error = limited();
        crate::providers::google::error::reject_request(&mut error, "Resource has been exhausted (e.g. check quota).");
        let mut script = Script::new(vec![(ID_A, vec![Err(Failed::new(error))])]);
        script.cooldown = agy_cooldown();
        let ended = rotation.pool_send(AGY, &session("s1", Some(ID_A)), &script).await.unwrap_err();
        assert!(matches!(&ended.cause, Cause::Provider(e) if e.should_retry == Some(false)), "{policy:?}: {ended:?}");
        assert!(ended.quota_exhausted.is_none());
        let pool = store.pool(AGY).await.unwrap();
        assert!(pool.accounts.iter().all(|row| row.blocks().is_empty()), "{policy:?}");
        assert_eq!(pool.selected_id.as_deref(), Some(ID_A), "{policy:?}");
        for id in ["s1", "s2"] {
            assert_eq!(rotation.planned_account_id(AGY, &session(id, Some(ID_A))).await.unwrap().as_deref(), Some(ID_A), "{policy:?} {id}");
        }
    }
}

/// A rate limit is the account's on its model group: it holds every session of that group off it, for the time the answer
/// names, and the session stays bound to it for the other groups.
#[tokio::test]
async fn an_antigravity_rate_limit_cools_the_account_for_every_session_as_long_as_it_says() {
    for policy in [Policy::Limit, Policy::Headroom] {
        let dir = tempfile::tempdir().unwrap();
        let (rotation, store) = roster(&dir, AGY, policy, ID_A).await;
        let mut error = limited();
        error.retry_after = Some(std::time::Duration::from_secs(7));
        let mut script = Script::new(vec![(ID_A, vec![Err(Failed::new(error))]), (ID_B, vec![Ok("moved")])]);
        script.cooldown = agy_cooldown();
        assert_eq!(rotation.pool_send(AGY, &session("s1", Some(ID_A)), &script).await.unwrap(), "moved@22/11", "{policy:?}");
        let pool = store.pool(AGY).await.unwrap();
        assert_eq!(pool.account(ID_A).unwrap().blocks().iter().map(|b| b.blocked_until).collect::<Vec<_>>(), [1_800_000_007_000], "{policy:?}");
        assert_eq!(rotation.planned_account_id(AGY, &session("s2", Some(ID_A))).await.unwrap().as_deref(), Some(ID_B), "{policy:?}");
    }
}

/// The account the user picks while a fallback is answering stays picked, and the session goes there next.
#[tokio::test]
async fn an_account_picked_while_a_fallback_answers_wins_over_it() {
    const ID_C: &str = "33333333-3333-4333-8333-333333333333";
    let dir = tempfile::tempdir().unwrap();
    let (rotation, store) = roster(&dir, AGY, Policy::Limit, ID_A).await;
    store.register(AGY, ID_C, "C", false).await.unwrap();
    let mut script = Script::new(vec![(ID_A, vec![Err(Failed::new(limited()))]), (ID_B, vec![Ok("answer")])]);
    script.cooldown = agy_cooldown();
    script.picks = Some((store.clone(), ID_B, ID_C));
    assert_eq!(rotation.pool_send(AGY, &session("s1", Some(ID_A)), &script).await.unwrap(), "answer@22/11");
    assert_eq!(script.account_changes(), 0);
    assert_eq!(rotation.planned_account_id(AGY, &session("s1", Some(ID_B))).await.unwrap().as_deref(), Some(ID_C));
}
