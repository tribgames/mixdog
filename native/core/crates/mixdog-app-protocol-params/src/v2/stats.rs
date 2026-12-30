//! Params and results of `stats/*`: the statistics people share with each other, and taking part in them. Not
//! `usage/getUsageStats`, which is this data folder's own usage. Times are epoch ms.

use mixdog_protocol::JsonValue;
use mixdog_protocol::OpId;
use mixdog_protocol::ThreadId;
use serde::Deserialize;
use serde::Serialize;

use super::params::has_op_id;

/// Whether the statistics can be joined, and whether this data folder takes part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StatsSharing {
    /// `false`: this version has no statistics; nothing of them is shown.
    pub offered: bool,
    pub joined: bool,
    /// The person answered whether to take part, or put it off, on any client: the `desktop.statsAsked` of the `config` section,
    /// written with `config/value/write` or by an answer (`stats/setStatsSharing`).
    pub asked: bool,
    /// Since when it takes part; absent when it does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub since: Option<i64>,
    /// What is still on its way in the first two minutes after joining.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awaits: Option<StatsAwaits>,
}

/// `report`: the server has not taken the first report yet. `file`: it just has, and the published figures are about to follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum StatsAwaits {
    Report,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct SharedStatsQuery {
    /// Days the figures cover up to today: 1, 7 or 30. Without it and `day` only `sharing` is answered and nothing is fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<u32>,
    /// The day before today the figures are about, `YYYY-MM-DD`, in place of a period.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<String>,
    /// Answers with the figures kept and asks the server nothing; otherwise it is asked for the newest each time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
}

/// Params of `stats/getSharedStats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StatsGetSharedStatsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    pub input: SharedStatsQuery,
}

/// Result of `stats/getSharedStats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct SharedStats {
    pub sharing: StatsSharing,
    /// The published figures as the server signed them (`kind: "mixdog-stats"`; the shape is that of the server's `sample/`).
    /// Absent while there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub figures: Option<JsonValue>,
    /// When the server last said that `figures` are the newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub checked_at: Option<i64>,
    /// The server could not be asked now; `figures`, if any, are the ones kept.
    pub unreachable: bool,
}

/// Params of `stats/setStatsSharing`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StatsSetStatsSharingParams {
    pub op_id: OpId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    pub enabled: bool,
}

has_op_id!(StatsSetStatsSharingParams);

/// Params of `stats/lookIn`: none; answers `null` at once.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatsLookInParams {}

/// Params of `stats/previewStatsReport`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StatsPreviewStatsReportParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
}

/// Params of `stats/getCreditedPeople`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StatsGetCreditedPeopleParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
}

/// The GitHub logins of the published list, in its order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct CreditedNames {
    pub sponsors: Vec<String>,
    pub contributors: Vec<String>,
}

/// Result of `stats/getCreditedPeople`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct CreditedPeople {
    /// Absent while the list was never read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub people: Option<CreditedNames>,
}

/// The next report to the statistics server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct StatsNextReport {
    /// The UTC day it is about, `YYYY-MM-DD`.
    pub day: String,
    /// Its body, JSON, letter for letter.
    pub body: String,
    /// The day is over, and `body` is sent as it is. Otherwise it is what the day comes to so far.
    pub closed: bool,
}

/// Result of `stats/previewStatsReport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StatsReportPreview {
    /// Absent while this data folder does not take part: nothing is counted then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<StatsNextReport>,
}
