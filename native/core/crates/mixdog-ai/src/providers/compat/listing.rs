//!
//! A listing is one fetch with no retry and no fallback list, except the one
//! Node itself shows (MiMo's seed roster). The metadata tables are the
//! catalog service's, read through the adapter's [`ListingLookup`]; the rows a
//! listing "publishes" in Node (the persisted roster the lookup reads back)
//! are applied here directly, since the enrichment reads the row itself.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::EnrichedRow;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ListedRoster;
use mixdog_core_api::domain::provider::ModelListing;
use mixdog_core_api::domain::provider::ModelRecord;
use mixdog_core_api::domain::provider::Provenance;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::ReasoningOption;
use mixdog_core_api::domain::provider::RosterEffect;
use mixdog_core_api::domain::provider::RosterRest;
use mixdog_js::JsRegex;
use mixdog_js::js_trim;
use mixdog_js::to_number;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::adapter::CompatAdapter;
use super::adapter::fetch_json;
use super::models::CompatModelInfo;
use super::models::parse_models;
use super::models::stated_limit;
use super::profile::ListingRules;
use super::profile::ListingShape;
use super::profile::Wire;
use super::wire_route::WireFacts;
use super::wire_route::route_for;
use super::wire_route::wire_of_package;
use crate::catalog::ListingLookup;
use crate::catalog::keep_native;
use crate::catalog::restate_row;
use crate::catalog::seed_display_name;
use crate::catalog::seed_roster;

static TIER_MARKER: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static("\\s*\\(c\\)\\s*$", "i"));
static NOT_ALNUM: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static("[^a-z0-9]+", "g"));

/// `kind` decides whether the user is told: a refusal they can act on is `InvalidRequest`, a catalog not read yet is
/// `Transient` (asked again on the catalog's schedule).
fn catalog_error(kind: ErrorKind, message: String) -> ProviderError {
    let mut error = ProviderError::new(kind, DeliveryState::Accepted);
    error.message = message;
    error
}

/// Why the console config's models are listed without their models.dev base (a cause that passes, never told).
const BASE_UNAVAILABLE: &str = "The OpenCode Go model list isn't available yet.";

fn roster_record(id: &str, item: &Value) -> ModelRecord {
    let mut record = ModelRecord::new(id);
    record.display_name =
        ["name", "display_name"].iter().filter_map(|key| item.get(key).and_then(Value::as_str)).map(js_trim).find(|name| !name.is_empty()).map(str::to_owned);
    record.context_window =
        stated_limit(&[item.get("context_window"), item.get("max_context_window"), item.get("context_length"), Some(&json!(0))]).map(u64::from);
    record.max_output_tokens = stated_limit(&[item.get("max_output_tokens"), item.get("output_tokens"), Some(&json!(0))]).map(u64::from);
    record.created = item.get("created").filter(|v| v.is_number()).and_then(Value::as_i64);
    record
}

fn effort_options(levels: &[String]) -> Vec<ReasoningOption> {
    vec![ReasoningOption { kind: "effort".into(), values: levels.to_vec() }]
}

/// The row a fetched roster entry is before enrichment (`listCompatModels`);
/// `name` is the id, as Node's rows carry it.
fn native_record(info: &CompatModelInfo, publish_names: bool) -> ModelRecord {
    let mut record = ModelRecord::new(&info.id);
    record.name = Some(info.id.clone());
    if publish_names {
        record.display_name = info.display_name.clone();
    }
    record.context_window = info.context_window.map(u64::from);
    record.max_output_tokens = info.output_tokens.map(u64::from);
    record.created = info.created;
    record.mode = info.mode.clone();
    record.alias_target = info.alias_target.clone();
    record.supports_reasoning = info.supports_reasoning;
    record.reasoning_levels = info.reasoning_levels.iter().map(|l| (*l).to_owned()).collect();
    if !record.reasoning_levels.is_empty() {
        record.picker.reasoning_options = effort_options(&record.reasoning_levels);
    }
    record
}

/// The row `listCompatModels` builds for a fetched entry, before `enrichModels` spreads over it
/// (`openai-compat-models.mjs:168-185`): `id`, `name`, `provider`, the numeric limits (`0` / `null` when none),
/// `created` (`null` when none), the native `mode` and `aliasTarget` when stated, and the declared effort info.
fn node_row(provider: &str, native: &ModelRecord) -> serde_json::Map<String, Value> {
    let mut row = serde_json::Map::new();
    row.insert("id".into(), json!(native.id));
    row.insert("name".into(), json!(native.name));
    row.insert("provider".into(), json!(provider));
    row.insert("contextWindow".into(), json!(native.context_window.unwrap_or(0)));
    row.insert("outputTokens".into(), json!(native.max_output_tokens));
    row.insert("created".into(), json!(native.created));
    if let Some(mode) = &native.mode {
        row.insert("mode".into(), json!(mode));
    }
    if let Some(alias) = &native.alias_target {
        row.insert("aliasTarget".into(), json!(alias));
    }
    if let Some(reasoning) = native.supports_reasoning {
        row.insert("supportsReasoning".into(), json!(reasoning));
    }
    if !native.reasoning_levels.is_empty() {
        row.insert("reasoningLevels".into(), json!(native.reasoning_levels));
        row.insert("reasoningOptions".into(), json!(native.picker.reasoning_options));
    }
    row
}

/// `listCompatModels` past the fetch: enrichment, then the native limits and
/// mode restored over what it derived, then the sanitizer. A custom provider
/// runs the same steps over its own endpoint's rows.
pub(crate) fn compat_rows_of(lookup: &ListingLookup, provider: &str, infos: &[CompatModelInfo], publish_names: bool) -> Vec<ModelRecord> {
    let native: Vec<ModelRecord> = infos.iter().map(|info| native_record(info, publish_names)).collect();
    // A published roster is the lookup's base layer, and a base's display name
    // is never replaced by the listed row's own `name` (which is only the id).
    let mut lent = native.clone();
    if publish_names {
        for row in &mut lent {
            row.name = None;
        }
    }
    // The row each entry becomes, which enrichment writes over (`{ ...m, ...enrichment }`).
    for (row, native) in lent.iter_mut().zip(&native) {
        row.enriched = EnrichedRow(Some(node_row(provider, native)));
    }
    let mut enriched = lookup.enrich_listed(provider, lent);
    for (row, native) in enriched.iter_mut().zip(&native) {
        row.name.clone_from(&native.name);
        restate_row(row, "name", native.name.clone().map(Value::from));
    }
    lookup.sanitize_listed(provider, keep_native(&native, enriched))
}

/// `res.json()` of a model list's answer: a body that is not JSON is a request error, worded as the `SyntaxError`
/// Node throws, not an empty list.
#[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
pub(crate) fn json_answer(body: &[u8]) -> Result<Value, ProviderError> {
    serde_json::from_slice(body).map_err(|error| {
        let text = String::from_utf8_lossy(body);
        let mut failure = ProviderError::new(ErrorKind::Unknown, DeliveryState::Accepted);
        // The endpoint answers with something other than a model list until its URL or the network in front of it changes.
        failure.lasting = true;
        failure.message = mixdog_js::v8_json_parse_error(&text).unwrap_or_else(|| error.to_string());
        failure
    })
}

impl CompatAdapter {
    /// `GET url` with the credential, and the route identity it carried; the console config reloads a rejected
    /// token once, as a send does.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn get_json(&self, mut url: String, reload_on_401: bool) -> Result<(Value, mixdog_core_api::domain::provider::RosterIdentity), ProviderError> {
        let profile = self.codec.profile();
        let (mut key, base) = self.routed_key().await?;
        self.route_url(&mut url, base.as_deref());
        let mut reloaded = false;
        loop {
            let result = fetch_json(self.http.as_ref(), profile, url.clone(), self.codec.extra_headers(), key.as_deref()).await;
            if let Err(error) = &result
                && reload_on_401
                && error.status == Some(401)
                && !reloaded
                && let Some(source) = &self.key
            {
                reloaded = true;
                // The refusal is of the key this request carried, whatever login the source holds by now.
                key = Some(source.reload_after(key.as_deref().unwrap_or_default()).await?);
                continue;
            }
            // The key the answer was fetched with: the roster is that credential's.
            return result.map(|body| (body, self.identity_of(key.as_deref(), base.as_deref())));
        }
    }

    /// The `data` array of `GET {base}/models`, or a bare array; anything else lists nothing.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn roster_items(&self) -> Result<(Vec<Value>, mixdog_core_api::domain::provider::RosterIdentity), ProviderError> {
        let (body, key) = self.get_json(format!("{}/models", self.codec.base_url()), false).await?;
        Ok((
            match body {
                Value::Array(items) => items,
                Value::Object(mut map) => match map.shift_remove("data") {
                    Some(Value::Array(items)) => items,
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            },
            key,
        ))
    }

    /// Whether the profile lists a fetched row at all.
    fn lists(&self, rules: &ListingRules, info: &CompatModelInfo) -> bool {
        let id = &info.id;
        if rules.drop_id_containing.iter().any(|part| id.to_lowercase().contains(part)) {
            return false;
        }
        if rules.drop_id_pattern.is_some_and(|pattern| JsRegex::new_static(pattern, "i").is_match(id)) {
            return false;
        }
        if rules.servable_only {
            // A row declaring no endpoint is served on Chat Completions by convention.
            let wires = info.endpoints.clone().unwrap_or_else(|| vec![Wire::Chat]);
            let facts = WireFacts { endpoints: Some(&wires), known: true, ..WireFacts::default() };
            let profile = self.codec.profile();
            return route_for(profile, profile.id, id, facts, &Default::default()).is_some();
        }
        true
    }

    /// `listCompatModels` past the fetch: enrichment, then the native limits
    /// and mode restored over what it derived, then the sanitizer.
    fn compat_rows(&self, infos: &[CompatModelInfo], publish_names: bool) -> Vec<ModelRecord> {
        compat_rows_of(&self.lookup, self.codec.profile().id, infos, publish_names)
    }

    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn compat_listing(&self, rules: &ListingRules, decorate: Option<(&[&str], bool)>) -> Result<ListedRoster, ProviderError> {
        let (fetched, key, cause) = match self.roster_items().await {
            Ok((items, key)) => (parse_models(&Value::Array(items)).into_iter().filter(|info| self.lists(rules, info)).collect(), key, None),
            // A rejected key is the caller's to hear; another failure shows the seed roster, which carries that failure.
            Err(error) if decorate.is_some() && error.status != Some(401) => (Vec::new(), self.identity_of(None, None), Some(error)),
            Err(error) => return Err(error),
        };
        let seeded = decorate.is_some_and(|(_, seed)| seed) && fetched.is_empty();
        let mut infos: Vec<CompatModelInfo> = if seeded {
            seed_roster(self.codec.profile().id)
                .into_iter()
                .map(|(id, name)| CompatModelInfo { id: id.to_owned(), display_name: Some(name.to_owned()), ..CompatModelInfo::default() })
                .collect()
        } else {
            fetched
        };
        if rules.lists_seeds {
            let seed_models = self.codec.profile().seed_models;
            for info in &mut infos {
                if let Some(seed) = seed_models.iter().find(|s| s.id == info.id) {
                    info.fill_from(seed);
                }
            }
        }
        // The seed roster is never published, so its names do not reach the enrichment.
        let mut rows = self.compat_rows(&infos, rules.publishes_roster && !seeded);
        if !seeded {
            self.codec.models().replace(infos.clone());
        }
        if let Some((levels, _)) = decorate {
            let names: HashMap<&str, &str> =
                infos.iter().filter_map(|i| Some((i.id.as_str(), js_trim(i.display_name.as_deref()?)))).filter(|(_, n)| !n.is_empty()).collect();
            for row in &mut rows {
                if let Some(name) = names.get(row.id.as_str()) {
                    row.name = Some((*name).to_owned());
                    restate_row(row, "name", Some(json!(name)));
                }
                if row.reasoning_levels.is_empty() {
                    row.reasoning_levels = levels.iter().map(|l| (*l).to_owned()).collect();
                    restate_row(row, "reasoningLevels", Some(json!(row.reasoning_levels)));
                }
                row.reasoning_content_field = Some("reasoning_content".to_owned());
                restate_row(row, "reasoningContentField", Some(json!("reasoning_content")));
            }
        }
        // Rows standing in for a fetch that failed, or the seed for an empty one, are not the provider's statement.
        let provenance = if seeded || cause.is_some() { Provenance::Seed } else { Provenance::Fetched };
        Ok(ListedRoster { rows, provenance, identity: key, cause, rest: None, on_published: None })
    }

    /// Muse Code: the roster alone, enriched, named and given its default ladder.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn roster_listing(
        &self,
        rules: &ListingRules,
        default_levels: &[&str],
    ) -> Result<(Vec<ModelRecord>, mixdog_core_api::domain::provider::RosterIdentity), ProviderError> {
        let provider = self.codec.profile().id;
        let (items, key) = self.roster_items().await?;
        let mut kept = Vec::new();
        let mut native = Vec::new();
        for item in &items {
            let Some(id) = item.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) else { continue };
            let probe = CompatModelInfo { id: id.to_owned(), ..CompatModelInfo::default() };
            if !self.lists(rules, &probe) {
                continue;
            }
            native.push(roster_record(id, item));
            kept.push(item.clone());
        }
        self.codec.models().replace(parse_models(&Value::Array(kept)));
        let named: Vec<Option<String>> = native.iter().map(|r| r.display_name.clone().filter(|n| *n != r.id)).collect();
        let mut rows = self.lookup.enrich_listed(provider, native);
        let levels: Vec<String> = default_levels.iter().map(|l| (*l).to_owned()).collect();
        for (row, discovered) in rows.iter_mut().zip(named) {
            // The discovered name, else the catalog's; a name that is the
            // seed's own label keeps the seed's spelling ("(C)" tier marker).
            let candidate = discovered.or_else(|| row.display_name.clone().filter(|n| *n != row.id)).unwrap_or_default();
            let name = tier_name(&candidate, seed_display_name(provider, &row.id).as_deref());
            // Node's Muse rows carry the label as `name` alone.
            row.display_name = None;
            restate_row(row, "display", None);
            row.name = Some(if name.is_empty() { row.id.clone() } else { name });
            restate_row(row, "name", row.name.clone().map(Value::from));
            if row.picker.reasoning_options.is_empty() && row.supports_reasoning != Some(false) {
                row.picker.reasoning_options = effort_options(&levels);
                restate_row(row, "reasoningOptions", Some(json!(row.picker.reasoning_options)));
            }
            if row.reasoning_levels.is_empty() {
                row.reasoning_levels = row.picker.reasoning_options.iter().find(|o| o.kind == "effort").map(|o| o.values.clone()).unwrap_or_default();
                restate_row(row, "reasoningLevels", Some(json!(row.reasoning_levels)));
            }
        }
        Ok((rows, key))
    }

    /// OpenCode Go: the organization's console config overlaid onto the models.dev catalog. A cold catalog loads while the
    /// console is read; the configured models it enables are listed at once as a partial roster, whose rest (the same config
    /// over the catalog) completes it once the catalog is there. A config that enables none of its own is the catalog's
    /// roster: the load already started is awaited before the listing answers.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn console_listing(&self, url: &str, provider_key: &'static str) -> Result<ListedRoster, ProviderError> {
        let provider = self.codec.profile().id;
        let mut console = std::pin::pin!(self.get_json(url.to_owned(), true));
        let (config, identity) = if self.lookup.models_dev_resident() {
            console.await?
        } else {
            tokio::select! {
                biased;
                () = self.lookup.load_models_dev() => console.await?,
                answer = &mut console => answer?,
            }
        };
        let entry = console_entry(&config, provider_key)?;
        if !self.lookup.models_dev_resident() && !enables_a_model(&entry) {
            self.lookup.load_models_dev().await;
        }
        let (rows, wires, based) = console_roster(provider, &self.lookup, &entry, provider_key)?;
        // The wires are the published roster's: stored where the catalog publishes this answer, never by a listing a later
        // one overtook.
        let whole_wires = |roster_wires: Arc<arc_swap::ArcSwap<HashMap<String, Wire>>>, wires: HashMap<String, Wire>| {
            RosterEffect::new(move || roster_wires.store(Arc::new(wires.clone())))
        };
        if based {
            return Ok(ListedRoster::fetched(rows, identity).with_effect(whole_wires(self.roster_wires.clone(), wires)));
        }
        let (lookup, roster_wires, whole_identity) = (self.lookup.clone(), self.roster_wires.clone(), identity.clone());
        let rest = RosterRest::new(move || {
            let (lookup, roster_wires, entry, identity) = (lookup.clone(), roster_wires.clone(), entry.clone(), whole_identity.clone());
            async move {
                lookup.load_models_dev().await;
                let (rows, wires, true) = console_roster(provider, &lookup, &entry, provider_key).ok()? else { return None };
                Some(ListedRoster::fetched(rows, identity).with_effect(whole_wires(roster_wires, wires)))
            }
        });
        // A kept roster may be shown in place of this one: the wires of its models stay.
        let roster_wires = self.roster_wires.clone();
        let partial_wires = RosterEffect::new(move || {
            let kept: HashMap<String, Wire> = roster_wires.load().iter().map(|(id, wire)| (id.clone(), *wire)).chain(wires.clone()).collect();
            roster_wires.store(Arc::new(kept));
        });
        let mut cause = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
        cause.message = BASE_UNAVAILABLE.to_owned();
        Ok(ListedRoster { rows, provenance: Provenance::Partial, identity, cause: Some(cause), rest: Some(rest), on_published: Some(partial_wires) })
    }
}

/// The console config's entry for the provider.
#[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
fn console_entry(config: &Value, provider_key: &str) -> Result<Map<String, Value>, ProviderError> {
    match config.get("providers").and_then(|p| p.get(provider_key)) {
        Some(Value::Object(entry)) => Ok(entry.clone()),
        _ => Err(catalog_error(
            ErrorKind::InvalidRequest,
            "OpenCode Go isn't set up in your OpenCode organization. Add it in the OpenCode console, then refresh models.".to_owned(),
        )),
    }
}

/// Whether the entry enables a model of its own: its configured models then stand without the models.dev catalog.
fn enables_a_model(entry: &Map<String, Value>) -> bool {
    entry
        .get("models")
        .and_then(Value::as_object)
        .is_some_and(|models| models.values().any(|model| model.as_object().is_some_and(|m| m.get("disabled") != Some(&Value::Bool(true)))))
}

type ConsoleRoster = (Vec<ModelRecord>, HashMap<String, Wire>, bool);

/// The console entry's roster over the models.dev catalog as `lookup` holds it now: its enabled rows, the wires they state,
/// and whether the catalog was there. The provider's own models.dev roster with the entry's models overlaid; a configured
/// model starts from the row its `modelID` (else its key) names in the catalog of the entry's `canonical` (else the
/// provider's own), and rides on its own package, else the entry's, else the one models.dev states for the provider (the
/// one fact a cold catalog cannot give, so none then).
#[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
fn console_roster(provider: &'static str, lookup: &ListingLookup, entry: &Map<String, Value>, provider_key: &str) -> Result<ConsoleRoster, ProviderError> {
    let based = lookup.models_dev_resident();
    let configured = entry.get("models").and_then(Value::as_object).filter(|models| !models.is_empty());
    let own = lookup.models_dev_models(provider_key).unwrap_or_default();
    let entry_package = entry.get("package").and_then(Value::as_str);
    let canonical = entry.get("canonical").and_then(Value::as_str).filter(|key| !key.is_empty());
    let source = match canonical {
        Some(canonical) => lookup.models_dev_models(canonical),
        None => Some(own.clone()),
    };
    let mut merged: Map<String, Value> = own.iter().map(|(id, row)| (id.clone(), config_model_from_models_dev(row))).collect();
    for (id, model) in configured.into_iter().flatten() {
        let Some(overlay) = model.as_object() else { continue };
        let model_id = overlay.get("modelID").and_then(Value::as_str);
        let base = source.as_ref().and_then(|source| model_id.and_then(|m| source.get(m)).or_else(|| source.get(id)));
        let mut row = match merged.get(id) {
            Some(Value::Object(row)) => row.clone(),
            _ => Map::new(),
        };
        if let Some(Value::Object(base)) = base.map(config_model_from_models_dev) {
            row.extend(base);
        }
        merge_console_model(&mut row, overlay, entry_package.is_some());
        merged.insert(id.clone(), Value::Object(row));
    }
    // The entry's own package, else the one of the provider it starts from: its `canonical` where the catalog has that
    // provider, as the reference copies the canonical provider whole (`opencode.ts:268-275`), else its own.
    let inherited = match canonical.filter(|_| source.is_some()) {
        Some(canonical) => lookup.models_dev_package(canonical),
        None => lookup.models_dev_package(provider_key),
    };
    let package = entry_package.map(str::to_owned).or(inherited);
    let mut wires = HashMap::new();
    let mut native = Vec::new();
    for (id, model) in &merged {
        let Some(model) = model.as_object().filter(|m| !id.is_empty() && m.get("disabled") != Some(&Value::Bool(true))) else { continue };
        let (record, wire) = console_record(id, model, package.as_deref());
        if let Some(wire) = wire {
            wires.insert(id.clone(), wire);
        }
        native.push(record);
    }
    if native.is_empty() {
        let message = if based {
            "Your account is connected, but this OpenCode workspace has no available OpenCode Go models. Check its setup in the OpenCode console, then refresh models."
        } else {
            BASE_UNAVAILABLE
        };
        let mut error = catalog_error(if based { ErrorKind::InvalidRequest } else { ErrorKind::Transient }, message.to_owned());
        if based {
            error.code = Some("console_no_models".to_owned());
        }
        return Err(error);
    }
    // The console roster is the lookup's base layer: its labels stay `name` alone, as in the compat rows.
    let names: Vec<Option<String>> = native.iter_mut().map(|r| r.name.take()).collect();
    let mut rows = lookup.enrich_listed(provider, native);
    for (row, name) in rows.iter_mut().zip(names) {
        restate_row(row, "name", name.clone().map(Value::from));
        row.name = name;
        // Node spreads the catalog's facts under the row (`displayName`), never as `display`.
        row.display_name = None;
        restate_row(row, "display", None);
    }
    Ok((rows, wires, based))
}

/// `tierName`: a label naming the seeded model keeps the seed's spelling.
fn tier_name(candidate: &str, seed_name: Option<&str>) -> String {
    let key = |name: &str| {
        let bare = TIER_MARKER.replace_all_with(name, |_| String::new());
        NOT_ALNUM.replace_all_with(&bare.to_lowercase(), |_| String::new())
    };
    match seed_name {
        Some(seed) if !candidate.is_empty() && key(candidate) == key(seed) => seed.to_owned(),
        _ => candidate.to_owned(),
    }
}

fn positive_number(value: Option<&Value>) -> Option<u64> {
    let n = to_number(value?);
    (n.is_finite() && n > 0.0).then_some(n as u64)
}

/// `costFields`: the untiered price (or the first one) in USD per million
/// tokens; a value that is not a finite number is left out.
fn set_costs(record: &mut ModelRecord, cost: Option<&Value>) {
    let list: Vec<&Value> = match cost {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
        None => return,
    };
    let base = list.iter().find(|e| e.is_object() && e.get("tier").is_none_or(|t| !js_truthy(t))).or_else(|| list.iter().find(|e| e.is_object()));
    let Some(base) = base else { return };
    let finite = |value: Option<&Value>| {
        let value = value.filter(|v| !v.is_null() && v.as_str() != Some(""))?;
        let n = to_number(value);
        n.is_finite().then_some(n)
    };
    let cache = base.get("cache");
    record.input_cost_per_m = finite(base.get("input"));
    record.output_cost_per_m = finite(base.get("output"));
    record.cache_read_cost_per_m = finite(cache.and_then(|c| c.get("read")));
    record.cache_write_cost_per_m = finite(cache.and_then(|c| c.get("write")));
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// A models.dev row in the console config's model shape (`configModelFromModelsDev`).
fn config_model_from_models_dev(row: &Value) -> Value {
    let mut model = Map::new();
    if let Some(name) = row.get("name") {
        model.insert("name".into(), name.clone());
    }
    if let Some(npm) = row.get("npm").filter(|v| v.is_string()) {
        model.insert("package".into(), npm.clone());
    }
    if let Some(limit) = row.get("limit") {
        model.insert("limit".into(), limit.clone());
    }
    if let Some(cost) = row.get("cost").and_then(Value::as_object) {
        let pick = |source: &Map<String, Value>, from: &str, to: &str, into: &mut Map<String, Value>| {
            if let Some(v) = source.get(from) {
                into.insert(to.into(), v.clone());
            }
        };
        let mut out = Map::new();
        pick(cost, "input", "input", &mut out);
        pick(cost, "output", "output", &mut out);
        let mut cache = Map::new();
        pick(cost, "cache_read", "read", &mut cache);
        pick(cost, "cache_write", "write", &mut cache);
        out.insert("cache".into(), Value::Object(cache));
        model.insert("cost".into(), Value::Object(out));
    }
    if let Some(reasoning) = row.get("reasoning").and_then(Value::as_bool) {
        let effort = row
            .get("reasoning_options")
            .and_then(Value::as_array)
            .and_then(|options| options.iter().find(|o| o.get("type").and_then(Value::as_str) == Some("effort")))
            .and_then(|o| o.get("values"));
        let mut supported = Map::new();
        supported.insert("supported".into(), Value::Bool(reasoning));
        if let Some(effort) = effort {
            supported.insert("effort".into(), effort.clone());
        }
        model.insert("capabilities".into(), json!({ "reasoning": supported }));
    }
    Value::Object(model)
}

/// Applies one console model entry over a models.dev base model in config shape.
fn merge_console_model(base: &mut Map<String, Value>, overlay: &Map<String, Value>, provider_sets_package: bool) {
    if provider_sets_package && !overlay.contains_key("package") {
        base.shift_remove("package");
    }
    for (key, value) in overlay {
        match (key.as_str(), base.get_mut(key), value) {
            ("limit", Some(Value::Object(base_obj)), Value::Object(over_obj)) => {
                for (k, v) in over_obj {
                    base_obj.insert(k.clone(), v.clone());
                }
            }
            ("capabilities", Some(Value::Object(base_obj)), Value::Object(over_obj)) => {
                for (k, v) in over_obj {
                    match (base_obj.get_mut(k), v) {
                        (Some(Value::Object(base_cap)), Value::Object(over_cap)) => {
                            for (ck, cv) in over_cap {
                                base_cap.insert(ck.clone(), cv.clone());
                            }
                        }
                        _ => {
                            base_obj.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

/// `catalogRow`: the listed row and the wire the config states for the model; a model with no package of its own or of
/// its provider states none, and the route's own rules decide its wire.
fn console_record(id: &str, model: &Map<String, Value>, provider_package: Option<&str>) -> (ModelRecord, Option<Wire>) {
    let mut record = ModelRecord::new(id);
    let name = model.get("name").and_then(Value::as_str).map(js_trim).filter(|n| !n.is_empty()).unwrap_or(id);
    record.name = Some(name.to_owned());
    let package = model.get("package").and_then(Value::as_str).or(provider_package);
    let limit = model.get("limit");
    record.context_window = positive_number(limit.and_then(|l| l.get("context")));
    record.max_output_tokens = positive_number(limit.and_then(|l| l.get("output")));
    set_costs(&mut record, model.get("cost"));
    let reasoning = model.get("capabilities").and_then(|c| c.get("reasoning"));
    if let Some(supported) = reasoning.and_then(|r| r.get("supported")).and_then(Value::as_bool) {
        record.supports_reasoning = Some(supported);
        let levels: Vec<String> = match reasoning.and_then(|r| r.get("effort")).and_then(Value::as_array) {
            Some(effort) if supported => effort.iter().filter_map(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned).collect(),
            _ => Vec::new(),
        };
        if !levels.is_empty() {
            record.efforts_stated = true;
            record.picker.reasoning_options = effort_options(&levels);
            record.reasoning_levels = levels;
        }
    }
    (record, wire_of_package(package))
}

impl CompatAdapter {
    /// One listing: its rows, whether the provider stated them whole, why not, and the route identity.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn list_keyed(&self) -> Result<ListedRoster, ProviderError> {
        let rules = self.codec.profile().listing;
        let listed = match rules.shape {
            ListingShape::Compat => self.compat_listing(&rules, None).await?,
            ListingShape::Decorated { default_levels, seed_when_empty } => self.compat_listing(&rules, Some((default_levels, seed_when_empty))).await?,
            ListingShape::Roster { default_levels } => {
                let (rows, key) = self.roster_listing(&rules, default_levels).await?;
                ListedRoster::fetched(rows, key)
            }
            ListingShape::ConsoleConfig { url, provider_key } => self.console_listing(url, provider_key).await?,
        };
        Ok(listed)
    }

    /// The roster of the account whose key is `key` listed from this base URL.
    fn identity_of(&self, key: Option<&str>, base: Option<&str>) -> mixdog_core_api::domain::provider::RosterIdentity {
        mixdog_core_api::domain::provider::RosterIdentity {
            account: key.filter(|key| !key.is_empty()).map(|key| crate::catalog::account_fingerprint(&[key])),
            endpoint: Some(base.unwrap_or_else(|| self.codec.base_url()).trim_end_matches('/').to_owned()),
            client_version: None,
        }
    }
}

#[async_trait]
impl ModelListing for CompatAdapter {
    /// One listing with no catalog to publish it: its caller is the one it is shown to, so the adapter takes its state on
    /// here. `provider._enrichedModels = enriched`: the rows of a whole listing the provider stated; the seed roster and a
    /// partial one never replace the rows a discovery left.
    async fn list_models(&self) -> Result<Vec<ModelRecord>, ProviderError> {
        let listed = self.list_keyed().await?;
        if listed.provenance == Provenance::Fetched {
            self.show_roster(&listed.rows);
        }
        if let Some(effect) = &listed.on_published {
            effect.run();
        }
        Ok(listed.rows)
    }

    /// The listing as the catalog takes it: computed only, with the adapter's state for it in
    /// [`ListedRoster::on_published`] and [`ModelListing::show_roster`], taken on where the catalog publishes it.
    async fn list_roster(&self) -> Result<ListedRoster, ProviderError> {
        self.list_keyed().await
    }

    async fn roster_identity(&self) -> mixdog_core_api::domain::provider::RosterIdentity {
        if let Some(source) = &self.key
            && let Ok((key, base)) = source.routed_key(false).await
        {
            return self.identity_of(Some(&key), base.as_deref());
        }
        self.identity_of(None, None)
    }

    fn show_roster(&self, rows: &[ModelRecord]) {
        let provider = self.codec.profile().id.into();
        self.rows.replace(rows.iter().map(|row| std::sync::Arc::new(crate::catalog::stored_row(&provider, row.clone()))).collect());
    }
}
impl crate::catalog::CachedModelInfo for CompatAdapter {
    fn cached_row(&self, model: &str) -> Option<std::sync::Arc<Value>> {
        self.rows.find(model)
    }
}
