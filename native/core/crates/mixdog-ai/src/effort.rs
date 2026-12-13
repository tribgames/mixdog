//! The single effort ladder: which efforts a route offers, how a requested
//! effort is coerced onto them, and how a rejected level steps down.
//! Ports `runtime-core/effort.mjs` (`normalizeEffortInput`,
//! `normalizeSavedEffort`, `effortOptionsFor`, `coerceEffortFor`,
//! `effortItemsFor`) and, from `effort-rejection.mjs`, `nearestAcceptedEffort`
//! and `clampEffortOpts`. Rows are the catalog's JSON model rows; what an
//! endpoint rejected arrives as a [`RejectionEntry`] the caller read from its
//! store, so nothing here touches the disk.

use std::collections::BTreeSet;

use mixdog_js::value_to_string;
use serde_json::Value;

use crate::providers::custom::reasoning::ReasoningOption;
use crate::providers::custom::reasoning::ReasoningRow;
use crate::providers::custom::reasoning::snap_effort;
use crate::service::admin_route::clean;
use crate::service::admin_route::truthy;

/// Every effort name a session may carry, weakest first (`ALL_EFFORT_LEVELS`,
/// and the rejection store's `EFFORT_ORDER`). `persistent` is last: it names a deadline
/// for the model to work toward rather than a reasoning depth.
pub const ALL_EFFORT_LEVELS: [&str; 9] = ["none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", PERSISTENT_EFFORT];

/// Persistent reasoning (OpenAI Responses): offered only where the model's catalog row, or its documentation, names it.
pub const PERSISTENT_EFFORT: &str = "persistent";

/// Models the public API documents persistent reasoning for; its model list states no effort levels.
fn api_documents_persistent(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    id.strip_prefix("gpt-6.3-astra")
        .is_some_and(|rest| rest.is_empty() || rest.strip_prefix('-').is_some_and(|date| date.starts_with(|c: char| c.is_ascii_digit())))
}

/// The default reasoning effort for any route where nobody chose a level.
pub const DEFAULT_EFFORT: &str = "high";

/// Preference order when clamping [`DEFAULT_EFFORT`] (`high`) onto a model's supported
/// levels: `high` first, then the nearest supported level (ties break lower).
pub const DEFAULT_EFFORT_ORDER: [&str; 8] = ["high", "medium", "xhigh", "low", "max", "minimal", "ultra", "none"];

/// Per-provider request fields that can carry the effort next to `effort`.
const EFFORT_OPT_KEYS: [&str; 3] = ["xaiReasoningEffort", "openRouterReasoningEffort", "deepseekReasoningEffort"];

/// Last-resort ladder of a provider whose endpoint publishes no effort metadata.
fn provider_options(provider: &str) -> Option<&'static [&'static str]> {
    Some(match provider {
        "openai" => &["none", "low", "medium", "high", "xhigh"],
        // xAI Grok 4.6+: reasoning cannot be disabled.
        "xai" => &["low", "medium", "high", "xhigh"],
        "mimo-oauth" => &["minimal", "low", "medium", "high"],
        "command-code-oauth" => &["low", "medium", "high"],
        _ => return None,
    })
}

/// The ladder of a DeepSeek model whose thinking switch and effort levels its endpoint documents.
pub fn deepseek_effort_ladder(model: &str) -> Option<&'static [&'static str]> {
    match model {
        "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4-pro" => Some(&["none", "low", "high", "max"]),
        _ => None,
    }
}

/// The DeepSeek thinking level a lowercase effort runs at: `ultra` is its alias for max, `minimal` for low,
/// `medium`/`xhigh` for high; `low` is never promoted.
pub fn deepseek_effort_level(effort: &str) -> Option<&'static str> {
    match effort {
        "max" | "ultra" => Some("max"),
        "low" | "minimal" => Some("low"),
        "medium" | "high" | "xhigh" => Some("high"),
        _ => None,
    }
}

/// The ladder of a model family when its catalog row declares none.
fn family_options(family: &str) -> Option<&'static [&'static str]> {
    Some(match family {
        "opus" | "fable" | "mythos" => &["low", "medium", "high", "xhigh", "max"],
        "sonnet" => &["low", "medium", "high"],
        "haiku" => &[],
        "gpt-5.5" | "gpt-5.4" | "gpt-5.2" | "gpt-5" | "gpt-mini" => &["none", "low", "medium", "high", "xhigh"],
        "gpt-nano" => &["none", "low", "medium", "high"],
        "gpt-codex" => &["none", "low", "medium", "high"],
        "grok" => &["low", "medium", "high", "xhigh"],
        _ => return None,
    })
}

/// The levels to try, in order, when the requested one is not offered.
fn fallbacks(effort: &str) -> &'static [&'static str] {
    match effort {
        "persistent" => &["persistent", "max", "xhigh", "high", "medium", "low", "minimal"],
        "ultra" => &["ultra", "max", "xhigh", "high", "medium", "low", "minimal"],
        "max" => &["max", "xhigh", "high", "medium", "low", "minimal"],
        "xhigh" => &["xhigh", "high", "medium", "low", "minimal"],
        "high" => &["high", "medium", "low", "minimal"],
        "medium" => &["medium", "low", "minimal"],
        "low" => &["low", "minimal"],
        "minimal" => &["minimal", "low", "medium", "high", "xhigh", "max"],
        "none" => &["none"],
        _ => &[],
    }
}

fn label(level: &str) -> Option<&'static str> {
    Some(match level {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        "ultra" => "Ultra",
        "persistent" => "Persistent",
        _ => return None,
    })
}

/// The efforts Auto may choose for a model, ascending: `low` up to the tier below the top (`none` and
/// `minimal` switch thinking off, `max`/`ultra` are reserved for an explicit choice). Empty when the
/// route's options hold none of them: Auto then has nothing to move along, so it neither judges nor is
/// offered, and the saved effort is what a request uses. One rule for the judge and for what the UI shows.
pub fn auto_effort_ladder<S: AsRef<str>>(options: &[S]) -> Vec<&'static str> {
    let supported: Vec<String> = options.iter().map(|o| mixdog_js::js_trim(o.as_ref()).to_lowercase()).collect();
    ["low", "medium", "high", "xhigh"].into_iter().filter(|level| supported.iter().any(|s| s == level)).collect()
}

/// The row a non-Anthropic route's effort ladder is read from (`autoEffortModel`): the provider's stored row of the
/// model (`getCachedModelInfo`) with its id set to the model, or a bare `{ id }` when the listing kept none. The judge and
/// the model rows' `autoEffortCapable` / `effortOptions` both read the ladder from this one row.
pub fn ladder_row(model: &str, stored: Option<serde_json::Map<String, Value>>) -> Value {
    let mut row = stored.unwrap_or_default();
    row.insert("id".into(), Value::from(model));
    Value::Object(row)
}

/// An Anthropic route's ladder row (`autoEffortModel`): its id with the levels its wire builder accepts
/// (`anthropicEffortLevelsFor`), declared authoritatively: a provider row never replaces them, and an empty list does not fall
/// back to a family ladder.
pub fn anthropic_ladder_row(model: &str, levels: Vec<String>) -> Value {
    serde_json::json!({ "id": model, "reasoningLevels": levels, "customReasoning": true })
}

/// The explicit two-state choice of how a route picks reasoning effort:
/// - `Auto` (`"effortAuto": true`): the judge picks a level per turn.
/// - `Manual` (`"effortAuto": false`): the stored/chosen level runs.
///
/// Legacy `"autoEffort"` keeps its pre-update meaning ("not turned off") and is read ONLY
/// by [`Self::from_legacy`] when `"effortAuto"` is absent
/// (`legacy_switch_on && old_auto_effort != false`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffortAuto {
    Auto,
    Manual,
}

impl EffortAuto {
    pub const KEY: &'static str = "effortAuto";
    pub const LEGACY_KEY: &'static str = "autoEffort";

    pub const fn as_bool(self) -> bool {
        matches!(self, Self::Auto)
    }

    pub const fn is_auto(self) -> bool {
        matches!(self, Self::Auto)
    }

    pub const fn from_bool(auto: bool) -> Self {
        if auto { Self::Auto } else { Self::Manual }
    }

    /// Default a newly created route takes when the user states no choice: always Manual.
    pub const fn default_for_new() -> Self {
        Self::Manual
    }

    /// The ONE legacy conversion: when `effortAuto` is absent on pre-update data,
    /// `(legacy_switch_on && old_auto_effort != false)` yields `Auto`, otherwise `Manual`.
    pub fn from_legacy(old_auto_effort: Option<&Value>, legacy_switch_on: bool) -> Self {
        if legacy_switch_on && old_auto_effort != Some(&Value::Bool(false)) { Self::Auto } else { Self::Manual }
    }

    /// Read explicit `effortAuto` boolean when present; `None` if absent or non-boolean.
    pub fn read_explicit(map: &serde_json::Map<String, Value>) -> Option<Self> {
        map.get(Self::KEY).and_then(Value::as_bool).map(Self::from_bool)
    }

    /// Read explicit `effortAuto` boolean from a JSON value when present.
    pub fn read_explicit_value(value: &Value) -> Option<Self> {
        value.get(Self::KEY).and_then(Value::as_bool).map(Self::from_bool)
    }

    /// Read `effortAuto` if present, else run the ONE legacy conversion from `autoEffort` + `legacy_switch_on`.
    pub fn resolve(map: &serde_json::Map<String, Value>, legacy_switch_on: bool) -> Self {
        Self::read_explicit(map).unwrap_or_else(|| Self::from_legacy(map.get(Self::LEGACY_KEY), legacy_switch_on))
    }

    /// Same as [`Self::resolve`] on a JSON value.
    pub fn resolve_value(value: &Value, legacy_switch_on: bool) -> Self {
        Self::read_explicit_value(value).unwrap_or_else(|| Self::from_legacy(value.get(Self::LEGACY_KEY), legacy_switch_on))
    }

    /// Convert a stored route map in-place on load: when explicit `"effortAuto"` or legacy
    /// `"autoEffort"` is present, normalize to `"effortAuto"` and remove `"autoEffort"`.
    /// When neither flag is present, leave the map unflagged so loading never stamps a
    /// permanent `false` and the route keeps following the master switch.
    pub fn convert_on_load(map: &mut serde_json::Map<String, Value>, legacy_switch_on: bool) -> Self {
        if let Some(explicit) = Self::read_explicit(map) {
            map.shift_remove(Self::LEGACY_KEY);
            return explicit;
        }
        if let Some(legacy) = map.get(Self::LEGACY_KEY).cloned() {
            let mode = Self::from_legacy(Some(&legacy), legacy_switch_on);
            mode.write_to(map);
            return mode;
        }
        Self::from_legacy(None, legacy_switch_on)
    }

    /// Read `effortAuto` on an already-converted route without consulting legacy `autoEffort`
    /// or the legacy switch; fails closed to `Manual` if absent.
    pub fn read_converted(map: &serde_json::Map<String, Value>) -> Self {
        Self::read_explicit(map).unwrap_or(Self::Manual)
    }

    /// Read `effortAuto` on an already-converted JSON value; fails closed to `Manual` if absent.
    pub fn read_converted_value(value: &Value) -> Self {
        Self::read_explicit_value(value).unwrap_or(Self::Manual)
    }

    /// Write `"effortAuto": true|false` and strip legacy `"autoEffort"`.
    pub fn write_to(self, map: &mut serde_json::Map<String, Value>) {
        map.shift_remove(Self::LEGACY_KEY);
        map.insert(Self::KEY.into(), Value::Bool(self.as_bool()));
    }

    /// Write `"effortAuto"` into a header patch and unset legacy `"autoEffort"`.
    pub fn write_to_patch(self, set: &mut serde_json::Map<String, Value>, unset: &mut Vec<String>) {
        set.insert(Self::KEY.into(), Value::Bool(self.as_bool()));
        if !unset.iter().any(|k| k == Self::LEGACY_KEY) {
            unset.push(Self::LEGACY_KEY.to_owned());
        }
    }

    /// In config-less projection/normalization helpers: carry explicit `"effortAuto"` (dropping
    /// legacy `"autoEffort"`), or preserve legacy `"autoEffort"` unchanged until a config-aware
    /// load boundary converts it.
    pub fn carry_field(src: &Value, dst: &mut serde_json::Map<String, Value>) {
        if let Some(explicit) = Self::read_explicit_value(src) {
            explicit.write_to(dst);
        } else if let Some(Value::Bool(legacy)) = src.get(Self::LEGACY_KEY) {
            dst.insert(Self::LEGACY_KEY.into(), Value::Bool(*legacy));
        }
    }

    /// Same as [`Self::carry_field`] from a map.
    pub fn carry_field_map(src: &serde_json::Map<String, Value>, dst: &mut serde_json::Map<String, Value>) {
        if let Some(explicit) = Self::read_explicit(src) {
            explicit.write_to(dst);
        } else if let Some(Value::Bool(legacy)) = src.get(Self::LEGACY_KEY) {
            dst.insert(Self::LEGACY_KEY.into(), Value::Bool(*legacy));
        }
    }

    /// What an explicit `effort` choice implies: `"auto"` => `Some(Auto)`, any other non-empty
    /// level => `Some(Manual)`, empty/absent => `None`.
    pub fn implied_by_effort(value: Option<&Value>) -> Option<Self> {
        let v = clean(value).to_lowercase();
        if v.is_empty() {
            None
        } else if v == "auto" {
            Some(Self::Auto)
        } else {
            Some(Self::Manual)
        }
    }

    /// Only `"auto"` in `effort` opts in; concrete levels return `None`.
    pub fn implied_auto_only(value: Option<&Value>) -> Option<Self> {
        clean(value).eq_ignore_ascii_case("auto").then_some(Self::Auto)
    }

    /// Resolve an explicit choice from a user request: explicit `effortAuto` wins, then legacy
    /// `autoEffort` converted with `legacy_switch_on`, then what `effort` implies (`"auto"` or level).
    pub fn from_request(map: &serde_json::Map<String, Value>, legacy_switch_on: bool) -> Option<Self> {
        if let Some(explicit) = Self::read_explicit(map) {
            return Some(explicit);
        }
        if let Some(legacy) = map.get(Self::LEGACY_KEY).filter(|v| v.is_boolean()) {
            return Some(Self::from_legacy(Some(legacy), legacy_switch_on));
        }
        Self::implied_by_effort(map.get("effort"))
    }

    /// Like [`Self::from_request`], but a concrete `effort` level does not override saved/fallback
    /// `effortAuto` (only `"auto"` implies `Auto`).
    pub fn from_request_soft(map: &serde_json::Map<String, Value>, legacy_switch_on: bool) -> Option<Self> {
        if let Some(explicit) = Self::read_explicit(map) {
            return Some(explicit);
        }
        if let Some(legacy) = map.get(Self::LEGACY_KEY).filter(|v| v.is_boolean()) {
            return Some(Self::from_legacy(Some(legacy), legacy_switch_on));
        }
        Self::implied_auto_only(map.get("effort"))
    }

    /// Resolve from a `ModelSelection`'s explicit `effort_auto` or legacy `auto_effort`.
    pub fn from_selection(effort_auto: Option<bool>, legacy_auto_effort: Option<bool>, legacy_switch_on: bool) -> Option<Self> {
        if let Some(flag) = effort_auto {
            return Some(Self::from_bool(flag));
        }
        legacy_auto_effort.map(|legacy| Self::from_legacy(Some(&Value::Bool(legacy)), legacy_switch_on))
    }
}

/// The store key of a route's rejections (`provider:model`, the model lower-cased).
pub fn rejection_key(provider: &str, model: &str) -> String {
    format!("{}:{}", mixdog_js::js_trim(provider), mixdog_js::js_trim(model).to_lowercase())
}

/// `effort-rejections.json` (`{version: 1, models: {"provider:model": {rejected, allowed}}}`) as its entries by
/// [`rejection_key`]; a missing, damaged or foreign-version file holds nothing.
pub fn parse_rejections(bytes: Option<&[u8]>) -> std::collections::HashMap<String, RejectionEntry> {
    let strings =
        |value: Option<&Value>| -> Vec<String> { value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect() };
    let mut models = std::collections::HashMap::new();
    let doc = bytes.and_then(|b| mixdog_statefile::parse_json_text(b).ok());
    if let Some(doc) = doc.filter(|d| d.get("version").and_then(Value::as_f64) == Some(1.0)) {
        for (key, entry) in doc.get("models").and_then(Value::as_object).into_iter().flatten() {
            models.insert(key.clone(), RejectionEntry { rejected: strings(entry.get("rejected")), allowed: strings(entry.get("allowed")) });
        }
    }
    models
}

/// `normalizeEffortInput`: `None` for empty / `auto`; a level, or the error text.
pub fn normalize_effort_input(value: Option<&Value>) -> Result<Option<String>, String> {
    let v = clean(value).to_lowercase();
    if v.is_empty() || v == "auto" {
        return Ok(None);
    }
    if !ALL_EFFORT_LEVELS.contains(&v.as_str()) {
        return Err(format!("effort must be one of auto, {}", ALL_EFFORT_LEVELS.join(", ")));
    }
    Ok(Some(v))
}

/// `normalizeSavedEffort`.
pub fn normalize_saved_effort(value: Option<&Value>) -> Option<String> {
    normalize_effort_input(value).ok().flatten()
}

/// Effort in wire values (`projectEffortConfiguration`): `initial_effort`
/// goes in the request's `reasoning`, each entry of `updates` becomes a
/// `configuration_update` item.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EffortProjection {
    pub initial_effort: String,
    /// Message index to the effort that takes effect there. An update on a
    /// tool result applies after its whole tool batch.
    pub updates: std::collections::BTreeMap<usize, String>,
}

impl EffortProjection {
    /// Maps a session projection (`initial`, then `changes` in transcript
    /// order, in the session's own effort names) onto the route's wire
    /// values. Consecutive changes that share a wire value collapse into none.
    /// `None` when any effort has no wire value on this route: the request
    /// then carries its per-request effort alone.
    pub fn from_session(initial: &str, changes: impl IntoIterator<Item = (usize, String)>, wire: &dyn Fn(&str) -> Option<String>) -> Option<Self> {
        let initial_effort = wire(initial)?;
        let mut current = initial_effort.clone();
        let mut updates = std::collections::BTreeMap::new();
        for (index, effort) in changes {
            let value = wire(&effort)?;
            if value != current {
                current.clone_from(&value);
                updates.insert(index, value);
            }
        }
        Some(Self { initial_effort, updates })
    }
}

/// The projection as `RequestOptions.effort_projection` carries it (the one field both the
/// Responses and the Messages adapters read), and back.
impl From<EffortProjection> for mixdog_core_api::domain::provider::EffortProjection {
    fn from(projection: EffortProjection) -> Self {
        Self { initial_effort: projection.initial_effort, updates: projection.updates }
    }
}

impl From<&mixdog_core_api::domain::provider::EffortProjection> for EffortProjection {
    fn from(projection: &mixdog_core_api::domain::provider::EffortProjection) -> Self {
        Self { initial_effort: projection.initial_effort.clone(), updates: projection.updates.clone() }
    }
}

/// What an endpoint rejected for one provider and model
/// (`effort-rejections.json`): levels it refused, and the list it named.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct RejectionEntry {
    pub rejected: Vec<String>,
    /// Empty when the endpoint named no list.
    pub allowed: Vec<String>,
}

impl RejectionEntry {
    /// `rejectedEffortLevelsSync`: the refused levels, plus every level
    /// outside the named list.
    pub fn levels(&self) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = self.rejected.iter().cloned().collect();
        if !self.allowed.is_empty() {
            out.extend(ALL_EFFORT_LEVELS.iter().filter(|l| !self.allowed.iter().any(|a| a == *l)).map(|l| (*l).to_owned()));
        }
        out
    }
}

/// The reasoning facts of a JSON row as `customEffortLevels` reads them.
pub fn reasoning_row(model: &Value) -> ReasoningRow {
    let effort_option = model
        .get("reasoningOptions")
        .and_then(Value::as_array)
        .and_then(|options| options.iter().find(|o| value_to_string(o.get("type").unwrap_or(&Value::Null)).trim().eq_ignore_ascii_case("effort")));
    let strings = |values: &Vec<Value>| -> Vec<String> {
        values.iter().map(|v| v.as_str().map_or_else(|| if v.is_null() { String::new() } else { value_to_string(v) }, str::to_owned)).collect()
    };
    ReasoningRow {
        // An effort option without a values array does not count: the row's
        // `reasoningLevels` decide.
        reasoning_options: effort_option
            .and_then(|o| o.get("values")?.as_array())
            .map(|values| ReasoningOption { kind: "effort".to_owned(), values: strings(values) })
            .into_iter()
            .collect(),
        reasoning_levels: model.get("reasoningLevels").and_then(Value::as_array).map(strings),
        ..ReasoningRow::default()
    }
}

/// `customEffortLevels(model)`: the levels a custom row declares, or `None`.
pub fn custom_levels(model: &Value) -> Option<Vec<String>> {
    reasoning_row(model).effort_levels()
}

fn lower_clean(v: &Value) -> String {
    clean(Some(v)).to_lowercase()
}

fn catalog_values(values: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for v in values {
        if v.is_empty() || !seen.insert(v.clone()) {
            continue;
        }
        if ALL_EFFORT_LEVELS.contains(&v.as_str()) {
            out.push(v);
        }
    }
    out
}

fn catalog_effort_options(provider: &str, model: &Value) -> Vec<String> {
    let mut options = declared_effort_options(provider, model);
    if provider == "openai" && !options.is_empty() && !options.iter().any(|l| l == PERSISTENT_EFFORT) && api_documents_persistent(&clean(model.get("id"))) {
        options.push(PERSISTENT_EFFORT.to_owned());
    }
    // Persistent reasoning has a wire shape only on the public OpenAI API; any other route (the subscription backend, whose
    // client-side instructions, deadline and clock tools are not provided, or another provider whose roster lists it) does
    // not offer it.
    if provider != "openai" {
        options.retain(|l| l != PERSISTENT_EFFORT);
    }
    options
}

fn declared_effort_options(provider: &str, model: &Value) -> Vec<String> {
    // Custom-provider rows declare their levels authoritatively: no
    // family/provider fallback.
    if truthy(model.get("customReasoning")) {
        return custom_levels(model).unwrap_or_default();
    }
    if matches!(provider, "xai" | "xai-api") && crate::providers::compat::profile::xai_rejects_effort(&clean(model.get("id"))) {
        return Vec::new();
    }
    let family = clean(model.get("family")).to_lowercase();
    let option_values: Vec<String> = model
        .get("reasoningOptions")
        .and_then(Value::as_array)
        .and_then(|options| options.iter().find(|o| lower_clean(o.get("type").unwrap_or(&Value::Null)) == "effort"))
        .and_then(|o| o.get("values")?.as_array())
        .map(|values| values.iter().map(lower_clean).filter(|v| !v.is_empty()).collect())
        .unwrap_or_default();
    let declared: Vec<String> = model
        .get("reasoningLevels")
        .and_then(Value::as_array)
        .map(|values| values.iter().map(lower_clean).filter(|v| !v.is_empty()).collect())
        .unwrap_or_default();
    // Catalog first: declared values are trusted as they are; the provider and
    // family lists are fallbacks for catalog-empty models.
    if !option_values.is_empty() {
        return catalog_values(option_values);
    }
    if !declared.is_empty() {
        return catalog_values(declared);
    }
    if model.get("supportsReasoning") == Some(&Value::Bool(false)) {
        return Vec::new();
    }
    if provider == "deepseek"
        && let Some(list) = deepseek_effort_ladder(&clean(model.get("id")))
    {
        return list.iter().map(|s| (*s).to_owned()).collect();
    }
    if matches!(provider, "anthropic" | "anthropic-oauth")
        && crate::claude_floors::claude_generation(&clean(model.get("id"))).is_some_and(|g| g < crate::claude_floors::ADAPTIVE_FLOOR)
    {
        return Vec::new();
    }
    if let Some(list) = family_options(&family) {
        return list.iter().map(|s| (*s).to_owned()).collect();
    }
    provider_options(provider).map_or_else(Vec::new, |list| list.iter().map(|s| (*s).to_owned()).collect())
}

/// `effortOptionsFor`: the efforts a route offers, minus the levels its
/// endpoint rejected. `rejected` applies only to a row with an id.
pub fn effort_options_for(provider: &str, model: &Value, rejected: Option<&RejectionEntry>) -> Vec<String> {
    let options = catalog_effort_options(provider, model);
    let has_id = truthy(model.get("id"));
    match rejected.map(RejectionEntry::levels).filter(|set| has_id && !set.is_empty()) {
        Some(set) => options.into_iter().filter(|level| !set.contains(level)).collect(),
        None => options,
    }
}

/// Clamps [`DEFAULT_EFFORT`] (`high`) to the nearest level present in `allowed`.
/// Returns `None` when `allowed` is empty (the model does not support effort).
pub fn default_effort_from_options<S: AsRef<str>>(allowed: &[S]) -> Option<String> {
    if allowed.is_empty() {
        return None;
    }
    DEFAULT_EFFORT_ORDER
        .iter()
        .find_map(|wanted| allowed.iter().find(|opt| opt.as_ref().eq_ignore_ascii_case(wanted)).map(|opt| opt.as_ref().to_lowercase()))
        .or_else(|| allowed.first().map(|opt| opt.as_ref().to_lowercase()))
}

/// The provider-level `reasoningEffort` configured under `config["providers"][provider]["reasoningEffort"]`, if any.
pub fn configured_provider_effort(config: &serde_json::Map<String, Value>, provider: &str) -> Option<String> {
    config
        .get("providers")
        .and_then(|providers| providers.get(provider))
        .and_then(|entry| entry.get("reasoningEffort"))
        .and_then(Value::as_str)
        .map(mixdog_js::js_trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Inputs to the single core effort resolver [`resolve_route_effort`].
#[derive(Clone, Copy, Debug, Default)]
pub struct EffortResolveInput<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub judged_effort: Option<&'a str>,
    pub route_effort: Option<&'a str>,
    pub provider_effort: Option<&'a str>,
    pub saved_tier: Option<&'a str>,
    pub model_meta: Option<&'a Value>,
    pub rejected: Option<&'a RejectionEntry>,
    pub fast: bool,
    pub model_parameters: Option<&'a Value>,
}

enum CursorFastEffort {
    /// No effort restriction applies to Fast (fall back to the model's normal allowed ladder).
    Unrestricted,
    /// Fast variants exist only for these effort levels.
    Allowed(Vec<String>),
    /// Fast variant(s) exist only with no effort parameter (sending an effort would drop/break Fast).
    NoEffort,
}

/// Fast-compatible effort levels for a Cursor model row, intersected with `allowed`.
fn cursor_fast_efforts(model: &Value, params: Option<&Value>, allowed: &[String]) -> CursorFastEffort {
    if let Some(variants) = model.get("parameterVariants").and_then(Value::as_array).filter(|v| !v.is_empty()) {
        let empty = serde_json::Map::new();
        let parameters = params.and_then(Value::as_object).unwrap_or(&empty);
        let matching: Vec<&Value> = variants
            .iter()
            .filter(|variant| {
                variant.get("fast").and_then(Value::as_str) == Some("true")
                    && parameters
                        .iter()
                        .all(|(key, value)| key == "effort" || key == "fast" || !truthy(variant.get(key)) || clean(variant.get(key)) == clean(Some(value)))
            })
            .collect();
        if matching.is_empty() {
            return CursorFastEffort::Unrestricted;
        }
        let mut out = Vec::new();
        for variant in &matching {
            let level = clean(variant.get("effort")).to_lowercase();
            if !level.is_empty() && allowed.iter().any(|a| a == &level) && !out.contains(&level) {
                out.push(level);
            }
        }
        if !out.is_empty() {
            return CursorFastEffort::Allowed(out);
        }
        if matching.iter().any(|variant| !truthy(variant.get("effort"))) {
            return CursorFastEffort::NoEffort;
        }
        return CursorFastEffort::Unrestricted;
    }
    let Some(fast_efforts) = model.get("fastEfforts").and_then(Value::as_array).filter(|a| !a.is_empty()) else {
        return CursorFastEffort::Unrestricted;
    };
    let mut out = Vec::new();
    for entry in fast_efforts {
        let level = clean(Some(entry)).to_lowercase();
        if !level.is_empty() && allowed.iter().any(|a| a == &level) && !out.contains(&level) {
            out.push(level);
        }
    }
    if out.is_empty() { CursorFastEffort::Unrestricted } else { CursorFastEffort::Allowed(out) }
}

fn manual_anthropic_effort(provider: &str, model: &str, meta: Option<&Value>, level: &str) -> Option<String> {
    if !matches!(provider, "anthropic" | "anthropic-oauth") {
        return None;
    }
    let manual = match meta.and_then(|m| m.get("manualThinking")).and_then(Value::as_bool) {
        Some(flag) => flag,
        None => {
            meta.and_then(|m| m.get("supportsReasoning")) != Some(&Value::Bool(false))
                && crate::claude_floors::claude_generation(model).is_some_and(|g| g < crate::claude_floors::MANUAL_REJECTED_FLOOR)
        }
    };
    if !manual {
        return None;
    }
    let normalized = match level {
        "extra-high" | "very-high" => "xhigh",
        other => other,
    };
    ["low", "medium", "high", "xhigh", "max"].contains(&normalized).then(|| normalized.to_owned())
}

/// Whether `meta` explicitly states any effort/reasoning capability or inapplicability fields.
pub(crate) fn meta_declares_effort_fields(meta: &Value) -> bool {
    let Some(obj) = meta.as_object() else {
        return false;
    };
    obj.contains_key("reasoningOptions")
        || obj.contains_key("reasoningLevels")
        || obj.contains_key("supportsReasoning")
        || obj.contains_key("customReasoning")
        || obj.contains_key("manualThinking")
        || obj.contains_key("savedTier")
        || truthy(obj.get("family"))
        || obj.get("notApplicable").and_then(Value::as_array).is_some_and(|items| items.iter().any(|v| v.as_str() == Some("effort")))
}

fn meta_resolved_for_effort(provider: &str, meta: Option<&Value>) -> bool {
    if !crate::service::admin_route::model_meta_looks_resolved(meta) {
        return false;
    }
    meta.is_some_and(meta_declares_effort_fields) || provider_options(provider).is_some()
}

/// Single core effort resolver used by every request assembly, route state, display, and
/// fallback path.
///
/// Precedence:
/// 1. `judged_effort` (per-turn Auto effort)
/// 2. `route_effort` (explicit route/header/preset effort)
/// 3. `saved_tier` (legacy tier embedded in an ACP route model id, or `model_meta["savedTier"]`)
/// 4. `provider_effort` (`providers.<id>.reasoningEffort`)
/// 5. Core default (`high`), clamped to the nearest supported level (omitted for Gemini 2.5
///    budget-only models so dynamic thinking is not replaced by a fixed maximum budget, and
///    clamped to Fast-compatible efforts for Cursor routes with Fast on so the default never
///    drops a user's Fast choice).
pub fn resolve_route_effort(input: &EffortResolveInput<'_>) -> Option<String> {
    fn clean_opt(value: Option<&str>) -> Option<&str> {
        value.map(mixdog_js::js_trim).filter(|s| !s.is_empty())
    }
    if matches!(input.provider, "xai" | "xai-api") && crate::providers::compat::profile::xai_rejects_effort(input.model) {
        return None;
    }
    // A documented DeepSeek model's ladder is known from its id alone, so a cold row coerces as the wire will.
    let known_ladder = (input.provider == "deepseek" && deepseek_effort_ladder(input.model).is_some()).then(|| serde_json::json!({ "id": input.model }));
    let resolved_meta = input.model_meta.filter(|meta| meta_resolved_for_effort(input.provider, Some(*meta))).or(known_ladder.as_ref());
    let coerce_or_keep = |raw: &str| -> Option<String> {
        let level = raw.to_lowercase();
        if let Some(meta) = resolved_meta {
            coerce_effort_for(input.provider, meta, &level, input.rejected).or_else(|| manual_anthropic_effort(input.provider, input.model, Some(meta), &level))
        } else if level == PERSISTENT_EFFORT {
            // Kept only where the model id alone shows the model takes it; otherwise it steps down along that ladder.
            coerce_effort_for(input.provider, &serde_json::json!({ "id": input.model }), &level, input.rejected)
        } else {
            Some(level)
        }
    };
    if let Some(judged) = clean_opt(input.judged_effort) {
        return Some(judged.to_lowercase());
    }
    if let Some(route_effort) = clean_opt(input.route_effort) {
        return coerce_or_keep(route_effort);
    }
    let param_thinking_level =
        input.model_parameters.and_then(|params| params.get("thinkingLevel")).and_then(Value::as_str).map(mixdog_js::js_trim).filter(|s| !s.is_empty());
    if let Some(level) = param_thinking_level {
        return coerce_or_keep(level);
    }
    let saved_tier = clean_opt(input.saved_tier)
        .or_else(|| input.model_meta.and_then(|meta| meta.get("savedTier")).and_then(Value::as_str).map(mixdog_js::js_trim).filter(|s| !s.is_empty()));
    if let Some(tier) = saved_tier {
        return coerce_or_keep(tier);
    }
    if let Some(provider_effort) = clean_opt(input.provider_effort) {
        return coerce_or_keep(provider_effort);
    }
    let meta = resolved_meta?;
    if crate::providers::google::traits::is_budget_only_model(input.model) {
        return None;
    }
    let allowed = effort_options_for(input.provider, meta, input.rejected);
    if allowed.is_empty() {
        return None;
    }
    if input.fast && matches!(input.provider, "cursor-oauth" | "cursor-api") {
        match cursor_fast_efforts(meta, input.model_parameters, &allowed) {
            CursorFastEffort::Allowed(fast_allowed) => return default_effort_from_options(&fast_allowed),
            CursorFastEffort::NoEffort => return None,
            CursorFastEffort::Unrestricted => {}
        }
    }
    default_effort_from_options(&allowed)
}

/// The default reasoning effort for a route's model row when no level was chosen:
/// `high`, clamped to the nearest level the model supports (`None` if the model
/// has no effort levels or is a Gemini 2.5 budget-only model).
pub fn default_effort_for(provider: &str, model: &Value, rejected: Option<&RejectionEntry>) -> Option<String> {
    if crate::providers::google::traits::is_budget_only_model(&clean(model.get("id"))) {
        return None;
    }
    let allowed = effort_options_for(provider, model, rejected);
    default_effort_from_options(&allowed)
}

/// `coerceEffortFor`: `effort` if the route offers it, else the nearest
/// fallback it does; `None` when none applies.
pub fn coerce_effort_for(provider: &str, model: &Value, effort: &str, rejected: Option<&RejectionEntry>) -> Option<String> {
    if effort.is_empty() {
        return None;
    }
    if truthy(model.get("customReasoning")) {
        return snap_effort(custom_levels(model).as_deref(), effort).map(str::to_owned);
    }
    let allowed = effort_options_for(provider, model, rejected);
    if allowed.is_empty() {
        return None;
    }
    if allowed.iter().any(|l| l == effort) {
        return Some(effort.to_owned());
    }
    if provider == "deepseek"
        && deepseek_effort_ladder(&clean(model.get("id"))).is_some()
        && let Some(level) = deepseek_effort_level(effort).filter(|level| allowed.iter().any(|l| l == level))
    {
        return Some(level.to_owned());
    }
    fallbacks(effort).iter().find(|c| allowed.iter().any(|l| l == **c)).map(|c| (*c).to_owned())
}

/// One entry of the effort picker.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EffortItem {
    pub value: String,
    pub label: String,
    pub description: String,
}

/// `effortItemsFor`.
pub fn effort_items_for(provider: &str, model: &Value, active: Option<&str>, rejected: Option<&RejectionEntry>) -> Vec<EffortItem> {
    effort_options_for(provider, model, rejected)
        .into_iter()
        .map(|value| EffortItem {
            label: label(&value).map_or_else(|| value.clone(), str::to_owned),
            description: if active == Some(value.as_str()) { "current".to_owned() } else { String::new() },
            value,
        })
        .collect()
}

/// `nearestAcceptedEffort`: the nearest lower level not in `rejected`; with
/// `allow_higher` (the accepted set is known) the lowest open one when nothing
/// lower is left.
pub fn nearest_accepted_effort(requested: &str, rejected: &BTreeSet<String>, allow_higher: bool) -> Option<&'static str> {
    let from = ALL_EFFORT_LEVELS.iter().position(|l| *l == requested)?;
    let open: Vec<(usize, &'static str)> =
        ALL_EFFORT_LEVELS.iter().copied().enumerate().filter(|(index, level)| *index != from && !rejected.contains(*level)).collect();
    let lower = open.iter().rev().find(|(index, _)| *index < from).map(|(_, level)| *level);
    lower.or_else(|| if allow_higher { open.first().map(|(_, level)| *level) } else { None })
}

fn level_of(value: Option<&Value>) -> Option<&'static str> {
    let text = match value {
        None | Some(Value::Null) => String::new(),
        Some(other) => value_to_string(other),
    };
    let level = mixdog_js::js_trim(&text).to_lowercase();
    ALL_EFFORT_LEVELS.iter().copied().find(|l| *l == level)
}

/// `clampEffortOpts`: `opts` with a level already known to be rejected stepped
/// down; unchanged otherwise. `levels` limits the ladder to what the wire
/// accepts; `entry` is the store's record for the route, if any.
pub fn clamp_effort_opts(opts: &Value, config_effort: Option<&Value>, levels: Option<&[&str]>, entry: Option<&RejectionEntry>) -> Value {
    let effort = match opts.get("effort") {
        None | Some(Value::Null) => config_effort,
        some => some,
    };
    let Some(requested) = level_of(effort) else { return opts.clone() };
    if levels.is_some_and(|l| !l.contains(&requested)) {
        return opts.clone();
    }
    let mut rejected = entry.map(RejectionEntry::levels).unwrap_or_default();
    if let Some(levels) = levels {
        rejected.extend(ALL_EFFORT_LEVELS.iter().filter(|l| !levels.contains(l)).map(|l| (*l).to_owned()));
    }
    if !rejected.contains(requested) {
        return opts.clone();
    }
    let allow_higher = entry.is_some_and(|e| !e.allowed.is_empty());
    let Some(level) = nearest_accepted_effort(requested, &rejected, allow_higher) else { return opts.clone() };
    let mut next = opts.as_object().cloned().unwrap_or_default();
    next.insert("effort".to_owned(), Value::from(level));
    for key in EFFORT_OPT_KEYS {
        if opts.get(key).is_some() {
            next.insert(key.to_owned(), Value::from(level));
        }
    }
    Value::Object(next)
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn a_projection_collapses_changes_that_share_a_wire_value() {
        let wire = |e: &str| Some(if e == "ultra" { "max" } else { e }.to_owned());
        let projection = EffortProjection::from_session("low", [(2, "max".to_owned()), (4, "ultra".to_owned()), (6, "low".to_owned())], &wire).unwrap();
        assert_eq!(projection.initial_effort, "low");
        assert_eq!(projection.updates.into_iter().collect::<Vec<_>>(), [(2, "max".to_owned()), (6, "low".to_owned())]);
        assert!(EffortProjection::from_session("low", [(1, "high".to_owned())], &|e| (e != "high").then(|| e.to_owned())).is_none());
    }

    #[test]
    fn convert_on_load_leaves_unflagged_routes_unflagged_and_from_legacy_matches_switch() {
        assert_eq!(EffortAuto::from_legacy(None, true), EffortAuto::Auto);
        assert_eq!(EffortAuto::from_legacy(None, false), EffortAuto::Manual);
        assert_eq!(EffortAuto::from_legacy(Some(&Value::Bool(true)), true), EffortAuto::Auto);
        assert_eq!(EffortAuto::from_legacy(Some(&Value::Bool(true)), false), EffortAuto::Manual);
        assert_eq!(EffortAuto::from_legacy(Some(&Value::Bool(false)), true), EffortAuto::Manual);
        assert_eq!(EffortAuto::from_legacy(Some(&Value::Bool(false)), false), EffortAuto::Manual);

        let mut unflagged = serde_json::json!({ "provider": "openai", "model": "gpt-5" }).as_object().cloned().unwrap();
        assert_eq!(EffortAuto::convert_on_load(&mut unflagged, false), EffortAuto::Manual);
        assert!(unflagged.get("effortAuto").is_none(), "unflagged route must not be stamped false");
        assert_eq!(EffortAuto::convert_on_load(&mut unflagged, true), EffortAuto::Auto);
        assert!(unflagged.get("effortAuto").is_none(), "unflagged route stays unflagged");

        let mut legacy_on = serde_json::json!({ "provider": "openai", "model": "gpt-5", "autoEffort": true }).as_object().cloned().unwrap();
        assert_eq!(EffortAuto::convert_on_load(&mut legacy_on, true), EffortAuto::Auto);
        assert_eq!(legacy_on.get("effortAuto"), Some(&Value::Bool(true)));
        assert!(legacy_on.get("autoEffort").is_none());

        let mut explicit_off =
            serde_json::json!({ "provider": "openai", "model": "gpt-5", "effortAuto": false, "autoEffort": true }).as_object().cloned().unwrap();
        assert_eq!(EffortAuto::convert_on_load(&mut explicit_off, true), EffortAuto::Manual);
        assert_eq!(explicit_off.get("effortAuto"), Some(&Value::Bool(false)));
        assert!(explicit_off.get("autoEffort").is_none());
    }
}
