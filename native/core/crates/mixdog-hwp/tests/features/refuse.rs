use mixdog_hwp::HwpEditor;
use mixdog_hwp::HwpError;
use mixdog_hwp::Limits;
use mixdog_hwp::extract_hwp_text_from_buffer;
use mixdog_hwp::read;
use mixdog_hwp::try_extract_hwp_text_from_buffer;
use mixdog_ooxml_text::ExtractOptions;

use crate::fixture::*;

const VERSION: u64 = 32;
const FLAGS: u64 = 36;

fn refusal(bytes: &[u8]) -> HwpError {
    read(bytes, &Limits::default()).unwrap_err()
}

#[test]
fn a_locked_hwp_says_which_lock() {
    let bytes = hwp(&p(&t("비밀")));
    let flags = header_word(&bytes, FLAGS);
    let locked = |bit: u32| refusal(&with_header_word(&bytes, FLAGS, flags | bit));
    assert_eq!(locked(1 << 1), HwpError::PasswordProtected);
    assert_eq!(locked(1 << 4), HwpError::RightsManaged);
}

#[test]
fn a_locked_hwpx_says_which_lock() {
    let mut package = Package::new(&p(&t("비밀")));
    *package.part("META-INF/manifest.xml") = b"<odf:manifest><odf:encryption-data/></odf:manifest>".to_vec();
    assert_eq!(refusal(&package.build()), HwpError::PasswordProtected);
    let hpf = String::from_utf8(package.part("Contents/content.hpf").clone()).unwrap();
    *package.part("Contents/content.hpf") = hpf.replace(r#"version="""#, r#"version="" hpf:distribution="1""#).into_bytes();
    assert!(matches!(refusal(&package.build()), HwpError::DistributionUnreadable { .. }));
    assert!(matches!(HwpEditor::open(&package.build()), Err(HwpError::DistributionLocked)));
}

#[test]
fn an_old_or_foreign_file_is_named() {
    assert_eq!(refusal(b"HWP Document File V3.00 \x1a\x01\x02\x03\x04\x05"), HwpError::UnsupportedVersion { version: "3.00".into() });
    let bytes = with_header_word(&hwp(&p(&t("글"))), VERSION, 0x0600_0000);
    assert_eq!(refusal(&bytes), HwpError::UnsupportedVersion { version: "6.0.0.0".into() });
    assert_eq!(refusal(b"just text"), HwpError::NotHangul);
    assert_eq!(refusal(b""), HwpError::NotHangul);
}

#[test]
fn a_damaged_file_is_an_error_or_a_counted_loss_and_never_a_panic() {
    let body = p(&t("하나 둘 셋")) + &p(&table(1, 1, &[cell(0, 0, "칸")]));
    for bytes in both(&body) {
        for cut in [bytes.len() / 4, bytes.len() / 2, bytes.len() - 1] {
            let _ = read(&bytes[..cut], &Limits::default());
        }
        let whole = crate::fixture::read(&bytes);
        for at in (0..bytes.len()).step_by(bytes.len() / 150 + 1) {
            let mut broken = bytes.clone();
            broken[at] ^= 0xff;
            match read(&broken, &Limits::default()) {
                Err(HwpError::Engine { detail }) => panic!("byte {at}: {detail}"),
                Err(_) => {}
                Ok(reading) => assert!(reading.read.characters <= whole.read.characters + 64),
            }
        }
    }
}

#[test]
fn a_part_that_inflates_past_the_cap_is_refused() {
    let mut package = Package::new(&p(&t("글")));
    package.parts.push(("Contents/section1.xml".to_owned(), vec![b' '; 33 * 1024 * 1024]));
    let bytes = package.build();
    assert!(bytes.len() < 1024 * 1024);
    assert!(matches!(refusal(&bytes), HwpError::TooComplex { .. }));
    let small = hwpx(&p(&t(&"글".repeat(1000))));
    let limits = Limits { max_output_bytes: 100, max_part_bytes: 1024, max_container_bytes: 0 };
    assert_eq!(try_extract_hwp_text_from_buffer(&small, &limits), None);
}

#[test]
fn a_picture_past_the_part_cap_does_not_keep_the_text_back() {
    let mut package = Package::new(&p(&t("글")));
    package.parts.push(("BinData/image1.bmp".to_owned(), vec![0; 33 * 1024 * 1024]));
    assert_eq!(crate::fixture::read(&package.build()).text, "글");
}

#[test]
fn tables_nested_past_any_real_depth_do_not_stop_the_reader() {
    let mut inner = p(&t("바닥"));
    for _ in 0..200 {
        inner = p(&table(1, 1, &[Cell { paragraphs: inner, ..cell(0, 0, "") }]));
    }
    match read(&hwpx(&inner), &Limits::default()) {
        Ok(reading) => assert!(reading.text.contains("바닥") || !reading.unread.is_empty()),
        Err(error) => assert!(!matches!(error, HwpError::Engine { .. }), "{error}"),
    }
}

#[test]
fn cells_that_claim_more_places_than_any_table_has_are_refused() {
    let cells: Vec<_> = (0..200).map(|row| Cell { span: (60000, 60000), ..cell(row, 0, "칸") }).collect();
    let body = p(&table(200, 1, &cells));
    assert!(matches!(refusal(&hwpx(&body)), HwpError::TooComplex { .. }));
}

#[test]
fn a_table_that_claims_a_huge_grid_is_read_by_its_cells() {
    let huge = table(1, 1, &[cell(0, 0, "칸")]).replace(r#"rowCnt="1" colCnt="1""#, r#"rowCnt="65535" colCnt="65535""#);
    assert_eq!(crate::fixture::read(&hwpx(&p(&huge))).text, "칸");
}

#[test]
fn a_refusal_is_the_line_the_read_tool_shows() {
    let options = ExtractOptions::default();
    assert_eq!(extract_hwp_text_from_buffer(b"nothing", &options), "Error: this file is not a Hangul document (.hwp or .hwpx)");
}
