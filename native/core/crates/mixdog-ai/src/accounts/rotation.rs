//! The pool's send (`account-pool.mjs` `poolSend`): walks the eligible
//! accounts until one answers, blocking the ones whose quota window is spent
//! or whose auth/entitlement failed on the way. It is provider-neutral: the
//! caller supplies an [`AccountSender`] that performs one account-bound attempt
//! (scoped session id, replay filtering, the adapter itself) and a [`UsageProbe`]
//! that re-measures an account's plan usage into the store. Quota refusals,
//! rate limits the provider's policy rotates on, 429s the account's own meters
//! show spent, and (in automatic pool policy only) account-scoped 401/403
//! auth/entitlement failures move a send to the next eligible account before
//! visible output is emitted. Manual account policy stays strictly pinned, and
//! server-side failures end the send on the account they hit.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use tokio_util::sync::CancellationToken;

use super::Account;
use super::AccountError;
use super::AccountStore;
use super::BlockOptions;
use super::MAX_ACCOUNTS;
use super::Policy;
use super::Pool;
use super::is_custom_key_provider;
use super::policy;
use crate::oauth::Pace;

pub(crate) fn uses_bound_plan_evidence(provider: &str) -> bool {
    matches!(provider, "anthropic-oauth" | "antigravity-oauth" | "cursor-oauth" | "opencode-go-oauth")
}

/// The cooldown an account's provider asks for when the server named none.
const INFERRED_COOLDOWN_MS: i64 = 5 * 60_000;
/// Cooldown applied to an account row that failed auth/entitlement in automatic pool mode.
const AUTH_COOLDOWN_MS: i64 = 5 * 60_000;
/// Pacing of the re-measure of refused accounts.
const PROBE_INTERVAL_MS: i64 = 5 * 60_000;
/// How old a reading may be when the pool picks an account other than the one the send prefers. An older one is
/// measured again before the choice (see `measure_fallback_candidates`).
const FALLBACK_READING_MAX_AGE_MS: i64 = 5 * 60_000;
const SESSION_ACCOUNT_LIMIT: usize = 1000;

/// A provider's roster cooldowns (`accountCooldownPolicy`).
#[derive(Clone, Debug, Default)]
pub struct CooldownPolicy {
    pub floor_ms: Option<i64>,
    pub rate_limited_ms: Option<i64>,
    /// Escalates per consecutive quota refusal of one account.
    pub quota_steps_ms: Vec<i64>,
    pub unknown_ms: Option<i64>,
    /// Rotate on a plain 429 rate limit too.
    pub rotate_on_rate_limit: bool,
    /// When every eligible account is only cooling down, wait for the
    /// earliest cooldown while the send's total wait stays within this bound.
    pub wait_for_cooldown_ms: Option<i64>,
}

/// One failed account-bound attempt, with the facts only the attempt knows.
#[derive(Clone, Debug)]
pub struct Failed {
    pub error: ProviderError,
    /// Output already reached the caller.
    pub emitted: bool,
    /// Re-issuing the request is unsafe.
    pub unsafe_to_retry: bool,
    /// The server's id of the limit the refusal named.
    pub quota_limit: String,
}

impl Failed {
    pub fn new(error: ProviderError) -> Self {
        let quota_limit = error.quota_limit.as_deref().unwrap_or_default().to_owned();
        Self { unsafe_to_retry: error.unsafe_to_retry, error, emitted: false, quota_limit }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Waiting out a cooldown or switching account.
    Reconnecting { message: String, wait_ms: Option<i64>, retry_at: Option<i64> },
    /// A fallback became the selected account.
    AccountChanged { provider: String, account_id: String, at: i64 },
}

/// One account-bound attempt of the caller's request.
#[async_trait]
pub trait AccountSender<T: Send>: Send + Sync {
    fn cooldown_policy(&self, account_id: &str) -> Option<CooldownPolicy>;
    /// Sends under `account_id`. `scoped` is false for a provider with no
    /// roster, whose send is the plain one.
    async fn send(&self, account_id: &str, scoped: bool) -> Result<T, Failed>;
    /// Called only when another account request is about to replace this refusal. Without a
    /// billing owner a billed refusal must surface intact, not disappear into a pool retry.
    fn abandon(&self, error: &mut ProviderError) -> bool {
        error.partial_usage.is_none()
    }
    /// Stamps the serving account on the answer; `binding_id` is the account
    /// the session stays bound to.
    fn stamp(&self, result: &mut T, account_id: &str, binding_id: &str);
    fn notify(&self, stage: Stage);
}

/// Re-measures an account's plan usage and records it in the store (the
/// usage endpoint costs no model tokens). Failures are the probe's to absorb.
#[async_trait]
pub trait UsageProbe: Send + Sync {
    async fn measure(&self, provider: &str, account_id: &str, force: bool);

    /// Re-measures and returns `true` only when a fresh reading was recorded in the store.
    async fn measure_recorded(&self, provider: &str, account_id: &str, force: bool) -> bool {
        self.measure(provider, account_id, force).await;
        false
    }
}

pub struct SendContext {
    pub model: String,
    pub session_id: Option<String>,
    /// The account the history or provider state says the session ran on.
    pub bound_hint: Option<String>,
    pub cancel: CancellationToken,
    /// Plan quota cached for a provider with no roster (credit use off).
    pub implicit_plan_usage: Option<Account>,
    /// Whether the stored plan meters (roster rows' and the implicit one) describe where this send goes. Without it
    /// (a destination the configuration redirects, whose scope the meters were not proven for) they steer nothing, for
    /// the roster and for no roster alike; refusals the destination itself gave still do.
    pub plan_meters_apply: bool,
    /// The account the route is pinned to (`RequestOptions::account_pin`).
    pub account_pin: Option<String>,
}

impl SendContext {
    fn scope(mut pool: Pool, plan_meters_apply: bool) -> Pool {
        if !plan_meters_apply {
            for row in &mut pool.accounts {
                row.usage = None;
            }
        }
        pool
    }

    /// A pinned send sees a roster of its pinned account alone, held by hand: the manual policy's walk then never
    /// rotates to a sibling, never binds a session elsewhere and never commits a selection (the account is the
    /// selected one of this view only). An account the roster no longer has leaves the view empty.
    fn pinned(&self, mut pool: Pool) -> Pool {
        if let Some(pin) = self.account_pin.as_deref() {
            pool.accounts.retain(|row| row.id == pin);
            pool.selected_id = Some(pin.to_owned());
            pool.set_policy(Policy::Manual);
        }
        pool
    }

    /// The pinned account is gone from the roster.
    fn pin_missing(&self, pool: &Pool) -> bool {
        self.account_pin.is_some() && pool.accounts.is_empty()
    }

    /// A pinned route's stop is its account's own: the proof names the pin unless the cap or the account's absence
    /// already says what holds it.
    fn own(&self, mut proof: QuotaExhausted) -> QuotaExhausted {
        if self.account_pin.is_some() && proof.hold.is_none() {
            proof.hold = Some(mixdog_core_api::domain::provider::QuotaHold::PinnedLimit);
        }
        proof
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaExhausted {
    pub provider: String,
    pub model: String,
    pub reset_at: Option<i64>,
    pub limit_scope: Option<mixdog_core_api::domain::provider::QuotaLimitScope>,
    pub hold: Option<mixdog_core_api::domain::provider::QuotaHold>,
}

impl QuotaExhausted {
    /// The proof `rows` give that none of them serves `model`: the earliest reset, the limits' scope, and the cap when
    /// the caps alone hold them.
    fn of(provider: &str, model: &str, rows: &[Account], now: i64, credits: bool) -> Self {
        Self {
            provider: provider.to_owned(),
            model: model.to_owned(),
            reset_at: policy::accounts_reset_at(rows, now, model, credits),
            limit_scope: policy::accounts_limit_scope(rows, now, model, credits),
            hold: policy::accounts_cap(rows, now, model, credits).map(|percent| mixdog_core_api::domain::provider::QuotaHold::Cap { percent }),
        }
    }

    /// The proof as the route's admission reads it.
    pub(crate) fn info(self) -> mixdog_core_api::domain::provider::QuotaExhaustionInfo {
        mixdog_core_api::domain::provider::QuotaExhaustionInfo {
            reset_at: self.reset_at.and_then(|ms| u64::try_from(ms).ok()).filter(|&ms| ms > 0),
            limit_scope: self.limit_scope,
            hold: self.hold,
        }
    }

    /// The pinned account is gone: nothing on the roster resets it.
    pub(crate) fn pin_missing(provider: &str, model: &str) -> Self {
        Self {
            provider: provider.to_owned(),
            model: model.to_owned(),
            reset_at: None,
            limit_scope: Some(mixdog_core_api::domain::provider::QuotaLimitScope::Account),
            hold: Some(mixdog_core_api::domain::provider::QuotaHold::PinMissing),
        }
    }
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant, reason = "Forward canonical ProviderError by value without an extra error allocation or changing public constructors")]
pub enum Cause {
    /// The provider's own error.
    Provider(ProviderError),
    /// `provider_accounts_exhausted`.
    AccountsExhausted {
        use_credits: bool,
    },
    /// The account the route is pinned to is gone from the roster.
    PinMissing,
    /// `rate_limited`: every account is cooling down.
    CoolingDown {
        retry_after_ms: Option<i64>,
    },
    /// A plain error with no provider response behind it.
    Message(String),
    Cancelled,
    Store(AccountError),
}

const ATTEMPTS_EXHAUSTED: &str = "Provider account attempts exhausted.";

/// A send that ended without an answer. `quota_exhausted` is the proof that
/// no account can serve the model, not a generic 429 or a stopped loop.
#[derive(Debug)]
pub struct PoolError {
    pub cause: Cause,
    pub quota_exhausted: Option<QuotaExhausted>,
}

impl PoolError {
    fn of(cause: Cause) -> Self {
        Self { cause, quota_exhausted: None }
    }

    /// The text of the error Node's pool throws for this end (`account-pool.mjs`
    /// `accountsExhaustedError`, `accountsCoolingDownError`, or the error that ended the send).
    pub fn message(&self) -> String {
        let pinned_limit = self.quota_exhausted.as_ref().and_then(|proof| proof.hold) == Some(mixdog_core_api::domain::provider::QuotaHold::PinnedLimit);
        match &self.cause {
            Cause::Provider(error) => error.message.clone(),
            Cause::AccountsExhausted { .. } if pinned_limit => {
                "The account this route is pinned to has reached its limit. Pick another account, or Auto, for the route, or wait for the limit to reset."
                    .into()
            }
            Cause::AccountsExhausted { use_credits: true } => "All connected accounts have exhausted their quota. Check account usage and reset times.".into(),
            Cause::AccountsExhausted { use_credits: false } => {
                "The plan limit is reached and credit use is off. Turn on credit use or wait for the limit to reset.".into()
            }
            Cause::PinMissing => "The account this route is pinned to is no longer connected. Pick another account, or Auto, for the route.".into(),
            Cause::CoolingDown { .. } => "Every connected account is cooling down after a rate limit. Try again shortly.".into(),
            Cause::Message(message) => message.clone(),
            Cause::Cancelled => "This operation was aborted".into(),
            Cause::Store(error) => error.to_string(),
        }
    }
}

impl From<AccountError> for PoolError {
    fn from(err: AccountError) -> Self {
        Self::of(Cause::Store(err))
    }
}

#[derive(Default)]
struct State {
    quota_strikes: HashMap<String, usize>,
    last_probe: HashMap<String, i64>,
    measured: HashSet<String>,
    sessions: HashMap<String, String>,
    session_order: Vec<String>,
}

/// What one send has done to the roster.
#[derive(Default)]
struct Ledger {
    attempted: HashSet<String>,
    evidenced: HashSet<String>,
    cooled: HashSet<String>,
    waited_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthFailureScope {
    /// Whole account cannot authenticate or serve any model.
    Account,
    /// Account is signed in, but lacks entitlement/access for the requested model.
    Model,
}

#[derive(Clone, Debug)]
struct Verdict {
    exhausted: bool,
    auth: Option<AuthFailureScope>,
    evidence: bool,
    credit_measured: bool,
    until: i64,
    server_scheduled: bool,
    reset: bool,
    /// The account's own reading holds it at its usage cap: the cap holds it while the reading does, so no block is kept.
    capped: bool,
}

impl Verdict {
    fn not_exhausted() -> Self {
        Self { exhausted: false, auth: None, evidence: false, credit_measured: false, until: 0, server_scheduled: false, reset: false, capped: false }
    }
}

fn clamp_ms(value: Option<i64>, fallback: i64) -> i64 {
    value.filter(|v| *v >= 0).unwrap_or(fallback)
}

fn is_server_side(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::Overloaded | ErrorKind::Transient | ErrorKind::ServiceTierUnavailable)
}

fn normalized_error_code(error: &ProviderError) -> Option<String> {
    let raw = error.code.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    Some(lower.strip_prefix("error_").unwrap_or(&lower).to_owned())
}

fn is_account_wide_block_code(code: &str) -> bool {
    matches!(
        code,
        "api_key_service_blocked"
            | "service_disabled"
            | "validation_required"
            | "suspicious_usage_blocked"
            | "account_closed"
            | "account_blocked"
            | "account_disabled"
            | "account_suspended"
            | "organization_disabled"
            | "workspace_disabled"
            | "subscription_required"
            | "subscription_inactive"
            | "billing_disabled"
            | "billing_not_active"
    )
}

fn is_model_entitlement_code(code: &str) -> bool {
    matches!(
        code,
        "not_high_enough_permissions"
            | "pro_user_only"
            | "model_blocked"
            | "usage_not_included"
            | "model_access_denied"
            | "model_not_allowed"
            | "plan_required"
            | "tier_required"
            | "entitlement_required"
            | "insufficient_tier"
    )
}

fn auth_failure_scope(error: &ProviderError) -> Option<AuthFailureScope> {
    if is_server_side(error.kind) {
        return None;
    }
    if error.reauth_required || error.account_blocked || error.verification_url.is_some() || error.kind == ErrorKind::Auth {
        return Some(AuthFailureScope::Account);
    }
    let code = normalized_error_code(error);
    if error.status == Some(401) && (error.kind.is_quota() || error.kind == ErrorKind::Unknown) {
        return Some(AuthFailureScope::Account);
    }
    if error.status == Some(403) && error.kind == ErrorKind::Billing {
        return Some(AuthFailureScope::Account);
    }
    if let Some(code) = code.as_deref()
        && is_account_wide_block_code(code)
        && (error.kind == ErrorKind::Permission || matches!(error.status, Some(401 | 403)))
    {
        return Some(AuthFailureScope::Account);
    }
    if error.status == Some(403) && matches!(error.kind, ErrorKind::Entitlement | ErrorKind::QuotaExhausted) {
        return Some(AuthFailureScope::Model);
    }
    if (error.kind == ErrorKind::Permission && matches!(error.status, None | Some(401 | 403)))
        || (error.status == Some(403) && error.kind == ErrorKind::Unknown)
    {
        return code.as_deref().filter(|c| is_model_entitlement_code(c)).map(|_| AuthFailureScope::Model);
    }
    None
}

fn cooling_until(row: &Account, model: &str) -> i64 {
    policy::account_blocked_until(&row.with_blocks(|b| !policy::is_auth_block(b)), model).unwrap_or(0)
}

fn earliest_cooldown_ms(rows: &[Account], now: i64, model: &str) -> Option<i64> {
    rows.iter().map(|r| cooling_until(r, model)).filter(|until| *until > now).min().map(|until| until - now)
}

/// Shared roster-rotation state of one process: quota strikes, probe pacing,
/// session bindings. Clone it freely; clones share the state.
#[derive(Clone)]
pub struct AccountRotation {
    store: AccountStore,
    probe: Arc<dyn UsageProbe>,
    pace: Arc<dyn Pace>,
    state: Arc<Mutex<State>>,
}

impl AccountRotation {
    pub fn new(store: AccountStore, probe: Arc<dyn UsageProbe>, pace: Arc<dyn Pace>) -> Self {
        // One clock for the stored blocks and the waits.
        Self { store: store.with_clock(pace.clone()), probe, pace, state: Arc::default() }
    }

    /// The service clock (`Pace::now_ms`), the one the store's blocks use.
    fn now(&self) -> i64 {
        self.store.now_ms()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sending is the user asking for a current answer: called once per agent
    /// loop entry, never per in-turn provider round.
    pub fn reset_probe_pacing(&self) {
        self.state().last_probe.clear();
    }

    /// Test seam: records a probe of the account now, as a measurement does.
    #[cfg(any(test, feature = "test-support"))]
    pub fn mark_probed(&self, provider: &str, account_id: &str) {
        let now = self.now();
        self.state().last_probe.insert(format!("{provider}:{account_id}"), now);
    }

    /// Test seam: whether the account's probe pacing is still recorded.
    #[cfg(any(test, feature = "test-support"))]
    pub fn probe_paced(&self, provider: &str, account_id: &str) -> bool {
        self.state().last_probe.contains_key(&format!("{provider}:{account_id}"))
    }

    /// Forgets every in-memory session binding, as a restart does.
    pub fn reset_session_bindings(&self) {
        let mut state = self.state();
        state.sessions.clear();
        state.session_order.clear();
    }

    fn session_binding(&self, key: &str) -> Option<String> {
        self.state().sessions.get(key).cloned()
    }

    fn remember_session(&self, key: &str, id: &str) {
        let mut state = self.state();
        state.session_order.retain(|k| k != key);
        state.session_order.push(key.to_owned());
        state.sessions.insert(key.to_owned(), id.to_owned());
        if state.session_order.len() > SESSION_ACCOUNT_LIMIT {
            let oldest = state.session_order.remove(0);
            state.sessions.remove(&oldest);
        }
    }

    fn session_key(provider: &str, ctx: &SendContext) -> Option<String> {
        ctx.session_id.as_ref().map(|s| format!("{provider}:{s}"))
    }

    fn bound_id(&self, key: Option<&str>, ctx: &SendContext) -> Option<String> {
        key.and_then(|k| self.session_binding(k)).or_else(|| ctx.bound_hint.clone())
    }

    /// The account a send of `ctx.model` would try first right now, or `None`
    /// when the provider has no roster account or none is eligible.
    pub async fn planned_account_id(&self, provider: &str, ctx: &SendContext) -> Result<Option<String>, AccountError> {
        let pool = self.pool_for_send(provider, ctx).await?;
        Ok(self.planned_in(provider, &pool, ctx))
    }

    /// [`Self::planned_account_id`] over the roster as it is on disk, touching nothing: `Ok(None)` when the roster is damaged
    /// and a send would recover it first.
    pub async fn peeked_planned_account_id(&self, provider: &str, ctx: &SendContext) -> Result<Option<Option<String>>, AccountError> {
        let Some(pool) = self.store.peek_pool(provider).await? else { return Ok(None) };
        let pool = ctx.pinned(self.scoped_pool(provider, pool, ctx.plan_meters_apply).await);
        Ok(Some(self.planned_in(provider, &pool, ctx)))
    }

    fn planned_in(&self, provider: &str, pool: &Pool, ctx: &SendContext) -> Option<String> {
        if pool.accounts.is_empty() {
            return None;
        }
        let key = Self::session_key(provider, ctx);
        let bound = self.bound_id(key.as_deref(), ctx);
        policy::choose_account(pool, &HashSet::new(), self.now(), &ctx.model, bound.as_deref()).map(|r| r.id.clone())
    }

    // refusal judgement

    fn policy_cooldown_ms(&self, policy: &CooldownPolicy, strike_key: &str, reason: &str) -> i64 {
        if reason == "rate_limited" {
            return clamp_ms(policy.rate_limited_ms, INFERRED_COOLDOWN_MS);
        }
        if reason == "quota" && !policy.quota_steps_ms.is_empty() {
            let mut state = self.state();
            let strikes = state.quota_strikes.entry(strike_key.to_owned()).or_insert(0);
            let step = policy.quota_steps_ms[(*strikes).min(policy.quota_steps_ms.len() - 1)];
            *strikes += 1;
            return clamp_ms(Some(step), INFERRED_COOLDOWN_MS);
        }
        clamp_ms(policy.unknown_ms, INFERRED_COOLDOWN_MS)
    }

    /// A block covers the quota bucket of the model that failed, which only a
    /// usage reading names: an account with no reading is measured once per
    /// process before it is blocked.
    async fn measure_once(&self, provider: &str, row: &Account) {
        let key = format!("{provider}:{}", row.id);
        {
            let mut state = self.state();
            if row.usage.as_ref().is_some_and(|u| !u.windows.is_empty()) {
                state.measured.remove(&key);
                return;
            }
            if !state.measured.insert(key) {
                return;
            }
        }
        self.probe.measure(provider, &row.id, false).await;
    }

    /// Whether the failed account's quota is exhausted, plus when the block
    /// lifts: the real reset when the provider named one, else the advised
    /// delay, else the policy's or an inferred five minutes. A 429 that names
    /// no quota counts only on the account's own meters: its advised delay
    /// alone says nothing about the quota.
    #[allow(clippy::too_many_arguments)]
    async fn judge(
        &self,
        provider: &str,
        row: &Account,
        model: &str,
        failed: &Failed,
        policy: Option<&CooldownPolicy>,
        plan_meters_apply: bool,
        uses_credits: bool,
        pool_policy: Policy,
    ) -> Result<Verdict, AccountError> {
        let error = &failed.error;
        let now = self.now();
        let delay = error.retry_after.map_or(0, |d| d.as_millis() as i64);
        let reset_at = error.reset_at.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64);
        let floor = policy.map_or(0, |p| clamp_ms(p.floor_ms, 0));
        let until_for = |with_reset: bool, reason: &str| -> (i64, bool, bool) {
            if with_reset && reset_at > now {
                return (reset_at, true, true);
            }
            if delay > 0 {
                return (now + delay.max(floor), true, false);
            }
            match policy {
                Some(p) => {
                    let ms = self.policy_cooldown_ms(p, &format!("{provider}:{}", row.id), reason);
                    (now + ms.max(floor), false, false)
                }
                None => (now + INFERRED_COOLDOWN_MS, false, false),
            }
        };
        let blocked = |evidence: bool, reason: &str, with_reset: bool| {
            let (until, server_scheduled, reset) = until_for(with_reset, reason);
            Verdict { exhausted: true, auth: None, evidence, credit_measured: false, until, server_scheduled, reset, capped: false }
        };
        if is_server_side(error.kind) {
            return Ok(Verdict::not_exhausted());
        }
        // Only an explicit quota / plan / billing refusal advances the roster
        // as quota; auth refusals say nothing about the quota.
        let typed = error.kind.is_quota() && !matches!(error.status, Some(401 | 403));
        if typed {
            let mut credit_measured = false;
            if plan_meters_apply {
                if uses_credits {
                    credit_measured = self.probe.measure_recorded(provider, &row.id, true).await;
                } else {
                    self.measure_once(provider, row).await;
                }
            }
            return Ok(Verdict { credit_measured, ..blocked(true, "quota", true) });
        }
        if pool_policy != Policy::Manual
            && let Some(scope) = auth_failure_scope(error)
        {
            return Ok(Verdict {
                exhausted: true,
                auth: Some(scope),
                evidence: false,
                credit_measured: false,
                until: now + AUTH_COOLDOWN_MS,
                server_scheduled: false,
                reset: false,
                capped: false,
            });
        }
        if policy.is_some_and(|p| p.rotate_on_rate_limit) && error.kind == ErrorKind::RateLimited && error.status == Some(429) {
            if plan_meters_apply {
                self.measure_once(provider, row).await;
            }
            return Ok(blocked(false, "rate_limited", false));
        }
        let mut exhausted = false;
        let mut evidence = false;
        let mut capped = false;
        let mut credit_measured = false;
        if error.status == Some(429) && plan_meters_apply {
            let measured = self.probe.measure_recorded(provider, &row.id, true).await;
            // The plan meters are read only where they describe the service the refusal came from.
            let pool = self.pool_for_service(provider, plan_meters_apply).await?;
            if let Some(entry) = pool.account(&row.id) {
                let credits = pool.uses_credits();
                credit_measured = credits && measured;
                let now = self.now();
                let unblocked = entry.with_blocks(|_| false);
                evidence = policy::account_exhausted(&unblocked, now, model, credits);
                capped = policy::account_capped(&unblocked, now, model, credits);
                exhausted = evidence || policy::account_exhausted(entry, now, model, credits);
            }
        }
        if !exhausted {
            return Ok(Verdict { evidence, ..Verdict::not_exhausted() });
        }
        Ok(Verdict { credit_measured, capped, ..blocked(evidence, if evidence { "quota" } else { "unknown" }, evidence) })
    }

    async fn record_block(&self, provider: &str, id: &str, model: &str, failed: &Failed, v: &Verdict) -> Result<(), AccountError> {
        if v.capped {
            return Ok(());
        }
        let (block_model, limit) = match v.auth {
            Some(AuthFailureScope::Account) => ("", policy::AUTH_BLOCK_LIMIT.to_owned()),
            Some(AuthFailureScope::Model) => (model, policy::AUTH_BLOCK_LIMIT.to_owned()),
            None => (model, failed.quota_limit.clone()),
        };
        self.store
            .block(
                provider,
                id,
                v.until,
                block_model,
                BlockOptions { server_scheduled: v.server_scheduled, quota: v.evidence, credit_measured: v.credit_measured, limit, reset: v.reset },
            )
            .await?;
        Ok(())
    }

    /// A refusal an account gave outside the pool's send (a cache warm, which
    /// never rotates), judged and recorded exactly as the send would. Returns
    /// whether the account was blocked.
    pub async fn record_refusal(
        &self,
        provider: &str,
        account_id: &str,
        model: &str,
        failed: &Failed,
        cooldown: Option<&CooldownPolicy>,
        plan_meters_apply: bool,
    ) -> Result<bool, AccountError> {
        let pool = self.store.pool(provider).await?;
        let Some(row) = pool.account(account_id) else {
            return Ok(false);
        };
        let verdict = self.judge(provider, row, model, failed, cooldown, plan_meters_apply, pool.uses_credits(), pool.policy()).await?;
        if !verdict.exhausted {
            return Ok(false);
        }
        self.record_block(provider, account_id, model, failed, &verdict).await?;
        Ok(true)
    }

    // roster-level verdicts

    async fn pool_for_service(&self, provider: &str, plan_meters_apply: bool) -> Result<Pool, AccountError> {
        Ok(self.scoped_pool(provider, self.store.pool(provider).await?, plan_meters_apply).await)
    }

    /// `pool` as the service sees it: scoped to whether plan meters apply, and a plan reading kept only for the sign-in it
    /// describes.
    async fn scoped_pool(&self, provider: &str, pool: Pool, plan_meters_apply: bool) -> Pool {
        let mut pool = SendContext::scope(pool, plan_meters_apply);
        if !plan_meters_apply || !uses_bound_plan_evidence(provider) {
            return pool;
        }
        let now = self.now();
        for row in &mut pool.accounts {
            let Some(usage) = row.usage.as_mut() else { continue };
            if !policy::quota_reading_fresh(usage.checked_at, now) {
                row.usage = None;
                continue;
            }
            let stamp = self.store.quota_credential(provider, &row.id).await;
            usage.windows.retain(|window| {
                stamp.as_deref().is_some_and(|stamp| window.extra.get(super::model::CREDENTIAL).and_then(serde_json::Value::as_str) == Some(stamp))
            });
        }
        pool
    }

    /// The roster as `ctx`'s send sees it: the service's, narrowed to the pinned account when the route has one.
    async fn pool_for_send(&self, provider: &str, ctx: &SendContext) -> Result<Pool, AccountError> {
        Ok(ctx.pinned(self.pool_for_service(provider, ctx.plan_meters_apply).await?))
    }

    /// Read-only verdict for the hop factory. In particular, an unreadable or unmeasured alternative
    /// cannot prove exhaustion, and a cooldown is not quota evidence.
    pub(crate) async fn quota_eligibility(&self, provider: &str, ctx: &SendContext) -> Option<bool> {
        let pool = self.pool_for_send(provider, ctx).await.ok()?;
        // A pinned account the roster no longer has is known whatever the meters say.
        if ctx.pin_missing(&pool) {
            return Some(false);
        }
        if !ctx.plan_meters_apply {
            return None;
        }
        let model = ctx.model.as_str();
        let now = self.now();
        if pool.accounts.is_empty() {
            if self.plan_quota_spent(provider, &pool, ctx).is_some() {
                return Some(false);
            }
            return ctx.implicit_plan_usage.as_ref().filter(|row| ctx.plan_meters_apply && policy::has_room_reading(row, now, model)).map(|_| true);
        }
        let none = HashSet::new();
        let (rows, credits, _, all) = self.roster_exhaustion(&pool, model, &none, None);
        if all && policy::choose_account(&pool, &none, now, model, None).is_none() {
            for row in &rows {
                self.store.quota_credential(provider, &row.id).await?;
            }
            return Some(false);
        }
        for row in &rows {
            if !policy::account_exhausted(row, now, model, credits)
                && (policy::has_room_reading(row, now, model) || policy::quota_block_expired(row, now, model))
                && self.store.quota_credential(provider, &row.id).await.is_some()
            {
                return Some(true);
            }
        }
        None
    }

    /// What limit and earliest reset time hold an exhausted route (`quota_eligibility == Some(false)`), when known.
    pub(crate) async fn quota_exhaustion_info(&self, provider: &str, ctx: &SendContext) -> Option<mixdog_core_api::domain::provider::QuotaExhaustionInfo> {
        let pool = self.pool_for_send(provider, ctx).await.ok()?;
        let info = QuotaExhausted::info;
        if ctx.pin_missing(&pool) {
            return Some(info(QuotaExhausted::pin_missing(provider, &ctx.model)));
        }
        if !ctx.plan_meters_apply {
            return None;
        }
        let model = ctx.model.as_str();
        let now = self.now();
        if pool.accounts.is_empty() {
            return self.plan_quota_spent(provider, &pool, ctx).and_then(|err| err.quota_exhausted).map(info);
        }
        let none = HashSet::new();
        let (rows, credits, _, all) = self.roster_exhaustion(&pool, model, &none, None);
        if all && policy::choose_account(&pool, &none, now, model, None).is_none() {
            for row in &rows {
                self.store.quota_credential(provider, &row.id).await?;
            }
            return Some(info(ctx.own(QuotaExhausted::of(provider, model, &rows, now, credits))));
        }
        None
    }

    /// What the user's own settings alone hold `ctx`'s route at, known on any provider whether or not its meters are
    /// trusted to prove the provider's limit: a pin to an account the roster no longer has, or caps holding every account
    /// the send could use.
    pub(crate) async fn settings_hold(&self, provider: &str, ctx: &SendContext) -> Option<mixdog_core_api::domain::provider::QuotaExhaustionInfo> {
        let pool = self.pool_for_send(provider, ctx).await.ok()?;
        let proof = if ctx.pin_missing(&pool) {
            QuotaExhausted::pin_missing(provider, &ctx.model)
        } else {
            let (rows, credits, now, all) = self.roster_exhaustion(&pool, &ctx.model, &HashSet::new(), None);
            if !all || policy::choose_account(&pool, &HashSet::new(), now, &ctx.model, None).is_some() {
                return None;
            }
            let proof = QuotaExhausted::of(provider, &ctx.model, &rows, now, credits);
            proof.hold?;
            proof
        };
        Some(proof.info())
    }

    /// Whether every account in `ids` (default: the roster; under manual
    /// policy the selected account alone) is exhausted with quota evidence:
    /// observed in this send, or a full window.
    fn roster_exhaustion(&self, pool: &Pool, model: &str, evidenced: &HashSet<String>, ids: Option<&[String]>) -> (Vec<Account>, bool, i64, bool) {
        let manual_scope: Vec<String>;
        let scope = match ids {
            Some(ids) => Some(ids),
            None if pool.policy() == Policy::Manual => {
                manual_scope = pool.selected_id.clone().into_iter().collect();
                Some(manual_scope.as_slice())
            }
            None => None,
        };
        let rows: Vec<Account> = pool.accounts.iter().filter(|r| scope.is_none_or(|s| s.contains(&r.id))).cloned().collect();
        let credits = pool.uses_credits();
        let now = self.now();
        let all = !rows.is_empty()
            && rows.iter().all(|row| {
                if evidenced.contains(&row.id) {
                    policy::account_exhausted(row, now, model, credits)
                } else {
                    let quota_only = row.with_blocks(|b| b.blocked_quota == Some(true));
                    policy::account_exhausted(&quota_only, now, model, credits)
                }
            });
        (rows, credits, now, all)
    }

    fn exhausted_send_error(
        &self,
        provider: &str,
        pool: &Pool,
        model: &str,
        evidenced: &HashSet<String>,
        error: Option<Cause>,
        ids: Option<&[String]>,
    ) -> PoolError {
        let (rows, credits, now, all) = self.roster_exhaustion(pool, model, evidenced, ids);
        if all {
            return PoolError {
                cause: error.unwrap_or(Cause::AccountsExhausted { use_credits: credits }),
                quota_exhausted: Some(QuotaExhausted::of(provider, model, &rows, now, credits)),
            };
        }
        let all_wide_auth = !rows.is_empty() && rows.iter().all(|r| policy::account_wide_auth_blocked(r, now));
        if let Some(mut cause) = error {
            if let Cause::Provider(err) = &mut cause
                && pool.policy() != Policy::Manual
            {
                err.reauth_required = all_wide_auth;
            }
            // A quota refusal whose claim names no meter takes the scope of the limits holding the model here.
            if let Cause::Provider(err) = &mut cause
                && err.kind == ErrorKind::QuotaExhausted
                && err.quota_limit.as_deref().is_none_or(|claim| policy::claim_limit_scope(claim).is_none())
            {
                let held: Vec<Account> = rows
                    .iter()
                    .map(|r| r.with_blocks(|b| b.blocked_quota == Some(true)))
                    .filter(|r| policy::account_exhausted(r, now, model, credits))
                    .collect();
                if let Some(scope) = policy::accounts_limit_scope(&held, now, model, credits) {
                    err.quota_limit_scope = Some(scope);
                }
            }
            return PoolError::of(cause);
        }
        let wait = earliest_cooldown_ms(&rows, now, model);
        if wait.is_none() && !rows.is_empty() && rows.iter().any(|r| policy::account_auth_blocked(r, now, model)) {
            if all_wide_auth {
                let mut auth = ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent);
                auth.reauth_required = true;
                auth.message = "All connected accounts failed authentication or authorization. Sign in again or switch accounts.".into();
                return PoolError::of(Cause::Provider(auth));
            }
            if rows.iter().all(|r| policy::account_auth_blocked(r, now, model)) {
                let mut perm = ProviderError::new(ErrorKind::Permission, DeliveryState::NotSent);
                perm.message = "No connected account is authorized to use this model.".into();
                return PoolError::of(Cause::Provider(perm));
            }
            let non_auth_quota_exhausted = rows.iter().filter(|r| !policy::account_auth_blocked(r, now, model)).all(|r| {
                let quota_only = r.with_blocks(|b| b.blocked_quota == Some(true));
                policy::account_exhausted(&quota_only, now, model, credits)
            });
            if non_auth_quota_exhausted {
                return PoolError {
                    cause: Cause::AccountsExhausted { use_credits: credits },
                    quota_exhausted: Some(QuotaExhausted::of(provider, model, &rows, now, credits)),
                };
            }
        }
        PoolError::of(Cause::CoolingDown { retry_after_ms: wait })
    }

    /// Before the pool gives up, re-measures EVERY account it is about to
    /// refuse for, paced per account. Accounts already attempted in this send
    /// are excluded so a live refusal is not immediately re-probed and cleared.
    async fn probe_refused(&self, provider: &str, pool: &Pool, excluded: &HashSet<String>, model: &str) -> bool {
        let now = self.now();
        let mut due: Vec<&Account> = {
            let state = self.state();
            pool.accounts
                .iter()
                .filter(|r| !excluded.contains(&r.id))
                .filter(|r| policy::account_exhausted(r, now, model, pool.uses_credits()))
                .filter(|r| !policy::account_auth_blocked(r, now, model))
                .filter(|r| now - state.last_probe.get(&format!("{provider}:{}", r.id)).copied().unwrap_or(0) >= PROBE_INTERVAL_MS)
                .collect()
        };
        if due.is_empty() {
            return false;
        }
        due.sort_by_key(|r| r.usage.as_ref().map_or(0, |u| u.checked_at));
        {
            let mut state = self.state();
            for row in &due {
                state.last_probe.insert(format!("{provider}:{}", row.id), now);
            }
        }
        futures::future::join_all(due.iter().map(|row| self.probe.measure(provider, &row.id, true))).await;
        true
    }

    async fn measure_fallback_candidates(&self, provider: &str, pool: &Pool, excluded: &HashSet<String>, model: &str) -> bool {
        let now = self.now();
        let due: Vec<&Account> = {
            let state = self.state();
            pool.accounts
                .iter()
                .filter(|r| !excluded.contains(&r.id) && !policy::account_exhausted(r, now, model, pool.uses_credits()))
                .filter(|r| now - r.usage.as_ref().map_or(0, |u| u.checked_at) > FALLBACK_READING_MAX_AGE_MS)
                .filter(|r| now - state.last_probe.get(&format!("{provider}:{}", r.id)).copied().unwrap_or(0) >= PROBE_INTERVAL_MS)
                .collect()
        };
        if due.is_empty() {
            return false;
        }
        {
            let mut state = self.state();
            for row in &due {
                state.last_probe.insert(format!("{provider}:{}", row.id), now);
            }
        }
        futures::future::join_all(due.iter().map(|row| self.probe.measure(provider, &row.id, true))).await;
        true
    }

    /// A cooldown-only eligible set whose earliest cooldown ends inside the
    /// remaining wait budget is waited out; otherwise the send fails.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn wait_out_cooldown_or_fail<T: Send>(
        &self,
        provider: &str,
        ctx: &SendContext,
        sender: &dyn AccountSender<T>,
        ledger: &mut Ledger,
        error: Option<ProviderError>,
        ids: Option<&[String]>,
    ) -> Result<(), PoolError> {
        let pool = unless_cancelled(ctx, self.pool_for_send(provider, ctx)).await??;
        let model = ctx.model.as_str();
        let (rows, _, now, all) = self.roster_exhaustion(&pool, model, &ledger.evidenced, ids);
        let first = ids.and_then(|i| i.first().cloned()).or_else(|| pool.selected_id.clone()).unwrap_or_else(|| "default".into());
        let bound = sender.cooldown_policy(&first).map_or(0, |p| clamp_ms(p.wait_for_cooldown_ms, 0));
        // Persisting a short cooldown can outlast its deadline: release only
        // attempts cooled by this send, and only under an enabled wait policy.
        let expired = bound > 0 && rows.iter().any(|r| ledger.cooled.contains(&r.id) && cooling_until(r, model) <= now);
        let wait = if all {
            None
        } else if expired {
            Some(0)
        } else {
            earliest_cooldown_ms(&rows, now, model)
        };
        let Some(wait) = wait.filter(|w| ledger.waited_ms + w <= bound) else {
            return Err(self.exhausted_send_error(provider, &pool, model, &ledger.evidenced, error.map(Cause::Provider), ids));
        };
        sender.notify(Stage::Reconnecting {
            message: format!("Rate limited — every account is cooling down; retrying in {}s", (wait + 999) / 1000),
            wait_ms: Some(wait),
            retry_at: Some(now + wait),
        });
        if ctx.cancel.is_cancelled() {
            return Err(PoolError::of(Cause::Cancelled));
        }
        tokio::select! {
            () = ctx.cancel.cancelled() => return Err(PoolError::of(Cause::Cancelled)),
            () = self.pace.wait(Duration::from_millis(wait as u64)) => {}
        }
        ledger.waited_ms += wait;
        let lifted = self.now();
        for row in unless_cancelled(ctx, self.store.pool(provider)).await??.accounts {
            if ledger.cooled.contains(&row.id) && cooling_until(&row, model) <= lifted {
                ledger.cooled.remove(&row.id);
                ledger.attempted.remove(&row.id);
            }
        }
        Ok(())
    }

    /// No roster: a stored reading showing the plan's window spent (including
    /// non-credit buckets when credit use is on) refuses before the implicit
    /// account sends.
    fn plan_quota_spent(&self, provider: &str, pool: &Pool, ctx: &SendContext) -> Option<PoolError> {
        let now = self.now();
        if !ctx.plan_meters_apply {
            return None;
        }
        let credits = pool.uses_credits();
        let row = ctx.implicit_plan_usage.as_ref()?;
        if row.usage.as_ref().is_some_and(|u| {
            !u.windows.is_empty()
                && !policy::stale_quota_windows(provider, &u.windows)
                && (!uses_bound_plan_evidence(provider) || policy::quota_reading_fresh(u.checked_at, now))
        }) && policy::account_exhausted(row, now, &ctx.model, credits)
        {
            return Some(PoolError {
                cause: Cause::AccountsExhausted { use_credits: credits },
                quota_exhausted: Some(QuotaExhausted::of(provider, &ctx.model, std::slice::from_ref(row), now, credits)),
            });
        }
        None
    }

    /// Commit only a successful fallback, without overwriting a newer
    /// selection (compared under the write's lock). A fallback forced by a
    /// model-scoped limit serves this request only.
    async fn commit_fallback(&self, provider: &str, pool: &Pool, row: &Account, model: &str, binding: &Binding<'_>) -> Result<bool, AccountError> {
        if pool.selected_id.as_deref() == Some(row.id.as_str()) || binding.refusal_scoped {
            return Ok(false);
        }
        if self.exhausted_for_model_only(provider, pool.selected_id.as_deref(), model, binding.plan_meters_apply).await? {
            return Ok(false);
        }
        Ok(self.store.select_if(provider, pool.selected_id.as_deref(), &row.id, Some(binding.policy)).await?.is_some())
    }

    async fn exhausted_for_model_only(&self, provider: &str, id: Option<&str>, model: &str, plan_meters_apply: bool) -> Result<bool, AccountError> {
        let pool = self.pool_for_service(provider, plan_meters_apply).await?;
        Ok(id.and_then(|id| pool.account(id)).is_some_and(|row| policy::account_exhausted_for_model_only(row, self.now(), model, pool.uses_credits())))
    }

    /// Headroom policy: a session's first pick, or its move off its account
    /// on a limit, becomes the selection; continuing on its account does not.
    /// Returns `(scoped, commit)`.
    async fn bind_served(
        &self,
        provider: &str,
        sender_stamp: impl FnOnce(&str),
        row_id: &str,
        model: &str,
        b: &Binding<'_>,
    ) -> Result<(bool, bool), AccountError> {
        let left_bound = b.bound_id.is_some_and(|bound| row_id != bound);
        let scoped = if b.switched {
            b.refusal_scoped
        } else {
            b.policy == Policy::Headroom && left_bound && self.exhausted_for_model_only(provider, b.bound_id, model, b.plan_meters_apply).await?
        };
        let binding = if scoped { b.bound_id.unwrap_or(row_id) } else { row_id };
        sender_stamp(binding);
        if let Some(key) = b.session_key
            && b.policy == Policy::Headroom
            && !scoped
        {
            self.remember_session(key, row_id);
        }
        Ok((scoped, b.policy != Policy::Headroom || b.bound_id.is_none() || left_bound))
    }

    /// Walks the eligible accounts until one answers.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    pub async fn pool_send<T: Send>(&self, provider: &str, ctx: &SendContext, sender: &dyn AccountSender<T>) -> Result<T, PoolError> {
        self.walk_send(provider, ctx, sender).await.map_err(|error| PoolError { quota_exhausted: error.quota_exhausted.map(|proof| ctx.own(proof)), ..error })
    }

    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn walk_send<T: Send>(&self, provider: &str, ctx: &SendContext, sender: &dyn AccountSender<T>) -> Result<T, PoolError> {
        let model = ctx.model.as_str();
        let mut ledger = Ledger::default();
        let mut last_error: Option<ProviderError> = None;
        let mut probed = false;
        let mut ranked = false;
        let mut sends = 0;
        let session_key = Self::session_key(provider, ctx);
        let bound_id = self.bound_id(session_key.as_deref(), ctx);
        let (mut switched, mut refusal_scoped) = (false, false);
        while ledger.attempted.len() < MAX_ACCOUNTS && sends < MAX_ACCOUNTS {
            if ctx.cancel.is_cancelled() {
                return Err(PoolError::of(Cause::Cancelled));
            }
            let pool = unless_cancelled(ctx, self.pool_for_send(provider, ctx)).await??;
            if ctx.pin_missing(&pool) {
                return Err(PoolError { cause: Cause::PinMissing, quota_exhausted: Some(QuotaExhausted::pin_missing(provider, model)) });
            }
            if pool.accounts.is_empty() {
                // A custom provider's key has no plan meter to consult.
                if !is_custom_key_provider(provider)
                    && let Some(refused) = self.plan_quota_spent(provider, &pool, ctx)
                {
                    return Err(refused);
                }
                if let Some(mut error) = last_error.take()
                    && !sender.abandon(&mut error)
                {
                    return Err(PoolError::of(Cause::Provider(error)));
                }
                return sender.send("default", false).await.map_err(|f| PoolError::of(Cause::Provider(f.error)));
            }
            let policy_now = pool.policy();
            let Some(row) = policy::choose_account(&pool, &ledger.attempted, self.now(), model, bound_id.as_deref()).cloned() else {
                if sends == 0 && uses_bound_plan_evidence(provider) && self.roster_exhaustion(&pool, model, &ledger.evidenced, None).3 {
                    return Err(self.exhausted_send_error(provider, &pool, model, &ledger.evidenced, None, None));
                }
                // Once per send: a refusal built on a stale meter must not
                // outlive the meter. Tried before the failure is reported.
                if !probed && ctx.plan_meters_apply {
                    probed = true;
                    if self.probe_refused(provider, &pool, &ledger.attempted, model).await {
                        continue;
                    }
                }
                self.wait_out_cooldown_or_fail(provider, ctx, sender, &mut ledger, last_error.clone(), None).await?;
                continue;
            };
            // Once per send: an account the send does not prefer is chosen on current readings.
            let preferred = if policy_now == Policy::Headroom { bound_id.as_deref() } else { pool.selected_id.as_deref() };
            if !ranked && ctx.plan_meters_apply && policy_now != Policy::Manual && preferred != Some(row.id.as_str()) {
                ranked = true;
                if self.measure_fallback_candidates(provider, &pool, &ledger.attempted, model).await {
                    continue;
                }
            }
            ledger.attempted.insert(row.id.clone());
            sends += 1;
            if let Some(mut error) = last_error.take()
                && !sender.abandon(&mut error)
            {
                return Err(PoolError::of(Cause::Provider(error)));
            }
            let failed = match sender.send(&row.id, true).await {
                Ok(mut result) => {
                    self.state().quota_strikes.remove(&format!("{provider}:{}", row.id));
                    let binding = Binding {
                        policy: policy_now,
                        bound_id: bound_id.as_deref(),
                        session_key: session_key.as_deref(),
                        switched,
                        refusal_scoped,
                        plan_meters_apply: ctx.plan_meters_apply,
                    };
                    let (scoped, commit) =
                        self.bind_served(provider, |binding_id| sender.stamp(&mut result, &row.id, binding_id), &row.id, model, &binding).await?;
                    if commit && self.commit_fallback(provider, &pool, &row, model, &Binding { refusal_scoped: scoped, ..binding }).await? {
                        sender.notify(Stage::AccountChanged { provider: provider.to_owned(), account_id: row.id.clone(), at: self.now() });
                    }
                    return Ok(result);
                }
                Err(failed) => failed,
            };
            // The session's cache owner refused this account's attempt before transport: no account failed, and the
            // rebuilt attempt is admitted against whichever account serves it then.
            if ctx.cancel.is_cancelled() || failed.error.tail_refusal.is_some() {
                return Err(PoolError::of(Cause::Provider(failed.error)));
            }
            let cooldown = sender.cooldown_policy(&row.id);
            let verdict = self.judge(provider, &row, model, &failed, cooldown.as_ref(), ctx.plan_meters_apply, pool.uses_credits(), policy_now).await?;
            if !verdict.exhausted {
                return Err(PoolError::of(Cause::Provider(failed.error)));
            }
            if verdict.evidence {
                ledger.evidenced.insert(row.id.clone());
            } else if verdict.auth.is_none() {
                ledger.cooled.insert(row.id.clone());
            }
            self.record_block(provider, &row.id, model, &failed, &verdict).await?;
            if failed.emitted || failed.unsafe_to_retry || failed.error.exposure != Default::default() || !failed.error.partial_tool_calls.is_empty() {
                return Err(PoolError::of(Cause::Provider(failed.error)));
            }
            if policy_now == Policy::Manual {
                self.wait_out_cooldown_or_fail(provider, ctx, sender, &mut ledger, Some(failed.error.clone()), Some(std::slice::from_ref(&row.id))).await?;
                last_error = Some(failed.error);
                continue;
            }
            if verdict.auth.is_some() && ledger.cooled.is_empty() && pool.accounts.iter().all(|r| ledger.attempted.contains(&r.id)) {
                let latest_pool = unless_cancelled(ctx, self.pool_for_send(provider, ctx)).await??;
                return Err(self.exhausted_send_error(provider, &latest_pool, model, &ledger.evidenced, Some(Cause::Provider(failed.error)), None));
            }
            last_error = Some(failed.error);
            switched = true;
            refusal_scoped = unless_cancelled(ctx, self.exhausted_for_model_only(provider, Some(&row.id), model, ctx.plan_meters_apply)).await??;
            let reason = if verdict.auth.is_some() {
                "Authentication failed"
            } else if verdict.evidence {
                "Quota exhausted"
            } else {
                "Rate limited (cooldown)"
            };
            sender.notify(Stage::Reconnecting { message: format!("{reason} — switching to the next account"), wait_ms: None, retry_at: None });
        }
        let pool = unless_cancelled(ctx, self.pool_for_send(provider, ctx)).await??;
        // Node: `lastError || new Error('Provider account attempts exhausted.')`.
        let last = last_error.map_or_else(|| Cause::Message(ATTEMPTS_EXHAUSTED.into()), Cause::Provider);
        Err(self.exhausted_send_error(provider, &pool, model, &ledger.evidenced, Some(last), None))
    }
}

struct Cancelled;

impl From<Cancelled> for PoolError {
    fn from(_: Cancelled) -> Self {
        Self::of(Cause::Cancelled)
    }
}

/// `read` unless the send is cancelled first: a roster read waits for room on its lane, a cancelled send does not.
async fn unless_cancelled<T>(ctx: &SendContext, read: impl Future<Output = T>) -> Result<T, Cancelled> {
    tokio::select! {
        () = ctx.cancel.cancelled() => Err(Cancelled),
        read = read => Ok(read),
    }
}

struct Binding<'a> {
    policy: Policy,
    bound_id: Option<&'a str>,
    session_key: Option<&'a str>,
    switched: bool,
    refusal_scoped: bool,
    plan_meters_apply: bool,
}
