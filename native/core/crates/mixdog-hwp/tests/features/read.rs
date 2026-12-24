use mixdog_hwp::Unread;
use mixdog_hwp::UnreadKind;
use mixdog_hwp::extract_hwp_text_from_buffer;
use mixdog_ooxml_text::ExtractOptions;

use crate::fixture::*;

#[test]
fn text_keeps_document_order_with_equations_and_notes_in_their_sentence() {
    let body = [
        p(&(header(&p(&t("대외주의"))) + &footer(&p(&t("한국 부서"))) + &t("첫 문단"))),
        p(&(t("함수 ") + &equation("{1} over {3}") + &t("의 값") + &footnote(&p(&t("출처는 통계청"))) + &t("은?") + &endnote(&p(&t("미주 글"))))),
        p(&(t("앞") + &text_box(&(p(&t("글상자 하나")) + &p(&t("글상자 둘")))) + &t("뒤"))),
    ]
    .concat();
    for bytes in both(&body) {
        let reading = read(&bytes);
        assert_eq!(
            reading.text,
            "첫 문단\n함수 $\\frac{1}{3}$의 값[note 1]은?[note 2]\n앞\n글상자 하나\n글상자 둘\n뒤\n\n--- notes ---\n[note 1] 출처는 통계청\n[note 2] 미주 글\n\n--- header ---\n대외주의\n\n--- footer ---\n한국 부서"
        );
        assert_eq!(reading.unread, []);
        assert_eq!(reading.read, reading.in_file);
        assert_eq!(reading.read.equations, 1);
    }
}

#[test]
fn a_table_gives_a_line_per_row_with_merged_and_nested_cells_once() {
    let nested = table(1, 2, &[cell(0, 0, "안1"), cell(0, 1, "안2")]);
    let cells = [
        Cell { span: (2, 1), ..cell(0, 0, "구분") },
        Cell { span: (1, 2), ..cell(0, 1, "가로 병합") },
        cell(1, 1, "값"),
        Cell { paragraphs: p(&t("바깥")) + &p(&nested), ..cell(1, 2, "") },
    ];
    for bytes in both(&p(&table(2, 3, &cells))) {
        let reading = read(&bytes);
        assert_eq!(reading.text, "구분\t가로 병합\t\n\t값\t바깥\n안1\t안2");
        assert_eq!(reading.read, reading.in_file);
    }
}

#[test]
fn what_is_not_text_is_named_and_counted() {
    let numbered = p(&t("번호 문단")).replace(r#"paraPrIDRef="0""#, r#"paraPrIDRef="1""#);
    let body = p(&picture("그림입니다.\n원본 그림의 이름: 배치도.png")) + &p(&(t("식 ") + &equation("LONGDIV{3}{12}{36}"))) + &p(&text_box(&p(""))) + &numbered;
    let reading = read(&hwpx(&body));
    assert_eq!(reading.text, "[image: 배치도.png]\n식 [equation script: LONGDIV{3}{12}{36}]\n\n번호 문단");
    let one = |kind| Unread { kind, count: 1 };
    assert_eq!(reading.unread, [one(UnreadKind::Image), one(UnreadKind::Drawing), one(UnreadKind::Equation), one(UnreadKind::ParagraphNumber)]);
}

#[test]
fn a_section_the_engine_does_not_load_is_counted_as_missing() {
    let mut package = Package::new(&p(&t("본문")));
    let lost = String::from_utf8(package.part("Contents/section0.xml").clone()).unwrap().replace("본문", "잃어버린 구역");
    let lost = lost.replace("</hs:sec>", &(p(&equation("x")) + "</hs:sec>"));
    package.parts.push(("Contents/section9.xml".to_owned(), lost.into_bytes()));
    let reading = read(&package.build());
    assert_eq!(reading.text, "본문");
    assert_eq!(reading.unread, [Unread { kind: UnreadKind::MissingCharacters, count: 6 }, Unread { kind: UnreadKind::MissingEquations, count: 1 }]);
}

#[test]
fn the_output_cap_cuts_the_text_and_never_the_note_of_what_is_missing() {
    let bytes = hwpx(&(p(&picture("")) + &p(&t(&"가".repeat(200)))));
    let text = extract_hwp_text_from_buffer(&bytes, &ExtractOptions { max_output_bytes: 100 });
    assert!(text.starts_with("[image]\n가가"));
    assert!(text.ends_with("... [office text truncated at 100 bytes]\n\n--- not in this text ---\n1 image"), "{text}");
}

#[test]
fn a_document_without_text_says_so() {
    assert_eq!(read(&hwpx(&p(""))).text, "(no text content in document)");
}
