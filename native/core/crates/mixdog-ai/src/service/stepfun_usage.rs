use super::api_usage::{ApiError, Lookup, object};
use super::oauth_usage::UsageHttp;
use crate::providers::stepfun::{Currency, StepFunRoute};
use serde_json::{Value, json};

// The probe reports nine decimal places. One millionth of a percent allows JSON rounding only.
const PERCENT_TOLERANCE: f64 = 0.000001;
const PLAN_UNAVAILABLE: &str = "Step Plan usage is unavailable for this key; pay-as-you-go balance is not shown as a plan quota.";
const BALANCE_UNAVAILABLE: &str = "StepFun account balance is unavailable.";
const UNSUPPORTED_RESPONSE: &str = "StepFun returned an unsupported usage response.";

fn decimal(value: &Value) -> Option<f64> {
    let text = value.as_str()?;
    let text = text.trim();
    if text.is_empty()
        || text.starts_with(['+', '-'])
        || !text.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || text.bytes().filter(|b| *b == b'.').count() > 1
    {
        return None;
    }
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if fraction.is_empty() && text.contains('.') {
        return None;
    }
    let whole: u128 = whole.parse().ok()?;
    let scale = 10u128.checked_pow(fraction.len().try_into().ok()?)?;
    let numerator = whole.checked_mul(scale)?.checked_add(if fraction.is_empty() { 0 } else { fraction.parse::<u128>().ok()? })?;
    let parsed = numerator as f64 / scale as f64;
    parsed.is_finite().then_some(parsed)
}

fn epoch_ms(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_i64()?;
    (n > 0).then_some(n)
}

fn unavailable(reason: &str) -> Value {
    object(vec![("unavailable", object(vec![("message", reason.into())]))])
}

fn refused(route: &StepFunRoute, status: Option<u16>) -> Option<Value> {
    match status {
        Some(401 | 403) => Some(unavailable(&format!("StepFun key rejected for {}; ensure the key and base URL match the same region.", route.origin()))),
        Some(404) => {
            Some(unavailable(if route.channel == crate::providers::stepfun::StepFunChannel::StepPlan { PLAN_UNAVAILABLE } else { BALANCE_UNAVAILABLE }))
        }
        _ => None,
    }
}

pub fn parse_step_plan_usage(data: &Value, _now_ms: i64) -> Result<Value, String> {
    if data.get("schema_version").and_then(Value::as_u64) != Some(1)
        || data.get("plan").and_then(|p| p.get("state")).and_then(Value::as_str) != Some("known")
        || data.get("plan").and_then(|p| p.get("family")).and_then(Value::as_str) != Some("token")
        || data.get("quota").and_then(|q| q.get("state")).and_then(Value::as_str) != Some("known")
    {
        return Err(PLAN_UNAVAILABLE.into());
    }
    let quota = &data["quota"];
    if quota.get("allowed") == Some(&Value::Bool(false)) {
        return Err(PLAN_UNAVAILABLE.into());
    }
    let windows = match quota.get("windows") {
        Some(Value::Array(rows)) if !rows.is_empty() => rows
            .iter()
            .map(|row| {
                let label = row.get("label").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or(UNSUPPORTED_RESPONSE)?;
                let mut window = serde_json::Map::new();
                window.insert("label".into(), json!(label));
                window.insert("source".into(), json!("stepfun-plan-usage"));
                if let Some(pct) = row.get("used_percent").and_then(Value::as_f64).filter(|p| p.is_finite() && (0.0..=100.0).contains(p)) {
                    window.insert("usedPct".into(), json!(pct));
                }
                if let Some(reset) = epoch_ms(row.get("resets_at_ms")) {
                    window.insert("resetAt".into(), json!(reset));
                }
                if let Some(expires) = epoch_ms(row.get("expires_at_ms")) {
                    window.insert("expiresAt".into(), json!(expires));
                }
                if window.len() == 2 {
                    return Err(UNSUPPORTED_RESPONSE.into());
                }
                Ok(Value::Object(window))
            })
            .collect::<Result<Vec<_>, String>>()?,
        Some(Value::Array(_)) => {
            let buckets = quota.get("credit_buckets").and_then(Value::as_array).ok_or(UNSUPPORTED_RESPONSE)?;
            let matches: Vec<_> = buckets.iter().filter(|b| b.get("type").and_then(Value::as_str) == Some("subscription")).collect();
            if matches.len() != 1 {
                return Err(UNSUPPORTED_RESPONSE.into());
            }
            let bucket = matches[0];
            let total = decimal(&bucket["total"]).ok_or(UNSUPPORTED_RESPONSE)?;
            let remaining = decimal(&bucket["remaining"]).ok_or(UNSUPPORTED_RESPONSE)?;
            if remaining > total {
                return Err(UNSUPPORTED_RESPONSE.into());
            }
            let explicit = bucket.get("used_percent").and_then(Value::as_f64).filter(|p| p.is_finite() && (0.0..=100.0).contains(p));
            let used = if total > 0.0 {
                let computed = (1.0 - remaining / total) * 100.0;
                let used = explicit.unwrap_or(computed);
                if (used - computed).abs() > PERCENT_TOLERANCE {
                    return Err(UNSUPPORTED_RESPONSE.into());
                }
                used
            } else {
                explicit.ok_or(UNSUPPORTED_RESPONSE)?
            };
            let expires = epoch_ms(bucket.get("expires_at_ms")).ok_or(UNSUPPORTED_RESPONSE)?;
            let mut window = serde_json::Map::new();
            window.insert("label".into(), json!("PLAN"));
            window.insert("source".into(), json!("stepfun-plan-usage"));
            window.insert("usedPct".into(), json!(used));
            window.insert("expiresAt".into(), json!(expires));
            if let Some(reset) = epoch_ms(bucket.get("resets_at_ms")) {
                window.insert("resetAt".into(), json!(reset));
            }
            vec![Value::Object(window)]
        }
        _ => return Err(UNSUPPORTED_RESPONSE.into()),
    };
    Ok(object(vec![("source", "stepfun-plan-usage".into()), ("quotaWindows", Value::Array(windows))]))
}

pub fn parse_stepfun_balance(data: &Value, currency: Currency, _now_ms: i64) -> Result<Value, String> {
    let remaining = match &data["balance"] {
        Value::Number(number) => number.as_f64().filter(|value| value.is_finite() && *value >= 0.0),
        text => decimal(text),
    }
    .ok_or(BALANCE_UNAVAILABLE)?;
    let mut balance = serde_json::Map::new();
    balance.insert("source".into(), json!("stepfun-balance"));
    balance.insert("currency".into(), json!(currency.code()));
    match currency {
        Currency::Usd => {
            balance.insert("remainingUsd".into(), json!(remaining));
        }
        Currency::Cny => {
            balance.insert("remainingAmount".into(), json!(remaining));
        }
    }
    Ok(object(vec![("source", "stepfun-balance".into()), ("balance", Value::Object(balance))]))
}

pub async fn fetch_stepfun(http: &dyn UsageHttp, key: &str, route: &StepFunRoute, now_ms: i64) -> Lookup {
    let url = route.usage_url();
    let headers = vec![("Accept".to_owned(), "application/json".to_owned()), ("Authorization".to_owned(), format!("Bearer {key}"))];
    let result = http.get(&url, &headers, super::api_usage::FETCH_TIMEOUT).await.map_err(|error| ApiError { status: None, message: error.message, body: None });
    let data = match result {
        Ok(reply) if (200..300).contains(&reply.status) => {
            if reply.body.is_empty() {
                return Ok(Some(unavailable(UNSUPPORTED_RESPONSE)));
            }
            match serde_json::from_str(&reply.body) {
                Ok(data) => data,
                Err(_) => return Ok(Some(unavailable(UNSUPPORTED_RESPONSE))),
            }
        }
        Ok(reply) => {
            let body = serde_json::from_str(&reply.body).ok();
            if let Some(snapshot) = refused(route, Some(reply.status)) {
                return Ok(Some(snapshot));
            }
            let error = ApiError { status: Some(reply.status), message: format!("usage fetch failed ({})", reply.status), body };
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    let parsed = match route.channel {
        crate::providers::stepfun::StepFunChannel::StepPlan => parse_step_plan_usage(&data, now_ms),
        crate::providers::stepfun::StepFunChannel::PayAsYouGo => parse_stepfun_balance(&data, route.currency(), now_ms),
    };
    Ok(Some(match parsed {
        Ok(mut snapshot) => {
            if let Some(row) = snapshot.as_object_mut() {
                row.insert("cachedAt".into(), json!(now_ms));
            }
            snapshot
        }
        Err(reason) => unavailable(&reason),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    const PLAN: &str = r#"{"schema_version":1,"observed_at_ms":1796384207585,"scope":"personal_account","account":{"id":{"redacted":true}},"plan":{"state":"known","family":"token","name":"Token Plan Max Monthly","subscription":{"expires_at_ms":1798972983000}},"quota":{"state":"known","allowed":true,"reason":null,"windows":[],"credit_buckets":[{"type":"subscription","total":"20000000000","remaining":"19983340975","used_percent":0.083295125,"resets_at_ms":null,"expires_at_ms":1798972983000}]}}"#;
    #[test]
    fn live_plan_shape_becomes_one_plan_window() {
        let snapshot = parse_step_plan_usage(&serde_json::from_str(PLAN).unwrap(), 0).unwrap();
        let window = &snapshot["quotaWindows"][0];
        assert_eq!(window["label"], "PLAN");
        assert_eq!(window["source"], "stepfun-plan-usage");
        assert_eq!(window["usedPct"], 0.083295125);
        assert_eq!(window["expiresAt"], 1798972983000i64);
        assert!(window.get("resetAt").is_none());
    }
    #[test]
    fn balances_keep_region_currency_separate() {
        let body = json!({"object":"account","type":"prepaid","balance":12.34,"total_cash_balance":0,"total_voucher_balance":0});
        let usd = parse_stepfun_balance(&body, Currency::Usd, 0).unwrap();
        assert_eq!(usd["balance"]["remainingUsd"], 12.34);
        assert!(usd["balance"].get("remainingAmount").is_none());
        let cny = parse_stepfun_balance(&body, Currency::Cny, 0).unwrap();
        assert_eq!(cny["balance"]["remainingAmount"], 12.34);
        assert_eq!(cny["balance"]["currency"], "CNY");
        assert!(cny["balance"].get("remainingUsd").is_none());
    }
    #[test]
    fn malformed_credits_and_inconsistent_percent_are_unavailable() {
        let mut body: Value = serde_json::from_str(PLAN).unwrap();
        body["quota"]["credit_buckets"][0]["remaining"] = json!("many");
        assert!(parse_step_plan_usage(&body, 0).is_err());
        body["quota"]["credit_buckets"][0]["remaining"] = json!("19983340975");
        body["quota"]["credit_buckets"][0]["used_percent"] = json!(50.0);
        assert!(parse_step_plan_usage(&body, 0).is_err());
    }

    #[test]
    fn zero_total_requires_a_valid_explicit_percentage() {
        let mut body: Value = serde_json::from_str(PLAN).unwrap();
        body["quota"]["credit_buckets"][0]["total"] = json!("0");
        body["quota"]["credit_buckets"][0]["remaining"] = json!("0");
        body["quota"]["credit_buckets"][0]["used_percent"] = Value::Null;
        assert!(parse_step_plan_usage(&body, 0).is_err());
        body["quota"]["credit_buckets"][0]["used_percent"] = json!(0.0);
        let snapshot = parse_step_plan_usage(&body, 0).unwrap();
        assert_eq!(snapshot["quotaWindows"][0]["usedPct"], 0.0);
        body["quota"]["credit_buckets"][0]["used_percent"] = json!(101.0);
        assert!(parse_step_plan_usage(&body, 0).is_err());
    }
}
