use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc, Weekday};
use serde::Serialize;
use serde_json::{Map, Value};

use super::stepfun::{DEFAULT_BASE_URL, StepFunChannel, StepFunRoute};

pub const STEPFUN_PEAK_PROVIDER: &str = "stepfun";
pub const STEPFUN_PEAK_MODELS: [&str; 2] = ["step-5", "step-5-preview"];
pub const STEPFUN_PEAK_MULTIPLIER: u32 = 2;
pub const STEPFUN_PEAK_SWITCH_KIND: &str = "stepfun_peak_switch";
pub const STEPFUN_PEAK_SWITCH_REASON: &str = "peak 2x hours";
pub const STEPFUN_PEAK_SWITCH_REFUSAL: &str = "StepFun peak 2x hours are active.";
pub const STEPFUN_PEAK_PAUSE_REASON: &str = "stepfun_peak_paused";

const BEIJING: FixedOffset = FixedOffset::east_opt(8 * 60 * 60).expect("UTC+8");
const WINDOWS: [(NaiveTime, NaiveTime); 2] = [
    (NaiveTime::from_hms_opt(9, 0, 0).expect("09:00"), NaiveTime::from_hms_opt(12, 0, 0).expect("12:00")),
    (NaiveTime::from_hms_opt(14, 0, 0).expect("14:00"), NaiveTime::from_hms_opt(18, 0, 0).expect("18:00")),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepFunPeakStatus {
    pub eligible: bool,
    pub active: bool,
    pub ends_at: Option<u64>,
    pub next_start_at: u64,
}

impl StepFunPeakStatus {
    pub fn to_value(self) -> Value {
        serde_json::to_value(self).expect("peak status serializes")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepFunPeakPolicyMode {
    #[default]
    Off,
    Pause,
    Switch,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepFunPeakAlternate {
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl StepFunPeakAlternate {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("peak alternate serializes")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepFunPeakPolicy {
    pub mode: StepFunPeakPolicyMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternate: Option<StepFunPeakAlternate>,
}

impl StepFunPeakPolicy {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("peak policy serializes")
    }

    pub fn from_config(config: &Map<String, Value>) -> Self {
        config
            .get("providers")
            .and_then(|providers| providers.get(STEPFUN_PEAK_PROVIDER))
            .and_then(|provider| provider.get("peakPolicy"))
            .and_then(|policy| Self::parse(policy).ok())
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepFunPeakPolicyError {
    pub path: &'static str,
    pub expected: &'static str,
}

fn invalid(path: &'static str, expected: &'static str) -> StepFunPeakPolicyError {
    StepFunPeakPolicyError { path, expected }
}

fn object<'a>(value: &'a Value, path: &'static str, expected: &'static str) -> Result<&'a Map<String, Value>, StepFunPeakPolicyError> {
    value.as_object().ok_or_else(|| invalid(path, expected))
}

impl StepFunPeakPolicy {
    pub fn parse(value: &Value) -> Result<Self, StepFunPeakPolicyError> {
        let policy = object(value, "/policy", "StepFun peak policy is invalid.")?;
        if policy.keys().any(|key| key != "mode" && key != "alternate") {
            return Err(invalid("/policy", "StepFun peak policy is invalid."));
        }
        let mode = match policy.get("mode").and_then(Value::as_str) {
            Some("off") => StepFunPeakPolicyMode::Off,
            Some("pause") => StepFunPeakPolicyMode::Pause,
            Some("switch") => StepFunPeakPolicyMode::Switch,
            _ => return Err(invalid("/policy/mode", "StepFun peak policy mode must be off, pause, or switch.")),
        };
        let alternate = match (mode, policy.get("alternate")) {
            (StepFunPeakPolicyMode::Switch, Some(value)) => {
                let alternate = object(value, "/policy/alternate", "StepFun peak policy alternate is invalid.")?;
                if alternate.keys().any(|key| !matches!(key.as_str(), "provider" | "model" | "effort")) {
                    return Err(invalid("/policy/alternate", "StepFun peak policy alternate is invalid."));
                }
                let provider = alternate
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|provider| !provider.is_empty() && mixdog_js::utf16_len(provider) <= 128)
                    .ok_or_else(|| invalid("/policy/alternate/provider", "StepFun peak policy alternate provider and model are required."))?;
                let model = alternate
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|model| !model.is_empty() && mixdog_js::utf16_len(model) <= 300)
                    .ok_or_else(|| invalid("/policy/alternate/model", "StepFun peak policy alternate provider and model are required."))?;
                if provider == STEPFUN_PEAK_PROVIDER && STEPFUN_PEAK_MODELS.contains(&model) {
                    return Err(invalid("/policy/alternate", "StepFun peak policy alternate must not be a StepFun peak model."));
                }
                let effort = alternate
                    .get("effort")
                    .map(|effort| {
                        effort
                            .as_str()
                            .map(str::trim)
                            .filter(|effort| !effort.is_empty() && mixdog_js::utf16_len(effort) <= 64)
                            .map(str::to_owned)
                            .ok_or_else(|| invalid("/policy/alternate/effort", "StepFun peak policy alternate effort is invalid."))
                    })
                    .transpose()?;
                Some(StepFunPeakAlternate { provider: provider.to_owned(), model: model.to_owned(), effort })
            }
            (StepFunPeakPolicyMode::Switch, None) => {
                return Err(invalid("/policy/alternate", "StepFun peak policy switch mode requires an alternate."));
            }
            (_, Some(_)) => {
                return Err(invalid("/policy/alternate", "StepFun peak policy alternate is only valid in switch mode."));
            }
            (_, None) => None,
        };
        Ok(Self { mode, alternate })
    }
}

fn local(date: NaiveDate, time: NaiveTime) -> DateTime<FixedOffset> {
    BEIJING.from_local_datetime(&date.and_time(time)).single().expect("UTC+8 has no DST")
}

fn millis(time: DateTime<FixedOffset>) -> u64 {
    u64::try_from(time.timestamp_millis()).expect("epoch milliseconds are non-negative")
}

pub fn stepfun_peak_status_at(provider: &str, model: &str, stepfun_base_url: Option<&str>, now_ms: u64) -> Option<StepFunPeakStatus> {
    if provider != STEPFUN_PEAK_PROVIDER || !STEPFUN_PEAK_MODELS.contains(&model) {
        return None;
    }
    let route = StepFunRoute::from_base_url(stepfun_base_url.unwrap_or(DEFAULT_BASE_URL)).ok()?;
    if route.channel != StepFunChannel::StepPlan {
        return None;
    }
    let now = DateTime::<Utc>::from_timestamp_millis(i64::try_from(now_ms).ok()?).map(|now| now.with_timezone(&BEIJING))?;
    let date = now.date_naive();
    let clock = now.time();
    let mut ends_at = None;
    if matches!(date.weekday(), Weekday::Mon | Weekday::Tue | Weekday::Wed | Weekday::Thu | Weekday::Fri) {
        for (start, end) in WINDOWS {
            if clock >= start && clock < end {
                ends_at = Some(millis(local(date, end)));
                break;
            }
        }
    }
    let mut next_start_at = None;
    for day in 0..8 {
        let Some(candidate) = date.checked_add_signed(Duration::days(day)) else { continue };
        if !matches!(candidate.weekday(), Weekday::Mon | Weekday::Tue | Weekday::Wed | Weekday::Thu | Weekday::Fri) {
            continue;
        }
        for (start, _) in WINDOWS {
            let candidate = local(candidate, start);
            if candidate.timestamp_millis() > i64::try_from(now_ms).unwrap_or(i64::MAX) {
                next_start_at = Some(millis(candidate));
                break;
            }
        }
        if next_start_at.is_some() {
            break;
        }
    }
    Some(StepFunPeakStatus { eligible: true, active: ends_at.is_some(), ends_at, next_start_at: next_start_at.expect("a weekday exists within eight days") })
}

pub fn stepfun_peak_status(provider: &str, model: &str, stepfun_base_url: Option<&str>) -> Option<StepFunPeakStatus> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
    stepfun_peak_status_at(provider, model, stepfun_base_url, u64::try_from(now).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PLAN: &str = "https://api.stepfun.ai/step_plan/v1";

    fn status(at: u64) -> StepFunPeakStatus {
        stepfun_peak_status_at("stepfun", "step-5", Some(PLAN), at).unwrap()
    }

    #[test]
    fn peak_schedule_uses_half_open_beijing_weekday_windows() {
        let cases = [
            (1_796_605_200_000, true, Some(1_796_616_000_000), 1_796_623_200_000),
            (1_796_616_000_000, false, None, 1_796_623_200_000),
            (1_796_623_200_000, true, Some(1_796_637_600_000), 1_796_691_600_000),
            (1_796_637_600_000, false, None, 1_796_691_600_000),
        ];
        for (at, active, ends_at, next_start_at) in cases {
            assert_eq!(status(at), StepFunPeakStatus { eligible: true, active, ends_at, next_start_at }, "at {at}");
        }
    }

    #[test]
    fn weekend_and_friday_evening_roll_to_monday_morning() {
        assert_eq!(status(1_796_619_600_000), StepFunPeakStatus { eligible: true, active: false, ends_at: None, next_start_at: 1_796_623_200_000 });
        assert_eq!(status(1_796_983_200_000), StepFunPeakStatus { eligible: true, active: false, ends_at: None, next_start_at: 1_797_210_000_000 });
    }

    #[test]
    fn non_plan_routes_models_and_providers_have_no_peak_status() {
        assert!(stepfun_peak_status_at("stepfun", "step-5", Some("https://api.stepfun.ai/v1"), 1_796_605_200_000).is_none());
        assert!(stepfun_peak_status_at("stepfun", "step-4", Some(PLAN), 1_796_605_200_000).is_none());
        assert!(stepfun_peak_status_at("custom-stepfun", "step-5", Some(PLAN), 1_796_605_200_000).is_none());
    }

    #[test]
    fn peak_policy_validation_matches_the_wire_contract() {
        assert_eq!(StepFunPeakPolicy::parse(&json!({"mode":"pause"})).unwrap().to_value(), json!({"mode":"pause"}));
        let switch = StepFunPeakPolicy::parse(&json!({"mode":"switch","alternate":{"provider":"openai","model":"gpt-5","effort":"high"}})).unwrap();
        assert_eq!(switch.to_value(), json!({"mode":"switch","alternate":{"provider":"openai","model":"gpt-5","effort":"high"}}));
        assert_eq!(
            StepFunPeakPolicy::parse(&json!({"mode":"switch","alternate":{"provider":"stepfun","model":"step-5"}})).unwrap_err().path,
            "/policy/alternate"
        );
        assert_eq!(StepFunPeakPolicy::parse(&json!({"mode":"pause","alternate":{"provider":"openai","model":"gpt-5"}})).unwrap_err().path, "/policy/alternate");
    }
}
