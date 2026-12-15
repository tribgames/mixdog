//! One face of a ttf, otf or ttc file: the names, the style a font manager files it under, the metrics, the variation
//! axes with their named instances, and glyph coverage.
//!
//! The style follows what Skia's FreeType scanner records for a typeface (the weight, width and slant `GlobalFonts`
//! lists): weight 400 (700 when the `head` table says bold) and the upright or italic slant of `head.macStyle`, then,
//! for a face with an OS/2 table, `usWeightClass`, `usWidthClass` and the oblique bit of `fsSelection`. The family is
//! the name FreeType reports: the WWS family, else the typographic family, else the legacy family.

use std::fmt;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::ops::Range;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;

use mixdog_fsio::ReadProof;
use ttf_parser::FaceParsingError;
use ttf_parser::PlatformId;
use ttf_parser::Tag;
use ttf_parser::name_id;

/// A font could not be read, parsed or measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontError {
    /// The file could not be read.
    Unreadable(String),
    /// The bytes are not a ttf, otf or ttc font (or the face index is outside the file).
    NotAFont(String),
    /// A `ctx.font` string the canvas refuses.
    InvalidFont(String),
    /// Text the canvas cannot take (an embedded NUL).
    InvalidText,
}

impl fmt::Display for FontError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(why) | Self::NotAFont(why) => out.write_str(why),
            Self::InvalidFont(text) => write!(out, "[`{text}`] is not valid font style"),
            Self::InvalidText => out.write_str("Convert String to CString failed"),
        }
    }
}

/// The slant of a face or of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slant {
    Upright,
    Italic,
    Oblique,
}

/// What a font manager matches on: the weight (1..=1000), the width (1..=9, 5 normal) and the slant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontStyle {
    pub weight: u16,
    pub width: u8,
    pub slant: Slant,
}

impl FontStyle {
    pub const NORMAL: Self = Self { weight: 400, width: 5, slant: Slant::Upright };
}

/// A variation axis of the `fvar` table.
#[derive(Debug, Clone, PartialEq)]
pub struct Axis {
    /// The four-letter tag (`wght`).
    pub tag: String,
    pub min: f32,
    pub default: f32,
    pub max: f32,
    pub name: Option<String>,
    pub hidden: bool,
}

/// A named instance of the `fvar` table: a name and a position on every axis.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedInstance {
    pub name: Option<String>,
    pub postscript_name: Option<String>,
    /// `(axis tag, coordinate)` in axis order.
    pub coordinates: Vec<(String, f32)>,
}

/// The vertical metrics FreeType reports, in font units (`descender` is negative).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerticalMetrics {
    pub ascender: i16,
    pub descender: i16,
    pub line_gap: i16,
}

struct SharedBytes {
    data: OnceLock<Arc<[u8]>>,
    loading: Mutex<()>,
}

impl SharedBytes {
    fn new() -> Self {
        Self { data: OnceLock::new(), loading: Mutex::new(()) }
    }

    fn get(&self) -> Option<&Arc<[u8]>> {
        self.data.get()
    }

    fn ensure_loaded<P: ReadProof>(&self, proof: &P, path: Option<&Path>) -> Result<&Arc<[u8]>, FontError> {
        if let Some(data) = self.data.get() {
            return Ok(data);
        }
        let _guard = self.loading.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(data) = self.data.get() {
            return Ok(data);
        }
        let path = path.ok_or_else(|| FontError::Unreadable("the face has no bytes and no file".to_owned()))?;
        let bytes = mixdog_fsio::read(proof, path).map_err(|error| FontError::Unreadable(format!("{}: {error}", path.display())))?;
        Ok(self.data.get_or_init(|| Arc::from(bytes)))
    }
}

enum Backing {
    Loaded(Arc<[u8]>),
    Lazy(Arc<SharedBytes>),
}

struct CmapBytes {
    data: Arc<[u8]>,
    range: Range<usize>,
}

impl CmapBytes {
    fn from_arc(data: Arc<[u8]>) -> Self {
        let len = data.len();
        Self { data, range: 0..len }
    }

    fn as_slice(&self) -> &[u8] {
        &self.data[self.range.clone()]
    }
}

/// A parsed face: what was read from it, and its bytes (shared by the faces of a collection). A face found by a scan
/// keeps its path and no bytes; they are read the first time the face is used ([`Face::ensure_loaded`]), so a scan of
/// every font of the machine does not hold them all in memory.
pub struct Face {
    data: Backing,
    cmap: Option<CmapBytes>,
    path: Option<PathBuf>,
    index: u32,
    pub family: String,
    /// Name id 1, the family the face's own style names refer to.
    pub legacy_family: String,
    pub subfamily: String,
    pub full_name: String,
    pub postscript_name: String,
    pub style: FontStyle,
    svg_style: Option<FontStyle>,
    loaded_svg_style: OnceLock<Option<FontStyle>>,
    pub(crate) hint_metrics: OnceLock<Arc<crate::autohint::Metrics>>,
    pub units_per_em: u16,
    pub metrics: VerticalMetrics,
    pub glyph_count: u16,
    pub axes: Vec<Axis>,
    pub instances: Vec<NamedInstance>,
}

impl fmt::Debug for Face {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("Face")
            .field("family", &self.family)
            .field("style", &self.style)
            .field("index", &self.index)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

fn be_u16(table: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*table.get(at)?, *table.get(at + 1)?]))
}

fn be_i16(table: &[u8], at: usize) -> Option<i16> {
    be_u16(table, at).map(|value| value as i16)
}

/// The string of name `id`: Windows English, any Windows, Unicode, then Mac Roman English (FreeType's order).
fn best_name(face: &ttf_parser::Face<'_>, id: u16) -> Option<String> {
    let mut windows_english = None;
    let mut windows = None;
    let mut unicode = None;
    let mut mac = None;
    for name in face.names() {
        if name.name_id != id {
            continue;
        }
        let Some(text) = name.to_string() else { continue };
        match name.platform_id {
            PlatformId::Windows if name.language_id == 0x409 => windows_english = windows_english.or(Some(text)),
            PlatformId::Windows => windows = windows.or(Some(text)),
            PlatformId::Unicode => unicode = unicode.or(Some(text)),
            PlatformId::Macintosh if name.language_id == 0 => mac = mac.or(Some(text)),
            _ => {}
        }
    }
    windows_english.or(windows).or(unicode).or(mac)
}

#[derive(Clone, Copy)]
struct RawMetadata<'a> {
    head: Option<&'a [u8]>,
    os2: Option<&'a [u8]>,
    name: Option<&'a [u8]>,
    post: Option<&'a [u8]>,
    fvar: Option<&'a [u8]>,
}

impl<'a> RawMetadata<'a> {
    fn from_raw(raw: &ttf_parser::RawFace<'a>) -> Self {
        Self {
            head: raw.table(Tag::from_bytes(b"head")),
            os2: raw.table(Tag::from_bytes(b"OS/2")),
            name: raw.table(Tag::from_bytes(b"name")),
            post: raw.table(Tag::from_bytes(b"post")),
            fvar: raw.table(Tag::from_bytes(b"fvar")),
        }
    }
}

fn font_style(meta: RawMetadata<'_>) -> FontStyle {
    let mac_style = meta.head.and_then(|head| be_u16(head, 44)).unwrap_or(0);
    let mut weight = if mac_style & 1 != 0 { 700 } else { 400 };
    let mut width = 5;
    let mut slant = if mac_style & 2 != 0 { Slant::Italic } else { Slant::Upright };
    if let Some(os2) = meta.os2
        && be_u16(os2, 0) != Some(0xFFFF)
    {
        weight = be_u16(os2, 4).unwrap_or(weight);
        width = be_u16(os2, 6).unwrap_or(5);
        if be_u16(os2, 62).is_some_and(|selection| selection & (1 << 9) != 0) {
            slant = Slant::Oblique;
        }
    }
    FontStyle { weight: weight.min(1000), width: width.clamp(1, 9) as u8, slant }
}

fn is_mac_roman(name: &ttf_parser::name::Name<'_>) -> bool {
    name.platform_id == PlatformId::Macintosh && name.encoding_id == 0
}

fn fontdb_name_decodable(name: &ttf_parser::name::Name<'_>) -> bool {
    if name.is_unicode() { name.to_string().is_some() } else { is_mac_roman(name) }
}

fn has_fontdb_names(meta: RawMetadata<'_>) -> bool {
    let Some(name_table) = meta.name.and_then(ttf_parser::name::Table::parse) else {
        return false;
    };
    let has_family = [name_id::TYPOGRAPHIC_FAMILY, name_id::FAMILY]
        .into_iter()
        .any(|id| name_table.names.into_iter().any(|name| name.name_id == id && fontdb_name_decodable(&name)));
    if !has_family {
        return false;
    }
    name_table
        .names
        .into_iter()
        .find(|name| name.name_id == name_id::POST_SCRIPT_NAME && (name.is_unicode() || is_mac_roman(name)))
        .is_some_and(|name| fontdb_name_decodable(&name))
}

/// Style metadata matching `fontdb` 0.23 (`parse_face_info`): `parse_names` gate, `OS/2`, then `post` italic angle.
fn svg_font_style(meta: RawMetadata<'_>) -> Option<FontStyle> {
    if !has_fontdb_names(meta) {
        return None;
    }
    let (mut slant, weight, width) = match meta.os2.and_then(ttf_parser::os2::Table::parse) {
        Some(table) => {
            let slant = match table.style() {
                ttf_parser::Style::Normal => Slant::Upright,
                ttf_parser::Style::Italic => Slant::Italic,
                ttf_parser::Style::Oblique => Slant::Oblique,
            };
            (slant, table.weight().to_number(), table.width().to_number() as u8)
        }
        None => (Slant::Upright, 400, 5),
    };
    if slant == Slant::Upright
        && let Some(post) = meta.post
        && post.get(4..8) != Some([0, 0, 0, 0].as_slice())
    {
        slant = Slant::Italic;
    }
    Some(FontStyle { weight, width, slant })
}

fn cmap_slice<'a>(raw: &ttf_parser::RawFace<'a>) -> Option<&'a [u8]> {
    let mut found = None;
    for record in raw.table_records {
        if record.tag == Tag::from_bytes(b"cmap") {
            let Some(start) = usize::try_from(record.offset).ok() else { continue };
            let Some(length) = usize::try_from(record.length).ok() else { continue };
            let Some(end) = start.checked_add(length) else { continue };
            found = raw.data.get(start..end);
        }
    }
    found.filter(|slice| ttf_parser::cmap::Table::parse(slice).is_some())
}

fn cmap_has_glyph(cmap: &[u8], character: char) -> bool {
    let Some(table) = ttf_parser::cmap::Table::parse(cmap) else { return false };
    let code_point = u32::from(character);
    table.subtables.into_iter().any(|subtable| subtable.is_unicode() && subtable.glyph_index(code_point).is_some())
}

/// FreeType's `ascender` and `descender`: the `hhea` pair, else the OS/2 typographic pair, else the Windows pair.
fn vertical_metrics(face: &ttf_parser::Face<'_>, meta: RawMetadata<'_>) -> VerticalMetrics {
    let hhea = VerticalMetrics { ascender: face.ascender(), descender: face.descender(), line_gap: face.line_gap() };
    if hhea.ascender != 0 || hhea.descender != 0 {
        return hhea;
    }
    let Some(os2) = meta.os2 else { return hhea };
    let typographic =
        VerticalMetrics { ascender: be_i16(os2, 68).unwrap_or(0), descender: be_i16(os2, 70).unwrap_or(0), line_gap: be_i16(os2, 72).unwrap_or(0) };
    if typographic.ascender != 0 || typographic.descender != 0 {
        return typographic;
    }
    let win_descent = be_u16(os2, 76).unwrap_or(0) as i16;
    VerticalMetrics { ascender: be_u16(os2, 74).unwrap_or(0) as i16, descender: win_descent.wrapping_neg(), line_gap: hhea.line_gap }
}

fn axes_of(face: &ttf_parser::Face<'_>) -> Vec<Axis> {
    face.variation_axes()
        .into_iter()
        .map(|axis| Axis {
            tag: axis.tag.to_string(),
            min: axis.min_value,
            default: axis.def_value,
            max: axis.max_value,
            name: best_name(face, axis.name_id),
            hidden: axis.hidden,
        })
        .collect()
}

/// The named instances of the `fvar` table, which ttf-parser does not expose.
fn instances_of(face: &ttf_parser::Face<'_>, meta: RawMetadata<'_>, axes: &[Axis]) -> Vec<NamedInstance> {
    let Some(fvar) = meta.fvar else { return Vec::new() };
    let (Some(axes_offset), Some(count), Some(axis_size), Some(instance_count), Some(instance_size)) =
        (be_u16(fvar, 4), be_u16(fvar, 8), be_u16(fvar, 10), be_u16(fvar, 12), be_u16(fvar, 14))
    else {
        return Vec::new();
    };
    let start = usize::from(axes_offset) + usize::from(count) * usize::from(axis_size);
    let has_postscript = usize::from(instance_size) >= 4 + usize::from(count) * 4 + 2;
    let mut out = Vec::new();
    for index in 0..usize::from(instance_count) {
        let at = start + index * usize::from(instance_size);
        let Some(name_id) = be_u16(fvar, at) else { break };
        let mut coordinates = Vec::with_capacity(axes.len());
        for (axis_index, axis) in axes.iter().enumerate() {
            let (Some(high), Some(low)) = (be_i16(fvar, at + 4 + axis_index * 4), be_u16(fvar, at + 6 + axis_index * 4)) else { break };
            coordinates.push((axis.tag.clone(), f32::from(high) + f32::from(low) / 65536.0));
        }
        let postscript = if has_postscript { be_u16(fvar, at + 4 + usize::from(count) * 4) } else { None };
        out.push(NamedInstance {
            name: best_name(face, name_id),
            postscript_name: postscript.filter(|id| *id != 0xFFFF).and_then(|id| best_name(face, id)),
            coordinates,
        });
    }
    out
}

fn not_a_font(error: FaceParsingError) -> FontError {
    FontError::NotAFont(format!("not a font: {error}"))
}

fn unreadable(path: &Path, error: std::io::Error) -> FontError {
    FontError::Unreadable(format!("{}: {error}", path.display()))
}

fn alloc_bytes(len: usize) -> Result<Vec<u8>, FontError> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).map_err(|error| FontError::NotAFont(format!("not a font: {error}")))?;
    buf.resize(len, 0);
    Ok(buf)
}

#[derive(Clone, Copy)]
struct Span {
    offset: u64,
    len: usize,
}

impl Span {
    fn from_record(record: ttf_parser::TableRecord, file_len: u64) -> Option<Self> {
        let offset = u64::from(record.offset);
        let len_u64 = u64::from(record.length);
        if offset.checked_add(len_u64)? > file_len {
            return None;
        }
        Some(Self { offset, len: usize::try_from(len_u64).ok()? })
    }

    fn cap(self, max: usize) -> Self {
        Self { offset: self.offset, len: self.len.min(max) }
    }
}

struct FacePlan {
    index: u32,
    head: Span,
    hhea: Span,
    maxp: Span,
    os2: Option<Span>,
    name: Option<Span>,
    fvar: Option<Span>,
    mvar: Option<Span>,
    cmap: Option<Span>,
    raw_head: Option<Span>,
    raw_os2: Option<Span>,
    raw_name: Option<Span>,
    raw_post: Option<Span>,
    raw_fvar: Option<Span>,
}

struct Reader<'a, R> {
    inner: &'a mut R,
    path: &'a Path,
    pos: u64,
    len: u64,
}

impl<'a, R: Read + Seek> Reader<'a, R> {
    fn new(inner: &'a mut R, path: &'a Path) -> Result<Self, FontError> {
        let len = inner.seek(SeekFrom::End(0)).map_err(|error| unreadable(path, error))?;
        Ok(Self { inner, path, pos: len, len })
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), FontError> {
        if buf.is_empty() {
            return Ok(());
        }
        if self.pos != offset {
            self.inner.seek(SeekFrom::Start(offset)).map_err(|error| unreadable(self.path, error))?;
            self.pos = offset;
        }
        self.inner.read_exact(buf).map_err(|error| unreadable(self.path, error))?;
        self.pos += buf.len() as u64;
        Ok(())
    }

    fn read_face_dir(&mut self, face_offset: u64, header: &[u8; 12], dir_buf: &mut Vec<u8>) -> Result<(), FontError> {
        if !matches!(&header[..4], [0, 1, 0, 0] | b"true" | b"OTTO") {
            return Err(not_a_font(FaceParsingError::UnknownMagic));
        }
        let dir_bytes = usize::from(u16::from_be_bytes([header[4], header[5]])) * 16;
        let dir_offset = face_offset.checked_add(12).ok_or_else(|| not_a_font(FaceParsingError::MalformedFont))?;
        if dir_offset.checked_add(dir_bytes as u64).is_none_or(|end| end > self.len) {
            return Err(not_a_font(FaceParsingError::MalformedFont));
        }
        dir_buf.clear();
        dir_buf.try_reserve_exact(12 + dir_bytes).map_err(|error| FontError::NotAFont(format!("not a font: {error}")))?;
        dir_buf.extend_from_slice(header);
        dir_buf.resize(12 + dir_bytes, 0);
        self.read_exact_at(dir_offset, &mut dir_buf[12..])
    }
}

fn binary_span(records: ttf_parser::LazyArray16<'_, ttf_parser::TableRecord>, tag: &[u8; 4], file_len: u64) -> Option<Span> {
    let tag = Tag::from_bytes(tag);
    let (_, record) = records.binary_search_by(|record| record.tag.cmp(&tag))?;
    Span::from_record(record, file_len)
}

fn plan_face(dir_buf: &[u8], index: u32, file_len: u64, ranges: &mut Vec<(u64, u64)>) -> Result<FacePlan, FontError> {
    let raw = ttf_parser::RawFace::parse(dir_buf, 0).map_err(not_a_font)?;
    let (mut head, mut hhea, mut maxp, mut os2, mut name, mut fvar, mut mvar, mut cmap) = (None, None, None, None, None, None, None, None);
    for record in raw.table_records {
        if usize::try_from(record.offset).ok().and_then(|start| start.checked_add(usize::try_from(record.length).ok()?)).is_none() {
            continue;
        }
        let span = Span::from_record(record, file_len);
        match &record.tag.to_bytes() {
            b"head" => head = span,
            b"hhea" => hhea = span,
            b"maxp" => maxp = span,
            b"OS/2" => os2 = span,
            b"name" => name = span,
            b"fvar" => fvar = span,
            b"MVAR" => mvar = span,
            b"cmap" => cmap = span,
            _ => {}
        }
    }
    let head = head.filter(|span| span.len >= 54).ok_or_else(|| not_a_font(FaceParsingError::NoHeadTable))?.cap(54);
    let hhea = hhea.filter(|span| span.len >= 36).ok_or_else(|| not_a_font(FaceParsingError::NoHheaTable))?.cap(36);
    let maxp = maxp.filter(|span| span.len >= 6).ok_or_else(|| not_a_font(FaceParsingError::NoMaxpTable))?.cap(6);
    let os2 = os2.map(|span| span.cap(100));
    let name = name.filter(|span| span.len >= 6);
    let fvar = fvar.filter(|span| span.len >= 16);
    let mvar = mvar.filter(|span| fvar.is_some() && span.len >= 12);
    let cmap = cmap.filter(|span| span.len >= 4);

    let plan = FacePlan {
        index,
        head,
        hhea,
        maxp,
        os2,
        name,
        fvar,
        mvar,
        cmap,
        raw_head: binary_span(raw.table_records, b"head", file_len).map(|span| span.cap(54)),
        raw_os2: binary_span(raw.table_records, b"OS/2", file_len).map(|span| span.cap(100)),
        raw_name: binary_span(raw.table_records, b"name", file_len).filter(|span| span.len >= 6),
        raw_post: binary_span(raw.table_records, b"post", file_len).map(|span| span.cap(8)),
        raw_fvar: binary_span(raw.table_records, b"fvar", file_len).filter(|span| span.len >= 16),
    };
    for span in [
        Some(plan.head),
        Some(plan.hhea),
        Some(plan.maxp),
        plan.os2,
        plan.name,
        plan.fvar,
        plan.mvar,
        plan.cmap,
        plan.raw_head,
        plan.raw_os2,
        plan.raw_name,
        plan.raw_post,
        plan.raw_fvar,
    ]
    .into_iter()
    .flatten()
    {
        if span.len > 0 {
            ranges.push((span.offset, span.offset + span.len as u64));
        }
    }
    Ok(plan)
}

fn merge_ranges(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.retain(|&(start, end)| start < end);
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}

fn slice_from(chunks: &[(u64, Vec<u8>)], span: Span) -> &[u8] {
    if span.len == 0 {
        return &[];
    }
    let idx = chunks.partition_point(|(start, _)| *start <= span.offset) - 1;
    let rel = (span.offset - chunks[idx].0) as usize;
    &chunks[idx].1[rel..rel + span.len]
}

impl Face {
    fn describe_parsed(face: &ttf_parser::Face<'_>, meta: RawMetadata<'_>, index: u32, backing: Backing, cmap: Option<CmapBytes>) -> Self {
        let legacy_family = best_name(face, name_id::FAMILY).unwrap_or_default();
        let family = best_name(face, name_id::WWS_FAMILY).or_else(|| best_name(face, name_id::TYPOGRAPHIC_FAMILY)).unwrap_or_else(|| legacy_family.clone());
        let axes = axes_of(face);
        let instances = instances_of(face, meta, &axes);
        Self {
            family,
            legacy_family,
            subfamily: best_name(face, name_id::SUBFAMILY).unwrap_or_default(),
            full_name: best_name(face, name_id::FULL_NAME).unwrap_or_default(),
            postscript_name: best_name(face, name_id::POST_SCRIPT_NAME).unwrap_or_default(),
            style: font_style(meta),
            svg_style: svg_font_style(meta),
            loaded_svg_style: OnceLock::new(),
            hint_metrics: OnceLock::new(),
            units_per_em: face.units_per_em(),
            metrics: vertical_metrics(face, meta),
            glyph_count: face.number_of_glyphs(),
            axes,
            instances,
            index,
            path: None,
            data: backing,
            cmap,
        }
    }

    /// What a face is described by, read from font bytes with the supplied backing.
    fn describe(data: &[u8], index: u32, backing: Backing, shared_cmaps: Option<&mut Vec<((usize, usize), Arc<[u8]>)>>) -> Result<Self, FontError> {
        let face = ttf_parser::Face::parse(data, index).map_err(not_a_font)?;
        let raw = face.raw_face();
        let cmap = shared_cmaps.and_then(|cache| {
            let slice = cmap_slice(raw)?;
            let key = (slice.as_ptr() as usize, slice.len());
            if let Some((_, existing)) = cache.iter().find(|(known, _)| *known == key) {
                return Some(CmapBytes::from_arc(Arc::clone(existing)));
            }
            let owned: Arc<[u8]> = Arc::from(slice);
            cache.push((key, Arc::clone(&owned)));
            Some(CmapBytes::from_arc(owned))
        });
        Ok(Self::describe_parsed(&face, RawMetadata::from_raw(raw), index, backing, cmap))
    }

    /// The face `index` of font file bytes, which it keeps.
    pub fn new(data: Arc<[u8]>, index: u32) -> Result<Self, FontError> {
        let bytes = Arc::clone(&data);
        Self::describe(&bytes, index, Backing::Loaded(data), None)
    }

    /// The first face at `path`, retaining the supplied snapshot rather than reopening the path.
    pub fn described(path: &Path, data: &[u8]) -> Result<Self, FontError> {
        let mut face = Self::new(Arc::from(data), 0)?;
        face.path = Some(path.to_path_buf());
        Ok(face)
    }

    /// Every face of font file bytes: one for a ttf or otf, one per member for a ttc.
    pub fn load_all(data: Vec<u8>) -> Result<Vec<Self>, FontError> {
        let data: Arc<[u8]> = Arc::from(data);
        let count = ttf_parser::fonts_in_collection(&data).unwrap_or(1);
        (0..count).map(|index| Self::new(Arc::clone(&data), index)).collect()
    }

    /// Every face in a supplied file snapshot, sharing its immutable bytes and retaining its source path.
    pub fn load_all_at(path: &Path, data: Vec<u8>) -> Result<Vec<Self>, FontError> {
        let mut faces = Self::load_all(data)?;
        for face in &mut faces {
            face.path = Some(path.to_path_buf());
        }
        Ok(faces)
    }

    /// Every face of a file found by a scan: described from `data`, which is not kept. The faces share one lazy backing
    /// tied to `path`, read the first time any member is used ([`Face::ensure_loaded`]).
    pub fn scanned_at(path: &Path, data: &[u8]) -> Result<Vec<Self>, FontError> {
        let count = ttf_parser::fonts_in_collection(data).unwrap_or(1);
        let shared = Arc::new(SharedBytes::new());
        let mut shared_cmaps = Vec::new();
        (0..count)
            .map(|index| {
                let mut face = Self::describe(data, index, Backing::Lazy(Arc::clone(&shared)), Some(&mut shared_cmaps))?;
                face.path = Some(path.to_path_buf());
                Ok(face)
            })
            .collect()
    }

    /// Every face of a file found by a scan, reading only SFNT/TTC directories and unique metadata ranges without keeping file bytes.
    pub(crate) fn scanned_from_reader<R: Read + Seek>(path: &Path, reader: &mut R) -> Result<Vec<Self>, FontError> {
        let mut io = Reader::new(reader, path)?;
        if io.len < 12 {
            return Err(not_a_font(FaceParsingError::MalformedFont));
        }
        let mut header = [0u8; 12];
        io.read_exact_at(0, &mut header)?;

        let mut dir_buf = Vec::new();
        let mut plans = Vec::new();
        let mut ranges = Vec::new();

        if let Some(face_count) = ttf_parser::fonts_in_collection(&header) {
            if face_count == 0 {
                return Ok(Vec::new());
            }
            let offsets_end = 12 + u64::from(face_count) * 4;
            if offsets_end > io.len {
                return Err(not_a_font(FaceParsingError::MalformedFont));
            }
            let mut offset_chunk = [0u8; 256 * 4];
            let mut done = 0u32;
            while done < face_count {
                let count = (face_count - done).min(256);
                let byte_len = (count as usize) * 4;
                io.read_exact_at(12 + u64::from(done) * 4, &mut offset_chunk[..byte_len])?;
                for (slot, raw_offset) in offset_chunk[..byte_len].chunks_exact(4).enumerate() {
                    let face_offset = u64::from(u32::from_be_bytes([raw_offset[0], raw_offset[1], raw_offset[2], raw_offset[3]]));
                    if face_offset < offsets_end || face_offset.checked_add(12).is_none_or(|end| end > io.len) {
                        return Err(not_a_font(FaceParsingError::MalformedFont));
                    }
                    let mut sfnt_header = [0u8; 12];
                    io.read_exact_at(face_offset, &mut sfnt_header)?;
                    io.read_face_dir(face_offset, &sfnt_header, &mut dir_buf)?;
                    plans.push(plan_face(&dir_buf, done + slot as u32, io.len, &mut ranges)?);
                }
                done += count;
            }
        } else {
            io.read_face_dir(0, &header, &mut dir_buf)?;
            plans.push(plan_face(&dir_buf, 0, io.len, &mut ranges)?);
        }
        drop(dir_buf);

        let merged = merge_ranges(ranges);
        let mut chunks = Vec::with_capacity(merged.len());
        for (start, end) in merged {
            let len = usize::try_from(end - start).map_err(|_| not_a_font(FaceParsingError::MalformedFont))?;
            let mut buf = alloc_bytes(len)?;
            io.read_exact_at(start, &mut buf)?;
            chunks.push((start, buf));
        }

        let shared = Arc::new(SharedBytes::new());
        let mut faces = Vec::with_capacity(plans.len());
        let mut valid_cmaps = Vec::with_capacity(plans.len());
        let mut cmap_ranges = Vec::new();
        for plan in &plans {
            let get = |span: Option<Span>| span.map(|span| slice_from(&chunks, span));
            let raw_tables = ttf_parser::RawFaceTables {
                head: slice_from(&chunks, plan.head),
                hhea: slice_from(&chunks, plan.hhea),
                maxp: slice_from(&chunks, plan.maxp),
                os2: get(plan.os2),
                name: get(plan.name),
                fvar: get(plan.fvar),
                mvar: get(plan.mvar),
                ..ttf_parser::RawFaceTables::default()
            };
            let parsed = ttf_parser::Face::from_raw_tables(raw_tables).map_err(not_a_font)?;
            let meta =
                RawMetadata { head: get(plan.raw_head), os2: get(plan.raw_os2), name: get(plan.raw_name), post: get(plan.raw_post), fvar: get(plan.raw_fvar) };
            let mut face = Self::describe_parsed(&parsed, meta, plan.index, Backing::Lazy(Arc::clone(&shared)), None);
            face.path = Some(path.to_path_buf());
            faces.push(face);

            let valid_cmap = plan.cmap.filter(|&span| ttf_parser::cmap::Table::parse(slice_from(&chunks, span)).is_some());
            if let Some(span) = valid_cmap {
                cmap_ranges.push((span.offset, span.offset + span.len as u64));
            }
            valid_cmaps.push(valid_cmap);
        }

        let cmap_merged = merge_ranges(cmap_ranges);
        let mut cmap_chunks: Vec<(u64, Arc<[u8]>)> = Vec::with_capacity(cmap_merged.len());
        for (start, end) in cmap_merged {
            let len = usize::try_from(end - start).map_err(|_| not_a_font(FaceParsingError::MalformedFont))?;
            let idx = chunks.partition_point(|(chunk_start, _)| *chunk_start <= start) - 1;
            let bytes = if chunks[idx].0 == start && chunks[idx].1.len() == len {
                Arc::from(std::mem::take(&mut chunks[idx].1))
            } else {
                let rel = (start - chunks[idx].0) as usize;
                let mut buf = alloc_bytes(len)?;
                buf.copy_from_slice(&chunks[idx].1[rel..rel + len]);
                Arc::from(buf)
            };
            cmap_chunks.push((start, bytes));
        }
        drop(chunks);

        for (face, cmap_span) in faces.iter_mut().zip(valid_cmaps) {
            if let Some(span) = cmap_span {
                let idx = cmap_chunks.partition_point(|(start, _)| *start <= span.offset) - 1;
                let rel = (span.offset - cmap_chunks[idx].0) as usize;
                face.cmap = Some(CmapBytes { data: Arc::clone(&cmap_chunks[idx].1), range: rel..rel + span.len });
            }
        }
        Ok(faces)
    }

    /// The first face of the file at `path`.
    pub fn from_file<P: ReadProof>(proof: &P, path: &Path) -> Result<Self, FontError> {
        let bytes = mixdog_fsio::read(proof, path).map_err(|error| FontError::Unreadable(format!("{}: {error}", path.display())))?;
        let mut face = Self::new(Arc::from(bytes), 0)?;
        face.path = Some(path.to_path_buf());
        Ok(face)
    }

    /// The file the face was found in, when it came from one.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The file bytes once loaded (shared with the other faces of a collection).
    pub fn bytes(&self) -> Option<&Arc<[u8]>> {
        match &self.data {
            Backing::Loaded(data) => Some(data),
            Backing::Lazy(shared) => shared.get(),
        }
    }

    /// Reads the file when the face holds no bytes yet. A face with neither bytes nor a path cannot be loaded.
    pub fn ensure_loaded<P: ReadProof>(&self, proof: &P) -> Result<&Arc<[u8]>, FontError> {
        match &self.data {
            Backing::Loaded(data) => Ok(data),
            Backing::Lazy(shared) => shared.ensure_loaded(proof, self.path.as_deref()),
        }
    }

    /// The face index in a collection (0 for a single font).
    pub fn index(&self) -> u32 {
        self.index
    }

    /// Style metadata matching `fontdb` 0.23 (`parse_face_info`): uses loaded bytes once present, else scanned metadata
    /// without reading the file, returning `None` when the face is invalid or `fontdb` rejects its `name` table.
    pub fn svg_style(&self) -> Option<FontStyle> {
        match &self.data {
            Backing::Loaded(_) => self.svg_style,
            Backing::Lazy(shared) => match shared.get() {
                Some(bytes) => *self
                    .loaded_svg_style
                    .get_or_init(|| ttf_parser::Face::parse(bytes, self.index).ok().and_then(|face| svg_font_style(RawMetadata::from_raw(face.raw_face())))),
                None => self.svg_style,
            },
        }
    }

    /// The face for reading tables and glyphs, once its bytes are loaded. Parsing reads the table directory only.
    pub fn parsed(&self) -> Option<ttf_parser::Face<'_>> {
        ttf_parser::Face::parse(self.bytes()?, self.index).ok()
    }

    /// True when the cmap maps `character` to a glyph.
    pub fn has_glyph(&self, character: char) -> bool {
        self.parsed().is_some_and(|face| face.glyph_index(character).is_some())
    }

    /// True when the face maps `character` to a glyph: uses loaded bytes once present, else compact scanned `cmap`
    /// metadata without reading the file.
    pub fn covers(&self, character: char) -> bool {
        if self.bytes().is_some() {
            return self.has_glyph(character);
        }
        self.cmap.as_ref().is_some_and(|cmap| cmap_has_glyph(cmap.as_slice(), character))
    }

    /// True for a face with a `fvar` table.
    pub fn is_variable(&self) -> bool {
        !self.axes.is_empty()
    }
}

#[cfg(test)]
impl Face {
    /// A face with no font data and the given family: tests of the registry and of matching only.
    pub(crate) fn stub(family: &str) -> Self {
        Self {
            data: Backing::Lazy(Arc::new(SharedBytes::new())),
            cmap: None,
            path: None,
            index: 0,
            family: family.to_owned(),
            legacy_family: family.to_owned(),
            subfamily: String::new(),
            full_name: String::new(),
            postscript_name: String::new(),
            style: FontStyle::NORMAL,
            svg_style: None,
            loaded_svg_style: OnceLock::new(),
            hint_metrics: OnceLock::new(),
            units_per_em: 1000,
            metrics: VerticalMetrics { ascender: 800, descender: -200, line_gap: 0 },
            glyph_count: 1,
            axes: Vec::new(),
            instances: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal sfnt: the tables `ttf_parser` needs (head, hhea, maxp) plus the ones under test.
    fn sfnt(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut out = vec![0, 1, 0, 0];
        out.extend((tables.len() as u16).to_be_bytes());
        out.extend([0; 6]);
        let mut offset = 12 + 16 * tables.len();
        let mut body = Vec::new();
        for (tag, table) in tables {
            out.extend(tag.iter());
            out.extend([0; 4]);
            out.extend((offset as u32).to_be_bytes());
            out.extend((table.len() as u32).to_be_bytes());
            body.extend(table);
            while body.len() % 4 != 0 {
                body.push(0);
            }
            offset = 12 + 16 * tables.len() + body.len();
        }
        out.extend(body);
        out
    }

    fn head(mac_style: u16) -> Vec<u8> {
        let mut table = vec![0; 54];
        table[18..20].copy_from_slice(&1000u16.to_be_bytes());
        table[44..46].copy_from_slice(&mac_style.to_be_bytes());
        table
    }

    fn hhea(ascender: i16, descender: i16) -> Vec<u8> {
        let mut table = vec![0; 36];
        table[4..6].copy_from_slice(&ascender.to_be_bytes());
        table[6..8].copy_from_slice(&descender.to_be_bytes());
        table[34..36].copy_from_slice(&1u16.to_be_bytes());
        table
    }

    fn maxp() -> Vec<u8> {
        let mut table = vec![0, 0, 0x50, 0];
        table.extend(1u16.to_be_bytes());
        table
    }

    fn os2(weight: u16, width: u16, selection: u16) -> Vec<u8> {
        let mut table = vec![0; 78];
        table[4..6].copy_from_slice(&weight.to_be_bytes());
        table[6..8].copy_from_slice(&width.to_be_bytes());
        table[62..64].copy_from_slice(&selection.to_be_bytes());
        table[68..70].copy_from_slice(&800i16.to_be_bytes());
        table[70..72].copy_from_slice(&(-200i16).to_be_bytes());
        table[74..76].copy_from_slice(&900u16.to_be_bytes());
        table[76..78].copy_from_slice(&250u16.to_be_bytes());
        table
    }

    fn os2_v4(weight: u16, width: u16, selection: u16) -> Vec<u8> {
        let mut table = vec![0; 96];
        table[0..2].copy_from_slice(&4u16.to_be_bytes());
        table[4..6].copy_from_slice(&weight.to_be_bytes());
        table[6..8].copy_from_slice(&width.to_be_bytes());
        table[62..64].copy_from_slice(&selection.to_be_bytes());
        table
    }

    fn post(italic_angle_fixed: i32) -> Vec<u8> {
        let mut table = vec![0; 32];
        table[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
        table[4..8].copy_from_slice(&italic_angle_fixed.to_be_bytes());
        table
    }

    fn name_table(records: &[(u16, u16, u16, u16, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(0u16.to_be_bytes());
        out.extend((records.len() as u16).to_be_bytes());
        out.extend(((6 + 12 * records.len()) as u16).to_be_bytes());
        let mut storage = Vec::new();
        for &(platform, encoding, language, id, bytes) in records {
            out.extend(platform.to_be_bytes());
            out.extend(encoding.to_be_bytes());
            out.extend(language.to_be_bytes());
            out.extend(id.to_be_bytes());
            out.extend((bytes.len() as u16).to_be_bytes());
            out.extend((storage.len() as u16).to_be_bytes());
            storage.extend_from_slice(bytes);
        }
        out.extend(storage);
        out
    }

    fn valid_names() -> Vec<u8> {
        name_table(&[(3, 1, 0x0409, name_id::FAMILY, b"\0S\0a\0m\0p\0l\0e"), (3, 1, 0x0409, name_id::POST_SCRIPT_NAME, b"\0S\0a\0m\0p\0l\0e")])
    }

    fn face(tables: Vec<(&[u8; 4], Vec<u8>)>) -> Face {
        Face::new(Arc::from(sfnt(&tables)), 0).expect("a face")
    }

    #[test]
    fn the_style_comes_from_the_os2_table_when_there_is_one() {
        let bold_italic = face(vec![(b"head", head(3)), (b"hhea", hhea(1, -1)), (b"maxp", maxp())]);
        assert_eq!(bold_italic.style, FontStyle { weight: 700, width: 5, slant: Slant::Italic });
        let with_os2 = face(vec![(b"OS/2", os2(300, 3, 1 << 9)), (b"head", head(0)), (b"hhea", hhea(1, -1)), (b"maxp", maxp())]);
        assert_eq!(with_os2.style, FontStyle { weight: 300, width: 3, slant: Slant::Oblique });
    }

    #[test]
    fn svg_style_matches_fontdb_os2_post_and_name_eligibility() {
        let unnamed = face(vec![(b"head", head(0)), (b"hhea", hhea(1, -1)), (b"maxp", maxp())]);
        assert_eq!(unnamed.svg_style(), None);

        let missing_ps = face(vec![
            (b"head", head(0)),
            (b"hhea", hhea(1, -1)),
            (b"maxp", maxp()),
            (b"name", name_table(&[(3, 1, 0x0409, name_id::FAMILY, b"\0S\0a\0m\0p\0l\0e")])),
        ]);
        assert_eq!(missing_ps.svg_style(), None);

        let wws_only = face(vec![
            (b"head", head(0)),
            (b"hhea", hhea(1, -1)),
            (b"maxp", maxp()),
            (
                b"name",
                name_table(&[(3, 1, 0x0409, name_id::WWS_FAMILY, b"\0S\0a\0m\0p\0l\0e"), (3, 1, 0x0409, name_id::POST_SCRIPT_NAME, b"\0S\0a\0m\0p\0l\0e")]),
            ),
        ]);
        assert_eq!(wws_only.svg_style(), None);

        let bad_first_ps = face(vec![
            (b"head", head(0)),
            (b"hhea", hhea(1, -1)),
            (b"maxp", maxp()),
            (
                b"name",
                name_table(&[
                    (3, 1, 0x0409, name_id::FAMILY, b"\0S\0a\0m\0p\0l\0e"),
                    (3, 1, 0x0409, name_id::POST_SCRIPT_NAME, &[0xD8, 0x00]),
                    (3, 1, 0x0409, name_id::POST_SCRIPT_NAME, b"\0S\0a\0m\0p\0l\0e"),
                ]),
            ),
        ]);
        assert_eq!(bad_first_ps.svg_style(), None);

        let defaults = face(vec![(b"head", head(3)), (b"hhea", hhea(1, -1)), (b"maxp", maxp()), (b"name", valid_names())]);
        assert_eq!(defaults.style, FontStyle { weight: 700, width: 5, slant: Slant::Italic });
        assert_eq!(defaults.svg_style(), Some(FontStyle::NORMAL));

        // Nonzero -16 deg post italicAngle promotes upright OS/2 to Italic even without Mac italic flag.
        let post_slanted_bytes = sfnt(&[
            (b"OS/2", os2_v4(500, 3, 0)),
            (b"head", head(0)),
            (b"hhea", hhea(1, -1)),
            (b"maxp", maxp()),
            (b"name", valid_names()),
            (b"post", post(-16 << 16)),
        ]);
        let post_slanted = Face::scanned_at(Path::new("unopened.ttf"), &post_slanted_bytes).unwrap().pop().unwrap();
        assert!(post_slanted.bytes().is_none());
        assert_eq!(post_slanted.style, FontStyle { weight: 500, width: 3, slant: Slant::Upright });
        assert_eq!(post_slanted.svg_style(), Some(FontStyle { weight: 500, width: 3, slant: Slant::Italic }));

        let oblique = face(vec![
            (b"OS/2", os2_v4(1200, 0, 1 << 9)),
            (b"head", head(0)),
            (b"hhea", hhea(1, -1)),
            (b"maxp", maxp()),
            (b"name", valid_names()),
            (b"post", post(-16 << 16)),
        ]);
        assert_eq!(oblique.style, FontStyle { weight: 1000, width: 1, slant: Slant::Oblique });
        assert_eq!(oblique.svg_style(), Some(FontStyle { weight: 1200, width: 5, slant: Slant::Oblique }));

        let v0_oblique = face(vec![
            (b"OS/2", os2(400, 5, 1 << 9)),
            (b"head", head(0)),
            (b"hhea", hhea(1, -1)),
            (b"maxp", maxp()),
            (b"name", valid_names()),
            (b"post", post(0)),
        ]);
        assert_eq!(v0_oblique.style.slant, Slant::Oblique);
        assert_eq!(v0_oblique.svg_style(), Some(FontStyle::NORMAL));

        let italic_over_oblique =
            face(vec![(b"OS/2", os2_v4(400, 5, (1 << 0) | (1 << 9))), (b"head", head(0)), (b"hhea", hhea(1, -1)), (b"maxp", maxp()), (b"name", valid_names())]);
        assert_eq!(italic_over_oblique.svg_style(), Some(FontStyle { weight: 400, width: 5, slant: Slant::Italic }));

        let mac_roman = face(vec![
            (b"head", head(0)),
            (b"hhea", hhea(1, -1)),
            (b"maxp", maxp()),
            (b"name", name_table(&[(1, 0, 0, name_id::TYPOGRAPHIC_FAMILY, b"Sample"), (1, 0, 0, name_id::POST_SCRIPT_NAME, b"Sample")])),
        ]);
        assert_eq!(mac_roman.svg_style(), Some(FontStyle::NORMAL));
    }

    #[test]
    fn the_vertical_metrics_fall_back_from_hhea_to_the_os2_pairs() {
        let hhea_pair = face(vec![(b"OS/2", os2(400, 5, 0)), (b"head", head(0)), (b"hhea", hhea(700, -300)), (b"maxp", maxp())]);
        assert_eq!((hhea_pair.metrics.ascender, hhea_pair.metrics.descender), (700, -300));
        let typographic = face(vec![(b"OS/2", os2(400, 5, 0)), (b"head", head(0)), (b"hhea", hhea(0, 0)), (b"maxp", maxp())]);
        assert_eq!((typographic.metrics.ascender, typographic.metrics.descender), (800, -200));
    }

    #[test]
    fn bytes_that_are_not_a_font_are_refused() {
        assert!(matches!(Face::new(Arc::from(vec![1, 2, 3, 4]), 0), Err(FontError::NotAFont(_))));
    }

    #[test]
    fn the_canvas_error_texts_are_kept() {
        assert_eq!(FontError::InvalidFont("Arial".into()).to_string(), "[`Arial`] is not valid font style");
        assert_eq!(FontError::InvalidText.to_string(), "Convert String to CString failed");
    }
}

impl std::error::Error for FontError {}
