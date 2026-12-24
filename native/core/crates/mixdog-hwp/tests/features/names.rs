//! Whatever name the engine opens a stream or part by is held to the caps and counted.

use std::io::Cursor;
use std::io::Read;
use std::io::Write;

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use mixdog_hwp::HangulFormat;
use mixdog_hwp::HwpEditor;
use mixdog_hwp::HwpError;
use mixdog_hwp::Limits;

use crate::fixture::*;

const SECTION: &str = "/BodyText/Section0";
const BOMB_BYTES: usize = 33 * 1024 * 1024;

fn refusal(bytes: &[u8]) -> HwpError {
    mixdog_hwp::read(bytes, &Limits::default()).unwrap_err()
}

fn deflated(data: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn inflated(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    DeflateDecoder::new(data).read_to_end(&mut out).unwrap();
    out
}

/// `bytes`, a `.hwp`, with its only section holding `data` under the name `path`.
fn section_at(bytes: &[u8], path: &str, data: &[u8]) -> Vec<u8> {
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes.to_vec())).unwrap();
    file.remove_storage_all("/BodyText").unwrap();
    file.create_storage_all(std::path::Path::new(path).parent().unwrap()).unwrap();
    file.create_stream(path).unwrap().write_all(data).unwrap();
    file.flush().unwrap();
    file.into_inner().into_inner()
}

/// A package whose section and page background stand at `section` and `page`.
fn package(section: &str, page: &str) -> Package {
    let mut package = Package::new(&p(&(t("본문") + &equation("x"))));
    let list = String::from_utf8(package.part("Contents/content.hpf").clone()).unwrap();
    let item = format!(r#"<opf:item id="masterpage0" href="{page}" media-type="application/xml"/><opf:item id="section0""#);
    let list = list.replace("Contents/section0.xml", section).replace(r#"<opf:item id="section0""#, &item);
    *package.part("Contents/content.hpf") = list.into_bytes();
    package.parts.iter_mut().find(|(name, _)| name == "Contents/section0.xml").unwrap().0 = section.to_owned();
    let page_text = format!(
        r#"<masterPage xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" id="masterpage0" type="BOTH" pageNumber="0" pageDuplicate="0" pageFront="0">{}</masterPage>"#,
        sub_list(&p(&t("바탕")))
    );
    package.parts.push((page.to_owned(), page_text.into_bytes()));
    package
}

#[test]
fn a_section_stream_is_counted_and_capped_under_every_name_the_engine_opens() {
    let ordinary = hwp(&p(&(t("본문") + &equation("x"))));
    let expected = read(&ordinary);
    let section = stream(&ordinary, SECTION);
    let bomb = deflated(&vec![0; BOMB_BYTES]);
    for name in ["/bodytext/SECTION0", "/Section0", "/section0", "/VIEWTEXT/section0"] {
        assert_eq!(read(&section_at(&ordinary, name, &section)), expected, "{name}");
        let mut big = inflated(&section);
        big.resize(BOMB_BYTES, 0);
        assert!(matches!(refusal(&section_at(&ordinary, name, &deflated(&big))), HwpError::TooComplex { .. }), "{name}");
    }
    assert!(matches!(refusal(&with_stream(&ordinary, "/docinfo", &bomb)), HwpError::TooComplex { .. }));
}

#[test]
fn a_section_no_name_leads_to_is_refused() {
    let ordinary = hwp(&p(&t("본문")));
    let section = stream(&ordinary, SECTION);
    for name in ["/BodyText/Section2", "/viewtext/Section7", "/BodyText/Part"] {
        assert!(matches!(refusal(&with_stream(&ordinary, name, &section)), HwpError::Damaged { .. }), "{name}");
    }
}

#[test]
fn a_part_is_counted_and_capped_wherever_the_package_lists_it() {
    let expected = read(&package("Contents/section0.xml", "Contents/masterpage0.xml").build());
    assert!(expected.text.contains("본문$x$") && expected.text.contains("바탕"), "{}", expected.text);
    assert_eq!((expected.read, expected.in_file.equations), (expected.in_file, 1));
    for (section, page) in
        [("Body/section0.xml", "Other/masterpage0.xml"), ("BinData/section0.xml", "BinData/masterpage0.xml"), ("section0.txt", "masterpage0")]
    {
        assert_eq!(read(&package(section, page).build()), expected, "{section}");
        for part in [section, page] {
            let mut package = package(section, page);
            package.part(part).resize(BOMB_BYTES, b' ');
            assert!(matches!(refusal(&package.build()), HwpError::TooComplex { .. }), "{part}");
        }
    }
    let mut missing = package("Body/section0.xml", "masterpage0");
    missing.parts.retain(|(name, _)| name != "Body/section0.xml");
    assert!(matches!(refusal(&missing.build()), HwpError::Damaged { .. }));
}

#[test]
fn a_broken_letter_does_not_hide_what_follows_it() {
    let mut package = Package::new(&p(&(t("@본문") + &"<hp:ctrl/>".repeat(300_001))));
    let part = package.part("Contents/section0.xml");
    let at = part.iter().position(|&byte| byte == b'@').unwrap();
    part[at] = 0xff;
    assert!(matches!(refusal(&package.build()), HwpError::TooComplex { .. }));
}

#[test]
fn a_refused_fill_leaves_the_section_as_the_file_has_it() {
    let bytes = hwp(&p(&table(1, 2, &[Cell { paragraphs: p(&equation("x")), ..cell(0, 0, "") }, cell(0, 1, "칸")])));
    // A record the engine does not write by itself shows whether the section was written anew.
    let mut section = inflated(&stream(&bytes, SECTION));
    section.extend((0x3ffu32 | 4 << 20).to_le_bytes());
    section.extend(*b"kept");
    let bytes = with_stream(&bytes, SECTION, &deflated(&section));
    let kept = |editor: &HwpEditor| inflated(&stream(&editor.save(HangulFormat::Hwp).unwrap().bytes, SECTION)) == section;
    let mut editor = HwpEditor::open(&bytes).unwrap();
    assert!(kept(&editor));
    let before = editor.read().unwrap();
    assert!(matches!(editor.set_cell("t1r1c1", "값"), Err(HwpError::NotFillable { .. })));
    assert_eq!(editor.replace_text("없는 말", "값").unwrap().replaced, 0);
    assert!(kept(&editor));
    assert_eq!(editor.read().unwrap(), before);
    editor.set_cell("t1r1c2", "값").unwrap();
    assert!(!kept(&editor));
}
