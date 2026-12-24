//! A Hangul document as text, in the form the `.docx` reader gives: cells separated by tabs, rows by newlines, notes cited
//! as `[note N]` and listed below the body, page headers and footers after them. What the document shows and the text
//! cannot hold is counted.

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use mixdog_ooxml_text::Limits;
use mixdog_ooxml_text::cap_output;
use rhwp::model::control::AutoNumber;
use rhwp::model::control::AutoNumberType;
use rhwp::model::control::Control;
use rhwp::model::control::FormObject;
use rhwp::model::control::FormType;
use rhwp::model::document::Document;
use rhwp::model::image::Picture;
use rhwp::model::paragraph::Paragraph;
use rhwp::model::shape::Caption;
use rhwp::model::shape::CaptionDirection;
use rhwp::model::shape::ShapeObject;
use rhwp::model::style::HeadType;
use rhwp::model::table::Table;

use crate::census::Census;
use crate::census::census;
use crate::census::counted;
use crate::engine;
use crate::equation;
use crate::error::HwpError;

/// Something the document holds that its text does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnreadKind {
    /// A picture: its place and name are in the text.
    Image,
    Chart,
    EmbeddedObject,
    /// A line or shape with no words in it.
    Drawing,
    /// An equation given as its original script.
    Equation,
    /// A number or bullet the paragraph's style puts before it.
    ParagraphNumber,
    /// An object the engine does not know.
    UnknownObject,
    /// Characters the file holds and the text lacks, in a document with tracked changes.
    TrackedChangeCharacters,
    /// Characters the file holds and the text lacks.
    MissingCharacters,
    /// Equations the file holds and the text lacks.
    MissingEquations,
}

impl UnreadKind {
    fn describe(self, count: usize) -> String {
        let (one, many) = match self {
            Self::Image => ("image", "images"),
            Self::Chart => ("chart", "charts"),
            Self::EmbeddedObject => ("embedded object", "embedded objects"),
            Self::Drawing => ("drawing without text", "drawings without text"),
            Self::Equation => ("equation left as its Hangul script", "equations left as their Hangul script"),
            Self::ParagraphNumber => ("automatic paragraph number or bullet", "automatic paragraph numbers or bullets"),
            Self::UnknownObject => ("object of an unknown kind", "objects of an unknown kind"),
            Self::TrackedChangeCharacters => ("character changed or deleted under change tracking", "characters changed or deleted under change tracking"),
            Self::MissingCharacters => ("character of text that could not be read", "characters of text that could not be read"),
            Self::MissingEquations => ("equation that could not be read", "equations that could not be read"),
        };
        format!("{count} {}", if count == 1 { one } else { many })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unread {
    pub kind: UnreadKind,
    pub count: usize,
}

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.kind.describe(self.count))
    }
}

/// How much was read. Characters are the visible ones, without blanks and hyphens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub characters: usize,
    pub equations: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub text: String,
    pub unread: Vec<Unread>,
    /// What the text took from the document.
    pub read: Counts,
    /// What the file's own records hold.
    pub in_file: Counts,
    /// The author locked it against editing (배포용 문서), so [`crate::HwpEditor`] refuses it.
    pub distribution_locked: bool,
}

/// The line above the text of a distribution document.
const LOCKED_LINE: &str = "[distribution document (배포용 문서): its author locked it against editing; it can only be read]";

impl Reading {
    /// The text within `max_output_bytes`, below the line that says it is locked and above what it leaves out; a cut
    /// removes neither.
    pub fn capped(&self, max_output_bytes: usize) -> String {
        let mut text = cap_output(&self.text, max_output_bytes);
        if self.distribution_locked {
            text = format!("{LOCKED_LINE}\n\n{text}");
        }
        if self.unread.is_empty() {
            return text;
        }
        let kinds: Vec<String> = self.unread.iter().map(ToString::to_string).collect();
        format!("{text}\n\n--- not in this text ---\n{}", kinds.join("; "))
    }
}

/// Reads a `.hwp` or `.hwpx`, whichever the bytes are, within `limits` (0 keeps a built-in cap).
pub fn read(bytes: &[u8], limits: &Limits) -> Result<Reading, HwpError> {
    engine::guarded(|| {
        let census = census(bytes, limits)?;
        let reading = read_document(&engine::open(bytes)?, &census);
        if is_distribution_notice(&reading) {
            return Err(HwpError::DistributionUnreadable { detail: "it holds only the notice that a newer version of Hangul is needed".to_owned() });
        }
        Ok(reading)
    })
}

/// Whether the text is only the page Hangul puts in a distribution document for programs that cannot open its text:
/// "이 문서는 상위 버전의 배포용 문서입니다. 문서를 읽으려면 최신 버전의 한글 또는 한글 전용 뷰어가 필요합니다. (주의! …)".
pub(crate) fn is_distribution_notice(reading: &Reading) -> bool {
    const NOTICE_CHARACTERS: usize = 120;
    let start: String = reading.text.chars().filter(|c| !c.is_whitespace()).take(NOTICE_CHARACTERS).collect();
    reading.read.characters <= NOTICE_CHARACTERS && start.starts_with("이문서는상위버전의배포용문서")
}

pub(crate) fn read_document(document: &Document, census: &Census) -> Reading {
    let mut reader = Reader::new(document);
    let mut body = String::new();
    for section in &document.sections {
        reader.paragraphs(&section.paragraphs, &mut body);
        for page in &section.section_def.master_pages {
            let mut text = String::new();
            reader.paragraphs(&page.paragraphs, &mut text);
            reader.masters.add(&text);
        }
    }
    let mut text = squeeze_blank_lines(body.trim());
    if text.is_empty() {
        text.push_str("(no text content in document)");
    }
    for (title, lines) in [
        ("notes", &reader.notes),
        ("comments", &reader.comments),
        ("header", &reader.headers.lines),
        ("footer", &reader.footers.lines),
        ("page background", &reader.masters.lines),
    ] {
        if !lines.is_empty() {
            text.push_str(&format!("\n\n--- {title} ---\n{}", lines.join("\n")));
        }
    }
    let missing = census.characters.saturating_sub(reader.read.characters);
    reader.unread(if census.tracked_changes { UnreadKind::TrackedChangeCharacters } else { UnreadKind::MissingCharacters }, missing);
    reader.unread(UnreadKind::MissingEquations, census.equations.saturating_sub(reader.read.equations));
    Reading {
        text,
        unread: reader.unread.into_iter().map(|(kind, count)| Unread { kind, count }).collect(),
        read: reader.read,
        in_file: Counts { characters: census.characters, equations: census.equations },
        distribution_locked: census.distribution,
    }
}

/// `text.replace(/\n{3,}/g, '\n\n')`.
fn squeeze_blank_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = 0usize;
    for c in text.chars() {
        run = if c == '\n' { run + 1 } else { 0 };
        if run <= 2 {
            out.push(c);
        }
    }
    out
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn end_with_line(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

/// Lines that print on many pages: the same one repeats for each section, first page and even page.
#[derive(Default)]
struct PageLines {
    lines: Vec<String>,
    seen: BTreeSet<String>,
}

impl PageLines {
    fn add(&mut self, text: &str) {
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            if self.seen.insert(line.to_owned()) {
                self.lines.push(line.to_owned());
            }
        }
    }
}

struct Reader<'d> {
    document: &'d Document,
    notes: Vec<String>,
    comments: Vec<String>,
    headers: PageLines,
    footers: PageLines,
    masters: PageLines,
    unread: BTreeMap<UnreadKind, usize>,
    read: Counts,
    /// An object ended its own line, so the paragraph that holds it adds no second one.
    after_object: bool,
}

impl<'d> Reader<'d> {
    fn new(document: &'d Document) -> Self {
        Self {
            document,
            notes: Vec::new(),
            comments: Vec::new(),
            headers: PageLines::default(),
            footers: PageLines::default(),
            masters: PageLines::default(),
            unread: BTreeMap::new(),
            read: Counts::default(),
            after_object: false,
        }
    }

    fn unread(&mut self, kind: UnreadKind, count: usize) {
        if count > 0 {
            *self.unread.entry(kind).or_default() += count;
        }
    }

    fn paragraphs(&mut self, paragraphs: &[Paragraph], out: &mut String) {
        for paragraph in paragraphs {
            self.paragraph(paragraph, out);
        }
    }

    /// The paragraphs as a text of their own.
    fn separate(&mut self, paragraphs: &[Paragraph]) -> String {
        let after_object = std::mem::take(&mut self.after_object);
        let mut out = String::new();
        self.paragraphs(paragraphs, &mut out);
        self.after_object = after_object;
        out
    }

    fn paragraph(&mut self, paragraph: &Paragraph, out: &mut String) {
        self.after_object = false;
        let shape = self.document.doc_info.para_shapes.get(usize::from(paragraph.para_shape_id));
        if shape.is_some_and(|shape| shape.head_type != HeadType::None) {
            self.unread(UnreadKind::ParagraphNumber, 1);
        }
        self.read.characters += counted(&paragraph.text);
        let mut controls = placed_controls(paragraph).into_iter().peekable();
        let mut chars = paragraph.text.chars().enumerate().peekable();
        loop {
            let at = chars.peek().map(|&(at, _)| at);
            let mut number = false;
            while let Some((_, control)) = controls.next_if(|&(place, _)| at.is_none_or(|at| place <= at)) {
                self.control(control, out);
                number |= matches!(control, Control::AutoNumber(_));
            }
            let Some((_, c)) = chars.next() else { break };
            // The engine puts a blank where an automatic number stands.
            if !(number && c == ' ') {
                out.push(c);
                self.after_object = false;
            }
        }
        if !self.after_object {
            out.push('\n');
        }
        self.after_object = false;
    }

    fn block(&mut self, text: &str, out: &mut String) {
        end_with_line(out);
        out.push_str(text);
        end_with_line(out);
        self.after_object = true;
    }

    fn control(&mut self, control: &Control, out: &mut String) {
        match control {
            Control::Table(table) => self.table(table, out),
            Control::Shape(shape) => self.shape(shape, out),
            Control::Picture(picture) => self.picture(picture, out),
            Control::Equation(equation) => {
                self.read.equations += 1;
                let script = equation.script.trim();
                match equation::latex(script) {
                    Some(latex) => out.push_str(&format!("${latex}$")),
                    None if script.is_empty() => {}
                    None => {
                        self.unread(UnreadKind::Equation, 1);
                        out.push_str(&format!("[equation script: {}]", one_line(script)));
                    }
                }
                self.after_object = false;
                self.caption(equation.caption.as_ref(), out);
            }
            Control::Header(header) => {
                let text = self.separate(&header.paragraphs);
                self.headers.add(&text);
            }
            Control::Footer(footer) => {
                let text = self.separate(&footer.paragraphs);
                self.footers.add(&text);
            }
            Control::Footnote(note) => self.note(&note.paragraphs, out),
            Control::Endnote(note) => self.note(&note.paragraphs, out),
            Control::HiddenComment(comment) => self.comment(&comment.paragraphs, out),
            Control::Field(field) if !field.memo_paragraphs.is_empty() => self.comment(&field.memo_paragraphs, out),
            Control::AutoNumber(number) => out.push_str(&auto_number(number)),
            Control::Hyperlink(link) => out.push_str(&link.text),
            Control::Ruby(ruby) => out.push_str(&format!("{}({})", ruby.main_text, ruby.ruby_text)),
            Control::CharOverlap(overlap) => {
                // A .hwp stores the frame drawn around the letters as the first of them, a .hwpx does not.
                let framed = overlap.chars.len() > 1 && overlap.chars.first().copied() == overlap.hwp_prefix();
                out.extend(overlap.chars.iter().skip(usize::from(framed)).filter(|c| !c.is_control()));
            }
            Control::Form(form) => out.push_str(&form_text(form)),
            Control::Unknown(unknown) => match unknown.text_art_xml.as_deref().and_then(text_art) {
                Some(text) => self.block(&text, out),
                None => self.unread(UnreadKind::UnknownObject, 1),
            },
            // Page furniture and marks: they show nothing of their own here.
            Control::SectionDef(_)
            | Control::ColumnDef(_)
            | Control::NewNumber(_)
            | Control::PageNumberPos(_)
            | Control::Bookmark(_)
            | Control::IndexMark(_)
            | Control::PageNumCtrl(_)
            | Control::PageHide(_)
            | Control::Field(_) => {}
        }
    }

    fn note(&mut self, paragraphs: &[Paragraph], out: &mut String) {
        self.notes.push(String::new());
        let number = self.notes.len();
        out.push_str(&format!("[note {number}]"));
        self.after_object = false;
        let text = one_line(&self.separate(paragraphs));
        self.notes[number - 1] = format!("[note {number}] {text}");
    }

    fn comment(&mut self, paragraphs: &[Paragraph], out: &mut String) {
        self.comments.push(String::new());
        let number = self.comments.len();
        out.push_str(&format!("[comment {number}]"));
        self.after_object = false;
        let text = one_line(&self.separate(paragraphs));
        self.comments[number - 1] = format!("[comment {number}] {text}");
    }

    fn caption(&mut self, caption: Option<&Caption>, out: &mut String) {
        if let Some(caption) = caption {
            let text = self.separate(&caption.paragraphs);
            if !text.trim().is_empty() {
                self.block(text.trim_end(), out);
            }
        }
    }

    fn table(&mut self, table: &Table, out: &mut String) {
        let above = |caption: &&Caption| caption.direction == CaptionDirection::Top;
        self.caption(table.caption.as_ref().filter(above), out);
        end_with_line(out);
        for row in table_rows(table) {
            for cell in row {
                if let Some(cell) = cell {
                    let text = self.separate(&table.cells[cell].paragraphs);
                    out.push_str(text.trim_end_matches(['\n', ' ']));
                }
                out.push('\t');
            }
            out.push('\n');
        }
        self.after_object = true;
        self.caption(table.caption.as_ref().filter(|caption| !above(caption)), out);
    }

    fn picture(&mut self, picture: &Picture, out: &mut String) {
        self.unread(UnreadKind::Image, 1);
        let name = picture_name(&picture.common.description);
        let marker = if name.is_empty() { "[image]".to_owned() } else { format!("[image: {name}]") };
        self.block(&marker, out);
        self.caption(picture.caption.as_ref(), out);
    }

    fn shape(&mut self, shape: &ShapeObject, out: &mut String) {
        match shape {
            ShapeObject::Group(group) => {
                for child in &group.children {
                    self.shape(child, out);
                }
                self.caption(group.caption.as_ref(), out);
            }
            ShapeObject::Picture(picture) => self.picture(picture, out),
            ShapeObject::Chart(chart) => {
                self.unread(UnreadKind::Chart, 1);
                let title = one_line(chart.title.as_deref().unwrap_or_default());
                self.block(&if title.is_empty() { "[chart]".to_owned() } else { format!("[chart: {title}]") }, out);
                self.caption(chart.caption.as_ref(), out);
            }
            ShapeObject::Ole(object) => {
                let chart = object.chart_id_ref.is_some();
                self.unread(if chart { UnreadKind::Chart } else { UnreadKind::EmbeddedObject }, 1);
                self.block(if chart { "[chart]" } else { "[embedded object]" }, out);
                self.caption(object.caption.as_ref(), out);
            }
            _ => {
                let drawing = shape.drawing();
                let text = drawing.and_then(|drawing| drawing.text_box.as_ref()).map(|text_box| self.separate(&text_box.paragraphs)).unwrap_or_default();
                if text.trim().is_empty() {
                    self.unread(UnreadKind::Drawing, 1);
                } else {
                    self.block(text.trim_end(), out);
                }
                self.caption(drawing.and_then(|drawing| drawing.caption.as_ref()), out);
            }
        }
    }
}

/// The controls of a paragraph with the character each stands before, in text order.
pub(crate) fn placed_controls(paragraph: &Paragraph) -> Vec<(usize, &Control)> {
    let places = paragraph.control_text_positions();
    let end = paragraph.text.chars().count();
    let mut placed: Vec<_> = paragraph.controls.iter().enumerate().map(|(at, control)| (places.get(at).copied().unwrap_or(end), control)).collect();
    placed.sort_by_key(|&(place, _)| place);
    placed
}

/// More grid positions than this are a damaged or hostile row or column count, and no empty cells are written for them.
const MAX_GRID: usize = 1_000_000;

/// The cells of each row by index, left to right; `None` stands where a cell of a row above reaches down. A cell merged
/// across columns takes one place.
fn table_rows(table: &Table) -> Vec<Vec<Option<usize>>> {
    let mut rows: BTreeMap<u16, Vec<(u16, Option<usize>)>> = BTreeMap::new();
    for (at, cell) in table.cells.iter().enumerate() {
        rows.entry(cell.row).or_default().push((cell.col, Some(at)));
    }
    if rows.len().saturating_mul(usize::from(table.col_count)) <= MAX_GRID {
        // The last row that a cell starting in each column reaches.
        let mut reach: Vec<Option<u16>> = vec![None; usize::from(table.col_count)];
        for (&row, cells) in &mut rows {
            let mut taken = vec![false; reach.len()];
            for &(col, _) in cells.iter() {
                if let Some(taken) = taken.get_mut(usize::from(col)) {
                    *taken = true;
                }
            }
            for (col, last) in (0..table.col_count).zip(&reach) {
                if last.is_some_and(|last| last >= row) && !taken[usize::from(col)] {
                    cells.push((col, None));
                }
            }
            for &(col, at) in cells.iter() {
                if let (Some(at), Some(last)) = (at, reach.get_mut(usize::from(col))) {
                    *last = (*last).max(Some(row.saturating_add(table.cells[at].row_span.saturating_sub(1))));
                }
            }
        }
    }
    rows.into_values()
        .map(|mut cells| {
            cells.sort_by_key(|&(col, _)| col);
            cells.into_iter().map(|(_, cell)| cell).collect()
        })
        .collect()
}

/// The page number itself says nothing once the page is gone.
fn auto_number(number: &AutoNumber) -> String {
    if matches!(number.number_type, AutoNumberType::Page | AutoNumberType::TotalPage | AutoNumberType::Footnote | AutoNumberType::Endnote) {
        return String::new();
    }
    let value = if number.assigned_number == 0 { number.number } else { number.assigned_number };
    let mark = |c: char| if c.is_control() { String::new() } else { c.to_string() };
    format!("{}{value}{}", mark(number.prefix_char), mark(number.suffix_char))
}

/// The file name in the description Hangul writes for a picture, else the description itself.
fn picture_name(description: &str) -> String {
    let name = description.lines().find_map(|line| line.trim().strip_prefix("원본 그림의 이름:"));
    one_line(name.unwrap_or(description))
}

fn form_text(form: &FormObject) -> String {
    let label = if form.caption.is_empty() { &form.name } else { &form.caption };
    match form.form_type {
        FormType::CheckBox | FormType::RadioButton => format!("[{}] {label}", if form.value == 0 { ' ' } else { 'x' }),
        FormType::PushButton => label.clone(),
        FormType::ComboBox | FormType::Edit => form.text.clone(),
    }
}

fn text_art(xml: &str) -> Option<String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    loop {
        match reader.read_event().ok()? {
            quick_xml::events::Event::Start(tag) | quick_xml::events::Event::Empty(tag) => {
                let text = tag.attributes().flatten().find(|attribute| attribute.key.local_name().as_ref() == "text")?;
                let text = text.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?;
                return Some(text.trim().to_owned()).filter(|text| !text.is_empty());
            }
            quick_xml::events::Event::Eof => return None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use rhwp::model::table::Cell;

    use super::*;

    fn cell(row: u16, col: u16, row_span: u16, col_span: u16) -> Cell {
        Cell { row, col, row_span, col_span, ..Cell::default() }
    }

    #[test]
    fn merged_cells_stand_once_and_leave_a_place_below_them() {
        let table = Table {
            row_count: 3,
            col_count: 3,
            cells: vec![cell(0, 0, 3, 1), cell(0, 1, 1, 2), cell(1, 1, 1, 1), cell(1, 2, 2, 1), cell(2, 1, 1, 1)],
            ..Table::default()
        };
        assert_eq!(table_rows(&table), vec![vec![Some(0), Some(1)], vec![None, Some(2), Some(3)], vec![None, Some(4), None]]);
    }

    #[test]
    fn a_hostile_span_writes_no_grid() {
        let cells = (0..2000).map(|row| cell(row, 0, u16::MAX, u16::MAX)).collect();
        let table = Table { row_count: u16::MAX, col_count: u16::MAX, cells, ..Table::default() };
        assert_eq!(table_rows(&table).iter().map(Vec::len).sum::<usize>(), 2000);
    }

    #[test]
    fn a_picture_is_named_by_its_original_file() {
        assert_eq!(picture_name("그림입니다.\r\n원본 그림의 이름: 배치도.png\r\n원본 그림의 크기: 가로 1"), "배치도.png");
        assert_eq!(picture_name("현장  사진\n둘"), "현장 사진 둘");
    }

    #[test]
    fn text_art_gives_its_words() {
        assert_eq!(text_art(r#"<hp:textart id="1" text="축 &amp; 하"><hp:sz/></hp:textart>"#).as_deref(), Some("축 & 하"));
        assert_eq!(text_art("<hp:textart/>"), None);
    }
}
