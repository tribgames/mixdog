//! Answers providers really gave (`tests/fixtures/provider_answers.json`, each with its source) through classification,
//! account rotation and the retry verdict. The fallback chain's part is in `run_host::route_fallback`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::SystemTime;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ErrorResponse;
use mixdog_core_api::domain::provider::ErrorScope;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::QuotaScope;
use mixdog_core_api::domain::retry::JitterSamples;
use mixdog_core_api::domain::retry::RetryClass;
use mixdog_core_api::domain::retry::RetryDecider;
use mixdog_core_api::domain::retry::RetryPolicy;
use mixdog_core_api::domain::retry::RetryState;
use mixdog_core_api::domain::retry::Verdict;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::rotation::*;
use super::*;
use crate::oauth::pace::FakePace;
use crate::providers::antigravity_cli::acp_wire::AcpSessionError;
use crate::providers::antigravity_cli::acp_wire::classify_rpc_error;
use crate::providers::google::error as google;

const A: &str = "11111111-1111-4111-8111-111111111111";
const B: &str = "22222222-2222-4222-8222-222222222222";
const AGY: &str = "acp-antigravity";
const NEON: &str = "gemini-4-neon";
const ARGON: &str = "gemini-4-argon";
const HYDROGEN: &str = "gemini-4-hydrogen";
const CLAUDE: &str = "claude-opus-5";

fn answer(name: &str) -> Value {
    let all: Value = serde_json::from_str(include_str!("../../tests/fixtures/provider_answers.json")).unwrap();
    all[name].clone()
}

fn cli(name: &str) -> ProviderError {
    let told = answer(name);
    cli_with(told["message"].as_str().unwrap(), &told["data"])
}

fn cli_with(message: &str, data: &Value) -> ProviderError {
    match classify_rpc_error(message, None, data) {
        AcpSessionError::Provider(error) => error,
        lost => panic!("{lost:?}"),
    }
}

fn response(name: &str, headers: &[(&str, &str)]) -> ErrorResponse {
    let told = answer(name);
    ErrorResponse {
        status: Some(told["status"].as_u64().unwrap() as u16),
        headers: headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
        body: told["body"].to_string().into_bytes(),
    }
}

fn http(name: &str) -> ProviderError {
    google::classify(&response(name, &[]), &google::ErrorDialect::antigravity("https://daily-cloudcode-pa.googleapis.com"), SystemTime::now())
}

fn claude(name: &str, headers: &[(&str, &str)]) -> ProviderError {
    crate::providers::anthropic::errors::classify_response(&response(name, headers))
}

fn gemini(name: &str) -> ProviderError {
    google::classify(&response(name, &[]), &google::ErrorDialect::gemini("Gemini REST streamGenerateContent"), SystemTime::now())
}

fn codex(name: &str) -> ProviderError {
    codex_with(name, &[])
}

fn codex_with(name: &str, headers: &[(&str, &str)]) -> ProviderError {
    crate::providers::openai::error::classify_http(&response(name, headers), now_ms())
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as u64
}

fn epoch_ms(at: SystemTime) -> i64 {
    at.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as i64
}

fn scope_of(error: &ProviderError) -> Option<ErrorScope> {
    let mut error = error.clone();
    crate::retry::classify::state_scope(&mut error);
    error.scope
}

/// Whether a send that ended on `error` goes out again, and after how long.
fn again(error: &ProviderError, policy: &RetryPolicy) -> Option<Duration> {
    let state = RetryState::new(RetryClass::Request, "m");
    match crate::retry::StandardRetryDecider.verdict(error, &state, policy, JitterSamples { step: 0.5, advice: 0.5 }).verdict {
        Verdict::Retry { delay, .. } => Some(delay),
        _ => None,
    }
}

fn agy_policy() -> RetryPolicy {
    crate::providers::antigravity_cli::adapter::adapter_retry_policy()
}

/// The two roads to Antigravity and how a send on each is retried.
fn both_roads(cli_name: &str, http_name: &str) -> [(ProviderError, RetryPolicy); 2] {
    [(cli(cli_name), agy_policy()), (http(http_name), crate::providers::google::policy::antigravity())]
}

/// Every account gives `refusals` in turn, then an answer.
struct Asked {
    refusals: Mutex<VecDeque<ProviderError>>,
    calls: Mutex<Vec<String>>,
    /// The user stops the turn while the request is under way.
    cancels: Option<CancellationToken>,
    waits: bool,
}

#[async_trait]
impl AccountSender<String> for Asked {
    fn cooldown_policy(&self, _: &str) -> Option<CooldownPolicy> {
        self.waits.then(|| CooldownPolicy {
            rotate_on_rate_limit: true,
            rate_limited_ms: Some(30_000),
            wait_for_cooldown_ms: Some(300_000),
            ..CooldownPolicy::default()
        })
    }

    async fn send(&self, account: &str, _: bool) -> Result<String, Failed> {
        self.calls.lock().unwrap().push(account[..1].to_owned());
        if let Some(cancel) = &self.cancels {
            cancel.cancel();
        }
        match self.refusals.lock().unwrap().pop_front() {
            Some(error) => Err(Failed::new(error)),
            None => Ok("answer".to_owned()),
        }
    }

    fn stamp(&self, _: &mut String, _: &str, _: &str) {}
    fn notify(&self, _: Stage) {}
}

struct NoProbe;

#[async_trait]
impl UsageProbe for NoProbe {
    async fn measure(&self, _: &str, _: &str, _: bool) {}
}

struct Roster {
    rotation: AccountRotation,
    store: AccountStore,
    pace: Arc<FakePace>,
    provider: &'static str,
    _dir: tempfile::TempDir,
}

struct Sent {
    result: Result<String, PoolError>,
    calls: Vec<String>,
}

impl Sent {
    fn error(&self) -> &ProviderError {
        match &self.result {
            Err(PoolError { cause: Cause::Provider(error), .. }) => error,
            other => panic!("{other:?}"),
        }
    }
}

impl Roster {
    async fn new(provider: &'static str, accounts: &[&str]) -> Self {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let store = AccountStore::new(dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
        for id in accounts {
            store.register(provider, id, id, false).await.unwrap();
        }
        let pace = Arc::new(FakePace { now: AtomicU64::new(now_ms()), ..FakePace::default() });
        Self { rotation: AccountRotation::new(store.clone(), Arc::new(NoProbe), pace.clone()), store, pace, provider, _dir: dir }
    }

    async fn send_with(&self, model: &str, refusals: Vec<ProviderError>, cancels: Option<CancellationToken>) -> Sent {
        let ctx = SendContext {
            model: model.into(),
            session_id: None,
            bound_hint: None,
            cancel: cancels.clone().unwrap_or_default(),
            implicit_plan_usage: None,
            plan_meters_apply: true,
            account_pin: None,
        };
        let asked = Asked { refusals: Mutex::new(refusals.into()), calls: Mutex::default(), cancels, waits: self.provider == AGY };
        let result = self.rotation.pool_send(self.provider, &ctx, &asked).await;
        Sent { result, calls: asked.calls.into_inner().unwrap() }
    }

    async fn send(&self, model: &str, refusals: Vec<ProviderError>) -> Sent {
        self.send_with(model, refusals, None).await
    }

    fn waited(&self) -> usize {
        self.pace.waits.lock().unwrap().len()
    }

    async fn holds(&self, account: &str, model: &str) -> bool {
        let pool = self.store.pool(self.provider).await.unwrap();
        policy::account_exhausted(pool.account(account).unwrap(), self.pace.now.load(Ordering::SeqCst) as i64, model, false)
    }

    async fn blocked_until(&self, account: &str) -> Vec<i64> {
        self.store.pool(self.provider).await.unwrap().account(account).unwrap().blocks().iter().map(|b| b.blocked_until).collect()
    }
}

/// 1. A bare 429 turns the request down; the same sentence with a reset beside it is a limit of the account's model group.
#[tokio::test]
async fn a_bare_429_ends_the_request_and_one_with_reset_data_moves_to_the_next_account() {
    for (error, policy) in both_roads("agy_bare", "http_bare") {
        assert_eq!((error.scope, error.kind, error.status), (Some(ErrorScope::Request), ErrorKind::RateLimited, Some(429)), "{error:?}");
        assert_eq!(again(&error, &policy), None);
        let roster = Roster::new(AGY, &[A, B]).await;
        let sent = roster.send(NEON, vec![error]).await;
        assert_eq!(sent.calls, ["1"], "no other account is asked");
        assert_eq!((again(sent.error(), &policy), roster.waited()), (None, 0));
        assert!(!roster.holds(A, NEON).await, "the account is not at fault");
    }
    let limited = cli("agy_bare_with_data");
    assert_eq!((limited.scope, limited.retry_after), (Some(ErrorScope::Model), Some(Duration::from_secs(12))), "{limited:?}");
    let roster = Roster::new(AGY, &[A, B]).await;
    let sent = roster.send(NEON, vec![limited]).await;
    assert_eq!((sent.result.is_ok(), sent.calls), (true, vec!["1".to_owned(), "2".to_owned()]));
}

/// 2a. A limit that lasts hours is a spent allowance whatever its words: never waited out, never asked again.
#[tokio::test]
async fn a_limit_of_hours_is_never_waited_out_with_one_account_and_moves_on_with_two() {
    for ((error, policy), hours) in both_roads("agy_capacity_4h", "http_capacity_2h").into_iter().zip([4, 2]) {
        assert_eq!((error.kind, error.scope), (ErrorKind::QuotaExhausted, Some(ErrorScope::Model)), "{error:?}");
        assert_eq!(again(&error, &policy), None, "{hours}h");
        let reset = epoch_ms(error.reset_at.expect("a named reset"));
        assert!(reset - now_ms() as i64 > (hours * 3600 - 60) * 1000);

        let one = Roster::new(AGY, &[A]).await;
        let sent = one.send(NEON, vec![error.clone(), error.clone()]).await;
        assert_eq!((sent.calls.as_slice(), one.waited()), (&["1".to_owned()][..], 0));
        assert_eq!(again(sent.error(), &policy), None, "nor does the loop above send it again");

        let two = Roster::new(AGY, &[A, B]).await;
        let sent = two.send(NEON, vec![error]).await;
        assert_eq!((sent.result.is_ok(), sent.calls), (true, vec!["1".to_owned(), "2".to_owned()]));
        assert_eq!(two.blocked_until(A).await, [reset]);
    }
}

/// 2b. "exhausted your capacity" is the account's own limit on both roads; "no capacity on the server" is the service's.
#[tokio::test]
async fn an_exhausted_capacity_is_the_accounts_limit_on_both_roads_and_a_full_server_is_not() {
    for (error, _) in both_roads("agy_capacity", "http_capacity") {
        assert_eq!((error.kind, error.scope), (ErrorKind::RateLimited, Some(ErrorScope::Model)), "{error:?}");
        let one = Roster::new(AGY, &[A]).await;
        let sent = one.send(NEON, vec![error.clone()]).await;
        assert_eq!((sent.result.is_ok(), sent.calls.len(), one.waited()), (true, 2, 1), "a short limit is waited out once");
        let two = Roster::new(AGY, &[A, B]).await;
        let sent = two.send(NEON, vec![error]).await;
        assert_eq!((sent.calls, two.waited()), (vec!["1".to_owned(), "2".to_owned()], 0));
    }
    let full = cli("agy_no_capacity");
    assert_eq!((full.kind, full.scope), (ErrorKind::Overloaded, Some(ErrorScope::Service)), "{full:?}");
    let roster = Roster::new(AGY, &[A, B]).await;
    assert_eq!(roster.send(NEON, vec![full]).await.calls, ["1"], "another account meets the same server");
    assert!(!roster.holds(A, NEON).await);
}

/// The plan's own notices, and a reset that stands only in the data beside one.
#[test]
fn a_plan_notice_takes_its_reset_from_its_words_or_the_data_beside_them() {
    for (name, seconds) in [("agy_individual_quota", 4 * 3600 + 10 * 60 + 37), ("agy_third_party_quota", 158 * 3600 + 37 * 60 + 19)] {
        let error = cli(name);
        assert_eq!((error.kind, error.quota_scope, error.scope), (ErrorKind::QuotaExhausted, Some(QuotaScope::Plan), Some(ErrorScope::Model)), "{name}");
        let named = error.reset_at.unwrap().duration_since(SystemTime::now()).unwrap();
        assert!(named <= Duration::from_secs(seconds) && named > Duration::from_secs(seconds - 60), "{name}: {named:?}");
    }
    let stamp = json!({ "details": [{ "metadata": { "quotaResetTimeStamp": "2099-01-01T00:00:00Z" } }] });
    let error = cli_with("Individual quota reached.", &stamp);
    assert_eq!((error.kind, error.reset_at.map(epoch_ms)), (ErrorKind::QuotaExhausted, Some(4_070_908_800_000)), "{error:?}");
}

/// 3. What a stopped turn's request still answers holds no account, waits for nothing and is not sent elsewhere.
#[tokio::test]
async fn a_limit_answered_after_a_cancel_touches_no_account() {
    for name in ["agy_capacity", "agy_individual_quota", "agy_bare"] {
        let roster = Roster::new(AGY, &[A, B]).await;
        let sent = roster.send_with(NEON, vec![cli(name)], Some(CancellationToken::new())).await;
        assert_eq!((sent.result.is_err(), sent.calls.len(), roster.waited()), (true, 1, 0), "{name}");
        assert!(roster.blocked_until(A).await.is_empty(), "{name}");
    }
}

/// 4. Without a reading, or with one that lacks the refused bucket, a limit holds its own group of models alone. Each group
/// can be refused once, so an account at its limit is asked three times at most before its reset.
#[tokio::test]
async fn a_limit_holds_its_model_group_where_no_reading_names_the_bucket() {
    let reset = Some(now_ms() as i64 + 5 * 3_600_000);
    let third_party =
        || QuotaWindowInput { label: "7D Claude/GPT".into(), used_pct: Some(10.0), reset_at: reset, except: Some(vec!["gemini".into()]), ..Default::default() };
    for reading in [None, Some(vec![third_party()])] {
        let roster = Roster::new(AGY, &[A]).await;
        if let Some(windows) = reading {
            roster.store.record_usage(AGY, A, windows).await.unwrap();
        }
        assert_eq!(roster.send(NEON, vec![cli("agy_individual_quota")]).await.calls.len(), 1);
        assert!(roster.holds(A, NEON).await && roster.holds(A, HYDROGEN).await, "one allowance, every model on it");
        assert!(!roster.holds(A, CLAUDE).await && !roster.holds(A, ARGON).await);
        assert!(roster.send(CLAUDE, vec![]).await.result.is_ok());

        let mut asked = 1;
        for model in [CLAUDE, ARGON, NEON, HYDROGEN, CLAUDE, ARGON, "gpt-oss-120b"] {
            asked += roster.send(model, vec![cli("agy_individual_quota")]).await.calls.len();
        }
        assert_eq!(asked, 3, "one refusal for each group, none after");
    }
    let old: Account = serde_json::from_value(json!({ "id": A, "blockedUntil": now_ms() + 60_000, "blockedModel": NEON, "blockedQuota": true })).unwrap();
    assert!(policy::account_exhausted(&old, now_ms() as i64, CLAUDE, false), "a block an older version stored holds as it did there");
}

/// A group's limit is not the account's: a session bound to the account stays on it for the other groups.
#[tokio::test]
async fn a_groups_limit_without_a_reading_leaves_the_account_serving_its_other_groups() {
    for model in [NEON, CLAUDE] {
        let roster = Roster::new(AGY, &[A]).await;
        roster.send(model, vec![cli("agy_individual_quota")]).await;
        let pool = roster.store.pool(AGY).await.unwrap();
        assert!(policy::account_exhausted_for_model_only(pool.account(A).unwrap(), now_ms() as i64, model, false), "{model}");
    }
}

/// A reset that stands only in the sentence of the data beside the notice.
#[test]
fn a_reset_told_in_the_datas_own_words_is_read() {
    let error = cli("agy_capacity_data_2h");
    assert_eq!((error.kind, error.retry_after), (ErrorKind::QuotaExhausted, Some(Duration::from_secs(7261))), "{error:?}");
    assert_eq!(again(&error, &agy_policy()), None);
}

#[tokio::test]
async fn a_spent_balance_stays_one_on_a_503() {
    let error = http("http_credits_503");
    assert_eq!((error.kind, scope_of(&error)), (ErrorKind::Billing, Some(ErrorScope::Account)), "{error:?}");
}

#[tokio::test]
async fn an_absurd_wait_is_no_overflow() {
    for wait in ["Your quota will reset after 99999999999999999999h.", "Resets in 9999999999999 days."] {
        let error = cli_with(&format!("You have exhausted your capacity on this model. {wait}"), &Value::Null);
        assert_eq!(error.kind, ErrorKind::QuotaExhausted, "{wait}");
        let roster = Roster::new(AGY, &[A, B]).await;
        assert_eq!(roster.send(NEON, vec![error]).await.calls, ["1", "2"], "{wait}");
        assert!(roster.holds(A, NEON).await, "{wait}");
    }
}

/// A policy the request lacks is no lost sign-in, though its status says 401.
#[tokio::test]
async fn a_required_policy_is_the_requests_and_holds_no_account() {
    let body = answer("http_policy_required")["body"].clone();
    let dialect = google::ErrorDialect::antigravity("https://daily-cloudcode-pa.googleapis.com");
    for error in [http("http_policy_required"), google::in_band(&body, &dialect, SystemTime::now()).unwrap()] {
        assert_eq!((error.kind, scope_of(&error)), (ErrorKind::Policy, Some(ErrorScope::Request)), "{error:?}");
        let roster = Roster::new("antigravity-oauth", &[A, B]).await;
        assert_eq!(roster.send(NEON, vec![error]).await.calls, ["1"]);
        assert!(roster.blocked_until(A).await.is_empty());
    }
}

/// The Gemini API: an allowance of nothing is not waited for, a spent budget is billing, a context too long starts a
/// compaction, by HTTP and in a stream.
#[test]
fn geminis_refusals_are_read_the_same_by_http_and_in_a_stream() {
    let dialect = google::ErrorDialect::gemini("Gemini REST streamGenerateContent");
    let read = |name: &str| {
        [gemini(name), google::in_band(&answer(name)["body"], &dialect, SystemTime::now()).unwrap()]
            .map(|error| (error.kind, again(&error, &RetryPolicy::codex_default())))
    };
    let both = |kind| [(kind, None), (kind, None)];
    assert_eq!(
        ["gemini_limit_zero", "gemini_spending_cap", "gemini_context"].map(read),
        [ErrorKind::QuotaExhausted, ErrorKind::Billing, ErrorKind::ContextOverflow].map(both)
    );
    let mut minute = answer("gemini_limit_zero")["body"].clone();
    let window = json!({ "@type": "type.googleapis.com/google.rpc.QuotaFailure", "violations": [{ "quotaId": "GenerateRequestsPerMinutePerProject" }] });
    minute["error"]["details"].as_array_mut().unwrap().push(window);
    assert_eq!(google::in_band(&minute, &dialect, SystemTime::now()).unwrap().kind, ErrorKind::QuotaExhausted);
    minute["error"]["message"] = "Quota exceeded for metric, limit: 0.5. Please retry in 59s.".into();
    assert_eq!(google::in_band(&minute, &dialect, SystemTime::now()).unwrap().kind, ErrorKind::RateLimited);
}

/// 5. Claude: a named window holds what it names, a 429 that names none is retried on the same account, and a refused
/// parameter is the request's.
#[tokio::test]
async fn claudes_refusals_hold_what_they_name() {
    const CLAIM: &str = "anthropic-ratelimit-unified-representative-claim";
    const STATUS: &str = "anthropic-ratelimit-unified-status";
    let reset = (now_ms() / 1000 + 7200).to_string();
    for (claim, scope, sonnet_held) in [("seven_day_opus", ErrorScope::Model, false), ("five_hour", ErrorScope::Account, true)] {
        let error = claude("claude_limit", &[(STATUS, "rejected"), (CLAIM, claim), ("anthropic-ratelimit-unified-reset", &reset)]);
        assert_eq!(error.kind, ErrorKind::QuotaExhausted, "{claim}");
        assert_eq!(scope_of(&error), Some(scope), "{claim}");
        assert_eq!(again(&error, &RetryPolicy::codex_default()), None, "{claim}");
        let roster = Roster::new("anthropic-oauth", &[A, B]).await;
        assert_eq!(roster.send(CLAUDE, vec![error]).await.calls, ["1", "2"], "{claim}");
        assert!(roster.holds(A, CLAUDE).await, "{claim}");
        assert_eq!(roster.holds(A, "claude-sonnet-5").await, sonnet_held, "{claim}");
    }
    for status in ["allowed", "allowed_warning"] {
        let headers = [
            (STATUS, status),
            (CLAIM, "seven_day"),
            ("anthropic-ratelimit-unified-overage-status", "rejected"),
            ("anthropic-ratelimit-unified-reset", &reset),
            ("retry-after", "7"),
        ];
        let error = claude("claude_limit", &headers);
        assert_eq!((error.kind, error.retry_after), (ErrorKind::RateLimited, Some(Duration::from_secs(7))), "{status}");
        assert_eq!((error.reset_at, &error.quota_limit, &error.quota_limit_scope), (None, &None, &None), "{status}: a window that let it pass");
    }
    let unnamed = claude("claude_limit", &[]);
    assert_eq!(unnamed.kind, ErrorKind::RateLimited);
    let fast = claude("claude_fast_unsupported", &[]);
    assert_eq!((fast.kind, scope_of(&fast)), (ErrorKind::InvalidRequest, Some(ErrorScope::Request)));
    assert_eq!(again(&fast, &RetryPolicy::codex_default()), None);
    for error in [unnamed, fast] {
        let roster = Roster::new("anthropic-oauth", &[A, B]).await;
        assert_eq!(roster.send(CLAUDE, vec![error]).await.calls, ["1"]);
        assert!(roster.blocked_until(A).await.is_empty());
    }
}

#[test]
fn a_too_low_credit_balance_is_billing() {
    let poor = claude("claude_low_balance", &[]);
    assert_eq!((poor.kind, scope_of(&poor)), (ErrorKind::Billing, Some(ErrorScope::Account)));
}

/// 6. Codex: a usage limit moves to the next account until its reset, a context too long is the request's.
#[tokio::test]
async fn codex_limits_rotate_and_a_refused_context_does_not() {
    let limit = codex("codex_usage_limit");
    assert_eq!((limit.kind, scope_of(&limit)), (ErrorKind::QuotaExhausted, Some(ErrorScope::Account)));
    let reset = epoch_ms(limit.reset_at.unwrap());
    let roster = Roster::new("openai-oauth", &[A, B]).await;
    assert_eq!(roster.send("gpt-5.4", vec![limit]).await.calls, ["1", "2"]);
    assert_eq!(roster.blocked_until(A).await, [reset]);

    let context = codex("codex_context");
    assert_eq!((context.kind, scope_of(&context)), (ErrorKind::ContextOverflow, Some(ErrorScope::Request)));
    assert_eq!(again(&context, &RetryPolicy::codex_default()), None);
    let roster = Roster::new("openai-oauth", &[A, B]).await;
    assert_eq!(roster.send("gpt-5.4", vec![context]).await.calls, ["1"]);
}

#[tokio::test]
async fn a_hook_denial_is_the_requests() {
    let denied = codex("codex_hook_denied");
    assert_eq!((denied.kind, scope_of(&denied)), (ErrorKind::Policy, Some(ErrorScope::Request)));
    assert_eq!(again(&denied, &RetryPolicy::codex_default()), None);
}

#[test]
fn a_strong_session_asks_for_a_sign_in() {
    let session = codex("codex_strong_session");
    assert_eq!((session.kind, session.reauth_required, scope_of(&session)), (ErrorKind::Auth, true, Some(ErrorScope::Account)));
    assert_eq!(again(&session, &RetryPolicy::codex_default()), None);
}

/// A limit of its own that the refusal names holds its model alone; the plan's holds the account.
#[tokio::test]
async fn a_codex_limit_named_for_one_model_does_not_idle_the_account_without_a_reading() {
    const SPARK: &str = "gpt-5.3-codex-spark";
    let named = [("x-codex-active-limit", "codex_bengalfox"), ("x-codex-bengalfox-limit-name", "GPT-5.3-Codex-Spark")];
    let plan = [("x-codex-active-limit", "codex")];
    for (headers, model, account_held) in [(&named[..], SPARK, false), (&plan[..], "gpt-5.4", true)] {
        let roster = Roster::new("openai-oauth", &[A]).await;
        roster.send(model, vec![codex_with("codex_usage_limit", headers)]).await;
        assert!(roster.holds(A, model).await);
        assert_eq!(roster.holds(A, "gpt-5.5").await, account_held, "{model}");
    }
}
