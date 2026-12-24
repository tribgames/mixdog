//! Filling a form and replacing text, then saving a copy that has been read back.
//!
//! An address names a place, not a position in memory: `field:NAME` (`field:NAME#2` for the second field of one name)
//! and `t3r2c1` (the first cell of the second row of the third table), tables and fields counted in document order. An
//! edit never adds or removes a table or a field, so an address stays good for the life of the editor.

use std::collections::HashMap;

use mixdog_ooxml_text::Limits;
use mixdog_ooxml_text::hangul::HangulFormat;
use rhwp::model::control::Control;
use rhwp::model::control::Field;
use rhwp::model::control::FieldType;
use rhwp::model::document::Document;
use rhwp::model::paragraph::Paragraph;
use rhwp::model::shape::Caption;
use rhwp::model::shape::ShapeObject;
use rhwp::model::table::Cell;
use rhwp::model::table::Table;

use crate::census::Census;
use crate::census::census;
use crate::engine;
use crate::error::HwpError;
use crate::read::Reading;
use crate::read::is_distribution_notice;
use crate::read::read_document;

const HOLDS_OBJECT: &str = "it holds a table, picture, field or other object";
const SPANS_PARAGRAPHS: &str = "it spans more than one paragraph";
const CONTROL_CHARACTER: &str = "the value holds a control character";

/// A click-here field, or a table cell that carries a field name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldInfo {
    pub address: String,
    pub name: String,
    /// The text it shows; empty while it shows only its prompt.
    pub value: String,
    /// The prompt an unfilled field shows.
    pub prompt: Option<String>,
    /// Why [`HwpEditor::set_field`] refuses it.
    pub locked: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellInfo {
    pub address: String,
    /// The table, row and column, from 1.
    pub table: usize,
    pub row: u16,
    pub column: u16,
    pub row_span: u16,
    pub column_span: u16,
    /// The cell's own paragraphs, one per line.
    pub value: String,
    /// Why [`HwpEditor::set_cell`] refuses it.
    pub locked: Option<&'static str>,
}

/// What [`HwpEditor::replace_text`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Replaced {
    pub replaced: usize,
    /// Matches left alone: one that runs across an object or a field's edge, or stands in a comment or page background.
    pub skipped: usize,
}

/// A saved copy, already reopened and compared with the document it was saved from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub bytes: Vec<u8>,
    /// Embedded parts (pictures, objects) the target could not take, by their path.
    pub lost: Vec<String>,
}

pub struct HwpEditor {
    document: Document,
    census: Census,
}

impl HwpEditor {
    pub fn open(bytes: &[u8]) -> Result<Self, HwpError> {
        engine::guarded(|| {
            let census = match census(bytes, &Limits::default()) {
                Err(HwpError::DistributionUnreadable { .. }) => return Err(HwpError::DistributionLocked),
                census => census?,
            };
            if census.distribution {
                return Err(HwpError::DistributionLocked);
            }
            let document = engine::open(bytes)?;
            if is_distribution_notice(&read_document(&document, &census)) {
                return Err(HwpError::DistributionLocked);
            }
            Ok(Self { document, census })
        })
    }

    /// The format the document was opened from.
    pub fn format(&self) -> HangulFormat {
        self.census.format
    }

    /// The text of the document as edited so far.
    pub fn read(&self) -> Result<Reading, HwpError> {
        engine::guarded(|| Ok(read_document(&self.document, &self.census)))
    }

    pub fn fields(&self) -> Result<Vec<FieldInfo>, HwpError> {
        engine::guarded(|| Ok(list(&self.document).0))
    }

    pub fn cells(&self) -> Result<Vec<CellInfo>, HwpError> {
        engine::guarded(|| Ok(list(&self.document).1))
    }

    /// Fills the field at `address` of [`Self::fields`].
    pub fn set_field(&mut self, address: &str, value: &str) -> Result<(), HwpError> {
        self.fill(address, value, |place, found| match place {
            Place::Field(paragraph, control) => found.field(paragraph, *control) == address,
            Place::Cell(_, cell) => found.cell_field(cell).as_deref() == Some(address),
        })
    }

    /// Replaces the text of the cell at `address` of [`Self::cells`]; each line of `value` becomes a paragraph.
    pub fn set_cell(&mut self, address: &str, value: &str) -> Result<(), HwpError> {
        self.fill(address, value, |place, _| matches!(place, Place::Cell(table, cell) if cell_address(*table, cell) == address))
    }

    /// Replaces every `find` in the body, tables, text boxes, page headers and footers, notes and captions. A match
    /// never runs over a paragraph's end, and case counts.
    pub fn replace_text(&mut self, find: &str, with: &str) -> Result<Replaced, HwpError> {
        if find.is_empty() {
            return Err(HwpError::EmptySearch);
        }
        let with = clean(find, with)?;
        engine::guarded(|| {
            let mut done = Replaced::default();
            for section in &mut self.document.sections {
                let before = done.replaced;
                replace_in(&mut section.paragraphs, find, &with, false, &mut done)?;
                for page in &mut section.section_def.master_pages {
                    replace_in(&mut page.paragraphs, find, &with, true, &mut done)?;
                }
                if done.replaced > before {
                    section.raw_stream = None;
                }
            }
            Ok(done)
        })
    }

    /// The document as the bytes of `format`, reopened and compared before they are returned.
    pub fn save(&self, format: HangulFormat) -> Result<Saved, HwpError> {
        engine::guarded(|| {
            let (bytes, lost) = engine::save(&self.document, self.census.format, format)?;
            verify(&self.document, &self.census, &bytes)?;
            Ok(Saved { bytes, lost })
        })
    }

    fn fill(&mut self, address: &str, value: &str, wanted: impl Fn(&Place<'_>, &mut Names) -> bool + Send + Sync) -> Result<(), HwpError> {
        let value = clean(address, value)?;
        engine::guarded(|| {
            let mut names = Names::default();
            let mut tables = 0;
            for section in &mut self.document.sections {
                let filled = fill_in(&mut section.paragraphs, &mut tables, &mut |place| wanted(place, &mut names), &value);
                if let Some(filled) = filled {
                    section.raw_stream = None;
                    return filled.map_err(|reason| HwpError::NotFillable { address: address.to_owned(), reason });
                }
            }
            Err(HwpError::UnknownAddress { address: address.to_owned() })
        })
    }
}

/// A value as paragraph text: `\n` ends a line, a tab is kept, and nothing else below a blank belongs in a document.
fn clean(address: &str, value: &str) -> Result<String, HwpError> {
    let value = value.replace("\r\n", "\n").replace('\r', "\n");
    if value.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t')) {
        return Err(HwpError::NotFillable { address: address.to_owned(), reason: CONTROL_CHARACTER });
    }
    Ok(value)
}

/// Something an address can name.
enum Place<'a> {
    Field(&'a Paragraph, usize),
    Cell(usize, &'a Cell),
}

/// How often each field name was met.
#[derive(Default)]
struct Names(HashMap<String, usize>);

impl Names {
    fn address(&mut self, name: &str) -> String {
        let count = self.0.entry(name.to_owned()).or_default();
        *count += 1;
        if *count == 1 { format!("field:{name}") } else { format!("field:{name}#{count}") }
    }

    fn field(&mut self, paragraph: &Paragraph, control: usize) -> String {
        let name = click_here(paragraph, control).and_then(Field::field_name).unwrap_or_default().to_owned();
        self.address(&name)
    }

    fn cell_field(&mut self, cell: &Cell) -> Option<String> {
        cell_field_name(cell).map(|name| self.address(name))
    }
}

fn cell_field_name(cell: &Cell) -> Option<&str> {
    cell.field_name.as_deref().filter(|name| !name.is_empty())
}

fn cell_address(table: usize, cell: &Cell) -> String {
    format!("t{table}r{}c{}", u32::from(cell.row) + 1, u32::from(cell.col) + 1)
}

fn click_here(paragraph: &Paragraph, control: usize) -> Option<&Field> {
    match paragraph.controls.get(control) {
        Some(Control::Field(field)) if field.field_type == FieldType::ClickHere => Some(field),
        _ => None,
    }
}

/// The paragraph lists inside a control an edit may reach, in reading order; a table's cells are not among them.
fn inner(control: &Control) -> Vec<&Vec<Paragraph>> {
    fn caption(caption: Option<&Caption>) -> Vec<&Vec<Paragraph>> {
        caption.map(|caption| &caption.paragraphs).into_iter().collect()
    }
    fn shape(object: &ShapeObject) -> Vec<&Vec<Paragraph>> {
        match object {
            ShapeObject::Group(group) => group.children.iter().flat_map(shape).chain(caption(group.caption.as_ref())).collect(),
            ShapeObject::Picture(picture) => caption(picture.caption.as_ref()),
            ShapeObject::Chart(chart) => caption(chart.caption.as_ref()),
            ShapeObject::Ole(ole) => caption(ole.caption.as_ref()),
            _ => object.drawing().map_or_else(Vec::new, |drawing| {
                drawing.text_box.iter().map(|text_box| &text_box.paragraphs).chain(caption(drawing.caption.as_ref())).collect()
            }),
        }
    }
    match control {
        Control::Table(table) => caption(table.caption.as_ref()),
        Control::Shape(object) => shape(object),
        Control::Picture(picture) => caption(picture.caption.as_ref()),
        Control::Equation(equation) => caption(equation.caption.as_ref()),
        Control::Header(header) => vec![&header.paragraphs],
        Control::Footer(footer) => vec![&footer.paragraphs],
        Control::Footnote(note) => vec![&note.paragraphs],
        Control::Endnote(note) => vec![&note.paragraphs],
        _ => Vec::new(),
    }
}

/// [`inner`], to edit.
fn inner_mut(control: &mut Control) -> Vec<&mut Vec<Paragraph>> {
    fn caption(caption: Option<&mut Caption>) -> Vec<&mut Vec<Paragraph>> {
        caption.map(|caption| &mut caption.paragraphs).into_iter().collect()
    }
    fn shape(object: &mut ShapeObject) -> Vec<&mut Vec<Paragraph>> {
        match object {
            ShapeObject::Group(group) => group.children.iter_mut().flat_map(shape).chain(caption(group.caption.as_mut())).collect(),
            ShapeObject::Picture(picture) => caption(picture.caption.as_mut()),
            ShapeObject::Chart(chart) => caption(chart.caption.as_mut()),
            ShapeObject::Ole(ole) => caption(ole.caption.as_mut()),
            _ => object.drawing_mut().map_or_else(Vec::new, |drawing| {
                drawing.text_box.iter_mut().map(|text_box| &mut text_box.paragraphs).chain(caption(drawing.caption.as_mut())).collect()
            }),
        }
    }
    match control {
        Control::Table(table) => caption(table.caption.as_mut()),
        Control::Shape(object) => shape(object),
        Control::Picture(picture) => caption(picture.caption.as_mut()),
        Control::Equation(equation) => caption(equation.caption.as_mut()),
        Control::Header(header) => vec![&mut header.paragraphs],
        Control::Footer(footer) => vec![&mut footer.paragraphs],
        Control::Footnote(note) => vec![&mut note.paragraphs],
        Control::Endnote(note) => vec![&mut note.paragraphs],
        _ => Vec::new(),
    }
}

fn list(document: &Document) -> (Vec<FieldInfo>, Vec<CellInfo>) {
    let mut lists = Lists::default();
    for section in &document.sections {
        lists.paragraphs(&section.paragraphs);
    }
    (lists.fields, lists.cells)
}

#[derive(Default)]
struct Lists {
    names: Names,
    tables: usize,
    fields: Vec<FieldInfo>,
    cells: Vec<CellInfo>,
}

impl Lists {
    fn paragraphs(&mut self, paragraphs: &[Paragraph]) {
        for paragraph in paragraphs {
            for (at, control) in paragraph.controls.iter().enumerate() {
                if let Some(field) = click_here(paragraph, at) {
                    self.field(paragraph, at, field);
                }
                if let Control::Table(table) = control {
                    self.table(table);
                }
                for inner in inner(control) {
                    self.paragraphs(inner);
                }
            }
        }
    }

    fn field(&mut self, paragraph: &Paragraph, at: usize, field: &Field) {
        let (shown, locked) = match field_span(paragraph, at) {
            Ok((start, end)) => (slice(&paragraph.text, start, end), None),
            Err(reason) => (String::new(), Some(reason)),
        };
        let prompt = field.guide_text().map(str::to_owned);
        let unfilled = !field.is_dirty() && prompt.as_deref().is_some_and(|prompt| prompt.trim() == shown.trim());
        self.fields.push(FieldInfo {
            address: self.names.field(paragraph, at),
            name: field.field_name().unwrap_or_default().to_owned(),
            value: if unfilled { String::new() } else { shown },
            prompt,
            locked,
        });
    }

    fn table(&mut self, table: &Table) {
        self.tables += 1;
        let number = self.tables;
        for cell in &table.cells {
            let value = cell_text(cell);
            let locked = cell_lock(cell);
            if let Some(address) = self.names.cell_field(cell) {
                let name = cell_field_name(cell).unwrap_or_default().to_owned();
                self.fields.push(FieldInfo { address, name, value: value.clone(), prompt: None, locked });
            }
            self.cells.push(CellInfo {
                address: cell_address(number, cell),
                table: number,
                row: cell.row.saturating_add(1),
                column: cell.col.saturating_add(1),
                row_span: cell.row_span,
                column_span: cell.col_span,
                value,
                locked,
            });
            self.paragraphs(&cell.paragraphs);
        }
    }
}

fn slice(text: &str, start: usize, end: usize) -> String {
    text.chars().skip(start).take(end.saturating_sub(start)).collect()
}

/// The characters a click-here field holds, or why it takes no text.
fn field_span(paragraph: &Paragraph, control: usize) -> Result<(usize, usize), &'static str> {
    let range = paragraph.field_ranges.iter().find(|range| range.control_idx == control).ok_or(SPANS_PARAGRAPHS)?;
    if range.inner_slot_count > 0 {
        return Err(HOLDS_OBJECT);
    }
    let inside = |place: usize| place > range.start_char_idx && place < range.end_char_idx;
    if paragraph.control_text_positions().into_iter().any(inside) {
        return Err(HOLDS_OBJECT);
    }
    Ok((range.start_char_idx, range.end_char_idx))
}

fn cell_text(cell: &Cell) -> String {
    cell.paragraphs.iter().map(|paragraph| paragraph.text.as_str()).collect::<Vec<_>>().join("\n")
}

fn cell_lock(cell: &Cell) -> Option<&'static str> {
    let plain = |paragraph: &Paragraph| paragraph.controls.is_empty() && paragraph.orphan_field_ends.is_empty();
    (cell.paragraphs.is_empty() || !cell.paragraphs.iter().all(plain)).then_some(HOLDS_OBJECT)
}

/// Fills the first place `wanted` accepts; `None` when it is not among these paragraphs. Visits places in the order
/// [`Lists`] does.
fn fill_in(paragraphs: &mut [Paragraph], tables: &mut usize, wanted: &mut dyn FnMut(&Place<'_>) -> bool, value: &str) -> Option<Result<(), &'static str>> {
    for paragraph in paragraphs {
        for at in 0..paragraph.controls.len() {
            if click_here(paragraph, at).is_some() && wanted(&Place::Field(paragraph, at)) {
                return Some(fill_field(paragraph, at, value));
            }
            let control = &mut paragraph.controls[at];
            if let Control::Table(table) = control {
                *tables += 1;
                let number = *tables;
                for cell in &mut table.cells {
                    if wanted(&Place::Cell(number, cell)) {
                        return Some(fill_cell(cell, value));
                    }
                    if let Some(filled) = fill_in(&mut cell.paragraphs, tables, wanted, value) {
                        return Some(filled);
                    }
                }
            }
            for inner in inner_mut(control) {
                if let Some(filled) = fill_in(inner, tables, wanted, value) {
                    return Some(filled);
                }
            }
        }
    }
    None
}

const FIELD_FILLED: u32 = 1 << 15;

fn fill_field(paragraph: &mut Paragraph, control: usize, value: &str) -> Result<(), &'static str> {
    let (start, end) = field_span(paragraph, control)?;
    let mut edited = paragraph.clone();
    write_text(&mut edited, start, end - start, value)?;
    if field_span(&edited, control) != Ok((start, start + value.chars().count())) {
        return Err("another field stands at the same place");
    }
    if let Some(Control::Field(field)) = edited.controls.get_mut(control) {
        if value.is_empty() {
            field.properties &= !FIELD_FILLED;
        } else {
            field.properties |= FIELD_FILLED;
        }
    }
    *paragraph = edited;
    Ok(())
}

fn fill_cell(cell: &mut Cell, value: &str) -> Result<(), &'static str> {
    if let Some(reason) = cell_lock(cell) {
        return Err(reason);
    }
    let mut filled = Vec::new();
    for (at, line) in value.split('\n').enumerate() {
        let mut paragraph = match (cell.paragraphs.get(at), cell.paragraphs.last()) {
            (Some(kept), _) => kept.clone(),
            (None, Some(last)) => Paragraph::new_empty_like(last),
            (None, None) => Paragraph::new_empty(),
        };
        let length = paragraph.text.chars().count();
        write_text(&mut paragraph, 0, length, line)?;
        filled.push(paragraph);
    }
    cell.paragraphs = filled;
    Ok(())
}

/// Puts `with` in the place of `count` characters, keeping their look, and checks that nothing else moved.
fn write_text(paragraph: &mut Paragraph, start: usize, count: usize, with: &str) -> Result<(), &'static str> {
    let expected = slice(&paragraph.text, 0, start) + with + &slice(&paragraph.text, start + count, usize::MAX);
    let mut edited = paragraph.clone();
    edited.replace_text_inheriting_char_shapes(start, count, with);
    if edited.text != expected || edited.controls.len() != paragraph.controls.len() {
        return Err("the document engine cannot edit this paragraph");
    }
    *paragraph = edited;
    // The stored line breaks belong to the old text; without them the program that opens the file lays it out afresh.
    paragraph.invalidate_layout_inputs();
    paragraph.line_segs.clear();
    if paragraph.text.is_empty() && paragraph.controls.is_empty() {
        paragraph.has_para_text = false;
    }
    Ok(())
}

fn replace_in(paragraphs: &mut [Paragraph], find: &str, with: &str, aside: bool, done: &mut Replaced) -> Result<(), HwpError> {
    let length = find.chars().count();
    for paragraph in paragraphs {
        let edges: Vec<usize> = if paragraph.text.contains(find) {
            let ranges = paragraph.field_ranges.iter().flat_map(|range| [range.start_char_idx, range.end_char_idx]);
            paragraph.control_text_positions().into_iter().chain(ranges).chain(paragraph.orphan_field_ends.iter().map(|end| end.char_idx)).collect()
        } else {
            Vec::new()
        };
        // The blank of an automatic number is not text.
        let numbers: Vec<usize> = if edges.is_empty() {
            Vec::new()
        } else {
            let places = paragraph.control_text_positions();
            paragraph.controls.iter().zip(places).filter(|(control, _)| matches!(control, Control::AutoNumber(_))).map(|(_, place)| place).collect()
        };
        let matches: Vec<usize> = paragraph.text.match_indices(find).map(|(byte, _)| paragraph.text[..byte].chars().count()).collect();
        // From the end, so the places before stay true.
        for start in matches.into_iter().rev() {
            let end = start + length;
            let crossed = edges.iter().any(|&edge| edge > start && edge < end) || numbers.iter().any(|&place| place >= start && place < end);
            if aside || crossed || write_text(paragraph, start, length, with).is_err() {
                done.skipped += 1;
            } else {
                done.replaced += 1;
            }
        }
        for control in &mut paragraph.controls {
            if let Control::Table(table) = control {
                for cell in &mut table.cells {
                    replace_in(&mut cell.paragraphs, find, with, aside, done)?;
                }
            }
            match control {
                Control::HiddenComment(comment) => replace_in(&mut comment.paragraphs, find, with, true, done)?,
                Control::Field(field) => replace_in(&mut field.memo_paragraphs, find, with, true, done)?,
                _ => {}
            }
            for inner in inner_mut(control) {
                replace_in(inner, find, with, aside, done)?;
            }
        }
    }
    Ok(())
}

/// Reopens `bytes` and compares every line of text, every field and every cell with `document`.
fn verify(document: &Document, before: &Census, bytes: &[u8]) -> Result<(), HwpError> {
    let failed = |detail: String| HwpError::Verification { detail };
    let after = census(bytes, &Limits::default()).map_err(|error| failed(error.to_string()))?;
    let reopened = engine::open(bytes).map_err(|error| failed(error.to_string()))?;
    let expected = read_document(document, before);
    let found = read_document(&reopened, &after);
    if expected.text != found.text {
        let mut lines = expected.text.lines().zip(found.text.lines()).enumerate();
        let detail = match lines.find(|(_, (expected, found))| expected != found) {
            Some((at, (expected, found))) => format!("line {}: \"{}\" became \"{}\"", at + 1, excerpt(expected), excerpt(found)),
            None => format!("{} lines became {}", expected.text.lines().count(), found.text.lines().count()),
        };
        return Err(failed(detail));
    }
    let (fields, cells) = list(document);
    let (saved_fields, saved_cells) = list(&reopened);
    if let Some(field) = fields.iter().find(|field| !saved_fields.iter().any(|saved| saved.address == field.address && saved.value == field.value)) {
        return Err(failed(format!("{} is not \"{}\"", field.address, excerpt(&field.value))));
    }
    if cells.len() != saved_cells.len() {
        return Err(failed(format!("{} table cells became {}", cells.len(), saved_cells.len())));
    }
    match cells.iter().zip(&saved_cells).find(|(cell, saved)| (&cell.address, &cell.value) != (&saved.address, &saved.value)) {
        Some((cell, _)) => Err(failed(format!("cell {} is not \"{}\"", cell.address, excerpt(&cell.value)))),
        None => Ok(()),
    }
}

fn excerpt(text: &str) -> String {
    slice(text, 0, 80)
}
