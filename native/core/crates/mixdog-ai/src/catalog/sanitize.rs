//! The model-list sanitizer (`sanitizeModelList`, `model-list-sanitize.mjs`):
//! narrows a provider's listed rows to current, chat-capable, coding-relevant
//! models and collapses dated snapshots. Conservative: a row whose family or
//! mode is unknown is kept. Output is a filtered subset of the input rows, in
//! order.
//!
//! The staleness and coding-fit passes read the projected models.dev document
//! ([`super::ModelsDev::projected`], what Node keeps in `modelsDevSource.cache`);
//! `None` is a cold catalog, which skips staleness and leaves the id-only
//! coding-fit fallback.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::LazyLock;

use mixdog_js::js_trim;
use regex::Regex;
use serde_json::Value;

use super::lookup::models_dev_provider_id;
use mixdog_core_api::domain::provider::ModelRecord;

/// JS `\s`.
const WS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// The string a pattern tests (ids are lowercased first, which is what makes
/// the JS `i` flag unnecessary), with JS `\b` and `\d` spelled ASCII.
fn rx(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static pattern")
}

static CODING_UNFIT_ID: LazyLock<Regex> = LazyLock::new(|| rx(r"-search(-preview)?((?-u:\b)|-|$)|-(audio|realtime)-preview"));

static NON_CHAT: LazyLock<Regex> = LazyLock::new(|| {
    let words = [
        "embed",
        "embedding",
        "embeddings",
        "tts",
        "stt",
        "whisper",
        "audio",
        "speech",
        "voice",
        "image",
        "images",
        "video",
        "videos",
        "moderation",
        "moderations",
        "rerank",
        "reranker",
        "similarity",
        r"dall[-_]?e",
        "sora",
        "imagen",
        "imagine",
        "veo",
        "kling",
        "runway",
        "realtime",
        "live",
        "transcribe",
        "transcription",
        "diarize",
        "guard",
        "safety",
        "classifier",
        "robotics",
        r"computer[-_]?use",
    ]
    .join("|");
    rx(&format!(r"(^|[-_/{WS}])({words})([-_/{WS}]|$)"))
});

static NON_LLM_IDS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^tts((?-u:\b)|-)",
        r"^whisper((?-u:\b)|-)",
        r"^dall[-_]?e((?-u:\b)|-)",
        r"^(text-)?embedding",
        r"^text-embedding-ada",
        r"^text-moderation((?-u:\b)|-)",
        r"^omni-moderation((?-u:\b)|-)",
        r"^gpt-image((?-u:\b)|-)",
        r"^chatgpt-image((?-u:\b)|-)",
        r"^gpt-(4o|4o-mini|realtime|audio)?-?(tts|transcribe)((?-u:\b)|-)",
        r"^gpt-audio((?-u:\b)|-)",
        r"^gpt-realtime((?-u:\b)|-)",
        r"-tts((?-u:\b)|-)",
        r"(^|-)robotics((?-u:\b)|-)",
        r"computer[-_]?use",
        r"native[-_]?audio",
        r"-customtools((?-u:\b)|-|$)",
        r"^codex-auto-review$",
        r"^grok-build$",
    ]
    .map(rx)
    .to_vec()
});

static LEGACY: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^gpt-4(o|-turbo|-32k|-[0-9]|$)",
        r"^chatgpt-4o((?-u:\b)|-)",
        r"^gpt-3(\.5)?((?-u:\b)|-)",
        r"^(text-)?(davinci|babbage|curie|ada)((?-u:\b)|-)",
        r"^o1(-mini|-preview|-[0-9]|$)",
        r"^o3-mini((?-u:\b)|-)",
        r"^claude-(1|2|3|instant)((?-u:\b)|-|\.)",
        r"^gemini-1((?-u:\b)|-|\.)",
        r"^gemini-2\.0((?-u:\b)|-|\.)",
        r"^gemini-pro((?-u:\b)|-)",
        r"^grok-(1|2|3)((?-u:\b)|-|\.)",
        r"^grok-beta((?-u:\b)|-)",
    ]
    .map(rx)
    .to_vec()
});

static DASHED_DATE: LazyLock<Regex> = LazyLock::new(|| rx(r"-[0-9]{4}-[0-9]{2}-[0-9]{2}$"));
static COMPACT_DATE: LazyLock<Regex> = LazyLock::new(|| rx(r"-20[0-9]{6}$"));
static MMDD: LazyLock<Regex> = LazyLock::new(|| rx(r"^([^\n\r\x{2028}\x{2029}]*)-0[0-9]{3}$"));
static RELEASE: LazyLock<Regex> = LazyLock::new(|| rx(r"^([0-9]{4})-([0-9]{2})(?:-([0-9]{2}))?$"));
static CLAUDE_FAMILY: LazyLock<Regex> = LazyLock::new(|| rx(r"(?:^|/)claude-([a-z]+)(?:-|$)"));
static PREVIEW: LazyLock<Regex> = LazyLock::new(|| rx(&format!(r"(^|[-_.:/{WS}])(preview|exp|experimental)([-_.:/{WS}]|$)")));

/// A Gemini id names its tier after the version (`gemini-<version>-<tier>`). The tier is the staleness family: the
/// catalog files every tier under one family, where the newest tier's model would supersede the others'.
static GEMINI_TIER: LazyLock<Regex> = LazyLock::new(|| rx(r"(?:^|/)gemini-[0-9]+(?:\.[0-9]+)*-([a-z][a-z0-9-]*)$"));
/// What follows the tier's name in such an id: a preview marker with its own suffix, or trailing numbers.
static GEMINI_TIER_SUFFIX: LazyLock<Regex> = LazyLock::new(|| rx(r"-(?:preview|exp|experimental)(?:-.*)?$|(?:-[0-9]+)+$"));

const HOSTED: [&str; 17] = [
    "openai",
    "openai-oauth",
    "openai-ws",
    "anthropic",
    "anthropic-oauth",
    "gemini",
    "google",
    "vertex-ai",
    "xai",
    "grok-oauth",
    "deepseek",
    "stepfun",
    "groq",
    "mistral",
    "opencode-go",
    "openrouter",
    "azure",
];

fn lower(text: &str) -> String {
    text.to_lowercase()
}

fn is_non_llm_id(lid: &str) -> bool {
    NON_LLM_IDS.iter().any(|re| re.is_match(lid))
}

fn is_legacy(lid: &str) -> bool {
    LEGACY.iter().any(|re| re.is_match(lid))
}

fn is_non_chat_mode(row: &ModelRecord) -> bool {
    let mode = row.mode.as_deref().map(|m| lower(js_trim(m))).unwrap_or_default();
    !mode.is_empty() && !["chat", "completion", "responses", "messages"].contains(&mode.as_str())
}

/// `_canonicalKey`: only the unambiguous date suffixes.
fn canonical_key(id: &str) -> String {
    let key = lower(js_trim(id));
    let key = DASHED_DATE.replace(&key, "");
    COMPACT_DATE.replace(&key, "").into_owned()
}

fn is_dated(id: &str) -> bool {
    canonical_key(id) != lower(js_trim(id))
}

fn mmdd_base(id: &str) -> Option<String> {
    MMDD.captures(&lower(js_trim(id))).map(|c| c[1].to_owned())
}

fn same_limits(a: &ModelRecord, b: &ModelRecord) -> bool {
    a.context_window.unwrap_or(0) == b.context_window.unwrap_or(0) && a.max_output_tokens.unwrap_or(0) == b.max_output_tokens.unwrap_or(0)
}

/// `Date.UTC(y, m - 1, d)` in epoch ms, with JS's overflow and two-digit-year rules.
fn date_utc(year: i64, month0: i64, day: i64) -> i64 {
    let year = if (0..100).contains(&year) { 1900 + year } else { year };
    let total = year * 12 + month0;
    let (y, m) = (total.div_euclid(12), total.rem_euclid(12) + 1);
    // Days from civil (Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    (days + day - 1) * 86_400_000
}

/// `_releaseEpoch`: a models.dev `release_date` (`YYYY-MM[-DD]`).
fn release_epoch(row: &Value) -> Option<i64> {
    let text = js_trim(row.get("release_date")?.as_str()?);
    let c = RELEASE.captures(text)?;
    let num = |i: usize| c.get(i).map(|m| m.as_str().parse::<i64>().expect("digits"));
    Some(date_utc(num(1)?, num(2)? - 1, num(3).unwrap_or(1)))
}

/// `_stalenessFamily`.
fn staleness_family(row: &Value, id: &str) -> Option<String> {
    let model_id = lower(js_trim(id));
    if let Some(c) = CLAUDE_FAMILY.captures(&model_id) {
        return Some(format!("claude-{}", &c[1]));
    }
    if let Some(c) = GEMINI_TIER.captures(&model_id) {
        return Some(format!("gemini-{}", GEMINI_TIER_SUFFIX.replace(&c[1], "")));
    }
    let family = row.get("family").and_then(Value::as_str).map(|f| lower(js_trim(f)))?;
    (!family.is_empty()).then_some(family)
}

/// A catalog model for the family pass: its key, its lowercased id and its [`staleness_family`].
type FamilyRow<'a> = (&'a str, String, String);

/// The word a model adds to another model of its family (`<model>-<word>`), the shortest when several fit.
fn qualifier<'a>(rows: &'a [FamilyRow<'_>], (_, id, family): &'a FamilyRow<'_>) -> Option<&'a str> {
    rows.iter()
        .filter(|(_, _, base_family)| base_family == family)
        .filter_map(|(_, base, _)| id.strip_prefix(base.as_str())?.strip_prefix('-'))
        .filter(|word| word.starts_with(|c: char| c.is_ascii_alphabetic()) && !PREVIEW.is_match(word))
        .min_by_key(|word| word.len())
}

/// Each catalog model's staleness family, by catalog key. A qualifier that two or more models of the provider carry, in one
/// family or in several, is a line of its own in each family (`gpt-6-astra-healthcare` and `gpt-6.2-astra-healthcare`, or
/// `gpt-6-luna-healthcare` alone): its models supersede each other, not the models they are configurations of.
fn staleness_families(catalog: &serde_json::Map<String, Value>) -> BTreeMap<&str, String> {
    let rows: Vec<FamilyRow<'_>> = catalog.iter().filter_map(|(id, row)| Some((id.as_str(), lower(js_trim(id)), staleness_family(row, id)?))).collect();
    let mut carriers: BTreeMap<&str, usize> = BTreeMap::new();
    for word in rows.iter().filter_map(|row| qualifier(&rows, row)) {
        *carriers.entry(word).or_default() += 1;
    }
    rows.iter()
        .map(|row| match qualifier(&rows, row) {
            Some(word) if carriers[word] > 1 => (row.0, format!("{}-{word}", row.2)),
            _ => (row.0, row.2.clone()),
        })
        .collect()
}

fn is_preview_variant(id: &str) -> bool {
    PREVIEW.is_match(&lower(id))
}

/// `isRollingModelAlias`.
fn is_rolling_alias(id: &str) -> bool {
    lower(js_trim(id)).ends_with("-latest")
}

/// The provider's models.dev rows (`getModelsDevProviderModelsSync`).
fn provider_models(models_dev: Option<&super::Overlay>, provider: &str) -> Option<serde_json::Map<String, Value>> {
    let pid = models_dev_provider_id(provider)?;
    models_dev?.provider_models(&pid)
}

/// What the passes read besides the rows.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    /// The projected models.dev document; `None` while it is cold.
    pub models_dev: Option<&'a super::Overlay>,
    /// `Date.now()`.
    pub now_ms: i64,
    /// `MIXDOG_MODEL_STALE_MONTHS`, as [`stale_months`] reads it.
    pub stale_months: f64,
}

/// `_staleMonths`: the environment value, or 9 when unset, empty or not a number.
pub fn stale_months(raw: Option<&str>) -> f64 {
    match raw {
        None | Some("") => 9.0,
        Some(text) => {
            let n = mixdog_js::to_number(&Value::String(text.to_owned()));
            if n.is_finite() { n } else { 9.0 }
        }
    }
}

/// `_preferRow`: the undated alias; of two dated rows the newest `created`,
/// else the lexically latest id.
fn prefer(a: usize, b: usize, rows: &[ModelRecord]) -> usize {
    let (ra, rb) = (&rows[a], &rows[b]);
    let (a_dated, b_dated) = (is_dated(&ra.id), is_dated(&rb.id));
    if a_dated != b_dated {
        return if a_dated { b } else { a };
    }
    if !a_dated && !b_dated {
        return a;
    }
    let (ac, bc) = (ra.created.unwrap_or(0), rb.created.unwrap_or(0));
    if ac != bc {
        return if ac > bc { a } else { b };
    }
    // JS compares strings by UTF-16 code unit.
    if rb.id.encode_utf16().cmp(ra.id.encode_utf16()) == Ordering::Greater { b } else { a }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_newer_gemini_tier_does_not_supersede_the_others_on_vertex() {
        // Tiers no list in the code names, filed by the catalog under one family: each is its own, read from its id.
        let family = "gemini";
        let catalog = crate::catalog::Overlay::from_projected_models_dev(&json!({
            "google-vertex": { "models": {
                "gemini-9-hydrogen": { "family": family, "release_date": "2026-05-01", "tool_call": true },
                "gemini-9-neon": { "family": family, "release_date": "2026-11-10", "tool_call": true },
                "gemini-9-neon-preview-11-2026": { "family": family, "release_date": "2026-11-01", "tool_call": true },
            } }
        }));
        let ctx = Context { models_dev: Some(&catalog), now_ms: date_utc(2026, 10, 20), stale_months: 9.0 };
        let rows = ["gemini-9-hydrogen", "gemini-9-neon"].map(ModelRecord::new).to_vec();
        let kept: Vec<String> = sanitize_model_list(rows, "vertex-ai", &ctx).into_iter().map(|r| r.id).collect();
        assert_eq!(kept, ["gemini-9-hydrogen", "gemini-9-neon"]);
        let family_of = |id: &str| staleness_family(&json!({ "family": family }), id);
        assert_eq!(family_of("gemini-9-neon-preview-11-2026"), family_of("gemini-9-neon"), "a preview of a tier is of that tier");
        assert_eq!(family_of("gemini-9-neon-002").as_deref(), Some("gemini-neon"));
    }

    fn kept_ids(rows: &[&str], now_ms: i64) -> Vec<String> {
        let release = |date: &str, family: &str| json!({ "family": family, "release_date": date, "tool_call": true });
        let catalog = crate::catalog::Overlay::from_projected_models_dev(&json!({
            "openai": { "models": {
                "alpha-1": release("2026-10-01", "alpha"),
                "alpha-2": release("2026-11-01", "alpha"),
                "beta-1": release("2026-10-01", "beta"),
                "beta-2": release("2026-10-15", "beta"),
                "beta-3": release("2026-11-20", "beta"),
                "gamma-1": release("2020-01-01", "gamma"),
                "delta-1": release("2026-09-01", "delta"),
                "delta-1-clinic": release("2026-10-10", "delta"),
                "delta-2": release("2026-10-01", "delta"),
                "delta-2-clinic": release("2026-11-20", "delta"),
                "epsilon-1": release("2026-09-01", "epsilon"),
                "epsilon-1-v2": release("2026-10-01", "epsilon"),
                "zeta-1": release("2026-09-01", "zeta"),
                "zeta-1-clinic": release("2026-11-20", "zeta"),
            } }
        }));
        let ctx = Context { models_dev: Some(&catalog), now_ms, stale_months: 9.0 };
        let rows = rows.iter().copied().map(ModelRecord::new).collect();
        sanitize_model_list(rows, "openai", &ctx).into_iter().map(|r| r.id).collect()
    }

    #[test]
    fn a_model_of_a_family_with_a_newer_release_is_dropped() {
        let kept = kept_ids(&["alpha-1", "alpha-2"], date_utc(2026, 11, 1));
        assert_eq!(kept, ["alpha-2"]);
    }

    #[test]
    fn a_qualifier_shared_across_a_provider_is_its_own_line() {
        let kept = kept_ids(&["delta-1", "delta-1-clinic", "delta-2", "delta-2-clinic"], date_utc(2026, 11, 1));
        assert_eq!(kept, ["delta-2", "delta-2-clinic"], "a later clinic model supersedes the older clinic model, not delta-2");
        assert_eq!(kept_ids(&["zeta-1", "zeta-1-clinic"], date_utc(2026, 11, 1)), ["zeta-1", "zeta-1-clinic"], "the only clinic model of its family too");
        assert_eq!(kept_ids(&["epsilon-1", "epsilon-1-v2"], date_utc(2026, 11, 1)), ["epsilon-1-v2"], "a qualifier one model carries is a successor");
    }

    #[test]
    fn a_family_superseded_by_an_unlisted_model_keeps_its_newest_listed_one() {
        let kept = kept_ids(&["beta-1", "beta-2"], date_utc(2026, 11, 1));
        assert_eq!(kept, ["beta-2"]);
    }

    #[test]
    fn a_model_older_than_the_stale_window_is_cut_unless_it_would_empty_the_list() {
        assert_eq!(kept_ids(&["alpha-2", "gamma-1"], date_utc(2026, 11, 1)), ["alpha-2"]);
        assert_eq!(kept_ids(&["gamma-1"], date_utc(2026, 11, 1)), ["gamma-1"]);
    }

    #[test]
    fn javascript_dates_and_month_settings() {
        assert_eq!(date_utc(2026, 5, 1), 1_780_272_000_000);
        assert_eq!(date_utc(50, 0, 1), date_utc(1950, 0, 1), "two-digit years are 19xx");
        assert_eq!(date_utc(2026, 12, 1), date_utc(2027, 0, 1), "month overflow rolls the year");
        assert_eq!(release_epoch(&json!({"release_date": " 2026-03 "})), Some(date_utc(2026, 2, 1)));
        assert_eq!(release_epoch(&json!({"release_date": "2026-3"})), None);
        assert_eq!((stale_months(None), stale_months(Some("")), stale_months(Some("x")), stale_months(Some("12"))), (9.0, 9.0, 9.0, 12.0));
    }
}

/// `_applyAutoStaleness`: family supersession and the absolute age cut, by
/// models.dev release dates. `kept` holds indexes into `rows`; `catalog` is the provider's models.dev rows.
fn apply_auto_staleness(rows: &[ModelRecord], kept: Vec<usize>, catalog: Option<&serde_json::Map<String, Value>>, ctx: &Context<'_>) -> Vec<usize> {
    let Some(catalog) = catalog else { return kept };
    let families = staleness_families(catalog);
    let meta: Vec<Staleness<'_>> = kept
        .iter()
        .map(|&index| {
            // `catModels[row.id] || null`: a row that is not an object is absent.
            let cat = catalog.get(&rows[index].id).filter(|v| crate::service::admin_route::truthy(Some(v)));
            Staleness { index, cat, family: cat.and_then(|_| families.get(rows[index].id.as_str()).cloned()), epoch: cat.and_then(release_epoch) }
        })
        .collect();

    let mut dropped = superseded(rows, &meta, &newest_per_family(catalog, &families));
    restore_emptied_families(&meta, &mut dropped);
    if ctx.stale_months > 0.0 {
        let cut = older_than_window(rows, &meta, &dropped, ctx);
        if kept.iter().any(|i| !dropped.contains(i) && !cut.contains(i)) {
            dropped.extend(cut);
        }
    }
    kept.into_iter().filter(|i| !dropped.contains(i)).collect()
}

struct Staleness<'a> {
    index: usize,
    cat: Option<&'a Value>,
    family: Option<String>,
    epoch: Option<i64>,
}

/// The newest release per family over the whole catalog, so a superseding model that is not listed still counts: all
/// entries, and the stable ones (a preview or experimental entry counts only against other previews).
fn newest_per_family(catalog: &serde_json::Map<String, Value>, families: &BTreeMap<&str, String>) -> (BTreeMap<String, i64>, BTreeMap<String, i64>) {
    let mut newest: BTreeMap<String, i64> = BTreeMap::new();
    let mut newest_stable: BTreeMap<String, i64> = BTreeMap::new();
    for (id, cr) in catalog {
        let (Some(family), Some(epoch)) = (families.get(id.as_str()), release_epoch(cr)) else { continue };
        if is_rolling_alias(id) {
            continue;
        }
        let bump = |map: &mut BTreeMap<String, i64>| {
            let slot = map.entry(family.clone()).or_insert(epoch);
            *slot = (*slot).max(epoch);
        };
        bump(&mut newest);
        if !is_preview_variant(id) {
            bump(&mut newest_stable);
        }
    }
    (newest, newest_stable)
}

fn superseded(rows: &[ModelRecord], meta: &[Staleness<'_>], (newest, newest_stable): &(BTreeMap<String, i64>, BTreeMap<String, i64>)) -> BTreeSet<usize> {
    let mut dropped = BTreeSet::new();
    for m in meta {
        let (Some(_), Some(family), Some(epoch)) = (m.cat, &m.family, m.epoch) else { continue };
        if is_rolling_alias(&rows[m.index].id) {
            continue;
        }
        let table = if is_preview_variant(&rows[m.index].id) { newest } else { newest_stable };
        if table.get(family).is_some_and(|newest| *newest > epoch) {
            dropped.insert(m.index);
        }
    }
    dropped
}

/// Never empty a family: if supersession removed every listed member, restores the newest listed one (the first on a tie).
fn restore_emptied_families(meta: &[Staleness<'_>], dropped: &mut BTreeSet<usize>) {
    let mut by_family: BTreeMap<&str, Vec<&Staleness<'_>>> = BTreeMap::new();
    for m in meta {
        if let Some(family) = &m.family {
            by_family.entry(family).or_default().push(m);
        }
    }
    for members in by_family.values() {
        if !members.iter().all(|m| dropped.contains(&m.index)) {
            continue;
        }
        let mut best: Option<&Staleness<'_>> = None;
        for m in members {
            if best.is_none_or(|b| m.epoch.unwrap_or(0) > b.epoch.unwrap_or(0)) {
                best = Some(m);
            }
        }
        if let Some(best) = best {
            dropped.remove(&best.index);
        }
    }
}

fn older_than_window(rows: &[ModelRecord], meta: &[Staleness<'_>], dropped: &BTreeSet<usize>, ctx: &Context<'_>) -> BTreeSet<usize> {
    let cutoff = ctx.now_ms as f64 - ctx.stale_months * 30.4375 * 24.0 * 60.0 * 60.0 * 1000.0;
    meta.iter()
        .filter(|m| !dropped.contains(&m.index) && m.cat.is_some() && !is_rolling_alias(&rows[m.index].id))
        .filter(|m| m.epoch.is_some_and(|epoch| (epoch as f64) < cutoff))
        .map(|m| m.index)
        .collect()
}
/// `_applyCodingUnfit`: hosted providers only. A catalog row that does not
/// call tools, or emits no text, is dropped; without a catalog row the id
/// fallback applies.
fn apply_coding_unfit(rows: &[ModelRecord], kept: Vec<usize>, catalog: Option<&serde_json::Map<String, Value>>) -> Vec<usize> {
    kept.into_iter()
        .filter(|&i| {
            let id = &rows[i].id;
            if id.is_empty() {
                return false;
            }
            let row = catalog.and_then(|c| c.get(id)).filter(|v| crate::service::admin_route::truthy(Some(v)));
            match row {
                Some(cr) => {
                    if cr.get("tool_call") == Some(&Value::Bool(false)) {
                        return false;
                    }
                    let text_free =
                        cr.pointer("/modalities/output").and_then(Value::as_array).is_some_and(|out| !out.iter().any(|m| m.as_str() == Some("text")));
                    !text_free
                }
                None => !CODING_UNFIT_ID.is_match(&lower(id)),
            }
        })
        .collect()
}
/// `sanitizeModelList`.
pub fn sanitize_model_list(rows: Vec<ModelRecord>, provider: &str, ctx: &Context<'_>) -> Vec<ModelRecord> {
    let provider = lower(js_trim(provider));
    if !HOSTED.contains(&provider.as_str()) {
        // A custom or local provider: only the mode drop applies.
        return rows.into_iter().filter(|row| !row.id.is_empty() && !is_non_chat_mode(row)).collect();
    }

    let mut kept = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if row.id.is_empty() {
            continue;
        }
        let lid = lower(&row.id);
        let mode_chat = row.mode.as_deref().is_some_and(|m| lower(js_trim(m)) == "chat");
        if is_non_llm_id(&lid) || lid.ends_with(":batch") || is_non_chat_mode(row) {
            continue;
        }
        if !mode_chat && NON_CHAT.is_match(&lid) {
            continue;
        }
        if is_legacy(&lid) {
            continue;
        }
        kept.push(index);
    }

    // Both passes read the provider's rows, decompressed once for the two.
    let catalog = provider_models(ctx.models_dev, &provider);
    let fresh = apply_auto_staleness(&rows, kept, catalog.as_ref(), ctx);
    let coding_fit = apply_coding_unfit(&rows, fresh, catalog.as_ref());
    let winners = collapse_dated_snapshots(&rows, &coding_fit);
    let keep: BTreeSet<usize> = coding_fit.into_iter().filter(|i| winners.contains(i)).collect();
    rows.into_iter().enumerate().filter(|(i, _)| keep.contains(i)).map(|(_, row)| row).collect()
}

/// The rows that survive collapsing dated snapshots onto one per unambiguous date-suffix key, and `-0xxx` rows onto
/// their undated alias with equal limits.
fn collapse_dated_snapshots(rows: &[ModelRecord], candidates: &[usize]) -> BTreeSet<usize> {
    let mut by_key: BTreeMap<String, usize> = BTreeMap::new();
    for &i in candidates {
        let key = canonical_key(&rows[i].id);
        let winner = by_key.get(&key).map_or(i, |&prev| prefer(prev, i, rows));
        by_key.insert(key, winner);
    }
    let mut winners: BTreeSet<usize> = by_key.values().copied().collect();
    let alias_by_key: BTreeMap<String, usize> = winners.iter().map(|&i| (canonical_key(&rows[i].id), i)).collect();
    for i in winners.clone() {
        let Some(base) = mmdd_base(&rows[i].id) else { continue };
        if let Some(&alias) = alias_by_key.get(&base)
            && alias != i
            && same_limits(&rows[alias], &rows[i])
        {
            winners.remove(&i);
        }
    }
    winners
}
