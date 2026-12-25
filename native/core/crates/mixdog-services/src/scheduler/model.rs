//! The schedule row, its failure-streak rules and the structured rename refusals.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cron::CronExpr;

/// After a failure the next unattended fire waits `BACKOFF_BASE_MS * 2^(n-1)`; the
/// routine switches itself off at `PAUSE_AFTER_FAILURES` failures in a row.
pub const BACKOFF_BASE_MS: i64 = 60_000;
pub const PAUSE_AFTER_FAILURES: u32 = 5;
pub const HOME_QUEUE_LIMIT: usize = 200;

/// Node reads a row's owner as `row.owner_agent_id || 'lead'` (`schedules-db.mjs` and `webhooks-db.mjs` `rowToDef`): an empty
/// owner is Mixy's. It is applied where a row is read, so a row stored with an empty owner (an import that kept it as it was)
/// reads as `lead` too.
pub(crate) fn lead_if_empty<'de, D: serde::Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    let owner = String::deserialize(de)?;
    Ok(if owner.is_empty() { "lead".to_owned() } else { owner })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ScheduleStatus {
    #[default]
    Active,
    Done,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Schedule {
    pub name: String,
    pub description: String,
    pub when_at: Option<DateTime<Utc>>,
    pub when_cron: Option<String>,
    /// Repeats every this many minutes, counted from `first_at`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub every_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_at: Option<DateTime<Utc>>,
    pub timezone: Option<String>,
    pub cwd: Option<String>,
    pub attachments: Option<Value>,
    pub delivery: Option<String>,
    pub prompt: String,
    pub enabled: bool,
    pub status: ScheduleStatus,
    pub last_fired_at: Option<DateTime<Utc>>,
    pub last_scheduled_at: Option<DateTime<Utc>>,
    pub last_started_at: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub last_failed_at: Option<DateTime<Utc>>,
    pub last_skipped_at: Option<DateTime<Utc>>,
    #[serde(deserialize_with = "lead_if_empty")]
    pub owner_agent_id: String,
    pub executor_agent_id: Option<String>,
    pub consecutive_failures: u32,
    pub result_delivery: Option<Value>,
    pub next_fire_at: Option<DateTime<Utc>>,
    pub deferred_until: Option<DateTime<Utc>>,
    pub skipped_until: Option<DateTime<Utc>>,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            when_at: None,
            when_cron: None,
            every_minutes: None,
            first_at: None,
            timezone: None,
            cwd: None,
            attachments: None,
            delivery: None,
            prompt: String::new(),
            enabled: true,
            status: ScheduleStatus::Active,
            last_fired_at: None,
            last_scheduled_at: None,
            last_started_at: None,
            last_success_at: None,
            last_failed_at: None,
            last_skipped_at: None,
            owner_agent_id: "lead".into(),
            executor_agent_id: None,
            consecutive_failures: 0,
            result_delivery: None,
            next_fire_at: None,
            deferred_until: None,
            skipped_until: None,
            created_at: None,
            updated_at: None,
        }
    }
}

impl Schedule {
    /// Checks the row invariants: exactly one of `whenAt`/`whenCron`/`everyMinutes`, a valid
    /// cron expression, an interval of a minute or more with its first run, and a known timezone.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() {
            return Err("schedule name is required".into());
        }
        if self.prompt.is_empty() {
            return Err("schedule prompt is required".into());
        }
        match (&self.when_at, &self.when_cron, self.every_minutes) {
            (Some(_), None, None) => {}
            (None, Some(cron), None) => {
                CronExpr::parse(cron).map_err(|e| e.0)?;
            }
            (None, None, Some(_)) => {
                self.interval().ok_or("everyMinutes must be 1 or more, with a firstAt")?;
            }
            _ => return Err("exactly one of whenAt, whenCron and everyMinutes is required".into()),
        }
        if let Some(tz) = self.timezone.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            super::zone::resolve(tz).ok_or_else(|| format!("invalid schedule timezone \"{tz}\""))?;
        }
        Ok(())
    }

    /// The interval and first run of a schedule that repeats at a fixed interval. The first run is taken to the
    /// millisecond, as it is shown: a row can hold finer digits, and the shown value sent back is the same timing.
    pub fn interval(&self) -> Option<(Duration, DateTime<Utc>)> {
        let minutes = self.every_minutes.filter(|m| *m > 0)?;
        Some((Duration::minutes(minutes.into()), DateTime::from_timestamp_millis(self.first_at?.timestamp_millis())?))
    }

    /// The slot an interval waits for: its first run, then one interval after the last claimed slot.
    pub fn interval_due(&self) -> Option<DateTime<Utc>> {
        let (every, first) = self.interval()?;
        self.last_scheduled_at.map_or(Some(first), |last| last.checked_add_signed(every))
    }

    /// The latest slot of the interval's rhythm that is not after `now`; None while the due one is ahead.
    pub fn interval_elapsed(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let (every, _) = self.interval()?;
        let due = self.interval_due()?;
        let late = (now - due).num_milliseconds();
        (late >= 0).then(|| due + Duration::milliseconds(late - late % every.num_milliseconds()))
    }

    /// "every 5h 5m".
    pub fn interval_text(&self) -> Option<String> {
        self.interval()?;
        let minutes = self.every_minutes?;
        Some(match (minutes / 60, minutes % 60) {
            (0, m) => format!("every {m}m"),
            (h, 0) => format!("every {h}h"),
            (h, m) => format!("every {h}h {m}m"),
        })
    }

    /// The later of a still-future `deferredUntil` and `skippedUntil`, if any.
    pub fn skip_until(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        [self.deferred_until, self.skipped_until].into_iter().flatten().filter(|t| *t > now).max()
    }
}

/// How long (ms) an unattended fire still waits after `consecutive_failures`, the latest
/// at `last_failed_at`; 0 when it may run.
pub fn backoff_remaining_ms(consecutive_failures: u32, last_failed_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> i64 {
    let Some(at) = last_failed_at else { return 0 };
    if consecutive_failures < 1 {
        return 0;
    }
    let wait = BACKOFF_BASE_MS.saturating_mul(1i64 << (consecutive_failures - 1).min(40));
    (at.timestamp_millis().saturating_add(wait) - now.timestamp_millis()).max(0)
}

pub const SCHEDULE_NAME_TAKEN: &str = "SCHEDULE_NAME_TAKEN";
pub const SCHEDULE_RENAME_RUNNING: &str = "SCHEDULE_RENAME_RUNNING";
pub const SCHEDULE_RENAME_RELOAD_FAILED: &str = "SCHEDULE_RENAME_RELOAD_FAILED";
pub const SCHEDULE_RENAME_UNCERTAIN: &str = "SCHEDULE_RENAME_UNCERTAIN";
pub const SCHEDULE_CRON_INVALID: &str = "SCHEDULE_CRON_INVALID";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleError {
    NameTaken { name: String },
    RenameRunning { name: String },
    RenameReloadFailed { name: String, cause: String },
    RenameUncertain { cause: String },
    CronInvalid { expression: String, reason: Option<mixdog_protocol::ScheduleCronInvalidReason> },
    Store(String),
    Run(String),
}

impl ScheduleError {
    /// The code and public detail a reply may carry; nothing else crosses.
    pub fn code_and_detail(&self) -> Option<(&'static str, Option<mixdog_protocol::DomainErrorDetail>)> {
        use mixdog_protocol::DomainErrorDetail;
        match self {
            Self::NameTaken { name } => Some((SCHEDULE_NAME_TAKEN, (!name.is_empty()).then(|| DomainErrorDetail::ScheduleNameTaken { name: name.clone() }))),
            Self::RenameRunning { name } => {
                Some((SCHEDULE_RENAME_RUNNING, (!name.is_empty()).then(|| DomainErrorDetail::ScheduleRenameRunning { name: name.clone() })))
            }
            Self::RenameReloadFailed { name, .. } => {
                Some((SCHEDULE_RENAME_RELOAD_FAILED, (!name.is_empty()).then(|| DomainErrorDetail::ScheduleRenameReloadFailed { name: name.clone() })))
            }
            Self::RenameUncertain { .. } => Some((SCHEDULE_RENAME_UNCERTAIN, None)),
            Self::CronInvalid { expression, reason } => Some((
                SCHEDULE_CRON_INVALID,
                (!expression.is_empty()).then(|| DomainErrorDetail::ScheduleCronInvalid { expression: expression.clone(), reason: *reason }),
            )),
            Self::Store(_) | Self::Run(_) => None,
        }
    }
}

impl std::fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NameTaken { name } => write!(f, "A schedule named \"{name}\" already exists."),
            Self::RenameRunning { name } => {
                write!(f, "Schedule \"{name}\" is running. Rename it after the run finishes.")
            }
            Self::RenameReloadFailed { name, cause } => {
                write!(f, "Renamed to \"{name}\", but reloading the scheduler failed ({cause}); it is armed on the next reload.")
            }
            Self::RenameUncertain { cause } => {
                write!(f, "The rename may or may not have applied (the scheduler did not answer: {cause}). Check the schedule list.")
            }
            Self::CronInvalid { expression, reason: Some(mixdog_protocol::ScheduleCronInvalidReason::FieldCount) } => {
                write!(f, "invalid cron expression \"{expression}\": expected 5 or 6 fields")
            }
            Self::CronInvalid { expression, reason: None } => {
                write!(f, "invalid cron expression \"{expression}\"")
            }
            Self::Store(m) | Self::Run(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ScheduleError {}
#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    #[test]
    fn backoff_doubles_per_failure() {
        let failed = at("2025-01-01T00:00:00Z");
        let now = at("2025-01-01T00:00:30Z");
        assert_eq!(backoff_remaining_ms(0, Some(failed), now), 0);
        assert_eq!(backoff_remaining_ms(1, Some(failed), now), 30_000);
        assert_eq!(backoff_remaining_ms(3, Some(failed), now), 210_000);
        assert_eq!(backoff_remaining_ms(2, None, now), 0);
    }

    #[test]
    fn validate_requires_one_trigger() {
        let mut s = Schedule { name: "a".into(), prompt: "p".into(), ..Default::default() };
        assert!(s.validate().is_err());
        s.when_cron = Some("0 9 * * *".into());
        assert!(s.validate().is_ok());
        s.when_at = Some(at("2025-01-01T00:00:00Z"));
        assert!(s.validate().is_err());
        s.when_at = None;
        s.every_minutes = Some(305);
        s.first_at = Some(at("2025-01-01T00:00:00Z"));
        assert!(s.validate().is_err());
        s.when_cron = None;
        assert!(s.validate().is_ok());
        s.every_minutes = Some(0);
        assert!(s.validate().is_err());
        s.every_minutes = Some(305);
        s.first_at = None;
        assert!(s.validate().is_err());
        s.every_minutes = None;
        s.when_cron = Some("0 9 * * *".into());
        s.timezone = Some("Mars/Base".into());
        assert_eq!(s.validate().unwrap_err(), "invalid schedule timezone \"Mars/Base\"");
    }

    #[test]
    fn an_interval_is_worded_in_hours_and_minutes() {
        let text = |minutes| Schedule { every_minutes: Some(minutes), first_at: Some(at("2025-01-01T00:00:00Z")), ..Default::default() }.interval_text();
        assert_eq!([305, 300, 30].map(text), ["every 5h 5m", "every 5h", "every 30m"].map(|t| Some(t.to_owned())));
    }

    /// The row format is shared with releases that know no interval: a row without one carries neither key.
    #[test]
    fn a_row_without_an_interval_is_written_as_before() {
        let row = serde_json::to_value(Schedule { when_cron: Some("0 9 * * *".into()), ..Default::default() }).unwrap();
        assert!(row.get("everyMinutes").is_none() && row.get("firstAt").is_none());
    }

    #[test]
    fn error_fields_expose_only_codes_and_public_details() {
        use mixdog_protocol::{DomainErrorDetail, ScheduleCronInvalidReason};
        let e = ScheduleError::RenameReloadFailed { name: "n".into(), cause: "secret".into() };
        assert_eq!(e.code_and_detail(), Some((SCHEDULE_RENAME_RELOAD_FAILED, Some(DomainErrorDetail::ScheduleRenameReloadFailed { name: "n".into() }))));
        assert_eq!(ScheduleError::Store("x".into()).code_and_detail(), None);
        assert_eq!(ScheduleError::RenameUncertain { cause: "c".into() }.code_and_detail(), Some((SCHEDULE_RENAME_UNCERTAIN, None)));
        let bad_count = ScheduleError::CronInvalid { expression: "0 9 *".into(), reason: Some(ScheduleCronInvalidReason::FieldCount) };
        assert_eq!(
            bad_count.code_and_detail(),
            Some((
                SCHEDULE_CRON_INVALID,
                Some(DomainErrorDetail::ScheduleCronInvalid { expression: "0 9 *".into(), reason: Some(ScheduleCronInvalidReason::FieldCount) })
            ))
        );
        assert_eq!(bad_count.to_string(), "invalid cron expression \"0 9 *\": expected 5 or 6 fields");
        let bad_syntax = ScheduleError::CronInvalid { expression: "61 9 * * *".into(), reason: None };
        assert_eq!(
            bad_syntax.code_and_detail(),
            Some((SCHEDULE_CRON_INVALID, Some(DomainErrorDetail::ScheduleCronInvalid { expression: "61 9 * * *".into(), reason: None })))
        );
        assert_eq!(bad_syntax.to_string(), "invalid cron expression \"61 9 * * *\"");
    }
}
