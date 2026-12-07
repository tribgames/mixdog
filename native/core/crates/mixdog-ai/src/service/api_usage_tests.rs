//! The API-key balance lookups against Node's own module (`record-api-usage.mjs`): every request each
//! lookup puts on the wire, what it makes of the answer, the cache file it keeps and its 5-minute /
//! 1-hour freshness, over the same scripted network, environment, keychain and clock.

use std::collections::HashMap;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::WireRequest;

use super::super::usage_ports::RoutedUsageHttp;
use super::*;
use crate::registry::keys::MemoryVault;
use crate::transport::Exchange;
use crate::transport::http::HttpResponse;
use crate::transport::http::HttpSend;
use crate::transport::testing::Once;
use serde_json::json;

struct Reply {
    url: String,
    status: u16,
    text: String,
    fail: bool,
    used: bool,
}

/// The scripted network: a request is answered by the first unused reply for its URL; anything else
/// is a connection that never opens. Replies stay consumed across a flow's operations.
struct Net {
    replies: Mutex<Vec<Reply>>,
    seen: Mutex<Vec<(WireRequest, Exchange)>>,
}

#[async_trait]
impl HttpSend for Net {
    async fn send(&self, request: WireRequest, exchange: Exchange) -> Result<HttpResponse, ProviderError> {
        let url = request.url.clone();
        self.seen.lock().unwrap().push((request, exchange));
        let mut replies = self.replies.lock().unwrap();
        match replies.iter_mut().find(|r| r.url == url && !r.used) {
            Some(reply) => {
                reply.used = true;
                if reply.fail {
                    return Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent));
                }
                Ok(HttpResponse { status: reply.status, headers: Vec::new(), body: Box::new(Once(Some(Bytes::from(reply.text.clone())))) })
            }
            None => Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent)),
        }
    }
}

struct Env(HashMap<String, String>);

impl Environment for Env {
    fn var(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

#[test]
fn money_reads_text_numbers_and_nested_forms() {
    let money = |v: Value| money_number(Some(&v));
    assert_eq!(money(serde_json::json!("$1,234.50")), Some(1234.5));
    assert_eq!(money(serde_json::json!({ "cents": 250 })), Some(2.5));
    assert_eq!(money(serde_json::json!({ "balance": { "usd": " 7.5 " } })), Some(7.5));
    assert_eq!(money(serde_json::json!({ "usd": 0, "cents": 5 })), Some(0.0));
    assert_eq!(money(serde_json::json!("many")), None);
    assert_eq!(money(serde_json::json!(true)), None);
}

// Test files go through the durability lane and `mixdog_statefile`, as the tree's other tests do.

/// An API-key lookup that outlives its timer ends 6.5 s in, with the text of an aborted request.
#[tokio::test(start_paused = true)]
async fn a_lookup_that_is_never_answered_ends_after_six_and_a_half_seconds() {
    use crate::transport::site_probe::TimingOut;

    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(MemoryVault::default());
    let env: Arc<dyn Environment> =
        Arc::new(Env(HashMap::from([("XAI_MANAGEMENT_API_KEY".to_owned(), "k".to_owned()), ("XAI_TEAM_ID".to_owned(), "t".to_owned())])));
    let tokens = mixdog_rt::testing::tokens();
    let transport = TimingOut::new();
    let service = ApiUsageService::new(
        Arc::new(RoutedUsageHttp::following(transport.clone())),
        ApiKeyStore::new(vault.clone(), env.clone(), false),
        vault,
        env,
        CredentialIo { read: tokens.interactive_io, write: tokens.durability_io },
        dir.path().to_path_buf(),
        Arc::new(|| 0),
    );
    let error = service.fetch("xai", true).await.err().expect("never answers");
    let seen = transport.seen();
    assert_eq!(seen[0].after, std::time::Duration::from_millis(6500));
    assert_eq!((seen[0].text.as_str(), error.message.as_str()), ("This operation was aborted", "This operation was aborted"));
}

// the lookups over a scripted network

const DEEPSEEK_URL: &str = "https://api.deepseek.com/user/balance";
const BALANCE: &str = r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"1.00"},{"currency":"USD","total_balance":"12.34567"}]}"#;

fn reply_for(url: &str, status: u16, text: &str) -> Reply {
    Reply { url: url.to_owned(), status, text: text.to_owned(), fail: false, used: false }
}

fn reply(status: u16, text: &str) -> Reply {
    reply_for(DEEPSEEK_URL, status, text)
}

struct Lookups {
    service: ApiUsageService,
    net: Arc<Net>,
    now: Arc<AtomicI64>,
    vault: Arc<MemoryVault>,
    _dir: tempfile::TempDir,
}

fn lookups(replies: Vec<Reply>, env: &[(&str, &str)]) -> Lookups {
    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(MemoryVault::default());
    let env: Arc<dyn Environment> = Arc::new(Env(env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()));
    let net = Arc::new(Net { replies: Mutex::new(replies), seen: Mutex::default() });
    let tokens = mixdog_rt::testing::tokens();
    let now = Arc::new(AtomicI64::new(1_700_000_000_000));
    let clock = now.clone();
    let service = ApiUsageService::new(
        Arc::new(RoutedUsageHttp::following(net.clone())),
        ApiKeyStore::new(vault.clone(), env.clone(), false),
        vault.clone(),
        env,
        CredentialIo { read: tokens.interactive_io, write: tokens.durability_io },
        dir.path().to_path_buf(),
        Arc::new(move || clock.load(Ordering::SeqCst)),
    );
    Lookups { service, net, now, vault, _dir: dir }
}

impl Lookups {
    fn asked(&self) -> usize {
        self.net.seen.lock().unwrap().len()
    }
}

const KEY: [(&str, &str); 1] = [("DEEPSEEK_API_KEY", "deepseek-test-key")];

const STEPFUN_KEY: [(&str, &str); 1] = [("STEPFUN_API_KEY", "stepfun-test-key")];
const STEPFUN_CHINA_PLAN_BASE: &str = "https://api.stepfun.com/step_plan/v1";
const STEPFUN_CHINA_USAGE_URL: &str = "https://api.stepfun.com/step_plan/v1/usage";
const STEPFUN_PLAN: &str = r#"{"schema_version":1,"observed_at_ms":1767196800000,"scope":"personal_account","plan":{"state":"known","family":"token","name":"Token-Plus","subscription":{"expires_at_ms":1769875200000}},"quota":{"state":"known","allowed":true,"reason":null,"windows":[],"credit_buckets":[{"type":"subscription","total":"1600000000","remaining":"983000000","used_percent":38.6,"resets_at_ms":null,"expires_at_ms":1769875200000}]}}"#;
const STEPFUN_TOPUP_ALLOWED: &str = r#"{"schema_version":1,"observed_at_ms":1767196800000,"scope":"personal_account","plan":{"state":"known","family":"token"},"quota":{"state":"known","allowed":true,"reason":null,"windows":[],"credit_buckets":[{"type":"subscription","total":"1600000000","remaining":"0","used_percent":100.0,"resets_at_ms":1769875200000,"expires_at_ms":1769875200000},{"type":"top_up","total":"500000000","remaining":"400000000","used_percent":20.0,"resets_at_ms":null,"expires_at_ms":null}]}}"#;
const STEPFUN_EXHAUSTED: &str = r#"{"schema_version":1,"observed_at_ms":1767196800000,"scope":"personal_account","plan":{"state":"known","family":"token"},"quota":{"state":"known","allowed":false,"reason":"quota_exhausted","windows":[],"credit_buckets":[{"type":"subscription","total":"1600000000","remaining":"0","used_percent":100.0,"resets_at_ms":1769875200000,"expires_at_ms":1769875200000}]}}"#;

#[tokio::test]
async fn a_stepfun_step_plan_lookup_reads_the_documented_china_usage_endpoint_and_handles_exhausted_quota() {
    let mut l = lookups(vec![reply_for(STEPFUN_CHINA_USAGE_URL, 200, STEPFUN_PLAN)], &STEPFUN_KEY);
    l.service = l.service.with_stepfun_base_url(Arc::new(|| Some(STEPFUN_CHINA_PLAN_BASE.to_owned())));
    let snapshot = l.service.fetch("stepfun", false).await.unwrap().expect("a snapshot");
    assert_eq!(snapshot["source"], "stepfun-plan-usage");
    assert_eq!(snapshot["quotaAllowed"], true);
    assert_eq!(snapshot["quotaWindows"][0]["label"], "PLAN");
    assert_eq!(snapshot["quotaWindows"][0]["usedPct"], 38.6);
    assert_eq!(snapshot["quotaWindows"][0]["expiresAt"], 1769875200000i64);
    assert!(snapshot["quotaWindows"][0].get("resetAt").is_none());
    let seen = l.net.seen.lock().unwrap();
    let bearer = seen[0].0.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("authorization")).map(|(_, v)| v.as_str());
    assert_eq!(bearer, Some("Bearer stepfun-test-key"));

    let mut l_topup = lookups(vec![reply_for(STEPFUN_CHINA_USAGE_URL, 200, STEPFUN_TOPUP_ALLOWED)], &STEPFUN_KEY);
    l_topup.service = l_topup.service.with_stepfun_base_url(Arc::new(|| Some(STEPFUN_CHINA_PLAN_BASE.to_owned())));
    let snapshot = l_topup.service.fetch("stepfun", false).await.unwrap().expect("a snapshot");
    assert_eq!(snapshot["quotaAllowed"], true);
    assert_eq!(snapshot["quotaWindows"].as_array().unwrap().len(), 2);
    assert_eq!((snapshot["quotaWindows"][0]["label"].as_str(), snapshot["quotaWindows"][0]["usedPct"].as_f64()), (Some("PLAN"), Some(100.0)));
    assert_eq!((snapshot["quotaWindows"][1]["label"].as_str(), snapshot["quotaWindows"][1]["usedPct"].as_f64()), (Some("TOP UP"), Some(20.0)));

    let mut l_exhausted = lookups(vec![reply_for(STEPFUN_CHINA_USAGE_URL, 200, STEPFUN_EXHAUSTED)], &STEPFUN_KEY);
    l_exhausted.service = l_exhausted.service.with_stepfun_base_url(Arc::new(|| Some(format!("{STEPFUN_CHINA_PLAN_BASE}/"))));
    let snapshot = l_exhausted.service.fetch("stepfun", false).await.unwrap().expect("a snapshot");
    assert!(snapshot.get("unavailable").is_none(), "exhausted quota is a valid reading, not unavailable");
    assert_eq!(snapshot["quotaAllowed"], false);
    assert_eq!(snapshot["quotaWindows"][0]["usedPct"], 100.0);
    assert_eq!(snapshot["quotaWindows"][0]["resetAt"], 1769875200000i64);
    assert_eq!(snapshot["quotaWindows"][0]["expiresAt"], 1769875200000i64);
}

/// The global plan route's answer as a live account gave it (pull request #497), account id redacted.
const STEPFUN_GLOBAL_PLAN: &str = r#"{"schema_version":1,"observed_at_ms":1796384207585,"scope":"personal_account","account":{"id":{"redacted":true}},"plan":{"state":"known","family":"token","name":"Token Plan Max Monthly","subscription":{"expires_at_ms":1798972983000}},"quota":{"state":"known","allowed":true,"reason":null,"windows":[],"credit_buckets":[{"type":"subscription","total":"20000000000","remaining":"19983340975","used_percent":0.083295125,"resets_at_ms":null,"expires_at_ms":1798972983000}]}}"#;

#[tokio::test]
async fn a_stepfun_key_on_the_default_global_plan_route_reads_its_usage() {
    let l = lookups(vec![reply_for("https://api.stepfun.ai/step_plan/v1/usage", 200, STEPFUN_GLOBAL_PLAN)], &STEPFUN_KEY);
    let snapshot = l.service.fetch("stepfun", false).await.unwrap().expect("a snapshot");
    assert_eq!(snapshot["source"], "stepfun-plan-usage");
    assert_eq!(snapshot["quotaWindows"][0]["label"], "PLAN");
    assert_eq!(snapshot["quotaWindows"][0]["usedPct"], 0.083295125);
    assert_eq!(snapshot["quotaWindows"][0]["expiresAt"], 1798972983000i64);
    assert_eq!(l.asked(), 1);
}

#[tokio::test]
async fn a_stepfun_undocumented_or_malformed_usage_route_reads_as_unavailable() {
    for base in ["https://api.stepfun.ai/v1", "https://api.stepfun.com/v1", "https://example.com/step_plan/v1"] {
        let mut l = lookups(vec![], &STEPFUN_KEY);
        l.service = l.service.with_stepfun_base_url(Arc::new(move || Some(base.to_owned())));
        let snapshot = l.service.fetch("stepfun", false).await.unwrap().expect("a snapshot");
        assert!(snapshot["unavailable"]["message"].as_str().is_some_and(|m| !m.is_empty()));
        assert_eq!(l.asked(), 0);
    }

    let mut l_bad = lookups(vec![reply_for(STEPFUN_CHINA_USAGE_URL, 200, "{")], &STEPFUN_KEY);
    l_bad.service = l_bad.service.with_stepfun_base_url(Arc::new(|| Some(STEPFUN_CHINA_PLAN_BASE.to_owned())));
    let snapshot = l_bad.service.fetch("stepfun", false).await.unwrap().expect("a snapshot");
    assert!(snapshot["unavailable"]["message"].as_str().is_some_and(|m| !m.is_empty()));

    let mut l_refused = lookups(
        vec![
            reply_for(STEPFUN_CHINA_USAGE_URL, 401, r#"{"error":{"message":"bad key"}}"#),
            reply_for(STEPFUN_CHINA_USAGE_URL, 401, r#"{"error":{"message":"bad key"}}"#),
        ],
        &STEPFUN_KEY,
    );
    l_refused.service = l_refused.service.with_stepfun_base_url(Arc::new(|| Some(STEPFUN_CHINA_PLAN_BASE.to_owned())));
    let snapshot = l_refused.service.fetch("stepfun", false).await.unwrap().expect("a snapshot");
    assert_eq!(snapshot["unavailable"]["status"], 401);
    l_refused.service.fetch("stepfun", false).await.unwrap();
    assert_eq!(l_refused.asked(), 2, "a refusal is not cached");
}

#[tokio::test]
async fn a_stepfun_snapshot_is_invalidated_when_the_base_url_changes() {
    let mut l = lookups(vec![reply_for(STEPFUN_CHINA_USAGE_URL, 200, STEPFUN_PLAN)], &STEPFUN_KEY);
    l.service = l.service.with_stepfun_base_url(Arc::new(|| Some("https://api.stepfun.ai/v1".to_owned())));
    let initial = l.service.fetch("stepfun", false).await.unwrap().expect("an unavailable snapshot on a pay-as-you-go base");
    assert!(initial.get("unavailable").is_some());
    assert_eq!(l.asked(), 0);
    l.service = l.service.with_stepfun_base_url(Arc::new(|| Some(STEPFUN_CHINA_PLAN_BASE.to_owned())));
    assert!(l.service.cached("stepfun", true).await.is_none());
    let plan = l.service.fetch("stepfun", false).await.unwrap().expect("a plan snapshot after switching to China base");
    assert_eq!(plan["source"], "stepfun-plan-usage");
    assert_eq!(l.asked(), 1);
    assert!(l.service.cached("stepfun", true).await.is_some());
    l.service = l.service.with_stepfun_base_url(Arc::new(|| Some("https://api.stepfun.ai/step_plan/v1".to_owned())));
    assert!(l.service.cached("stepfun", true).await.is_none());
}

#[tokio::test]
async fn an_in_band_unavailable_snapshot_is_cached_for_five_minutes() {
    let gemini_key = [("GEMINI_API_KEY", "gemini-test-key")];
    let l = lookups(vec![reply(200, r#"{"models":[]}"#), reply(200, r#"{"models":[]}"#)], &gemini_key);
    let snapshot = l.service.fetch("gemini", false).await.unwrap().expect("a snapshot");
    assert!(snapshot.get("unavailable").is_some());
    l.service.fetch("gemini", false).await.unwrap();
    assert_eq!(l.asked(), 1, "gemini unavailable snapshot is served from cache for five minutes");
    l.now.fetch_add(30 * 60_000, Ordering::SeqCst);
    assert!(l.service.cached("gemini", true).await.is_some(), "gemini unavailable snapshot stays available as stale for an hour");
}

#[tokio::test]
async fn a_deepseek_lookup_sends_the_key_and_reports_the_dollar_balance_to_four_places() {
    let l = lookups(vec![reply(200, BALANCE)], &KEY);
    let snapshot = l.service.fetch("deepseek", false).await.unwrap().expect("a snapshot");
    assert_eq!(snapshot["balance"]["remainingUsd"], 12.3457);
    assert_eq!((snapshot["balance"]["currency"].clone(), snapshot["available"].clone()), (json!("USD"), json!(true)));
    let seen = l.net.seen.lock().unwrap();
    let (request, exchange) = &seen[0];
    let bearer = request.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("authorization")).map(|(_, v)| v.as_str());
    assert_eq!(bearer, Some("Bearer deepseek-test-key"));
    assert_eq!(exchange.liveness.total_deadline(), Some(Duration::from_millis(6_500)));
}

#[tokio::test]
async fn a_provider_without_a_key_has_no_snapshot_and_asks_nobody() {
    let l = lookups(vec![reply(200, BALANCE)], &[]);
    assert_eq!(l.service.fetch("deepseek", false).await.unwrap(), None);
    assert_eq!(l.asked(), 0);
}

#[tokio::test]
async fn a_snapshot_is_served_from_the_cache_for_five_minutes_and_a_forced_lookup_asks_again() {
    let l = lookups(vec![reply(200, BALANCE), reply(200, BALANCE), reply(200, BALANCE)], &KEY);
    l.service.fetch("deepseek", false).await.unwrap();
    l.now.fetch_add(5 * 60_000, Ordering::SeqCst);
    l.service.fetch("deepseek", false).await.unwrap();
    assert_eq!(l.asked(), 1, "exactly five minutes old is still live");
    l.now.fetch_add(1, Ordering::SeqCst);
    l.service.fetch("deepseek", false).await.unwrap();
    assert_eq!(l.asked(), 2, "a millisecond older is asked again");
    l.service.fetch("deepseek", true).await.unwrap();
    assert_eq!(l.asked(), 3, "force skips the cache");
}

#[tokio::test]
async fn a_stale_snapshot_is_still_offered_for_an_hour_when_staleness_is_allowed() {
    let l = lookups(vec![reply(200, BALANCE)], &KEY);
    l.service.fetch("deepseek", false).await.unwrap();
    l.now.fetch_add(30 * 60_000, Ordering::SeqCst);
    assert!(l.service.cached("deepseek", false).await.is_none());
    assert!(l.service.cached("deepseek", true).await.is_some());
    l.now.fetch_add(31 * 60_000, Ordering::SeqCst);
    assert!(l.service.cached("deepseek", true).await.is_none(), "an hour is the limit");
}

#[tokio::test]
async fn a_snapshot_measured_under_another_key_is_not_served_after_the_key_changes() {
    let l = lookups(vec![reply(200, BALANCE), reply(200, BALANCE)], &[]);
    l.vault.set("agent.deepseek.apiKey", "old-key").await.unwrap();
    l.service.fetch("deepseek", false).await.unwrap().expect("a snapshot");
    assert!(l.service.cached("deepseek", true).await.is_some());
    l.vault.set("agent.deepseek.apiKey", "new-key").await.unwrap();
    assert!(l.service.cached("deepseek", true).await.is_none(), "the old key's reading is not the new key's");
    l.service.fetch("deepseek", false).await.unwrap().expect("a snapshot");
    assert_eq!(l.asked(), 2, "the new key is asked, not served from the cache");
    assert!(l.service.cached("deepseek", true).await.is_some());
}

#[tokio::test]
async fn a_refusal_reads_as_an_unavailable_snapshot_that_is_not_cached() {
    let l = lookups(vec![reply(401, r#"{"error":{"message":"bad key"}}"#), reply(401, r#"{"error":{"message":"bad key"}}"#)], &KEY);
    let snapshot = l.service.fetch("deepseek", false).await.unwrap().expect("a snapshot");
    assert_eq!(snapshot["unavailable"]["status"], 401);
    assert_eq!(snapshot["unavailable"]["message"], "bad key");
    l.service.fetch("deepseek", false).await.unwrap();
    assert_eq!(l.asked(), 2, "an unavailable answer is asked again");
}

#[tokio::test]
async fn any_other_failure_is_the_callers_error() {
    let l = lookups(vec![reply(500, "{}")], &KEY);
    let error = l.service.fetch("deepseek", false).await.expect_err("a server error");
    assert_eq!((error.message.as_str(), error.status), ("usage fetch failed (500)", Some(500)));
}
