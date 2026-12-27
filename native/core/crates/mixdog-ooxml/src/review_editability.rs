//! `portable/review-editability.mjs`: the structural tells that make a deck a picture of a slide instead of a slide. Both
//! checks run on the inspected shape geometry (points) that the text-fit review already collects: text boxes (`boxes`) and
//! every visible object (`content`), as [`crate::pptx_core::inspect_pptx_text_boxes`] reads them.

use std::collections::HashSet;

use mixdog_js::{js_sort_by, js_trim, math, number_to_string, to_number_of};
use mixdog_office_base::values::truthy;
use serde_json::{Value, json};

use crate::relations::{Relation, RelationBox, by_slide, independent_text_unit, relation_index};
use crate::slide_shapes::{text_if_truthy, text_of};

fn near(a: f64, b: f64, tolerance: f64) -> bool {
    math::abs(a - b) <= tolerance
}

fn field(entry: &Value, key: &str) -> f64 {
    to_number_of(entry.get(key))
}

/// What a box that holds one line of text says about it.
#[derive(Clone)]
struct Line {
    size: f64,
    bold: bool,
    font: Value,
}

fn single_line_text(entry: &Value) -> Option<Line> {
    let paragraphs: &[Value] = entry.get("paragraphs").and_then(Value::as_array).map_or(&[], Vec::as_slice);
    let filled: Vec<&Value> = paragraphs.iter().filter(|paragraph| !js_trim(&text_if_truthy(paragraph.get("text"))).is_empty()).collect();
    if filled.len() != 1 {
        return None;
    }
    let paragraph = filled[0];
    let size = {
        let number = to_number_of(paragraph.get("fontSize"));
        if number.is_nan() { 0.0 } else { number }
    };
    if size == 0.0 {
        return None;
    }
    // A box taller than two lines holds a paragraph already; only line-sized boxes fragment.
    if field(entry, "height") > size * 1.2 * 2.2 {
        return None;
    }
    let font = paragraph.get("fontName").filter(|value| truthy(value)).cloned().unwrap_or_else(|| Value::from(""));
    Some(Line { size, bold: paragraph.get("bold").is_some_and(truthy), font })
}

/// A text box as the relation helpers read it.
fn relation_box(entry: &Value) -> RelationBox {
    RelationBox {
        slide: field(entry, "slide"),
        shape: field(entry, "shape"),
        left: field(entry, "left"),
        top: field(entry, "top"),
        width: field(entry, "width"),
        height: field(entry, "height"),
        relation: entry.get("relation").and_then(Relation::from_value),
        relation_error: entry.get("relationError").filter(|value| truthy(value)).map(mixdog_js::value_to_string),
    }
}

#[derive(Clone)]
struct Candidate<'a> {
    entry: &'a Value,
    line: Line,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

/// `a.top - b.top || a.left - b.left` as `Array.prototype.sort` reads it.
fn reading_order(first: &Candidate, second: &Candidate) -> f64 {
    let rows = first.top - second.top;
    if rows != 0.0 && !rows.is_nan() { rows } else { first.left - second.left }
}

/// `reviewTextFragmentation(boxes, { minimumRun })`: a paragraph authored as a stack of single-line text boxes (same left
/// edge, same size, line-step gaps). It reads fine and edits badly: nothing reflows, and every line is its own object.
pub fn review_text_fragmentation(boxes: &[Value], minimum_run: f64) -> Vec<Value> {
    let mut issues = Vec::new();
    for (_, shapes) in by_slide(boxes, |entry| field(entry, "slide")) {
        let relation_boxes: Vec<RelationBox> = shapes.iter().map(|entry| relation_box(entry)).collect();
        let relations = relation_index(&relation_boxes);
        let mut lines: Vec<Candidate> = shapes
            .iter()
            .enumerate()
            .filter(|(at, _)| !independent_text_unit(&relation_boxes, *at, &relations))
            .filter_map(|(_, entry)| {
                let entry: &Value = *entry;
                single_line_text(entry).map(|line| Candidate {
                    entry,
                    line,
                    left: field(entry, "left"),
                    top: field(entry, "top"),
                    width: field(entry, "width"),
                    height: field(entry, "height"),
                })
            })
            .collect();
        js_sort_by(&mut lines, reading_order);
        let mut used = vec![false; lines.len()];
        for start in 0..lines.len() {
            if used[start] {
                continue;
            }
            let mut run = vec![start];
            let mut last = start;
            for candidate in 0..lines.len() {
                // `run` opens with `start`, so the run scan also skips the line the run began at, and finds it at its first
                // entry.
                if used[candidate] || run.contains(&candidate) {
                    continue;
                }
                let (next, previous) = (&lines[candidate], &lines[last]);
                let same_column = near(next.left, previous.left, 4.0) && near(next.width, previous.width, math::max(12.0, previous.width * 0.15));
                let same_role = next.line.size == previous.line.size && next.line.bold == previous.line.bold && next.line.font == previous.line.font;
                let step = next.top - previous.top;
                let line_step = previous.line.size * 1.2;
                let consecutive = step > 0.0 && step <= math::max(line_step * 2.2, previous.height + line_step * 0.9);
                if same_column && same_role && consecutive {
                    run.push(candidate);
                    last = candidate;
                }
            }
            if (run.len() as f64) < minimum_run {
                continue;
            }
            // Bulleted or numbered lines are a list drawn line by line: the same fault.
            for entry in &run {
                used[*entry] = true;
            }
            let numbers: Vec<String> = run.iter().map(|entry| shape_text(lines[*entry].entry)).collect();
            issues.push(json!({
                "code": "text_fragmentation",
                "severity": "info",
                "confidence": "inferred",
                "path": format!("/slide[{}]/shape[{}]", text_of(lines[start].entry.get("slide")), text_of(lines[start].entry.get("shape"))),
                "message": format!(
                    "{} single-line text boxes may form one paragraph (shapes {}). Their relationship is unknown; inspect whether they should reflow together before merging.",
                    run.len(),
                    numbers.join(", ")
                ),
                "shapes": run.iter().map(|entry| lines[*entry].entry.get("shape").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>(),
            }));
        }
    }
    issues
}

/// An array element's text in `join`: absent and null read as empty.
fn shape_text(entry: &Value) -> String {
    entry.get("shape").filter(|value| !value.is_null()).map(mixdog_js::value_to_string).unwrap_or_default()
}

struct Solid<'a> {
    entry: &'a Value,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

struct Group {
    axis: f64,
    thickness: f64,
    shapes: Vec<usize>,
}

/// Four or more equal-thickness shapes on one axis, of lengths that differ.
fn series(
    solids: &[Solid],
    minimum_bars: f64,
    axis_of: impl Fn(&Solid) -> f64,
    thickness_of: impl Fn(&Solid) -> f64,
    length_of: impl Fn(&Solid) -> f64,
) -> Option<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for (at, shape) in solids.iter().enumerate() {
        let found = groups
            .iter_mut()
            .find(|entry| near(axis_of(shape), entry.axis, 3.0) && near(thickness_of(shape), entry.thickness, math::max(3.0, entry.thickness * 0.2)));
        match found {
            Some(group) => group.shapes.push(at),
            None => groups.push(Group { axis: axis_of(shape), thickness: thickness_of(shape), shapes: vec![at] }),
        }
    }
    groups.into_iter().find(|group| {
        if (group.shapes.len() as f64) < minimum_bars {
            return false;
        }
        let lengths: Vec<f64> = group.shapes.iter().map(|at| length_of(&solids[*at])).collect();
        let distinct: HashSet<String> = lengths.iter().map(|value| number_to_string(math::round(value / 4.0))).collect();
        let longest = lengths.iter().copied().fold(f64::NEG_INFINITY, math::max);
        let shortest = lengths.iter().copied().fold(f64::INFINITY, math::min);
        distinct.len() >= 3 && longest / math::max(1.0, shortest) >= 1.3
    })
}

/// `reviewDeadVectorChart(content, boxes, { minimumBars })`: a bar chart drawn from rectangles. Four or more filled,
/// text-free shapes share a baseline (columns) or a left edge (bars), match in thickness, and vary in length, on a slide
/// with no native chart frame.
pub fn review_dead_vector_chart(content: &[Value], boxes: &[Value], minimum_bars: f64) -> Vec<Value> {
    let mut issues = Vec::new();
    let text_shapes: HashSet<String> = boxes.iter().map(|entry| format!("{}:{}", text_of(entry.get("slide")), text_of(entry.get("shape")))).collect();
    for (_, entries) in by_slide(content, |entry| field(entry, "slide")) {
        if entries.iter().any(|entry| entry.get("kind").and_then(Value::as_str) == Some("p:graphicFrame")) {
            continue;
        }
        let solids: Vec<Solid> = entries
            .iter()
            .filter(|entry| {
                entry.get("kind").and_then(Value::as_str) == Some("p:sp")
                    && !text_shapes.contains(&format!("{}:{}", text_of(entry.get("slide")), text_of(entry.get("shape"))))
                    && field(entry, "width") > 4.0
                    && field(entry, "height") > 4.0
            })
            .map(|entry| Solid { entry, left: field(entry, "left"), top: field(entry, "top"), width: field(entry, "width"), height: field(entry, "height") })
            .collect();
        if (solids.len() as f64) < minimum_bars {
            continue;
        }
        let columns = series(&solids, minimum_bars, |shape| shape.top + shape.height, |shape| shape.width, |shape| shape.height);
        let bars = if columns.is_some() { None } else { series(&solids, minimum_bars, |shape| shape.left, |shape| shape.height, |shape| shape.width) };
        let is_columns = columns.is_some();
        let Some(found) = columns.or(bars) else { continue };
        issues.push(json!({
            "code": "dead_vector_chart",
            "path": format!("/slide[{}]/shape[{}]", text_of(solids[found.shapes[0]].entry.get("slide")), text_of(solids[found.shapes[0]].entry.get("shape"))),
            "message": format!(
                "{} rectangles of varying {} draw a {} chart by hand; use a native chart (addChart / the kit's chart()) so the data stays editable.",
                found.shapes.len(),
                if is_columns { "height on one baseline" } else { "width on one left edge" },
                if is_columns { "column" } else { "bar" }
            ),
            "shapes": found.shapes.iter().map(|at| solids[*at].entry.get("shape").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>(),
        }));
    }
    issues
}
