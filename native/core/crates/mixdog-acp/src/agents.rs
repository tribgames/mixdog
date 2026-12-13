//! The built-in feature's one object: the presets, whether each agent's CLI is ready, and the
//! agent of every session that runs on one. Everything here is behind the feature's switch.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_ai::accounts::Account;
use mixdog_ai::accounts::Usage;
use mixdog_ai::accounts::Window;
use mixdog_ai::accounts::policy;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_session::session::failure_record::auth_turn_error;
use mixdog_core_session::session::failure_record::classified_turn_error;
use mixdog_core_session::session::failure_record::quota_turn_error;
use mixdog_protocol::ThreadId;
use mixdog_protocol::TurnError;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::connection::Fault;
use crate::files::TextFiles;
use crate::preset::AgentPreset;
use crate::preset::ProcessScope;
use crate::session::AgentSession;
use crate::session::Models;
use crate::session::Open;
use crate::upkeep::Plan;
use crate::upkeep::Slot;

/// The agent's answer to a request it refuses until the user has signed in.
pub(crate) const AUTH_REQUIRED: i64 = -32000;

/// The model id of the agent's own default model, which a route or a call that names no model runs on.
pub const DEFAULT_MODEL: &str = "default";

/// How long a new turn waits for an agent to close a previously cancelled prompt before dropping the stuck session.
const CANCEL_CLOSE_GRACE: Duration = Duration::from_secs(2);

/// What happened to the account an agent's CLI is signed in with, as the core is told of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountEvent {
    /// The account was signed out of, or the feature turned off: nothing read of it stands.
    Left,
    /// A sign-in settled: what was read stands no longer, and the quota is to be read again now.
    SignedIn,
    /// A check found the CLI ready: its quota can be asked now.
    Askable,
}

/// Told (preset id, what happened) of an agent's account.
pub type AccountTold = dyn Fn(&str, AccountEvent) + Send + Sync;

/// Whether an agent's CLI can run a session, each state one the Settings row words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readiness {
    /// Not looked at yet, or being looked at: what an asker is told that does not wait for the check.
    Checking,
    NotInstalled,
    /// The agent's build does not run on this system, and nothing stands in for it.
    Unsupported,
    /// The CLI ran but printed no version.
    VersionUnknown,
    VersionTooOld {
        version: String,
    },
    SignedOut {
        version: String,
        message: String,
    },
    /// The CLI is there and current, and its ACP mode did not start.
    Failed {
        version: Option<String>,
        message: String,
    },
    /// An earlier step of its agent is not done: the feature's own checks leave the CLI alone until it is. `message`
    /// says which step and why.
    Waiting {
        message: String,
    },
    Ready {
        version: String,
        models: Models,
    },
}

impl Readiness {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::NotInstalled => "notInstalled",
            Self::Unsupported => "unsupported",
            Self::VersionUnknown => "versionUnknown",
            Self::VersionTooOld { .. } => "versionTooOld",
            Self::SignedOut { .. } => "signedOut",
            Self::Failed { .. } => "failed",
            Self::Waiting { .. } => "waiting",
            Self::Ready { .. } => "ready",
        }
    }

    fn version(&self) -> Option<&str> {
        match self {
            Self::VersionTooOld { version } | Self::SignedOut { version, .. } | Self::Ready { version, .. } => Some(version),
            Self::Failed { version, .. } => version.as_deref(),
            _ => None,
        }
    }

    fn message(&self) -> Option<&str> {
        match self {
            Self::SignedOut { message, .. } | Self::Failed { message, .. } | Self::Waiting { message } => Some(message),
            _ => None,
        }
    }
}

/// Already-observed state of a preset, without starting a readiness check.
pub(crate) struct ObservedState {
    pub(crate) readiness: Option<Readiness>,
    pub(crate) running: Option<crate::upkeep::Step>,
    /// Set when the CLI is ready but the agent refused the signed-in account.
    pub(crate) refused: Option<String>,
}

/// Why a session has no agent.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// The feature is off.
    Off,
    NotReady(Readiness),
    Fault(Fault),
    /// The session was closed, parked or deleted while its agent started, or the app is stopping.
    Closed,
}

impl Refusal {
    pub fn message(&self, preset: &AgentPreset) -> String {
        let label = &preset.label;
        match self {
            Self::Off => "ACP agents are turned off in Settings.".to_owned(),
            Self::NotReady(Readiness::NotInstalled) => format!("{label} is not installed: `{}` was not found. Install it in Settings.", preset.command),
            Self::NotReady(Readiness::VersionTooOld { version }) => {
                format!("{label} {version} is too old; {} or later is needed. Update it in Settings.", preset.minimum_version)
            }
            Self::NotReady(Readiness::SignedOut { .. }) => format!("{label} is signed out. Sign in to it in Settings."),
            Self::NotReady(Readiness::VersionUnknown) => format!("{label}'s version could not be read."),
            Self::NotReady(Readiness::Unsupported) => format!("{label} ({}) does not run on this computer.", preset.provider),
            Self::NotReady(Readiness::Failed { message, .. }) => format!("{label} did not start: {message}"),
            Self::NotReady(Readiness::Waiting { message }) => message.clone(),
            // Ready is refused only for listing no model the preset runs.
            Self::NotReady(Readiness::Ready { .. }) => format!("{label} is signed in, but it reported no models to run."),
            Self::Closed => format!("The session was closed while {label} started."),
            Self::NotReady(_) => format!("{label} is still being checked."),
            Self::Fault(Fault::Rpc(error)) if error.code == AUTH_REQUIRED => format!("{label} is signed out. Sign in to it in Settings."),
            Self::Fault(fault) => format!("{label}: {fault}"),
        }
    }

    /// Whether the agent is refused to the user for want of a sign-in.
    pub fn signed_out(&self) -> bool {
        matches!(self, Self::NotReady(Readiness::SignedOut { .. })) || matches!(self, Self::Fault(Fault::Rpc(error)) if error.code == AUTH_REQUIRED)
    }

    /// Raw underlying error cause, when the refusal came from a process, RPC, or readiness error rather
    /// than a stock local condition. Preserved even when [`Self::message`] emits a stock fallback sentence.
    pub fn raw_detail(&self) -> Option<String> {
        match self {
            Self::Fault(Fault::Rpc(error)) => {
                let detail = error.data_text();
                let raw = match detail {
                    Some(d) if !d.is_empty() && !error.message.contains(&d) => format!("{}: {d}", error.message),
                    _ => error.message.clone(),
                };
                (!raw.trim().is_empty()).then_some(raw)
            }
            Self::Fault(fault) => Some(fault.to_string()),
            Self::NotReady(Readiness::SignedOut { message, .. } | Readiness::Failed { message, .. } | Readiness::Waiting { message })
                if !message.trim().is_empty() =>
            {
                Some(message.clone())
            }
            _ => None,
        }
    }

    /// Structured localization payload for this refusal, carrying its code, parameters, and any raw cause.
    pub fn notice(&self, preset: &AgentPreset) -> mixdog_agent::env::NoticePayload {
        use mixdog_agent::env::NoticePayload;
        let label = preset.label.as_str();
        let raw = self.raw_detail();
        let payload = match self {
            Self::Off => NoticePayload::new("acp-agent-off"),
            Self::NotReady(Readiness::NotInstalled) => {
                NoticePayload::new("acp-agent-not-installed").param("agent", label).param("command", preset.command.as_str())
            }
            Self::NotReady(Readiness::VersionTooOld { version }) => NoticePayload::new("acp-agent-version-too-old")
                .param("agent", label)
                .param("version", version.as_str())
                .param("minVersion", preset.minimum_version.to_string()),
            Self::NotReady(Readiness::SignedOut { .. }) => NoticePayload::new("acp-agent-signed-out").param("agent", label),
            Self::NotReady(Readiness::VersionUnknown) => NoticePayload::new("acp-agent-version-unknown").param("agent", label),
            Self::NotReady(Readiness::Unsupported) => {
                NoticePayload::new("acp-agent-unsupported").param("agent", label).param("provider", preset.provider.as_str())
            }
            Self::NotReady(Readiness::Failed { .. }) => NoticePayload::new("acp-agent-start-failed").param("agent", label),
            Self::NotReady(Readiness::Waiting { .. }) => NoticePayload::new("acp-agent-waiting").param("agent", label),
            Self::NotReady(Readiness::Ready { .. }) => NoticePayload::new("acp-agent-no-models").param("agent", label),
            Self::Closed => NoticePayload::new("acp-session-closed-starting").param("agent", label),
            Self::NotReady(Readiness::Checking) => NoticePayload::new("acp-agent-checking").param("agent", label),
            Self::Fault(Fault::Rpc(error)) if error.code == AUTH_REQUIRED => NoticePayload::new("acp-agent-signed-out").param("agent", label),
            Self::Fault(_) => NoticePayload::new("acp-agent-fault").param("agent", label),
        };
        match raw {
            Some(detail) => payload.detail(detail),
            None => payload,
        }
    }

    /// Converts this refusal into a typed [`crate::turn::TurnEnd::Failed`] keeping both the auth code and raw cause.
    pub(crate) fn to_turn_end(&self, preset: &AgentPreset) -> crate::turn::TurnEnd {
        crate::turn::TurnEnd::Failed {
            message: self.message(preset),
            code: self.signed_out().then_some(AUTH_REQUIRED),
            reported: false,
            notice: Some(self.notice(preset)),
        }
    }
}

/// The windows of an agent's quota report (the CLI's `command.data`, or the gateway's own summary), each with the
/// models it gates: the CLI names a bucket's fields in its own spelling, which the summary spells differently.
pub fn report_windows(report: &Value) -> Vec<Value> {
    let groups = report.get("groups").and_then(Value::as_array).into_iter().flatten();
    let groups: Vec<Value> = groups
        .map(|group| {
            let buckets = group.get("buckets").and_then(Value::as_array).into_iter().flatten();
            let buckets: Vec<Value> = buckets
                .map(|bucket| {
                    let mut read = serde_json::Map::new();
                    for (ours, theirs) in [
                        ("bucketId", "id"),
                        ("window", "window"),
                        ("remainingFraction", "remaining_fraction"),
                        ("resetTime", "reset_time"),
                        ("displayName", "name"),
                        ("disabled", "disabled"),
                    ] {
                        if let Some(value) = bucket.get(theirs).or_else(|| bucket.get(ours)) {
                            read.insert(ours.to_owned(), value.clone());
                        }
                    }
                    Value::Object(read)
                })
                .collect();
            json!({ "buckets": buckets })
        })
        .collect();
    mixdog_ai::service::usage_antigravity::quota_windows(&json!({ "groups": groups }))
}

/// What a quota report says about a model's active binding windows at `now_ms`.
#[derive(Debug, PartialEq, Eq)]
enum QuotaReading {
    /// At least one binding window covering `model` is exhausted: when it lifts (the latest of the limits holding it),
    /// what those limits cover, and each of them with its own reset.
    Exhausted { reset_at: Option<u64>, scope: Option<mixdog_core_api::domain::provider::QuotaLimitScope>, limits: Vec<SpentLimit> },
    /// No window is exhausted and at least one active binding window covering `model` positively shows remaining room.
    Room,
    /// The report has no active binding window covering `model` (empty, other models only, disabled, or expired).
    Silent,
}

/// One spent limit: the models it covers, and when it lifts (`None`: not known).
type SpentLimit = (mixdog_core_api::domain::provider::QuotaLimitScope, Option<u64>);

fn quota_reading(report: &Value, model: &str, now_ms: i64) -> QuotaReading {
    let windows: Vec<Window> = report_windows(report).into_iter().filter_map(|window| serde_json::from_value::<Window>(window).ok()).collect();
    let account = Account { usage: Some(Usage { windows, checked_at: now_ms }), ..Account::new("default") };
    if policy::account_exhausted(&account, now_ms, model, false) {
        let slice = std::slice::from_ref(&account);
        let reset_at = policy::accounts_reset_at(slice, now_ms, model, false).and_then(|at| u64::try_from(at).ok());
        // Only the limits holding `model`: another spent limit is another group's, with its own reset.
        let limits: Vec<SpentLimit> = policy::account_holds(&account, now_ms, false)
            .into_iter()
            .filter(|hold| policy::scope_covers(&hold.scope, model))
            .map(|hold| (hold.scope, hold.until.and_then(|at| u64::try_from(at).ok())))
            .collect();
        let scope = match limits.as_slice() {
            [] => None,
            [(only, _)] => Some(only.clone()),
            many => Some(mixdog_core_api::domain::provider::QuotaLimitScope::Any { scopes: many.iter().map(|(scope, _)| scope.clone()).collect() }),
        };
        return QuotaReading::Exhausted { reset_at, scope, limits };
    }
    let has_room = account.usage.as_ref().is_some_and(|usage| {
        usage.windows.iter().any(|w| {
            let states_remaining = w.extra.get(mixdog_ai::accounts::REMAINING).and_then(Value::as_f64).is_some_and(|left| left > 0.0);
            w.binding != Some(false)
                && policy::quota_window_applies_to_model(w, model)
                && (states_remaining || w.used_pct.is_some_and(|percent| percent < 100.0))
                && w.reset_at.is_none_or(|reset| reset == 0 || reset > now_ms)
        })
    });
    if has_room { QuotaReading::Room } else { QuotaReading::Silent }
}

#[cfg(test)]
fn exhausted_until(report: &Value, model: &str, now_ms: i64) -> Option<(Option<u64>, Option<mixdog_core_api::domain::provider::QuotaLimitScope>)> {
    match quota_reading(report, model, now_ms) {
        QuotaReading::Exhausted { reset_at, scope, .. } => Some((reset_at, scope)),
        QuotaReading::Room | QuotaReading::Silent => None,
    }
}

/// What a failure the agent itself reported for the prompt is checked against: the account's quota, read now.
pub struct QuotaCheck<'a> {
    /// The model the route names; [`DEFAULT_MODEL`] runs the one the agent is on.
    pub model: &'a str,
    /// The model the agent is on, when it is running.
    pub current: Option<&'a str>,
    pub now_ms: i64,
    /// The turn's stop: it ends the read.
    pub stop: &'a CancellationToken,
}

/// Parses a reset instant (epoch ms) from `agy_acp_server`'s `quota_errors.py` reset sentence:
/// `"Your limit will reset in <duration>."` or `"Your limit will reset on <Mon> <day>, <year> <HH>:<MM> UTC."`.
fn quota_notice_reset_at(message: &str, now_ms: i64) -> Option<u64> {
    let tail = message.trim().split_once("Your limit will reset ")?.1.strip_suffix('.')?.trim();
    if let Some(duration) = tail.strip_prefix("in ") {
        let mut total_secs: i64 = 0;
        let mut count = 0usize;
        for part in duration.split(',') {
            let mut words = part.split_whitespace();
            let amount: i64 = words.next()?.parse().ok()?;
            let unit = words.next()?;
            if amount <= 0 || words.next().is_some() {
                return None;
            }
            let unit_secs = match unit {
                "day" | "days" => 86_400,
                "hour" | "hours" => 3_600,
                "minute" | "minutes" => 60,
                "second" | "seconds" => 1,
                _ => return None,
            };
            total_secs = total_secs.checked_add(amount.checked_mul(unit_secs)?)?;
            count += 1;
        }
        if count == 0 {
            return None;
        }
        return now_ms.checked_add(total_secs.checked_mul(1_000)?).and_then(|at| u64::try_from(at).ok());
    }
    if let Some(moment) = tail.strip_prefix("on ") {
        let moment = moment.strip_suffix(" UTC")?;
        let mut parts = moment.split_whitespace();
        let month = match parts.next()? {
            "Jan" => 1u32,
            "Feb" => 2,
            "Mar" => 3,
            "Apr" => 4,
            "May" => 5,
            "Jun" => 6,
            "Jul" => 7,
            "Aug" => 8,
            "Sep" => 9,
            "Oct" => 10,
            "Nov" => 11,
            "Dec" => 12,
            _ => return None,
        };
        let day: u32 = parts.next()?.strip_suffix(',')?.parse().ok()?;
        let year: i64 = parts.next()?.parse().ok()?;
        let (hh, mm) = parts.next()?.split_once(':')?;
        if parts.next().is_some() || year < 1970 || year > 9999 {
            return None;
        }
        let hour: i64 = hh.parse().ok()?;
        let minute: i64 = mm.parse().ok()?;
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let max_day = match month {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        if day == 0 || day > max_day || !(0..24).contains(&hour) || !(0..60).contains(&minute) {
            return None;
        }
        let y = if month <= 2 { year - 1 } else { year };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400) as u64;
        let doy = (153 * u64::from(if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + u64::from(day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe as i64 - 719_468;
        let secs = days.checked_mul(86_400)?.checked_add(hour * 3_600 + minute * 60)?;
        return secs.checked_mul(1_000).and_then(|at| u64::try_from(at).ok());
    }
    None
}

impl Agents {
    /// The failure of a turn on `preset`'s agent as the run reports it. An agent that is signed out (`code` is
    /// [`AUTH_REQUIRED`]) fails as a provider's authentication does. With a `check`, a failure the agent reported fails as
    /// a spent quota does when the account's quota, read within the provider's own request time, shows the window of
    /// `check.model` exhausted, with that window's reset time; when the agent sent its verbatim in-band quota notice and
    /// the quota report either could not be read or says nothing about that model, the notice itself still establishes
    /// the quota stop and any reset time it states (only a report that positively shows room for the model overrides the
    /// notice). A read that is stopped, times out or fails leaves any other failure as it is, as does every failure with
    /// no `check`: none of them starts a CLI.
    pub async fn failure(self: &Arc<Self>, preset: &AgentPreset, message: String, code: Option<i64>, data: Value, check: Option<QuotaCheck<'_>>) -> TurnError {
        if code == Some(AUTH_REQUIRED) {
            return auth_turn_error(message, &preset.provider, data);
        }
        // The window is the one of the model the agent runs; the stop is the route's, which the session names. What is
        // read or told from here is of the account signed in now, unless it is replaced before the stop is kept.
        let taken = self.next_check.fetch_add(1, Ordering::SeqCst);
        let stopped = async {
            let check = check?;
            let on = if check.model == DEFAULT_MODEL { check.current } else { Some(check.model) };
            let read = match on {
                Some(_) => self.usage_until(preset, check.stop).await,
                None => None,
            };
            let reading = match (read, on) {
                (Some(Ok(report)), Some(on)) => Some(quota_reading(&report, on, check.now_ms)),
                _ => None,
            };
            match reading {
                // A reading that knows no reset leaves the one the agent's own notice states.
                Some(QuotaReading::Exhausted { reset_at, scope, limits }) => Some((
                    check.model,
                    reset_at.or_else(|| preset.quirks.quota_notice(&message).and_then(|notice| quota_notice_reset_at(&notice, check.now_ms))),
                    scope,
                    limits,
                )),
                Some(QuotaReading::Room) => None,
                Some(QuotaReading::Silent) | None if !check.stop.is_cancelled() && preset.quirks.quota_notice(&message).is_some() => {
                    Some((check.model, quota_notice_reset_at(&message, check.now_ms), None, Vec::new()))
                }
                _ => None,
            }
        }
        .await;
        match stopped {
            Some((model, reset_at, scope, limits)) => {
                let info = mixdog_core_api::domain::provider::QuotaExhaustionInfo { reset_at, limit_scope: scope.clone(), hold: None };
                let stop = mixdog_core_ports::ports::route_facts::AgentQuotaStop { info, said: message.clone() };
                if self.record_quota_stop(&preset.id, model, stop, limits, taken) {
                    quota_turn_error(message, &preset.provider, model, reset_at, scope, data)
                } else {
                    classified_turn_error(message, &preset.provider, data)
                }
            }
            None => classified_turn_error(message, &preset.provider, data),
        }
    }

    /// The quota stop on `model` of the agent of `provider`'s routes, in the agent's words; `None` for a route no agent
    /// serves or with no such stop. A stop holds the model it was met on until its reset, and every other model on a
    /// limit holding that model until the latest reset of the limits it is on itself, never another group's. The newest
    /// evidence decides: a stop the agent reported, or the newest reading of the account signed in now (spent until its
    /// reset, or with room); a reading that shows the model still spent and names no reset keeps the one known for it. A
    /// stop is over (its reset `0`) once the account it was met by is left, or a newer reading shows room: a stop kept
    /// from before this process started is over so too, whatever reset it was kept with. Whether a reset has passed is the
    /// reader's to judge, and a stop with no known reset leaves the route's eligibility unknown.
    pub fn quota_stop(&self, provider: &str, model: &str) -> Option<mixdog_core_ports::ports::route_facts::AgentQuotaStop> {
        use mixdog_core_api::domain::provider::QuotaExhaustionInfo;
        use mixdog_core_ports::ports::route_facts::AgentQuotaStop;
        let preset = self.preset_of_route(provider)?;
        let model = route_model(model);
        let source = self.meter(preset).map(|source| source.id.clone());
        let now_ms = crate::image::now_ms();
        let stops = lock(&self.quota_stops);
        // Each stop of the preset holding `model`, with when it holds it until and the number it was recorded at.
        let met = stops
            .stops
            .iter()
            .filter(|((id, _), _)| *id == preset.id)
            .filter_map(|((_, on), kept)| {
                if on == model {
                    return Some((kept.stop.clone(), kept.seen));
                }
                let on_it: Vec<Option<u64>> = kept.limits.iter().filter(|(scope, _)| policy::scope_covers(scope, model)).map(|(_, until)| *until).collect();
                if on_it.is_empty() {
                    return None;
                }
                let mut stop = kept.stop.clone();
                // An ended stop is over for every model it held; else each is held until its own limits lift.
                if stop.info.reset_at != Some(0) {
                    stop.info.reset_at = on_it.into_iter().try_fold(0, |latest: u64, until| until.map(|until| latest.max(until)));
                }
                Some((stop, kept.seen))
            })
            .max_by_key(|(_, seen)| *seen);
        let known = met.as_ref().and_then(|(stop, _)| stop.info.reset_at).filter(|reset| i64::try_from(*reset).is_ok_and(|reset| reset > now_ms));
        let report = source.and_then(|source| stops.reports.get(&source));
        let read = report.filter(|(_, taken)| met.as_ref().is_none_or(|(_, seen)| taken > seen)).and_then(|(report, _)| {
            let over = |reset_at, limit_scope| AgentQuotaStop { info: QuotaExhaustionInfo { reset_at, limit_scope, hold: None }, said: String::new() };
            match quota_reading(report, model, now_ms) {
                QuotaReading::Exhausted { reset_at, scope, .. } => Some(over(reset_at.or(known), scope)),
                QuotaReading::Room if model != DEFAULT_MODEL => Some(over(Some(0), None)),
                QuotaReading::Room | QuotaReading::Silent => None,
            }
        });
        read.or_else(|| met.map(|(stop, _)| stop)).or_else(|| {
            stops
                .accounts
                .contains_key(&preset.id)
                .then(|| AgentQuotaStop { info: QuotaExhaustionInfo { reset_at: Some(0), limit_scope: None, hold: None }, said: String::new() })
        })
    }

    /// Keeps `stop` as the last one `preset_id`'s agent reported for `model`, with the spent `limits` holding `model`
    /// (each with its own reset), numbered after every quota read begun so far, where the account it was met by, as it
    /// stood at `taken` (from [`Self::next_check`], before the stop was read or told), is still the one signed in.
    /// Whether it was kept.
    pub(crate) fn record_quota_stop(
        &self,
        preset_id: &str,
        model: &str,
        stop: mixdog_core_ports::ports::route_facts::AgentQuotaStop,
        limits: Vec<SpentLimit>,
        taken: u64,
    ) -> bool {
        let mut stops = lock(&self.quota_stops);
        if stops.accounts.get(preset_id).is_some_and(|changed| *changed > taken) {
            return false;
        }
        let seen = self.next_check.fetch_add(1, Ordering::SeqCst);
        // A limit whose reading named no reset lifts when the stop says it does, as the agent's notice may.
        let limits = limits.into_iter().map(|(scope, until)| (scope, until.or(stop.info.reset_at))).collect();
        stops.stops.insert((preset_id.to_owned(), route_model(model).to_owned()), KeptStop { stop, limits, seen });
        true
    }

    /// The account of `preset_id` changed: a quota stop it reported or a reading taken of it was of the account before,
    /// and one read or told of it from before now is never kept. Each stop is kept as one whose reset has passed, so a
    /// session that left the route for it reads the route as eligible again.
    pub(crate) fn forget_quota_stops(&self, preset_id: &str) {
        let mut stops = lock(&self.quota_stops);
        stops.accounts.insert(preset_id.to_owned(), self.next_check.fetch_add(1, Ordering::SeqCst));
        stops.reports.remove(preset_id);
        for ((id, _), KeptStop { stop, .. }) in &mut stops.stops {
            if id == preset_id {
                stop.info.reset_at = Some(0);
            }
        }
    }

    /// `report` is the quota of the account `source` runs under now, as the read numbered `taken` (from
    /// [`Self::next_check`], before it asked) found it: a stop it shows room for was met by an account the agent was
    /// signed out of since (a sign-in made outside Mixdog raises no account event) or one whose limit was lifted, and is
    /// over for each preset that reads this quota. A stop recorded after the read began may be newer than what it found,
    /// and stays. A stop of the agent's default model names no model the report could show room for. The report is kept
    /// as the newest reading of the account, unless that account was left since the read began or a read begun after it
    /// was kept already.
    pub(crate) fn end_quota_stops_with_room(&self, source: &AgentPreset, report: &Value, taken: u64) {
        let now_ms = crate::image::now_ms();
        let reads_it = |id: &str| self.parts.presets.iter().any(|other| other.id == id && self.meter(other).is_some_and(|theirs| theirs.id == source.id));
        let mut stops = lock(&self.quota_stops);
        if stops.accounts.get(&source.id).is_some_and(|changed| *changed > taken) {
            return;
        }
        for ((id, model), KeptStop { stop, seen, .. }) in &mut stops.stops {
            if *seen < taken && model != DEFAULT_MODEL && reads_it(id) && quota_reading(report, model, now_ms) == QuotaReading::Room {
                stop.info.reset_at = Some(0);
            }
        }
        if stops.reports.get(&source.id).is_none_or(|(_, kept)| *kept < taken) {
            stops.reports.insert(source.id.clone(), (report.clone(), taken));
        }
    }
}

/// The quota stops the agents reported, and what decides them over.
#[derive(Default)]
pub(crate) struct QuotaStops {
    /// The last stop each agent reported, by preset id and the route's model.
    stops: HashMap<(String, String), KeptStop>,
    /// The number each preset's account last changed at.
    accounts: HashMap<String, u64>,
    /// The newest quota reading of each preset whose quota is read, by that preset's id, with the number of the read
    /// that took it.
    reports: HashMap<String, (Value, u64)>,
}

/// A stop an agent reported, with the spent limits holding its model (each with its own reset) and the
/// [`Agents::next_check`] number it was recorded at, which orders it against the quota reads.
struct KeptStop {
    stop: mixdog_core_ports::ports::route_facts::AgentQuotaStop,
    limits: Vec<SpentLimit>,
    seen: u64,
}

/// The model a route names, the agent's default for a route that names none.
fn route_model(model: &str) -> &str {
    if model.is_empty() { DEFAULT_MODEL } else { model }
}

/// The context window each agent reported on each of its models: preset id, then model, then size.
pub type Windows = HashMap<String, HashMap<String, u64>>;

/// Where an agent's refusal of the signed-in account is kept, so it stands across a restart of the app.
#[async_trait::async_trait]
pub trait Refusals: Send + Sync {
    /// What each agent last said when it refused the account, by preset id.
    async fn read(&self) -> HashMap<String, String>;
    /// Keeps `refusals` as the whole of what is refused now.
    async fn keep(&self, refusals: HashMap<String, String>);
    /// The window each agent last reported for its context, by preset id.
    async fn read_windows(&self) -> Windows;
    /// Keeps `windows` as the whole of what the agents last reported.
    async fn keep_windows(&self, windows: Windows);
}

/// What the agents are built on.
pub struct AgentsParts {
    pub refusals: Arc<dyn Refusals>,
    pub presets: Vec<AgentPreset>,
    pub processes: Arc<dyn ProcessManager>,
    pub files: Arc<dyn TextFiles>,
    /// The lane the images of a tool's result are fitted on for an agent.
    pub fit: Arc<dyn mixdog_core_api::domain::ext::ToolImageFitter>,
    /// The feature's switch, read at every use.
    pub enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Told when a readiness changed (the settings value's change tick).
    pub changed: Arc<dyn Fn() + Send + Sync>,
    /// The folder a CLI's version, install, update, check and sign-in runs start in: none of Mixdog's own.
    pub probe_cwd: std::path::PathBuf,
    /// Where the agent definitions a session's CLI starts with are kept: a folder of this user's own, as a definition
    /// found in a folder others can write would start the CLI with their tools and instructions.
    pub definitions: std::path::PathBuf,
    /// The feature's own folder: the builds of the registry's agents Mixdog installs (`bin/<preset id>/`) and the homes
    /// it keeps for them (`homes/<preset id>/`).
    pub data_dir: std::path::PathBuf,
    /// Root for per-start temporary unpack folders (`pid-<daemon pid>-<n>`), kept under the runtime root / OS temp
    /// rather than `data_dir` so self-extracting servers do not unpack onto a slow data drive.
    pub temp_dir: std::path::PathBuf,
    /// The process environment, for the folders a preset's installer puts its CLI in.
    pub env: Arc<EnvRead>,
    /// The program an agent that takes no HTTP MCP server runs as the stdio end of its session's tool server
    /// ([`crate::mcp_bridge`]); `None` hands such an agent no tools.
    pub mcp_bridge: Option<crate::preset::Command>,
    /// Where the builds of the registry's agents are downloaded from; `None` installs and updates none.
    pub registry: Option<Arc<dyn crate::registry::RegistryFetcher>>,
}

/// Reads one variable of the process environment.
pub type EnvRead = dyn Fn(&str) -> Option<String> + Send + Sync;
/// Starts the turn of a reply an agent began on its own.
type Wake = dyn Fn(&ThreadId) + Send + Sync;
/// Reads a provider's configured default reasoning effort (`providers.<id>.reasoningEffort`).
pub type ProviderEffort = dyn Fn(&str) -> Option<String> + Send + Sync;

pub struct Agents {
    /// Itself, for what runs once a session let go of while busy is idle.
    me: std::sync::Weak<Agents>,
    pub(crate) parts: AgentsParts,
    /// Each preset's CLI: its readiness, its running check and its upkeep.
    pub(crate) slots: Mutex<HashMap<String, Slot>>,
    pub(crate) next_check: AtomicU64,
    /// The window each agent last reported for its context, by preset id: what a route on the agent can be sized within.
    windows: Mutex<Windows>,
    /// The quota stops the agents reported and what decides them over, numbered by [`Self::next_check`]: what a route's
    /// eligibility reads for every session.
    pub(crate) quota_stops: Mutex<QuotaStops>,
    pub(crate) sessions: Mutex<HashMap<ThreadId, Arc<AgentSession>>>,
    /// The one server of each preset whose process serves all its sessions, by preset id, while it starts and runs.
    pub(crate) shared: Mutex<HashMap<String, crate::shared::SharedSlot>>,
    /// Dedicated server process trees currently opening or running ([`ProcessScope::PerSessionServer`] and questions).
    pub(crate) own_servers: Mutex<HashMap<u64, crate::host::OwnHostSlot>>,
    /// The servers that left their preset's slot to the next one because each holds a session it could not release: each
    /// serves only its own sessions until the last leaves it. Changed under `shared`'s lock.
    pub(crate) draining: Mutex<Vec<Arc<crate::shared::SharedServer>>>,
    /// Held while `probe-cache.json` is read or replaced.
    pub(crate) probe_writes: tokio::sync::Semaphore,
    /// Held from a build's unpack until nothing of it writes any more ([`crate::registry::Unpacking`]).
    pub(crate) unpacking: Arc<tokio::sync::Semaphore>,
    /// How often each preset's account changed hands (a sign-in became the agent's, or it signed out), by preset id: what a
    /// server or a check started before the last change learns is of an account left. Never reset.
    pub(crate) accounts: Mutex<HashMap<String, u64>>,
    /// The presets being signed out: no session opens on them until the files of the sign-in are gone.
    pub(crate) signing_out: Mutex<std::collections::HashSet<String>>,
    /// The app is stopping: no server starts from here on.
    pub(crate) stopping: std::sync::atomic::AtomicBool,
    /// Fires when the app begins stopping, cancelling teardown waits such as `session/close`.
    pub(crate) stop_token: CancellationToken,
    /// The stops of servers under way, each resolving once its server has exited: app stop, sign-out and replacements wait for them.
    pub(crate) stops: Mutex<Vec<crate::host::TrackedStop>>,
    /// The threads whose agent is being started, each with its start: one that leaves this map ends where it stands.
    pub(crate) opening: Mutex<HashMap<ThreadId, Start>>,
    /// The threads whose session a retired server held, each being reopened on a new server: a turn of the thread
    /// meanwhile waits for that reopen.
    pub(crate) resuming: Mutex<HashMap<ThreadId, Resuming>>,
    /// What each thread's session carried when its process was let go of while the thread keeps its agent, with that
    /// session's id: the reopen of that session takes it over.
    pub(crate) carried: Mutex<HashMap<ThreadId, (String, crate::session::Carried)>>,
    /// The threads whose Mixdog session unloaded while their agent's session stayed: a retired server does not reopen
    /// theirs before their next turn.
    pub(crate) unloaded: Mutex<std::collections::HashSet<ThreadId>>,
    /// The shared servers each loaded thread had started ahead of its sub-agents' sessions, by preset id.
    pub(crate) ahead: Mutex<HashMap<ThreadId, HashMap<String, AheadSlot>>>,
    /// Providers currently demanded by active New Task drafts (`sync_standby`), remembered so
    /// `PerSessionServer` standbys warm automatically once a preset becomes ready, is enabled, or signs in.
    pub(crate) standby_demand: Mutex<std::collections::HashSet<String>>,
    /// Account epoch captured when an accepted turn reserves a `PerSessionServer` preset before workspace admission,
    /// keyed by thread id as `(preset_id, reservation_id, account_epoch)`.
    pub(crate) reserved_standby_epochs: Mutex<HashMap<ThreadId, (String, u64, u64)>>,
    /// What the user approved for the rest of each thread's session.
    pub(crate) grants: Mutex<HashMap<ThreadId, Arc<Mutex<std::collections::HashSet<mixdog_tools::policy::GrantKey>>>>>,
    /// What each agent said when it refused the signed-in account, by preset id; `None` until it is read from where it is kept.
    refused: Mutex<Option<HashMap<String, String>>>,
    /// The running sign-in of each preset.
    pub(crate) logins: Mutex<HashMap<String, CancellationToken>>,
    /// Told whenever a sign-in's answer stops being one to come ([`Slot::signed_in`] cleared): a settle waits on it.
    pub(crate) sign_in_answers: tokio::sync::Notify,
    /// Told when the account a preset's CLI is signed in with may no longer be the one a quota was read of, and
    /// when the CLI becomes askable for it.
    pub(crate) account_changed: OnceLock<Arc<AccountTold>>,
    /// Serializes quota reads and release across `.await`.
    pub(crate) quota_gate: tokio::sync::Semaphore,
    /// The session the quota is asked on ([`crate::quota`]), between reads; guarded by [`Self::quota_gate`].
    pub(crate) quota: Mutex<Option<Arc<AgentSession>>>,
    /// The server that does not answer the quota command with a quota report: it is not sent it again.
    pub(crate) quota_unread: Mutex<std::sync::Weak<crate::shared::SharedServer>>,
    /// Starts the turn of a reply the agent began on its own; bound once the sessions exist.
    wake: OnceLock<Arc<Wake>>,
    /// Reads `providers.<id>.reasoningEffort` from config; unbound returns `None`.
    provider_effort: OnceLock<Arc<ProviderEffort>>,
    /// The sessions' tools, handed to every agent started once they are bound; unbound, an agent is handed none.
    tools: OnceLock<Arc<dyn crate::mcp::SessionTools>>,
    cancel_close_grace_ms: AtomicU64,
    /// Monotonic counter incremented before any agent session begins opening, so startup reconcile can detect
    /// concurrent session starts without arbitrary sleeps.
    pub(crate) session_open_seq: AtomicU64,
    /// Number of agent session opens currently in flight before their session id is registered.
    pub(crate) in_flight_opens: AtomicUsize,
    /// Active ephemeral sessions (e.g. `ask_once`) not stored in `sessions`, keyed by token id as `(preset_id, session_id)`.
    pub(crate) live_ephemeral: Mutex<HashMap<u64, (String, String)>>,
    /// True when this `Agents` instance borrows another daemon's ACP home (e.g. `mixdog exec`), so it holds
    /// shared OS locks on preset session storage and never runs reconcile.
    pub(crate) shared_home: AtomicBool,
    /// Shared OS locks held by a shared-home (`mixdog exec`) instance per preset id until shutdown/drop.
    pub(crate) shared_storage_locks: Mutex<HashMap<String, crate::files::FileLock>>,
    /// Exit tokens of `Host::Own` (`PerSession`) processes released by thread id, and of the own process trees of sessions
    /// let go of while idle, so delete cleanup and a park can await exit.
    pub(crate) exiting_own: Mutex<HashMap<ThreadId, CancellationToken>>,
    #[cfg(any(test, feature = "test-support"))]
    exiting_own_awaited: Mutex<HashMap<ThreadId, CancellationToken>>,
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Outcome of inspecting a thread's currently running session before opening a replacement.
pub(crate) enum ExistingSession {
    Reuse(Arc<AgentSession>, Option<crate::shared::SessionUse>),
    Open { stored: Option<crate::runs::Stored>, abandoned: bool },
}

/// A thread's start of its agent as [`Agents::opening`] holds it: its number, and what fires once it leaves the map (the
/// thread's close, a newer start, the end of a reopen), which ends the start where it stands.
pub(crate) struct Start {
    id: u64,
    ended: CancellationToken,
}

impl Drop for Start {
    fn drop(&mut self) {
        self.ended.cancel();
    }
}

/// Owned identity of an [`Opening`] that can be checked from background spawn tasks under `shared`'s lock.
#[derive(Clone, Debug)]
pub(crate) struct OpeningId {
    thread: ThreadId,
    id: u64,
}

/// One start of a thread's agent, for as long as it is the thread's current one.
pub(crate) struct Opening<'a> {
    agents: &'a Agents,
    thread: ThreadId,
    id: u64,
    ended: CancellationToken,
}

impl Opening<'_> {
    pub(crate) fn current(&self) -> bool {
        lock(&self.agents.opening).get(&self.thread).is_some_and(|start| start.id == self.id)
    }

    pub(crate) fn token(&self) -> OpeningId {
        OpeningId { thread: self.thread.clone(), id: self.id }
    }
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let mut opening = lock(&self.agents.opening);
        if opening.get(&self.thread).is_some_and(|start| start.id == self.id) {
            opening.remove(&self.thread);
        }
    }
}

/// A reopen of a thread's session a retired server held: the number of its start among the thread's, and what fires
/// once it ended, opened or not.
pub(crate) struct Resuming {
    opening: u64,
    done: CancellationToken,
}

impl Agents {
    pub fn new(parts: AgentsParts) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            parts,
            slots: Mutex::default(),
            next_check: AtomicU64::new(0),
            windows: Mutex::default(),
            quota_stops: Mutex::default(),
            sessions: Mutex::default(),
            shared: Mutex::default(),
            own_servers: Mutex::default(),
            draining: Mutex::default(),
            probe_writes: tokio::sync::Semaphore::new(1),
            unpacking: Arc::new(tokio::sync::Semaphore::new(1)),
            accounts: Mutex::default(),
            signing_out: Mutex::default(),
            stopping: std::sync::atomic::AtomicBool::new(false),
            stop_token: CancellationToken::new(),
            stops: Mutex::default(),
            opening: Mutex::default(),
            resuming: Mutex::default(),
            carried: Mutex::default(),
            unloaded: Mutex::default(),
            ahead: Mutex::default(),
            standby_demand: Mutex::default(),
            reserved_standby_epochs: Mutex::default(),
            grants: Mutex::default(),
            refused: Mutex::default(),
            logins: Mutex::default(),
            sign_in_answers: tokio::sync::Notify::new(),
            account_changed: OnceLock::new(),
            quota_gate: tokio::sync::Semaphore::new(1),
            quota: Mutex::default(),
            quota_unread: Mutex::default(),
            wake: OnceLock::new(),
            provider_effort: OnceLock::new(),
            tools: OnceLock::new(),
            cancel_close_grace_ms: AtomicU64::new(CANCEL_CLOSE_GRACE.as_millis() as u64),
            session_open_seq: AtomicU64::new(0),
            in_flight_opens: AtomicUsize::new(0),
            live_ephemeral: Mutex::default(),
            shared_home: AtomicBool::new(false),
            shared_storage_locks: Mutex::default(),
            exiting_own: Mutex::default(),
            #[cfg(any(test, feature = "test-support"))]
            exiting_own_awaited: Mutex::default(),
        })
    }

    pub(crate) fn note_session_open_start(&self) {
        self.session_open_seq.fetch_add(1, Ordering::SeqCst);
    }

    /// Marks the start of an agent session open, bumping `session_open_seq` and incrementing `in_flight_opens`
    /// until the returned guard is dropped or transitioned into a [`LiveEphemeralGuard`].
    pub(crate) fn begin_session_open<'a>(&'a self) -> SessionOpenGuard<'a> {
        self.session_open_seq.fetch_add(1, Ordering::SeqCst);
        self.in_flight_opens.fetch_add(1, Ordering::SeqCst);
        SessionOpenGuard { agents: self, active: true }
    }

    /// Lock file path coordinating cross-process access to `preset`'s session storage between host daemon reconcile
    /// (exclusive) and `mixdog exec` runs sharing the host's ACP home (shared).
    pub(crate) fn storage_lock_path(&self, preset_id: &str) -> Option<AbsPath> {
        AbsPath::new(self.parts.data_dir.join("locks").join(format!("{preset_id}.session-storage.lock")))
    }

    /// Marks this `Agents` instance as borrowing the host's ACP home (`mixdog exec`) and acquires shared OS locks
    /// for all presets with managed session storage so a concurrent host daemon reconcile cannot remove exec files.
    pub async fn mark_shared_home(&self) {
        self.shared_home.store(true, Ordering::SeqCst);
        let presets: Vec<AgentPreset> = self.parts.presets.iter().filter(|preset| preset.session_storage().is_some()).cloned().collect();
        for preset in presets {
            self.ensure_shared_storage_lock(&preset).await;
        }
    }

    /// When running against a shared ACP home (`mixdog exec`), ensures a shared OS lock is held for `preset`'s
    /// session storage before spawning or opening a session.
    pub(crate) async fn ensure_shared_storage_lock(&self, preset: &AgentPreset) {
        if !self.shared_home.load(Ordering::SeqCst) || preset.session_storage().is_none() {
            return;
        }
        if lock(&self.shared_storage_locks).contains_key(&preset.id) {
            return;
        }
        let Some(path) = self.storage_lock_path(&preset.id) else { return };
        match self.parts.files.lock_shared(path).await {
            Ok(Some(file_lock)) => {
                lock(&self.shared_storage_locks).entry(preset.id.clone()).or_insert(file_lock);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!("[acp] could not acquire shared session-storage lock for {}: {error}", preset.id);
            }
        }
    }

    /// Collects all live agent session ids for `preset_id`. Returns `None` if any unregistered open is currently
    /// in flight (making the live id set potentially incomplete).
    pub(crate) fn live_session_ids_for(&self, preset_id: &str) -> Option<HashSet<String>> {
        if self.in_flight_opens.load(Ordering::SeqCst) > 0 {
            return None;
        }
        if !lock(&self.opening).is_empty() || !lock(&self.resuming).is_empty() {
            return None;
        }
        let mut live = HashSet::new();
        for session in lock(&self.sessions).values() {
            if session.preset.id == preset_id && !session.gone().is_cancelled() {
                live.insert(session.session_id.clone());
            }
        }
        for slot in lock(&self.own_servers).values() {
            if slot.preset() != preset_id {
                continue;
            }
            match slot {
                crate::host::OwnHostSlot::Starting { .. } => return None,
                crate::host::OwnHostSlot::Running(host) => {
                    if let Some(session_id) = host.session_id() {
                        live.insert(session_id);
                    }
                }
            }
        }
        {
            let shared = lock(&self.shared);
            if let Some(slot) = shared.get(preset_id) {
                match slot {
                    crate::shared::SharedSlot::Starting { .. } => return None,
                    crate::shared::SharedSlot::Running(server) => {
                        if server.live_session_ids(&mut live) {
                            return None;
                        }
                    }
                }
            }
            for server in lock(&self.draining).iter() {
                if server.preset() == preset_id && server.live_session_ids(&mut live) {
                    return None;
                }
            }
        }
        for (preset, session_id) in lock(&self.live_ephemeral).values() {
            if preset == preset_id {
                live.insert(session_id.clone());
            }
        }
        Some(live)
    }

    /// Binds the reader for `providers.<id>.reasoningEffort` so ACP turns and picker rows honor
    /// provider-level effort configuration.
    pub fn bind_provider_effort(&self, reader: Arc<ProviderEffort>) {
        let _ = self.provider_effort.set(reader);
    }

    /// Provider-level configured reasoning effort (`providers.<id>.reasoningEffort`), if any.
    pub fn provider_effort(&self, provider: &str) -> Option<String> {
        self.provider_effort.get().and_then(|reader| reader(provider))
    }

    fn cancel_close_grace(&self) -> Duration {
        Duration::from_millis(self.cancel_close_grace_ms.load(std::sync::atomic::Ordering::Relaxed))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_cancel_close_grace(&self, grace: Duration) {
        self.cancel_close_grace_ms.store(grace.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    }

    /// Binds the sessions' tools: every agent started from here on is handed its session's tool surface.
    pub fn bind_tools(&self, tools: Arc<dyn crate::mcp::SessionTools>) {
        let _ = self.tools.set(tools);
    }

    /// Binds what is told when an agent's account may have changed: a sign-in, a sign-out, the feature turned off.
    pub fn bind_account_change(&self, told: Arc<AccountTold>) {
        let _ = self.account_changed.set(told);
    }

    /// Binds what starts a turn on a thread whose agent began a reply on its own.
    pub fn bind_wake(&self, wake: Arc<dyn Fn(&ThreadId) + Send + Sync>) {
        let _ = self.wake.set(wake);
    }

    pub fn enabled(&self) -> bool {
        (self.parts.enabled)()
    }

    pub fn presets(&self) -> &[AgentPreset] {
        &self.parts.presets
    }

    /// The preset a route's provider id names, whatever the switch says: a session stays an agent's when the feature is turned off.
    pub fn preset_of_route(&self, provider: &str) -> Option<&AgentPreset> {
        self.parts.presets.iter().find(|preset| preset.provider == provider)
    }

    /// Already-observed readiness, in-flight upkeep step, and any account refusal for `preset`, without starting a check.
    pub(crate) fn observed_state(&self, preset: &AgentPreset) -> ObservedState {
        let (readiness, running) = {
            let slots = lock(&self.slots);
            match slots.get(&preset.id) {
                Some(slot) => (slot.readiness.clone(), slot.running_step()),
                None => (None, None),
            }
        };
        let refused = if matches!(readiness, Some(Readiness::Ready { .. })) {
            lock(&self.refused).as_ref().and_then(|refused| refused.get(&preset.id).cloned())
        } else {
            None
        };
        ObservedState { readiness, running, refused }
    }

    /// What the last finished check of `preset` found. A preset nobody looked at yet is looked at in the
    /// background (its first look, which also brings the CLI up to date) and reads as `None` meanwhile.
    fn known(self: &Arc<Self>, preset: &AgentPreset) -> Option<Readiness> {
        let found = {
            let mut slots = lock(&self.slots);
            let slot = slots.entry(preset.id.clone()).or_default();
            if slot.running.is_none() && slot.readiness.is_none() {
                self.share_check(&mut slots, preset, Plan::Refresh);
                return None;
            }
            // What the last check found holds while a new one runs.
            slot.readiness.clone()
        };
        found.map(|found| self.as_refused(preset, found))
    }

    /// `found` as the user is shown it: a CLI that opens a session for an account the agent refused is not ready, in
    /// the agent's own words. A check opens a session and sends no prompt, so it never learns of the refusal itself.
    fn as_refused(&self, preset: &AgentPreset, found: Readiness) -> Readiness {
        let refused = lock(&self.refused).as_ref().and_then(|refused| refused.get(&preset.id).cloned());
        match (found, refused) {
            (Readiness::Ready { version, .. }, Some(message)) => Readiness::Failed { version: Some(version), message },
            (found, _) => found,
        }
    }

    /// Reads the kept refusals once; what was refused since the app started stands over what was kept.
    pub(crate) async fn read_refusals(&self) {
        if lock(&self.refused).is_some() {
            return;
        }
        let kept = self.parts.refusals.read().await;
        lock(&self.refused).get_or_insert(kept);
    }

    /// `preset`'s agent answered a turn with its refusal of the account, `message`: its row leaves "Ready" and stays
    /// out through every check and a restart, until a sign-in succeeds or the agent answers a turn.
    pub(crate) async fn refused(&self, preset: &AgentPreset, message: &str) {
        self.read_refusals().await;
        let kept = {
            let mut refused = lock(&self.refused);
            let refused = refused.get_or_insert_with(HashMap::new);
            refused.insert(preset.id.clone(), message.to_owned());
            refused.clone()
        };
        self.parts.refusals.keep(kept).await;
        self.release_standby(&preset.id);
        (self.parts.changed)();
    }

    /// Reads the windows the agents reported before the app started; what was reported since stands over what was kept.
    pub async fn restore_windows(&self) {
        let kept = self.parts.refusals.read_windows().await;
        let mut windows = lock(&self.windows);
        for (agent, models) in kept {
            let held = windows.entry(agent).or_default();
            for (model, size) in models {
                held.entry(model).or_insert(size);
            }
        }
        drop(windows);
        (self.parts.changed)();
    }

    /// The agent reported its context's window on `model`: a route on that model can be sized within that window from
    /// here on, across a restart of the app.
    pub(crate) async fn window_reported(&self, preset: &AgentPreset, model: &str, size: u64) {
        let model = self.grouped_model(preset, model);
        let size = preset.quirks.effective_context_window(&model, size);
        let kept = {
            let mut windows = lock(&self.windows);
            if windows.entry(preset.id.clone()).or_default().insert(model, size) == Some(size) {
                return;
            }
            windows.clone()
        };
        self.parts.refusals.keep_windows(kept).await;
        (self.parts.changed)();
    }

    /// The window `preset`'s agent last reported on `model`; `None` until it has reported one on that model.
    pub fn reported_window(&self, preset: &AgentPreset, model: &str) -> Option<u64> {
        let model = self.grouped_model(preset, model);
        let size = lock(&self.windows).get(&preset.id)?.get(&model).copied()?;
        Some(preset.quirks.effective_context_window(&model, size))
    }

    /// The model a window is kept under: the listed model a route's `model` names (a route saved under the agent's own id
    /// of one of a model's effort tiers names the grouped model), else `model` as it is.
    fn grouped_model(&self, preset: &AgentPreset, model: &str) -> String {
        let found = lock(&self.slots).get(&preset.id).and_then(|slot| slot.readiness.clone());
        match &found {
            Some(Readiness::Ready { models, .. }) => crate::tiers::find(models, &preset.quirks, model).map_or_else(|| model.to_owned(), |listed| listed.id),
            _ => model.to_owned(),
        }
    }

    /// The window `preset`'s agent last reported on `model`, stated as a model row states a window (`contextWindow`, and
    /// the `maxContextWindow` a route can be sized up to); `None` until it has reported one.
    pub fn window_meta(&self, preset: &AgentPreset, model: &str) -> Option<Value> {
        let size = self.reported_window(preset, model)?;
        Some(json!({ "contextWindow": size, "maxContextWindow": size }))
    }

    /// `preset`'s agent serves the account again (it answered a turn, or a sign-in succeeded): a standing refusal ends.
    pub(crate) async fn answered(&self, preset: &AgentPreset) {
        self.read_refusals().await;
        let kept = {
            let mut refused = lock(&self.refused);
            let Some(refused) = refused.as_mut() else { return };
            if refused.remove(&preset.id).is_none() {
                return;
            }
            refused.clone()
        };
        self.parts.refusals.keep(kept).await;
        (self.parts.changed)();
    }

    /// What Settings shows: each agent with its state. Reading it starts the first look at a preset's CLI.
    pub fn status(self: &Arc<Self>) -> Value {
        let enabled = self.enabled();
        if !enabled {
            // The value is read again right after the switch is written: turning the feature off ends its agents here.
            self.release_all();
        }
        let agents: Vec<Value> = self
            .parts
            .presets
            .iter()
            .map(|preset| {
                if enabled {
                    self.known(preset);
                    self.warm_demanded_standby(preset);
                }
                let slots = lock(&self.slots);
                let slot = slots.get(&preset.id).filter(|_| enabled);
                // What the last check found stays on show while a new one runs.
                let found = slot.and_then(|slot| slot.readiness.clone());
                // An account the agent refused is still signed in: it can be left for another.
                let signed_in = matches!(found, Some(Readiness::Ready { .. }));
                let readiness = found.map(|found| self.as_refused(preset, found));
                let readiness = readiness.as_ref();
                // A running check's step is the state; else what was found, a standing refusal included.
                let state = slot.map_or("off", |slot| slot.step().or(readiness.map(Readiness::state)).unwrap_or("checking"));
                let models: Vec<Value> = match readiness {
                    // As the picker lists them: a model the agent runs at several efforts once, under its own name.
                    Some(Readiness::Ready { models, .. }) => {
                        crate::tiers::offered(models, &preset.quirks).iter().map(|model| json!({ "id": model.id, "name": model.name })).collect()
                    }
                    _ => Vec::new(),
                };
                json!({
                    "id": preset.id,
                    "label": preset.label,
                    "provider": preset.provider,
                    "command": preset.command,
                    "minimumVersion": preset.minimum_version.to_string(),
                    "state": state,
                    "version": readiness.and_then(Readiness::version),
                    "message": readiness.and_then(Readiness::message),
                    "models": models,
                    // The window the agent reported on each model: a new one changes this value, which is how the desktop
                    // learns its model rows state a window now (the slider's maximum).
                    "contextWindows": lock(&self.windows)
                        .get(&preset.id)
                        .map(|models| {
                            models
                                .iter()
                                .map(|(model, size)| (model.clone(), preset.quirks.effective_context_window(model, *size)))
                                .collect::<HashMap<String, u64>>()
                        })
                        .unwrap_or_default(),
                    // What the agent tells of the signed-in account: its plan, and whether it can be signed out here.
                    "plan": slot.filter(|_| matches!(readiness, Some(Readiness::Ready { .. }))).and_then(|slot| slot.account.plan.clone()),
                    "canSignOut": slot.is_some_and(|slot| slot.account.sign_out) && signed_in,
                    "lastError": slot.map_or(Value::Null, Slot::fault),
                    "canInstall": match &preset.distribution {
                        crate::preset::Distribution::Cli { installer, .. } => installer.is_some(),
                        crate::preset::Distribution::Registry { supported, kept_current, .. } => *supported && *kept_current && self.parts.registry.is_some(),
                    },
                    "canSignIn": preset.login.is_some(),
                    // The version Mixdog installs the agent at rather than following the registry's newest; none where
                    // it is not supported, which installs nothing.
                    "heldAt": match &preset.distribution {
                        crate::preset::Distribution::Registry { source, supported: true, .. } => source.held().map(|version| version.to_string()),
                        crate::preset::Distribution::Registry { .. } | crate::preset::Distribution::Cli { .. } => None,
                    },
                    // The agent may open its sign-in page in the system's browser itself: the page is shown, not opened.
                    "loginOpensBrowser": preset.login.as_ref().is_some_and(crate::preset::Login::opens_browser),
                    // What a browser on another machine pastes is the address the page ended on, not a code it showed.
                    "loginTakesRedirect": matches!(preset.login, Some(crate::preset::Login::AcpAuthenticate { .. })),
                    // The CLI keeps its sign-in where the vendor's CLI outside Mixdog finds it: signing out here signs that out too.
                    // A registry agent keeps its own in the home Mixdog keeps for it.
                    "sharesExternalSignIn": matches!(preset.distribution, crate::preset::Distribution::Cli { .. }),
                })
            })
            .collect();
        json!({ "enabled": enabled, "agents": agents })
    }

    /// The picker's rows of agents already known to be ready, without starting checks on unchecked presets.
    pub(crate) fn ready_picker_rows(&self) -> Vec<Value> {
        if !self.enabled() {
            return Vec::new();
        }
        let mut rows = Vec::new();
        for preset in &self.parts.presets {
            let found = lock(&self.slots).get(&preset.id).and_then(|slot| slot.readiness.clone());
            let Some(Readiness::Ready { models, .. }) = found.map(|found| self.as_refused(preset, found)) else { continue };
            rows.extend(
                crate::tiers::offered(&models, &preset.quirks).iter().map(|listed| self.with_window(preset, &listed.id, Self::listed_row(preset, listed))),
            );
        }
        rows
    }

    /// The picker's rows of the agents that can run a session now: one per named model of its scope the agent reports.
    /// The agent's default model is no row of it, though a route or a call may name it. Empty while the feature is off.
    pub fn picker_rows(self: &Arc<Self>) -> Vec<Value> {
        if !self.enabled() {
            return Vec::new();
        }
        let mut rows = Vec::new();
        for preset in &self.parts.presets {
            let Some(Readiness::Ready { models, .. }) = self.known(preset) else { continue };
            rows.extend(
                crate::tiers::offered(&models, &preset.quirks).iter().map(|listed| self.with_window(preset, &listed.id, Self::listed_row(preset, listed))),
            );
        }
        rows
    }

    /// The row of a model the agent lists: its own name and its agent's apart (a list that groups the rows under the
    /// agent names each by the model alone), and, for a model the agent runs at several efforts, those efforts as a
    /// provider's row states its own.
    fn listed_row(preset: &AgentPreset, listed: &crate::tiers::Listed) -> Value {
        let mut row = Self::plain_row(preset, &listed.id, &format!("{} · {}", preset.label, listed.name));
        row["modelName"] = Value::String(listed.name.clone());
        row["agentLabel"] = Value::String(preset.label.clone());
        if !listed.efforts.is_empty() {
            row["supportsReasoning"] = Value::Bool(true);
            row["reasoningLevels"] = listed.efforts.iter().map(|(effort, _)| Value::String(effort.clone())).collect();
            let items = mixdog_ai::effort::effort_items_for(&preset.provider, &row, None, None);
            row["effortOptions"] = items.into_iter().map(|item| json!({ "value": item.value, "label": item.label, "description": item.description })).collect();
            row["notApplicable"] = NOT_APPLICABLE.iter().filter(|control| **control != "effort").map(|control| Value::String((*control).to_owned())).collect();
        }
        row
    }

    fn plain_row(preset: &AgentPreset, model: &str, display: &str) -> Value {
        json!({
            "provider": preset.provider,
            "id": model,
            "name": display,
            "display": display,
            "runner": "acp",
            "agent": preset.id,
            "notApplicable": NOT_APPLICABLE,
        })
    }

    /// `row` of `model` with the window its agent reported on it, where it has reported one.
    fn with_window(&self, preset: &AgentPreset, model: &str, mut row: Value) -> Value {
        if let (Some(window), Some(row)) = (self.window_meta(preset, model), row.as_object_mut()) {
            row.extend(window.as_object().cloned().unwrap_or_default());
        }
        row
    }

    /// The model row a route on `preset`'s agent resolves to: the picker's row of `model` where the agent lists it,
    /// else a row under the agent's name alone (its default model, or one it no longer lists).
    pub fn model_row(&self, preset: &AgentPreset, model: &str) -> Value {
        let found = lock(&self.slots).get(&preset.id).and_then(|slot| slot.readiness.clone());
        let listed = match &found {
            // A route saved under the agent's own id of one tier is that model's.
            Some(Readiness::Ready { models, .. }) => crate::tiers::find(models, &preset.quirks, model),
            _ => None,
        };
        let row = listed.map_or_else(
            || Self::plain_row(preset, model, &preset.label),
            |listed| {
                let mut row = Self::listed_row(preset, &listed);
                if let Some(tier) = crate::tiers::saved_tier(&listed, model) {
                    row["savedTier"] = Value::String(tier.to_owned());
                }
                row
            },
        );
        self.with_window(preset, model, row)
    }

    /// Whether a route on `preset` can be chosen now.
    pub fn selectable(self: &Arc<Self>, preset: &AgentPreset) -> Result<(), Refusal> {
        if !self.enabled() {
            return Err(Refusal::Off);
        }
        match self.known(preset) {
            Some(Readiness::Ready { .. }) => Ok(()),
            Some(other) => Err(Refusal::NotReady(other)),
            None => Err(Refusal::NotReady(Readiness::Checking)),
        }
    }

    /// [`Self::selectable`] once the check of `preset` has answered: what a route waiting for it is refused with.
    pub async fn checked(self: &Arc<Self>, preset: &AgentPreset) -> Result<(), Refusal> {
        self.ensure_checked(preset).await?;
        self.selectable(preset)
    }

    /// Whether `preset_id` is currently enabled, not stopping, unrefused, `Ready`, and not installing or updating.
    pub(crate) fn standby_preset_ready(&self, preset_id: &str) -> bool {
        if !self.enabled() || self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        if lock(&self.refused).as_ref().is_some_and(|refused| refused.contains_key(preset_id)) {
            return false;
        }
        let slots = lock(&self.slots);
        let Some(slot) = slots.get(preset_id) else {
            return false;
        };
        matches!(slot.readiness, Some(Readiness::Ready { .. }))
            && !matches!(slot.running_step(), Some(crate::upkeep::Step::Installing | crate::upkeep::Step::Updating))
    }

    /// The preset's program as the last check found it, held against a concurrent CLI update while a standby reserves
    /// its slot. Returns `None` if the preset is not currently ready, was refused, or is installing/updating.
    pub(crate) fn standby_program(self: &Arc<Self>, preset: &AgentPreset) -> Option<(crate::session::Program, crate::upkeep::Starting)> {
        if !self.enabled() || self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        if lock(&self.refused).as_ref().is_some_and(|refused| refused.contains_key(&preset.id)) {
            return None;
        }
        let mut slots = lock(&self.slots);
        let slot = slots.get_mut(&preset.id)?;
        if !matches!(slot.readiness, Some(Readiness::Ready { .. })) {
            return None;
        }
        if matches!(slot.running_step(), Some(crate::upkeep::Step::Installing | crate::upkeep::Step::Updating)) {
            return None;
        }
        slot.starting += 1;
        let program = slot.program.clone().unwrap_or_else(|| crate::session::Program::at(preset.command.clone()));
        Some((program, crate::upkeep::Starting::new(self.clone(), preset.id.clone())))
    }

    /// The preset's program as the last check found it.
    pub(crate) fn program(&self, preset: &AgentPreset) -> crate::session::Program {
        lock(&self.slots).get(&preset.id).and_then(|slot| slot.program.clone()).unwrap_or_else(|| crate::session::Program::at(preset.command.clone()))
    }

    /// Why `preset`'s agent is not asked to run `model`, a route's name of one: a model outside the preset's scope runs on
    /// another preset of the agent, and the agent's default model only on a preset that runs it. The preset that runs
    /// it is named, by its provider: the presets of one agent share its name. `None` for a model the preset runs. It
    /// comes before every other refusal: a turn on such a route fails with it whatever state the preset's agent is in,
    /// and never hops to a fallback provider.
    pub fn refuses_model(&self, preset: &AgentPreset, model: &str) -> Option<String> {
        self.refuses_model_notice(preset, model).map(|(text, _)| text)
    }

    /// Structured version of [`Self::refuses_model`] carrying both the English fallback and its localized notice payload.
    pub fn refuses_model_notice(&self, preset: &AgentPreset, model: &str) -> Option<(String, mixdog_agent::env::NoticePayload)> {
        let runs = |preset: &AgentPreset| if model == DEFAULT_MODEL { preset.quirks.runs_default } else { preset.quirks.model_scope.admits(model) };
        if runs(preset) {
            return None;
        }
        let is_default = model == DEFAULT_MODEL;
        let what = if is_default { "its agent's default model".to_owned() } else { format!("the model \"{model}\"") };
        let runner = self.parts.presets.iter().find(|other| other.id != preset.id && runs(other));
        let refused = format!("{} ({}) does not run {what}.", preset.label, preset.provider);
        let text = match runner {
            Some(runner) => format!("{refused} Choose it under {} ({}).", runner.label, runner.provider),
            None => refused,
        };
        let mut payload =
            mixdog_agent::env::NoticePayload::new("acp-model-unsupported").param("agent", preset.label.as_str()).param("provider", preset.provider.as_str());
        if !is_default {
            payload = payload.param("model", model);
        }
        if let Some(runner) = runner {
            payload = payload.param("runnerAgent", runner.label.as_str()).param("runnerProvider", runner.provider.as_str());
        }
        Some((text, payload))
    }

    /// The agent of `thread`, started when the thread has none in `cwd` (and reopened from `stored`).
    pub async fn session(
        self: &Arc<Self>,
        thread: &ThreadId,
        preset: &AgentPreset,
        cwd: AbsPath,
        stored: Option<crate::runs::Stored>,
        rules: Option<String>,
    ) -> Result<Arc<AgentSession>, Refusal> {
        // A session reopened on its preset's shared server keeps the server running until the new one is on it.
        let _held = self.hold_shared(thread, preset);
        match Box::pin(self.resolve_running(thread, preset, &cwd, stored, rules.as_deref())).await? {
            ExistingSession::Reuse(running, _use) => Ok(running),
            ExistingSession::Open { stored, .. } => Box::pin(self.open_session(thread, preset, cwd, stored, rules)).await.map(|(session, _use)| session),
        }
    }

    /// Checks whether `thread`'s existing running session can be reused, waiting up to [`Self::cancel_close_grace`]
    /// for a cancelled prompt to close and abandoning + ending a stuck session before opening a replacement.
    /// Also checks that the host's prompt rules digest and handed `tools/list` digest match the live session so
    /// changed rules or tool surfaces reopen cleanly instead of reusing stale state.
    pub(crate) async fn resolve_running(
        &self,
        thread: &ThreadId,
        preset: &AgentPreset,
        cwd: &AbsPath,
        mut stored: Option<crate::runs::Stored>,
        rules: Option<&str>,
    ) -> Result<ExistingSession, Refusal> {
        if !self.enabled() {
            return Err(Refusal::Off);
        }
        let mut abandoned = false;
        if preset.scope == ProcessScope::Shared && stored.as_ref().is_some_and(|stored| self.is_abandoned(preset, &stored.session_id)) {
            stored = None;
            abandoned = true;
        }
        lock(&self.unloaded).remove(thread);
        // The thread's session a retired server held, reopening on a new one, is the one the thread goes on in.
        let running = loop {
            let (running, resuming) = {
                let sessions = lock(&self.sessions);
                (sessions.get(thread).cloned(), lock(&self.resuming).get(thread).map(|resuming| resuming.done.clone()))
            };
            match (running, resuming) {
                (None, Some(done)) => done.cancelled().await,
                (running, _) => break running,
            }
        };
        let mut _held = None;
        if let Some(running) = running {
            if running.preset.id == preset.id && running.cwd == *cwd && !running.gone().is_cancelled() {
                let (rules_match, tools_match) = opened_with(&running, preset, rules).await;
                if rules_match && tools_match {
                    // A session that holds a cancelled prompt would read the next prompt as part of it: the agent
                    // closes that prompt first, which is the answer the protocol has it give to a cancel. If the agent
                    // never answers, drop the stuck session after a bounded grace so the next turn does not hang.
                    let closed = if running.holds_cancelled_prompt() {
                        mixdog_rt::time::timeout(self.cancel_close_grace(), running.cancelled_prompt_closed()).await.is_ok()
                    } else {
                        true
                    };
                    if closed
                        && !running.gone().is_cancelled()
                        && let Ok(use_guard) = running.try_enter_use()
                    {
                        return Ok(ExistingSession::Reuse(running, use_guard));
                    }
                    if !closed && preset.scope.uses_server_lifecycle() {
                        // Reopening the same session id after an unanswered cancel would reattach to the stuck prompt.
                        self.abandon_shared(preset, &running.session_id);
                        stored = None;
                        abandoned = true;
                    }
                } else if !tools_match || !preset.quirks.reopen_takes_prompt {
                    // Rules or tools changed: open a fresh ACP session instead of resuming the stale stored session. An
                    // agent that takes a changed prompt on a reopen has its session reopened under the new one.
                    stored = None;
                }
            }
            // A session reopened on its preset's shared server keeps the server running until the new one is on it,
            // unless the detached session still has an unclosed prompt (let an empty server retire).
            if running.preset.id == preset.id && !running.holds_cancelled_prompt() {
                _held = running.hold_server();
            }
            self.end_process(thread);
        }
        Ok(ExistingSession::Open { stored, abandoned })
    }
}

/// Whether `running` holds Mixdog's prompt `rules` as `preset` sends it, and lists the tools its session hands over now.
async fn opened_with(running: &AgentSession, preset: &AgentPreset, rules: Option<&str>) -> (bool, bool) {
    let rules_match = running.prompt == crate::session::prompt_digest_for(preset, rules, running.handed.is_some());
    let tools_match = match (&running.handed, running.served_tools_digest()) {
        (Some(handed), Some(served)) => handed.current_digest().await.is_none_or(|current| current == served),
        _ => true,
    };
    (rules_match, tools_match)
}

/// Whether the next turn asked on `preset` in `cwd` under Mixdog's prompt `rules` goes on in `running`, by what
/// [`Agents::resolve_running`] compares: the folder, the prompt and the tools the session was opened with.
pub(crate) async fn goes_on_in(running: &AgentSession, preset: &AgentPreset, cwd: &AbsPath, rules: Option<&str>) -> bool {
    running.preset.id == preset.id && running.cwd == *cwd && opened_with(running, preset, rules).await == (true, true)
}

impl Agents {
    /// Tracks `thread` in `Agents::opening` for the duration of a session spawn until registration or drop.
    /// Replacing a prior opening synchronously closes any dedicated server that superseded opening already started
    /// so the new opening's `await_thread_stops` waits for the old tree to exit before spawning another.
    pub(crate) fn begin_opening(&self, thread: ThreadId) -> Opening<'_> {
        let id = self.next_check.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let ended = CancellationToken::new();
        let superseded = {
            let _shared = lock(&self.shared);
            lock(&self.opening).insert(thread.clone(), Start { id, ended: ended.clone() })
        };
        if superseded.is_some() {
            self.close_superseded_thread_own_servers(&thread);
        }
        Opening { agents: self, thread, id, ended }
    }

    pub(crate) fn is_opening_current(&self, token: &OpeningId) -> bool {
        lock(&self.opening).get(&token.thread).is_some_and(|start| start.id == token.id)
    }

    #[cfg(test)]
    pub(crate) fn opening_count(&self) -> usize {
        lock(&self.opening).len()
    }

    /// Opens a fresh or reopened agent session for `thread`. An open waits for the agent's answer however long it takes,
    /// ended only by that answer, the end of the agent's process, or its caller's leaving.
    pub(crate) async fn open_session(
        self: &Arc<Self>,
        thread: &ThreadId,
        preset: &AgentPreset,
        cwd: AbsPath,
        stored: Option<crate::runs::Stored>,
        rules: Option<String>,
    ) -> Result<(Arc<AgentSession>, Option<crate::shared::SessionUse>), Refusal> {
        if !self.enabled() {
            return Err(Refusal::Off);
        }
        if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Refusal::Closed);
        }
        // A close of the thread while its agent starts ends the start: the agent it would hold is never kept.
        let opening = self.begin_opening(thread.clone());
        self.open_as(opening, thread, preset, cwd, stored, rules).await
    }

    /// [`Self::open_session`] as the thread's start `opening`, which ends where it stands once it is the thread's start no
    /// more: what it began goes with it.
    async fn open_as(
        self: &Arc<Self>,
        opening: Opening<'_>,
        thread: &ThreadId,
        preset: &AgentPreset,
        cwd: AbsPath,
        stored: Option<crate::runs::Stored>,
        rules: Option<String>,
    ) -> Result<(Arc<AgentSession>, Option<crate::shared::SessionUse>), Refusal> {
        let ended = opening.ended.clone();
        tokio::select! {
            biased;
            // The feature's switch ends every start: such a start is refused as the switch refuses a new one.
            () = ended.cancelled() => Err(if self.enabled() { Refusal::Closed } else { Refusal::Off }),
            opened = self.open_while(&opening, thread, preset, cwd, stored, rules) => opened,
        }
    }

    /// [`Self::open_as`] while `opening` is the thread's start.
    async fn open_while(
        self: &Arc<Self>,
        opening: &Opening<'_>,
        thread: &ThreadId,
        preset: &AgentPreset,
        cwd: AbsPath,
        stored: Option<crate::runs::Stored>,
        rules: Option<String>,
    ) -> Result<(Arc<AgentSession>, Option<crate::shared::SessionUse>), Refusal> {
        // The CLI is checked before its ACP mode is started: one too old for it is never run in it. The start is
        // held against an update of the CLI until the session is among those the update looks at.
        let checking = tokio::time::Instant::now();
        let (program, _starting) = self.ready_program(preset).await?;
        mixdog_rt::turn_trace!("[acp] {}'s program was ready after {}ms", preset.id, checking.elapsed().as_millis());
        let grants = {
            let _sessions = lock(&self.sessions);
            if !opening.current() || self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Refusal::Closed);
            }
            lock(&self.grants).entry(thread.clone()).or_default().clone()
        };
        let wake: crate::session::Wake = {
            let (agents, thread) = (Arc::downgrade(self), thread.clone());
            Arc::new(move || {
                if let Some(wake) = agents.upgrade().and_then(|agents| agents.wake.get().cloned()) {
                    wake(&thread);
                }
            })
        };
        let slot: Arc<OnceLock<std::sync::Weak<AgentSession>>> = Arc::default();
        let make_on_exit = || -> Box<dyn FnOnce() + Send> {
            let (agents, thread, slot) = (Arc::downgrade(self), thread.clone(), slot.clone());
            Box::new(move || {
                let (Some(agents), Some(ended)) = (agents.upgrade(), slot.get().and_then(std::sync::Weak::upgrade)) else { return };
                let mut sessions = lock(&agents.sessions);
                if sessions.get(&thread).is_some_and(|held| Arc::ptr_eq(held, &ended)) {
                    sessions.remove(&thread);
                }
            })
        };
        let make_handed =
            || self.tools.get().map(|tools| crate::mcp::Handover { thread: thread.clone(), tools: tools.clone(), bridge: self.parts.mcp_bridge.clone() });
        let (stored, held) = stored.map(|stored| (stored.session_id, stored.prompt)).unzip();
        let held = held.flatten();
        self.ensure_shared_storage_lock(preset).await;
        let _open_guard = self.begin_session_open();
        let opened = match preset.scope {
            ProcessScope::PerSession => {
                let open = Open {
                    preset,
                    program: &program,
                    cwd,
                    definitions: &self.parts.definitions,
                    stored,
                    rules,
                    held,
                    grants,
                    handed: make_handed(),
                    temp: None,
                };
                AgentSession::open(self.parts.processes.clone(), self.parts.files.clone(), open, wake, make_on_exit()).await.map(|session| {
                    let use_guard = session.try_enter_use().ok().flatten();
                    (session, use_guard)
                })
            }
            ProcessScope::PerSessionServer => {
                // Wait for any previous tree of this thread still closing before spawning a replacement so stopping
                // trees never accumulate and an abandoned prompt is never reattached while its old host can run it.
                self.await_thread_stops(thread).await;
                if !self.enabled() {
                    return Err(Refusal::Off);
                }
                if !opening.current() || self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(Refusal::Closed);
                }
                let make_open = || Open {
                    preset,
                    program: &program,
                    cwd: cwd.clone(),
                    definitions: &self.parts.definitions,
                    stored: stored.clone(),
                    rules: rules.clone(),
                    held: held.clone(),
                    grants: grants.clone(),
                    handed: make_handed(),
                    temp: None,
                };
                self.open_thread_own_server(preset, &program, thread, opening.token(), self.parts.files.clone(), make_open, wake, make_on_exit)
                    .await
                    .map(crate::session::OwnedSession::into_parts)
            }
            // The preset's one server, started by the first session that needs it, serves this one beside the others.
            // An open that fails says why, and leaves the server as it is: only the server's exit ends it.
            ProcessScope::Shared => {
                let serving = tokio::time::Instant::now();
                match self.shared_server(preset, &program).await {
                    Ok((lease, existing)) => {
                        mixdog_rt::turn_trace!(
                            "[acp] {}'s shared server {} after {}ms",
                            preset.id,
                            if existing { "was running" } else { "started" },
                            serving.elapsed().as_millis()
                        );
                        // A start the thread's close (or a reopen's end) ended while the server started opens nothing on it.
                        if !opening.current() {
                            return Err(Refusal::Closed);
                        }
                        let open = Open {
                            preset,
                            program: &program,
                            cwd,
                            definitions: &self.parts.definitions,
                            stored,
                            rules,
                            held,
                            grants,
                            handed: make_handed(),
                            temp: None,
                        };
                        AgentSession::open_on_shared_owned(lease, open, wake, make_on_exit()).await.map(crate::session::OwnedSession::into_parts)
                    }
                    Err(fault) => Err(fault),
                }
            }
        };
        let (session, use_guard) = match opened {
            Ok(opened) => opened,
            Err(fault) => {
                if !self.enabled() {
                    return Err(Refusal::Off);
                }
                if !opening.current() || self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(Refusal::Closed);
                }
                self.open_failed(preset, &fault).await;
                return Err(Refusal::Fault(fault));
            }
        };
        let _ = slot.set(Arc::downgrade(&session));
        // A reopened session whose answer listed no models runs the agent's models as its last check listed them.
        if let Some(Readiness::Ready { models, .. }) = lock(&self.slots).get(&preset.id).and_then(|slot| slot.readiness.as_ref()) {
            session.adopt_models(models);
        }
        // The feature may have been turned off, or the thread closed, while the agent started: the newest holder wins,
        // and a switch that is off holds none.
        if !self.enabled() {
            drop(use_guard);
            session.end();
            return Err(Refusal::Off);
        }
        // The thread's close and this start meet under the sessions' lock: a start the close or shutdown ended keeps nothing.
        let replaced = {
            let mut sessions = lock(&self.sessions);
            if !opening.current() || self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                drop(sessions);
                drop(use_guard);
                session.end();
                return Err(Refusal::Closed);
            }
            // A session gone already (its process exited, or its server was retired, while it opened) may have had its end
            // told before the slot above was set, which then forgot nothing: it is not kept.
            if session.gone().is_cancelled() {
                drop(sessions);
                drop(use_guard);
                return Err(Refusal::Fault(session.closed()));
            }
            if let Some((carried_by, carried)) = lock(&self.carried).remove(thread)
                && carried_by == session.session_id
            {
                session.adopt(carried);
            }
            sessions.insert(thread.clone(), session.clone())
        };
        if let Some(replaced) = replaced {
            replaced.end();
        }
        Ok((session, use_guard))
    }

    /// A session of `preset`'s agent could not be opened for `fault`: one that says the user signed out since the last
    /// check is the agent's state.
    pub(crate) async fn open_failed(&self, preset: &AgentPreset, fault: &Fault) {
        if matches!(fault, Fault::Rpc(error) if error.code == AUTH_REQUIRED) {
            self.signed_out(preset, fault.to_string()).await;
        }
    }

    /// A turn or an open found `preset`'s agent signed out, saying `message`: what it last told of itself, the account
    /// included, stands no longer, in memory and in `probe-cache.json`, so no later start of the app reads it ready.
    pub(crate) async fn signed_out(&self, preset: &AgentPreset, message: String) {
        self.release_standby(&preset.id);
        self.not_ready(preset, |version| Readiness::SignedOut { version, message });
        self.forget_told(preset).await;
    }

    /// A turn found `preset`'s agent unable to serve: its state is `state` of the version last found, until a check or
    /// a sign-in finds it ready again.
    pub(crate) fn not_ready(&self, preset: &AgentPreset, state: impl FnOnce(String) -> Readiness) {
        let mut signed_out = false;
        if let Some(slot) = lock(&self.slots).get_mut(&preset.id) {
            let version = slot.readiness.as_ref().and_then(|known| known.version().map(str::to_owned)).unwrap_or_default();
            let found = state(version);
            signed_out = matches!(found, Readiness::SignedOut { .. });
            // What the agent last told of itself was of a sign-in that holds no longer.
            slot.stale_probe |= signed_out;
            slot.readiness = Some(found);
        }
        (self.parts.changed)();
        if signed_out {
            self.account_left(&preset.id, AccountEvent::Left);
        }
    }

    /// A turn of `thread` that began on its agent's route ended before it was the agent's: what the agent queued for
    /// that turn (a permission request, a call of a Mixdog tool) is answered with `why`, so none of it waits for the
    /// turn after.
    pub async fn unrun(&self, thread: &ThreadId, why: &str) {
        let Some(session) = self.running(thread) else { return };
        session.abandon_waiting(&format!("The turn this was asked in did not start: {why}"));
    }

    /// Holds open the shared server `thread`'s session runs on, where it is `preset`'s, while the lease is kept: the
    /// session is about to be ended and another opened on the server.
    pub(crate) fn hold_shared(&self, thread: &ThreadId, preset: &AgentPreset) -> Option<crate::shared::Lease> {
        self.running(thread).filter(|running| running.preset.id == preset.id && !running.holds_cancelled_prompt()).and_then(|running| running.hold_server())
    }

    pub(crate) fn abandon_shared(&self, preset: &AgentPreset, session_id: &str) {
        if preset.scope != ProcessScope::Shared {
            return;
        }
        if let Some(crate::shared::SharedSlot::Running(server)) = lock(&self.shared).get(&preset.id) {
            server.abandon(session_id);
        }
    }

    pub(crate) fn is_abandoned(&self, preset: &AgentPreset, session_id: &str) -> bool {
        if preset.scope != ProcessScope::Shared {
            return false;
        }
        matches!(lock(&self.shared).get(&preset.id), Some(crate::shared::SharedSlot::Running(server)) if server.is_abandoned(session_id))
    }

    /// Ends the process of `thread`'s agent, or takes its session alone off the shared server it runs on; the thread
    /// stays the agent's, and its next turn starts or reopens one again.
    pub fn end_process(&self, thread: &ThreadId) {
        let session = {
            let mut sessions = lock(&self.sessions);
            self.stop_resuming(thread);
            sessions.remove(thread)
        };
        if let Some(session) = session {
            session.end();
        }
    }

    /// Lets go of `thread`'s agent process while the thread keeps its agent: an idle session is ended (taken off its
    /// shared server alone), keeping what the user approved and what it carries, and the thread's next turn reopens it;
    /// one that is not idle (a turn, a cancel, or a call left running in the agent's background) stays until that ends,
    /// and is ended then unless a turn or RPC used it first. Neither is reopened on a new server before the thread's next
    /// turn.
    pub fn release_idle(&self, thread: &ThreadId) {
        self.release_idle_with(thread, true);
    }

    /// Lets go of `thread`'s agent process while `thread` remains loaded in memory: an idle session with no open in
    /// flight is ended (keeping what the user approved and what it carries) and its next turn reopens it; a busy one is
    /// ended at the end of what keeps it busy, unless a turn or RPC uses it first. Returns `false` only while an open is
    /// under way, so the caller can check again later.
    pub fn release_idle_loaded(&self, thread: &ThreadId) -> bool {
        self.release_idle_with(thread, false)
    }

    fn release_idle_with(&self, thread: &ThreadId, mark_unloaded: bool) -> bool {
        if mark_unloaded {
            self.end_ahead(thread);
        }
        let (session, busy, released) = {
            let mut sessions = lock(&self.sessions);
            if mark_unloaded {
                self.stop_resuming(thread);
            }
            if lock(&self.opening).contains_key(thread) {
                if mark_unloaded {
                    lock(&self.unloaded).insert(thread.clone());
                }
                return false;
            }
            match sessions.get(thread) {
                Some(running) if running.try_claim_idle() => {
                    lock(&self.carried).insert(thread.clone(), (running.session_id.clone(), running.carried()));
                    self.keep_exit(thread, running);
                    (sessions.remove(thread), None, true)
                }
                Some(running) => {
                    if mark_unloaded {
                        lock(&self.unloaded).insert(thread.clone());
                    }
                    (None, Some(running.clone()), !mark_unloaded)
                }
                None => (None, None, true),
            }
        };
        if !mark_unloaded && released {
            self.end_ahead(thread);
        }
        if let Some(session) = session {
            session.end();
        }
        // The end of what keeps the session busy ends it: nothing asks again.
        if let Some(busy) = busy {
            busy.release_when_idle(self.release_once_idle(thread, &busy));
        }
        released
    }

    /// Ends `session`, still `thread`'s, as [`Self::release_idle`] ends an idle one, where it claims it: claimed, saved and
    /// taken out under the sessions' lock, so a send that finds the session either uses it first or finds it gone with
    /// what it carries kept.
    fn release_once_idle(&self, thread: &ThreadId, session: &Arc<AgentSession>) -> crate::session::IdleRelease {
        let (agents, thread, session) = (self.me.clone(), thread.clone(), Arc::downgrade(session));
        Arc::new(move || {
            let (Some(agents), Some(session)) = (agents.upgrade(), session.upgrade()) else { return };
            {
                let mut sessions = lock(&agents.sessions);
                if !sessions.get(&thread).is_some_and(|held| Arc::ptr_eq(held, &session)) || !session.claim_idle_release() {
                    return;
                }
                lock(&agents.carried).insert(thread.clone(), (session.session_id.clone(), session.carried()));
                agents.keep_exit(&thread, &session);
                sessions.remove(&thread);
            }
            session.end();
        })
    }

    /// Keeps the exit of `session`'s own process tree for [`Self::released_exit`]. Called under the sessions' lock,
    /// before the session leaves it: whoever finds the session gone finds its exit to wait for.
    fn keep_exit(&self, thread: &ThreadId, session: &AgentSession) {
        if let Some(exited) = session.tree_exited()
            && !exited.is_cancelled()
        {
            let mut exiting = lock(&self.exiting_own);
            exiting.retain(|_, token| !token.is_cancelled());
            exiting.insert(thread.clone(), exited);
        }
    }

    /// Resolves once the process tree of `thread`'s agent let go of has exited; at once where none is exiting.
    pub async fn released_exit(&self, thread: &ThreadId) {
        let exiting = lock(&self.exiting_own).get(thread).cloned();
        if let Some(exited) = exiting {
            exited.cancelled().await;
        }
    }

    /// `thread`'s Mixdog session unloaded while its agent's session stays: a retired server does not reopen it before
    /// the thread's next turn.
    pub fn unloaded(&self, thread: &ThreadId) {
        self.end_ahead(thread);
        let _sessions = lock(&self.sessions);
        self.stop_resuming(thread);
        lock(&self.unloaded).insert(thread.clone());
    }

    /// Ends the reopen of `thread`'s session a retired server held, where one is under way: what it opens is not kept.
    /// Called under the sessions' lock.
    fn stop_resuming(&self, thread: &ThreadId) {
        if let Some(resuming) = lock(&self.resuming).remove(thread) {
            let mut opening = lock(&self.opening);
            if opening.get(thread).is_some_and(|start| start.id == resuming.opening) {
                opening.remove(thread);
            }
        }
    }

    /// The sessions `server`, retired, still held leave their threads' agents, each keeping what the user approved and
    /// what it carries. Those of threads whose Mixdog session is loaded are reopened on a new server at once, in the
    /// background, so their next turn finds them open; a turn of one of them meanwhile waits for that reopen.
    pub(crate) fn reopen_held(self: &Arc<Self>, server: &Arc<crate::shared::SharedServer>) {
        let (held, reopens) = {
            let mut sessions = lock(&self.sessions);
            let threads: Vec<ThreadId> = sessions.iter().filter(|(_, session)| session.on_server(server)).map(|(thread, _)| thread.clone()).collect();
            let held: Vec<(ThreadId, Arc<AgentSession>)> =
                threads.into_iter().filter_map(|thread| sessions.remove(&thread).map(|session| (thread, session))).collect();
            let reopening = self.enabled() && !self.stopping.load(std::sync::atomic::Ordering::SeqCst);
            let unloaded = lock(&self.unloaded);
            let mut resuming = lock(&self.resuming);
            let mut opening = lock(&self.opening);
            let mut carried = lock(&self.carried);
            let mut reopens = Vec::new();
            for (thread, session) in &held {
                carried.insert(thread.clone(), (session.session_id.clone(), session.carried()));
                if !reopening || unloaded.contains(thread) || opening.contains_key(thread) {
                    continue;
                }
                let id = self.next_check.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let ended = CancellationToken::new();
                opening.insert(thread.clone(), Start { id, ended: ended.clone() });
                let done = CancellationToken::new();
                resuming.insert(thread.clone(), Resuming { opening: id, done: done.clone() });
                let stored = crate::runs::Stored { session_id: session.session_id.clone(), prompt: session.prompt.clone() };
                reopens.push((thread.clone(), session.preset.clone(), session.cwd.clone(), stored, session.rules.clone(), (id, ended), done));
            }
            (held, reopens)
        };
        for (_, session) in held {
            session.end();
        }
        for (thread, preset, cwd, stored, rules, (id, ended), done) in reopens {
            let agents = self.clone();
            drop(mixdog_rt::spawn("acp.shared.reopen", mixdog_rt::TaskClass::Work, async move {
                let opening = Opening { agents: &agents, thread: thread.clone(), id, ended };
                drop(agents.open_as(opening, &thread, &preset, cwd, Some(stored), rules).await);
                {
                    let mut resuming = lock(&agents.resuming);
                    if resuming.get(&thread).is_some_and(|resuming| resuming.opening == id) {
                        resuming.remove(&thread);
                    }
                }
                done.cancel();
            }));
        }
    }

    /// Has `preset`'s shared server running before a sub-agent of `thread` opens a session on it: a turn of the thread
    /// is under way, and its sub-agents run on the preset. The server stays, serving no session, until the thread is
    /// let go of ([`Self::release`], [`Self::release_idle`], [`Self::unloaded`]). An agent that cannot run now starts
    /// nothing, and one whose server retired since is started again.
    pub fn start_ahead(self: &Arc<Self>, thread: &ThreadId, preset: &AgentPreset) {
        if preset.scope != ProcessScope::Shared || self.selectable(preset).is_err() || self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let id = self.next_check.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let let_go = CancellationToken::new();
        {
            let mut ahead = lock(&self.ahead);
            let slots = ahead.entry(thread.clone()).or_default();
            match slots.get(&preset.id) {
                Some(AheadSlot::Starting { .. }) => return,
                Some(AheadSlot::Held(held)) if held.serves() => return,
                _ => slots.insert(preset.id.clone(), AheadSlot::Starting { id, _let_go: let_go.clone().drop_guard() }),
            };
        }
        let (agents, thread, preset) = (self.clone(), thread.clone(), preset.clone());
        drop(mixdog_rt::spawn("acp.shared.ahead", mixdog_rt::TaskClass::Work, async move {
            let started = async {
                let (program, _starting) = agents.ready_program(&preset).await.ok()?;
                let (lease, _) = agents.shared_server(&preset, &program).await.ok()?;
                lease.server().ahead()
            };
            let started = tokio::select! {
                biased;
                () = let_go.cancelled() => None,
                started = started => started,
            };
            // The thread let go of meanwhile keeps nothing: the hold ends here, and a server serving none retires.
            let mut ahead = lock(&agents.ahead);
            let Some(slots) = ahead.get_mut(&thread) else { return };
            if !matches!(slots.get(&preset.id), Some(AheadSlot::Starting { id: slot, .. }) if *slot == id) {
                return;
            }
            match started {
                Some(held) => slots.insert(preset.id.clone(), AheadSlot::Held(held)),
                None => slots.remove(&preset.id),
            };
        }));
    }

    /// `thread` holds no server started ahead any more.
    fn end_ahead(&self, thread: &ThreadId) {
        let held = lock(&self.ahead).remove(thread);
        drop(held);
    }

    /// Ends the agent of `thread` with its whole process tree, or takes its session alone off the shared server, one
    /// that is still starting included: the thread closed, was cleaned up, parked, or deleted. What the user approved
    /// for the session goes with it.
    pub fn release(&self, thread: &ThreadId) {
        self.end_ahead(thread);
        let session = {
            let mut sessions = lock(&self.sessions);
            lock(&self.unloaded).remove(thread);
            lock(&self.resuming).remove(thread);
            lock(&self.opening).remove(thread);
            lock(&self.grants).remove(thread);
            lock(&self.carried).remove(thread);
            sessions.remove(thread)
        };
        if let Some(session) = session {
            if let Some(exited) = session.own_connection_exited()
                && !exited.is_cancelled()
            {
                let mut exiting = lock(&self.exiting_own);
                exiting.retain(|_, token| !token.is_cancelled());
                exiting.insert(thread.clone(), exited);
            }
            session.end();
        }
        self.close_thread_own_servers(thread);
    }

    /// Releases `thread`'s agent session and waits until its own process tree (`PerSession` or `PerSessionServer`)
    /// has exited.
    pub(crate) async fn release_and_await(&self, thread: &ThreadId) {
        self.release(thread);
        let own_exited = lock(&self.exiting_own).remove(thread);
        if let Some(exited) = own_exited {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(awaited) = lock(&self.exiting_own_awaited).remove(thread) {
                awaited.cancel();
            }
            exited.cancelled().await;
        }
        self.await_released_thread_stops(thread).await;
    }

    /// Registers a synthetic exiting own-process token for `thread` and returns `(exit_token, awaiting_exit)`.
    /// `awaiting_exit` is cancelled once `release_and_await` begins waiting on `exit_token`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_hold_exiting_own(&self, thread: &ThreadId) -> (CancellationToken, CancellationToken) {
        let exit_token = CancellationToken::new();
        let awaiting = CancellationToken::new();
        lock(&self.exiting_own).insert(thread.clone(), exit_token.clone());
        lock(&self.exiting_own_awaited).insert(thread.clone(), awaiting.clone());
        (exit_token, awaiting)
    }

    /// Ends every agent, shared server, check and sign-in: the feature was turned off.
    pub fn release_all(&self) {
        let held = std::mem::take(&mut *lock(&self.ahead));
        drop(held);
        let sessions: Vec<_> = {
            let mut sessions = lock(&self.sessions);
            lock(&self.unloaded).clear();
            lock(&self.resuming).clear();
            lock(&self.opening).clear();
            lock(&self.grants).clear();
            lock(&self.carried).clear();
            sessions.drain().collect()
        };
        for (_, session) in sessions {
            session.end();
        }
        drop(self.close_own_servers(false));
        // Each closes as the end of its input closes it, in a task of its own.
        self.close_shared();
        drop(self.forget_checks());
        let logins: Vec<_> = lock(&self.logins).drain().collect();
        for (_, login) in logins {
            login.cancel();
        }
    }

    /// The process of `thread`'s agent, while it has one.
    pub fn running(&self, thread: &ThreadId) -> Option<Arc<AgentSession>> {
        lock(&self.sessions).get(thread).cloned()
    }
}

/// A thread's hold on a shared server it had started ahead.
pub(crate) enum AheadSlot {
    /// The start under way, by its id: one the thread let go of meanwhile is not kept, and stops waiting for the server.
    Starting {
        id: u64,
        _let_go: tokio_util::sync::DropGuard,
    },
    Held(crate::shared::Ahead),
}

/// RAII guard held while an agent session open is in flight and its session id is not yet registered.
pub(crate) struct SessionOpenGuard<'a> {
    agents: &'a Agents,
    active: bool,
}

impl<'a> SessionOpenGuard<'a> {
    /// Transitions this opening guard into a [`LiveEphemeralGuard`] without leaving a gap where the session id
    /// is neither in-flight nor registered.
    pub(crate) fn into_live_ephemeral(mut self, preset_id: String, session_id: String) -> LiveEphemeralGuard<'a> {
        let token = self.agents.next_check.fetch_add(1, Ordering::Relaxed);
        lock(&self.agents.live_ephemeral).insert(token, (preset_id, session_id));
        if self.active {
            self.active = false;
            self.agents.in_flight_opens.fetch_sub(1, Ordering::SeqCst);
        }
        LiveEphemeralGuard { agents: self.agents, token }
    }
}

impl Drop for SessionOpenGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.agents.in_flight_opens.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// RAII guard keeping an ephemeral agent session's id visible to reconcile until the run finishes.
pub(crate) struct LiveEphemeralGuard<'a> {
    agents: &'a Agents,
    token: u64,
}

impl Drop for LiveEphemeralGuard<'_> {
    fn drop(&mut self) {
        lock(&self.agents.live_ephemeral).remove(&self.token);
    }
}

impl mixdog_core_session::session::purge::SessionAgentProcesses for Agents {
    fn has_running(&self, session_id: &str) -> bool {
        self.running(&ThreadId::from(session_id)).is_some()
    }

    fn release(&self, session_id: &str) {
        Agents::release(self, &ThreadId::from(session_id));
    }

    fn release_idle(&self, session_id: &str) {
        Agents::release_idle(self, &ThreadId::from(session_id));
    }

    fn release_idle_loaded(&self, session_id: &str) -> bool {
        Agents::release_idle_loaded(self, &ThreadId::from(session_id))
    }

    fn released_exit<'a>(&'a self, session_id: &'a str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move { Agents::released_exit(self, &ThreadId::from(session_id)).await })
    }

    fn unloaded(&self, session_id: &str) {
        Agents::unloaded(self, &ThreadId::from(session_id));
    }

    fn purge_session_storage<'a>(
        &'a self,
        session_id: &'a str,
        header: &'a mixdog_store::schema::record::Header,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let Some((preset, agent_session_id)) = self.managed_storage_target(header) else {
                return;
            };
            self.release_and_await(&ThreadId::from(session_id)).await;
            self.purge_session_files(&preset, &agent_session_id).await;
        })
    }
}

/// The Mixdog controls an agent's session has no use for: the agent owns its reasoning effort and its model's service
/// options. The context window applies: the agent's reported size is the raw window, and the user's selection sets the
/// effective window and the compaction boundary below it. A compaction replaces the stored conversation with its
/// summary, and the agent's next turn starts a session of its own on that summary.
pub const NOT_APPLICABLE: [&str; 4] = ["effort", "autoEffort", "fast", "fallbacks"];

#[cfg(test)]
mod tests {
    use super::*;

    fn report(gemini_left: f64, third_party_left: f64) -> Value {
        json!({ "groups": [
            { "name": "Gemini Models", "buckets": [
                { "id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": gemini_left, "reset_time": "2030-01-01T05:00:00Z" },
            ] },
            { "name": "Claude and GPT models", "buckets": [
                { "id": "3p-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": third_party_left, "reset_time": "2030-01-01T06:00:00Z" },
            ] },
        ] })
    }

    #[test]
    fn a_failure_is_a_quota_stop_only_when_the_routes_window_is_exhausted() {
        let now = 1_700_000_000_000;
        let gemini_scope = mixdog_core_api::domain::provider::QuotaLimitScope::Model { models: vec!["gemini".into()], except: Vec::new() };
        assert_eq!(exhausted_until(&report(0.0, 1.0), "gemini-3-pro", now), Some((Some(1_893_474_000_000), Some(gemini_scope))));
        assert_eq!(exhausted_until(&report(0.0, 1.0), "claude-sonnet-4", now), None, "another window's exhaustion is not the route's");
        assert_eq!(exhausted_until(&report(0.5, 0.0), "gemini-3-pro", now), None, "a window with room stays what it is");
    }

    /// A bucket the report marks disabled meters nothing: it is no window, and its exhaustion stops no turn. The
    /// gateway's own summary, in its own spelling, reads as the CLI's report does.
    #[test]
    fn a_disabled_bucket_is_no_window_and_the_gateways_summary_reads_as_the_clis_report() {
        let now = 1_700_000_000_000;
        let disabled = json!({ "groups": [{ "buckets": [
            { "id": "gemini-5h", "window": "5h", "remaining_fraction": 0.0, "reset_time": "2030-01-01T05:00:00Z", "disabled": true },
            { "id": "3p-5h", "window": "5h", "remaining_fraction": 0.5, "reset_time": "2030-01-01T06:00:00Z" },
        ] }] });
        let labels: Vec<Value> = report_windows(&disabled).iter().map(|window| window["label"].clone()).collect();
        assert_eq!(labels, [json!("5H Claude/GPT")]);
        assert_eq!(exhausted_until(&disabled, "gemini-3-pro", now), None);
        let summary = json!({ "groups": [{ "buckets": [
            { "bucketId": "gemini-5h", "window": "5h", "remainingFraction": 0.0, "resetTime": "2030-01-01T05:00:00Z" },
        ] }] });
        let gemini_scope = mixdog_core_api::domain::provider::QuotaLimitScope::Model { models: vec!["gemini".into()], except: Vec::new() };
        assert_eq!(exhausted_until(&summary, "gemini-3-pro", now), Some((Some(1_893_474_000_000), Some(gemini_scope))));
    }

    #[test]
    fn quota_notice_reset_at_parses_duration_and_utc_timestamp() {
        let now = 1_700_000_000_000_i64;
        let base = "Usage Limit Reached\n\nYou have reached your current quota for this period.";
        assert_eq!(quota_notice_reset_at(base, now), None);
        assert_eq!(
            quota_notice_reset_at(&format!("{base} Your limit will reset in 3 days, 8 hours."), now),
            Some((now + (3 * 86_400 + 8 * 3_600) * 1_000) as u64)
        );
        assert_eq!(quota_notice_reset_at(&format!("{base} Your limit will reset in 1 minute."), now), Some((now + 60_000) as u64));
        // 2026-04-15T12:00:00Z = 1_776_254_400_000 ms.
        assert_eq!(quota_notice_reset_at(&format!("{base} Your limit will reset on Apr 15, 2026 12:00 UTC."), now), Some(1_776_254_400_000));
        assert_eq!(quota_notice_reset_at(&format!("{base} Your limit will reset on Feb 29, 2025 00:00 UTC."), now), None);
    }

    #[test]
    fn quota_reading_distinguishes_exhausted_room_and_silent() {
        let now = 1_700_000_000_000_i64;
        let gemini_scope = mixdog_core_api::domain::provider::QuotaLimitScope::Model { models: vec!["gemini".into()], except: Vec::new() };
        assert_eq!(
            quota_reading(&report(0.0, 1.0), "gemini-4-neon", now),
            QuotaReading::Exhausted {
                reset_at: Some(1_893_474_000_000),
                scope: Some(gemini_scope.clone()),
                limits: vec![(gemini_scope, Some(1_893_474_000_000))]
            }
        );
        assert_eq!(quota_reading(&report(0.5, 0.0), "gemini-4-neon", now), QuotaReading::Room);

        let third_party_only = json!({ "groups": [{ "buckets": [
            { "id": "3p-5h", "window": "5h", "remaining_fraction": 0.5, "reset_time": "2030-01-01T06:00:00Z" },
        ] }] });
        assert_eq!(quota_reading(&third_party_only, "gemini-4-neon", now), QuotaReading::Silent);
        assert_eq!(quota_reading(&third_party_only, "claude-sonnet-4", now), QuotaReading::Room);

        let disabled = json!({ "groups": [{ "buckets": [
            { "id": "gemini-5h", "window": "5h", "remaining_fraction": 0.8, "reset_time": "2030-01-01T05:00:00Z", "disabled": true },
        ] }] });
        assert_eq!(quota_reading(&disabled, "gemini-4-neon", now), QuotaReading::Silent);

        let expired = json!({ "groups": [{ "buckets": [
            { "id": "gemini-5h", "window": "5h", "remaining_fraction": 0.5, "reset_time": "2020-01-01T00:00:00Z" },
        ] }] });
        assert_eq!(quota_reading(&expired, "gemini-4-neon", now), QuotaReading::Silent);
        assert_eq!(quota_reading(&json!({ "groups": [] }), "gemini-4-neon", now), QuotaReading::Silent);
    }
}
