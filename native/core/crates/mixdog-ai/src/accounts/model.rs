//! The stored shapes of `provider-accounts.json`: field names are Node's
//! (camelCase), unknown fields survive a rewrite, and timestamps are integer
//! milliseconds (a float written by another build reads as its integer part).

use mixdog_core_api::domain::provider::QuotaLimitScope;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;

fn ms<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    Ok(f64::deserialize(d)? as i64)
}

fn opt_ms<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.map(|v| v as i64))
}

/// A usage cap is a 10-point percentage below 100; anything else stored there is no cap, so a hand-edited value never
/// fails the roster's read.
fn opt_cap<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u8>, D::Error> {
    Ok(Option::<Value>::deserialize(d)?.and_then(|v| v.as_f64()).and_then(usage_cap))
}

/// The cap `percent` names: `Some` for 10, 20, … 90; 100 and above (or anything unusable) is no cap.
pub fn usage_cap(percent: f64) -> Option<u8> {
    ((10.0..100.0).contains(&percent) && percent % 10.0 == 0.0).then_some(percent as u8)
}

/// The `Window::extra` key holding what the provider states is left of the window.
pub const REMAINING: &str = "remaining";

/// The `Window::extra` key holding the stamp of the sign-in whose request measured the window, so a later reading of
/// that same sign-in can retire it and a reading of another cannot.
pub const CREDENTIAL: &str = "credential";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub used_pct: Option<f64>,
    #[serde(default, deserialize_with = "opt_ms")]
    pub reset_at: Option<i64>,
    /// Model-id tokens the window gates (empty: a display-only meter).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    /// Gates every model but these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub except: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<String>,
    /// `Some(false)`: a full meter is only a usage counter (the scope still says which models it
    /// covers), so it refuses nothing. Absent: a full meter refuses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    #[serde(default)]
    pub windows: Vec<Window>,
    #[serde(default, deserialize_with = "ms")]
    pub checked_at: i64,
}

/// The most the windows behind a refusal have read as used since it. Bound to its block by the deadline: an older build
/// keeps a row's unknown fields beside a newer block of its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakUse {
    #[serde(deserialize_with = "ms")]
    pub until: i64,
    /// `None`: no reading of them is known yet.
    #[serde(default)]
    pub used_pct: Option<f64>,
}

/// One refusal window. `blocked_source` is `retry-after` when the server
/// scheduled it; `blocked_quota` marks quota evidence; `blocked_with_credits`
/// records that the refusal happened while credit use was on and the reading
/// already showed usable credits.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Block {
    #[serde(deserialize_with = "ms")]
    pub blocked_until: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_limit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_quota: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_with_credits: Option<bool>,
    /// The refusal named its quota reset and `blocked_until` is that reset: the window it ran out stays out until then,
    /// unless a reading shows it refilled ([`Self::peak`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reset: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_peak: Option<PeakUse>,
    /// The models the refused allowance serves, known without a reading of the meters ([`super::policy::model_group`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_scope: Option<QuotaLimitScope>,
}

impl Block {
    /// The peak recorded for this very block; `None` for one a build without peaks recorded.
    pub fn peak(&self) -> Option<&PeakUse> {
        self.blocked_peak.as_ref().filter(|peak| peak.until == self.blocked_until)
    }
}

/// One account row. The latest block's fields sit on the row; earlier blocks
/// of other buckets still running are in `blocked_buckets`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_credits: Option<bool>,
    #[serde(default, deserialize_with = "opt_ms", skip_serializing_if = "Option::is_none")]
    pub blocked_until: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_limit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_quota: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_with_credits: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reset: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_peak: Option<PeakUse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_scope: Option<QuotaLimitScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_buckets: Option<Vec<Block>>,
    /// The user's own ceiling on every percentage window of the account: a window at or past it serves no model it
    /// gates. `None`: no cap.
    #[serde(default, deserialize_with = "opt_cap", skip_serializing_if = "Option::is_none")]
    pub usage_cap: Option<u8>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Account {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), ..Self::default() }
    }

    /// Every block the account holds, oldest first.
    pub fn blocks(&self) -> Vec<Block> {
        let mut blocks = self.blocked_buckets.clone().unwrap_or_default();
        if let Some(blocked_until) = self.blocked_until {
            blocks.push(Block {
                blocked_until,
                blocked_model: self.blocked_model.clone(),
                blocked_limit: self.blocked_limit.clone(),
                blocked_source: self.blocked_source.clone(),
                blocked_quota: self.blocked_quota,
                blocked_with_credits: self.blocked_with_credits,
                blocked_reset: self.blocked_reset,
                blocked_peak: self.blocked_peak.clone(),
                blocked_scope: self.blocked_scope.clone(),
            });
        }
        blocks
    }

    pub fn clear_blocks(&mut self) {
        self.blocked_until = None;
        self.blocked_model = None;
        self.blocked_limit = None;
        self.blocked_source = None;
        self.blocked_quota = None;
        self.blocked_with_credits = None;
        self.blocked_reset = None;
        self.blocked_peak = None;
        self.blocked_scope = None;
        self.blocked_buckets = None;
    }

    pub fn set_blocks(&mut self, mut blocks: Vec<Block>) {
        self.clear_blocks();
        let Some(latest) = blocks.pop() else { return };
        self.blocked_until = Some(latest.blocked_until);
        self.blocked_model = latest.blocked_model;
        self.blocked_limit = latest.blocked_limit;
        self.blocked_source = latest.blocked_source;
        self.blocked_quota = latest.blocked_quota;
        self.blocked_with_credits = latest.blocked_with_credits;
        self.blocked_reset = latest.blocked_reset;
        self.blocked_peak = latest.blocked_peak;
        self.blocked_scope = latest.blocked_scope;
        if !blocks.is_empty() {
            self.blocked_buckets = Some(blocks);
        }
    }

    /// The row holding only the blocks `keep` accepts.
    pub fn with_blocks(&self, keep: impl Fn(&Block) -> bool) -> Account {
        let mut row = self.clone();
        row.set_blocks(self.blocks().into_iter().filter(keep).collect());
        row
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    Manual,
    Limit,
    Headroom,
}

impl Policy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Limit => "limit",
            Self::Headroom => "headroom",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "manual" => Some(Self::Manual),
            "limit" => Some(Self::Limit),
            "headroom" => Some(Self::Headroom),
            _ => None,
        }
    }
}

/// One provider's roster.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pool {
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub selected_id: Option<String>,
    /// Written beside `policy` for builds that know only `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_credits: Option<bool>,
    /// The usage of the provider's own sign-in while no account is stored: the implicit `default` account's, which the
    /// row made for it takes over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implicit_usage: Option<Usage>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Pool {
    fn default() -> Self {
        Self {
            accounts: Vec::new(),
            selected_id: None,
            auto: Some(true),
            policy: Some("limit".into()),
            use_credits: None,
            implicit_usage: None,
            extra: Map::new(),
        }
    }
}

impl Pool {
    /// `auto` decides whether switching is on at all; otherwise `headroom`
    /// when stored, else `limit`.
    pub fn policy(&self) -> Policy {
        if self.auto == Some(false) {
            return Policy::Manual;
        }
        if self.policy.as_deref() == Some("headroom") { Policy::Headroom } else { Policy::Limit }
    }

    pub fn set_policy(&mut self, policy: Policy) {
        self.policy = Some(policy.as_str().into());
        self.auto = Some(policy != Policy::Manual);
    }

    pub fn uses_credits(&self) -> bool {
        self.use_credits == Some(true)
    }

    pub fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|row| row.id == id)
    }

    pub fn selected(&self) -> Option<&Account> {
        self.selected_id.as_deref().and_then(|id| self.account(id))
    }

    /// The stored usage of account `id`: its row's, or with no account stored, the implicit `default` account's.
    pub(crate) fn usage_mut(&mut self, id: &str) -> Option<&mut Option<Usage>> {
        if self.accounts.is_empty() && id == "default" {
            return Some(&mut self.implicit_usage);
        }
        self.accounts.iter_mut().find(|row| row.id == id).map(|row| &mut row.usage)
    }
}
