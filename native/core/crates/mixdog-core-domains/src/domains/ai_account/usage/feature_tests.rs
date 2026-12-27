//! Which routes refresh the statusline usage reading, what an internal run is, and which stored sessions the user can open.

use mixdog_core_ports::ports::route::Route;
use serde_json::{Value, json};

use super::sources::statusline_target;

fn route(value: Value) -> Route {
    value.as_object().cloned().unwrap()
}

#[test]
fn only_a_registered_oauth_provider_refreshes_the_reading() {
    let registered = |name: &str| name == "openai-oauth";
    assert_eq!(
        statusline_target(&route(json!({ "provider": "openai-oauth", "model": "gpt-x" })), &registered),
        Some(("openai-oauth".to_owned(), "gpt-x".to_owned()))
    );
    assert_eq!(
        statusline_target(&route(json!({ "provider": " openai-oauth ", "model": " m " })), &registered),
        Some(("openai-oauth".to_owned(), "m".to_owned())),
        "names are trimmed"
    );
    assert_eq!(statusline_target(&route(json!({ "provider": "openai", "model": "m" })), &|_| true), None, "an API-key provider has no reading");
    assert_eq!(
        statusline_target(&route(json!({ "provider": "anthropic-oauth", "model": "m" })), &registered),
        None,
        "an unregistered one has nothing to refresh"
    );
    assert_eq!(statusline_target(&route(json!({})), &|_| true), None);
}

struct StepFunQuotas(Value);

#[async_trait::async_trait]
impl super::dashboard::UsageSources for StepFunQuotas {
    async fn cached_oauth(&self, _: &str, _: bool) -> Option<Value> {
        None
    }
    fn oauth_provider_ready(&self, _: &str) -> bool {
        false
    }
    async fn fetch_oauth(&self, _: &str, _: bool) -> Result<Option<Value>, String> {
        Ok(None)
    }
    async fn cached_api(&self, provider: &str) -> Option<Value> {
        (provider == "stepfun").then(|| self.0.clone())
    }
    async fn fetch_api(&self, _: &str, _: bool) -> Result<Option<Value>, String> {
        Ok(None)
    }
}

#[tokio::test]
async fn stepfun_plan_windows_and_exhausted_quota_reach_the_dashboard() {
    use super::dashboard::{DashboardOptions, create_usage_dashboard};
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let accounts = mixdog_ai::accounts::AccountStore::new(
        dir.path().to_path_buf(),
        mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io },
    );
    let setup = json!({ "api": [{ "id": "stepfun", "authenticated": true }], "oauth": [] });

    let plan = create_usage_dashboard(
        &json!({}),
        &setup,
        &DashboardOptions::default(),
        1,
        &StepFunQuotas(json!({
            "source": "stepfun-plan-usage",
            "quotaAllowed": true,
            "quotaWindows": [{ "label": "PLAN", "source": "stepfun-plan-usage", "usedPct": 38.56, "expiresAt": 1769875200000i64 }]
        })),
        &accounts,
    )
    .await;
    assert_eq!(plan["rows"][0]["windows"][0]["usedPct"], 38.56);
    assert_eq!(plan["rows"][0]["windows"][0]["expiresAt"], 1769875200000i64);
    assert_eq!(plan["rows"][0]["quotaAllowed"], true);
    assert_eq!(plan["rows"][0]["detail"], "provider quota");
    assert_eq!(plan["rows"][0]["tone"], "warn");

    let topup_allowed = create_usage_dashboard(
        &json!({}),
        &setup,
        &DashboardOptions::default(),
        1,
        &StepFunQuotas(json!({
            "source": "stepfun-plan-usage",
            "quotaAllowed": true,
            "quotaWindows": [
                { "label": "PLAN", "source": "stepfun-plan-usage", "usedPct": 100.0, "expiresAt": 1769875200000i64 },
                { "label": "TOP UP", "source": "stepfun-plan-usage", "usedPct": 20.0 }
            ]
        })),
        &accounts,
    )
    .await;
    let allowed_row = &topup_allowed["rows"][0];
    assert_eq!(allowed_row["windows"].as_array().unwrap().len(), 2);
    assert_eq!(
        (allowed_row["primary"].clone(), allowed_row["detail"].clone(), allowed_row["quotaAllowed"].clone(), allowed_row["tone"].clone()),
        (json!("PLAN 100% · TOP UP 20%"), json!("Requests allowed"), json!(true), json!("warn"))
    );

    let exhausted = create_usage_dashboard(
        &json!({}),
        &setup,
        &DashboardOptions::default(),
        1,
        &StepFunQuotas(json!({
            "source": "stepfun-plan-usage",
            "quotaAllowed": false,
            "quotaWindows": [{ "label": "PLAN", "source": "stepfun-plan-usage", "usedPct": 100.0, "expiresAt": 1769875200000i64 }]
        })),
        &accounts,
    )
    .await;
    let row = &exhausted["rows"][0];
    assert_eq!(
        (row["status"].clone(), row["primary"].clone(), row["detail"].clone(), row["quotaAllowed"].clone(), row["tone"].clone()),
        (json!("partial"), json!("PLAN 100%"), json!("Quota exhausted"), json!(false), json!("danger"))
    );
}
