//! The document as the order its characters and objects stand in, apart from the engine's model of it.
//!
//! [`crate::HwpEditor`] takes it from the file it opens and makes each edit on it as well as on the model. The two, and
//! the copy that is saved, must then agree: an edit that moved an object, or lost one, shows as a difference.

use rhwp::model::control::Control;
use rhwp::model::control::FieldType;
use rhwp::model::document::Section;
use rhwp::model::paragraph::Paragraph;
use rhwp::model::shape::ShapeObject;

use crate::census::counted;
use crate::edit::Names;
use crate::edit::Replaced;
use crate::edit::cell_address;
use crate::edit::cell_field_name;
use crate::edit::inner;

/// What stands between characters and takes a place of its own in the text stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// The end of a field that began in an earlier paragraph.
    OuterEnd(usize),
    TitleMark(usize),
    /// The end of the field with this range.
    End(usize),
    Control(usize),
}

/// The slots of a paragraph in stream order, each with the character it stands before, and the characters that are
/// themselves the place of an automatic number.
pub struct Slots {
    pub slots: Vec<(usize, Slot)>,
    pub numbers: Vec<(usize, usize)>,
}

/// The character, the group in the gap before it, the place in the group, before or after the object there, and the inner of
/// two fields first.
type Order = (usize, u8, usize, u8, std::cmp::Reverse<usize>);

pub fn slots(paragraph: &Paragraph) -> Slots {
    let places = paragraph.control_text_positions();
    let mut numbers = Vec::new();
    if paragraph.controls.iter().any(|control| matches!(control, Control::AutoNumber(_) | Control::NewNumber(_))) {
        let chars: Vec<char> = paragraph.text.chars().collect();
        for (at, control) in paragraph.controls.iter().enumerate() {
            let Some(&place) = places.get(at) else { continue };
            let wide =
                paragraph.char_offsets.get(place).is_some_and(|start| paragraph.char_offsets.get(place + 1).is_none_or(|next| *next >= start + SLOT_UNITS));
            if matches!(control, Control::AutoNumber(_) | Control::NewNumber(_)) && chars.get(place) == Some(&' ') && wide {
                numbers.push((place, at));
            }
        }
    }
    let is_number = |control: usize| numbers.iter().any(|&(_, number)| number == control);
    // Within a gap: ends from other paragraphs, title marks, ends of fields, then the controls, each followed by the ends
    // of the fields it is the last object of.
    let mut ordered: Vec<(Order, Slot)> = Vec::new();
    let last = std::cmp::Reverse(0);
    for (at, end) in paragraph.orphan_field_ends.iter().enumerate() {
        ordered.push(((end.char_idx, 0, at, 0, last), Slot::OuterEnd(at)));
    }
    for (at, mark) in paragraph.title_marks.iter().enumerate() {
        ordered.push(((mark.char_idx, 1, at, 0, last), Slot::TitleMark(at)));
    }
    for (at, range) in paragraph.field_ranges.iter().enumerate() {
        let object = range.control_idx + range.inner_slot_count;
        let after_object =
            (range.inner_slot_count > 0 || range.start_char_idx == range.end_char_idx) && places.get(object) == Some(&range.end_char_idx) && !is_number(object);
        let inner_first = std::cmp::Reverse(range.control_idx);
        let key = if after_object { (range.end_char_idx, 3, object, 1, inner_first) } else { (range.end_char_idx, 2, 0, 0, inner_first) };
        ordered.push((key, Slot::End(at)));
    }
    for at in 0..paragraph.controls.len() {
        if !is_number(at) {
            ordered.push(((places.get(at).copied().unwrap_or(usize::MAX), 3, at, 0, last), Slot::Control(at)));
        }
    }
    ordered.sort_by_key(|&(key, _)| key);
    Slots { slots: ordered.into_iter().map(|((place, ..), slot)| (place, slot)).collect(), numbers }
}

/// The UTF-16 units a slot takes in the text stream.
pub const SLOT_UNITS: u32 = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flow(Vec<List>);

/// Paragraphs in a place of their own: a section, a cell, a note, a text box.
#[derive(Debug, Clone, PartialEq, Eq)]
struct List {
    cell: Option<Cell>,
    /// A comment or a page background, which no edit reaches.
    aside: bool,
    paragraphs: Vec<Vec<Piece>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Cell {
    row: u16,
    column: u16,
    field: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    /// Never empty, and never next to another.
    Text(String),
    Object(Box<Object>),
    /// The start of a field; a click-here field's name.
    Start(Box<Object>, Option<String>),
    End,
    /// A place no page shows, which no replaced text may run across.
    Mark,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Object {
    label: String,
    table: bool,
    /// It stands in the place of a blank character.
    number: bool,
    lists: Vec<List>,
}

/// The visible characters an edit took out and put in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Change {
    pub removed: usize,
    pub added: usize,
}

impl Flow {
    pub fn of(sections: &[Section]) -> Self {
        let mut lists = Vec::new();
        for section in sections {
            lists.push(list(&section.paragraphs, None, false));
            lists.extend(section.section_def.master_pages.iter().map(|page| list(&page.paragraphs, None, true)));
        }
        Self(lists)
    }

    /// Fills the field or cell at `address`; `None` when it has no such place, or one that holds more than text.
    pub fn fill(&mut self, address: &str, value: &str) -> Option<Change> {
        let mut walk = Walk { address, value, names: Names::default(), tables: 0 };
        self.0.iter_mut().filter(|list| !list.aside).find_map(|list| walk.list(list))
    }

    /// Replaces as [`crate::HwpEditor::replace_text`] does.
    pub fn replace(&mut self, find: &str, with: &str) -> (Replaced, Change) {
        let mut done = Replaced::default();
        for list in &mut self.0 {
            replace_in(list, find, with, false, &mut done);
        }
        (done, Change { removed: done.replaced * counted(find), added: done.replaced * counted(with) })
    }

    /// The first paragraph that a page of `other` shows otherwise, as this one has it and as `other` does.
    pub fn difference(&self, other: &Self) -> Option<(String, String)> {
        let shown = |flow: &Self| flow.0.iter().map(bare).collect::<Vec<_>>();
        lists_difference(&shown(self), &shown(other))
    }
}

/// The pieces of one paragraph, to compare before and after an edit of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line(Vec<Piece>);

impl Line {
    pub fn of(paragraph: &Paragraph) -> Self {
        Self(pieces(paragraph))
    }

    /// Fills the field that begins with the paragraph's field control number `ordinal`.
    pub fn fill_field(&mut self, ordinal: usize, value: &str) -> Option<Change> {
        let at = self.0.iter().enumerate().filter(|(_, piece)| matches!(piece, Piece::Start(..))).nth(ordinal)?.0;
        fill_field(&mut self.0, at, value)
    }
}

fn list(paragraphs: &[Paragraph], cell: Option<Cell>, aside: bool) -> List {
    List { cell, aside, paragraphs: paragraphs.iter().map(pieces).collect() }
}

fn pieces(paragraph: &Paragraph) -> Vec<Piece> {
    let Slots { slots, numbers } = slots(paragraph);
    let mut out = Vec::new();
    let mut text = String::new();
    let mut slots = slots.into_iter().peekable();
    let end = |out: &mut Vec<Piece>, text: &mut String, piece: Piece| {
        if !text.is_empty() {
            out.push(Piece::Text(std::mem::take(text)));
        }
        out.push(piece);
    };
    let mut chars = paragraph.text.chars().enumerate();
    loop {
        let next = chars.next();
        let at = next.map_or(usize::MAX, |(at, _)| at);
        while let Some((_, slot)) = slots.next_if(|&(place, _)| place <= at) {
            match slot {
                Slot::End(_) => end(&mut out, &mut text, Piece::End),
                Slot::OuterEnd(_) | Slot::TitleMark(_) => end(&mut out, &mut text, Piece::Mark),
                Slot::Control(control) => end(&mut out, &mut text, piece(&paragraph.controls[control])),
            }
        }
        let Some((at, c)) = next else { break };
        if numbers.iter().any(|&(place, _)| place == at) {
            end(&mut out, &mut text, Piece::Object(Box::new(Object { label: "number".to_owned(), table: false, number: true, lists: Vec::new() })));
        } else {
            text.push(c);
        }
    }
    if !text.is_empty() {
        out.push(Piece::Text(text));
    }
    out
}

fn piece(control: &Control) -> Piece {
    let mut lists: Vec<List> = Vec::new();
    let label = match control {
        Control::Table(table) => {
            lists.extend(table.cells.iter().map(|cell| {
                let field = cell_field_name(cell).map(str::to_owned);
                list(&cell.paragraphs, Some(Cell { row: cell.row, column: cell.col, field }), false)
            }));
            "table".to_owned()
        }
        Control::Equation(equation) => format!("equation {}", equation.script.trim()),
        Control::Picture(_) => "picture".to_owned(),
        Control::Shape(shape) => match &**shape {
            ShapeObject::Picture(_) => "picture",
            ShapeObject::Chart(_) | ShapeObject::Ole(_) => "embedded object",
            _ => "drawing",
        }
        .to_owned(),
        Control::Header(_) => "header".to_owned(),
        Control::Footer(_) => "footer".to_owned(),
        Control::Footnote(_) => "footnote".to_owned(),
        Control::Endnote(_) => "endnote".to_owned(),
        Control::HiddenComment(comment) => {
            lists.push(list(&comment.paragraphs, None, true));
            "comment".to_owned()
        }
        Control::Field(field) => {
            if !field.memo_paragraphs.is_empty() {
                lists.push(list(&field.memo_paragraphs, None, true));
            }
            let name = (field.field_type == FieldType::ClickHere).then(|| field.field_name().unwrap_or_default().to_owned());
            return Piece::Start(Box::new(Object { label: format!("field {:?}", field.field_type), table: false, number: false, lists }), name);
        }
        Control::Hyperlink(_) => "link".to_owned(),
        Control::Ruby(_) => "ruby".to_owned(),
        Control::CharOverlap(_) => "overlapped characters".to_owned(),
        Control::Form(_) => "form control".to_owned(),
        Control::Unknown(_) => "unknown object".to_owned(),
        // A number the text gives no place to.
        Control::AutoNumber(_) => "number".to_owned(),
        Control::SectionDef(_)
        | Control::ColumnDef(_)
        | Control::NewNumber(_)
        | Control::PageNumberPos(_)
        | Control::Bookmark(_)
        | Control::IndexMark(_)
        | Control::PageNumCtrl(_)
        | Control::PageHide(_) => return Piece::Mark,
    };
    lists.extend(inner(control).into_iter().map(|paragraphs| list(paragraphs, None, false)));
    Piece::Object(Box::new(Object { label, table: matches!(control, Control::Table(_)), number: false, lists }))
}

/// The list as both formats keep it: the marks no page shows are theirs to place, and an empty text box or caption is
/// kept by one and not by the other.
fn bare(list: &List) -> List {
    let lists = |object: &Object| {
        let kept = object.lists.iter().map(bare).filter(|list| list.cell.is_some() || list.paragraphs.iter().any(|line| !line.is_empty()));
        Box::new(Object { label: object.label.clone(), table: object.table, number: false, lists: kept.collect() })
    };
    let line = |pieces: &Vec<Piece>| {
        let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
        for piece in pieces {
            match (piece, out.last_mut()) {
                (Piece::Mark, _) => {}
                (Piece::Text(text), Some(Piece::Text(before))) => before.push_str(text),
                (Piece::Object(object), _) => out.push(Piece::Object(lists(object))),
                (Piece::Start(object, name), _) => out.push(Piece::Start(lists(object), name.clone())),
                (piece, _) => out.push(piece.clone()),
            }
        }
        out
    };
    List { cell: list.cell.clone(), aside: list.aside, paragraphs: list.paragraphs.iter().map(line).collect() }
}

/// The search for the place an address names, in the order [`crate::HwpEditor::fields`] and `cells` list them.
struct Walk<'a> {
    address: &'a str,
    value: &'a str,
    names: Names,
    tables: usize,
}

impl Walk<'_> {
    fn list(&mut self, list: &mut List) -> Option<Change> {
        for pieces in &mut list.paragraphs {
            for at in 0..pieces.len() {
                let wanted = match &pieces[at] {
                    Piece::Start(_, Some(name)) => self.names.address(name) == self.address,
                    _ => false,
                };
                if wanted {
                    return fill_field(pieces, at, self.value);
                }
                let (Piece::Object(object) | Piece::Start(object, _)) = &mut pieces[at] else { continue };
                self.tables += usize::from(object.table);
                let number = self.tables;
                for inner in object.lists.iter_mut().filter(|list| !list.aside) {
                    if let Some(cell) = &inner.cell {
                        let named = cell.field.as_deref().is_some_and(|name| self.names.address(name) == self.address);
                        if named || cell_address(number, cell.row, cell.column) == self.address {
                            return fill_cell(inner, self.value);
                        }
                    }
                    if let Some(change) = self.list(inner) {
                        return Some(change);
                    }
                }
            }
        }
        None
    }
}

fn fill_field(pieces: &mut Vec<Piece>, start: usize, value: &str) -> Option<Change> {
    let old = match (pieces.get(start + 1)?, pieces.get(start + 2)) {
        (Piece::End, _) => String::new(),
        (Piece::Text(text), Some(Piece::End)) => text.clone(),
        _ => return None,
    };
    let held = start + 1..start + 1 + usize::from(!old.is_empty());
    pieces.splice(held, text_piece(value));
    Some(Change { removed: counted(&old), added: counted(value) })
}

fn fill_cell(cell: &mut List, value: &str) -> Option<Change> {
    let mut removed = 0;
    for piece in cell.paragraphs.iter().flatten() {
        match piece {
            Piece::Text(text) => removed += counted(text),
            Piece::Mark => {}
            _ => return None,
        }
    }
    cell.paragraphs = value.split('\n').map(|line| text_piece(line).into_iter().collect()).collect();
    Some(Change { removed, added: counted(value) })
}

fn text_piece(text: &str) -> Option<Piece> {
    (!text.is_empty()).then(|| Piece::Text(text.to_owned()))
}

/// Where `find` stands in a paragraph's text as whole text, by its first character, and how many matches run across one
/// of `edges` or hold the blank of an automatic number.
pub fn matches(text: &str, find: &str, edges: &[usize], numbers: &[usize]) -> (Vec<usize>, usize) {
    let length = find.chars().count();
    let (mut places, mut crossed) = (Vec::new(), 0);
    let (mut byte, mut start) = (0, 0);
    for (found, _) in text.match_indices(find) {
        start += text[byte..found].chars().count();
        byte = found;
        let end = start + length;
        if edges.iter().any(|&edge| edge > start && edge < end) || numbers.iter().any(|&place| place >= start && place < end) {
            crossed += 1;
        } else {
            places.push(start);
        }
    }
    (places, crossed)
}

fn replace_in(list: &mut List, find: &str, with: &str, aside: bool, done: &mut Replaced) {
    let aside = aside || list.aside;
    for pieces in &mut list.paragraphs {
        let (mut text, mut length) = (String::new(), 0);
        let (mut edges, mut numbers, mut starts) = (Vec::new(), Vec::new(), Vec::new());
        for piece in pieces.iter() {
            starts.push(length);
            edges.push(length);
            match piece {
                Piece::Text(part) => {
                    text.push_str(part);
                    length += part.chars().count();
                }
                Piece::Object(object) if object.number => {
                    numbers.push(length);
                    text.push(' ');
                    length += 1;
                }
                _ => {}
            }
        }
        let (places, crossed) = matches(&text, find, &edges, &numbers);
        done.skipped += crossed;
        if aside {
            done.skipped += places.len();
        } else {
            done.replaced += places.len();
            // From the end, so the places before stay true.
            for &place in places.iter().rev() {
                let at = starts.partition_point(|&start| start <= place) - 1;
                let Piece::Text(part) = &mut pieces[at] else { continue };
                let byte = part.char_indices().nth(place - starts[at]).map_or(part.len(), |(byte, _)| byte);
                part.replace_range(byte..byte + find.len(), with);
            }
            pieces.retain(|piece| !matches!(piece, Piece::Text(text) if text.is_empty()));
        }
        for piece in pieces {
            if let Piece::Object(object) | Piece::Start(object, _) = piece {
                for list in &mut object.lists {
                    replace_in(list, find, with, aside, done);
                }
            }
        }
    }
}

fn lists_difference(ours: &[List], theirs: &[List]) -> Option<(String, String)> {
    for (our_list, their_list) in ours.iter().zip(theirs) {
        if our_list == their_list {
            continue;
        }
        for (our_line, their_line) in our_list.paragraphs.iter().zip(&their_list.paragraphs) {
            if our_line == their_line {
                continue;
            }
            let nested = our_line.iter().zip(their_line).find_map(|pair| match pair {
                (Piece::Object(ours) | Piece::Start(ours, _), Piece::Object(theirs) | Piece::Start(theirs, _)) if ours.label == theirs.label => {
                    lists_difference(&ours.lists, &theirs.lists)
                }
                _ => None,
            });
            return Some(nested.unwrap_or_else(|| (shown(our_line), shown(their_line))));
        }
        let count = |list: &List| format!("{} paragraphs", list.paragraphs.len());
        return Some((count(our_list), count(their_list)));
    }
    let count = |lists: &[List]| format!("{} cells or text areas", lists.len());
    (ours.len() != theirs.len()).then(|| (count(ours), count(theirs)))
}

fn shown(pieces: &[Piece]) -> String {
    pieces
        .iter()
        .map(|piece| match piece {
            Piece::Text(text) => text.clone(),
            Piece::Object(object) => format!("[{}]", object.label),
            Piece::Start(object, _) => format!("[{}:", object.label),
            Piece::End => "]".to_owned(),
            Piece::Mark => String::new(),
        })
        .collect()
}
