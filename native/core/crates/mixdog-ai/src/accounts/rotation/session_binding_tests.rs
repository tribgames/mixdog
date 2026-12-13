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
}

impl Script {
    fn new(script: Vec<(&str, Vec<Result<&'static str, Failed>>)>) -> Self {
        Self { by_account: Mutex::new(script.into_iter().map(|(id, replies)| (id.to_owned(), replies.into())).collect()), stages: Mutex::default() }
    }

    fn account_changes(&self) -> usize {
        self.stages.lock().unwrap().iter().filter(|stage| matches!(stage, Stage::AccountChanged { .. })).count()
    }
}

#[async_trait]
impl AccountSender<String> for Script {
    fn cooldown_policy(&self, _: &str) -> Option<CooldownPolicy> {
        None
    }

    async fn send(&self, account_id: &str, _scoped: bool) -> Result<String, Failed> {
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
    let tokens = mixdog_rt::testing::tokens();
    let store = AccountStore::new(dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
    store.register(PROVIDER, ID_A, "A", false).await.unwrap();
    store.register(PROVIDER, ID_B, "B", false).await.unwrap();
    store.change(PROVIDER, AccountChange { policy: Some(Policy::Headroom), selected_id: Some(selected.into()), ..AccountChange::default() }).await.unwrap();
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
