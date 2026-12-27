//! The model's own visual critique of a rendered deck (five axes, a note, and plan-derived
//! checks per slide) and the acknowledgement gate finalize reads.

use mixdog_js::{js_to_lowercase, json_number, to_number_of, utf16_len, value_to_string};
use mixdog_office_design::tokens::strings;
use serde_json::{Map, Value, json};

use super::{squash, utf16_sorted};
use crate::issue::issue_with;
use crate::structure::{coalesce, text, trimmed};
use crate::{field, is_true, is_truthy, template_text};

/// The five axes a slide is scored on (1-5 each); the pptx skill section 6 names them.
const PPTX_CRITIQUE_AXES: [&str; 5] = ["hierarchy", "balance", "legibility", "cohesion", "evidence"];

/// Instance-specific checks: binary questions derived from the slide's own plan line, answered against the render. A
/// judged deck needs at least three per slide.
const MIN_CHECKS: usize = 3;

fn critique_issue(code: &str, path: &str, message: &str) -> Value {
    issue_with(code, path, message, "visual-critique", "warning")
}

/// `{ item, pass }` of every check of a raw list that names its item.
fn parse_checks(raw: Option<&Value>) -> Vec<(String, bool)> {
    let Some(Value::Array(list)) = raw else { return Vec::new() };
    list.iter()
        .filter(|check| check.is_object())
        .map(|check| {
            let item = if is_truthy(field(check, "item")) { trimmed(field(check, "item")) } else { trimmed(field(check, "question")) };
            let pass = is_true(field(check, "pass")) || js_to_lowercase(&text(field(check, "answer"))) == "yes";
            (item, pass)
        })
        .filter(|(item, _)| !item.is_empty())
        .collect()
}

/// One entry of the critique as it is recorded.
struct Entry {
    note: String,
    checks: Vec<(String, bool)>,
}

/// `asTemplate(value)`: a note or a question with its digits, its case and its spacing read past, so a formula that only
/// swaps the slide number cannot hide.
fn as_template(value: &str) -> String {
    let lowered: String = js_to_lowercase(value).chars().filter(|c| !c.is_ascii_digit()).collect();
    squash(&lowered)
}

/// A template answer is not a review: one sentence with the slide number swapped in, or the same three questions asked
/// of every slide, says nothing about the page it judges.
fn repeated_critique_issue(entries: &[Entry], total: f64) -> Option<Value> {
    // Both readings are held against the page count, not the entries: a critique that misses a page is not a repeat.
    let notes: Vec<String> = entries.iter().map(|entry| as_template(&entry.note)).filter(|note| !note.is_empty()).collect();
    let repeated_notes = total > 1.0 && notes.len() as f64 == total && distinct(&notes) as f64 != total;
    let check_sets: Vec<String> = entries
        .iter()
        .map(|entry| utf16_sorted(entry.checks.iter().map(|(item, _)| as_template(item)).collect()).join(" | "))
        .filter(|set| !set.is_empty())
        .collect();
    let repeated_checks = total > 1.0 && check_sets.len() as f64 == total && distinct(&check_sets) == 1;
    if !repeated_notes && !repeated_checks {
        return None;
    }
    let message = if repeated_notes && repeated_checks {
        "Each slide needs its own critique note and its own checks; this critique repeats one note and one set of questions across the deck."
    } else if repeated_notes {
        "Each slide needs a distinct visual critique note; changing only the slide number is the same note."
    } else {
        "Each slide's checks come from its own plan line; every slide here asks the same questions."
    };
    Some(critique_issue("visual_critique_repeated_note", "/", message))
}

fn distinct(list: &[String]) -> usize {
    let mut seen: Vec<&String> = Vec::new();
    for entry in list {
        if !seen.contains(&entry) {
            seen.push(entry);
        }
    }
    seen.len()
}

/// The slide index an entry names (`slide`, or `page` for a PDF of designed pages), or the issue it earns when it is not
/// an integer in the deck or was named before.
fn critique_slide(raw: &Value, total: f64, seen: &[f64]) -> Result<f64, Value> {
    let named = coalesce(field(raw, "slide"), field(raw, "page"));
    let slide = named.map_or(f64::NAN, |value| to_number_of(Some(value)));
    if !(slide.is_finite() && slide.fract() == 0.0) || slide < 1.0 || slide > total || seen.contains(&slide) {
        return Err(critique_issue(
            "visual_critique_invalid_slide",
            "/",
            &format!("Visual critique has an invalid or duplicate slide index: {}", named.map_or_else(|| template_text(None), value_to_string)),
        ));
    }
    Ok(slide)
}

/// One slide's entry as it is recorded, the issue it earns, and what the repeat check reads of it.
fn review_critique_entry(raw: &Value, slide: f64, require_checks: bool) -> (Value, Option<Value>, Entry) {
    let scores: Vec<f64> = PPTX_CRITIQUE_AXES.iter().map(|axis| to_number_of(field(raw, axis))).collect();
    let note = trimmed(field(raw, "note"));
    let fixes = strings(field(raw, "fixes"));
    let verdict = js_to_lowercase(&text(field(raw, "verdict")));
    let valid_scores = scores.iter().all(|score| score.is_finite() && score.fract() == 0.0 && (1.0..=5.0).contains(score));
    let checks = parse_checks(field(raw, "checks"));
    // An anchor (cover, section, closing) carries a statement or a picture, not evidence; its evidence score is
    // recorded but never gates finalize.
    let role = js_to_lowercase(&trimmed(field(raw, "role")));
    let anchor = ["anchor", "cover", "section", "closing"].contains(&role.as_str());
    let gated = |at: usize| !(anchor && PPTX_CRITIQUE_AXES[at] == "evidence");
    let mut record = Map::new();
    record.insert("slide".into(), json_number(slide));
    record.insert("verdict".into(), json!(verdict));
    for (axis, score) in PPTX_CRITIQUE_AXES.iter().zip(&scores) {
        record.insert((*axis).into(), json_number(*score));
    }
    record.insert("note".into(), json!(note));
    record.insert("fixes".into(), json!(fixes));
    if !role.is_empty() {
        record.insert("role".into(), json!(role));
    }
    if !checks.is_empty() {
        record.insert("checks".into(), Value::Array(checks.iter().map(|(item, pass)| json!({ "item": item, "pass": pass })).collect()));
    }
    let path = format!("/slide[{}]", mixdog_js::number_to_string(slide));
    let issue = if !valid_scores || utf16_len(&note) < 40 || (require_checks && checks.len() < MIN_CHECKS) {
        let message = if require_checks {
            format!(
                "Visual critique requires five integer scores from 1-5, a slide-specific note of at least 40 characters, and at least {MIN_CHECKS} checks ({{ item, pass }}) derived from the slide's plan line."
            )
        } else {
            "Visual critique requires five integer scores from 1-5 and a slide-specific note of at least 40 characters.".to_owned()
        };
        Some(critique_issue("visual_critique_incomplete", &path, &message))
    } else if verdict != "pass"
        || !fixes.is_empty()
        || (0..PPTX_CRITIQUE_AXES.len()).any(|at| gated(at) && scores[at] < 4.0)
        || checks.iter().any(|(_, pass)| !pass)
    {
        Some(critique_issue(
            "visual_critique_needs_polish",
            &path,
            &format!("Slide {} still needs polish before finalization.", mixdog_js::number_to_string(slide)),
        ))
    } else {
        None
    };
    (Value::Object(record), issue, Entry { note, checks })
}

/// `reviewPptxVisualCritique({ critique, pageCount, requireChecks })`: `{ ok, status, axes, pageCount, entries, issues }`.
pub fn review_pptx_visual_critique(args: &Value) -> Value {
    let total = {
        let number = to_number_of(field(args, "pageCount"));
        mixdog_js::math::max(0.0, if number.is_nan() { 0.0 } else { number })
    };
    let require_checks = is_truthy(field(args, "requireChecks"));
    let raw_list: &[Value] = field(args, "critique").and_then(Value::as_array).map_or(&[], Vec::as_slice);
    let mut issues: Vec<Value> = Vec::new();
    let mut entries: Vec<Value> = Vec::new();
    let mut read: Vec<Entry> = Vec::new();
    let mut seen: Vec<f64> = Vec::new();
    for raw in raw_list.iter().filter(|raw| raw.is_object()) {
        let slide = match critique_slide(raw, total, &seen) {
            Ok(slide) => slide,
            Err(issue) => {
                issues.push(issue);
                continue;
            }
        };
        let (record, issue, entry) = review_critique_entry(raw, slide, require_checks);
        entries.push(record);
        seen.push(slide);
        issues.extend(issue);
        read.push(entry);
    }
    let mut slide = 1.0;
    while slide <= total {
        if !seen.contains(&slide) {
            let shown = mixdog_js::number_to_string(slide);
            issues.push(critique_issue("visual_critique_missing_slide", &format!("/slide[{shown}]"), &format!("Slide {shown} has no visual critique.")));
        }
        slide += 1.0;
    }
    if let Some(repeated) = repeated_critique_issue(&read, total) {
        issues.push(repeated);
    }
    let passed = total > 0.0 && issues.is_empty();
    json!({
        "ok": passed,
        "status": if passed { "pass" } else { "needs-polish" },
        "axes": PPTX_CRITIQUE_AXES,
        "pageCount": json_number(total),
        "entries": entries,
        "issues": issues,
    })
}
/// `pptxVisualReviewAcknowledged({ reviewed, providedToken, expectedToken, renderedVersion, snapshotVersion,
/// coverageComplete, critiqueOk })`: whether the model has read the render of the version being finalized. A parameter
/// that is absent takes its default (not reviewed, no token, no version, complete coverage, critique not ok).
pub fn pptx_visual_review_acknowledged(args: &Value) -> bool {
    let reviewed = is_true(field(args, "reviewed"));
    let expected = field(args, "expectedToken");
    let expected_set = is_truthy(expected);
    let provided = if is_truthy(field(args, "providedToken")) { text(field(args, "providedToken")) } else { String::new() };
    let expected_text = expected.map_or_else(|| "undefined".to_owned(), value_to_string);
    let rendered = field(args, "renderedVersion");
    let rendered_set = !matches!(rendered, None | Some(Value::Null));
    let snapshot = field(args, "snapshotVersion");
    let snapshot_number = if is_truthy(snapshot) { to_number_of(snapshot) } else { 0.0 };
    let coverage_complete = field(args, "coverageComplete").is_none_or(|value| matches!(value, Value::Bool(true)));
    reviewed
        && expected_set
        && provided == expected_text
        && rendered_set
        && to_number_of(rendered) == snapshot_number
        && coverage_complete
        && is_true(field(args, "critiqueOk"))
}
