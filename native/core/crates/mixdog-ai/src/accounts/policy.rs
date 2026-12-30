//! The roster's pure decisions, ported from `provider-accounts.mjs`: which
//! models a quota window or a refusal block gates, whether an account is
//! exhausted for a model, when it can serve again, and which account the
//! roster picks. Time is always an argument (Unix ms).

use std::collections::HashSet;

use mixdog_core_api::domain::provider::QuotaLimitScope;
use mixdog_js::js_trim;
use mixdog_js::js_trim_start;

use super::model::Account;
use super::model::Block;
use super::model::Policy;
use super::model::Pool;
use super::model::Usage;
use super::model::Window;

/// How old a recorded reading may be and still steer the roster.
const USAGE_EVIDENCE_MAX_AGE_MS: i64 = 60 * 60_000;
/// A full window with no reset time counts for this long after its reading.
const FULL_WINDOW_FRESH_MS: i64 = 60_000;
/// `Block::blocked_limit` marker for an automatic-pool auth/entitlement failure cooldown.
pub const AUTH_BLOCK_LIMIT: &str = "auth";

pub fn is_auth_block(block: &Block) -> bool {
    block.blocked_limit.as_deref() == Some(AUTH_BLOCK_LIMIT)
}

fn auth_block_model(block: &Block) -> Option<String> {
    if !is_auth_block(block) {
        return None;
    }
    let earned = js_trim(block.blocked_model.as_deref().unwrap_or(""));
    (!earned.is_empty()).then(|| earned.to_owned())
}

/// Labels every current reading scopes with `models`/`except`. A stored window
/// carrying one without a scope predates per-model gating, so its whole
/// reading is stale.
pub fn scoped_window_labels(provider: &str) -> &'static [&'static str] {
    match provider {
        "anthropic-oauth" => &["EXTRA"],
        "antigravity-oauth" | "acp-antigravity" => &["7D Argon", "5H Claude/GPT", "7D Claude/GPT"],
        "cursor-oauth" => &["Basic", "API"],
        _ => &[],
    }
}

/// The models that share `model`'s allowance on an account of `provider`, where that is known without a reading of its
/// meters. A refusal then holds that group alone: an account at its limit is asked once for each group before its reset, not
/// once for each model.
pub fn model_group(provider: &str, model: &str) -> Option<QuotaLimitScope> {
    if !matches!(provider, "antigravity-oauth" | "acp-antigravity") || model.is_empty() {
        return None;
    }
    let tokens = |tokens: &[&str]| tokens.iter().map(|token| (*token).to_owned()).collect::<Vec<_>>();
    let (models, except) = if names_model(model, &tokens(&["argon"])) {
        (tokens(&["argon"]), Vec::new())
    } else if names_model(model, &tokens(&["gemini"])) {
        (tokens(&["gemini"]), tokens(&["argon"]))
    } else {
        (Vec::new(), tokens(&["gemini"]))
    };
    Some(QuotaLimitScope::Model { models, except })
}

/// The group stored with `block`. An older version keeps a row's unknown fields beside a block of its own, so one that does
/// not hold the refused model is not this block's.
fn block_group(block: &Block) -> Option<&QuotaLimitScope> {
    let earned = js_trim(block.blocked_model.as_deref()?);
    block.blocked_scope.as_ref().filter(|scope| scope_covers(scope, earned))
}

pub fn stale_quota_windows(provider: &str, windows: &[Window]) -> bool {
    let labels = scoped_window_labels(provider);
    windows.iter().any(|w| labels.contains(&js_trim(&w.label)) && w.models.is_none() && w.except.is_none())
}

/// `7D <Family>` → the family (a single token starting with a letter).
fn family_of_label(label: &str) -> Option<&str> {
    let label = js_trim(label);
    let rest = label.get(..2).filter(|p| p.eq_ignore_ascii_case("7d"))?;
    let after = &label[rest.len()..];
    let family = js_trim_start(after);
    if family.len() == after.len() {
        return None; // `\s+` needs at least one space
    }
    let mut chars = family.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic() && chars.all(|c| c.is_ascii_alphanumeric())).then_some(family)
}

enum Scope<'a> {
    Models(Vec<String>),
    /// The named models minus a separately metered subset.
    ModelsExcept(Vec<String>, &'a [String]),
    Except(&'a [String]),
}

fn window_scope(window: &Window) -> Option<Scope<'_>> {
    if let Some(models) = &window.models {
        return Some(match window.except.as_deref().filter(|e| !e.is_empty()) {
            Some(except) if !models.is_empty() => Scope::ModelsExcept(models.clone(), except),
            _ => Scope::Models(models.clone()),
        });
    }
    if let Some(except) = window.except.as_deref().filter(|e| !e.is_empty()) {
        return Some(Scope::Except(except));
    }
    family_of_label(&window.label).map(|f| Scope::Models(vec![f.to_ascii_lowercase()]))
}

fn is_scoped(window: &Window) -> bool {
    window_scope(window).is_some()
}

fn display_only(window: &Window) -> bool {
    window.models.as_ref().is_some_and(Vec::is_empty)
}

fn separator(c: char) -> bool {
    matches!(c, '-' | '_' | '/' | '.' | '@')
}

/// Whether `token` appears in `model` bounded by separators or the ends.
fn names_model(model: &str, tokens: &[String]) -> bool {
    let id = model.to_lowercase();
    tokens.iter().any(|token| {
        let token = token.to_lowercase();
        id.char_indices().any(|(at, _)| {
            id[at..].starts_with(&token) && {
                let before = id[..at].chars().next_back();
                let after = id[at + token.len()..].chars().next();
                before.is_none_or(separator) && after.is_none_or(separator)
            }
        })
    })
}

pub fn quota_window_applies_to_model(window: &Window, model: &str) -> bool {
    match window_scope(window) {
        None => true,
        Some(_) if model.is_empty() => false,
        Some(Scope::Models(tokens)) => names_model(model, &tokens),
        Some(Scope::ModelsExcept(tokens, except)) => names_model(model, &tokens) && !names_model(model, except),
        Some(Scope::Except(tokens)) => !names_model(model, tokens),
    }
}

/// The models `window` meters (none: a display-only meter) and those it leaves out; neither for one over every model.
pub fn window_models(window: &Window) -> (Option<Vec<String>>, Option<Vec<String>>) {
    match window_scope(window) {
        None => (None, None),
        Some(Scope::Models(models)) => (Some(models), None),
        Some(Scope::ModelsExcept(models, except)) => (Some(models), Some(except.to_vec())),
        Some(Scope::Except(except)) => (None, Some(except.to_vec())),
    }
}

fn windows_of(usage: &Option<Usage>) -> &[Window] {
    usage.as_ref().map_or(&[], |u| u.windows.as_slice())
}

/// The window label an Anthropic unified rate-limit claim names
/// (`five_hour` → `5H`, `seven_day` → `7D`, `seven_day_opus` → `7D Opus`).
fn claim_label(limit: &str) -> Option<String> {
    match limit {
        "five_hour" => Some("5H".to_owned()),
        "seven_day" => Some("7D".to_owned()),
        _ => {
            let rest = limit.strip_prefix("seven_day_").filter(|r| !r.is_empty())?;
            let mut chars = rest.chars();
            let first = chars.next()?;
            Some(format!("7D {}{}", first.to_uppercase(), chars.as_str().replace('_', " ")))
        }
    }
}

/// The single family a block's claim names (`seven_day_opus` → `Opus`), even when no reading shows its window.
fn claim_family(block: &Block) -> Option<String> {
    let label = claim_label(block.blocked_limit.as_deref()?)?;
    family_of_label(&label).map(str::to_owned)
}

/// The meters a block stands for: the windows of the limit the refusal named,
/// else the scoped windows that gate the model that earned it.
fn block_windows<'a>(usage: &'a Option<Usage>, block: &Block) -> Vec<&'a Window> {
    if is_auth_block(block) {
        return Vec::new();
    }
    let windows = windows_of(usage);
    let limit = block.blocked_limit.as_deref().unwrap_or("");
    if !limit.is_empty() {
        let named: Vec<_> = windows.iter().filter(|w| w.limit.as_deref() == Some(limit)).collect();
        if !named.is_empty() {
            return named;
        }
    }
    // A claim naming a shared window or one family is never guessed from the earned model: its own window, or no
    // known meter. Any other claim (`seven_day_overage_included`) names no meter, so the earned model's own does.
    if let Some(label) = claim_label(limit) {
        let named: Vec<_> = windows.iter().filter(|w| js_trim(&w.label).eq_ignore_ascii_case(&label)).collect();
        if !named.is_empty() || matches!(label.as_str(), "5H" | "7D") || family_of_label(&label).is_some() {
            return named;
        }
    }
    let earned = js_trim(block.blocked_model.as_deref().unwrap_or(""));
    if earned.is_empty() {
        return Vec::new();
    }
    windows.iter().filter(|w| is_scoped(w) && quota_window_applies_to_model(w, earned)).collect()
}

/// The windows a fresh reading must show below 100% to lift a block.
pub fn block_evidence_windows<'a>(usage: &'a Option<Usage>, block: &Block) -> Vec<&'a Window> {
    if is_auth_block(block) {
        return Vec::new();
    }
    let earned = js_trim(block.blocked_model.as_deref().unwrap_or(""));
    let mut out = block_windows(usage, block);
    for window in windows_of(usage) {
        let gates = if earned.is_empty() { !display_only(window) } else { quota_window_applies_to_model(window, earned) };
        if gates && !out.iter().any(|w| std::ptr::eq(*w, window)) {
            out.push(window);
        }
    }
    out
}

/// Whether `window` is a separate model-specific bucket that carries no credits
/// (Codex `additional_rate_limits` have a limit id other than `codex`).
pub fn window_without_credits(window: &Window) -> bool {
    window.limit.as_deref().is_some_and(|l| !l.is_empty() && !l.eq_ignore_ascii_case("codex"))
}

/// Whether credits cover the meters `block` stands for. A block naming or
/// drawing on a non-credit model bucket is never covered by credits.
pub fn block_covered_by_credits(usage: &Option<Usage>, block: &Block) -> bool {
    if let Some(limit) = block.blocked_limit.as_deref().map(js_trim).filter(|l| !l.is_empty())
        && !limit.eq_ignore_ascii_case("codex")
        && claim_label(limit).is_none()
    {
        return false;
    }
    !block_evidence_windows(usage, block).into_iter().any(|w| window_without_credits(w) && w.used_pct.is_none_or(|p| p >= 100.0))
}

/// A refusal earned by one model must not idle a model drawing on another
/// meter. With no scoped meter to attribute it to, it holds the group stored with it, else the account.
pub(super) fn block_applies_to_model(usage: &Option<Usage>, block: &Block, model: &str) -> bool {
    let earned = js_trim(block.blocked_model.as_deref().unwrap_or(""));
    if model.is_empty() {
        return true;
    }
    if is_auth_block(block) {
        return earned.is_empty() || earned == model;
    }
    let windows = block_windows(usage, block);
    if windows.is_empty()
        && let Some(family) = claim_family(block)
    {
        return names_model(model, &[family]);
    }
    if earned.is_empty() || earned == model {
        return true;
    }
    if windows.is_empty() {
        return block_group(block).is_none_or(|group| scope_covers(group, model));
    }
    windows.iter().any(|w| quota_window_applies_to_model(w, model))
}

/// Whether `row` is currently held by an automatic-pool auth/entitlement block for `model`.
pub fn account_auth_blocked(row: &Account, now: i64, model: &str) -> bool {
    row.blocks().iter().any(|b| b.blocked_until > now && is_auth_block(b) && block_applies_to_model(&row.usage, b, model))
}

/// Whether `row` is currently held by an account-wide automatic-pool auth block (not model-scoped).
pub fn account_wide_auth_blocked(row: &Account, now: i64) -> bool {
    row.blocks().iter().any(|b| b.blocked_until > now && is_auth_block(b) && auth_block_model(b).is_none())
}

/// When the blocks holding `model` lift (every block when none is named): the
/// latest of their deadlines. Past deadlines are returned as they are.
pub fn account_blocked_until(row: &Account, model: &str) -> Option<i64> {
    row.blocks().iter().filter(|b| block_applies_to_model(&row.usage, b, model)).map(|b| b.blocked_until).max()
}

/// The provider states credit left in the window: its rounded percent reading full is then a display figure, not
/// exhaustion evidence. The percent itself is kept as observed.
fn states_remaining(window: &Window) -> bool {
    window.extra.get(super::model::REMAINING).and_then(serde_json::Value::as_f64).is_some_and(|left| left > 0.0)
}

pub(super) fn has_room_reading(row: &Account, now: i64, model: &str) -> bool {
    row.usage.as_ref().is_some_and(|usage| {
        quota_reading_fresh(usage.checked_at, now)
            && usage.windows.iter().any(|w| {
                w.binding != Some(false)
                    && quota_window_applies_to_model(w, model)
                    && (states_remaining(w) || w.used_pct.is_some_and(|percent| percent < 100.0))
                    && w.reset_at.is_none_or(|reset| reset == 0 || reset > now)
            })
    })
}

pub(super) fn quota_block_expired(row: &Account, now: i64, model: &str) -> bool {
    row.blocks().iter().any(|block| block.blocked_quota == Some(true) && block.blocked_until <= now && block_applies_to_model(&row.usage, block, model))
}

/// A full or capped reading of `window` still holds: its reset is ahead, or with no reset time it was read within
/// [`FULL_WINDOW_FRESH_MS`].
fn reading_holds(row: &Account, window: &Window, now: i64) -> bool {
    match window.reset_at.filter(|r| *r != 0) {
        Some(reset) => reset > now,
        None => now - row.usage.as_ref().map_or(0, |u| u.checked_at) < FULL_WINDOW_FRESH_MS,
    }
}

fn window_full(row: &Account, window: &Window, now: i64) -> bool {
    window.used_pct.is_some_and(|p| p >= 100.0) && !states_remaining(window) && window.binding != Some(false) && reading_holds(row, window, now)
}

/// Whether the reading of `window` reached the cap the user set on `row`. Only a live percentage reading counts: a
/// window with no percentage, a display-only or non-binding meter, or one past its reset never does. Credits never
/// lift a cap: the cap is the user's own ceiling, not the plan's.
fn window_at_cap(row: &Account, window: &Window, now: i64) -> bool {
    let Some(cap) = row.usage_cap else { return false };
    window.used_pct.is_some_and(|p| p >= f64::from(cap)) && !display_only(window) && window.binding != Some(false) && reading_holds(row, window, now)
}

/// Whether `window` holds the account: full and not covered by credits, or at the account's cap.
fn window_holds(row: &Account, window: &Window, now: i64, covered: bool) -> bool {
    ((!covered || window_without_credits(window)) && window_full(row, window, now)) || window_at_cap(row, window, now)
}

/// Whether credits may cover full windows on `row`: credit use is on and the
/// latest recorded reading has not proved credits unavailable (`Some(false)`).
fn credits_cover_windows(row: &Account, use_credits: bool) -> bool {
    use_credits && row.has_credits != Some(false)
}

pub fn account_exhausted(row: &Account, now: i64, model: &str, use_credits: bool) -> bool {
    if row.blocks().iter().any(|b| b.blocked_until > now && block_applies_to_model(&row.usage, b, model)) {
        return true;
    }
    let covered = credits_cover_windows(row, use_credits);
    windows_of(&row.usage).iter().any(|w| quota_window_applies_to_model(w, model) && window_holds(row, w, now, covered))
}

/// Whether `row` would serve `model` but for its cap: exhausted with the cap, not without it.
pub fn account_capped(row: &Account, now: i64, model: &str, use_credits: bool) -> bool {
    row.usage_cap.is_some()
        && account_exhausted(row, now, model, use_credits)
        && !account_exhausted(&Account { usage_cap: None, ..row.clone() }, now, model, use_credits)
}

/// Whether some percentage window of `row` that gates a model is at its cap (the account's status line).
pub fn account_cap_reached(row: &Account, now: i64) -> bool {
    windows_of(&row.usage).iter().any(|w| window_at_cap(row, w, now))
}

/// The cap the exhausted `rows` stop `model` at, when every one of them is held by its cap alone (the lowest when they
/// differ); `None` when any is held by a real limit, or none is exhausted.
pub fn accounts_cap(rows: &[Account], now: i64, model: &str, use_credits: bool) -> Option<u8> {
    let held: Vec<&Account> = rows.iter().filter(|row| account_exhausted(row, now, model, use_credits)).collect();
    if held.is_empty() || !held.iter().all(|row| account_capped(row, now, model, use_credits)) {
        return None;
    }
    held.iter().filter_map(|row| row.usage_cap).min()
}

/// Earliest moment any of the exhausted `rows` can serve `model` again, or
/// `None` when unknown. Per account the latest blocking reset counts; across
/// accounts the earliest account does. An inferred block, or a full window
/// without a reset time, leaves that account's reset unknown.
pub fn accounts_reset_at(rows: &[Account], now: i64, model: &str, use_credits: bool) -> Option<i64> {
    let mut known = Vec::new();
    for row in rows {
        if !account_exhausted(row, now, model, use_credits) {
            continue;
        }
        let covered = credits_cover_windows(row, use_credits);
        let mut times = Vec::new();
        let mut unknown = false;
        for block in row.blocks() {
            if block.blocked_until <= now || !block_applies_to_model(&row.usage, &block, model) {
                continue;
            }
            if block.blocked_source.as_deref() == Some("retry-after") {
                times.push(block.blocked_until);
            } else {
                unknown = true;
            }
        }
        for window in windows_of(&row.usage) {
            let full = !(covered && !window_without_credits(window))
                && window.used_pct.is_some_and(|p| p >= 100.0)
                && !states_remaining(window)
                && window.binding != Some(false);
            if !(full || window_at_cap(row, window, now)) || !quota_window_applies_to_model(window, model) {
                continue;
            }
            match window.reset_at.filter(|r| *r != 0) {
                Some(reset) if reset > now => times.push(reset),
                Some(_) => {}
                None => {
                    if now - row.usage.as_ref().map_or(0, |u| u.checked_at) < FULL_WINDOW_FRESH_MS {
                        unknown = true;
                    }
                }
            }
        }
        if !unknown && let Some(latest) = times.into_iter().max() {
            known.push(latest);
        }
    }
    known.into_iter().min()
}

/// The display name of a scoped limit: the family of a `7D Fable` label, else
/// the label without its window prefix (`5H Claude/GPT` → `Claude/GPT`).
fn window_family(window: &Window) -> String {
    let label = js_trim(&window.label);
    if let Some(family) = family_of_label(label) {
        return family.to_owned();
    }
    let stripped = label
        .get(..2)
        .filter(|p| p.eq_ignore_ascii_case("5h") || p.eq_ignore_ascii_case("7d"))
        .map(|p| &label[p.len()..])
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .map(str::trim_start)
        .filter(|rest| !rest.is_empty());
    stripped.unwrap_or(label).to_owned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Limit {
    /// Every request is refused.
    Account,
    /// Only the named model families are; other models still run.
    Model(Vec<String>),
}

/// Which limit currently holds the account, independent of any one model.
pub fn account_limit(row: &Account, now: i64, use_credits: bool) -> Option<Limit> {
    let windows = windows_of(&row.usage);
    let blocks = row.blocks();
    let covered = credits_cover_windows(row, use_credits);
    // A block that holds one group with no meter to name it is shown by the model that earned it.
    let held = |b: &Block| claim_family(b).or_else(|| auth_block_model(b)).or_else(|| block_group(b).and(b.blocked_model.clone()));
    let covering: Vec<(Vec<&Window>, Option<String>)> =
        blocks.iter().filter(|b| b.blocked_until > now).map(|b| (block_windows(&row.usage, b), held(b))).collect();
    if covering.iter().any(|(meters, family)| (meters.is_empty() && family.is_none()) || meters.iter().any(|w| !is_scoped(w))) {
        return Some(Limit::Account);
    }
    if windows.iter().any(|w| !is_scoped(w) && ((!covered && window_full(row, w, now)) || window_at_cap(row, w, now))) {
        return Some(Limit::Account);
    }
    let mut families: Vec<String> = Vec::new();
    let mut add = |family: String| {
        if !families.contains(&family) {
            families.push(family);
        }
    };
    for (meters, family) in &covering {
        for window in meters {
            add(window_family(window));
        }
        if meters.is_empty()
            && let Some(family) = family
        {
            add(family.clone());
        }
    }
    for window in windows {
        if is_scoped(window) && !display_only(window) && window_holds(row, window, now, covered) {
            add(window_family(window));
        }
    }
    (!families.is_empty()).then_some(Limit::Model(families))
}

/// The account refuses `model` only through a model-scoped limit: it still
/// serves other models.
pub fn account_exhausted_for_model_only(row: &Account, now: i64, model: &str, use_credits: bool) -> bool {
    account_exhausted(row, now, model, use_credits) && matches!(account_limit(row, now, use_credits), Some(Limit::Model(_)))
}

/// What a named rate-limit claim (`five_hour`, `seven_day`, `seven_day_opus`, ...) covers on the
/// provider: whole account for shared windows, or a single model family for family claims.
pub fn claim_limit_scope(limit: &str) -> Option<QuotaLimitScope> {
    let label = claim_label(js_trim(limit))?;
    match family_of_label(&label) {
        Some(family) => Some(QuotaLimitScope::Model { models: vec![family.to_ascii_lowercase()], except: Vec::new() }),
        None => matches!(label.as_str(), "5H" | "7D").then_some(QuotaLimitScope::Account),
    }
}

/// The scope reported for a claim no roster limit could be attributed to: the claim's own, else the whole account.
pub fn unattributed_claim_scope(limit: &str) -> Option<QuotaLimitScope> {
    claim_label(js_trim(limit)).map(|_| claim_limit_scope(limit).unwrap_or(QuotaLimitScope::Account))
}

fn lower_tokens(tokens: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(tokens.len());
    for token in tokens {
        let lower = js_trim(token).to_ascii_lowercase();
        if !lower.is_empty() && !out.contains(&lower) {
            out.push(lower);
        }
    }
    out
}

fn window_limit_scope(window: &Window) -> QuotaLimitScope {
    match window_scope(window) {
        None => QuotaLimitScope::Account,
        Some(Scope::Models(models)) => QuotaLimitScope::Model { models: lower_tokens(&models), except: Vec::new() },
        Some(Scope::ModelsExcept(models, except)) => QuotaLimitScope::Model { models: lower_tokens(&models), except: lower_tokens(except) },
        Some(Scope::Except(except)) => QuotaLimitScope::Model { models: Vec::new(), except: lower_tokens(except) },
    }
}

pub fn scope_covers(scope: &QuotaLimitScope, model: &str) -> bool {
    match scope {
        QuotaLimitScope::Account => true,
        QuotaLimitScope::Model { models, except } => match (models.is_empty(), except.is_empty()) {
            (true, true) => true,
            (false, true) => names_model(model, models),
            (false, false) => names_model(model, models) && !names_model(model, except),
            (true, false) => !names_model(model, except),
        },
        QuotaLimitScope::All { scopes } => scopes.iter().all(|s| scope_covers(s, model)),
        QuotaLimitScope::Any { scopes } => scopes.iter().any(|s| scope_covers(s, model)),
    }
}

fn dedup_extend(into: &mut Vec<String>, extra: Vec<String>) {
    for token in extra {
        if !into.contains(&token) {
            into.push(token);
        }
    }
}

fn same_tokens(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|token| b.contains(token))
}

fn try_union_models(m1: &[String], e1: &[String], m2: &[String], e2: &[String]) -> Option<QuotaLimitScope> {
    match (m1.is_empty(), m2.is_empty()) {
        (true, true) => same_tokens(e1, e2)
            .then(|| if e1.is_empty() { QuotaLimitScope::Account } else { QuotaLimitScope::Model { models: Vec::new(), except: e1.to_vec() } }),
        (true, false) => (e2.is_empty() && e1.iter().all(|t| names_model(t, m2))).then_some(QuotaLimitScope::Account),
        (false, true) => (e1.is_empty() && e2.iter().all(|t| names_model(t, m1))).then_some(QuotaLimitScope::Account),
        (false, false) => {
            let mut models = m1.to_vec();
            dedup_extend(&mut models, m2.to_vec());
            if e1.is_empty() && e2.is_empty() {
                Some(QuotaLimitScope::Model { models, except: Vec::new() })
            } else if same_tokens(e1, e2) {
                Some(QuotaLimitScope::Model { models, except: e1.to_vec() })
            } else if (e2.is_empty() && e1.iter().all(|t| names_model(t, m2))) || (e1.is_empty() && e2.iter().all(|t| names_model(t, m1))) {
                Some(QuotaLimitScope::Model { models, except: Vec::new() })
            } else {
                None
            }
        }
    }
}

fn try_intersect_models(m1: &[String], e1: &[String], m2: &[String], e2: &[String]) -> Option<QuotaLimitScope> {
    let mut except = e1.to_vec();
    dedup_extend(&mut except, e2.to_vec());
    match (m1.is_empty(), m2.is_empty()) {
        (true, true) => {
            if except.is_empty() {
                Some(QuotaLimitScope::Account)
            } else {
                Some(QuotaLimitScope::Model { models: Vec::new(), except })
            }
        }
        (true, false) => Some(QuotaLimitScope::Model { models: m2.to_vec(), except }),
        (false, true) => Some(QuotaLimitScope::Model { models: m1.to_vec(), except }),
        (false, false) => {
            if m1.iter().all(|t| names_model(t, m2)) {
                Some(QuotaLimitScope::Model { models: m1.to_vec(), except })
            } else if m2.iter().all(|t| names_model(t, m1)) {
                Some(QuotaLimitScope::Model { models: m2.to_vec(), except })
            } else {
                None
            }
        }
    }
}

fn flatten_any(scope: QuotaLimitScope, out: &mut Vec<QuotaLimitScope>) {
    match scope {
        QuotaLimitScope::Any { scopes } => {
            for inner in scopes {
                flatten_any(inner, out);
            }
        }
        other => out.push(other),
    }
}

fn flatten_all(scope: QuotaLimitScope, out: &mut Vec<QuotaLimitScope>) {
    match scope {
        QuotaLimitScope::All { scopes } => {
            for inner in scopes {
                flatten_all(inner, out);
            }
        }
        other => out.push(other),
    }
}

fn union_scope(a: QuotaLimitScope, b: QuotaLimitScope) -> QuotaLimitScope {
    if matches!(a, QuotaLimitScope::Account) || matches!(b, QuotaLimitScope::Account) {
        return QuotaLimitScope::Account;
    }
    let mut flat = Vec::new();
    flatten_any(a, &mut flat);
    flatten_any(b, &mut flat);
    let mut acc: Vec<QuotaLimitScope> = Vec::new();
    for item in flat {
        if matches!(item, QuotaLimitScope::Account) {
            return QuotaLimitScope::Account;
        }
        let mut current = item;
        loop {
            let mut merged_at = None;
            if let QuotaLimitScope::Model { models: m2, except: e2 } = &current {
                for (index, existing) in acc.iter().enumerate() {
                    if let QuotaLimitScope::Model { models: m1, except: e1 } = existing
                        && let Some(merged) = try_union_models(m1, e1, m2, e2)
                    {
                        merged_at = Some((index, merged));
                        break;
                    }
                }
            }
            match merged_at {
                Some((_, QuotaLimitScope::Account)) => return QuotaLimitScope::Account,
                Some((index, merged)) => {
                    acc.remove(index);
                    current = merged;
                }
                None => break,
            }
        }
        if !acc.contains(&current) {
            acc.push(current);
        }
    }
    match <[_; 1]>::try_from(acc) {
        Ok([only]) => only,
        Err(scopes) => QuotaLimitScope::Any { scopes },
    }
}

fn intersect_scope(a: QuotaLimitScope, b: QuotaLimitScope) -> QuotaLimitScope {
    if matches!(a, QuotaLimitScope::Account) {
        return b;
    }
    if matches!(b, QuotaLimitScope::Account) {
        return a;
    }
    let mut flat = Vec::new();
    flatten_all(a, &mut flat);
    flatten_all(b, &mut flat);
    let mut acc: Vec<QuotaLimitScope> = Vec::new();
    for item in flat {
        if matches!(item, QuotaLimitScope::Account) {
            continue;
        }
        let mut current = item;
        loop {
            let mut merged_at = None;
            if let QuotaLimitScope::Model { models: m2, except: e2 } = &current {
                for (index, existing) in acc.iter().enumerate() {
                    if let QuotaLimitScope::Model { models: m1, except: e1 } = existing
                        && let Some(merged) = try_intersect_models(m1, e1, m2, e2)
                    {
                        merged_at = Some((index, merged));
                        break;
                    }
                }
            }
            match merged_at {
                Some((index, merged)) => {
                    acc.remove(index);
                    current = merged;
                }
                None => break,
            }
        }
        if !matches!(current, QuotaLimitScope::Account) && !acc.contains(&current) {
            acc.push(current);
        }
    }
    if acc.is_empty() {
        QuotaLimitScope::Account
    } else {
        match <[_; 1]>::try_from(acc) {
            Ok([only]) => only,
            Err(scopes) => QuotaLimitScope::All { scopes },
        }
    }
}

/// One limit holding an account: the models it covers, whether it is the user's cap rather than the provider's limit,
/// and when it lifts (`None`: not known).
#[derive(Clone, Debug, PartialEq)]
pub struct Hold {
    pub scope: QuotaLimitScope,
    pub cap: bool,
    pub until: Option<i64>,
}

/// Every limit holding `row` now, whatever the model: its active blocks, and the windows full or at its cap.
pub fn account_holds(row: &Account, now: i64, use_credits: bool) -> Vec<Hold> {
    let covered = credits_cover_windows(row, use_credits);
    let mut holds = Vec::new();
    for block in row.blocks() {
        if block.blocked_until <= now {
            continue;
        }
        let held = |scope: QuotaLimitScope| Hold { scope, cap: false, until: Some(block.blocked_until) };
        if is_auth_block(&block) {
            holds.push(held(match auth_block_model(&block) {
                Some(m) => QuotaLimitScope::Model { models: vec![m.to_ascii_lowercase()], except: Vec::new() },
                None => QuotaLimitScope::Account,
            }));
            continue;
        }
        let windows = block_windows(&row.usage, &block);
        if !windows.is_empty() {
            holds.extend(windows.into_iter().filter(|window| !display_only(window)).map(|window| held(window_limit_scope(window))));
        } else if let Some(claimed) = block.blocked_limit.as_deref().and_then(claim_limit_scope) {
            holds.push(held(claimed));
        } else {
            holds.push(held(block_group(&block).cloned().unwrap_or(QuotaLimitScope::Account)));
        }
    }
    for window in windows_of(&row.usage) {
        if !display_only(window) && window_holds(row, window, now, covered) {
            let full = (!covered || window_without_credits(window)) && window_full(row, window, now);
            holds.push(Hold { scope: window_limit_scope(window), cap: !full, until: window.reset_at.filter(|reset| *reset > now) });
        }
    }
    holds
}

fn account_exhausted_scope(row: &Account, now: i64, model: &str, use_credits: bool) -> Option<QuotaLimitScope> {
    if !account_exhausted(row, now, model, use_credits) {
        return None;
    }
    account_holds(row, now, use_credits).into_iter().map(|hold| hold.scope).reduce(union_scope)
}

/// What the active quota limits holding `rows` exhausted for `model` cover across the pool:
/// `Account` when every account's limit covers every model on the provider, or `Model` when at
/// least one account leaves models outside that scope usable.
pub fn accounts_limit_scope(rows: &[Account], now: i64, model: &str, use_credits: bool) -> Option<QuotaLimitScope> {
    let mut combined: Option<QuotaLimitScope> = None;
    for row in rows {
        let Some(scope) = account_exhausted_scope(row, now, model, use_credits) else {
            continue;
        };
        combined = Some(match combined {
            Some(existing) => intersect_scope(existing, scope),
            None => scope,
        });
    }
    combined
}

/// Whether a reading taken at `checked_at` may still steer a decision.
pub fn quota_reading_fresh(checked_at: i64, now: i64) -> bool {
    checked_at > 0 && now - checked_at <= USAGE_EVIDENCE_MAX_AGE_MS
}

/// Remaining headroom across every window applying to `model`, or `None` when
/// nothing recent measured the account. The fullest window decides.
fn account_headroom(row: &Account, now: i64, model: &str) -> Option<f64> {
    let usage = row.usage.as_ref()?;
    if now - usage.checked_at > USAGE_EVIDENCE_MAX_AGE_MS {
        return None;
    }
    usage
        .windows
        .iter()
        .filter(|w| quota_window_applies_to_model(w, model))
        .filter_map(|w| w.used_pct)
        .fold(None, |max: Option<f64>, used| Some(max.map_or(used, |m| m.max(used))))
        .map(|max| f64::from(row.usage_cap.unwrap_or(100)) - max)
}

/// The account a request of `model` should go to. `session_account_id` is the
/// account the requesting session already runs on (headroom policy only):
/// kept while usable, so a session switches only on a limit.
pub fn choose_account<'a>(pool: &'a Pool, excluded: &HashSet<String>, now: i64, model: &str, session_account_id: Option<&str>) -> Option<&'a Account> {
    let credits = pool.uses_credits();
    let usable = |row: &Account| !excluded.contains(&row.id) && !account_exhausted(row, now, model, credits);
    let selected = pool.selected();
    let policy = pool.policy();
    if policy == Policy::Manual {
        return selected.filter(|row| !excluded.contains(&row.id) && !account_exhausted(&row.with_blocks(|b| !is_auth_block(b)), now, model, credits));
    }
    let preferred = if policy == Policy::Headroom { session_account_id.and_then(|id| pool.account(id)) } else { selected };
    if let Some(row) = preferred.filter(|r| usable(r)) {
        return Some(row);
    }
    // Ranking needs evidence for EVERY candidate: with a partial roster it
    // would keep picking the one measured account while unmeasured ones never
    // take their turn.
    let candidates: Vec<&Account> = pool.accounts.iter().filter(|r| usable(r)).collect();
    if candidates.len() < 2 {
        return candidates.first().copied();
    }
    let headroom: Option<Vec<f64>> = candidates.iter().map(|row| account_headroom(row, now, model)).collect();
    let Some(headroom) = headroom else {
        return Some(candidates[0]);
    };
    let best = headroom.iter().enumerate().fold((0, f64::MIN), |(bi, bv), (i, v)| if *v > bv { (i, *v) } else { (bi, bv) }).0;
    Some(candidates[best])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(label: &str, used: f64, reset: Option<i64>) -> Window {
        Window { label: label.into(), used_pct: Some(used), reset_at: reset, ..Window::default() }
    }

    fn row(id: &str, windows: Vec<Window>, checked_at: i64) -> Account {
        Account { usage: Some(Usage { windows, checked_at }), ..Account::new(id) }
    }

    const NOW: i64 = 1_000_000_000;

    fn capped(id: &str, cap: Option<u8>, windows: Vec<Window>) -> Account {
        Account { usage_cap: cap, ..row(id, windows, NOW) }
    }

    /// A window at the cap holds the account through the same decision a full window does: selection skips it, the
    /// pool proof names the window's reset and scope, and the stop says it was the cap. Credits never lift it.
    #[test]
    fn a_window_at_the_cap_holds_the_account_in_selection_reset_scope_and_proof_alike() {
        let reset = NOW + 60_000;
        let a = capped("a", Some(80), vec![win("5H", 82.0, Some(reset))]);
        let b = capped("b", None, vec![win("5H", 82.0, Some(reset))]);
        assert!(account_exhausted(&a, NOW, "m", false));
        assert!(account_exhausted(&Account { has_credits: Some(true), ..a.clone() }, NOW, "m", true), "credits never bypass a cap");
        assert!(account_capped(&a, NOW, "m", false) && account_cap_reached(&a, NOW));
        assert_eq!(accounts_reset_at(std::slice::from_ref(&a), NOW, "m", false), Some(reset));
        assert_eq!(accounts_limit_scope(std::slice::from_ref(&a), NOW, "m", false), Some(QuotaLimitScope::Account));
        assert_eq!(account_limit(&a, NOW, false), Some(Limit::Account));
        assert_eq!(accounts_cap(std::slice::from_ref(&a), NOW, "m", false), Some(80));
        let pool = Pool { accounts: vec![a.clone(), b], selected_id: Some("a".into()), ..Pool::default() };
        assert_eq!(choose_account(&pool, &HashSet::new(), NOW, "m", None).map(|r| r.id.as_str()), Some("b"));
        // A real limit beside the cap is the provider's stop, not the user's.
        let spent = capped("c", Some(80), vec![win("5H", 100.0, Some(reset))]);
        assert!(account_exhausted(&spent, NOW, "m", false));
        assert_eq!(accounts_cap(&[a, spent], NOW, "m", false), None);
    }

    /// No cap, and the windows a cap ignores, leave every decision as it was without one.
    #[test]
    fn no_cap_and_windows_without_a_live_percentage_decide_as_before() {
        let reset = NOW + 60_000;
        assert!(!account_exhausted(&capped("a", None, vec![win("5H", 99.0, Some(reset))]), NOW, "m", false));
        let unread = Window { used_pct: None, ..win("5H", 0.0, Some(reset)) };
        let display = Window { models: Some(vec![]), ..win("EXTRA", 95.0, Some(reset)) };
        let expired = win("5H", 95.0, Some(NOW - 1));
        let counter = Window { binding: Some(false), ..win("7D", 95.0, Some(reset)) };
        for window in [unread, display, expired, counter] {
            let row = capped("a", Some(50), vec![window.clone()]);
            assert!(!account_exhausted(&row, NOW, "m", false), "{window:?}");
            assert!(!account_cap_reached(&row, NOW), "{window:?}");
            assert_eq!(account_limit(&row, NOW, false), None, "{window:?}");
        }
        // A stored roster without the field reads as no cap and writes nothing back.
        let stored: Account = serde_json::from_value(serde_json::json!({ "id": "a", "label": "A" })).unwrap();
        assert_eq!(stored.usage_cap, None);
        assert_eq!(serde_json::to_value(&stored).unwrap(), serde_json::json!({ "id": "a", "label": "A" }));
        let odd: Account = serde_json::from_value(serde_json::json!({ "id": "a", "usageCap": 100 })).unwrap();
        assert_eq!(odd.usage_cap, None, "100 is the far end of the handle: no cap");
    }

    #[test]
    fn family_labels_gate_only_their_model_and_shared_windows_gate_all() {
        let fable = win("7D Fable", 100.0, Some(NOW + 1));
        assert!(quota_window_applies_to_model(&fable, "claude-fable-4"));
        assert!(!quota_window_applies_to_model(&fable, "claude-opus-4"));
        assert!(!quota_window_applies_to_model(&fable, ""), "scoped window gates no unnamed model");
        assert!(quota_window_applies_to_model(&win("5H", 1.0, None), "anything"));
        assert!(quota_window_applies_to_model(&win("7D OAuth apps", 1.0, None), "x"), "multi-word label is shared");
        let except = Window { except: Some(vec!["haiku".into()]), ..win("EXTRA", 1.0, None) };
        assert!(!quota_window_applies_to_model(&except, "claude-haiku-4"));
        assert!(quota_window_applies_to_model(&except, "claude-opus-4"));
        let display = Window { models: Some(vec![]), ..win("EXTRA", 1.0, None) };
        assert!(!quota_window_applies_to_model(&display, "claude-opus-4"));
    }

    #[test]
    fn a_spent_keyed_gemini_bucket_gates_gemini_but_not_unrelated_or_separately_metered_models() {
        let gemini = Window { models: Some(vec!["gemini".into()]), except: Some(vec!["argon".into()]), ..win("5H", 100.0, Some(NOW + 5)) };
        assert!(quota_window_applies_to_model(&gemini, "gemini-3-flash-high"));
        assert!(!quota_window_applies_to_model(&gemini, "claude-opus-4"));
        assert!(!quota_window_applies_to_model(&gemini, "gpt-oss-120b"));
        assert!(!quota_window_applies_to_model(&gemini, "gemini-4-argon"));
        let acct = row("a", vec![gemini], NOW);
        assert!(account_exhausted(&acct, NOW, "gemini-3-flash-high", false));
        assert!(!account_exhausted(&acct, NOW, "claude-opus-4", false));
        assert!(!account_exhausted(&acct, NOW + 6, "gemini-3-flash-high", false), "recovers at the reset");
    }

    #[test]
    fn a_full_scoped_window_is_a_model_limit_not_an_account_limit() {
        let acct = row("a", vec![win("5H", 10.0, None), win("7D Fable", 100.0, Some(NOW + 5))], NOW);
        assert!(account_exhausted(&acct, NOW, "fable-1", false));
        assert!(!account_exhausted(&acct, NOW, "opus-1", false));
        assert_eq!(account_limit(&acct, NOW, false), Some(Limit::Model(vec!["Fable".into()])));
        assert!(account_exhausted_for_model_only(&acct, NOW, "fable-1", false));
        let shared = row("b", vec![win("5H", 100.0, Some(NOW + 5))], NOW);
        assert_eq!(account_limit(&shared, NOW, false), Some(Limit::Account));
        assert!(!account_exhausted(&shared, NOW, "x", true), "credits ignore full windows");
    }

    #[test]
    fn blocks_stack_per_model_and_a_fresh_reading_lifts_only_what_it_shows_free() {
        let mut acct = row("a", vec![win("5H", 100.0, Some(NOW + 9))], NOW);
        let early = Block { blocked_until: NOW + 10, blocked_model: Some("m1".into()), ..Block::default() };
        let late = Block { blocked_until: NOW + 20, blocked_source: Some("retry-after".into()), ..Block::default() };
        acct.set_blocks(vec![early.clone(), late.clone()]);
        assert_eq!(acct.blocks(), vec![early.clone(), late.clone()]);
        assert_eq!(acct.blocked_buckets, Some(vec![early]));
        assert_eq!(account_blocked_until(&acct, ""), Some(NOW + 20));
        let evidence = block_evidence_windows(&acct.usage, &late);
        assert!(evidence.iter().all(|w| w.used_pct == Some(100.0)));
        // The inferred block of m1 has no narrower meter, so it holds every
        // model and its end is unknown.
        assert_eq!(accounts_reset_at(&[acct.clone()], NOW, "other", false), None);
        acct.set_blocks(vec![late]);
        assert_eq!(accounts_reset_at(&[acct.clone()], NOW, "other", false), Some(NOW + 20));
        assert_eq!(accounts_reset_at(&[acct], NOW, "other", true), Some(NOW + 20));
    }

    #[test]
    fn rotation_prefers_the_selected_account_then_the_most_headroom() {
        let fresh = |used| row("x", vec![win("5H", used, None)], NOW);
        let mut a = fresh(100.0);
        a.id = "a".into();
        let mut b = fresh(80.0);
        b.id = "b".into();
        let mut c = fresh(20.0);
        c.id = "c".into();
        let mut pool = Pool { accounts: vec![a, b, c], selected_id: Some("a".into()), ..Pool::default() };
        let none = HashSet::new();
        assert_eq!(choose_account(&pool, &none, NOW, "", None).map(|r| r.id.as_str()), Some("c"));
        pool.accounts[2].usage.as_mut().unwrap().checked_at = NOW - 2 * USAGE_EVIDENCE_MAX_AGE_MS;
        assert_eq!(choose_account(&pool, &none, NOW, "", None).map(|r| r.id.as_str()), Some("b"), "one unmeasured candidate means roster order, not ranking");
        pool.set_policy(Policy::Manual);
        assert!(choose_account(&pool, &none, NOW, "", None).is_none(), "manual serves the selected only");
        pool.set_policy(Policy::Headroom);
        let excluded: HashSet<String> = ["b".to_owned()].into();
        assert_eq!(choose_account(&pool, &excluded, NOW, "", Some("b")).map(|r| r.id.as_str()), Some("c"));
    }

    #[test]
    fn a_family_claim_refusal_holds_only_its_family_and_a_shared_claim_holds_all() {
        let claim =
            |limit: &str| Block { blocked_until: NOW + 10, blocked_model: Some("claude-opus-4".into()), blocked_limit: Some(limit.into()), ..Block::default() };
        // No reading at all: the claim alone attributes the refusal.
        let mut acct = row("a", vec![], NOW);
        acct.set_blocks(vec![claim("seven_day_opus")]);
        assert!(account_exhausted(&acct, NOW, "claude-opus-4", false));
        assert!(!account_exhausted(&acct, NOW, "claude-sonnet-4", false));
        assert_eq!(account_limit(&acct, NOW, false), Some(Limit::Model(vec!["Opus".into()])));
        acct.set_blocks(vec![claim("five_hour")]);
        assert!(account_exhausted(&acct, NOW, "claude-sonnet-4", false));
        assert_eq!(account_limit(&acct, NOW, false), Some(Limit::Account));
    }

    #[test]
    fn a_claim_naming_no_meter_holds_only_the_models_on_the_refused_models_own_window() {
        let mut acct = row("a", vec![win("5H", 10.0, None), win("7D", 40.0, None), win("7D Fable", 100.0, Some(NOW + 5))], NOW);
        acct.set_blocks(vec![Block {
            blocked_until: NOW + 10,
            blocked_model: Some("claude-fable-5".into()),
            blocked_limit: Some("seven_day_overage_included".into()),
            ..Block::default()
        }]);
        assert!(account_exhausted(&acct, NOW, "claude-fable-5", false));
        assert!(!account_exhausted(&acct, NOW, "claude-opus-5", false), "another model's requests still go to this account");
        assert_eq!(account_limit(&acct, NOW, false), Some(Limit::Model(vec!["Fable".into()])));
    }

    #[test]
    fn manual_policy_with_credits_honors_credit_blocks_and_non_credit_model_buckets() {
        let none = HashSet::new();
        let spark_full = Window {
            label: "7D Spark".into(),
            limit: Some("codex_bengalfox".into()),
            models: Some(vec!["spark".into()]),
            used_pct: Some(100.0),
            reset_at: Some(NOW + 60_000),
            ..Window::default()
        };
        let shared_full = Window { label: "7D".into(), limit: Some("codex".into()), used_pct: Some(100.0), reset_at: Some(NOW + 60_000), ..Window::default() };
        let mut acct = row("a", vec![shared_full, spark_full], NOW);
        acct.has_credits = Some(true);
        let mut pool = Pool { accounts: vec![acct], selected_id: Some("a".into()), use_credits: Some(true), ..Pool::default() };
        pool.set_policy(Policy::Manual);

        assert_eq!(choose_account(&pool, &none, NOW, "gpt-6.2-astra", None).map(|r| r.id.as_str()), Some("a"));
        assert!(choose_account(&pool, &none, NOW, "gpt-5-codex-spark", None).is_none());

        pool.accounts[0].set_blocks(vec![Block {
            blocked_until: NOW + 60_000,
            blocked_model: Some("gpt-6.2-astra".into()),
            blocked_quota: Some(true),
            blocked_with_credits: Some(true),
            ..Block::default()
        }]);
        assert!(choose_account(&pool, &none, NOW, "gpt-6.2-astra", None).is_none());
    }

    #[test]
    fn tri_state_has_credits_exhausts_when_proven_false_but_not_when_unknown_or_true() {
        let reset = NOW + 60_000;
        let full_7d = Window { label: "7D".into(), limit: Some("codex".into()), used_pct: Some(100.0), reset_at: Some(reset), ..Window::default() };

        // Proven no credits (`Some(false)`): treated as exhausted even with `use_credits = true`.
        let mut depleted = row("a", vec![full_7d.clone()], NOW);
        depleted.has_credits = Some(false);
        assert!(account_exhausted(&depleted, NOW, "gpt-6.2-astra", true));
        assert_eq!(accounts_reset_at(std::slice::from_ref(&depleted), NOW, "gpt-6.2-astra", true), Some(reset));
        assert_eq!(account_limit(&depleted, NOW, true), Some(Limit::Account));

        // Unknown (`None`) or proven usable (`Some(true)`): `use_credits = true` covers the full window.
        for state in [None, Some(true)] {
            let mut acct = row("b", vec![full_7d.clone()], NOW);
            acct.has_credits = state;
            assert!(!account_exhausted(&acct, NOW, "gpt-6.2-astra", true), "{state:?}");
            assert_eq!(accounts_reset_at(std::slice::from_ref(&acct), NOW, "gpt-6.2-astra", true), None, "{state:?}");
            assert_eq!(account_limit(&acct, NOW, true), None, "{state:?}");
        }

        // Scoped Cursor API window with `has_credits = Some(false)` exhausts API models only.
        let basic = Window {
            label: "Basic".into(),
            used_pct: Some(10.0),
            reset_at: Some(reset),
            models: Some(vec!["auto".into(), "default".into(), "composer".into(), "grok".into()]),
            ..Window::default()
        };
        let api_full = Window {
            label: "API".into(),
            used_pct: Some(100.0),
            reset_at: Some(reset),
            except: Some(vec!["auto".into(), "default".into(), "composer".into(), "grok".into()]),
            ..Window::default()
        };
        let mut cursor = row("c", vec![basic, api_full], NOW);
        cursor.has_credits = Some(false);
        assert!(account_exhausted(&cursor, NOW, "claude-sonnet-4-6", true));
        assert!(!account_exhausted(&cursor, NOW, "composer-2.5", true));
        assert_eq!(accounts_reset_at(std::slice::from_ref(&cursor), NOW, "claude-sonnet-4-6", true), Some(reset));
        assert_eq!(account_limit(&cursor, NOW, true), Some(Limit::Model(vec!["API".into()])));

        // Pool selection skips the proven-depleted account in credit mode and picks the backup.
        let mut backup = row("backup", vec![full_7d], NOW);
        backup.has_credits = Some(true);
        let pool = Pool { accounts: vec![depleted, backup], selected_id: Some("a".into()), use_credits: Some(true), ..Pool::default() };
        assert_eq!(choose_account(&pool, &HashSet::new(), NOW, "gpt-6.2-astra", None).map(|r| r.id.as_str()), Some("backup"));
    }

    #[test]
    fn auth_blocks_exclude_in_auto_survive_usage_readings_and_respect_manual_pinning() {
        let none = HashSet::new();
        let mut a = row("a", vec![win("5H", 10.0, Some(NOW + 60_000))], NOW);
        let b = row("b", vec![win("5H", 20.0, Some(NOW + 60_000))], NOW);

        let model_auth = Block {
            blocked_until: NOW + 60_000,
            blocked_model: Some("claude-opus-4".into()),
            blocked_limit: Some(AUTH_BLOCK_LIMIT.into()),
            ..Block::default()
        };
        a.set_blocks(vec![model_auth.clone()]);
        assert!(is_auth_block(&model_auth));
        assert!(block_evidence_windows(&a.usage, &model_auth).is_empty(), "usage readings below 100% never lift an auth block");
        assert!(!block_covered_by_credits(&a.usage, &model_auth));
        assert!(account_auth_blocked(&a, NOW, "claude-opus-4"));
        assert!(!account_auth_blocked(&a, NOW, "claude-sonnet-4"));
        assert!(!account_wide_auth_blocked(&a, NOW), "model-scoped auth block is not account-wide");
        assert_eq!(account_limit(&a, NOW, true), Some(Limit::Model(vec!["claude-opus-4".into()])));
        assert!(account_exhausted_for_model_only(&a, NOW, "claude-opus-4", true));
        assert!(account_exhausted(&a, NOW, "claude-opus-4", true));
        assert!(!account_exhausted(&a, NOW, "claude-sonnet-4", true));

        let mut pool = Pool { accounts: vec![a.clone(), b.clone()], selected_id: Some("a".into()), ..Pool::default() };
        assert_eq!(choose_account(&pool, &none, NOW, "claude-opus-4", None).map(|r| r.id.as_str()), Some("b"));
        assert_eq!(choose_account(&pool, &none, NOW, "claude-sonnet-4", None).map(|r| r.id.as_str()), Some("a"));

        // Account-wide auth block (401/reauth) holds every model in automatic policy.
        let wide_auth = Block { blocked_until: NOW + 60_000, blocked_limit: Some(AUTH_BLOCK_LIMIT.into()), ..Block::default() };
        pool.accounts[0].set_blocks(vec![wide_auth]);
        assert!(account_auth_blocked(&pool.accounts[0], NOW, "claude-sonnet-4"));
        assert!(account_wide_auth_blocked(&pool.accounts[0], NOW));
        assert_eq!(account_limit(&pool.accounts[0], NOW, true), Some(Limit::Account));
        assert!(!account_exhausted_for_model_only(&pool.accounts[0], NOW, "claude-sonnet-4", true));
        assert_eq!(choose_account(&pool, &none, NOW, "claude-sonnet-4", None).map(|r| r.id.as_str()), Some("b"));

        // Manual policy stays strictly pinned to the selected account and never rotates to B.
        pool.set_policy(Policy::Manual);
        assert_eq!(choose_account(&pool, &none, NOW, "claude-opus-4", None).map(|r| r.id.as_str()), Some("a"));
        let excluded_a: HashSet<String> = ["a".to_owned()].into();
        assert!(choose_account(&pool, &excluded_a, NOW, "claude-opus-4", None).is_none());
    }

    #[test]
    fn accounts_limit_scope_distinguishes_shared_and_model_scoped_windows() {
        let shared = row("a", vec![win("5H", 100.0, Some(NOW + 60_000))], NOW);
        assert_eq!(accounts_limit_scope(std::slice::from_ref(&shared), NOW, "claude-opus-4", false), Some(QuotaLimitScope::Account));

        let opus_only = row("b", vec![win("5H", 10.0, None), win("7D Opus", 100.0, Some(NOW + 60_000))], NOW);
        assert_eq!(
            accounts_limit_scope(std::slice::from_ref(&opus_only), NOW, "claude-opus-4", false),
            Some(QuotaLimitScope::Model { models: vec!["opus".into()], except: Vec::new() })
        );

        let both = row("c", vec![win("5H", 100.0, Some(NOW + 60_000)), win("7D Opus", 100.0, Some(NOW + 60_000))], NOW);
        assert_eq!(accounts_limit_scope(std::slice::from_ref(&both), NOW, "claude-opus-4", false), Some(QuotaLimitScope::Account));

        // Across two accounts, if one hits 5H and the other hits only 7D Opus, the second still serves Sonnet.
        assert_eq!(
            accounts_limit_scope(&[shared.clone(), opus_only], NOW, "claude-opus-4", false),
            Some(QuotaLimitScope::Model { models: vec!["opus".into()], except: Vec::new() })
        );

        // Codex: shared 5H with an `except` spark bucket leaves spark outside the limit until spark is full too.
        let codex_main = Window {
            label: "5H".into(),
            used_pct: Some(100.0),
            reset_at: Some(NOW + 60_000),
            except: Some(vec!["gpt-5-codex-spark".into()]),
            ..Window::default()
        };
        let codex_spark = Window {
            label: "5H Spark".into(),
            used_pct: Some(5.0),
            reset_at: Some(NOW + 60_000),
            models: Some(vec!["gpt-5-codex-spark".into()]),
            ..Window::default()
        };
        let codex_acct = row("d", vec![codex_main.clone(), codex_spark], NOW);
        assert_eq!(
            accounts_limit_scope(std::slice::from_ref(&codex_acct), NOW, "gpt-5.4", false),
            Some(QuotaLimitScope::Model { models: Vec::new(), except: vec!["gpt-5-codex-spark".into()] })
        );
        let codex_spark_full = Window {
            label: "5H Spark".into(),
            used_pct: Some(100.0),
            reset_at: Some(NOW + 60_000),
            models: Some(vec!["gpt-5-codex-spark".into()]),
            ..Window::default()
        };
        let codex_all_full = row("e", vec![codex_main, codex_spark_full], NOW);
        assert_eq!(accounts_limit_scope(std::slice::from_ref(&codex_all_full), NOW, "gpt-5.4", false), Some(QuotaLimitScope::Account));

        // Claim-only blocks without usage readings keep their claim's scope.
        assert_eq!(claim_limit_scope("five_hour"), Some(QuotaLimitScope::Account));
        assert_eq!(claim_limit_scope("seven_day_opus"), Some(QuotaLimitScope::Model { models: vec!["opus".into()], except: Vec::new() }));
        assert_eq!(claim_limit_scope("unknown"), None);
        assert_eq!(claim_limit_scope("seven_day_overage_included"), None, "a claim naming no meter states no scope");
    }

    #[test]
    fn pooled_antigravity_gemini_and_argon_scopes_leave_flash_usable() {
        // Account A reports a full Gemini bucket with no separate Argon bucket (covers both Argon and Flash).
        let gemini_full =
            Window { label: "5H".into(), used_pct: Some(100.0), reset_at: Some(NOW + 60_000), models: Some(vec!["gemini".into()]), ..Window::default() };
        let acct_a = row("a", vec![gemini_full], NOW);

        // Account B reports a separate Argon bucket full while its Gemini bucket has headroom.
        let gemini_room = Window {
            label: "5H".into(),
            used_pct: Some(20.0),
            reset_at: Some(NOW + 60_000),
            models: Some(vec!["gemini".into()]),
            except: Some(vec!["argon".into()]),
            ..Window::default()
        };
        let argon_full =
            Window { label: "7D Argon".into(), used_pct: Some(100.0), reset_at: Some(NOW + 120_000), models: Some(vec!["argon".into()]), ..Window::default() };
        let acct_b = row("b", vec![gemini_room, argon_full], NOW);

        assert!(account_exhausted(&acct_a, NOW, "gemini-4-argon", false));
        assert!(account_exhausted(&acct_b, NOW, "gemini-4-argon", false));
        assert!(!account_exhausted(&acct_b, NOW, "gemini-3.8-flash", false));

        let scope = accounts_limit_scope(&[acct_a, acct_b], NOW, "gemini-4-argon", false).expect("pool scope");
        assert!(scope_covers(&scope, "gemini-4-argon"), "both accounts block gemini-4-argon: {scope:?}");
        assert!(!scope_covers(&scope, "gemini-3.8-flash"), "account B can still serve Flash: {scope:?}");
        assert!(!scope_covers(&scope, "claude-sonnet-4"), "both accounts can serve Claude: {scope:?}");

        // Anthropic shared 5H across accounts stays account-wide so Opus -> Sonnet remains blocked.
        let anth_a = row("anth-a", vec![win("5H", 100.0, Some(NOW + 60_000))], NOW);
        let anth_b = row("anth-b", vec![win("5H", 100.0, Some(NOW + 90_000))], NOW);
        let shared_scope = accounts_limit_scope(&[anth_a, anth_b], NOW, "claude-opus-4", false).expect("shared scope");
        assert_eq!(shared_scope, QuotaLimitScope::Account);
        assert!(scope_covers(&shared_scope, "claude-sonnet-4"));
    }
}
