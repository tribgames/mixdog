//! `authoring/pptx-receipt.mjs`: the composition receipt, what each saved slide actually carries, read from the
//! snapshot after a script authored the deck and handed back beside the render. It is information, never a gate: the
//! author compares it with the plan line and answers a deck-wide zero or a contradicted promise with a reason or a fix
//! (pptx skill, section 2 step 7). Counts are not quotas.
//!
//! The snapshot (`{ slides: [{ index, background, shapes: [...] }], slideWidth?, slideHeight? }`, portable or Office
//! COM) and every receipt are JSON values with the key order Node writes, so the figures and the wording are Node's.
//! The rendered air of `quality/render-air.mjs` joins through [`attach_rendered_air`]; what a session has already sent is
//! held in a [`DeliveredReceipt`] that [`receipt_for_delivery`] reads and replaces.

use mixdog_js::{is_js_space, js_trim, json_number, json_stringify, math, number_to_string, string_to_number, to_number, to_number_of, value_to_string};
use mixdog_office_base::values::truthy;
use mixdog_office_design::discipline::{is_picture_shape, relative_luminance};
use mixdog_office_quality::render_air::{Air, Balance};
use mixdog_ooxml::relations::{RelationBox, rectangle_gap};
use serde_json::{Map, Value, json};

use crate::brief::planned_carrier_gaps;

/// The page the shapes sit on, in points: the deck's 13.33 x 7.5 in unless the document names its slide size (a PDF's
/// designed pages are a sheet).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Page {
    pub width: f64,
    pub height: f64,
}

/// The wide canvas (`WIDE_CANVAS`).
pub const WIDE_CANVAS: Page = Page { width: 960.0, height: 540.0 };

/// `canvasOf(document)`.
pub fn canvas_of(document: &Value) -> Page {
    let (width, height) = (to_number_of(field(document, "slideWidth")), to_number_of(field(document, "slideHeight")));
    if width > 0.0 && height > 0.0 { Page { width, height } } else { WIDE_CANVAS }
}

// JSON reading, as the script reads it

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

fn field_of<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    value.and_then(|inner| field(inner, key))
}

/// `Number(value) || 0`.
fn number_or_zero(value: Option<&Value>) -> f64 {
    let number = to_number_of(value);
    if number.is_nan() { 0.0 } else { number }
}

/// `String(value || '')`.
fn text_or_empty(value: Option<&Value>) -> String {
    match value {
        Some(inner) if truthy(inner) => value_to_string(inner),
        _ => String::new(),
    }
}

/// `Number(x.toFixed(digits))`.
fn fixed(x: f64, digits: usize) -> f64 {
    string_to_number(&math::to_fixed(x, digits))
}

/// `asList`: nothing is an empty list, a list is itself, anything else a list of one.
fn as_list(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
    }
}

fn six_hex(text: &str) -> bool {
    text.chars().count() == 6 && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// The distinct numbers of a list in first-seen order (`[...new Set(list)]`).
fn distinct(list: impl IntoIterator<Item = f64>) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    for number in list {
        if !out.contains(&number) {
            out.push(number);
        }
    }
    out
}

fn distinct_text(list: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for text in list {
        if !out.contains(&text) {
            out.push(text);
        }
    }
    out
}

/// `.sort((a, b) => a - b)` of finite numbers.
fn ascending(mut list: Vec<f64>) -> Vec<f64> {
    list.sort_by(|a, b| a.total_cmp(b));
    list
}

fn numbers(list: &[f64]) -> Value {
    Value::Array(list.iter().map(|number| json_number(*number)).collect())
}

fn strings(list: &[String]) -> Value {
    Value::Array(list.iter().cloned().map(Value::String).collect())
}

fn optional(number: Option<f64>) -> Value {
    number.map_or(Value::Null, json_number)
}

// colour

fn background_role(slide: &Value) -> &'static str {
    let Some(luminance) = relative_luminance(&text_or_empty(field_of(field(slide, "background"), "color"))) else {
        return "";
    };
    if luminance < 0.2 {
        "dark"
    } else if luminance > 0.6 {
        "light"
    } else {
        "mid"
    }
}

fn saturation(hex: &str) -> f64 {
    let value = hex.strip_prefix('#').unwrap_or(hex);
    if !six_hex(value) {
        return 0.0;
    }
    let channels: Vec<f64> = (0..3).map(|at| f64::from(u8::from_str_radix(&value[at * 2..at * 2 + 2], 16).unwrap_or(0))).collect();
    let max = channels.iter().copied().fold(f64::MIN, f64::max);
    let min = channels.iter().copied().fold(f64::MAX, f64::min);
    if max != 0.0 { (max - min) / max } else { 0.0 }
}

/// `bgrHex`: the `RRGGBB` of a COM colour long (blue in the high byte).
fn bgr_hex(rgb: f64) -> String {
    let part = |value: f64| format!("{:02X}", math::round(value) as u64);
    format!("{}{}{}", part(rgb % 256.0), part(math::floor(rgb / 256.0) % 256.0), part(math::floor(rgb / 65536.0) % 256.0))
}

/// A field that owns the page: a dark or saturated surface over three fifths of the canvas is what a reader sees as a
/// beat (a cover, a section mark, a claim on a field), whatever the slide's own background says.
fn is_beat_field(fill: &str, area: f64, page: Page) -> bool {
    if fill.is_empty() || area < page.width * page.height * 0.6 {
        return false;
    }
    relative_luminance(fill).is_some_and(|luminance| luminance < 0.35) || saturation(fill) > 0.35
}

/// The surface colour of a shape: the portable snapshot's hex, or the COM snapshot's BGR long when the fill is visible
/// and not fully transparent. Empty when it has none.
fn surface_color(shape: &Value) -> String {
    let hex = text_or_empty(field_of(field(shape, "fill"), "color")).to_uppercase();
    if six_hex(&hex) {
        return hex;
    }
    let visible = field(shape, "fillVisible");
    if visible == Some(&Value::Bool(false)) || to_number_of(field(shape, "fillTransparency")) >= 1.0 {
        return String::new();
    }
    let rgb = to_number_of(field(shape, "fillColor"));
    if !rgb.is_finite() || rgb < 0.0 || visible != Some(&Value::Bool(true)) {
        return String::new();
    }
    bgr_hex(rgb)
}

/// The text colours of a shape: the portable snapshot's run colours minus the shape's own surface, or the COM run
/// colours (BGR longs; a mixed range reports a negative sentinel, which is skipped).
fn text_colors_of(shape: &Value) -> Vec<String> {
    let surface = surface_color(shape);
    let listed: Vec<String> = as_list(field(shape, "colors"))
        .into_iter()
        .map(|color| value_to_string(color).to_uppercase())
        .filter(|color| six_hex(color) && *color != surface)
        .collect();
    if !listed.is_empty() {
        return listed;
    }
    let longs: Vec<f64> = as_list(field_of(field(shape, "runs"), "colors")).into_iter().map(to_number).collect();
    if longs.is_empty() {
        // Both snapshots name font.color as RRGGBB ("111827"), which `Number` would misread as a BGR long.
        let color = field_of(field(shape, "font"), "color");
        if let Some(Value::Number(number)) = color {
            let number = number.as_f64().unwrap_or(f64::NAN);
            return if number.is_finite() && number >= 0.0 { vec![bgr_hex(number)] } else { Vec::new() };
        }
        let text = match color {
            None | Some(Value::Null) => String::new(),
            Some(inner) => value_to_string(inner),
        };
        let hex = text.strip_prefix('#').unwrap_or(&text).to_uppercase();
        return if six_hex(&hex) { vec![hex] } else { Vec::new() };
    }
    distinct_text(longs.into_iter().filter(|rgb| rgb.is_finite() && *rgb >= 0.0).map(bgr_hex))
}

/// The type sizes of a shape: every run size the portable or COM snapshot lists, else the box's font size.
fn type_sizes_of(shape: &Value) -> Vec<f64> {
    let listed: Vec<f64> =
        as_list(field(shape, "sizes")).into_iter().chain(as_list(field_of(field(shape, "runs"), "sizes"))).map(to_number).filter(|size| *size > 0.0).collect();
    if !listed.is_empty() {
        return distinct(listed);
    }
    let size = to_number_of(field_of(field(shape, "font"), "size"));
    if size > 0.0 { vec![size] } else { Vec::new() }
}

/// Page chrome (a slide-number placeholder from the master) is not the author's type or colour.
fn is_chrome(shape: &Value) -> bool {
    field(shape, "placeholder").is_some_and(truthy) || to_number_of(field(shape, "type")) == 14.0
}

fn has_text(shape: &Value) -> bool {
    !js_trim(&text_or_empty(field(shape, "text"))).is_empty()
}

// spec carriers

/// Spec carriers (kit.md section 1 SPEC): the kit signs a badge, a callout, a chevron stage, a stat numeral or a table
/// with its spec name and variant (`mixdog-spec:badge:positive`); the receipt reads the signature back: how many of
/// each the slide holds, in which variants, and with what anatomy (type sizes and face), so the deck can see whether the
/// third callout is the first's. One anatomy per carrier is the spec kept; two is a per-call override to explain.
const SPEC_PREFIX: &str = "mixdog-spec:";

#[derive(Default)]
struct SpecEntry {
    count: usize,
    variants: Vec<String>,
    anatomies: Vec<String>,
}

type Specs = Vec<(String, SpecEntry)>;

fn spec_of(shape: &Value) -> Option<(String, String)> {
    let name = text_or_empty(field(shape, "name"));
    let rest = name.strip_prefix(SPEC_PREFIX)?;
    let mut parts = rest.split(':');
    let spec = parts.next().unwrap_or_default();
    (!spec.is_empty()).then(|| (spec.to_owned(), parts.next().unwrap_or_default().to_owned()))
}

fn anatomy_of(shape: &Value) -> String {
    let sizes = ascending(type_sizes_of(shape)).into_iter().map(number_to_string).collect::<Vec<_>>().join("/");
    let face = match field(shape, "fonts") {
        Some(Value::Array(fonts)) => fonts.first(),
        _ => field_of(field(shape, "font"), "name"),
    };
    let face = face.filter(|value| truthy(value)).map(value_to_string);
    [Some(sizes).filter(|sizes| !sizes.is_empty()), face].into_iter().flatten().collect::<Vec<_>>().join("|")
}

fn note_spec(specs: &mut Specs, shape: &Value) {
    let Some((spec, variant)) = spec_of(shape) else { return };
    let at = specs.iter().position(|(name, _)| *name == spec).unwrap_or_else(|| {
        specs.push((spec, SpecEntry::default()));
        specs.len() - 1
    });
    let entry = &mut specs[at].1;
    entry.count += 1;
    if !variant.is_empty() && !entry.variants.contains(&variant) {
        entry.variants.push(variant);
    }
    let anatomy = anatomy_of(shape);
    if !anatomy.is_empty() && !entry.anatomies.contains(&anatomy) {
        entry.anatomies.push(anatomy);
    }
}

const CELL: f64 = 5.0;

/// A shape's footprint; `id` tells which shape it is (a box is the same box by `id`, as an object is by identity).
#[derive(Clone, Copy, Debug)]
struct Frame {
    id: usize,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

impl Frame {
    fn area(&self) -> f64 {
        self.width * self.height
    }

    fn bottom(&self) -> f64 {
        self.top + self.height
    }

    fn right(&self) -> f64 {
        self.left + self.width
    }

    fn relation_box(&self) -> RelationBox {
        RelationBox { slide: 0.0, shape: 0.0, left: self.left, top: self.top, width: self.width, height: self.height, relation: None, relation_error: None }
    }
}

fn is_in(list: &[Frame], frame: &Frame) -> bool {
    list.iter().any(|other| other.id == frame.id)
}

fn geometry_of(shape: &Value) -> [f64; 4] {
    [to_number_of(field(shape, "left")), to_number_of(field(shape, "top")), to_number_of(field(shape, "width")), to_number_of(field(shape, "height"))]
}

fn footprint(shape: &Value, id: usize) -> Option<Frame> {
    let [left, top, width, height] = geometry_of(shape);
    if ![left, top, width, height].iter().all(|n| n.is_finite()) || width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(Frame { id, left, top, width, height })
}

/// A hairline or a rule has no area (cx or cy = 0) and still bounds the labels beside it.
fn extent(shape: &Value) -> Option<Frame> {
    let [left, top, width, height] = geometry_of(shape);
    if ![left, top, width, height].iter().all(|n| n.is_finite()) || width < 0.0 || height < 0.0 || (width == 0.0 && height == 0.0) {
        return None;
    }
    Some(Frame { id: usize::MAX, left, top, width, height })
}

struct Raster {
    cells: Vec<u8>,
    cols: isize,
    rows: isize,
}

fn raster(frames: &[Frame], page: Page) -> Raster {
    let cols = math::ceil(page.width / CELL) as isize;
    let rows = math::ceil(page.height / CELL) as isize;
    let mut cells = vec![0_u8; (cols.max(0) * rows.max(0)) as usize];
    for frame in frames {
        let x0 = math::max(0.0, math::floor(frame.left / CELL)) as isize;
        let x1 = math::min(cols as f64, math::ceil(frame.right() / CELL)) as isize;
        let y0 = math::max(0.0, math::floor(frame.top / CELL)) as isize;
        let y1 = math::min(rows as f64, math::ceil(frame.bottom() / CELL)) as isize;
        for y in y0..y1 {
            for x in x0..x1 {
                cells[(y * cols + x) as usize] = 1;
            }
        }
    }
    Raster { cells, cols, rows }
}

/// `airOf(grid, x0, y0, x1, y1)`: the share of the window no box covers.
fn air_of(grid: &Raster, x0: isize, y0: isize, x1: isize, y1: isize) -> f64 {
    let mut covered = 0_u32;
    for y in y0..y1 {
        for x in x0..x1 {
            covered += u32::from(grid.cells[(y * grid.cols + x) as usize]);
        }
    }
    let total = (x1 - x0) * (y1 - y0);
    if total != 0 { fixed(1.0 - f64::from(covered) / total as f64, 2) } else { 1.0 }
}

fn whole_air(grid: &Raster) -> f64 {
    air_of(grid, 0, 0, grid.cols, grid.rows)
}

/// Values within `tolerance` pt of their predecessor form one cluster.
fn clusters(values: Vec<f64>, tolerance: f64) -> Vec<Vec<f64>> {
    let mut out: Vec<Vec<f64>> = Vec::new();
    for value in ascending(values) {
        if let Some(last) = out.last_mut().filter(|last| value - last[last.len() - 1] <= tolerance) {
            last.push(value);
        } else {
            out.push(vec![value]);
        }
    }
    out
}

/// Text boxes sharing a left edge (within 6 pt) form one column; a text box no other box aligns with is stray. Right
/// edges are read the same way: a box whose left edge shares a column but whose right edge shares nothing is a width
/// that drifted (a title 0.2 in wider than the prose under it): the reader sees a ragged column.
struct Edges {
    columns: usize,
    stray: usize,
    right_edges: usize,
    right_stray: usize,
}

fn left_edges(boxes: &[Frame]) -> Edges {
    let lefts = clusters(boxes.iter().map(|b| b.left).collect(), 6.0);
    let rights = clusters(boxes.iter().map(Frame::right).collect(), 6.0);
    Edges {
        columns: lefts.len(),
        stray: lefts.iter().filter(|cluster| cluster.len() == 1).count(),
        right_edges: rights.len(),
        right_stray: rights.iter().filter(|cluster| cluster.len() == 1).count(),
    }
}

/// Vertical gaps: for every box, the space to the nearest box below it that overlaps it horizontally, in inches
/// rounded to 0.05, when the two do not touch and sit within 1.5 in. The distinct values are the slide's spacing
/// vocabulary: a deck with two spacing steps reads as two values, a hand-spaced deck as a spread of them
/// (composition.md section 6). Numbers only; the plan line decides what a gap means.
fn vertical_gaps(boxes: &[Frame]) -> Vec<f64> {
    let mut values = Vec::new();
    for frame in boxes {
        let bottom = frame.bottom();
        let mut nearest: Option<&Frame> = None;
        for other in boxes {
            if other.id == frame.id || other.top < bottom - 1.0 {
                continue;
            }
            let overlap = math::min(frame.right(), other.right()) - math::max(frame.left, other.left);
            if overlap <= 0.0 {
                continue;
            }
            if nearest.is_none_or(|best| other.top < best.top) {
                nearest = Some(other);
            }
        }
        let Some(nearest) = nearest else { continue };
        let gap = (nearest.top - bottom) / 72.0;
        if gap > 0.01 && gap <= 1.5 {
            values.push(fixed(math::round(gap / 0.05) * 0.05, 2));
        }
    }
    ascending(distinct(values))
}

/// Visual centroid: the area-weighted centre of every shape that is not a canvas-wide surface, in canvas units
/// [0, 1]; offset is its ellipse-normalised distance from the canvas centre with a horizontal tolerance of 0.05 and a
/// vertical one of 0.15 (a sideways drift reads first, as in AeSlides' imbalance metric). Both are numbers the author
/// weighs; a breathing slide may sit off centre on purpose.
fn centroid_of(boxes: &[Frame], page: Page) -> Option<([f64; 2], f64)> {
    let (mut area, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for frame in boxes {
        let a = frame.area();
        if a >= page.width * page.height * 0.9 {
            continue;
        }
        area += a;
        sx += a * (frame.left + frame.width / 2.0);
        sy += a * (frame.top + frame.height / 2.0);
    }
    if area == 0.0 {
        return None;
    }
    let (x, y) = (sx / area / page.width, sy / area / page.height);
    let (dx, dy) = ((x - 0.5) / 0.05, (y - 0.5) / 0.15);
    let offset = f64::sqrt(dx * dx + dy * dy);
    Some(([fixed(x, 2), fixed(y, 2)], fixed(offset, 1)))
}

/// Body top: the top edge (inches) of the first element below the largest type, where the page's content zone begins.
/// Read across the deck it shows whether content slides share one body top. Body fill: how much of the zone under the
/// title (down to the lower safe margin) the content spans, as a share: a dense slide whose content stops halfway
/// reads as a hollow; a breathing slide is meant to.
fn body_top_of(boxes: &[Frame], title: Option<&Frame>, page: Page) -> (Option<f64>, Option<f64>) {
    let Some(title) = title else { return (None, None) };
    let title_bottom = title.bottom();
    let below: Vec<&Frame> =
        boxes.iter().filter(|frame| frame.id != title.id && frame.top >= title_bottom - 2.0 && frame.area() < page.width * page.height * 0.9).collect();
    if below.is_empty() {
        return (None, None);
    }
    let top = below.iter().map(|frame| frame.top).fold(f64::INFINITY, f64::min);
    let bottom = below.iter().map(|frame| frame.bottom()).fold(f64::NEG_INFINITY, f64::max);
    let zone = page.height - 0.5 * 72.0 - top;
    (Some(fixed(top / 72.0, 2)), (zone > 0.0).then(|| fixed(f64::min(1.0, (bottom - top) / zone), 2)))
}

/// A surface field is a promise: the reader takes a tinted plane as a zone that holds something. `fieldFill` is the
/// share of each field of 6% of the canvas or more (a full-page background is not one) that content actually covers,
/// lowest first. Neither `air` nor `quadrantAir` can say this: the field's own footprint fills the very quadrant it
/// leaves empty.
fn field_fill_of(surfaces: &[Frame], grid: &Raster, page: Page) -> Vec<f64> {
    let canvas = page.width * page.height;
    let mut shares: Vec<f64> = surfaces
        .iter()
        .filter(|frame| frame.area() >= canvas * 0.06 && frame.area() < canvas * 0.9)
        .map(|frame| {
            let x0 = math::max(0.0, math::floor(frame.left / CELL)) as isize;
            let y0 = math::max(0.0, math::floor(frame.top / CELL)) as isize;
            let x1 = math::min(grid.cols as f64, math::ceil(frame.right() / CELL)) as isize;
            let y1 = math::min(grid.rows as f64, math::ceil(frame.bottom() / CELL)) as isize;
            fixed(1.0 - air_of(grid, x0, y0, x1, y1), 2)
        })
        .collect();
    shares.sort_by(|a, b| a.total_cmp(b));
    shares.truncate(3);
    shares
}

// reading the shapes of a slide

#[derive(Default)]
struct Counts {
    charts: usize,
    tables: usize,
    pictures: usize,
    groups: usize,
    text_boxes: usize,
    drawn: usize,
    fields: usize,
    lines: usize,
    largest_text: f64,
    chars: usize,
}

struct Read<'a> {
    counts: Counts,
    covered: f64,
    beat_field: bool,
    presets: Vec<String>,
    text_boxes: Vec<Frame>,
    visuals: Vec<Frame>,
    /// What the reader reads as content: text, data, pictures, contours; not fields, lines or chrome.
    content: Vec<Frame>,
    /// The spacing vocabulary's units: text and data blocks (a contour is part of a device, not a block).
    blocks: Vec<Frame>,
    /// Tinted planes and cards: the zones a reader expects to hold something.
    surfaces: Vec<Frame>,
    /// Contours and connectors: the parts of a drawn construction (a diagram reads by its extent).
    constructs: Vec<Frame>,
    fills: Vec<(String, f64)>,
    title_box: Option<Frame>,
    seen: Vec<&'a Value>,
    specs: Specs,
}

/// A vector the kit drew (an icon, a motif) is a device the page carries, not a picture the page shows: the writer
/// names it `mixdog-svg:<svg>` and the normaliser renames it "Icon" once the SVG is attached. A raster the kit drew as
/// a device with no vector source (the beat's sphere) is named `mixdog-device:<kind>` and reads the same way, so a
/// cover with its object stays a beat.
fn is_device_picture(shape: &Value) -> bool {
    let name = text_or_empty(field(shape, "name"));
    is_picture_shape(shape) && (name.starts_with("mixdog-svg:") || name.starts_with("mixdog-device:") || name == "Icon")
}

/// A chart, table, picture or group reads the same way: it covers canvas and counts as a visual, as content, and as one
/// block of the spacing vocabulary.
fn count_carrier(read: &mut Read, area: f64, frame: Option<Frame>) {
    read.covered += area;
    if let Some(frame) = frame {
        read.visuals.push(frame);
        read.content.push(frame);
        read.blocks.push(frame);
    }
}

/// One pass over the slide's shapes: counts them and sorts their footprints into the vocabularies the observations read.
fn read_shapes(shapes: &[Value], page: Page) -> Read<'_> {
    let mut read = Read {
        counts: Counts::default(),
        covered: 0.0,
        beat_field: false,
        presets: Vec::new(),
        text_boxes: Vec::new(),
        visuals: Vec::new(),
        content: Vec::new(),
        blocks: Vec::new(),
        surfaces: Vec::new(),
        constructs: Vec::new(),
        fills: Vec::new(),
        title_box: None,
        seen: Vec::new(),
        specs: Vec::new(),
    };
    for (id, shape) in shapes.iter().enumerate() {
        if field(shape, "placeholder").is_some_and(truthy) && !has_text(shape) {
            continue;
        }
        read.seen.push(shape);
        let area = number_or_zero(field(shape, "width")) * number_or_zero(field(shape, "height"));
        let frame = footprint(shape, id);
        let fill = surface_color(shape);
        if !fill.is_empty() && frame.is_some() {
            match read.fills.iter_mut().find(|(color, _)| *color == fill) {
                Some(slot) => slot.1 += area,
                None => read.fills.push((fill.clone(), area)),
            }
        }
        if field(shape, "chart").is_some_and(truthy) {
            read.counts.charts += 1;
            count_carrier(&mut read, area, frame);
            continue;
        }
        if field(shape, "table").is_some_and(truthy) {
            read.counts.tables += 1;
            note_spec(&mut read.specs, shape);
            count_carrier(&mut read, area, frame);
            continue;
        }
        if is_device_picture(shape) {
            read.counts.drawn += 1;
            read.covered += area;
            read.visuals.extend(frame);
            continue;
        }
        if is_picture_shape(shape) {
            read.counts.pictures += 1;
            count_carrier(&mut read, area, frame);
            continue;
        }
        if field(shape, "group").is_some_and(truthy) {
            read.counts.groups += 1;
            count_carrier(&mut read, area, frame);
            continue;
        }
        if has_text(shape) {
            read_text_box(&mut read, shape, frame, area);
            continue;
        }
        read_drawn_shape(&mut read, shape, frame, area, &fill, page);
    }
    read
}

fn read_text_box(read: &mut Read, shape: &Value, frame: Option<Frame>, area: f64) {
    read.counts.text_boxes += 1;
    note_spec(&mut read.specs, shape);
    let size = number_or_zero(field_of(field(shape, "font"), "size"));
    if size > read.counts.largest_text {
        read.counts.largest_text = size;
        read.title_box = frame;
    }
    let chrome = is_chrome(shape);
    if let Some(frame) = frame {
        read.text_boxes.push(frame);
        if !chrome {
            read.content.push(frame);
            read.blocks.push(frame);
        }
    }
    if !chrome {
        read.counts.chars += collapsed_length(&text_or_empty(field(shape, "text")));
    }
    read.covered += area;
}

fn read_drawn_shape(read: &mut Read, shape: &Value, frame: Option<Frame>, area: f64, fill: &str, page: Page) {
    read.counts.drawn += 1;
    read.visuals.extend(frame);
    let geometry = text_or_empty(field(shape, "geometry"));
    if geometry == "line" || geometry.contains("Connector") {
        read.counts.lines += 1;
        if let Some(span) = frame.or_else(|| extent(shape)) {
            read.constructs.push(span);
        }
    } else if geometry == "rect" || geometry == "roundRect" {
        read.counts.fields += 1;
        read.covered += area;
        if let (Some(frame), false) = (frame, fill.is_empty()) {
            read.surfaces.push(frame);
        }
        if is_beat_field(fill, area, page) {
            read.beat_field = true;
        }
    } else if !geometry.is_empty() {
        if !read.presets.contains(&geometry) {
            read.presets.push(geometry);
        }
        read.covered += area;
        if let Some(frame) = frame {
            read.content.push(frame);
            read.constructs.push(frame);
        }
    }
}

/// `String(text).replace(/\s+/g, ' ').trim().length`: the UTF-16 length of the text with every run of white space as
/// one space.
fn collapsed_length(text: &str) -> usize {
    let mut collapsed = String::new();
    let mut in_space = false;
    for c in text.chars() {
        if is_js_space(c) {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(c);
            in_space = false;
        }
    }
    js_trim(&collapsed).encode_utf16().count()
}

/// Page grammar (composition.md section 7): a beat is a dark page or one a dark or saturated field owns; an evidence
/// page carries a chart, a table, a picture, a group, a stat, or a drawn construction (three or more contours and
/// connectors); the rest is a text page. The reference decks run beats on one page in eight and evidence on two of
/// three; the deck's shares sit in `deck.shape` and the sequence in `deck.rhythm.grammar`. Evidence first: a chart on a
/// dark page is an evidence page of a dark deck, not a beat.
fn page_grammar(background: &str, read: &Read) -> &'static str {
    let counts = &read.counts;
    let named = |name: &str| read.specs.iter().any(|(spec, _)| spec == name);
    let evidence = counts.charts + counts.tables + counts.pictures + counts.groups > 0
        || read.constructs.len() >= 3
        || named("stat")
        || named("structure")
        || named("chevrons");
    if evidence {
        "evidence"
    } else if background == "dark" || read.beat_field {
        "beat"
    } else {
        "text"
    }
}

/// Diagram labels (small text bound to a contour or connector: a node's name, an axis tick, a dumbbell value, a legend
/// entry) belong to their device, not to the page's columns and spacing steps: they leave the alignment and gap
/// readings and are counted instead.
fn diagram_labels(text_boxes: &[Frame], constructs: &[Frame]) -> Vec<Frame> {
    text_boxes
        .iter()
        .filter(|frame| {
            frame.width <= 2.5 * 72.0
                && frame.height <= 0.4 * 72.0
                && constructs.iter().any(|construct| rectangle_gap(&frame.relation_box(), &construct.relation_box()) <= 0.3 * 72.0)
        })
        .copied()
        .collect()
}

/// Presence: the share of the canvas the largest carrier takes: a chart, table, picture, group, or a drawn
/// construction (three or more contours and connectors read as one object by their extent), never a text box or a
/// tinted plane. Under a quarter of the canvas is what the reader sees as "a small chart beside a lot of copy"; 0
/// means the page carries type alone.
fn presence_of(read: &Read, canvas: f64) -> f64 {
    let largest = read.content.iter().filter(|frame| !is_in(&read.text_boxes, frame)).map(Frame::area).fold(0.0, f64::max);
    let construct_area = if read.constructs.len() >= 3 {
        let right = read.constructs.iter().map(Frame::right).fold(f64::NEG_INFINITY, f64::max);
        let left = read.constructs.iter().map(|frame| frame.left).fold(f64::INFINITY, f64::min);
        let bottom = read.constructs.iter().map(Frame::bottom).fold(f64::NEG_INFINITY, f64::max);
        let top = read.constructs.iter().map(|frame| frame.top).fold(f64::INFINITY, f64::min);
        (right - left) * (bottom - top)
    } else {
        0.0
    };
    fixed(f64::min(1.0, f64::max(largest, construct_area) / canvas), 2)
}

fn observe(read: &Read, labels: &[Frame], page: Page) -> Option<Value> {
    let boxes: Vec<Frame> = read.seen.iter().enumerate().filter_map(|(at, shape)| footprint(shape, at)).collect();
    if boxes.is_empty() {
        return None;
    }
    let authored: Vec<&Value> = read.seen.iter().copied().filter(|shape| !is_chrome(shape)).collect();
    let type_set = ascending(distinct(authored.iter().flat_map(|shape| type_sizes_of(shape))));
    let text_colors = distinct_text(authored.iter().filter(|shape| has_text(shape)).flat_map(|shape| text_colors_of(shape)));
    let all = raster(&boxes, page);
    let inner = raster(&read.content, page);
    let centroid = centroid_of(&boxes, page);
    let title = read.title_box.map(|title| {
        read.content.iter().find(|frame| frame.left == title.left && frame.top == title.top && frame.width == title.width).copied().unwrap_or(title)
    });
    let (body_top, body_fill) = body_top_of(&read.content, title.as_ref(), page);
    let (mid_x, mid_y) = (all.cols / 2, all.rows / 2);
    let canvas = page.width * page.height;
    let mut fills: Vec<(&String, f64)> = read.fills.iter().map(|(color, area)| (color, fixed(area / canvas, 2))).filter(|(_, share)| *share > 0.0).collect();
    fills.sort_by(|a, b| b.1.total_cmp(&a.1));
    fills.truncate(3);
    let presence = presence_of(read, canvas);
    let edges = left_edges(&read.text_boxes.iter().filter(|frame| !is_in(labels, frame)).copied().collect::<Vec<_>>());
    let quadrants = |grid: &Raster| {
        numbers(&[
            air_of(grid, 0, 0, mid_x, mid_y),
            air_of(grid, mid_x, 0, grid.cols, mid_y),
            air_of(grid, 0, mid_y, mid_x, grid.rows),
            air_of(grid, mid_x, mid_y, grid.cols, grid.rows),
        ])
    };
    let mut out = Map::new();
    out.insert("air".into(), json_number(whole_air(&all)));
    out.insert("quadrantAir".into(), quadrants(&all));
    out.insert("contentAir".into(), quadrants(&inner));
    out.insert("fieldFill".into(), numbers(&field_fill_of(&read.surfaces, &inner, page)));
    out.insert("largestShare".into(), json_number(fixed(boxes.iter().map(Frame::area).fold(f64::MIN, f64::max) / canvas, 2)));
    out.insert(
        "visualShare".into(),
        if read.visuals.is_empty() { json_number(0.0) } else { json_number(fixed(1.0 - whole_air(&raster(&read.visuals, page)), 2)) },
    );
    out.insert("presence".into(), json_number(presence));
    out.insert(
        "textColumns".into(),
        json!({
            "columns": edges.columns,
            "stray": edges.stray,
            "rightEdges": edges.right_edges,
            "rightStray": edges.right_stray,
            "labels": labels.len(),
        }),
    );
    out.insert("fills".into(), Value::Array(fills.iter().map(|(color, share)| json!({ "color": color, "share": json_number(*share) })).collect()));
    out.insert("largestTextTop".into(), optional(read.title_box.map(|title| fixed(title.top / 72.0, 2))));
    out.insert("bodyTop".into(), optional(body_top));
    out.insert("bodyFill".into(), optional(body_fill));
    if let Some((point, offset)) = centroid {
        out.insert("centroid".into(), numbers(&point));
        out.insert("centroidOffset".into(), json_number(offset));
    }
    let blocks: Vec<Frame> = read.blocks.iter().filter(|frame| !is_in(labels, frame)).copied().collect();
    out.insert("gaps".into(), numbers(&vertical_gaps(&blocks)));
    out.insert("typeSet".into(), numbers(&type_set));
    out.insert("textColors".into(), strings(&text_colors));
    Some(Value::Object(out))
}

/// `slideReceipt(slide, page)`: what one saved slide carries.
pub fn slide_receipt(slide: &Value, page: Page) -> Value {
    let shapes: &[Value] = field(slide, "shapes").and_then(Value::as_array).map_or(&[], Vec::as_slice);
    let background = background_role(slide);
    let read = read_shapes(shapes, page);
    let counts = &read.counts;
    let mut receipt = Map::new();
    receipt.insert("slide".into(), json_number(number_or_zero(field(slide, "index"))));
    receipt.insert("background".into(), json!(background));
    receipt.insert("charts".into(), json!(counts.charts));
    receipt.insert("tables".into(), json!(counts.tables));
    receipt.insert("pictures".into(), json!(counts.pictures));
    receipt.insert("groups".into(), json!(counts.groups));
    receipt.insert("textBoxes".into(), json!(counts.text_boxes));
    receipt.insert("drawn".into(), json!(counts.drawn));
    receipt.insert("fields".into(), json!(counts.fields));
    receipt.insert("lines".into(), json!(counts.lines));
    receipt.insert("presets".into(), strings(&read.presets));
    receipt.insert("largestText".into(), json_number(counts.largest_text));
    receipt.insert("chars".into(), json!(counts.chars));
    receipt.insert("coverage".into(), json_number(f64::min(1.0, fixed(read.covered / (page.width * page.height), 2))));
    receipt.insert("grammar".into(), json!(page_grammar(background, &read)));
    if !read.specs.is_empty() {
        let mut specs = Map::new();
        for (name, entry) in &read.specs {
            specs.insert(name.clone(), json!({ "count": entry.count, "variants": strings(&entry.variants), "anatomies": strings(&entry.anatomies) }));
        }
        receipt.insert("specs".into(), Value::Object(specs));
    }
    if let Some(observed) = observe(&read, &diagram_labels(&read.text_boxes, &read.constructs), page) {
        receipt.insert("observe".into(), observed);
    }
    Value::Object(receipt)
}

// the deck

fn count_of(slide: &Value, key: &str) -> f64 {
    number_or_zero(field(slide, key))
}

fn observed_field<'a>(slide: &'a Value, key: &str) -> Option<&'a Value> {
    field_of(field(slide, "observe"), key)
}

/// `observe.<key>[0] ?? null`.
fn first_or_null(slide: &Value, key: &str) -> Value {
    match observed_field(slide, key) {
        Some(Value::Array(items)) => items.first().filter(|item| !item.is_null()).cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

/// `observe.<key> ?? null`.
fn observed_or_null(slide: &Value, key: &str) -> Value {
    observed_field(slide, key).cloned().unwrap_or(Value::Null)
}

fn as_numbers(value: Option<&Value>) -> Vec<f64> {
    value.and_then(Value::as_array).map_or_else(Vec::new, |items| items.iter().map(to_number).collect())
}

fn merge_numbers(slides: &[&Value], key: &str) -> Vec<f64> {
    ascending(distinct(slides.iter().flat_map(|slide| as_numbers(observed_field(slide, key)))))
}

/// Spec carriers across the deck: how many, on how many slides, in which variants, and the distinct anatomies.
fn deck_specs(slides: &[Value]) -> Map<String, Value> {
    let mut specs = Map::new();
    for slide in slides {
        let Some(Value::Object(entries)) = field(slide, "specs") else { continue };
        for (name, entry) in entries {
            let slot = specs.entry(name.clone()).or_insert_with(|| json!({ "count": 0, "slides": 0, "variants": [], "anatomies": [] }));
            slot["count"] = json_number(to_number_of(field(slot, "count")) + to_number_of(field(entry, "count")));
            slot["slides"] = json_number(to_number_of(field(slot, "slides")) + 1.0);
            for list in ["variants", "anatomies"] {
                for item in as_list(field(entry, list)) {
                    if let Some(Value::Array(known)) = slot.get_mut(list)
                        && !known.contains(item)
                    {
                        known.push(item.clone());
                    }
                }
            }
        }
    }
    specs
}

/// The deck read as a sequence: air per slide is the density rhythm, title tops the composition variety.
fn deck_rhythm(observed: &[&Value], brief: Option<&Value>) -> Map<String, Value> {
    let each = |build: &dyn Fn(&Value) -> Value| Value::Array(observed.iter().map(|slide| build(*slide)).collect());
    let mut rhythm = Map::new();
    rhythm.insert("air".into(), each(&|s| observed_or_null(s, "air")));
    rhythm.insert("largestTextTops".into(), each(&|s| observed_or_null(s, "largestTextTop")));
    rhythm.insert("centroidX".into(), each(&|s| first_or_null(s, "centroid")));
    rhythm.insert("bodyTops".into(), each(&|s| observed_or_null(s, "bodyTop")));
    rhythm.insert("bodyFills".into(), each(&|s| observed_or_null(s, "bodyFill")));
    rhythm.insert("fieldFills".into(), each(&|s| first_or_null(s, "fieldFill")));
    rhythm.insert("presence".into(), each(&|s| observed_or_null(s, "presence")));
    rhythm.insert("chars".into(), each(&|s| field(s, "chars").cloned().unwrap_or(Value::Null)));
    rhythm.insert("grammar".into(), each(&|s| field(s, "grammar").cloned().unwrap_or(Value::Null)));
    if let Some(plan) = brief.and_then(|brief| field(brief, "plan")).and_then(Value::as_array).filter(|plan| !plan.is_empty()) {
        let planned = |slide: &Value| {
            let number = field(slide, "slide");
            let line = plan.iter().find(|entry| match (field(entry, "slide"), number) {
                (Some(Value::Number(a)), Some(Value::Number(b))) => a.as_f64() == b.as_f64(),
                _ => false,
            });
            match line.and_then(|line| field(line, "rhythm")) {
                Some(rhythm) if truthy(rhythm) => rhythm.clone(),
                _ => Value::Null,
            }
        };
        rhythm.insert("planned".into(), each(&planned));
    }
    rhythm.insert("gapSet".into(), numbers(&merge_numbers(observed, "gaps")));
    rhythm.insert("typeSet".into(), numbers(&merge_numbers(observed, "typeSet")));
    let colors = distinct_text(observed.iter().flat_map(|slide| as_list(observed_field(slide, "textColors"))).map(value_to_string));
    rhythm.insert("textColors".into(), strings(&colors));
    rhythm.insert(
        "rightStray".into(),
        each(&|s| match field_of(observed_field(s, "textColumns"), "rightStray") {
            Some(value) if !value.is_null() => value.clone(),
            _ => json!(0),
        }),
    );
    rhythm
}

fn attach_missing_carrier(slides: &mut [Value], gap: &Value) {
    let wanted = match field(gap, "slide") {
        Some(Value::Number(number)) => number.as_f64(),
        _ => None,
    };
    let target = slides.iter_mut().find(|slide| match (wanted, field(slide, "slide")) {
        (Some(wanted), Some(Value::Number(number))) => number.as_f64() == Some(wanted),
        _ => false,
    });
    if let Some(Value::Object(target)) = target {
        let carrier = field(gap, "carrier").cloned().unwrap_or(Value::Null);
        match target.get_mut("missing") {
            Some(Value::Array(missing)) => missing.push(carrier),
            _ => {
                target.insert("missing".into(), Value::Array(vec![carrier]));
            }
        }
    }
}

/// `compositionReceipt(document, brief)`: the whole deck: per-slide receipts, totals, the families that never appear,
/// and the plan lines whose named carriers the snapshot cannot see.
pub fn composition_receipt(document: &Value, brief: Option<&Value>) -> Value {
    let page = canvas_of(document);
    let mut slides: Vec<Value> =
        field(document, "slides").and_then(Value::as_array).map_or(&[][..], Vec::as_slice).iter().map(|slide| slide_receipt(slide, page)).collect();
    let mut deck = Map::new();
    deck.insert("slides".into(), json!(slides.len()));
    let total = |family: &str| -> f64 {
        slides.iter().map(|slide| if family == "presets" { as_list(field(slide, family)).len() as f64 } else { count_of(slide, family) }).sum()
    };
    for family in ["charts", "tables", "pictures", "presets", "fields", "lines", "groups"] {
        deck.insert(family.into(), json_number(total(family)));
    }
    let backgrounds = distinct_text(slides.iter().map(|slide| text_or_empty(field(slide, "background"))).filter(|name| !name.is_empty()));
    deck.insert("backgrounds".into(), strings(&backgrounds));
    let text_only = slides
        .iter()
        .filter(|slide| {
            count_of(slide, "textBoxes") != 0.0 && ["charts", "tables", "pictures", "drawn", "groups"].iter().all(|key| count_of(slide, key) == 0.0)
        })
        .count();
    deck.insert("textOnly".into(), json!(text_only));
    let specs = deck_specs(&slides);
    if !specs.is_empty() {
        deck.insert("specs".into(), Value::Object(specs));
    }
    // The deck's shape: the share of beat, evidence and text pages (composition.md section 7: the reference decks run
    // about 0.13 / 0.67 / 0.13; a deck with a beat on every third page reads as a slideshow of covers).
    if !slides.is_empty() {
        let share = |grammar: &str| {
            let count = slides.iter().filter(|slide| field(slide, "grammar").and_then(Value::as_str) == Some(grammar)).count();
            json_number(fixed(count as f64 / slides.len() as f64, 2))
        };
        deck.insert("shape".into(), json!({ "beat": share("beat"), "evidence": share("evidence"), "text": share("text") }));
    }
    let absent: Vec<String> = ["charts", "tables", "pictures", "presets", "fields", "lines"]
        .iter()
        .filter(|family| deck.get(**family) == Some(&json!(0)))
        .map(|family| (*family).to_owned())
        .collect();
    let observed: Vec<&Value> = slides.iter().filter(|slide| field(slide, "observe").is_some_and(truthy)).collect();
    if !observed.is_empty() {
        deck.insert("rhythm".into(), Value::Object(deck_rhythm(&observed, brief)));
    }
    let gaps = brief.filter(|brief| truthy(brief)).map_or_else(Vec::new, |brief| planned_carrier_gaps(document, brief));
    for gap in &gaps {
        attach_missing_carrier(&mut slides, gap);
    }
    json!({
        "slides": slides,
        "deck": deck,
        "absent": strings(&absent),
        // The field glossary lives in the pptx skill (section 2 step 6), read once, instead of riding every receipt.
        "note": "Observations, not design targets; the pptx skill (§2 step 6, \"Receipt fields\") defines each one. absent lists unused families, not required objects. Judge relevance, legibility, grouping, and emphasis from the rendered pages, not from these ratios.",
    })
}

// the rendered page, read after the fact

/// What a render read of one page (an entry of `renderedAirByPage`): the air, and when the reading has them the colour,
/// the share of the largest object and the visual-weight balance.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PageRead {
    pub air: Option<f64>,
    pub colour: Option<f64>,
    pub largest: Option<f64>,
    pub balance: Option<Balance>,
}

impl From<&Air> for PageRead {
    fn from(read: &Air) -> Self {
        Self { air: read.air, colour: Some(read.colour), largest: Some(read.largest), balance: read.balance }
    }
}

impl PageRead {}

fn balance_value(balance: &Balance) -> Value {
    json!({
        "centered": json_number(balance.centered),
        "leftRight": json_number(balance.left_right),
        "topBottom": json_number(balance.top_bottom),
        "score": json_number(balance.score),
    })
}

/// Colour pacing (composition.md section 7), read from the rendered colourfulness beside the shape grammar: the spread
/// across the pages (population standard deviation: the frontier decks run 16-36, a one-template IR deck 5-8, the
/// preferred deck-level spread 15 +- 6), the longest run of quiet pages (under the deck's median colour and not a
/// beat), and the plan lines that promised `rhythm: anchor` on a page that rendered quiet. Numbers only.
fn colour_pacing(receipt: &Value, colours: &[Option<f64>], planned: &[&Value]) -> Option<Value> {
    let measured: Vec<f64> = colours.iter().flatten().copied().collect();
    if measured.len() < 2 {
        return None;
    }
    let count = measured.len() as f64;
    let mean = measured.iter().fold(0.0, |sum, value| sum + value) / count;
    let spread = f64::sqrt(measured.iter().fold(0.0, |sum, value| sum + (value - mean) * (value - mean)) / count);
    let median = ascending(measured.clone())[math::floor(count / 2.0) as usize];
    let slides = as_list(field(receipt, "slides"));
    let quiet: Vec<bool> = slides
        .iter()
        .enumerate()
        .map(|(at, slide)| {
            colours.get(at).copied().flatten().is_some_and(|colour| colour < median) && field(slide, "grammar").and_then(Value::as_str) != Some("beat")
        })
        .collect();
    let (mut longest, mut run) = (0_usize, 0_usize);
    for is_quiet in &quiet {
        run = if *is_quiet { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let anchors: Vec<Value> = slides
        .iter()
        .enumerate()
        .filter(|(at, _)| {
            let line = planned.get(*at).map(|value| text_or_empty(Some(value))).unwrap_or_default();
            line.get(..6).is_some_and(|head| head.eq_ignore_ascii_case("anchor")) && quiet[*at]
        })
        .map(|(_, slide)| field(slide, "slide").cloned().unwrap_or(Value::Null))
        .collect();
    Some(json!({
        "colourSpread": json_number(fixed(spread, 1)),
        "median": json_number(fixed(median, 1)),
        "longestQuiet": longest,
        "quietAnchors": anchors,
    }))
}

/// `attachRenderedAir(receipt, airByPage)`: `renderAir` per slide joins the shape-based observation so the two
/// readings can be compared (a picture-heavy slide shows a low shape air and a high render air). `renderBalance`
/// (DeepSlides' visual-weight balance) joins the same way, with `topBottom` the number for "the top of the page is
/// empty". The receipt stays as it is when it has no slide or the render read no page.
pub fn attach_rendered_air(receipt: &mut Value, air_by_page: &[(f64, PageRead)]) {
    let slide_count = field(receipt, "slides").and_then(Value::as_array).map_or(0, Vec::len);
    if slide_count == 0 || air_by_page.is_empty() {
        return;
    }
    let mut sequence: Vec<Value> = Vec::new();
    let mut balance: Vec<Value> = Vec::new();
    let mut colours: Vec<Option<f64>> = Vec::new();
    let mut largest: Vec<Option<f64>> = Vec::new();
    if let Some(Value::Array(slides)) = receipt.get_mut("slides") {
        for slide in slides.iter_mut() {
            let page = field(slide, "slide").map(to_number);
            let found = page.and_then(|page| air_by_page.iter().find(|(known, _)| *known == page || (known.is_nan() && page.is_nan())));
            let read = found.map(|(_, read)| read);
            let colour = read.and_then(|read| read.colour);
            let object = read.and_then(|read| read.largest);
            match read.and_then(|read| read.air.map(|air| (read, air))) {
                Some((read, air)) => {
                    if let Some(map) = slide.as_object_mut() {
                        let mut observe = entries_of(map.get("observe"));
                        observe.insert("renderAir".into(), json_number(air));
                        if let Some(weight) = read.balance.as_ref() {
                            observe.insert("renderBalance".into(), balance_value(weight));
                        }
                        if let Some(colour) = colour {
                            observe.insert("renderColour".into(), json_number(colour));
                        }
                        if let Some(object) = object {
                            observe.insert("renderLargest".into(), json_number(object));
                        }
                        map.insert("observe".into(), Value::Object(observe));
                    }
                    sequence.push(json_number(air));
                    balance.push(optional(read.balance.map(|weight| weight.top_bottom)));
                }
                None => {
                    sequence.push(Value::Null);
                    balance.push(Value::Null);
                }
            }
            colours.push(colour);
            largest.push(object);
        }
    }
    let planned: Vec<Value> = as_list(field_of(field(receipt, "deck"), "rhythm").and_then(|rhythm| field(rhythm, "planned"))).into_iter().cloned().collect();
    let pacing = colour_pacing(receipt, &colours, &planned.iter().collect::<Vec<_>>());
    let Some(Value::Object(deck)) = receipt.get_mut("deck") else { return };
    let mut rhythm = entries_of(deck.get("rhythm"));
    rhythm.insert("renderAir".into(), Value::Array(sequence));
    rhythm.insert("topBottom".into(), Value::Array(balance));
    if largest.iter().any(Option::is_some) {
        rhythm.insert("renderLargest".into(), Value::Array(largest.iter().copied().map(optional).collect()));
    }
    if pacing.is_some() {
        rhythm.insert("colour".into(), Value::Array(colours.iter().copied().map(optional).collect()));
    }
    deck.insert("rhythm".into(), Value::Object(rhythm));
    if let Some(pacing) = pacing {
        deck.insert("pacing".into(), pacing);
    }
}

// what a session already holds

/// A receipt is resent on every author and render of a session, and between two of them most slides keep their shapes.
/// The session remembers the structure it last sent per slide and for the deck; a part that still matches goes out as
/// `unchanged: true` with only what a render reads from the pixels, so the caller keeps the structure it already holds
/// instead of reading it again. This is that memory (`session.deliveredReceipt`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeliveredReceipt {
    slides: Vec<(String, String)>,
    deck: String,
}

const RENDER_OBSERVE: [&str; 4] = ["renderAir", "renderBalance", "renderColour", "renderLargest"];
const RENDER_RHYTHM: [&str; 4] = ["renderAir", "topBottom", "renderLargest", "colour"];
const SLIDE_COUNTS: [&str; 8] = ["charts", "tables", "pictures", "groups", "textBoxes", "drawn", "fields", "lines"];

fn entries_of(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

fn without_keys(value: Option<&Value>, keys: &[&str]) -> Map<String, Value> {
    entries_of(value).into_iter().filter(|(key, _)| !keys.contains(&key.as_str())).collect()
}

fn pick_keys(value: Option<&Value>, keys: &[&str]) -> Map<String, Value> {
    entries_of(value).into_iter().filter(|(key, _)| keys.contains(&key.as_str())).collect()
}

/// What a slide reading says once: empty lists read as absent, and `contentAir` is sent only where fields make it
/// differ from `quadrantAir`.
fn slide_digest(slide: &Value) -> Map<String, Value> {
    let mut observe = entries_of(field(slide, "observe"));
    let same = match (observe.get("contentAir"), observe.get("quadrantAir")) {
        (Some(content), Some(quadrant)) => json_stringify(content) == json_stringify(quadrant),
        (None, None) => true,
        _ => false,
    };
    if same {
        observe.shift_remove("contentAir");
    }
    observe.retain(|_, value| !matches!(value, Value::Array(items) if items.is_empty()));
    let mut digest = entries_of(Some(slide));
    digest.insert("observe".into(), Value::Object(observe));
    digest.retain(|_, value| !matches!(value, Value::Array(items) if items.is_empty()));
    // A slide's own zero counts and blank background say what it does not carry; the deck line keeps the totals a
    // deck-wide zero is read from.
    for key in SLIDE_COUNTS {
        if digest.get(key).is_some_and(|value| value.as_f64() == Some(0.0)) {
            digest.shift_remove(key);
        }
    }
    if digest.get("background") == Some(&Value::String(String::new())) {
        digest.shift_remove("background");
    }
    digest
}

fn slide_key(slide: &Map<String, Value>) -> String {
    slide.get("slide").map_or_else(|| "undefined".to_owned(), json_stringify)
}

/// The deck's structure key, and the collapsed deck when it matches the one `previous` holds.
fn deck_delivery(parts: &Map<String, Value>, previous: &str) -> (String, Option<Value>) {
    let mut rest = parts.clone();
    let pacing = rest.shift_remove("pacing");
    let rhythm = rest.shift_remove("rhythm");
    rest.insert("rhythm".into(), Value::Object(without_keys(rhythm.as_ref(), &RENDER_RHYTHM)));
    let structure = json_stringify(&Value::Object(rest));
    if previous != structure {
        return (structure, None);
    }
    let mut collapsed = Map::new();
    collapsed.insert("unchanged".into(), Value::Bool(true));
    let rendered_rhythm = pick_keys(rhythm.as_ref(), &RENDER_RHYTHM);
    if !rendered_rhythm.is_empty() {
        collapsed.insert("rhythm".into(), Value::Object(rendered_rhythm));
    }
    if let Some(pacing) = pacing.filter(|pacing| truthy(pacing)) {
        collapsed.insert("pacing".into(), pacing);
    }
    (structure, Some(Value::Object(collapsed)))
}

/// `receiptForDelivery(receipt, session)`: the receipt as the result carries it: a part that matches what `session`
/// holds goes out as `unchanged`, and `session` becomes what this receipt sends. Mutates nothing it is given; without a
/// session, or a receipt with no `slides`, the receipt goes out as it is.
pub fn receipt_for_delivery(receipt: &Value, session: Option<&mut DeliveredReceipt>) -> Value {
    let (Some(Value::Array(raw_slides)), Some(session)) = (field(receipt, "slides"), session) else {
        return receipt.clone();
    };
    let previous = std::mem::take(session);
    let mut next = DeliveredReceipt::default();
    let slides: Vec<Value> = raw_slides
        .iter()
        .map(|raw| {
            let slide = slide_digest(raw);
            let mut keyed = slide.clone();
            keyed.insert("observe".into(), Value::Object(without_keys(slide.get("observe"), &RENDER_OBSERVE)));
            let structure = json_stringify(&Value::Object(keyed));
            let key = slide_key(&slide);
            match next.slides.iter_mut().find(|(known, _)| *known == key) {
                Some(slot) => slot.1.clone_from(&structure),
                None => next.slides.push((key.clone(), structure.clone())),
            }
            if previous.slides.iter().find(|(known, _)| *known == key).map(|(_, held)| held) != Some(&structure) {
                return Value::Object(slide);
            }
            let rendered = pick_keys(slide.get("observe"), &RENDER_OBSERVE);
            let mut out = Map::new();
            if let Some(number) = slide.get("slide") {
                out.insert("slide".into(), number.clone());
            }
            out.insert("unchanged".into(), Value::Bool(true));
            if !rendered.is_empty() {
                out.insert("observe".into(), Value::Object(rendered));
            }
            Value::Object(out)
        })
        .collect();
    let original = field(receipt, "deck").cloned();
    let mut deck = original.clone();
    if let Some(Value::Object(parts)) = original.as_ref().filter(|deck| truthy(deck)) {
        let (structure, collapsed) = deck_delivery(parts, &previous.deck);
        next.deck = structure;
        if let Some(collapsed) = collapsed {
            deck = Some(collapsed);
        }
    }
    *session = next;
    let collapsed =
        slides.iter().any(|slide| field(slide, "unchanged").is_some_and(truthy)) || deck.as_ref().and_then(|deck| field(deck, "unchanged")).is_some_and(truthy);
    let mut out = entries_of(Some(receipt));
    out.insert("slides".into(), Value::Array(slides));
    if let Some(deck) = deck {
        out.insert("deck".into(), deck);
    }
    if collapsed {
        out.insert("unchangedMeans".into(), json!("unchanged: this part matches the receipt this session sent last; only render readings are new."));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::brief::parse_authoring_brief;

    fn document() -> Value {
        json!({ "slides": [
            { "index": 1, "background": { "color": "0F1B26" }, "shapes": [
                { "text": "Cover title", "font": { "size": 47 }, "width": 600, "height": 120 },
                { "text": "01", "font": { "size": 240 }, "width": 400, "height": 300 },
            ] },
            { "index": 2, "background": { "color": "F7F9FB" }, "shapes": [
                { "text": "Title", "font": { "size": 36 }, "width": 800, "height": 60 },
                { "chart": { "path": "/slide[2]/shape[2]/chart" }, "width": 600, "height": 320 },
                { "geometry": "rect", "fill": { "color": "DCEBEC" }, "width": 870, "height": 50 },
                { "text": "Takeaway", "font": { "size": 22 }, "width": 850, "height": 50 },
            ] },
            { "index": 3, "background": { "color": "F7F9FB" }, "shapes": [
                { "text": "Title", "font": { "size": 36 }, "width": 800, "height": 60 },
                { "geometry": "chevron", "fill": { "color": "E9EFF3" }, "width": 200, "height": 80 },
                { "geometry": "chevron", "fill": { "color": "0E7C86" }, "width": 200, "height": 80 },
                { "geometry": "line", "width": 300, "height": 0 },
                { "text": "detail", "font": { "size": 13 }, "width": 200, "height": 80 },
            ] },
            { "index": 4, "background": { "color": "F7F9FB" }, "shapes": [
                { "text": "Title", "font": { "size": 36 }, "width": 800, "height": 60 },
                { "text": "a paragraph", "font": { "size": 18 }, "width": 800, "height": 200 },
            ] },
        ] })
    }

    fn receipt_of(slide: Value) -> Value {
        slide_receipt(&slide, WIDE_CANVAS)
    }

    fn number(value: &Value) -> f64 {
        value.as_f64().expect("a number")
    }

    #[test]
    fn a_slide_receipt_counts_what_the_saved_slide_carries_and_names_its_preset_contours() {
        let document = document();
        let slides = document["slides"].as_array().expect("slides");
        let cover = receipt_of(slides[0].clone());
        assert_eq!(cover["background"], "dark");
        assert_eq!(cover["largestText"], 240);
        let process = receipt_of(slides[2].clone());
        assert_eq!(process["presets"], json!(["chevron"]));
        assert_eq!(process["drawn"], 3);
        assert_eq!(process["lines"], 1);
        assert_eq!(process["textBoxes"], 2);
        let evidence = receipt_of(slides[1].clone());
        assert_eq!(evidence["charts"], 1);
        assert_eq!(evidence["fields"], 1);
        let coverage = number(&evidence["coverage"]);
        assert!(coverage > 0.3 && coverage <= 1.0);
    }

    #[test]
    fn the_deck_receipt_totals_the_families_lists_the_absent_ones_and_marks_contradicted_plan_lines() {
        let brief = parse_authoring_brief(
            "\n// BRIEF\n// slide plan: 1 job: cover · carriers: statement · 2 job: evidence · carriers: chart · 3 job: process · carriers: diagram · 4 job: evidence · carriers: chart, table\n",
        );
        let receipt = composition_receipt(&document(), Some(&brief));
        assert_eq!(receipt["deck"]["slides"], 4);
        assert_eq!(receipt["deck"]["charts"], 1);
        assert_eq!(receipt["deck"]["presets"], 1);
        assert_eq!(receipt["deck"]["textOnly"], 2, "the cover (type only) and the paragraph slide are text-only; the receipt reports, the author decides");
        assert_eq!(receipt["deck"]["backgrounds"], json!(["dark", "light"]));
        assert_eq!(receipt["absent"], json!(["tables", "pictures"]));
        assert!(receipt["slides"][1].get("missing").is_none());
        assert_eq!(receipt["slides"][3]["missing"], json!(["chart", "table"]));
    }
}
