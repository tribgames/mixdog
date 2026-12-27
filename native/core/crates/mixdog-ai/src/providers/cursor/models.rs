//! Cursor model catalog (`AvailableModels` with model parameters) and the
//! selection of a request's variant from the model's declared parameters.
//!
//! Variant naming comes from the server's parameter definitions and variant
//! rows; only a model the server describes by neither is read for effort and
//! speed suffixes (`variants`). An id the catalog does not describe is sent
//! as it is.

use std::collections::HashMap;

use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_js::js_trim;
use serde_json::Map;
use serde_json::Value;

use super::request::ModelSelection;
use super::variants;
use crate::providers::connect::pb::PbError;
use crate::providers::connect::pb::Reader;
use crate::providers::connect::pb::Writer;

pub const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;

pub fn is_auto_model_id(id: &str) -> bool {
    matches!(js_trim(id).to_lowercase().as_str(), "auto" | "default")
}

/// `auto` and `default` are one model.
pub fn canonical_model_id(id: &str) -> String {
    let id = js_trim(id);
    if is_auto_model_id(id) { "auto".to_owned() } else { id.to_owned() }
}

pub fn is_effort_parameter_id(id: &str) -> bool {
    let key = js_trim(id).to_lowercase();
    key == "effort" || key == "reasoning" || key.ends_with("_effort") || key.ends_with("-effort")
}

/// A parameter value as compared and sent: lowercase and trimmed; the effort
/// parameter's `extra-high` is `xhigh`.
pub fn normalize_parameter_value(id: &str, value: &str) -> String {
    let text = js_trim(value).to_lowercase();
    if is_effort_parameter_id(id) && text == "extra-high" { "xhigh".to_owned() } else { text }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterValue {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterDefinition {
    pub id: String,
    pub name: String,
    pub boolean: bool,
    pub values: Vec<ParameterValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    /// Parameter id to value, in the server's order.
    pub parameters: Vec<(String, String)>,
    pub max_mode: bool,
    pub default_max: bool,
    pub default_non_max: bool,
    pub legacy_slug: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CursorModel {
    pub id: String,
    pub name: String,
    pub description: String,
    pub context_window: u64,
    pub max_context_window: u64,
    pub supports_max_mode: bool,
    pub supports_non_max_mode: bool,
    pub supports_vision: bool,
    pub vision_known: bool,
    pub supports_reasoning: bool,
    pub definitions: Vec<ParameterDefinition>,
    pub variants: Vec<Variant>,
    pub aliases: Vec<String>,
}

impl CursorModel {
    pub fn effort_definition(&self) -> Option<&ParameterDefinition> {
        self.definitions.iter().find(|d| is_effort_parameter_id(&d.id))
    }

    /// The efforts the model offers, normalized.
    pub fn efforts(&self) -> Vec<String> {
        self.effort_definition().map(|d| d.values.iter().map(|v| normalize_parameter_value(&d.id, &v.value)).collect()).unwrap_or_default()
    }

    pub fn fast_capable(&self) -> bool {
        self.definitions.iter().any(|d| d.id == "fast")
    }

    /// Whether the server describes the model by parameters or modes; a model
    /// it describes by neither is listed as the plain row it is.
    pub fn is_parameterized(&self) -> bool {
        !self.definitions.is_empty() || self.supports_max_mode || self.supports_non_max_mode || self.max_context_window > 0
    }
}

// Wire

/// `AvailableModelsRequest`: long-context models, with model parameters.
pub fn available_models_request() -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(2, 1);
    w.varint(5, 1);
    w.varint(6, 0);
    w.varint(7, 0);
    w.varint(8, 0);
    w.finish()
}

fn decode_definition(bytes: &[u8]) -> Result<ParameterDefinition, PbError> {
    let mut out = ParameterDefinition { id: String::new(), name: String::new(), boolean: false, values: Vec::new() };
    // Boolean values come before enum values, whatever order the lists arrive in.
    let (mut booleans, mut enums) = (Vec::new(), Vec::new());
    let mut boolean_listed = false;
    let mut r = Reader::new(bytes);
    while let Some((n, v)) = r.next_field()? {
        match n {
            1 => out.id = js_trim(&v.text()).to_owned(),
            2 => out.name = js_trim(&v.text()).to_owned(),
            4 => {
                let mut t = Reader::new(v.bytes());
                while let Some((kind, list)) = t.next_field()? {
                    // 1 boolean, 2 enum: each a list of values.
                    let (blocked_field, is_bool) = match kind {
                        1 => (6, true),
                        2 => (4, false),
                        _ => continue,
                    };
                    let mut values = Reader::new(list.bytes());
                    while let Some((m, value)) = values.next_field()? {
                        if m != 1 {
                            continue;
                        }
                        // A blocked boolean value still makes the parameter a boolean.
                        boolean_listed |= is_bool;
                        let (mut raw, mut label, mut blocked) = (String::new(), String::new(), false);
                        let mut f = Reader::new(value.bytes());
                        while let Some((k, x)) = f.next_field()? {
                            match k {
                                1 => raw = x.text(),
                                2 => label = x.text(),
                                k if k == blocked_field => blocked = x.as_bool(),
                                _ => {}
                            }
                        }
                        if !blocked && !js_trim(&raw).is_empty() {
                            (if is_bool { &mut booleans } else { &mut enums }).push((raw, label));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out.boolean = boolean_listed;
    out.values = booleans
        .into_iter()
        .chain(enums)
        .map(|(value, label)| {
            let label = match (label.is_empty(), boolean_listed, value.as_str()) {
                (false, ..) => label,
                (true, true, "true") => "On".to_owned(),
                (true, true, "false") => "Off".to_owned(),
                _ => value.clone(),
            };
            ParameterValue { value, label }
        })
        .collect();
    Ok(out)
}

fn decode_variant(bytes: &[u8]) -> Result<Variant, PbError> {
    let mut out = Variant { parameters: Vec::new(), max_mode: false, default_max: false, default_non_max: false, legacy_slug: String::new() };
    let mut r = Reader::new(bytes);
    while let Some((n, v)) = r.next_field()? {
        match n {
            1 => {
                let (mut id, mut value) = (String::new(), String::new());
                let mut f = Reader::new(v.bytes());
                while let Some((k, x)) = f.next_field()? {
                    match k {
                        1 => id = js_trim(&x.text()).to_owned(),
                        2 => value = x.text(),
                        _ => {}
                    }
                }
                if !id.is_empty() {
                    out.parameters.push((id, value));
                }
            }
            3 => out.max_mode = v.as_bool(),
            4 => out.default_max = v.as_bool(),
            5 => out.default_non_max = v.as_bool(),
            11 => out.legacy_slug = js_trim(&v.text()).to_owned(),
            _ => {}
        }
    }
    Ok(out)
}

/// Rows of an `AvailableModelsResponse`; empty unless the response states
/// that it uses model parameters.
pub fn decode_available_models(bytes: &[u8]) -> Result<Vec<CursorModel>, PbError> {
    let mut raw: Vec<&[u8]> = Vec::new();
    let mut uses_parameters = false;
    let mut r = Reader::new(bytes);
    while let Some((n, v)) = r.next_field()? {
        match n {
            2 => raw.push(v.bytes()),
            11 => uses_parameters = v.as_bool(),
            _ => {}
        }
    }
    if !uses_parameters {
        return Ok(Vec::new());
    }
    // Rows keep the order of their first appearance; a richer duplicate
    // replaces the row in place.
    let mut models: Vec<CursorModel> = Vec::new();
    let mut position: HashMap<String, usize> = HashMap::new();
    for model_bytes in raw {
        let Some(next) = decode_model(model_bytes)? else { continue };
        let id = next.id.clone();
        let rank = |m: &CursorModel| {
            usize::from(!m.definitions.is_empty()) * 2 + usize::from(m.supports_max_mode || m.supports_non_max_mode || m.max_context_window > 0)
        };
        match position.get(&id) {
            Some(&at) if rank(&next) >= rank(&models[at]) => models[at] = next,
            Some(_) => {}
            None => {
                position.insert(id, models.len());
                models.push(next);
            }
        }
    }
    with_auto_first(&mut models);
    Ok(models)
}

/// One `AvailableModel` row; `None` for a hidden row or one without an id.
fn decode_model(model_bytes: &[u8]) -> Result<Option<CursorModel>, PbError> {
    let mut name = String::new();
    let mut server_name = String::new();
    let (mut display, mut short, mut tagline) = (String::new(), String::new(), String::new());
    let mut tooltip = (String::new(), String::new(), String::new());
    let (mut ctx, mut auto_ctx, mut ctx_max, mut auto_ctx_max) = (0u64, 0u64, 0u64, 0u64);
    let (mut max_mode, mut non_max, mut thinking, mut hidden) = (false, false, false, false);
    let mut images: Option<bool> = None;
    let mut definitions = Vec::new();
    let mut variants = Vec::new();
    let mut aliases = Vec::new();
    let mut f = Reader::new(model_bytes);
    while let Some((n, v)) = f.next_field()? {
        match n {
            1 => name = v.text(),
            8 => {
                let mut t = Reader::new(v.bytes());
                while let Some((k, x)) = t.next_field()? {
                    match k {
                        1 => tooltip.0 = x.text(),
                        2 => tooltip.1 = x.text(),
                        7 => tooltip.2 = x.text(),
                        _ => {}
                    }
                }
            }
            9 => thinking = v.as_bool(),
            10 => images = Some(v.as_bool()),
            12 => auto_ctx = v.as_u64(),
            13 => auto_ctx_max = v.as_u64(),
            14 => max_mode = v.as_bool(),
            15 => ctx = v.as_u64(),
            16 => ctx_max = v.as_u64(),
            17 => display = v.text(),
            18 => server_name = v.text(),
            19 => non_max = v.as_bool(),
            24 => short = v.text(),
            29 => definitions.push(decode_definition(v.bytes())?),
            30 => variants.push(decode_variant(v.bytes())?),
            35 => hidden = v.as_bool(),
            36 | 37 => aliases.push(js_trim(&v.text()).to_owned()),
            39 => tagline = v.text(),
            _ => {}
        }
    }
    let raw_id = js_trim(if name.is_empty() { &server_name } else { &name }).to_owned();
    if raw_id.is_empty() || hidden {
        return Ok(None);
    }
    let id = canonical_model_id(&raw_id);
    definitions.retain(|d: &ParameterDefinition| !d.id.is_empty() && !d.values.is_empty());
    aliases.extend(variants.iter().filter(|v| !v.legacy_slug.is_empty()).map(|v| v.legacy_slug.clone()));
    if raw_id != id {
        aliases.push(raw_id.clone());
    }
    let mut seen = std::collections::BTreeSet::new();
    aliases.retain(|a| !a.is_empty() && *a != id && seen.insert(a.clone()));
    let next = CursorModel {
        name: if is_auto_model_id(&raw_id) {
            "Auto".to_owned()
        } else if !display.is_empty() {
            display
        } else if !short.is_empty() {
            short
        } else {
            id.clone()
        },
        description: [tagline, tooltip.2, tooltip.1].into_iter().find(|s| !s.is_empty()).unwrap_or_default(),
        context_window: [ctx, auto_ctx].into_iter().find(|n| *n > 0).unwrap_or(0),
        max_context_window: [ctx_max, auto_ctx_max].into_iter().find(|n| *n > 0).unwrap_or(0),
        supports_max_mode: max_mode,
        supports_non_max_mode: non_max,
        supports_vision: images.unwrap_or(false),
        vision_known: images.is_some() && !is_auto_model_id(&raw_id),
        supports_reasoning: thinking || definitions.iter().any(|d| is_effort_parameter_id(&d.id)),
        definitions,
        variants,
        aliases,
        id,
    };
    Ok(Some(next))
}

fn plain_model(id: &str, name: &str, context_window: u64, reasoning: bool) -> CursorModel {
    CursorModel {
        id: id.to_owned(),
        name: name.to_owned(),
        description: String::new(),
        context_window,
        max_context_window: 0,
        supports_max_mode: false,
        supports_non_max_mode: false,
        supports_vision: false,
        vision_known: false,
        supports_reasoning: reasoning,
        definitions: Vec::new(),
        variants: Vec::new(),
        aliases: Vec::new(),
    }
}

/// Auto is always listed, first: a fixed entry when the server lists none
/// (`withCanonicalAutoModels`), so a saved `auto` route keeps resolving.
fn with_auto_first(models: &mut Vec<CursorModel>) {
    // An empty catalog stays empty: it is the sign that discovery failed.
    if !models.is_empty() && !models.iter().any(|m| m.id == "auto") {
        models.insert(0, plain_model("auto", "Auto", DEFAULT_CONTEXT_WINDOW, false));
    }
}

/// Rows of a legacy `GetUsableModelsResponse` (`normalizeModels`): plain rows by id, no windows.
pub fn decode_usable_models(bytes: &[u8]) -> Result<Vec<CursorModel>, PbError> {
    let mut models: Vec<CursorModel> = Vec::new();
    let mut r = Reader::new(bytes);
    while let Some((n, v)) = r.next_field()? {
        if n != 1 {
            continue;
        }
        let (mut raw_id, mut thinking) = (String::new(), false);
        let (mut display_id, mut display, mut short) = (String::new(), String::new(), String::new());
        let mut aliases: Vec<String> = Vec::new();
        let mut f = Reader::new(v.bytes());
        while let Some((k, x)) = f.next_field()? {
            match k {
                1 => raw_id = js_trim(&x.text()).to_owned(),
                2 => thinking = true,
                3 => display_id = x.text(),
                4 => display = x.text(),
                5 => short = x.text(),
                6 => aliases.push(x.text()),
                _ => {}
            }
        }
        if raw_id.is_empty() {
            continue;
        }
        let id = canonical_model_id(&raw_id);
        let name =
            [display, short, display_id, aliases.into_iter().next().unwrap_or_default()].into_iter().find(|s| !s.is_empty()).unwrap_or_else(|| id.clone());
        let name = if is_auto_model_id(&raw_id) { "Auto".to_owned() } else { name };
        let row = plain_model(&id, &name, 0, thinking);
        match models.iter().position(|m| m.id == id) {
            Some(at) => models[at] = row,
            None => models.push(row),
        }
    }
    models.sort_by(|a, b| a.id.to_lowercase().cmp(&b.id.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
    with_auto_first(&mut models);
    Ok(models)
}

/// The static list answered when Cursor's catalog could not be read (`FALLBACK_MODELS`); never cached.
pub fn fallback_models() -> Vec<CursorModel> {
    let mut models: Vec<CursorModel> = [
        ("composer-2.5", "Composer 2.5", false, 200_000),
        ("claude-fable-5-1-high", "Claude Fable 5.1", true, 200_000),
        ("claude-opus-5-high", "Claude Opus 5", true, 200_000),
        ("claude-sonnet-5-medium", "Claude Sonnet 5", true, 200_000),
        ("gpt-5.6-sol-medium", "GPT-5.6 Sol", true, 272_000),
        ("gemini-3.8-flash-high", "Gemini 3.8 Flash", true, 1_000_000),
        ("grok-4.6-high", "Grok 4.6", true, 128_000),
    ]
    .into_iter()
    .map(|(id, name, reasoning, window)| plain_model(id, name, window, reasoning))
    .collect();
    with_auto_first(&mut models);
    models
}

// Selection

/// What a request asks of the model's parameters.
#[derive(Debug, Clone, Default)]
pub struct ParameterAsk<'a> {
    pub effort: Option<&'a str>,
    pub fast: bool,
    /// Explicit values by parameter id (the route's saved choices).
    pub route: Option<&'a Map<String, Value>>,
    pub selected_context_window: Option<u64>,
}

pub(super) fn invalid(message: String) -> ProviderError {
    let mut error = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
    error.message = message;
    error
}

fn set(parameters: &mut Vec<(String, String)>, id: &str, value: String) {
    match parameters.iter_mut().find(|(k, _)| k == id) {
        Some(slot) => slot.1 = value,
        None => parameters.push((id.to_owned(), value)),
    }
}

/// The wire selection for a parameterized model.
pub fn select_variant(model: &CursorModel, ask: &ParameterAsk<'_>) -> Result<ModelSelection, ProviderError> {
    let max_mode = model.supports_max_mode && (!model.supports_non_max_mode || ask.selected_context_window.unwrap_or(0) > model.context_window);
    let mode_variants: Vec<&Variant> = model.variants.iter().filter(|v| v.max_mode == max_mode).collect();
    let available: Vec<&Variant> = if mode_variants.is_empty() { model.variants.iter().collect() } else { mode_variants };
    let default_variant = available.iter().find(|v| if max_mode { v.default_max } else { v.default_non_max }).or_else(|| available.first()).copied();
    let mut parameters: Vec<(String, String)> = default_variant.map(|v| v.parameters.clone()).unwrap_or_default();
    let default_context = parameters.iter().find(|(k, _)| k == "context").map(|(_, v)| v.clone());
    let route = ask.route.cloned().unwrap_or_default();
    for definition in &model.definitions {
        if let Some(value) = route.get(&definition.id) {
            let text = match value {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            set(&mut parameters, &definition.id, text);
        }
    }
    if let (Some(effort_def), Some(effort)) = (model.effort_definition(), ask.effort) {
        let wanted = normalize_parameter_value(&effort_def.id, effort);
        let option = effort_def
            .values
            .iter()
            .find(|c| normalize_parameter_value(&effort_def.id, &c.value) == wanted)
            .ok_or_else(|| invalid(format!("Cursor model {} does not offer {wanted} effort", model.id)))?;
        set(&mut parameters, &effort_def.id, option.value.clone());
    }
    if model.fast_capable() {
        set(&mut parameters, "fast", if ask.fast { "true" } else { "false" }.to_owned());
    }
    let matches = |parameters: &[(String, String)]| {
        available
            .iter()
            .any(|variant| parameters.iter().all(|(id, value)| variant.parameters.iter().find(|(k, _)| k == id).map_or("", |(_, v)| v.as_str()) == value))
    };
    let mut ok = matches(&parameters);
    // A persisted context can exist in this mode but conflict with the
    // requested effort/fast/other options: retry with the mode's default
    // context, keeping every other choice.
    if !ok && route.contains_key("context") {
        match &default_context {
            Some(context) => set(&mut parameters, "context", context.clone()),
            None => parameters.retain(|(k, _)| k != "context"),
        }
        ok = matches(&parameters);
    }
    if !ok && !available.is_empty() {
        return Err(invalid(format!("Cursor model {} does not offer the selected parameter combination", model.id)));
    }
    Ok(ModelSelection { model_id: model.id.clone(), parameters, max_mode, pricing_model: None })
}

/// The selection for `requested` (`_resolveCursorModel`): the variant of a
/// parameterized model; an alias or an id the catalog lists as it is, unless
/// the request asks for an effort or speed; else one of the id-named variants
/// sharing its base. An id the catalog does not describe is sent as it is.
pub fn resolve_selection(catalog: &[CursorModel], requested: &str, ask: &ParameterAsk<'_>) -> Result<ModelSelection, ProviderError> {
    let mut selection = resolve_variant(catalog, requested, ask)?;
    selection.pricing_model = pricing_model(catalog, requested);
    let billed = selection.pricing_model.as_deref().unwrap_or(&selection.model_id);
    if let Some(mode) = crate::catalog::cursor_context_price(billed, chosen_window(catalog, &selection)) {
        selection.pricing_model = Some(mode);
    }
    Ok(selection)
}

/// The context window `selection` asks for: its `context` parameter, else what Max mode gives the model; 0 when it asks for none.
fn chosen_window(catalog: &[CursorModel], selection: &ModelSelection) -> u64 {
    match selection.parameters.iter().find(|(id, _)| id == "context") {
        Some((_, value)) => super::listing::context_window_of(value),
        None => catalog.iter().find(|m| selection.max_mode && m.id == selection.model_id).map_or(0, |m| m.max_context_window),
    }
}

/// Whether `selection` asks for Fast: by its parameter, or by the id of a variant.
pub fn asks_fast(selection: &ModelSelection) -> bool {
    selection.parameters.iter().any(|(id, value)| id == "fast" && value == "true") || variants::parse_variant_id(&selection.model_id).fast
}

/// `selection` under the id the listing gave its variant, when the selection names a parameterized model by its
/// parameters and the listing gave that variant an id of its own. It bills as the model it is a variant of.
pub fn listed_selection(catalog: &[CursorModel], selection: &ModelSelection) -> Option<ModelSelection> {
    let model = catalog.iter().find(|m| m.id == selection.model_id && m.is_parameterized())?;
    let same = |variant: &&Variant| {
        variant.max_mode == selection.max_mode
            && selection.parameters.iter().all(|(id, value)| variant.parameters.iter().find(|(k, _)| k == id).map_or("", |(_, v)| v.as_str()) == value)
    };
    let variant = model.variants.iter().filter(|v| !v.legacy_slug.is_empty() && v.legacy_slug != model.id).find(same)?;
    Some(ModelSelection {
        model_id: variant.legacy_slug.clone(),
        parameters: Vec::new(),
        max_mode: selection.max_mode,
        pricing_model: selection.pricing_model.clone().or_else(|| Some(model.id.clone())),
    })
}

/// A pinned raw variant (`<base>-<effort>`, `-fast`) bills as its catalog
/// model; the Fast part is carried by the request's tier, not the id.
fn pricing_model(catalog: &[CursorModel], model: &str) -> Option<String> {
    let pinned = variants::parse_variant_id(&canonical_model_id(js_trim(model)));
    (pinned.base_id != pinned.id && variants::slug_groups(catalog).iter().any(|g| g.base_id == pinned.base_id)).then_some(pinned.base_id)
}

fn resolve_variant(catalog: &[CursorModel], requested: &str, ask: &ParameterAsk<'_>) -> Result<ModelSelection, ProviderError> {
    let requested = canonical_model_id(if requested.trim().is_empty() { "auto" } else { requested });
    if let Some(model) = catalog.iter().find(|m| m.id == requested && m.is_parameterized()) {
        return select_variant(model, ask);
    }
    let as_it_is = |model_id: String| ModelSelection { model_id, parameters: Vec::new(), max_mode: false, pricing_model: None };
    // A legacy or alternate id stays an exact route: folding it into the
    // parameterized model would change a persisted route's context default.
    if catalog.iter().any(|m| m.is_parameterized() && m.aliases.contains(&requested)) {
        return Ok(as_it_is(requested));
    }
    let parsed = variants::parse_variant_id(&requested);
    let groups = variants::slug_groups(catalog);
    let Some(group) = groups.iter().find(|g| g.base_id == parsed.base_id) else {
        return Ok(as_it_is(requested));
    };
    let canonical = requested == parsed.base_id || requested == "auto";
    let effort = ask.effort.filter(|e| !e.is_empty());
    let listed = catalog.iter().any(|m| m.id == requested);
    if listed && !canonical && effort.is_none() && !ask.fast {
        return Ok(as_it_is(requested));
    }
    let wanted = effort.or(if canonical { None } else { parsed.effort.as_deref() });
    let selected = variants::select_variant(group, wanted, ask.fast)?;
    Ok(as_it_is(selected.map_or(requested, |v| v.parsed.id.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(id: &str, values: &[&str]) -> ParameterDefinition {
        ParameterDefinition {
            id: id.to_owned(),
            name: id.to_owned(),
            boolean: id == "fast",
            values: values.iter().map(|v| ParameterValue { value: (*v).to_owned(), label: (*v).to_owned() }).collect(),
        }
    }

    fn variant(params: &[(&str, &str)], default: bool) -> Variant {
        Variant {
            parameters: params.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect(),
            max_mode: false,
            default_max: false,
            default_non_max: default,
            legacy_slug: String::new(),
        }
    }

    fn model() -> CursorModel {
        CursorModel {
            id: "m".into(),
            name: "M".into(),
            description: String::new(),
            context_window: 200_000,
            max_context_window: 0,
            supports_max_mode: false,
            supports_non_max_mode: true,
            supports_vision: false,
            vision_known: false,
            supports_reasoning: true,
            definitions: vec![def("effort", &["low", "high"]), def("fast", &["true", "false"])],
            variants: vec![
                variant(&[("effort", "low"), ("fast", "false")], true),
                variant(&[("effort", "high"), ("fast", "false")], false),
                variant(&[("effort", "high"), ("fast", "true")], false),
            ],
            aliases: Vec::new(),
        }
    }

    #[test]
    fn default_variant_and_effort_choice() {
        let m = model();
        let s = select_variant(&m, &ParameterAsk::default()).unwrap();
        assert_eq!(s.parameters, [("effort".into(), "low".into()), ("fast".into(), "false".into())]);
        assert!(!asks_fast(&s));
        let s = select_variant(&m, &ParameterAsk { effort: Some("HIGH"), fast: true, ..Default::default() }).unwrap();
        assert_eq!(s.parameters, [("effort".into(), "high".into()), ("fast".into(), "true".into())]);
        assert!(asks_fast(&s));
    }

    #[test]
    fn unoffered_effort_or_combination_is_rejected() {
        let m = model();
        let e = select_variant(&m, &ParameterAsk { effort: Some("max"), ..Default::default() }).unwrap_err();
        assert_eq!(e.message, "Cursor model m does not offer max effort");
        let e = select_variant(&m, &ParameterAsk { effort: Some("low"), fast: true, ..Default::default() }).unwrap_err();
        assert!(e.message.contains("selected parameter combination"));
    }

    #[test]
    fn a_chosen_context_bills_as_its_mode() {
        let sizes = |size: &str| variant(&[("context", size)], size == "256k");
        let grok = CursorModel {
            id: "grok-4.7".into(),
            definitions: vec![def("context", &["256k", "500k"])],
            variants: vec![sizes("256k"), sizes("500k")],
            ..model()
        };
        for (size, billed) in [("256k", None), ("500k", Some("grok-4.7-500k"))] {
            let route = serde_json::json!({ "context": size });
            let ask = ParameterAsk { route: route.as_object(), ..Default::default() };
            assert_eq!(resolve_selection(std::slice::from_ref(&grok), "grok-4.7", &ask).unwrap().pricing_model.as_deref(), billed);
        }
    }

    #[test]
    fn unknown_model_is_sent_as_it_is() {
        let s = resolve_selection(&[], "composer-x", &ParameterAsk::default()).unwrap();
        assert_eq!((s.model_id.as_str(), s.parameters.len()), ("composer-x", 0));
        assert_eq!(resolve_selection(&[], "default", &ParameterAsk::default()).unwrap().model_id, "auto");
    }

    #[test]
    fn decode_model_leaves_vision_unknown_when_supports_images_is_omitted() {
        let encode_model = |id: &str, supports_images: Option<bool>| {
            let mut m = Writer::new();
            m.string(1, id);
            if let Some(flag) = supports_images {
                m.varint(10, u64::from(flag));
            }
            m
        };
        let mut resp = Writer::new();
        resp.varint(11, 1);
        for (id, flag) in
            [("grok-4", None), ("composer-2.5", None), ("kimi-k3", None), ("text-only", Some(false)), ("vision-explicit", Some(true)), ("default", Some(false))]
        {
            resp.message(2, encode_model(id, flag));
        }

        let models = decode_available_models(&resp.finish()).unwrap();
        let by_id = |id: &str| models.iter().find(|m| m.id == id).unwrap();

        for omitted in ["grok-4", "composer-2.5", "kimi-k3"] {
            let m = by_id(omitted);
            assert!(!m.supports_vision, "{omitted}");
            assert!(!m.vision_known, "{omitted}: omitted field 10 must leave vision_known = false");
        }
        let text_only = by_id("text-only");
        assert!(!text_only.supports_vision);
        assert!(text_only.vision_known);

        let explicit = by_id("vision-explicit");
        assert!(explicit.supports_vision);
        assert!(explicit.vision_known);

        let auto = by_id("auto");
        assert!(!auto.vision_known);
    }
}
