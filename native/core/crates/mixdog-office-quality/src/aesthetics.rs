//! `design-aesthetics.mjs`: the aesthetic review of rendered pages: page roles, per-role density targets, the issues the
//! render can raise (contrast, density, rhythm, repetition) and the score (version 2). The sampling is
//! [`crate::aesthetics_metrics`].

use mixdog_js::math::{max, to_fixed};
use mixdog_js::{js_to_lowercase, js_trim, json_number, number_to_string};
use mixdog_office_base::values::clamp;
use serde_json::{Map, Value, json};

use crate::aesthetics_metrics::{PageMetric, deviation, mean, metric_distance, rendered_aesthetic_metric, rounded, structure_similarity};
use crate::issue::issue_with;
use crate::{field, is_truthy, text_or};

/// What a role asks of a page: the foreground and spatial coverage ranges and the quadrants that should be occupied.
struct RoleTarget {
    foreground: [f64; 2],
    spatial: [f64; 2],
    quadrants: f64,
}

/// Calibrated against nine frontier decks (280 rendered pages, September 2026): their content pages read
/// foregroundCoverage 0.024-0.088 at the tenth percentile and 0.09-0.42 at the median, spatialCoverage 0.07-0.65 /
/// 0.35-0.76. The floors sit under those tenth percentiles so a sparse but authored frontier page is not scored as
/// empty.
fn role_target(role: &str) -> RoleTarget {
    let (foreground, spatial, quadrants) = match role {
        "opening" => ([0.035, 0.24], [0.16, 0.5], 2.0),
        "closing" => ([0.03, 0.22], [0.16, 0.5], 2.0),
        // Section and statement beats carry one thesis and air, like a cover.
        "section" => ([0.03, 0.24], [0.16, 0.5], 2.0),
        // A diagram's evidence is native shapes on tinted fields and hairlines; the sampler reads a fraction of it
        // as foreground, so the floor sits low.
        "diagram" => ([0.015, 0.44], [0.08, 0.74], 3.0),
        // A picture slide is mostly picture: the sampler reads the whole frame as foreground, so the ceiling is
        // open and the floor is the frame itself.
        "picture" => ([0.12, 1.0], [0.3, 1.0], 3.0),
        "chart" => ([0.05, 0.42], [0.3, 0.78], 3.0),
        "timeline" => ([0.05, 0.46], [0.3, 0.78], 3.0),
        "allocation" => ([0.04, 0.42], [0.25, 0.75], 3.0),
        "scorecard" => ([0.05, 0.48], [0.3, 0.78], 3.0),
        _ => ([0.03, 0.44], [0.2, 0.74], 3.0),
    };
    RoleTarget { foreground, spatial, quadrants }
}

/// The page's role: an explicit one (a string, or an object's `visualType`, `slideRole`, `role`), else its place.
/// The deck role decides beats before the visual type does: a statement slide carrying one metric is still a beat.
fn normalized_page_role(page: f64, page_count: usize, page_roles: &Value) -> &'static str {
    let key = number_to_string(page);
    // `pageRoles[page] || pageRoles[String(page)]` is one lookup: a number key is its text.
    let explicit = field(page_roles, &key).filter(|value| is_truthy(Some(*value)));
    let lowered = |value: Option<&Value>| js_to_lowercase(js_trim(&text_or(value, "")));
    let (normalized, slide_role) = match explicit {
        None => (String::new(), String::new()),
        Some(Value::String(text)) => (js_to_lowercase(js_trim(text)), String::new()),
        Some(object) => {
            let chosen = ["visualType", "slideRole", "role"].iter().find_map(|name| field(object, name).filter(|value| is_truthy(Some(*value))));
            (lowered(chosen), lowered(field(object, "slideRole")))
        }
    };
    if normalized.contains("cover") || normalized.contains("opening") || page == 1.0 {
        return "opening";
    }
    if normalized.contains("closing") || normalized.contains("decision-close") || page == page_count as f64 {
        return "closing";
    }
    if slide_role.contains("section") || slide_role.contains("statement") || normalized.contains("section") || normalized.contains("statement") {
        return "section";
    }
    if normalized.contains("diagram") {
        return "diagram";
    }
    if normalized.contains("picture") || normalized.contains("photo") || normalized.contains("image") {
        return "picture";
    }
    if normalized.contains("chart") {
        return "chart";
    }
    if normalized.contains("timeline") || normalized.contains("process") || normalized.contains("roadmap") {
        return "timeline";
    }
    if normalized.contains("allocation") || normalized.contains("comparison") || normalized.contains("matrix") {
        return "allocation";
    }
    if normalized.contains("scorecard") || normalized.contains("metric") {
        return "scorecard";
    }
    "content"
}

fn range_fit(value: f64, [minimum, maximum]: [f64; 2]) -> f64 {
    if value >= minimum && value <= maximum {
        return 1.0;
    }
    if value < minimum {
        return clamp(value / max(0.001, minimum), 0.0, 1.0);
    }
    clamp((1.0 - value) / max(0.001, 1.0 - maximum), 0.0, 1.0)
}

fn palette_discipline(metric: &PageMetric, role: &str, format: &str) -> f64 {
    // A workbook with no accent hue, or one, is neutral by design: nothing to penalise, and no xlsx gate reads it.
    if format == "xlsx" && metric.palette_hue_count <= 1 {
        return 1.0;
    }
    // Frontier content pages carry the accent on 3-70% of their foreground; a page with no saturated hue at all is a
    // normal frontier page, and a single hue owning the whole page (dominance 1.0) is the common case.
    let accent_range = if matches!(role, "opening" | "closing" | "section") { [0.05, 0.8] } else { [0.03, 0.7] };
    let hue_count = metric.palette_hue_count;
    let hue_score = if hue_count == 0 {
        0.8
    } else if hue_count <= 3 {
        1.0
    } else {
        clamp(1.0 - (hue_count as f64 - 3.0) * 0.14, 0.0, 1.0)
    };
    let dominant_score = if hue_count == 0 { 0.8 } else { range_fit(metric.palette_dominance, [0.4, 1.0]) };
    clamp(range_fit(metric.accent_coverage, accent_range) * 0.4 + hue_score * 0.35 + dominant_score * 0.25, 0.0, 1.0)
}

struct Composition {
    density_fit: f64,
    score: f64,
}

fn role_aware_composition(metric: &PageMetric, role: &str) -> Composition {
    let target = role_target(role);
    let density_fit = mean(&[range_fit(metric.foreground_coverage, target.foreground), range_fit(metric.spatial_coverage, target.spatial)]);
    let quadrant_fit = clamp(metric.occupied_quadrants as f64 / target.quadrants, 0.0, 1.0);
    // Balance and quadrant spread only mean something once the role's density is met; an empty page is not
    // "balanced", so both are weighted by density.
    let presence = clamp(density_fit, 0.0, 1.0).sqrt();
    Composition { density_fit, score: clamp(density_fit * 0.45 + presence * (metric.spatial_balance * 0.35 + quadrant_fit * 0.2), 0.0, 1.0) }
}

fn aesthetic_issue(code: &str, path: &str, message: &str) -> Value {
    issue_with(code, path, message, "aesthetic-review", "warning")
}

fn content_pages(pages: &[PageMetric]) -> &[PageMetric] {
    if pages.len() >= 3 { &pages[1..pages.len() - 1] } else { pages.get(1..).unwrap_or(&[]) }
}

/// What one rendered page can be faulted for on its own reading: its contrast, the two density gates a slide answers,
/// and the worksheet's clutter.
fn page_gate_issues(metric: &PageMetric, format: &str, page_count: usize, role: &str) -> Vec<Value> {
    let mut issues = Vec::new();
    // Beat pages (section/statement) are sparse on purpose; density gates apply to inner pages that carry evidence.
    let beat_page = role == "section";
    // A diagram role is granted from the saved shapes, so the canvas is not empty however little of its tinted fields
    // and hairlines the sampler sees at the document scale; its density still weighs on the composition score.
    let density_gated = !beat_page && role != "diagram";
    let page_text = number_to_string(metric.page);
    // The mean foreground delta drops when tinted fields make up most of the foreground; the marks are judged by the
    // ink decile.
    if metric.foreground_coverage >= 0.008 && metric.foreground_contrast < 0.15 && metric.ink_contrast < 0.35 {
        issues.push(aesthetic_issue(
            "low_visual_contrast",
            &format!("/{}[{page_text}]", if format == "pptx" { "slide" } else { "page" }),
            &format!("Rendered foreground contrast is {}; foreground and background are too similar.", to_fixed(metric.foreground_contrast, 2)),
        ));
    }
    let inner = metric.page > 1.0 && metric.page < page_count as f64;
    // Under the frontier tenth percentile on both reads.
    if format == "pptx" && density_gated && inner && metric.foreground_coverage < 0.012 && metric.entropy < 0.1 {
        issues.push(aesthetic_issue(
            "slide_visual_density_low",
            &format!("/slide[{page_text}]"),
            "The content slide has too little visual evidence or hierarchy for a presentation canvas.",
        ));
    }
    // These floors sit under every reference deck's tenth percentile (foreground 0.024, spatial 0.07-0.18).
    if format == "pptx" && !beat_page && inner && density_gated && metric.foreground_coverage < 0.025 && metric.spatial_coverage < 0.15 {
        issues.push(aesthetic_issue(
            "under_composed_slide",
            &format!("/slide[{page_text}]"),
            "The rendered content slide leaves too much of the canvas visually inactive for its evidence load.",
        ));
    }
    if format == "xlsx" && metric.foreground_coverage > 0.62 && metric.entropy > 0.45 && metric.edge_density > 0.28 {
        issues.push(aesthetic_issue(
            "worksheet_visual_clutter",
            &format!("/page[{page_text}]"),
            "The worksheet render is visually saturated; separate the dashboard from supporting detail.",
        ));
    }
    issues
}

struct Rhythm {
    page_count: usize,
    feature_spread: f64,
    adjacent_change: f64,
    repeated_pairs: usize,
    maximum_similarity: f64,
}

impl Rhythm {
    fn to_value(&self) -> Value {
        json!({
            "pageCount": self.page_count,
            "featureSpread": json_number(self.feature_spread),
            "adjacentChange": json_number(self.adjacent_change),
            "repeatedPairs": self.repeated_pairs,
            "maximumSimilarity": json_number(self.maximum_similarity),
        })
    }
}

/// How much the content pages differ from each other, and the two findings a deck that repeats itself earns. Only a
/// deck has rhythm; every other format reports the empty reading.
fn deck_rhythm(measured: &[PageMetric], format: &str) -> (Rhythm, Vec<Value>) {
    if format != "pptx" {
        let empty = Rhythm { page_count: measured.len(), feature_spread: 0.0, adjacent_change: 0.0, repeated_pairs: 0, maximum_similarity: 0.0 };
        return (empty, Vec::new());
    }
    let content = content_pages(measured);
    let column = |read: fn(&PageMetric) -> f64| deviation(&content.iter().map(read).collect::<Vec<_>>());
    let feature_spread = mean(&[
        column(|metric| metric.background_luminance),
        column(|metric| metric.colorfulness_score),
        column(|metric| metric.entropy),
        column(|metric| metric.edge_density),
        column(|metric| metric.foreground_coverage),
    ]);
    let adjacent: Vec<f64> = content.windows(2).map(|pair| metric_distance(&pair[0], &pair[1])).collect();
    let (repeated_pairs, maximum_similarity) = structure_repeats(content);
    let rhythm = Rhythm {
        page_count: measured.len(),
        feature_spread: rounded(feature_spread, 4),
        adjacent_change: rounded(mean(&adjacent), 4),
        repeated_pairs,
        maximum_similarity: rounded(maximum_similarity, 4),
    };
    let issues = rhythm_issues(&rhythm, content.len());
    (rhythm, issues)
}

/// The pairs of pages whose rendered structure is near-identical, and the highest similarity of any pair.
fn structure_repeats(content: &[PageMetric]) -> (usize, f64) {
    let mut repeated_pairs = 0usize;
    let mut maximum_similarity = 0.0f64;
    for left in 0..content.len() {
        for right in left + 1..content.len() {
            let similarity = structure_similarity(&content[left].structure, &content[right].structure);
            maximum_similarity = max(maximum_similarity, similarity);
            if similarity >= 0.985 {
                repeated_pairs += 1;
            }
        }
    }
    (repeated_pairs, maximum_similarity)
}

fn rhythm_issues(rhythm: &Rhythm, content_count: usize) -> Vec<Value> {
    let mut issues = Vec::new();
    if content_count >= 4 && rhythm.feature_spread < 0.06 && rhythm.adjacent_change < 0.065 && rhythm.maximum_similarity >= 0.9 {
        issues.push(aesthetic_issue(
            "flat_visual_rhythm",
            "/",
            "Rendered content slides keep nearly the same background, density, color, and complexity; introduce deliberate deck rhythm.",
        ));
    }
    if content_count >= 4 && rhythm.repeated_pairs as f64 >= max(2.0, (content_count as f64 / 2.0).ceil()) {
        issues.push(aesthetic_issue(
            "repeated_render_composition",
            "/",
            &format!("{} content-slide pairs share a near-identical rendered structure.", rhythm.repeated_pairs),
        ));
    }
    issues
}
struct Score {
    contrast: f64,
    palette: f64,
    rhythm: f64,
    composition: f64,
    overall: f64,
}

/// The v2 score: the four dimensions the pages and the deck's rhythm read, and the weighted overall the frontier gate
/// compares against. `palettes` and `compositions` are the per-page readings, in page order.
fn aesthetic_score(pages: &[PageMetric], palettes: &[f64], compositions: &[f64], rhythm: &Rhythm, format: &str) -> Score {
    let contrasts: Vec<f64> =
        pages.iter().map(|metric| clamp((max(max(metric.contrast_span, metric.foreground_contrast), metric.ink_contrast) - 0.1) / 0.65, 0.0, 1.0)).collect();
    let contrast = mean(&contrasts);
    let palette = mean(palettes);
    let composition = mean(compositions);
    let rhythm_score = if format == "pptx" {
        clamp(rhythm.feature_spread * 3.5 + rhythm.adjacent_change * 3.0 + (1.0 - rhythm.maximum_similarity) * 0.25, 0.0, 1.0)
    } else {
        1.0
    };
    Score { contrast, palette, rhythm: rhythm_score, composition, overall: contrast * 0.32 + palette * 0.18 + rhythm_score * 0.2 + composition * 0.3 }
}

fn page_value(metric: &PageMetric, role: &str, density_fit: f64, palette: f64, composition: f64) -> Value {
    let mut map = Map::new();
    let mut put = |key: &str, value: Value| {
        map.insert(key.to_owned(), value);
    };
    put("page", json_number(metric.page));
    put("width", json_number(metric.width));
    put("height", json_number(metric.height));
    put("backgroundLuminance", json_number(metric.background_luminance));
    put("luminanceMean", json_number(metric.luminance_mean));
    put("contrastSpan", json_number(metric.contrast_span));
    put("foregroundContrast", json_number(metric.foreground_contrast));
    put("inkContrast", json_number(metric.ink_contrast));
    put("colorfulness", json_number(metric.colorfulness));
    put("colorfulnessScore", json_number(metric.colorfulness_score));
    put("accentCoverage", json_number(metric.accent_coverage));
    put("paletteHueCount", json!(metric.palette_hue_count));
    put("paletteDominance", json_number(metric.palette_dominance));
    put("entropy", json_number(metric.entropy));
    put("edgeDensity", json_number(metric.edge_density));
    put("foregroundCoverage", json_number(metric.foreground_coverage));
    put("spatialCoverage", json_number(metric.spatial_coverage));
    put("spatialBalance", json_number(metric.spatial_balance));
    put("occupiedQuadrants", json!(metric.occupied_quadrants));
    put("role", json!(role));
    put("densityFit", json_number(rounded(density_fit, 4)));
    put("paletteDiscipline", json_number(rounded(palette, 4)));
    put("compositionScore", json_number(rounded(composition, 4)));
    Value::Object(map)
}

/// `reviewRenderedOfficeAesthetics(images, { format, pageRoles })`: the review of the rendered page images (objects
/// with `data` as base64, `page` or `pages`, `width`, `height`). An image that cannot be decoded is an error, as it
/// was a rejection in Node.
pub fn review_rendered_office_aesthetics(images: &[Value], format: &str, page_roles: &Value) -> Result<Value, String> {
    let normalized = js_to_lowercase(format);
    let mut measured = Vec::new();
    for (index, image) in images.iter().enumerate() {
        if let Some(metric) = rendered_aesthetic_metric(image, index)? {
            measured.push(metric);
        }
    }
    // One role per page: the density gates and the composition score below read the same reading.
    let roles: Vec<&'static str> = measured.iter().map(|metric| normalized_page_role(metric.page, measured.len(), page_roles)).collect();
    let mut issues = Vec::new();
    for (metric, role) in measured.iter().zip(&roles) {
        issues.extend(page_gate_issues(metric, &normalized, measured.len(), role));
    }
    let (rhythm, rhythm_issues) = deck_rhythm(&measured, &normalized);
    issues.extend(rhythm_issues);
    let compositions: Vec<Composition> = measured.iter().zip(&roles).map(|(metric, role)| role_aware_composition(metric, role)).collect();
    let palettes: Vec<f64> = measured.iter().zip(&roles).map(|(metric, role)| rounded(palette_discipline(metric, role, &normalized), 4)).collect();
    let composition_scores: Vec<f64> = compositions.iter().map(|composition| rounded(composition.score, 4)).collect();
    let score = aesthetic_score(&measured, &palettes, &composition_scores, &rhythm, &normalized);
    let pages: Vec<Value> = measured
        .iter()
        .enumerate()
        .map(|(index, metric)| page_value(metric, roles[index], compositions[index].density_fit, palettes[index], compositions[index].score))
        .collect();
    if normalized == "pptx" && measured.len() >= 5 && score.overall < 0.62 {
        issues.push(aesthetic_issue(
            "frontier_aesthetic_score_low",
            "/",
            &format!("Rendered aesthetics v2 score is {}; frontier decks require at least 0.62.", to_fixed(score.overall, 2)),
        ));
    }
    let confidence = clamp(measured.len() as f64 / if normalized == "pptx" { 6.0 } else { 1.0 }, 0.0, 1.0);
    Ok(json!({
        "ok": issues.is_empty(),
        "format": normalized,
        "scoreVersion": 2,
        "score": json_number(rounded(score.overall, 4)),
        "confidence": json_number(rounded(confidence, 4)),
        "dimensions": {
            "contrast": json_number(rounded(score.contrast, 4)),
            "palette": json_number(rounded(score.palette, 4)),
            "rhythm": json_number(rounded(score.rhythm, 4)),
            "composition": json_number(rounded(score.composition, 4)),
        },
        "rhythm": rhythm.to_value(),
        "pages": pages,
        "issues": issues,
    }))
}
