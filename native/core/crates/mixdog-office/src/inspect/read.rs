//! `get` and `query` (`core/office-actions-read.mjs`): one element of a document by its path, a text query over the
//! document, and the PDF queries: the text layout (or a search over it), the tables inferred from it and the images the pages
//! paint, the last two written as files when the call names an output folder.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use mixdog_fsio::WriteProof;
use mixdog_js::{JsRegex, js_to_lowercase, js_trim, json_number, json_stringify, to_number};
use mixdog_office_base::data_dir::resolve_path;
use mixdog_office_base::values::truthy;
use mixdog_office_base::write_note::WriteNote;
use mixdog_office_pdf::adapter::extract_pdf_page_texts;
use mixdog_office_pdf::{ImageOptions, LayoutOptions, PdfSource, SearchOptions, extract_pdf_images, extract_pdf_text_layout, find_pdf_text, infer_pdf_tables};
use serde_json::{Map, Value, json};

use super::{Facts, InspectContext, count_arg, spread, text_arg};
use crate::session::SessionHandle;
use crate::snapshot::cursor::{decode_cursor, encode_cursor};
use crate::snapshot::{ComHost, find_by_document_path, query_object, snapshot, snapshot_selection_for_target};

/// The elements read as one item.
static LEAF_TARGET: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"\/(?:cell|run|note|comment|comment-thread|revision|footnote|endnote|content-control)\[[^\]]+]$", "i"));
static PARAGRAPH_TARGET: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\/p\[[^\]]+\]$", "i"));

/// RFC 4180 quoting so a table cell that contains a comma or quote round-trips.
pub fn csv_cell(text: &str) -> String {
    if text.contains(['"', ',', '\r', '\n']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text.to_owned() }
}

/// `get`: the element at `args.target`. A container (a sheet, a slide, a table) is read with its own contents, because asking
/// for the element and getting one of its twelve cells back under `truncated: true` answers a question the caller did not ask.
pub async fn get_office_element<P: WriteProof, H: ComHost>(cx: &InspectContext<'_, P, H>, handle: &SessionHandle, args: &Value) -> Result<Value, String> {
    let facts = Facts::of(handle);
    let target = js_trim(&text_arg(args, "target")).to_owned();
    if target.is_empty() {
        return Err("get requires target".to_owned());
    }
    let mut request = args.as_object().cloned().unwrap_or_default();
    spread(&mut request, &snapshot_selection_for_target(&facts.format, &target));
    request.insert("target".to_owned(), json!(target));
    // One leaf is read as one item.
    let leaf = LEAF_TARGET.is_match(&target);
    if leaf {
        request.insert("limit".to_owned(), json!(1));
    }
    request.insert("maxChars".to_owned(), json!(100_000));
    let current = snapshot(&cx.snapshot, handle, &Value::Object(request), false).await?;
    let document = current.get("document").unwrap_or(&Value::Null);
    let Some(element) = find_by_document_path(document, &target) else { return Err(format!("Document element not found: {target}")) };
    let pagination = document.get("pagination");
    // A paragraph is read whole like a leaf: the body's own "more blocks follow" and its cursor (four hundred characters)
    // answered a question about the rest of the document the caller did not ask.
    let single = leaf || PARAGRAPH_TARGET.is_match(&target);
    let mut answer = Map::new();
    answer.insert("session".to_owned(), json!(facts.id));
    answer.insert("target".to_owned(), json!(target));
    answer.insert("element".to_owned(), element.clone());
    // A container too large for one read says how to continue rather than leaving `truncated: true` as the whole answer.
    if let Some(pagination) = pagination
        && pagination.get("hasMore").is_some_and(truthy)
        && !single
    {
        answer.insert("pagination".to_owned(), pagination.clone());
    }
    Ok(Value::Object(answer))
}

fn pages_of(args: &Value) -> Option<Vec<f64>> {
    match args.get("pages") {
        Some(Value::Array(pages)) if !pages.is_empty() => Some(pages.iter().map(to_number).collect()),
        _ => None,
    }
}

/// `fullPath(path, cwd)`: the path as an absolute one, against the call's folder.
fn full_path(path: &str, cwd: &Path) -> PathBuf {
    resolve_path(cwd, Path::new(path))
}

/// The reader's own bookkeeping stays with the marks that use it: the viewport matrix a highlight inverts, the PDF engine's
/// internal face id ("g_d2_f1"), and a left-to-right direction every Latin and Hangul run has. A vertical or reversed run still
/// says so.
fn layout_page_for_caller(page: Value) -> Value {
    let Value::Object(fields) = page else { return page };
    let fields = fields
        .into_iter()
        .filter(|(key, _)| key != "transform")
        .map(|(key, value)| match value {
            Value::Array(items) if key == "items" => (key, Value::Array(items.into_iter().map(item_for_caller).collect())),
            value => (key, value),
        })
        .collect();
    Value::Object(fields)
}

fn item_for_caller(item: Value) -> Value {
    let Value::Object(fields) = item else { return item };
    let direction = fields.get("direction").cloned().filter(|direction| truthy(direction) && direction.as_str() != Some("ltr"));
    let mut kept: Map<String, Value> = fields.into_iter().filter(|(key, _)| key != "font" && key != "direction").collect();
    if let Some(direction) = direction {
        kept.insert("direction".to_owned(), direction);
    }
    Value::Object(kept)
}

fn layout_of<P: WriteProof, H>(
    cx: &InspectContext<'_, P, H>,
    facts: &Facts,
    pages: Option<Vec<f64>>,
    max_items: usize,
    shapes: bool,
) -> Result<mixdog_office_pdf::PdfLayout, String> {
    let options = LayoutOptions { pages, max_items, shapes, cancel: Some(cx.check(facts)) };
    extract_pdf_text_layout(cx.lane(), PdfSource::Path(Path::new(&facts.target)), &options).map_err(|error| error.message)
}

fn layout_max_chars(args: &Value) -> Option<usize> {
    let raw = args.get("maxChars")?;
    let n = to_number(raw);
    if n.is_finite() && n > 0.0 { Some(n.clamp(1_000.0, 100_000.0).floor() as usize) } else { None }
}

fn layout_cursor_offset(args: &Value, session_id: &str) -> Result<(usize, usize), String> {
    let Some(raw) = args.get("cursor").filter(|cursor| truthy(cursor)) else { return Ok((0, 0)) };
    let cursor = decode_cursor(&mixdog_js::value_to_string(raw))?;
    if cursor.get("session").and_then(Value::as_str) != Some(session_id) || cursor.get("queryKind").and_then(Value::as_str) != Some("pdf-layout") {
        return Err("Office pdf-layout cursor belongs to a different query or session".to_owned());
    }
    let page_offset = cursor.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let item_offset = cursor.get("itemOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    Ok((page_offset, item_offset))
}

fn layout_cursor(session_id: &str, offset: usize, item_offset: usize) -> Value {
    Value::String(encode_cursor(&json!({
        "version": 1,
        "session": session_id,
        "queryKind": "pdf-layout",
        "offset": offset,
        "itemOffset": item_offset,
    })))
}

/// The entries from `skip` on that fit in `budget` beside the `used` characters already spent (each counted as its JSON and a
/// separator), at least one of them; and the index of the first one left out.
fn take_within_budget(entries: &[Value], skip: usize, budget: usize, used: &mut usize) -> (Vec<Value>, Option<usize>) {
    let mut kept = Vec::new();
    for (idx, entry) in entries.iter().enumerate().skip(skip) {
        let len = json_stringify(entry).chars().count() + 1;
        if !kept.is_empty() && *used + len > budget {
            return (kept, Some(idx));
        }
        *used += len;
        kept.push(entry.clone());
    }
    (kept, None)
}

/// The leading entries that fit in `budget` beside the `used` characters already spent; none at all when the first does not.
fn take_fitting(entries: Vec<Value>, budget: usize, used: &mut usize) -> Vec<Value> {
    let mut kept = Vec::new();
    for entry in entries {
        let len = json_stringify(&entry).chars().count() + 1;
        if *used + len > budget {
            break;
        }
        *used += len;
        kept.push(entry);
    }
    kept
}

fn trim_layout_page(page: &Value, item_offset: usize, budget: usize) -> (Value, Option<usize>) {
    let Value::Object(fields) = page else { return (page.clone(), None) };
    let mut base = fields.clone();
    let items = base.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let links = base.get("links").and_then(Value::as_array).cloned();
    let lines = base.get("lines").and_then(Value::as_array).cloned();
    let boxes = base.get("boxes").and_then(Value::as_array).cloned();
    base.insert("items".to_owned(), Value::Array(Vec::new()));
    if links.is_some() {
        base.insert("links".to_owned(), Value::Array(Vec::new()));
    }
    if lines.is_some() {
        base.insert("lines".to_owned(), Value::Array(Vec::new()));
    }
    if boxes.is_some() {
        base.insert("boxes".to_owned(), Value::Array(Vec::new()));
    }
    let mut used = json_stringify(&Value::Object(base.clone())).chars().count();
    let (kept_items, next_item) = take_within_budget(&items, item_offset, budget, &mut used);
    base.insert("items".to_owned(), Value::Array(kept_items));
    if next_item.is_none() {
        for (key, entries) in [("links", links), ("lines", lines), ("boxes", boxes)] {
            if let Some(entries) = entries {
                base.insert(key.to_owned(), Value::Array(take_fitting(entries, budget, &mut used)));
            }
        }
    }
    (Value::Object(base), next_item)
}

fn format_page_ranges(pages: &[u64]) -> String {
    if pages.is_empty() {
        return String::new();
    }
    let mut ranges = Vec::new();
    let mut start = pages[0];
    let mut prev = pages[0];
    for &page in &pages[1..] {
        if page == prev + 1 {
            prev = page;
        } else {
            ranges.push(if start == prev { start.to_string() } else { format!("{start}-{prev}") });
            start = page;
            prev = page;
        }
    }
    ranges.push(if start == prev { start.to_string() } else { format!("{start}-{prev}") });
    ranges.join(", ")
}

fn query_pdf_layout<P: WriteProof, H>(cx: &InspectContext<'_, P, H>, facts: &Facts, args: &Value) -> Result<Value, String> {
    let needle = js_trim(&text_arg(args, "query")).to_owned();
    let searching = !needle.is_empty();
    let max_chars = layout_max_chars(args).unwrap_or(30_000);
    let (start_offset, start_item_offset) = layout_cursor_offset(args, &facts.id)?;
    let layout = layout_of(cx, facts, pages_of(args), if searching { 20_000 } else { count_arg(args, "limit", 10_000.0) }, !searching)?;
    let layout_json = layout.to_json();
    let mut answer = Map::new();
    answer.insert("session".to_owned(), json!(facts.id));
    answer.insert("queryKind".to_owned(), json!("pdf-layout"));
    let pages = layout_json.get("pages").and_then(Value::as_array).cloned().unwrap_or_default();
    let budget = max_chars.saturating_sub(320);
    if searching {
        // A search answers with the boxes alone: the caller wants where a phrase sits, not every run on the page.
        let found = find_pdf_text(&layout, &needle, &SearchOptions { limit: count_arg(args, "limit", 200.0), whole_word: false, regex: false })
            .map_err(|error| error.message)?;
        answer.insert("pageCount".to_owned(), layout_json["pageCount"].clone());
        add_layout_matches(&mut answer, &facts.id, &found.to_json(), &pages, budget, start_offset);
    } else {
        spread(&mut answer, &layout_json);
        let truncated = layout_json.get("truncated") == Some(&Value::Bool(true));
        add_layout_pages(&mut answer, &facts.id, pages, truncated, budget, (start_offset, start_item_offset));
    }
    Ok(Value::Object(answer))
}

/// A layout search's matches from `start_offset` on, as many as the budget holds, with the sizes of the pages they are on.
fn add_layout_matches(answer: &mut Map<String, Value>, session_id: &str, found: &Value, pages: &[Value], budget: usize, start_offset: usize) {
    let all_matches = found.get("matches").and_then(Value::as_array).cloned().unwrap_or_default();
    let total = all_matches.len();
    let (kept_matches, next_offset) = take_within_budget(&all_matches, start_offset, budget, &mut 0);
    let matched_pages: HashSet<u64> = kept_matches.iter().filter_map(|m| m.get("page").and_then(Value::as_u64)).collect();
    let sizes: Vec<Value> = pages
        .iter()
        .filter(|page| page.get("page").and_then(Value::as_u64).is_some_and(|number| matched_pages.contains(&number)))
        .map(|page| json!({ "page": page["page"], "width": page["width"], "height": page["height"] }))
        .collect();
    spread(answer, found);
    let truncated = next_offset.is_some() || found.get("truncated") == Some(&Value::Bool(true));
    answer.insert("matchCount".to_owned(), json!(kept_matches.len()));
    answer.insert("matches".to_owned(), Value::Array(kept_matches));
    answer.insert("truncated".to_owned(), json!(truncated));
    answer.insert("pages".to_owned(), Value::Array(sizes));
    if let Some(next) = next_offset {
        answer.insert(
            "pagination".to_owned(),
            json!({
                "unit": "match",
                "offset": start_offset,
                "returned": next - start_offset,
                "total": total,
                "hasMore": true,
                "nextCursor": layout_cursor(session_id, next, 0),
            }),
        );
    }
}

/// The layout's pages from the cursor on, as many as the budget holds; a page too large for it alone is cut by its items.
fn add_layout_pages(answer: &mut Map<String, Value>, session_id: &str, pages: Vec<Value>, truncated: bool, budget: usize, start: (usize, usize)) {
    let (start_offset, start_item_offset) = start;
    let caller_pages: Vec<Value> = pages.into_iter().map(layout_page_for_caller).collect();
    let total = caller_pages.len();
    let mut used = 0usize;
    let mut kept_pages = Vec::new();
    let mut next_cursor: Option<(usize, usize)> = None;
    for (idx, page) in caller_pages.iter().enumerate().skip(start_offset) {
        let item_skip = if idx == start_offset { start_item_offset } else { 0 };
        let page_len = if item_skip == 0 { json_stringify(page).chars().count() + 1 } else { usize::MAX };
        if item_skip == 0 && used + page_len <= budget {
            used += page_len;
            kept_pages.push(page.clone());
            continue;
        }
        if !kept_pages.is_empty() {
            next_cursor = Some((idx, 0));
            break;
        }
        let (trimmed, remaining_item) = trim_layout_page(page, item_skip, budget.max(256));
        kept_pages.push(trimmed);
        if let Some(next_item) = remaining_item {
            next_cursor = Some((idx, next_item));
        } else if idx + 1 < total {
            next_cursor = Some((idx + 1, 0));
        }
        break;
    }
    let returned = kept_pages.len();
    answer.insert("truncated".to_owned(), json!(next_cursor.is_some() || truncated));
    answer.insert("pages".to_owned(), Value::Array(kept_pages));
    if let Some((next_page, next_item)) = next_cursor {
        answer.insert(
            "pagination".to_owned(),
            json!({
                "unit": "page",
                "offset": start_offset,
                "returned": returned,
                "total": total,
                "hasMore": true,
                "nextCursor": layout_cursor(session_id, next_page, next_item),
            }),
        );
    }
}

/// The folder a query writes its files to, made.
fn output_directory<P: WriteProof, H>(cx: &InspectContext<'_, P, H>, args: &Value, cwd: &Path) -> Result<Option<PathBuf>, String> {
    let output = text_arg(args, "output");
    if output.is_empty() {
        return Ok(None);
    }
    let directory = full_path(&output, cwd);
    mixdog_fsio::create_dir_all(cx.lane(), &directory).map_err(|error| error.to_string())?;
    Ok(Some(directory))
}

fn query_pdf_tables<P: WriteProof, H>(cx: &InspectContext<'_, P, H>, facts: &Facts, args: &Value, cwd: &Path, note: &dyn WriteNote) -> Result<Value, String> {
    let layout = layout_of(cx, facts, pages_of(args), count_arg(args, "limit", 10_000.0), true)?;
    let inferred = infer_pdf_tables(&layout);
    let mut tables = inferred.to_json();
    if let Some(directory) = output_directory(cx, args, cwd)? {
        // One CSV per table, UTF-8, RFC 4180 quoting: the shape the xlsx and tabular sessions read back.
        let mut counters: Vec<(usize, usize)> = Vec::new();
        for (index, table) in inferred.tables.iter().enumerate() {
            let ordinal = match counters.iter_mut().find(|(page, _)| *page == table.page) {
                Some((_, count)) => {
                    *count += 1;
                    *count
                }
                None => {
                    counters.push((table.page, 1));
                    1
                }
            };
            let file = directory.join(format!("page-{}-table-{ordinal}.csv", table.page));
            note.note_write(&file);
            let lines: Vec<String> = table.rows.iter().map(|row| row.iter().map(|cell| csv_cell(cell)).collect::<Vec<_>>().join(",")).collect();
            mixdog_fsio::write(cx.lane(), &file, format!("{}\r\n", lines.join("\r\n"))).map_err(|error| error.to_string())?;
            if let Some(Value::Object(entry)) = tables.get_mut("tables").and_then(|list| list.get_mut(index)) {
                entry.insert("path".to_owned(), json!(file.display().to_string()));
            }
        }
        if let Value::Object(fields) = &mut tables {
            fields.insert("output".to_owned(), json!(directory.display().to_string()));
        }
    }
    let mut answer = Map::new();
    answer.insert("session".to_owned(), json!(facts.id));
    answer.insert("queryKind".to_owned(), json!("pdf-tables"));
    spread(&mut answer, &tables);
    Ok(Value::Object(answer))
}

fn query_pdf_images<P: WriteProof, H>(cx: &InspectContext<'_, P, H>, facts: &Facts, args: &Value, cwd: &Path, note: &dyn WriteNote) -> Result<Value, String> {
    let options = ImageOptions { pages: pages_of(args), cancel: Some(cx.check(facts)) };
    let extraction = extract_pdf_images(cx.lane(), PdfSource::Path(Path::new(&facts.target)), &options).map_err(|error| error.message)?;
    let mut extracted = extraction.to_json();
    if let Some(directory) = output_directory(cx, args, cwd)? {
        // Files instead of inline pictures: a directory of PNGs the caller can reuse.
        let mut described = Vec::new();
        for image in &extraction.images {
            let file = directory.join(format!("page-{}-image-{}.png", image.page, image.index));
            note.note_write(&file);
            mixdog_fsio::write(cx.lane(), &file, &image.png).map_err(|error| error.to_string())?;
            let mut entry = match image.to_json(false) {
                Value::Object(entry) => entry,
                _ => Map::new(),
            };
            entry.insert("path".to_owned(), json!(file.display().to_string()));
            described.push(Value::Object(entry));
        }
        let mut written = Map::new();
        written.insert("pageCount".to_owned(), json_number(extraction.page_count as f64));
        written.insert("imageCount".to_owned(), json!(extraction.images.len()));
        written.insert("images".to_owned(), Value::Array(described));
        written.insert("output".to_owned(), json!(directory.display().to_string()));
        extracted = Value::Object(written);
    }
    let mut answer = Map::new();
    answer.insert("session".to_owned(), json!(facts.id));
    answer.insert("queryKind".to_owned(), json!("pdf-images"));
    spread(&mut answer, &extracted);
    Ok(Value::Object(answer))
}

/// A text query over a PDF: the text of each page asked for (every page by default), searched page by page.
fn query_pdf_text<P: WriteProof, H>(cx: &InspectContext<'_, P, H>, facts: &Facts, args: &Value, needle: &str) -> Result<Value, String> {
    let requested: Option<Vec<u64>> =
        pages_of(args).map(|pages| pages.into_iter().filter(|page| page.is_finite() && page.fract() == 0.0 && *page >= 1.0).map(|page| page as u64).collect());
    let password = text_arg(args, "password");
    let (page_count, extracted) =
        extract_pdf_page_texts(cx.lane(), Path::new(&facts.target), requested.as_deref(), &password).map_err(|error| error.message)?;
    let mut matches = Vec::new();
    let mut searched_numbers = Vec::with_capacity(extracted.len());
    for page in &extracted {
        searched_numbers.push(page.page);
        let entry = json!({ "path": format!("/page[{}]", page.page), "text": page.text });
        query_object(&entry, needle, "$", &mut matches);
    }
    Ok(json!({
        "session": facts.id,
        "query": args.get("query").cloned().unwrap_or(Value::Null),
        "matches": matches,
        "pageCount": page_count,
        "searchedPages": {
            "count": searched_numbers.len(),
            "total": page_count,
            "range": format_page_ranges(&searched_numbers),
        },
    }))
}

/// `query`: a text query over the document, or one of the PDF queries (`pdf-layout`, `pdf-tables`, `pdf-images`). `cwd` is the
/// folder an `output` is resolved against; every file written is reported to `note` first.
pub async fn query_office_document<P: WriteProof, H: ComHost>(
    cx: &InspectContext<'_, P, H>,
    handle: &SessionHandle,
    args: &Value,
    cwd: &Path,
    note: &dyn WriteNote,
) -> Result<Value, String> {
    let facts = Facts::of(handle);
    let kind = match args.get("queryKind") {
        Some(kind) if truthy(kind) => mixdog_js::value_to_string(kind),
        _ => "text".to_owned(),
    };
    let query_kind = js_to_lowercase(&kind);
    if query_kind == "text" {
        let needle = js_to_lowercase(js_trim(&text_arg(args, "query")));
        if needle.is_empty() {
            return Err("query requires non-empty query text".to_owned());
        }
        if facts.format == "pdf" {
            return query_pdf_text(cx, &facts, args, &needle);
        }
        let mut request = args.as_object().cloned().unwrap_or_default();
        request.insert("maxChars".to_owned(), json!(100_000));
        let current = snapshot(&cx.snapshot, handle, &Value::Object(request), true).await?;
        let mut matches = Vec::new();
        query_object(current.get("document").unwrap_or(&Value::Null), &needle, "$", &mut matches);
        return Ok(json!({ "session": facts.id, "query": args.get("query").cloned().unwrap_or(Value::Null), "matches": matches }));
    }
    if facts.format != "pdf" {
        return Err(format!("{query_kind} query is supported for PDF sessions only"));
    }
    match query_kind.as_str() {
        "pdf-layout" => query_pdf_layout(cx, &facts, args),
        "pdf-tables" => query_pdf_tables(cx, &facts, args, cwd, note),
        "pdf-images" => query_pdf_images(cx, &facts, args, cwd, note),
        _ => Err(format!("Unsupported Office queryKind: {query_kind}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_with_a_comma_quote_or_line_break_is_quoted() {
        assert_eq!(csv_cell("plain"), "plain");
        assert_eq!(csv_cell("a,b"), "\"a,b\"");
        assert_eq!(csv_cell("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_cell("two\nlines"), "\"two\nlines\"");
        assert_eq!(csv_cell("two\rlines"), "\"two\rlines\"");
        assert_eq!(csv_cell(""), "");
    }

    #[test]
    fn a_runs_font_and_its_left_to_right_direction_stay_with_the_reader() {
        let page = json!({
            "page": 1, "transform": [1, 0, 0, -1, 0, 792],
            "items": [
                { "text": "a", "x": 1, "direction": "ltr", "font": "g_d2_f1" },
                { "text": "b", "vertical": true, "direction": "ttb", "font": "g_d2_f2" },
            ],
        });
        let kept = layout_page_for_caller(page);
        assert_eq!(mixdog_js::json_stringify(&kept), r#"{"page":1,"items":[{"text":"a","x":1},{"text":"b","vertical":true,"direction":"ttb"}]}"#);
    }
}
