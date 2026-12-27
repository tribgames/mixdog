//! CMaps (embedded, predefined packed) and the TrueType reader.
//!
//! The CMap tests replay `fixtures/pdf-cmap/cmaps.txt`, which `record_cmaps.mjs` (beside this file) records from
//! pdf.js 6.4.299: every predefined CMap (vertical flag, codespace ranges, size, a hash over all entries in order and
//! sixteen listed entries) and a set of embedded CMap texts (the entries in order, the codespace ranges and where
//! `readCharCode` reads codes). The TrueType tests build fonts by hand, and read the TrueType fonts embedded in the
//! corpus PDFs.

use std::collections::BTreeSet;

use mixdog_pdf::Guard;
use mixdog_pdf::fontfile::cmap::bcmap::{BUILT_IN_CMAPS, built_in_cmap_data};
use mixdog_pdf::fontfile::cmap::{CMap, CMapEncoding, CMapFactory, CMapValue};
use mixdog_pdf::fontfile::truetype::{CmapMapping, MAC_STANDARD_GLYPH_ORDERING, TrueTypeFont};

// ---- the CMap API ------------------------------------------------------------------------------------------------

fn create_stream(text: &str) -> CMap {
    CMapFactory::create(Some(CMapEncoding::Stream(text.as_bytes())), None, &Guard::unbounded()).expect("the CMap parses")
}

#[test]
fn identity_cmaps_are_built_in() {
    let guard = Guard::unbounded();
    let horizontal = CMapFactory::create(Some(CMapEncoding::Name("Identity-H")), None, &guard).unwrap();
    assert!(horizontal.is_identity_kind() && !horizontal.vertical);
    let vertical = CMapFactory::create(Some(CMapEncoding::Name("Identity-V")), None, &guard).unwrap();
    assert!(vertical.is_identity_kind() && vertical.vertical);
    assert_eq!(horizontal.lookup(0x1234), Some(CMapValue::Cid(0x1234)));
    assert_eq!(horizontal.lookup(0x1_0000), None);
    assert!(horizontal.contains(0xffff) && !horizontal.contains(0x1_0000));
    assert_eq!(horizontal.size(), 0x10000);
    assert_eq!(horizontal.read_char_code(&[0x12, 0x34], 0), (0x1234, 2));
    assert_eq!(horizontal.get_char_code_length(0x1234), 2);
    assert_eq!(horizontal.char_code_of(&CMapValue::Cid(77)), 77);
    assert_eq!(horizontal.char_code_of(&CMapValue::Cid(0x10000)), -1);
    assert_eq!(horizontal.get_map().len(), 0x10000);
}

#[test]
fn a_missing_or_unknown_encoding_is_an_error() {
    let guard = Guard::unbounded();
    assert!(CMapFactory::create(None, None, &guard).is_err());
    assert!(CMapFactory::create(Some(CMapEncoding::Name("NoSuchCMap")), None, &guard).is_err());
}

#[test]
fn use_cmap_extends_without_overriding() {
    let guard = Guard::unbounded();
    let cmap = CMapFactory::create(Some(CMapEncoding::Stream(b"1 begincidchar <0020> 7 endcidchar")), Some("UniJIS-UCS2-H"), &guard).unwrap();
    assert_eq!(cmap.lookup(0x20), Some(CMapValue::Cid(7)));
    assert!(cmap.lookup(0x21).is_some());
    assert_eq!(cmap.use_cmap.as_ref().map(|parent| parent.built_in), Some(true));
    assert!(!cmap.built_in);
    assert_eq!(cmap.num_codespace_ranges(), 2);
    // The parent's own entry is added after the child's: the child's place and value win.
    let first = &cmap.get_map()[0];
    assert_eq!(first, &(0x20, CMapValue::Cid(7)));
}

#[test]
fn a_range_past_the_limit_is_refused_and_the_rest_is_kept() {
    let mut cmap = CMap::new(false);
    assert!(cmap.map_cid_range(0, 0x00ff_ffff, 0).is_err());
    assert!(cmap.map_cid_range(10, 12, 100).is_ok());
    assert_eq!(cmap.lookup(11), Some(CMapValue::Cid(101)));
    assert_eq!(cmap.size(), 3);
    // An inverted range maps nothing and costs nothing.
    assert!(cmap.map_cid_range(9, 5, 0).is_ok());
    assert_eq!(cmap.size(), 3);
}

#[test]
fn bfrange_counts_up_the_last_unit_of_the_start_string() {
    let mut cmap = CMap::new(false);
    cmap.map_bf_range(0, 2, vec![0x00, 0xfe]).unwrap();
    assert_eq!(cmap.lookup(0), Some(CMapValue::Str(vec![0, 0xfe])));
    assert_eq!(cmap.lookup(1), Some(CMapValue::Str(vec![0, 0xff])));
    assert_eq!(cmap.lookup(2), Some(CMapValue::Str(vec![1, 0])));
    let mut cmap = CMap::new(false);
    cmap.map_bf_range_to_array(5, 9, vec![CMapValue::Cid(1), CMapValue::Str(vec![0x41]), CMapValue::Other]).unwrap();
    assert_eq!(cmap.size(), 3);
    assert_eq!(cmap.lookup(6), Some(CMapValue::Str(vec![0x41])));
    assert_eq!(cmap.char_code_of(&CMapValue::Other), -1);
}

#[test]
fn read_char_code_follows_the_codespace_ranges() {
    let cmap = create_stream("2 begincodespacerange <00> <7f> <8140> <fefe> endcodespacerange");
    assert_eq!(cmap.read_char_code(b"A", 0), (0x41, 1));
    assert_eq!(cmap.read_char_code(&[0x81, 0x40], 0), (0x8140, 2));
    // No range holds the code: the code is 0 and one byte is consumed.
    assert_eq!(cmap.read_char_code(&[0x80, 0x00], 0), (0, 1));
    // Past the end, the missing byte is 0.
    assert_eq!(cmap.read_char_code(&[0x81], 0), (0, 1));
    assert_eq!(cmap.get_char_code_length(0x8140), 2);
    assert_eq!(cmap.get_char_code_length(0x7f), 1);
    assert_eq!(cmap.get_char_code_length(0xffff_ffff), 1);
}

// ---- hand-made TrueType fonts ------------------------------------------------------------------------------------

fn push16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

/// A font file: the header, the directory and the tables, table offsets counted from the start of the whole file
/// (`base` is where this font starts in it).
fn build_font(version: &[u8; 4], tables: &[(&str, Vec<u8>)], base: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(version);
    push16(&mut out, tables.len() as u16);
    push16(&mut out, 0);
    push16(&mut out, 0);
    push16(&mut out, 0);
    let data_start = base + 12 + 16 * tables.len();
    let mut body: Vec<u8> = Vec::new();
    for (tag, data) in tables {
        assert_eq!(tag.len(), 4);
        out.extend_from_slice(tag.as_bytes());
        push32(&mut out, 0);
        push32(&mut out, (data_start + body.len()) as u32);
        push32(&mut out, data.len() as u32);
        body.extend_from_slice(data);
        while body.len() % 4 != 0 {
            body.push(0);
        }
    }
    out.extend_from_slice(&body);
    out
}

fn head_table(units_per_em: u16, y_min: i16, y_max: i16, index_to_loc_format: i16) -> Vec<u8> {
    let mut head = vec![0u8; 54];
    head[..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
    head[18..20].copy_from_slice(&units_per_em.to_be_bytes());
    head[38..40].copy_from_slice(&y_min.to_be_bytes());
    head[42..44].copy_from_slice(&y_max.to_be_bytes());
    head[50..52].copy_from_slice(&index_to_loc_format.to_be_bytes());
    head
}

fn hhea_table(ascent: i16, descent: i16, line_gap: i16) -> Vec<u8> {
    let mut hhea = vec![0u8; 36];
    hhea[..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&ascent.to_be_bytes());
    hhea[6..8].copy_from_slice(&descent.to_be_bytes());
    hhea[8..10].copy_from_slice(&line_gap.to_be_bytes());
    hhea
}

fn maxp_table(num_glyphs: u16) -> Vec<u8> {
    let mut maxp = vec![0u8; 32];
    maxp[..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&num_glyphs.to_be_bytes());
    maxp
}

/// Five glyphs: 0 and 2 simple, 1 empty, 3 a composite that contains itself, 4 a composite of glyph 0.
fn glyf_table() -> Vec<u8> {
    let simple: [u8; 20] = [
        0, 1, 0, 0, 0, 0, 0, 10, 0, 10, // header: one contour, the box
        0, 0, // end point of the contour
        0, 0,    // no instructions
        0x01, // flag: on curve, two bytes each for x and y
        0, 0, 0, 0, // the coordinates
        0, // padding
    ];
    let composite = |glyph: u16| {
        let mut bytes = vec![0xff, 0xff, 0, 0, 0, 0, 0, 10, 0, 10];
        push16(&mut bytes, 0); // flags: no more components, byte arguments
        push16(&mut bytes, glyph);
        bytes.extend_from_slice(&[0, 0]);
        bytes
    };
    let mut glyf = Vec::new();
    glyf.extend_from_slice(&simple);
    glyf.extend_from_slice(&simple);
    glyf.extend_from_slice(&composite(3));
    glyf.extend_from_slice(&composite(0));
    glyf
}

/// The offsets of the glyphs of [`glyf_table`]: glyph 1 has no bytes.
const GLYPH_OFFSETS: [u32; 6] = [0, 20, 20, 40, 56, 72];

fn loca_table(long: bool) -> Vec<u8> {
    let mut loca = Vec::new();
    for offset in GLYPH_OFFSETS {
        if long {
            push32(&mut loca, offset);
        } else {
            push16(&mut loca, (offset / 2) as u16);
        }
    }
    loca
}

/// A `cmap` table with the given encoding records `(platform, encoding, subtable)`.
fn cmap_table(records: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    push16(&mut out, 0);
    push16(&mut out, records.len() as u16);
    let mut offset = 4 + 8 * records.len();
    for (platform, encoding, subtable) in records {
        push16(&mut out, *platform);
        push16(&mut out, *encoding);
        push32(&mut out, offset as u32);
        offset += subtable.len();
    }
    for (_, _, subtable) in records {
        out.extend_from_slice(subtable);
    }
    out
}

fn format0(glyphs: &[(u8, u8)]) -> Vec<u8> {
    let mut out = Vec::new();
    push16(&mut out, 0);
    push16(&mut out, 262);
    push16(&mut out, 0);
    let mut array = [0u8; 256];
    for (code, glyph) in glyphs {
        array[usize::from(*code)] = *glyph;
    }
    out.extend_from_slice(&array);
    out
}

/// Two segments: 0x41 to 0x43 by an id delta to glyphs 1 to 3, and the closing 0xffff.
fn format4_delta() -> Vec<u8> {
    let mut out = Vec::new();
    push16(&mut out, 4);
    push16(&mut out, 32);
    push16(&mut out, 0);
    push16(&mut out, 4); // segCountX2
    push16(&mut out, 0);
    push16(&mut out, 0);
    push16(&mut out, 0);
    for end in [0x43, 0xffff] {
        push16(&mut out, end);
    }
    push16(&mut out, 0); // reservedPad
    for start in [0x41, 0xffff] {
        push16(&mut out, start);
    }
    push16(&mut out, (1u16).wrapping_sub(0x41)); // idDelta: 0x41 -> 1
    push16(&mut out, 1);
    push16(&mut out, 0); // idRangeOffset
    push16(&mut out, 0);
    out
}

/// One segment 0x30 to 0x32 whose glyphs come from the glyph id array.
fn format4_range_offset() -> Vec<u8> {
    let mut out = Vec::new();
    push16(&mut out, 4);
    push16(&mut out, 26);
    push16(&mut out, 0);
    push16(&mut out, 2);
    push16(&mut out, 0);
    push16(&mut out, 0);
    push16(&mut out, 0);
    push16(&mut out, 0x32); // end
    push16(&mut out, 0); // reservedPad
    push16(&mut out, 0x30); // start
    push16(&mut out, 0); // idDelta
    push16(&mut out, 2); // idRangeOffset: the array follows
    for glyph in [7, 8, 9] {
        push16(&mut out, glyph);
    }
    out
}

fn format6(first_code: u16, glyphs: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    push16(&mut out, 6);
    push16(&mut out, (10 + 2 * glyphs.len()) as u16);
    push16(&mut out, 0);
    push16(&mut out, first_code);
    push16(&mut out, glyphs.len() as u16);
    for glyph in glyphs {
        push16(&mut out, *glyph);
    }
    out
}

fn format12(groups: &[(u32, u32, u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    push16(&mut out, 12);
    push16(&mut out, 0);
    push32(&mut out, (16 + 12 * groups.len()) as u32);
    push32(&mut out, 0);
    push32(&mut out, groups.len() as u32);
    for (start, end, glyph) in groups {
        push32(&mut out, *start);
        push32(&mut out, *end);
        push32(&mut out, *glyph);
    }
    out
}

/// Format 2 with every key 0: one sub-header whose glyph index array is read for the codes 0 to 255.
fn format2(glyphs: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    push16(&mut out, 2);
    push16(&mut out, 0);
    push16(&mut out, 0);
    for _ in 0..256 {
        push16(&mut out, 0);
    }
    push16(&mut out, 0); // firstCode
    push16(&mut out, 256); // entryCount
    push16(&mut out, 0); // idDelta
    push16(&mut out, 2); // idRangeOffset: the array follows
    for code in 0..256 {
        push16(&mut out, glyphs.get(code).copied().unwrap_or(0));
    }
    out
}

fn post_table(version: u32, names: &[u16], custom: &[&str]) -> Vec<u8> {
    let mut post = vec![0u8; 32];
    post[..4].copy_from_slice(&version.to_be_bytes());
    if version == 0x0002_0000 {
        post.truncate(32);
        push16(&mut post, names.len() as u16);
        for index in names {
            push16(&mut post, *index);
        }
        for name in custom {
            post.push(name.len() as u8);
            post.extend_from_slice(name.as_bytes());
        }
    }
    post
}

/// The tables of a complete small font, with `cmap` replaced.
fn font_with_cmap(cmap: Vec<u8>) -> Vec<u8> {
    build_font(
        b"\0\x01\0\0",
        &[
            ("cmap", cmap),
            ("head", head_table(1000, -200, 900, 0)),
            ("hhea", hhea_table(800, -200, 0)),
            ("hmtx", vec![0; 4]),
            ("maxp", maxp_table(5)),
            ("loca", loca_table(false)),
            ("glyf", glyf_table()),
            ("post", post_table(0x0003_0000, &[], &[])),
        ],
        0,
    )
}

fn parse(bytes: &[u8]) -> TrueTypeFont {
    TrueTypeFont::parse(bytes, "Test").expect("the font parses")
}

fn pairs(mappings: &[CmapMapping]) -> Vec<(i64, i64)> {
    mappings.iter().map(|m| (m.char_code, m.glyph_id)).collect()
}

#[test]
fn the_table_directory_keeps_valid_tables_with_data() {
    let font = build_font(
        b"\0\x01\0\0",
        &[("head", head_table(1000, 0, 0, 0)), ("xxxx", vec![1, 2, 3, 4]), ("hhea", Vec::new()), ("maxp", maxp_table(5)), ("head", head_table(2048, 0, 0, 0))],
        0,
    );
    let font = parse(&font);
    assert_eq!(font.header_version(), "\0\x01\0\0");
    let tags: Vec<&str> = font.tables().iter().map(|t| t.tag.as_str()).collect();
    // The unknown tag and the empty table are dropped; the later head replaces the earlier one in its place.
    assert_eq!(tags, ["head", "maxp"]);
    assert_eq!(font.table_data("head").unwrap()[18..20], 2048u16.to_be_bytes());
    assert!(font.is_true_type());
}

#[test]
fn an_empty_or_garbage_file_has_no_tables() {
    for bytes in [&[][..], &[0u8; 3][..], &[0xffu8; 40][..], b"true"] {
        let font = parse(bytes);
        assert!(font.tables().is_empty());
        assert_eq!(font.read_cmap_table(false, false).unwrap().platform_id, -1);
        assert!(font.read_post_script_table(1).is_none());
        assert!(font.read_name_table().is_none());
        assert!(!font.validate_os2_table());
        assert!(font.glyph_info(None).is_err());
        assert!(font.metrics_override().is_err());
    }
}

#[test]
fn cmap_formats_0_4_6_12_and_2_read_their_mappings() {
    let cases: Vec<(Vec<u8>, Vec<(i64, i64)>, bool)> = vec![
        (format0(&[(0x41, 1), (0x42, 2), (0x20, 3)]), vec![(0x20, 3), (0x41, 1), (0x42, 2)], true),
        (format4_delta(), vec![(0x41, 1), (0x42, 2), (0x43, 3)], false),
        (format4_range_offset(), vec![(0x30, 7), (0x31, 8), (0x32, 9)], false),
        (format6(0x20, &[5, 6, 7]), vec![(0x20, 5), (0x21, 6), (0x22, 7)], false),
        (format12(&[(0x1f600, 0x1f602, 10), (0x41, 0x41, 4)]), vec![(0x41, 4), (0x1f600, 10), (0x1f601, 11), (0x1f602, 12)], false),
    ];
    for (subtable, expected, short) in cases {
        let font = parse(&font_with_cmap(cmap_table(&[(3, 1, subtable)])));
        let cmap = font.read_cmap_table(false, false).unwrap();
        assert_eq!((cmap.platform_id, cmap.encoding_id), (3, 1));
        assert_eq!(pairs(&cmap.mappings), expected);
        assert_eq!(cmap.has_short_cmap, short);
    }
    let font = parse(&font_with_cmap(cmap_table(&[(1, 0, format2(&[5, 6, 7, 8]))])));
    let cmap = font.read_cmap_table(false, false).unwrap();
    assert_eq!(cmap.mappings.len(), 256);
    assert_eq!(pairs(&cmap.mappings[..4]), [(0, 5), (1, 6), (2, 7), (3, 8)]);
}

#[test]
fn a_cmap_format_pdfjs_cannot_read_gives_no_mappings() {
    // Format 10 is not read by pdf.js 6.4.299 (it warns that the format is unsupported).
    let mut format10 = Vec::new();
    push16(&mut format10, 10);
    push16(&mut format10, 0);
    push32(&mut format10, 20);
    push32(&mut format10, 0);
    push32(&mut format10, 0x20);
    push32(&mut format10, 1);
    push16(&mut format10, 3);
    let font = parse(&font_with_cmap(cmap_table(&[(3, 1, format10)])));
    let cmap = font.read_cmap_table(false, false).unwrap();
    assert_eq!((cmap.platform_id, cmap.encoding_id), (-1, -1));
    assert!(cmap.mappings.is_empty());
}

#[test]
fn the_first_mapping_of_a_repeated_code_is_kept_and_the_result_is_sorted() {
    let font = parse(&font_with_cmap(cmap_table(&[(3, 1, format12(&[(0x50, 0x51, 5), (0x40, 0x41, 1), (0x41, 0x41, 99)]))])));
    let cmap = font.read_cmap_table(false, false).unwrap();
    assert_eq!(pairs(&cmap.mappings), [(0x40, 1), (0x41, 2), (0x50, 5), (0x51, 6)]);
}

#[test]
fn the_cmap_subtable_is_chosen_as_pdfjs_chooses() {
    let table = |encodings: &[(u16, u16)]| {
        let records: Vec<(u16, u16, Vec<u8>)> = encodings
            .iter()
            .map(|(platform, encoding)| {
                // Each subtable maps one code, so the chosen one shows in the mapping.
                let glyph = platform * 10 + encoding;
                (*platform, *encoding, format6(0x41, &[glyph]))
            })
            .collect();
        parse(&font_with_cmap(cmap_table(&records)))
    };
    let chosen = |font: &TrueTypeFont, symbolic: bool, has_encoding: bool| {
        let cmap = font.read_cmap_table(symbolic, has_encoding).unwrap();
        (cmap.platform_id, cmap.encoding_id, cmap.mappings[0].glyph_id)
    };
    // Unicode, Mac Roman and Windows Unicode: the Windows one is used only when the font has an encoding.
    let font = table(&[(0, 3), (1, 0), (3, 1)]);
    assert_eq!(chosen(&font, false, false), (1, 0, 10));
    assert_eq!(chosen(&font, false, true), (3, 1, 31));
    // Windows Unicode alone is used even without an encoding, and stops the search for a non-symbolic font.
    let font = table(&[(3, 1), (1, 0)]);
    assert_eq!(chosen(&font, false, false), (3, 1, 31));
    // A symbolic font takes (3, 0) when the records are sorted.
    let font = table(&[(1, 0), (3, 0), (3, 1)]);
    assert_eq!(chosen(&font, true, false), (3, 0, 30));
    // A record of the same platform and encoding as the chosen one is skipped.
    let font = table(&[(1, 0), (1, 0)]);
    assert_eq!(chosen(&font, false, false), (1, 0, 10));
    // Nothing usable: no mappings.
    let font = table(&[(2, 1)]);
    assert_eq!(font.read_cmap_table(false, false).unwrap().platform_id, -1);
    let no_cmap = build_font(b"\0\x01\0\0", &[("head", head_table(1000, 0, 0, 0))], 0);
    assert_eq!(parse(&no_cmap).read_cmap_table(false, false).unwrap().platform_id, -1);
}

#[test]
fn a_cmap_cut_short_reads_what_is_there() {
    let full = font_with_cmap(cmap_table(&[(3, 1, format6(0x20, &[5, 6, 7]))]));
    let font = parse(&full);
    let cmap_offset = font.table("cmap").unwrap().offset as usize;
    // The file ends inside the subtable: pdf.js's reads give -1 past the end, one glyph is read as -1.
    let cut = &full[..cmap_offset + 4 + 8 + 10 + 2];
    let font = parse(cut);
    let cmap = font.read_cmap_table(false, false).unwrap();
    assert_eq!(pairs(&cmap.mappings), [(0x20, 5), (0x21, -1), (0x22, -1)]);
    // The file ends before the subtable starts.
    let font = parse(&full[..cmap_offset + 4 + 8]);
    assert_eq!(font.read_cmap_table(false, false).unwrap().platform_id, -1);
}

#[test]
fn post_glyph_names() {
    let with_post = |post: Vec<u8>| parse(&build_font(b"\0\x01\0\0", &[("head", head_table(1000, 0, 0, 0)), ("post", post)], 0));
    let font = with_post(post_table(0x0001_0000, &[], &[]));
    let post = font.read_post_script_table(5).unwrap();
    assert!(post.valid);
    let names = post.glyph_names.unwrap();
    assert_eq!(names.len(), 258);
    assert_eq!(names[36].as_deref(), Some("A"));
    assert_eq!(MAC_STANDARD_GLYPH_ORDERING[36], "A");

    let font = with_post(post_table(0x0002_0000, &[0, 36, 258, 260], &["foo", "bar", "baz"]));
    let post = font.read_post_script_table(4).unwrap();
    assert!(post.valid);
    assert_eq!(post.glyph_names.unwrap(), [Some(".notdef".to_owned()), Some("A".to_owned()), Some("foo".to_owned()), Some("baz".to_owned())]);
    // A glyph count that is not maxp's makes the table invalid, with no names.
    let post = font.read_post_script_table(5).unwrap();
    assert!(!post.valid && post.glyph_names.is_none() && !post.unsupported_version);

    // A name index past the custom names is `undefined`.
    let font = with_post(post_table(0x0002_0000, &[259], &["foo"]));
    assert_eq!(font.read_post_script_table(1).unwrap().glyph_names.unwrap(), [None]);

    // An index of 32768 or more invalidates the table.
    let font = with_post(post_table(0x0002_0000, &[32768], &[]));
    assert!(!font.read_post_script_table(1).unwrap().valid);

    let font = with_post(post_table(0x0003_0000, &[], &[]));
    let post = font.read_post_script_table(5).unwrap();
    assert!(post.valid && post.glyph_names.is_none());

    let font = with_post(post_table(0x0004_0000, &[], &[]));
    let post = font.read_post_script_table(5).unwrap();
    assert!(!post.valid && post.unsupported_version);
}

#[test]
fn a_composite_keeps_its_other_components_when_one_closes_a_cycle() {
    let simple: [u8; 20] = [0, 1, 0, 0, 0, 0, 0, 10, 0, 10, 0, 0, 0, 0, 0x01, 0, 0, 0, 0, 0];
    let mut composite = vec![0xff, 0xff, 0, 0, 0, 0, 0, 10, 0, 10];
    push16(&mut composite, 0x20); // MORE_COMPONENTS, byte arguments: glyph 1 itself
    push16(&mut composite, 1);
    composite.extend_from_slice(&[0, 0]);
    push16(&mut composite, 0); // the last component: glyph 0
    push16(&mut composite, 0);
    composite.extend_from_slice(&[0, 0]);
    let mut glyf = simple.to_vec();
    glyf.extend_from_slice(&composite);
    let mut loca = Vec::new();
    for offset in [0u16, 10, 21] {
        push16(&mut loca, offset);
    }
    let font = build_font(
        b"\0\x01\0\0",
        &[("head", head_table(1000, 0, 0, 0)), ("hhea", hhea_table(0, 0, 0)), ("hmtx", vec![0; 4]), ("maxp", maxp_table(2)), ("loca", loca), ("glyf", glyf)],
        0,
    );
    let info = parse(&font).glyph_info(None).unwrap();
    assert_eq!(info.missing_glyphs.as_deref(), Some(&[false, false][..]));
}

#[test]
fn a_short_loca_table_is_read_with_zeros_after_its_end() {
    let mut loca = loca_table(false);
    loca.truncate(loca.len() - 2);
    let font = build_font(
        b"\0\x01\0\0",
        &[
            ("head", head_table(1000, 0, 0, 0)),
            ("hhea", hhea_table(0, 0, 0)),
            ("hmtx", vec![0; 4]),
            ("maxp", maxp_table(5)),
            ("loca", loca),
            ("glyf", glyf_table()),
        ],
        0,
    );
    let info = parse(&font).glyph_info(None).unwrap();
    assert_eq!(info.missing_glyphs.as_ref().map(Vec::len), Some(5));
}

/// A font with the given `maxp`, `head` and `loca`, and `skip` left out.
fn font_of(skip: &str, maxp: Vec<u8>, head: Vec<u8>, loca: Vec<u8>) -> TrueTypeFont {
    let all = [("head", head), ("hhea", hhea_table(0, 0, 0)), ("hmtx", vec![0; 4]), ("maxp", maxp), ("loca", loca), ("glyf", glyf_table())];
    let kept: Vec<(&str, Vec<u8>)> = all.into_iter().filter(|(tag, _)| *tag != skip).collect();
    parse(&build_font(b"\0\x01\0\0", &kept, 0))
}

fn glyph_error(font: &TrueTypeFont) -> String {
    font.glyph_info(None).unwrap_err().to_string()
}

#[test]
fn required_tables_and_versions_are_checked_in_pdfjs_order() {
    let head = || head_table(1000, 0, 0, 0);
    let loca = || loca_table(false);
    assert!(glyph_error(&font_of("loca", maxp_table(5), head(), loca())).contains("loca"));
    assert!(glyph_error(&font_of("maxp", maxp_table(5), head(), loca())).contains("maxp"));
    assert!(glyph_error(&font_of("head", maxp_table(5), head(), loca())).contains("head"));
    assert!(glyph_error(&font_of("hhea", maxp_table(5), head(), loca())).contains("hhea"));
    // An `hhea` without an `hmtx`: pdf.js's `sanitizeMetrics` throws reading the missing table.
    assert!(glyph_error(&font_of("hmtx", maxp_table(5), head(), loca())).contains("of null"));
    // A maxp of an unknown version is accepted by its length (6 or at least 32), refused otherwise.
    let mut odd = maxp_table(5);
    odd[..4].copy_from_slice(&0x0002_0000_u32.to_be_bytes());
    assert!(font_of("none", odd.clone(), head(), loca()).glyph_info(None).is_ok());
    odd.truncate(8);
    assert!(glyph_error(&font_of("none", odd.clone(), head(), loca())).contains("maxp"));
    odd.truncate(6);
    assert!(font_of("none", odd, head(), loca()).glyph_info(None).is_ok());
}

#[test]
fn opentype_fonts_with_cff_outlines_have_no_missing_glyph_table() {
    let font = build_font(
        b"OTTO",
        &[
            ("head", head_table(1000, 0, 0, 0)),
            ("hhea", hhea_table(0, 0, 0)),
            ("hmtx", vec![0; 4]),
            ("maxp", maxp_table(0)),
            ("CFF ", vec![1, 0, 4, 1, 0, 0, 0, 0]),
        ],
        0,
    );
    let font = parse(&font);
    assert!(!font.is_true_type());
    assert_eq!(font.header_version(), "OTTO");
    let info = font.glyph_info(Some(7)).unwrap();
    assert_eq!(info.num_glyphs, 7);
    assert!(info.missing_glyphs.is_none() && info.has_glyph(3));
}

#[test]
fn every_predefined_cmap_ships_its_data_under_its_own_unique_name() {
    assert_eq!(BUILT_IN_CMAPS.len(), 168);
    let names: BTreeSet<&str> = BUILT_IN_CMAPS.iter().map(|(name, _)| *name).collect();
    assert_eq!(names.len(), BUILT_IN_CMAPS.len(), "no name is listed twice");
    for (name, data) in BUILT_IN_CMAPS {
        assert!(!data.is_empty(), "{name} has data");
        assert_eq!(built_in_cmap_data(name), Some(*data), "{name}");
    }
    assert_eq!(built_in_cmap_data("No-Such-CMap"), None);
}

// ---- the fonts of the corpus PDFs --------------------------------------------------------------------------------

// ---- the recorded CMaps ------------------------------------------------------------------------------------------
