//! The look at a container before the engine opens it: what it is, whether it is locked, whether it inflates or expands
//! past the caps, and how much text and how many equations its own records hold. The count is taken from the file, not
//! from the engine's model, so a section the engine gave up on shows as a shortfall.

use std::collections::BTreeSet;
use std::io::Cursor;
use std::io::Read;

use flate2::read::DeflateDecoder;
use flate2::read::ZlibDecoder;
use mixdog_ooxml_text::CONTAINER_MAX_INFLATED_BYTES;
use mixdog_ooxml_text::Limits;
use mixdog_ooxml_text::OFFICE_MAX_BYTES;
use mixdog_ooxml_text::PART_MAX_INFLATED_BYTES;
use mixdog_ooxml_text::hangul::HangulFormat;
use mixdog_ooxml_text::hangul::hangul_format;
use quick_xml::events::Event;
use rhwp::parser::crypto::CryptoError;
use rhwp::parser::crypto::decrypt_viewtext_section_limited;
use rhwp::parser::hwpx::content::parse_content_hpf;

use crate::error::HwpError;
use crate::flow::Change;

/// Paragraphs, cells, objects and styles together. The engine keeps up to a few kilobytes for each, and one takes as
/// little as a dozen bytes of a part, so the inflated size alone does not bound its memory.
const MAX_OBJECTS: usize = 300_000;

/// Grid positions the cells of all tables cover. The engine visits each one, and a cell may claim 65535 by 65535.
const MAX_COVERED: u64 = 4_000_000;

/// What the file's own text and equation records hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Census {
    pub format: HangulFormat,
    pub characters: usize,
    pub equations: usize,
    /// Text a tracked change deleted is still in the file, and the page does not show it.
    pub tracked_changes: bool,
    /// The author published it as a distribution document (배포용 문서): to be read, not edited.
    pub distribution: bool,
}

impl Census {
    fn new(format: HangulFormat) -> Self {
        Self { format, characters: 0, equations: 0, tracked_changes: false, distribution: false }
    }

    /// What the file will hold with an edit made.
    pub fn change(&mut self, change: Change) {
        self.characters = (self.characters + change.added).saturating_sub(change.removed);
    }
}

/// Whether a character counts as text: blanks and hyphens are written several ways in each format.
pub fn is_counted(c: char) -> bool {
    !c.is_whitespace() && !c.is_control() && !matches!(c, '-' | '\u{ad}' | '\u{2011}')
}

pub fn counted(text: &str) -> usize {
    text.chars().filter(|&c| is_counted(c)).count()
}

/// What a container may still inflate to.
struct Budget {
    part: u64,
    container: u64,
    objects: usize,
    covered: u64,
}

fn cap(lowered: u64, built_in: u64) -> u64 {
    if lowered == 0 { built_in } else { built_in.min(lowered) }
}

impl Budget {
    fn new(limits: &Limits) -> Self {
        Self {
            part: cap(limits.max_part_bytes, PART_MAX_INFLATED_BYTES),
            container: cap(limits.max_container_bytes, CONTAINER_MAX_INFLATED_BYTES),
            objects: MAX_OBJECTS,
            covered: MAX_COVERED,
        }
    }

    /// The bytes `reader` yields. A stream that ends early or is corrupt yields what it held before that.
    fn inflate(&mut self, reader: impl Read, name: &str) -> Result<Vec<u8>, HwpError> {
        let limit = self.part.min(self.container);
        let mut out = Vec::new();
        let _ = reader.take(limit + 1).read_to_end(&mut out);
        if out.len() as u64 > limit {
            return Err(HwpError::TooComplex { detail: format!("{name} is over {limit} bytes") });
        }
        self.container -= out.len() as u64;
        Ok(out)
    }

    /// A compressed stream: raw deflate, or zlib where that fails, as the engine tries them.
    fn decompress(&mut self, data: &[u8], name: &str) -> Result<Vec<u8>, HwpError> {
        let raw = self.inflate(DeflateDecoder::new(data), name)?;
        let wrapped = self.inflate(ZlibDecoder::new(data), name)?;
        Ok(if wrapped.len() > raw.len() { wrapped } else { raw })
    }

    fn object(&mut self) -> Result<(), HwpError> {
        self.objects =
            self.objects.checked_sub(1).ok_or_else(|| HwpError::TooComplex { detail: format!("more than {MAX_OBJECTS} paragraphs, cells and objects") })?;
        Ok(())
    }
}

impl Budget {
    fn cell(&mut self, row_span: u16, column_span: u16) -> Result<(), HwpError> {
        self.covered = self
            .covered
            .checked_sub(u64::from(row_span) * u64::from(column_span))
            .ok_or_else(|| HwpError::TooComplex { detail: format!("table cells spanning more than {MAX_COVERED} places") })?;
        Ok(())
    }
}

fn damaged(detail: impl ToString) -> HwpError {
    HwpError::Damaged { detail: detail.to_string() }
}

/// Reads the container of `bytes` within `limits` (0 keeps a built-in cap).
pub fn census(bytes: &[u8], limits: &Limits) -> Result<Census, HwpError> {
    if bytes.len() as u64 > OFFICE_MAX_BYTES {
        return Err(HwpError::TooLarge { bytes: bytes.len() as u64 });
    }
    if rhwp::parser::detect_format(bytes) == rhwp::parser::FileFormat::DrmProtected {
        return Err(HwpError::RightsManaged);
    }
    let mut budget = Budget::new(limits);
    match hangul_format(bytes) {
        Some(HangulFormat::Hwp) if bytes.starts_with(b"HWP") => {
            let version = bytes[17..bytes.len().min(24)].iter().map(|&b| char::from(b)).filter(|c| c.is_ascii_digit() || *c == '.').collect();
            Err(HwpError::UnsupportedVersion { version })
        }
        Some(HangulFormat::Hwp) => hwp_census(bytes, &mut budget),
        Some(HangulFormat::Hwpx) => hwpx_census(bytes, &mut budget),
        None if bytes.starts_with(b"PK") || bytes.starts_with(&mixdog_ooxml_text::legacy::OLE_COMPOUND_MAGIC) => Err(damaged("it holds no Hangul document")),
        None => Err(HwpError::NotHangul),
    }
}

const FLAG_COMPRESSED: u32 = 1;
const FLAG_PASSWORD: u32 = 1 << 1;
const FLAG_DISTRIBUTION: u32 = 1 << 2;
const FLAG_DRM: u32 = 1 << 4;
const FLAG_CERTIFICATE_ENCRYPTED: u32 = 1 << 8;
const FLAG_CERTIFICATE_DRM: u32 = 1 << 10;

fn hwp_census(bytes: &[u8], budget: &mut Budget) -> Result<Census, HwpError> {
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes)).map_err(damaged)?;
    let mut header = Vec::new();
    file.open_stream("/FileHeader").and_then(|stream| stream.take(256).read_to_end(&mut header)).map_err(damaged)?;
    let word = |at: usize| header.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (Some(version), Some(flags)) = (word(32), word(36)) else {
        return Err(damaged("its file header is cut short"));
    };
    if version >> 24 != 5 {
        let [revision, build, minor, major] = version.to_le_bytes();
        return Err(HwpError::UnsupportedVersion { version: format!("{major}.{minor}.{build}.{revision}") });
    }
    if flags & (FLAG_PASSWORD | FLAG_CERTIFICATE_ENCRYPTED) != 0 {
        return Err(HwpError::PasswordProtected);
    }
    if flags & (FLAG_DRM | FLAG_CERTIFICATE_DRM) != 0 {
        return Err(HwpError::RightsManaged);
    }
    let compressed = flags & FLAG_COMPRESSED != 0;
    let mut census = Census { distribution: flags & FLAG_DISTRIBUTION != 0, ..Census::new(HangulFormat::Hwp) };
    // The container finds a stream whatever the case of its name, so everything is asked for by the names the engine asks
    // for and never found by reading the directory.
    let mut left = BTreeSet::new();
    let mut stored_bytes = 0u64;
    for entry in file.walk().filter(cfb::Entry::is_stream) {
        stored_bytes = stored_bytes.saturating_add(entry.len());
        let name = entry.path().to_string_lossy().replace('\\', "/").to_uppercase();
        if name.starts_with("/BODYTEXT/") || name.starts_with("/VIEWTEXT/") || name.starts_with("/SECTION") {
            left.insert(name);
        }
    }
    // Every stream has sectors of its own, and the engine keeps a copy of each.
    if stored_bytes > bytes.len() as u64 {
        return Err(damaged("its streams overlap"));
    }
    for record in Records(&budget.stream(&mut file, "/DocInfo", compressed)?) {
        budget.object()?;
        census.tracked_changes |= record.tag == TAG_TRACK_CHANGE;
    }
    let mut section = 0;
    loop {
        let names = ["/BodyText/Section", "/ViewText/Section", "/Section"].map(|name| format!("{name}{section}"));
        let mut known = false;
        // A section written more than one way is one text; the fullest form is what a reader owes.
        let mut fullest = (0, 0);
        for name in names {
            if !file.is_stream(&name) {
                continue;
            }
            known = true;
            left.remove(&name.to_uppercase());
            let view = name.starts_with("/ViewText/");
            // The other body of a distribution document only tells an older program that it cannot show the text.
            if census.distribution && !view {
                continue;
            }
            let data = if census.distribution {
                let stored = decrypted(&stored(&mut file, &name)?)?;
                if compressed { budget.decompress(&stored, &name)? } else { budget.inflate(stored.as_slice(), &name)? }
            } else {
                budget.stream(&mut file, &name, compressed)?
            };
            if view && Records(&data).next().is_none_or(|first| first.tag != TAG_PARA_HEADER) {
                if census.distribution {
                    return Err(unreadable("its text does not decrypt to paragraphs"));
                }
                continue;
            }
            let (characters, equations) = section_records(&data, budget)?;
            fullest = (fullest.0.max(characters), fullest.1.max(equations));
        }
        if !known {
            break;
        }
        if census.distribution && !file.is_stream(format!("/ViewText/Section{section}")) {
            return Err(unreadable("it holds no text for distribution"));
        }
        census.characters += fullest.0;
        census.equations += fullest.1;
        section += 1;
    }
    if census.distribution && section == 0 {
        return Err(unreadable("it holds no text for distribution"));
    }
    if let Some(name) = left.first() {
        return Err(damaged(format!("{name} follows no other section")));
    }
    Ok(census)
}

type CompoundFile<'a> = cfb::CompoundFile<Cursor<&'a [u8]>>;

/// A stream as the container holds it, which is no more than the file.
fn stored(file: &mut CompoundFile<'_>, name: &str) -> Result<Vec<u8>, HwpError> {
    let mut data = Vec::new();
    file.open_stream(name).and_then(|mut stream| stream.read_to_end(&mut data)).map_err(damaged)?;
    Ok(data)
}

impl Budget {
    fn stream(&mut self, file: &mut CompoundFile<'_>, name: &str, compressed: bool) -> Result<Vec<u8>, HwpError> {
        let stored = stored(file, name)?;
        if compressed { self.decompress(&stored, name) } else { self.inflate(stored.as_slice(), name) }
    }
}

fn unreadable(detail: impl ToString) -> HwpError {
    HwpError::DistributionUnreadable { detail: detail.to_string() }
}

/// A distribution document's section, still compressed. Its key stands in the record that begins it.
fn decrypted(data: &[u8]) -> Result<Vec<u8>, HwpError> {
    decrypt_viewtext_section_limited(data, false, usize::MAX).map_err(|error| match error {
        CryptoError::NoDistributeData => unreadable("its text carries no key"),
        other => unreadable(other),
    })
}

const TAG_TRACK_CHANGE: u16 = 0x10 + 80;
const TAG_PARA_HEADER: u16 = 0x10 + 50;
const TAG_PARA_TEXT: u16 = 0x10 + 51;
const TAG_CTRL_HEADER: u16 = 0x10 + 55;
const TAG_LIST_HEADER: u16 = 0x10 + 56;
const TAG_SHAPE_COMPONENT: u16 = 0x10 + 60;
const TAG_TABLE: u16 = 0x10 + 61;
const TAG_EQUATION: u16 = 0x10 + 72;

struct Record<'a> {
    tag: u16,
    level: u16,
    data: &'a [u8],
}

/// The tagged records of an inflated stream, up to the first one that is cut short.
struct Records<'a>(&'a [u8]);

impl<'a> Iterator for Records<'a> {
    type Item = Record<'a>;

    fn next(&mut self) -> Option<Record<'a>> {
        let (head, mut rest) = self.0.split_first_chunk::<4>()?;
        let head = u32::from_le_bytes(*head);
        let mut size = (head >> 20) as usize;
        if size == 0xfff {
            let (long, after) = rest.split_first_chunk::<4>()?;
            size = u32::from_le_bytes(*long) as usize;
            rest = after;
        }
        let (data, after) = rest.split_at_checked(size)?;
        self.0 = after;
        Some(Record { tag: (head & 0x3ff) as u16, level: (head >> 10 & 0x3ff) as u16, data })
    }
}

/// The characters and equations of a section.
fn section_records(data: &[u8], budget: &mut Budget) -> Result<(usize, usize), HwpError> {
    let (mut characters, mut equations) = (0, 0);
    // The levels of the tables around the record: their cells are the lists at that level.
    let mut tables: BTreeSet<u16> = BTreeSet::new();
    for record in Records(data) {
        if record.tag == TAG_CTRL_HEADER {
            tables.retain(|&level| level <= record.level);
        }
        match record.tag {
            TAG_TABLE => {
                tables.insert(record.level);
            }
            TAG_LIST_HEADER => {
                budget.object()?;
                if tables.contains(&record.level)
                    && let Some(&[column_low, column_high, row_low, row_high]) = record.data.get(12..16)
                {
                    budget.cell(u16::from_le_bytes([row_low, row_high]), u16::from_le_bytes([column_low, column_high]))?;
                }
            }
            TAG_PARA_HEADER | TAG_CTRL_HEADER | TAG_SHAPE_COMPONENT => budget.object()?,
            TAG_PARA_TEXT => characters += para_text_characters(record.data),
            TAG_EQUATION => equations += 1,
            _ => {}
        }
    }
    Ok((characters, equations))
}

/// The text of a PARA_TEXT record: UTF-16 units, where a control code other than the one-unit ones takes eight.
fn para_text_characters(data: &[u8]) -> usize {
    let units: Vec<u16> = data.as_chunks::<2>().0.iter().copied().map(u16::from_le_bytes).collect();
    let mut text = Vec::with_capacity(units.len());
    let mut at = 0;
    while let Some(&unit) = units.get(at) {
        match unit {
            0 | 10 | 13 | 24..=31 => at += 1,
            1..=23 => at += 8,
            _ => {
                text.push(unit);
                at += 1;
            }
        }
    }
    char::decode_utf16(text).filter(|c| c.as_ref().map_or(true, |&c| is_counted(c))).count()
}

fn hwpx_census(bytes: &[u8], budget: &mut Budget) -> Result<Census, HwpError> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(damaged)?;
    let mut census = Census::new(HangulFormat::Hwpx);
    let part = |zip: &mut Package<'_>, budget: &mut Budget, name: &str| -> Result<Option<Vec<u8>>, HwpError> {
        let Some(at) = part_index(zip, name) else { return Ok(None) };
        budget.inflate(zip.by_index(at).map_err(damaged)?, name).map(Some)
    };
    let manifest = part(&mut zip, budget, "META-INF/manifest.xml")?.unwrap_or_default();
    let contents = part(&mut zip, budget, "Contents/content.hpf")?.ok_or_else(|| damaged("it has no list of its parts"))?;
    let contents = String::from_utf8_lossy(&contents);
    census.distribution = xml_attribute_is(&contents, "distribution", "1");
    if contains(&manifest, b"encryption-data") {
        return Err(if census.distribution { unreadable("the key of an encrypted .hwpx is not published") } else { HwpError::PasswordProtected });
    }
    // The engine reads the parts this list names, wherever in the package they are.
    let listed = parse_content_hpf(&contents).map_err(damaged)?;
    let mut text_parts = BTreeSet::new();
    for name in &listed.section_files {
        text_parts.insert(part_index(&zip, name).ok_or_else(|| damaged(format!("its section {name} is missing")))?);
    }
    let pages = listed.master_page_items.iter().map(|item| &item.href).chain(listed.section_master_page_files.iter().flatten());
    text_parts.extend(pages.filter_map(|name| part_index(&zip, name)));
    for at in 0..zip.len() {
        let file = zip.by_index(at).map_err(damaged)?;
        let name = file.name().map_err(damaged)?.into_owned();
        if matches!(name.as_str(), "META-INF/manifest.xml" | "Contents/content.hpf") {
            continue;
        }
        let text = text_parts.contains(&at) || (name.starts_with("Contents/") && name.ends_with(".xml"));
        // Embedded files stay compressed until a save asks for them.
        if !text && (name.starts_with("BinData/") || name.contains("/BinData/")) {
            continue;
        }
        let data = budget.inflate(file, &name)?;
        if text {
            count_xml(&String::from_utf8_lossy(&data), budget, &mut census)?;
        }
    }
    Ok(census)
}

type Package<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

/// The part the engine opens under `name`: by the stored name, else by the name as it reads.
fn part_index(zip: &Package<'_>, name: &str) -> Option<usize> {
    zip.index_for_name(name).or_else(|| zip.file_names().position(|known| known.is_ok_and(|known| known == name)))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

/// Whether the root element carries `name="value"`.
fn xml_attribute_is(xml: &str, name: &str, value: &str) -> bool {
    let mut reader = quick_xml::Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag) | Event::Empty(tag)) => {
                return tag.attributes().flatten().any(|a| a.key.local_name().as_ref() == name && *a.value == *value);
            }
            Ok(Event::Eof) | Err(_) => return false,
            Ok(_) => {}
        }
    }
}

/// Elements the engine keeps an object for.
const OBJECT_ELEMENTS: [&str; 32] = [
    "p",
    "tc",
    "tbl",
    "pic",
    "rect",
    "line",
    "connectLine",
    "ellipse",
    "arc",
    "polygon",
    "curve",
    "container",
    "ole",
    "chart",
    "video",
    "textart",
    "equation",
    "ctrl",
    "fieldBegin",
    "compose",
    "dutmal",
    "run",
    "charPr",
    "paraPr",
    "borderFill",
    "style",
    "font",
    "numbering",
    "bullet",
    "tabPr",
    "trackChange",
    "edit",
];

/// A section part's text is the character data directly inside its `t` elements.
fn count_xml(xml: &str, budget: &mut Budget, census: &mut Census) -> Result<(), HwpError> {
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().check_end_names = false;
    let mut inside_text = 0usize;
    loop {
        match reader.read_event() {
            Ok(event @ (Event::Start(_) | Event::Empty(_))) => {
                let (tag, open) = match &event {
                    Event::Start(tag) => (tag, true),
                    Event::Empty(tag) => (tag, false),
                    _ => continue,
                };
                let name = tag.local_name();
                let name = name.as_ref();
                if OBJECT_ELEMENTS.contains(&name) {
                    budget.object()?;
                }
                match name {
                    "t" if open => inside_text += 1,
                    "equation" => census.equations += 1,
                    "cellSpan" => {
                        let span = |name: &str| {
                            let found = tag.attributes().flatten().find(|attribute| attribute.key.local_name().as_ref() == name);
                            found.map_or(1, |attribute| attribute.value.trim().parse().unwrap_or(u16::MAX))
                        };
                        budget.cell(span("rowSpan"), span("colSpan"))?;
                    }
                    "deleteBegin" => census.tracked_changes = true,
                    _ => {}
                }
            }
            Ok(Event::End(tag)) if tag.local_name().as_ref() == "t" => inside_text = inside_text.saturating_sub(1),
            Ok(Event::Text(text)) if inside_text > 0 => census.characters += counted(&text.xml_content(quick_xml::XmlVersion::Implicit1_0)),
            // An entity stands for one character of text.
            Ok(Event::GeneralRef(_)) if inside_text > 0 => census.characters += 1,
            Ok(Event::CData(text)) if inside_text > 0 => census.characters += counted(text.as_ref()),
            Ok(Event::Eof) | Err(_) => return Ok(()),
            Ok(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn a_control_takes_eight_units_and_no_text() {
        let mut data = utf16("가 나");
        for unit in [11u16, 1, 2, 3, 4, 5, 6, 11] {
            data.extend(unit.to_le_bytes());
        }
        data.extend(utf16("x-😀\r"));
        assert_eq!(para_text_characters(&data), 4);
    }

    #[test]
    fn records_end_at_the_first_cut_one() {
        let mut data = (u32::from(TAG_EQUATION) | (2 << 20)).to_le_bytes().to_vec();
        data.extend([0, 0]);
        data.extend((u32::from(TAG_EQUATION) | (9 << 20)).to_le_bytes());
        data.push(0);
        assert_eq!(Records(&data).count(), 1);
    }

    #[test]
    fn the_places_table_cells_claim_are_bounded_and_other_lists_claim_none() {
        let record = |tag: u16, level: u32, data: &[u8]| {
            let mut bytes = (u32::from(tag) | level << 10 | (data.len() as u32) << 20).to_le_bytes().to_vec();
            bytes.extend(data);
            bytes
        };
        let list = record(TAG_LIST_HEADER, 2, &[0xff; 16]);
        let count = |data: &[u8]| section_records(data, &mut Budget::new(&Limits::default()));
        let table = [record(TAG_CTRL_HEADER, 1, &[]), record(TAG_TABLE, 2, &[])].concat();
        assert!(matches!(count(&[table.clone(), list.clone()].concat()), Err(HwpError::TooComplex { .. })));
        assert_eq!(count(&[table, record(TAG_CTRL_HEADER, 1, &[]), list].concat()), Ok((0, 0)));
    }

    #[test]
    fn xml_text_is_what_the_t_elements_hold() {
        let xml =
            r#"<hs:sec><hp:p><hp:run><hp:t>가 나<hp:tab/>&amp;다</hp:t><hp:equation><hp:script>a over b</hp:script></hp:equation></hp:run></hp:p></hs:sec>"#;
        let mut census = Census::new(HangulFormat::Hwpx);
        count_xml(xml, &mut Budget::new(&Limits::default()), &mut census).unwrap();
        assert_eq!((census.characters, census.equations), (4, 1));
    }

    #[test]
    fn more_objects_than_the_cap_are_refused() {
        let xml = format!("<s>{}</s>", "<p/>".repeat(MAX_OBJECTS + 1));
        let mut census = Census::new(HangulFormat::Hwpx);
        let refused = count_xml(&xml, &mut Budget::new(&Limits::default()), &mut census);
        assert!(matches!(refused, Err(HwpError::TooComplex { .. })));
    }
}
