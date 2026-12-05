//! Which routes refresh the statusline usage reading, what an internal run is, and which stored sessions the user can open.

use mixdog_core_ports::ports::route::Route;
use serde_json::{Value, json};

use super::internal_kind;
use super::is_openable;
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

#[test]
fn the_title_run_is_internal_and_the_users_own_conversation_is_not() {
    assert_eq!(internal_kind("session-title"), "session-title");
    assert_eq!(internal_kind(" Session-Title "), "session-title");
    assert_eq!(internal_kind(""), "");
}

#[test]
fn an_internal_run_is_never_openable_and_an_agent_child_is_when_an_owner_links_it() {
    assert!(!is_openable(&json!("not a row"), ""));
    let child = json!({ "agent": "reviewer", "ownerSessionId": "r_owner", "owner": "agent" });
    assert!(is_openable(&child, ""), "its own owner link");
    let unlinked = json!({ "agent": "reviewer", "owner": "agent" });
    assert!(is_openable(&unlinked, "r_owner"), "the request names the owner");
    let title = json!({ "agent": "reviewer", "ownerSessionId": "r_owner", "sourceType": "session-title" });
    assert!(!is_openable(&title, "r_owner"));
}

fn field_f64(value: &Value, key: &str) -> Option<f64> {
    value[key].as_f64()
}

#[test]
fn quota_windows_are_labelled_by_their_key_or_position_and_carry_the_figures_they_state() {
    use super::dashboard::normalise_windows;
    let by_key = normalise_windows(Some(&json!({ "five_hour": { "limitUsd": 10, "used_usd": 2.5, "reset_at": 1700 } })), "src");
    assert_eq!(by_key.len(), 1);
    assert_eq!((by_key[0]["label"].as_str(), by_key[0]["source"].as_str()), (Some("FIVE_HOUR"), Some("src")));
    assert_eq!((field_f64(&by_key[0], "limitUsd"), field_f64(&by_key[0], "usedUsd"), field_f64(&by_key[0], "resetAt")), (Some(10.0), Some(2.5), Some(1700.0)));
    assert_eq!(field_f64(&by_key[0], "usedPct"), Some(25.0), "derived from the used and limit amounts");

    let listed = normalise_windows(Some(&json!([{ "name": "weekly", "remainingUsd": 3 }, { "cost_usd": 1, "source": "own" }, "junk"])), "src");
    assert_eq!(listed.iter().map(|w| w["label"].as_str().unwrap()).collect::<Vec<_>>(), ["WEEKLY", "W2"]);
    assert_eq!(field_f64(&listed[0], "remainingUsd"), Some(3.0));
    assert_eq!((listed[1]["source"].as_str(), field_f64(&listed[1], "usedUsd")), (Some("own"), Some(1.0)));
    assert!(normalise_windows(None, "src").is_empty());
}

#[tokio::test]
async fn stepfun_plan_expiry_and_currency_reach_dashboard_rows() {
    use super::dashboard::{DashboardOptions, apply_known_remaining, base_row, create_usage_dashboard, normalise_windows, snapshot_remaining};
    let windows = normalise_windows(
        Some(&json!([{ "label": "PLAN", "source": "stepfun-plan-usage", "usedPct": 0.083295125, "expiresAt": 1798972983000i64 }])),
        "stepfun-plan-usage",
    );
    assert_eq!(windows[0]["usedPct"], 0.083295125);
    assert_eq!(windows[0]["expiresAt"], 1798972983000i64);
    assert!(windows[0].get("resetAt").is_none());
    let usd = snapshot_remaining(Some(&json!({ "balance": { "remainingUsd": 12.34, "currency": "USD", "source": "stepfun-balance" } }))).unwrap();
    let mut row = base_row(&json!({ "id": "stepfun" }), "api", &json!({}));
    apply_known_remaining(&mut row, &usd, false);
    assert_eq!((row["remainingUsd"].clone(), row["includeInTotal"].clone(), row["primary"].clone()), (json!(12.34), json!(true), json!("$12")));
    let usd_row = row.clone();
    let cny = snapshot_remaining(Some(&json!({ "balance": { "remainingAmount": 12.34, "currency": "CNY", "source": "stepfun-balance" } }))).unwrap();
    let mut row = base_row(&json!({ "id": "stepfun" }), "api", &json!({ "limitUsd": 5 }));
    apply_known_remaining(&mut row, &cny, false);
    assert_eq!(
        (
            row["remainingAmount"].clone(),
            row["currency"].clone(),
            row["remainingUsd"].clone(),
            row["includeInTotal"].clone(),
            row["totalBucket"].clone(),
            row["primary"].clone()
        ),
        (json!(12.34), json!("CNY"), Value::Null, json!(false), Value::Null, json!("¥12.34"))
    );
    assert_eq!(super::dashboard::row_tone(&row), "ok");
    let low_cny = snapshot_remaining(Some(&json!({ "balance": { "remainingAmount": 0.50, "currency": "CNY", "source": "stepfun-balance" } }))).unwrap();
    let mut low_row = base_row(&json!({ "id": "stepfun" }), "api", &json!({}));
    apply_known_remaining(&mut low_row, &low_cny, false);
    assert_eq!(super::dashboard::row_tone(&low_row), "ok");
    assert_eq!(low_row["primary"], "¥0.50");
    let total = super::dashboard::usage_dashboard_snapshot(&[usd_row, row], 1, false, false);
    assert_eq!(total["total"]["knownRemainingUsd"], 12.34);
    assert_eq!(total["total"]["apiVerifiedRemainingUsd"], 12.34);
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let accounts = mixdog_ai::accounts::AccountStore::new(
        dir.path().to_path_buf(),
        mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io },
    );
    let setup = json!({ "api": [{ "id": "stepfun", "authenticated": true }], "oauth": [] });
    let dashboard =
        create_usage_dashboard(&json!({ "providers": { "stepfun": { "limitUsd": 5 } } }), &setup, &DashboardOptions::default(), 1, &Quotas, &accounts).await;
    let row = &dashboard["rows"][0];
    assert_eq!((row["status"].clone(), row["primary"].clone()), (json!("unavailable"), json!("-")));
    assert_eq!(row["source"], "stepfun-unavailable");
    assert_eq!(row["detail"], "StepFun account balance is unavailable.");
}

#[test]
fn only_a_subscription_account_that_has_the_feature_shows_credits() {
    use super::dashboard::credits_from_snapshot;
    let openai = credits_from_snapshot("openai-oauth", Some(&json!({ "balance": { "unit": "credits", "remainingCredits": 5 } }))).unwrap();
    assert_eq!((openai["unit"].as_str(), field_f64(&openai, "balance")), (Some("credits"), Some(5.0)));
    let unlimited = credits_from_snapshot("openai-oauth", Some(&json!({ "balance": { "unit": "credits", "unlimited": true } }))).unwrap();
    assert_eq!((unlimited["balance"].clone(), unlimited["unlimited"].clone()), (Value::Null, json!(true)));
    assert!(credits_from_snapshot("openai-oauth", Some(&json!({ "balance": { "unit": "usd", "remainingCredits": 5 } }))).is_none());
    assert!(credits_from_snapshot("openai-oauth", Some(&json!({ "balance": { "unit": "credits", "remainingCredits": 0 } }))).is_none());

    let spend = credits_from_snapshot("anthropic-oauth", Some(&json!({ "balance": { "remainingUsd": 7, "budgetUsd": 20, "spentUsd": 13 } }))).unwrap();
    assert_eq!(
        (spend["unit"].as_str(), field_f64(&spend, "balance"), field_f64(&spend, "monthlyLimit"), field_f64(&spend, "spent")),
        (Some("usd"), Some(7.0), Some(20.0), Some(13.0))
    );
    let extra = credits_from_snapshot("anthropic-oauth", Some(&json!({ "quotaWindows": [{ "label": "EXTRA", "limitUsd": 20, "usedUsd": 5 }] }))).unwrap();
    assert_eq!(field_f64(&extra, "balance"), Some(15.0), "the limit less what was spent");
    assert!(credits_from_snapshot("anthropic-oauth", Some(&json!({}))).is_none());
    assert!(credits_from_snapshot("grok-oauth", Some(&json!({ "balance": { "unit": "credits", "remainingCredits": 5 } }))).is_none());
}

struct Quotas;

#[async_trait::async_trait]
impl super::dashboard::UsageSources for Quotas {
    async fn cached_oauth(&self, provider: &str, _: bool) -> Option<Value> {
        (provider == "grok-oauth").then(|| json!({ "credentialStamp": "0123456789abcdef", "quotaWindows": [{ "label": "5h", "usedPct": 50 }] }))
    }
    fn oauth_provider_ready(&self, _: &str) -> bool {
        false
    }
    async fn fetch_oauth(&self, _: &str, _: bool) -> Result<Option<Value>, String> {
        Ok(None)
    }
    async fn cached_api(&self, _: &str) -> Option<Value> {
        None
    }
    async fn fetch_api(&self, provider: &str, _: bool) -> Result<Option<Value>, String> {
        Ok((provider == "stepfun").then(|| {
            json!({
                "source": "stepfun-unavailable",
                "unavailable": { "message": "StepFun account balance is unavailable." }
            })
        }))
    }
}

struct FailingStepFun;

#[async_trait::async_trait]
impl super::dashboard::UsageSources for FailingStepFun {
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
        (provider == "stepfun").then(|| json!({ "balance": { "remainingUsd": 12.34, "currency": "USD" } }))
    }
    async fn fetch_api(&self, _: &str, _: bool) -> Result<Option<Value>, String> {
        Err("StepFun usage fetch failed (500)".to_owned())
    }
}

#[tokio::test]
async fn a_stepfun_fetch_error_is_unavailable_instead_of_hidden_or_stale() {
    use super::dashboard::{DashboardOptions, create_usage_dashboard};
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let accounts = mixdog_ai::accounts::AccountStore::new(
        dir.path().to_path_buf(),
        mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io },
    );
    let dashboard = create_usage_dashboard(
        &json!({ "providers": { "stepfun": { "limitUsd": 5 } } }),
        &json!({ "api": [{ "id": "stepfun", "authenticated": true }], "oauth": [] }),
        &DashboardOptions { refresh: true, ..DashboardOptions::default() },
        1,
        &FailingStepFun,
        &accounts,
    )
    .await;
    let row = &dashboard["rows"][0];
    assert_eq!((row["status"].clone(), row["source"].clone()), (json!("unavailable"), json!("stepfun-unavailable")));
    assert_eq!(row["detail"], "StepFun usage fetch failed (500)");
    assert_eq!((row["remainingUsd"].clone(), row["primary"].clone()), (Value::Null, json!("-")));
}

#[tokio::test]
async fn stepfun_dashboard_peak_status_follows_the_saved_channel_and_clock() {
    use super::dashboard::{DashboardOptions, create_usage_dashboard};
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let accounts = mixdog_ai::accounts::AccountStore::new(
        dir.path().to_path_buf(),
        mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io },
    );
    let setup = json!({"api":[{"id":"stepfun","authenticated":true}],"oauth":[]});
    let plan = create_usage_dashboard(
        &json!({"providers":{"stepfun":{"baseURL":"https://api.stepfun.ai/step_plan/v1"}}}),
        &setup,
        &DashboardOptions { preview: true, ..DashboardOptions::default() },
        1_796_605_200_000,
        &Quotas,
        &accounts,
    )
    .await;
    assert_eq!(plan["rows"][0]["peak"], json!({"eligible":true,"active":true,"endsAt":1_796_616_000_000_u64,"nextStartAt":1_796_623_200_000_u64}));
    let payg = create_usage_dashboard(
        &json!({"providers":{"stepfun":{"baseURL":"https://api.stepfun.ai/v1"}}}),
        &setup,
        &DashboardOptions { preview: true, ..DashboardOptions::default() },
        1_796_605_200_000,
        &Quotas,
        &accounts,
    )
    .await;
    assert!(payg["rows"][0].get("peak").is_none());
}

#[tokio::test]
async fn a_dashboard_row_says_what_its_provider_could_be_asked() {
    use super::dashboard::{DashboardOptions, create_usage_dashboard};
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let accounts = mixdog_ai::accounts::AccountStore::new(
        dir.path().to_path_buf(),
        mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io },
    );
    let setup = json!({
        "api": [{ "id": "openai", "authenticated": false }, { "id": "deepseek", "authenticated": true }],
        "oauth": [{ "id": "grok-oauth", "authenticated": true }, { "id": "mimo-oauth", "authenticated": true }],
    });
    let read = |preview: bool| {
        let (setup, accounts) = (&setup, &accounts);
        async move {
            let options = DashboardOptions { preview, ..DashboardOptions::default() };
            create_usage_dashboard(&json!({}), setup, &options, 1, &Quotas, accounts).await
        }
    };
    let shown = |dashboard: &Value, id: &str| {
        let row = dashboard["rows"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap().clone();
        ["status", "source", "sourceLabel", "primary", "detail", "tone"].map(|key| row[key].as_str().unwrap().to_owned())
    };
    let dashboard = read(false).await;
    assert_eq!(shown(&dashboard, "openai"), ["missing", "not-configured", "no key", "not configured", "Configure auth", "missing"]);
    assert_eq!(shown(&dashboard, "deepseek"), ["hidden", "provider-hidden", "unavailable", "-", "DeepSeek balance unavailable", "warn"]);
    assert_eq!(shown(&dashboard, "grok-oauth"), ["partial", "provider-api", "API window", "5H 50%", "subscription quota", "warn"]);
    assert_eq!(shown(&dashboard, "mimo-oauth"), ["hidden", "usage-disabled", "disabled", "", "No current usage query result", "warn"]);

    let row = |id: &str| dashboard["rows"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap().clone();
    assert_eq!(row("grok-oauth")["credentialStamp"], "0123456789abcdef", "a row names the account its reading was measured for");
    assert!(row("mimo-oauth").get("credentialStamp").is_none(), "a reading with no stamp names no account");

    let preview = read(true).await;
    assert_eq!(shown(&preview, "grok-oauth"), ["checking", "checking", "checking", "", "Checking provider usage", "ok"]);
    assert_eq!(preview["refresh"], false);
    assert_eq!(preview["checking"], true);
}
