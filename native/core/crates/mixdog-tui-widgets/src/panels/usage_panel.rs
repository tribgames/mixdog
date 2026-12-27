//! `components/UsagePanel.jsx`: the provider quota and balance dashboard, one row per provider with the quota windows
//! (or the credit balance) it reports, scrolled by the arrow keys when the rows do not fit the panel.
//!
//! The reset time of a window is written in the local time zone relative to now, so the owner gives the clock reading
//! (`now_ms`); nothing here reads a clock.

use mixdog_js::math::round;
use mixdog_js::time::local_fields;
use mixdog_js::{is_js_space, js_to_lowercase, js_trim, number_to_string, to_number_of, value_to_string};
use mixdog_term::input::KeyFlags;
use mixdog_term::paint::{Painter, TextWrap};
use mixdog_tui_style::Key;
use mixdog_view_model::display::usage_dashboard::{compact_number, money};
use serde_json::Value;

use crate::panel_cell_text::{cells, pad_panel_cells, truncate_panel_text};
use crate::panels::{field, items, paint_frame, put, text_or_empty, truthy};
use crate::{Justify, Modes, Split, paint_split, split_row, themed};

/// The widest a provider label is.
const PROVIDER_LABEL_WIDTH: usize = 28;
const CREDIT_LABEL: &str = "Credit";
const STATUS_SEPARATOR: &str = " \u{2502} ";
const DAY_MS: f64 = 24.0 * 60.0 * 60_000.0;
const HEADER_MODES: Modes = (TextWrap::Wrap, TextWrap::Wrap);

/// The props of the panel.
#[derive(Clone, Debug)]
pub struct UsagePanelProps<'a> {
    /// `{ title, subtitle, rows, loading, checking }` of the usage dashboard.
    pub dashboard: Option<&'a Value>,
    pub loading: bool,
    pub columns: usize,
    /// The height the panel fills (`fillHeight`: the rows of its parent), or none for its own height.
    pub fill_height: Option<u16>,
    /// The rows the owner measured for the panel (0 when it did not): the provider rows scroll within them.
    pub panel_rows: usize,
    /// The clock reading (milliseconds since the epoch) a reset time is written against.
    pub now_ms: f64,
}

impl<'a> UsagePanelProps<'a> {
    pub fn new(dashboard: Option<&'a Value>) -> Self {
        Self { dashboard, loading: false, columns: 80, fill_height: None, panel_rows: 0, now_ms: 0.0 }
    }

    fn is_loading(&self) -> bool {
        self.loading || field(self.dashboard, "loading") == Some(&Value::Bool(true))
    }

    fn is_checking(&self) -> bool {
        field(self.dashboard, "checking") == Some(&Value::Bool(true))
    }

    fn provider_rows(&self) -> &'a [Value] {
        items(field(self.dashboard, "rows"))
    }

    fn index_width(&self) -> usize {
        let count = self.provider_rows().len();
        if count > 0 { cells(&format!("{count}.")) } else { 0 }
    }

    fn label_width(&self) -> usize {
        PROVIDER_LABEL_WIDTH.min(12.max((self.columns as f64 * 0.45).floor() as usize))
    }

    fn status_width(&self) -> usize {
        self.columns.saturating_sub(self.index_width() + self.label_width() + 8)
    }

    /// The title, the keys the panel names (the scroll keys when `hinted`) and how the two share the header.
    fn header(&self, hinted: bool) -> (String, String, Split) {
        let title = text_or_empty(field(self.dashboard, "title"));
        let title = if title.is_empty() { "Provider Quotas".to_owned() } else { title };
        let scroll = if hinted { "\u{2191}/\u{2193} Scroll \u{b7} PgUp/PgDn Page \u{b7} " } else { "" };
        let help = format!("{scroll}Esc Back \u{b7} /usage refresh");
        let split = split_row(&title, &help, self.columns.saturating_sub(4), HEADER_MODES, Justify::Between);
        (title, help, split)
    }

    /// The provider rows that fit the panel: all of them when the owner did not measure it.
    fn max_provider_rows(&self) -> usize {
        let count = self.provider_rows().len();
        if self.panel_rows == 0 {
            return count;
        }
        // Beside the header: the border, the description and the blank above and below it.
        let under = |hinted: bool| self.panel_rows.saturating_sub(5 + usize::from(self.header(hinted).2.rows));
        let plain = under(false);
        if count <= plain && !self.is_loading() && !self.is_checking() { plain } else { 1.max(under(true)) }
    }

    fn max_scroll_offset(&self) -> usize {
        self.provider_rows().len().saturating_sub(self.max_provider_rows())
    }

    fn scrollable(&self) -> bool {
        self.provider_rows().len() > self.max_provider_rows()
    }
}

/// The scroll position of the provider rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsagePanelState {
    scroll_offset: usize,
}

impl UsagePanelState {
    pub fn new() -> Self {
        Self::default()
    }

    /// The first provider row shown, kept inside the rows the dashboard has now.
    pub fn scroll_offset(&self, props: &UsagePanelProps) -> usize {
        self.scroll_offset.min(props.max_scroll_offset())
    }

    /// One key (`useInput`): nothing scrolls while loading or when everything fits.
    pub fn handle_key(&mut self, key: &KeyFlags, props: &UsagePanelProps) {
        if props.is_loading() || !props.scrollable() {
            return;
        }
        let max = props.max_scroll_offset();
        let page = props.max_provider_rows();
        let offset = self.scroll_offset(props);
        if key.up_arrow {
            self.scroll_offset = offset.saturating_sub(1);
        } else if key.down_arrow {
            self.scroll_offset = (offset + 1).min(max);
        } else if key.page_up {
            self.scroll_offset = offset.saturating_sub(page);
        } else if key.page_down {
            self.scroll_offset = (offset + page).min(max);
        } else if key.home {
            self.scroll_offset = 0;
        } else if key.end {
            self.scroll_offset = max;
        }
    }
}

/// A piece of a status line: its text and the colour key it is drawn in.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Part {
    text: String,
    key: Key,
}

fn part(text: &str, key: Key) -> Part {
    Part { text: text.to_owned(), key }
}

/// `resetLabel(value)`: the local time of a reset, with the date when it is a day or more away.
fn reset_label(value: Option<&Value>, now_ms: f64) -> String {
    let at = to_number_of(value);
    if !at.is_finite() || at <= 0.0 {
        return String::new();
    }
    let Some(date) = local_fields(at) else { return String::new() };
    let time = format!("{:02}:{:02}", date.hour, date.minute);
    if at - now_ms < DAY_MS { time } else { format!("{:02}-{:02} {time}", date.month, date.day) }
}

/// `isLocalEstimateWindow(w)`: a window without a source, or from the local count or the configuration.
fn is_local_estimate_window(window: Option<&Value>) -> bool {
    let source = js_to_lowercase(js_trim(&text_or_empty(field(window, "source"))));
    source.is_empty() || source.contains("local") || source.contains("config")
}

/// `hasFiniteNumber(value)`.
fn has_finite_number(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) if text.is_empty() => false,
        value => to_number_of(value).is_finite(),
    }
}

fn pct_color(value: f64) -> Key {
    if !value.is_finite() {
        Key::Text
    } else if value >= 95.0 {
        Key::Error
    } else if value >= 80.0 {
        Key::Warning
    } else {
        Key::Success
    }
}

fn remaining_usd_color(value: f64) -> Key {
    if !value.is_finite() {
        Key::Text
    } else if value <= 1.0 {
        Key::Error
    } else if value <= 5.0 {
        Key::Warning
    } else {
        Key::Success
    }
}

fn credits_color(window: Option<&Value>) -> Key {
    let used_pct = field(window, "usedPct");
    if has_finite_number(used_pct) { pct_color(to_number_of(used_pct)) } else { Key::Success }
}

fn window_reset_text(window: Option<&Value>, now_ms: f64) -> String {
    if is_local_estimate_window(window) {
        return String::new();
    }
    let reset = reset_label(field(window, "resetAt"), now_ms);
    if reset.is_empty() { String::new() } else { format!("\u{21bb} {reset}") }
}

/// `windowValue(w)`: the figure of a window and its colour. Percent first, so the windows that carry one (the OAuth quotas)
/// read alike; dollars remaining, then dollars used, then credits are the fallbacks of billing-style windows.
fn window_value(window: Option<&Value>) -> (String, Key) {
    let estimated = is_local_estimate_window(window);
    let prefix = if estimated { "est " } else { "" };
    let colour = |key: Key| if estimated { Key::Warning } else { key };
    let get = |name: &str| field(window, name);
    if has_finite_number(get("usedPct")) {
        let used_pct = to_number_of(get("usedPct"));
        return (format!("{prefix}{}%", number_to_string(round(used_pct))), colour(pct_color(used_pct)));
    }
    if has_finite_number(get("remainingUsd")) {
        return (format!("{prefix}{}", money(get("remainingUsd"))), colour(remaining_usd_color(to_number_of(get("remainingUsd")))));
    }
    if has_finite_number(get("usedUsd")) && has_finite_number(get("limitUsd")) {
        return (format!("{prefix}{}/{}", money(get("usedUsd")), money(get("limitUsd"))), colour(Key::Success));
    }
    if has_finite_number(get("remainingCredits")) && has_finite_number(get("limitCredits")) {
        return (format!("{prefix}{}/{}", compact_number(get("remainingCredits")), compact_number(get("limitCredits"))), colour(credits_color(window)));
    }
    if has_finite_number(get("remainingCredits")) {
        return (format!("{prefix}{}", compact_number(get("remainingCredits"))), colour(credits_color(window)));
    }
    if has_finite_number(get("usedCredits")) && has_finite_number(get("limitCredits")) {
        return (format!("{prefix}{}/{}", compact_number(get("usedCredits")), compact_number(get("limitCredits"))), colour(credits_color(window)));
    }
    (String::new(), Key::Subtle)
}

fn push_status_separator(parts: &mut Vec<Part>) {
    if !parts.is_empty() {
        parts.push(part(STATUS_SEPARATOR, Key::Inactive));
    }
}

/// `windowSegmentParts(w)`: the label of a window, its figure and its reset.
fn window_segment_parts(window: Option<&Value>, now_ms: f64) -> Vec<Part> {
    let label = field(window, "label");
    let label = if truthy(label) { value_to_string(label.unwrap_or(&Value::Null)) } else { "USE".to_owned() };
    let (value, value_key) = window_value(window);
    let reset = window_reset_text(window, now_ms);
    let mut parts = vec![part(&label.to_uppercase(), Key::Subtle)];
    if !value.is_empty() {
        parts.push(part(" ", Key::Inactive));
        parts.push(Part { text: value, key: value_key });
    }
    if !reset.is_empty() {
        parts.push(part(&format!(" {reset}"), Key::Inactive));
    }
    parts
}

fn credit_segment_parts(value: Option<&Value>) -> Vec<Part> {
    let key = if to_number_of(value) == 0.0 { Key::Text } else { remaining_usd_color(to_number_of(value)) };
    vec![part(CREDIT_LABEL, Key::Subtle), part(" ", Key::Inactive), Part { text: money(value), key }]
}

/// `maxStatusWindows(columns, statusWidth, showCredit)`: how many windows a row shows.
fn max_status_windows(columns: usize, status_width: usize, show_credit: bool) -> usize {
    let available = status_width.saturating_sub(if show_credit { 16 } else { 0 });
    if columns >= 120 && available >= 44 {
        3
    } else if columns >= 80 && available >= 28 {
        2
    } else {
        1
    }
}

/// `rowStatusParts(row, columns, statusWidth)`: what a provider row says after its label.
fn row_status_parts(row: &Value, columns: usize, status_width: usize, now_ms: f64) -> Vec<Part> {
    let row = Some(row);
    let windows = items(field(row, "windows"));
    let has_credit = has_finite_number(field(row, "remainingUsd"));
    let show_credit = has_credit && (columns >= 80 || windows.is_empty());
    if !windows.is_empty() || show_credit {
        let max_windows = if windows.is_empty() { 0 } else { max_status_windows(columns, status_width, show_credit) };
        let mut visible: Vec<usize> = (0..windows.len().min(max_windows)).collect();
        if windows.len() > max_windows && max_windows > 0 {
            // An actively used window (a monthly one at 17%) must not be cut in favour of idle 0% ones: the windows with the
            // most use stay, in list order.
            let used = |index: usize| {
                let n = to_number_of(field(Some(&windows[index]), "usedPct"));
                if n.is_nan() { 0.0 } else { n }
            };
            let mut ranked: Vec<usize> = (0..windows.len()).collect();
            ranked.sort_by(|a, b| used(*b).partial_cmp(&used(*a)).unwrap_or(std::cmp::Ordering::Equal));
            ranked.truncate(max_windows);
            visible = (0..windows.len()).filter(|index| ranked.contains(index)).collect();
        }
        let mut parts = Vec::new();
        for index in visible {
            push_status_separator(&mut parts);
            parts.extend(window_segment_parts(Some(&windows[index]), now_ms));
        }
        if show_credit {
            push_status_separator(&mut parts);
            parts.extend(credit_segment_parts(field(row, "remainingUsd")));
        }
        return parts;
    }
    let primary = field(row, "primary");
    match field(row, "status").and_then(Value::as_str) {
        Some("checking") => vec![part("checking...", Key::Inactive)],
        // The balance cannot be refreshed accurately (no balance API, or it failed): an explicit placeholder, not a blank.
        Some("hidden") => vec![Part { text: if truthy(primary) { text_or_empty(primary) } else { "-".to_owned() }, key: Key::Inactive }],
        Some("missing" | "local" | "error") => Vec::new(),
        _ if truthy(primary) => vec![Part { text: text_or_empty(primary), key: Key::Text }],
        _ => Vec::new(),
    }
}

/// `fitParts(parts, width)`: the parts that fit `width` cells, the one that does not cut short (a run of blanks is padded
/// out instead).
fn fit_parts(parts: Vec<Part>, width: usize) -> Vec<Part> {
    let mut out = Vec::new();
    if width == 0 {
        return out;
    }
    let mut used = 0;
    for part in parts {
        if part.text.is_empty() {
            continue;
        }
        let Some(remaining) = width.checked_sub(used).filter(|remaining| *remaining > 0) else { break };
        let size = cells(&part.text);
        if size <= remaining {
            used += size;
            out.push(part);
            continue;
        }
        if part.text.chars().all(is_js_space) {
            out.push(Part { text: " ".repeat(remaining), key: part.key });
            break;
        }
        let clipped = truncate_panel_text(&part.text, remaining);
        if !clipped.is_empty() {
            out.push(Part { text: clipped, key: part.key });
        }
        break;
    }
    out
}

/// Paints the panel with its top-left cell at `(x, y)`. Returns the rows it took.
pub fn paint_usage_panel(painter: &mut Painter, x: i32, y: i32, props: &UsagePanelProps, state: &UsagePanelState) -> u16 {
    let columns = props.columns;
    let inner = columns.saturating_sub(4);
    let cx = x + 2;
    let rows = props.provider_rows();
    let index_width = props.index_width();
    let label_width = props.label_width();
    let status_width = props.status_width();
    let subtitle = text_or_empty(field(props.dashboard, "subtitle"));
    let subtitle = if subtitle.is_empty() { "Statusline-style provider quota windows.".to_owned() } else { subtitle };
    let description = truncate_panel_text(&subtitle, columns.saturating_sub(4));
    let scroll = state.scroll_offset(props);
    let visible: &[Value] = if props.panel_rows > 0 { &rows[scroll.min(rows.len())..(scroll + props.max_provider_rows()).min(rows.len())] } else { rows };
    let hinted = props.scrollable() || props.is_loading() || props.is_checking();
    let (title, help, header) = props.header(hinted);
    let left = (title, themed(Key::PanelTitle));
    let right = (help, themed(Key::Subtle));
    let mut used: u16 = 1 + paint_split(painter, cx, y + 1, &header, &left, &right, HEADER_MODES);
    if (props.is_loading() || props.is_checking()) && rows.is_empty() {
        used += 1;
        used += put(painter, cx, y + i32::from(used), "Checking providers...", themed(Key::StatusSubtle), inner, TextWrap::Wrap);
        used += 1;
    } else {
        used += 1;
        used += put(painter, cx, y + i32::from(used), &description, themed(Key::Text), inner, TextWrap::Wrap);
        used += 1;
        for (offset, row) in visible.iter().enumerate() {
            let row_y = y + i32::from(used);
            let label = text_or_empty(field(Some(row), "label"));
            let label = if label.is_empty() { text_or_empty(field(Some(row), "id")) } else { label };
            let provider = pad_panel_cells(&truncate_panel_text(&label, label_width), label_width);
            let index = pad_panel_cells(&format!("{}.", scroll + offset + 1), index_width);
            let parts = fit_parts(row_status_parts(row, columns, status_width, props.now_ms), status_width);
            let mut at = cx;
            at += painter.line(at, row_y, &format!("{index}{}", if index_width > 0 { " " } else { "" }), themed(Key::Subtle)) as i32;
            at += painter.line(at, row_y, &provider, themed(Key::Text)) as i32;
            at += painter.line(at, row_y, " ", themed(Key::Inactive)) as i32;
            for part in &parts {
                at += painter.line(at, row_y, &part.text, themed(part.key)) as i32;
            }
            used += 1;
        }
        if rows.is_empty() {
            used += 1;
            used += put(painter, cx, y + i32::from(used), "No providers configured.", themed(Key::Inactive), inner, TextWrap::Wrap);
        }
    }
    let height = props.fill_height.unwrap_or(used + 1);
    paint_frame(painter, x, y, columns, height);
    height
}
