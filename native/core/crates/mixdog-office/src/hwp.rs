//! The Hangul backend: a `.hwp` or `.hwpx` read as its form fields, table cells and text, filled in and saved by
//! `mixdog-hwp`.
//!
//! A document's `path`s are the engine's own addresses (`field:NAME#2`, `t3r2c1`), so what a snapshot, a query or a diff
//! names is what an operation takes. A file is written in the format its name says, always whole: the engine reopens and
//! compares the bytes first, and they replace the file in one step, so a failed save leaves the file as it was.
//!
//! The engine may panic and a release build aborts on that, so this module, as the engine, runs in the extension host.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use mixdog_fsio::{ReadProof, WriteProof};
use mixdog_hwp::{CellInfo, FieldInfo, FieldKind, FormInfo, FormKind, HangulFormat, HwpEditor, HwpError, Limits, Reading};
use mixdog_js::{js_to_lowercase, js_trim, json_number, to_number_of, value_to_string};
use mixdog_office_base::values::{sha256, truthy};
use mixdog_office_base::write_note::WriteNote;
use mixdog_statefile::Opts;
use serde_json::{Map, Value, json};

use crate::session::{Session, SessionCaches};

pub const NO_PAGES: &str =
    "A Hangul document has no page images here: check its values with action:'snapshot', and ask the user to open the saved file in Hangul to see the layout.";
pub const NO_WINDOW: &str = "A Hangul document cannot be attached or shown in a window here: open it with mode:'auto', edit the copy, and ask the user to open the saved file in Hangul.";
pub const NO_CREATE: &str =
    "A Hangul document cannot be created from nothing here: open an existing .hwp or .hwpx form and fill it, or create a Word document (.docx) instead.";
pub const NO_AUTHOR: &str =
    "A Hangul document takes no author script: open an existing .hwp or .hwpx form and fill it with action:'batch', or author a Word document (.docx) instead.";
const NO_EXPORT: &str =
    "A Hangul document is saved as .hwp or .hwpx only: for PDF or Word, ask the user to open the saved file in Hangul and save it from there in that format.";
const CONTROLS_NOTE: &str = "read only: ask the user to set them in Hangul";

/// How many field names a refusal lists.
const NAMED_FIELDS: usize = 20;

fn read_bytes<P: ReadProof>(proof: &P, path: &Path) -> Result<Vec<u8>, String> {
    mixdog_fsio::read(proof, path).map_err(|error| format!("{} could not be read: {error}", path.display()))
}

/// What each file held when the session last read it for the caller or wrote it. A user edits the same files in Hangul
/// meanwhile, and nothing is written over a file that holds anything else now.
#[derive(Clone, Debug, Default)]
pub struct KnownFiles(HashMap<String, String>);

impl KnownFiles {
    fn key(path: &Path) -> String {
        let path = path.to_string_lossy();
        if cfg!(windows) { js_to_lowercase(&path) } else { path.into_owned() }
    }

    pub fn learn(&mut self, path: &Path, bytes: &[u8]) {
        self.0.insert(Self::key(path), sha256(bytes));
    }

    /// `to` was made as a copy of `from`.
    pub fn copied(&mut self, from: &Path, to: &Path) {
        if let Some(held) = self.0.get(&Self::key(from)).cloned() {
            self.0.insert(Self::key(to), held);
        }
    }

    fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    fn assert_holds(&self, path: &Path, bytes: &[u8]) -> Result<(), String> {
        match self.0.get(&Self::key(path)) {
            Some(held) if *held != sha256(bytes) => Err(format!(
                "{} changed on disk since it was opened here, so nothing was written: open it again and repeat the edits on it as it is now, or save under another name",
                path.display()
            )),
            _ => Ok(()),
        }
    }

    /// Refuses a file that changed on disk. One that was never read here, or is gone, holds nothing to protect.
    pub fn assert_unchanged<P: ReadProof>(&self, proof: &P, path: &Path) -> Result<(), String> {
        if !self.0.contains_key(&Self::key(path)) || !mixdog_fsio::exists(proof, path).unwrap_or(true) {
            return Ok(());
        }
        self.assert_holds(path, &read_bytes(proof, path)?)
    }
}

fn open_editor<P: ReadProof>(proof: &P, known: &KnownFiles, path: &Path) -> Result<HwpEditor, String> {
    let bytes = read_bytes(proof, path)?;
    known.assert_holds(path, &bytes)?;
    HwpEditor::open(&bytes).map_err(|error| error.to_string())
}

struct Document {
    reading: Reading,
    fields: Vec<FieldInfo>,
    controls: Vec<FormInfo>,
    /// In the order of their tables.
    cells: Vec<CellInfo>,
    /// Why no edit is taken.
    locked: Option<String>,
}

impl Document {
    fn load<P: ReadProof>(proof: &P, path: &Path) -> Result<Self, String> {
        Self::of(&read_bytes(proof, path)?).map_err(|error| error.to_string())
    }

    fn of(bytes: &[u8]) -> Result<Self, HwpError> {
        match HwpEditor::open(bytes) {
            Ok(editor) => {
                let mut cells = editor.cells()?;
                cells.sort_by_key(|cell| cell.table);
                Ok(Self { reading: editor.read()?, fields: editor.fields()?, controls: editor.forms()?, cells, locked: None })
            }
            Err(locked @ HwpError::DistributionLocked) => Ok(Self {
                reading: mixdog_hwp::read(bytes, &Limits::default())?,
                fields: Vec::new(),
                controls: Vec::new(),
                cells: Vec::new(),
                locked: Some(locked.to_string()),
            }),
            Err(error) => Err(error),
        }
    }

    fn table_count(&self) -> usize {
        self.cells.last().map_or(0, |cell| cell.table)
    }

    fn unread(&self) -> Vec<String> {
        self.reading.unread.iter().map(ToString::to_string).collect()
    }
}

/// Refuses a document the engine cannot read, in the engine's words; answers what the file held.
pub fn open_source<P: ReadProof>(proof: &P, path: &Path) -> Result<KnownFiles, String> {
    let bytes = read_bytes(proof, path)?;
    Document::of(&bytes).map_err(|error| error.to_string())?;
    let mut known = KnownFiles::default();
    known.learn(path, &bytes);
    Ok(known)
}

/// Refuses a document that can only be read, and one that is no longer what `known` holds of it.
pub fn assert_editable<P: ReadProof>(proof: &P, known: &KnownFiles, path: &Path) -> Result<(), String> {
    open_editor(proof, known, path).map(drop)
}

/// An open that names a document a session already holds: a file that changed since is taken as it is now.
pub fn reopen<P: ReadProof>(proof: &P, session: &mut Session) -> Result<(), String> {
    let path = PathBuf::from(&session.target);
    if session.format != "hwp" || session.known_files.assert_unchanged(proof, &path).is_ok() {
        return Ok(());
    }
    session.known_files.extend(open_source(proof, &path)?);
    session.snapshot_version += 1;
    session.caches = SessionCaches::default();
    Ok(())
}

// snapshot

fn field_value(field: &FieldInfo) -> Value {
    let kind = match field.kind {
        FieldKind::ClickHere => "click-here",
        FieldKind::Cell => "table-cell",
    };
    let mut entry = json!({ "path": field.address, "kind": kind, "value": field.value });
    if let Some(prompt) = &field.prompt {
        entry["prompt"] = json!(prompt);
    }
    if let Some(reason) = field.locked {
        entry["locked"] = json!(reason);
    }
    entry
}

fn control_value(place: usize, control: &FormInfo) -> Value {
    let (kind, state) = match control.kind {
        FormKind::CheckBox => ("check-box", json!(control.checked)),
        FormKind::RadioButton => ("radio-button", json!(control.checked)),
        FormKind::ComboBox => ("combo-box", json!(control.value)),
        FormKind::TextBox => ("text-box", json!(control.value)),
    };
    let mut entry = json!({ "path": format!("control:{place}"), "name": control.name, "kind": kind, "value": state });
    if !control.label.is_empty() {
        entry["label"] = json!(control.label);
    }
    entry
}

fn cell_value(cell: &CellInfo) -> Value {
    let mut entry = json!({ "path": cell.address, "value": cell.value });
    if cell.row_span > 1 {
        entry["rowSpan"] = json!(cell.row_span);
    }
    if cell.column_span > 1 {
        entry["columnSpan"] = json!(cell.column_span);
    }
    if let Some(reason) = cell.locked {
        entry["locked"] = json!(reason);
    }
    entry
}

/// The entries one page of a snapshot holds: those `target` names, from `offset` on, at most `limit`.
struct Window<'a> {
    target: &'a str,
    offset: f64,
    limit: f64,
    total: usize,
    returned: usize,
}

impl Window<'_> {
    /// Whether the next entry is on the page; `table` is the table a cell stands in.
    fn takes(&mut self, path: &str, table: Option<usize>) -> bool {
        if !self.target.is_empty() && self.target != path && table.is_none_or(|table| self.target != format!("t{table}")) {
            return false;
        }
        self.total += 1;
        let taken = self.total as f64 > self.offset && (self.returned as f64) < self.limit;
        self.returned += usize::from(taken);
        taken
    }
}

/// The document: its fields, the controls it only shows, its table cells and its lines of text, in that order. `options`
/// is the tool's: `paged: true` with `offset` and `limit` for a page of these entries, `target` for the entry or table at
/// one address.
pub fn snapshot<P: ReadProof>(proof: &P, path: &Path, options: &Value) -> Result<Value, String> {
    let document = Document::load(proof, path)?;
    let paged = options.get("paged") == Some(&Value::Bool(true));
    let number = |key: &str, default: f64| match to_number_of(options.get(key)) {
        value if paged && value.is_finite() && value > 0.0 => value,
        _ => default,
    };
    let target = options.get("target").and_then(Value::as_str).unwrap_or_default();
    let mut window = Window { target, offset: number("offset", 0.0), limit: number("limit", f64::INFINITY), total: 0, returned: 0 };

    let fields: Vec<Value> = document.fields.iter().filter(|field| window.takes(&field.address, None)).map(field_value).collect();
    let mut controls = Vec::new();
    for (at, control) in document.controls.iter().enumerate() {
        let entry = control_value(at + 1, control);
        if window.takes(entry["path"].as_str().unwrap_or_default(), None) {
            controls.push(entry);
        }
    }
    let mut tables: Vec<(usize, Vec<Value>)> = Vec::new();
    for cell in document.cells.iter().filter(|cell| window.takes(&cell.address, Some(cell.table))) {
        if tables.last().is_none_or(|(table, _)| *table != cell.table) {
            tables.push((cell.table, Vec::new()));
        }
        if let Some((_, cells)) = tables.last_mut() {
            cells.push(cell_value(cell));
        }
    }
    let mut lines = Vec::new();
    for (at, line) in document.reading.text.lines().enumerate().filter(|(_, line)| !line.trim().is_empty()) {
        let path = format!("line:{}", at + 1);
        if window.takes(&path, None) {
            lines.push(json!({ "path": path, "text": line }));
        }
    }

    let mut snapshot = Map::new();
    snapshot.insert("format".to_owned(), json!("hwp"));
    snapshot.insert("file".to_owned(), json!(path.to_string_lossy()));
    if let Some(locked) = &document.locked {
        snapshot.insert("locked".to_owned(), json!(locked));
    }
    snapshot.insert("fieldCount".to_owned(), json!(document.fields.len()));
    snapshot.insert("controlCount".to_owned(), json!(document.controls.len()));
    snapshot.insert("tableCount".to_owned(), json!(document.table_count()));
    snapshot.insert("cellCount".to_owned(), json!(document.cells.len()));
    snapshot.insert("fields".to_owned(), Value::Array(fields));
    if !controls.is_empty() {
        snapshot.insert("controls".to_owned(), Value::Array(controls));
        snapshot.insert("controlsNote".to_owned(), json!(CONTROLS_NOTE));
    }
    let tables = tables.into_iter().map(|(table, cells)| json!({ "path": format!("t{table}"), "cells": cells })).collect();
    snapshot.insert("tables".to_owned(), Value::Array(tables));
    snapshot.insert("lines".to_owned(), Value::Array(lines));
    snapshot.insert("notRead".to_owned(), json!(document.unread()));
    if paged {
        let next = window.offset + window.returned as f64;
        snapshot.insert(
            "pagination".to_owned(),
            json!({
                "unit": "entry",
                "offset": json_number(window.offset),
                "limit": json_number(window.limit),
                "returned": window.returned,
                "total": window.total,
                "nextOffset": if next < window.total as f64 { json_number(next) } else { Value::Null },
            }),
        );
    }
    Ok(Value::Object(snapshot))
}

// operations

/// `String(operation[key] ?? '')`.
fn text_field(operation: &Value, key: &str) -> String {
    operation.get(key).filter(|value| !value.is_null()).map(value_to_string).unwrap_or_default()
}

/// The operations in order on the document at `path`, then one verified write. An operation that fails stops the batch
/// before anything is written, as does a file that is no longer what `known` holds of it.
pub fn apply_batch<P: WriteProof>(proof: &P, note: &dyn WriteNote, known: &mut KnownFiles, path: &Path, operations: &[Value]) -> Result<Vec<Value>, String> {
    let mut editor = open_editor(proof, known, path)?;
    let mut results = Vec::with_capacity(operations.len());
    for (at, operation) in operations.iter().enumerate() {
        results.push(apply_operation(&mut editor, operation).map_err(|message| format!("operation {}: {message}", at + 1))?);
    }
    let saved = editor.save(format_of(path)?).map_err(|error| error.to_string())?;
    write_whole(proof, note, known, path, &saved.bytes)?;
    if !saved.lost.is_empty()
        && let Some(last) = results.last_mut()
    {
        last["lost"] = json!(saved.lost);
    }
    Ok(results)
}

fn apply_operation(editor: &mut HwpEditor, operation: &Value) -> Result<Value, String> {
    let op = text_field(operation, "op");
    match op.as_str() {
        "replace_text" => {
            let done = editor.replace_text(&text_field(operation, "find"), &text_field(operation, "replace")).map_err(|error| error.to_string())?;
            let mut result = json!({ "op": op, "changed": done.replaced > 0, "count": done.replaced });
            if done.skipped > 0 {
                let left = format!(
                    "{} match(es) left as they are: each runs across an object or a field's edge, or stands in a comment or page background; change them in Hangul",
                    done.skipped
                );
                result[if done.replaced > 0 { "skipped" } else { "unchangedReason" }] = json!(left);
            }
            Ok(result)
        }
        "set_table_cell" => {
            let address = cell_address(operation)?;
            editor.set_cell(&address, &text_field(operation, "text")).map_err(|error| match error {
                HwpError::UnknownAddress { .. } => {
                    format!("no table cell starts at {address}; action:'snapshot' lists the cells, a merged one under its first row and column")
                }
                HwpError::NotFillable { .. } => format!("{error}; fill the fields or inner cells it holds by their own addresses, or edit it in Hangul"),
                other => other.to_string(),
            })?;
            Ok(json!({ "op": op, "changed": true, "cell": address }))
        }
        "set_field" => {
            let address = field_address(editor, &text_field(operation, "field"))?;
            editor.set_field(&address, &text_field(operation, "text")).map_err(|error| match error {
                HwpError::NotFillable { .. } => format!("{error}; edit it in Hangul"),
                other => other.to_string(),
            })?;
            Ok(json!({ "op": op, "changed": true, "field": address }))
        }
        _ => Err(format!("a Hangul document does not support operation {op}; use set_field, set_table_cell or replace_text")),
    }
}

/// The cell an operation names: `cell: 't3r2c1'`, or `table`, `row` and `col` as Word takes them.
fn cell_address(operation: &Value) -> Result<String, String> {
    let named = js_to_lowercase(js_trim(&text_field(operation, "cell")));
    if !named.is_empty() {
        return Ok(named);
    }
    let place = |key: &str| {
        let number = to_number_of(operation.get(key));
        if number.fract() == 0.0 && number >= 1.0 { Ok(number as u64) } else { Err(format!("{key} counts from 1")) }
    };
    Ok(format!("t{}r{}c{}", place("table")?, place("row")?, place("col")?))
}

/// The address of the field a caller names by its address or its name.
fn field_address(editor: &HwpEditor, named: &str) -> Result<String, String> {
    let fields = editor.fields().map_err(|error| error.to_string())?;
    let prefixed = format!("field:{named}");
    if let Some(field) = fields.iter().find(|field| field.address == named || field.address == prefixed) {
        return Ok(field.address.clone());
    }
    let controls = editor.forms().map_err(|error| error.to_string())?;
    let control = controls.iter().enumerate().find(|(at, control)| {
        let name = named.strip_prefix("field:").unwrap_or(named);
        named == format!("control:{}", at + 1) || (!control.name.is_empty() && control.name == name)
    });
    if let Some((_, control)) = control {
        let kind = match control.kind {
            FormKind::CheckBox => "check box",
            FormKind::RadioButton => "radio button",
            FormKind::ComboBox => "combo box",
            FormKind::TextBox => "form text box",
        };
        return Err(format!("\"{named}\" is a {kind}, which cannot be set here: ask the user to set it in Hangul"));
    }
    if fields.is_empty() {
        return Err(format!("no field is named \"{named}\": this document has no fields, so fill its table cells with set_table_cell"));
    }
    let mut known: Vec<&str> = fields.iter().take(NAMED_FIELDS).map(|field| field.address.as_str()).collect();
    if fields.len() > NAMED_FIELDS {
        known.push("…");
    }
    Err(format!("no field is named \"{named}\"; the document has {}", known.join(", ")))
}

// saving

/// The format a file is written in: the one its name says.
fn format_of(path: &Path) -> Result<HangulFormat, String> {
    HangulFormat::of_name(&path.to_string_lossy()).ok_or_else(|| NO_EXPORT.to_owned())
}

fn write_whole<P: WriteProof>(proof: &P, note: &dyn WriteNote, known: &mut KnownFiles, path: &Path, bytes: &[u8]) -> Result<(), String> {
    known.assert_unchanged(proof, path)?;
    note.note_write(path);
    mixdog_statefile::write_file(proof, path, bytes, &Opts { mode: 0o644, ..Opts::default() }).map_err(|error| {
        format!("{} could not be written and is as it was ({error}); if it is open in Hangul, close it there and save again", path.display())
    })?;
    known.learn(path, bytes);
    Ok(())
}

/// The document at `from` written to `to` in the format of its name, and the embedded parts that format could not take. A
/// document already in that format keeps its bytes. A `to` that is no longer what `known` holds of it is left alone.
pub fn save_as<P: WriteProof>(proof: &P, note: &dyn WriteNote, known: &mut KnownFiles, from: &Path, to: &Path) -> Result<Vec<String>, String> {
    write_copy(proof, note, known, read_bytes(proof, from)?, from, to)
}

/// [`save_as`] for a session that opens on the copy: what both files hold is known from here on.
pub fn open_copy<P: WriteProof>(proof: &P, note: &dyn WriteNote, from: &Path, to: &Path) -> Result<(KnownFiles, Vec<String>), String> {
    let bytes = read_bytes(proof, from)?;
    let mut known = KnownFiles::default();
    known.learn(from, &bytes);
    let lost = write_copy(proof, note, &mut known, bytes, from, to)?;
    Ok((known, lost))
}

fn write_copy<P: WriteProof>(proof: &P, note: &dyn WriteNote, known: &mut KnownFiles, bytes: Vec<u8>, from: &Path, to: &Path) -> Result<Vec<String>, String> {
    let format = format_of(to)?;
    let (bytes, lost) = match HwpEditor::open(&bytes) {
        Ok(editor) if editor.format() == format => (bytes, Vec::new()),
        Ok(editor) => {
            let saved = editor.save(format).map_err(|error| error.to_string())?;
            (saved.bytes, saved.lost)
        }
        Err(HwpError::DistributionLocked) if HangulFormat::of_name(&from.to_string_lossy()) == Some(format) => {
            mixdog_hwp::read(&bytes, &Limits::default()).map_err(|error| error.to_string())?;
            (bytes, Vec::new())
        }
        Err(error) => return Err(error.to_string()),
    };
    write_whole(proof, note, known, to, &bytes)?;
    Ok(lost)
}

// checks

/// Whether the document opens, and what it holds.
pub fn validate<P: ReadProof>(proof: &P, path: &Path) -> Result<Value, String> {
    let document = Document::load(proof, path)?;
    Ok(json!({
        "ok": true,
        "format": "hwp",
        "editable": document.locked.is_none(),
        "fields": document.fields.len(),
        "controls": document.controls.len(),
        "tables": document.table_count(),
        "cells": document.cells.len(),
        "notRead": document.unread(),
        "validation": "hangul-document-opens",
    }))
}

/// The click-here fields that still show only their prompt.
pub fn issues<P: ReadProof>(proof: &P, path: &Path) -> Result<Value, String> {
    let document = Document::load(proof, path)?;
    let found: Vec<Value> = document
        .fields
        .iter()
        .filter(|field| field.kind == FieldKind::ClickHere && field.value.is_empty() && field.locked.is_none())
        .map(|field| json!({ "severity": "info", "code": "unfilled_field", "path": field.address, "message": "The field is not filled in." }))
        .collect();
    Ok(json!({ "ok": true, "format": "hwp", "issueCount": found.len(), "issues": found }))
}

/// The addresses an operation touches.
pub fn operation_paths(operation: &Value, result: &Value) -> Vec<String> {
    let address = ["cell", "field"].iter().find_map(|key| result.get(*key).or_else(|| operation.get(*key)).filter(|value| truthy(value)));
    vec![address.map_or_else(|| "/".to_owned(), value_to_string)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_is_named_by_its_address_or_as_word_names_one() {
        assert_eq!(cell_address(&json!({ "cell": " T3R2C1 " })), Ok("t3r2c1".to_owned()));
        assert_eq!(cell_address(&json!({ "table": 3, "row": "2", "col": 1 })), Ok("t3r2c1".to_owned()));
        assert_eq!(cell_address(&json!({ "table": 3, "row": 0, "col": 1 })), Err("row counts from 1".to_owned()));
    }

    #[test]
    fn an_operation_names_the_address_it_filled() {
        let paths = |operation: Value, result: Value| operation_paths(&operation, &result);
        assert_eq!(paths(json!({ "op": "set_table_cell", "table": 1, "row": 1, "col": 2 }), json!({ "cell": "t1r1c2" })), ["t1r1c2"]);
        assert_eq!(paths(json!({ "op": "set_field", "field": "성명" }), json!({ "field": "field:성명" })), ["field:성명"]);
        assert_eq!(paths(json!({ "op": "replace_text", "find": "a" }), json!({ "count": 1 })), ["/"]);
    }
}
