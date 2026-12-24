//! Distribution documents (배포용 문서), written here from the published format: each section stands encrypted under
//! `ViewText` behind the record that holds its key, and `BodyText` holds a notice for older programs.

use std::io::Read;
use std::io::Write;

use aes::Aes128;
use aes::cipher::BlockEncrypt;
use aes::cipher::KeyInit;
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::write::ZlibEncoder;
use mixdog_hwp::HwpEditor;
use mixdog_hwp::HwpError;
use mixdog_hwp::Limits;
use mixdog_hwp::extract_hwp_text_from_buffer;
use mixdog_hwp::read;
use mixdog_hwp::try_extract_hwp_text_from_buffer;
use mixdog_ooxml_text::ExtractOptions;

use crate::fixture::*;

const FLAGS: u64 = 36;
const PASSWORD: u32 = 1 << 1;
const DISTRIBUTION: u32 = 1 << 2;
const DRM: u32 = 1 << 4;

const SECTION: &str = "/BodyText/Section0";
const VIEW: &str = "/ViewText/Section0";
const NOTICE: &str = "이 문서는 상위 버전의 배포용 문서입니다. 문서를 읽으려면 최신 버전의 한글 또는 한글 전용 뷰어가 필요합니다. (주의! 현재 상태에서 문서를 저장하는 경우 원래 문서의 내용이 사라집니다.)";

/// The 256 bytes that carry the key: a seed, then at a place the seed names the SHA-1 of the author's password as 40
/// UTF-16 digits, all of it under the runs of `rand()` bytes the seed starts.
fn key_data(seed: u32, digits: &[u8]) -> Vec<u8> {
    let mut data = vec![0u8; 256];
    let at = 4 + (seed & 0xf) as usize;
    data[at..at + digits.len()].copy_from_slice(digits);
    let mut state = seed;
    let mut rand = || {
        state = state.wrapping_mul(214_013).wrapping_add(2_531_011);
        state >> 16 & 0x7fff
    };
    let mut mask = Vec::new();
    while mask.len() < data.len() {
        let byte = rand() as u8;
        let times = (rand() & 0xf) as usize + 1;
        mask.extend(std::iter::repeat_n(byte, times));
    }
    for (byte, mask) in data.iter_mut().zip(mask) {
        *byte ^= mask;
    }
    data[..4].copy_from_slice(&seed.to_le_bytes());
    data
}

/// A compressed section as `ViewText` holds it.
fn encrypted(section: &[u8]) -> Vec<u8> {
    let digits: Vec<u8> = "DA39A3EE5E6B4B0D3255BFEF95601890AFD80709".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let cipher = Aes128::new_from_slice(&digits[..16]).unwrap();
    let mut out = (0x1cu32 | 256 << 20).to_le_bytes().to_vec();
    out.extend(key_data(0x1234_567b, &digits));
    for chunk in section.chunks(16) {
        let mut block = [0u8; 16];
        block[..chunk.len()].copy_from_slice(chunk);
        let mut block = block.into();
        cipher.encrypt_block(&mut block);
        out.extend_from_slice(&block);
    }
    out
}

/// An ordinary `.hwp` that holds only the notice. The editor saves none, so its letters replace others in a saved one.
fn notice() -> Vec<u8> {
    let filler = "가".repeat(NOTICE.encode_utf16().count());
    let bytes = hwp(&p(&t(&filler)));
    let mut section = Vec::new();
    DeflateDecoder::new(stream(&bytes, SECTION).as_slice()).read_to_end(&mut section).unwrap();
    let units = |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    let (filler, notice) = (units(&filler), units(NOTICE));
    let at = section.windows(filler.len()).position(|window| window == filler).unwrap();
    section[at..at + notice.len()].copy_from_slice(&notice);
    with_stream(&bytes, SECTION, &deflated(&section))
}

/// `text`, a `.hwp`, locked for distribution.
fn locked(text: &[u8]) -> Vec<u8> {
    let view = with_stream(text, VIEW, &encrypted(&stream(text, SECTION)));
    let noticed = with_stream(&view, SECTION, &stream(&notice(), SECTION));
    flagged(&noticed, DISTRIBUTION)
}

fn flagged(bytes: &[u8], flags: u32) -> Vec<u8> {
    with_header_word(bytes, FLAGS, header_word(bytes, FLAGS) | flags)
}

fn refusal(bytes: &[u8]) -> HwpError {
    read(bytes, &Limits::default()).unwrap_err()
}

fn deflated(data: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn a_distribution_document_reads_as_the_one_it_was_made_from() {
    let body = p(&(header(&p(&t("대외주의"))) + &t("하나 ") + &equation("1 over 2") + &t(" 둘") + &footnote(&p(&t("각주")))))
        + &p(&table(1, 2, &[cell(0, 0, "이름"), cell(0, 1, "값")]));
    let ordinary = hwp(&body);
    let bytes = locked(&ordinary);
    let expected = crate::fixture::read(&ordinary);
    let found = crate::fixture::read(&bytes);
    assert!(!expected.distribution_locked);
    assert!(found.distribution_locked);
    assert_eq!((&found.text, &found.unread, found.read, found.in_file), (&expected.text, &expected.unread, expected.read, expected.in_file));
    assert_eq!((found.read, found.in_file.equations), (found.in_file, 1));
    assert!(found.text.contains("대외주의") && found.text.contains("[note 1] 각주"), "{}", found.text);
}

#[test]
fn the_line_that_says_it_is_locked_stands_above_the_text_and_outlives_a_cut() {
    let bytes = locked(&hwp(&p(&t(&"본문 ".repeat(200)))));
    let shown = extract_hwp_text_from_buffer(&bytes, &ExtractOptions::default());
    let (line, text) = shown.split_once("\n\n").unwrap();
    assert!(line.contains("배포용 문서") && line.contains("only be read"), "{line}");
    assert!(text.starts_with("본문 본문") && !shown.contains("상위 버전"), "{text}");
    let limits = Limits { max_output_bytes: 100, max_part_bytes: 0, max_container_bytes: 0 };
    assert!(try_extract_hwp_text_from_buffer(&bytes, &limits).unwrap().starts_with(line));
}

#[test]
fn a_distribution_document_is_never_opened_for_editing() {
    let bytes = locked(&hwp(&p(&t("본문"))));
    assert!(matches!(HwpEditor::open(&bytes), Err(HwpError::DistributionLocked)));
    let mut package = Package::new(&p(&t("본문")));
    let hpf = String::from_utf8(package.part("Contents/content.hpf").clone()).unwrap();
    *package.part("Contents/content.hpf") = hpf.replace(r#"version="""#, r#"version="" hpf:distribution="1""#).into_bytes();
    assert!(crate::fixture::read(&package.build()).distribution_locked);
    assert!(matches!(HwpEditor::open(&package.build()), Err(HwpError::DistributionLocked)));
}

#[test]
fn the_notice_for_older_programs_is_never_the_text() {
    let notice = notice();
    let real = hwp(&p(&t("본문")));
    let section = stream(&real, SECTION);
    let no_key = with_stream(&notice, VIEW, &section);
    let mut wrong_key = encrypted(&section);
    wrong_key[24] ^= 0xff;
    let wrong_key = with_stream(&notice, VIEW, &wrong_key);
    for (name, bytes) in [
        ("no ViewText", flagged(&notice, DISTRIBUTION)),
        ("no key", flagged(&no_key, DISTRIBUTION)),
        ("another key", flagged(&wrong_key, DISTRIBUTION)),
        ("only the notice inside", locked(&notice)),
        ("the notice in an unmarked file", notice.clone()),
    ] {
        assert!(matches!(refusal(&bytes), HwpError::DistributionUnreadable { .. }), "{name}");
        assert!(matches!(HwpEditor::open(&bytes), Err(HwpError::DistributionLocked)), "{name}");
        let shown = extract_hwp_text_from_buffer(&bytes, &ExtractOptions::default());
        assert!(shown.starts_with("Error: ") && !shown.contains("상위 버전"), "{name}: {shown}");
        assert_eq!(try_extract_hwp_text_from_buffer(&bytes, &Limits::default()), None, "{name}");
    }
    let about = format!("{NOTICE} {}", "이 문구를 설명하는 글이다. ".repeat(20));
    assert!(crate::fixture::read(&hwp(&p(&t(&about)))).text.starts_with("이 문서는"));
}

#[test]
fn a_password_or_drm_stays_refused_on_a_distribution_document() {
    let bytes = locked(&hwp(&p(&t("본문"))));
    assert_eq!(refusal(&flagged(&bytes, PASSWORD)), HwpError::PasswordProtected);
    assert_eq!(refusal(&flagged(&bytes, DRM)), HwpError::RightsManaged);
}

#[test]
fn every_form_of_a_section_is_held_to_the_cap() {
    let ordinary = hwp(&p(&t("본문")));
    let bomb = vec![0u8; 33 * 1024 * 1024];
    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::best());
    zlib.write_all(&bomb).unwrap();
    for (name, bytes) in [
        ("encrypted", flagged(&with_stream(&ordinary, VIEW, &encrypted(&deflated(&bomb))), DISTRIBUTION)),
        ("a second form", with_stream(&ordinary, VIEW, &deflated(&bomb))),
        ("zlib", with_stream(&ordinary, SECTION, &zlib.finish().unwrap())),
    ] {
        assert!(matches!(refusal(&bytes), HwpError::TooComplex { .. }), "{name}");
    }
}
