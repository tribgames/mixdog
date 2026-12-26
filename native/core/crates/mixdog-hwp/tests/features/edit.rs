use mixdog_hwp::FieldKind;
use mixdog_hwp::FormKind;
use mixdog_hwp::HangulFormat;
use mixdog_hwp::HwpEditor;
use mixdog_hwp::HwpError;
use mixdog_hwp::Replaced;

use crate::fixture::*;

/// Two click-here fields (the second of one name in a table), a named cell, and a cell holding a table.
fn form() -> String {
    let cells = [
        cell(0, 0, "주소"),
        Cell { name: "주소칸", ..cell(0, 1, "") },
        cell(1, 0, "연락처"),
        Cell { paragraphs: p(&field(2, "성명", "이름을 입력", "김철수")), ..cell(1, 1, "") },
        Cell { paragraphs: p(&table(1, 1, &[cell(0, 0, "안")])), ..cell(2, 0, "") },
        cell(2, 1, "끝"),
    ];
    p(&(header(&p(&t("2025년 신청서"))) + &t("신청인 ") + &field(1, "성명", "이름을 입력", "이름을 입력") + &t(" 귀하"))) + &p(&table(3, 2, &cells))
}

#[test]
fn fields_and_cells_are_listed_with_addresses_and_values() {
    for bytes in both(&form()) {
        let editor = HwpEditor::open(&bytes).unwrap();
        let fields = editor.fields().unwrap();
        let listed: Vec<_> = fields.iter().map(|f| (f.address.as_str(), f.value.as_str(), f.prompt.as_deref())).collect();
        assert_eq!(listed, [("field:성명", "", Some("이름을 입력")), ("field:주소칸", "", None), ("field:성명#2", "김철수", Some("이름을 입력"))]);
        let cells = editor.cells().unwrap();
        let listed: Vec<_> = cells.iter().map(|c| (c.address.as_str(), c.value.as_str(), c.locked.is_some())).collect();
        assert_eq!(
            listed,
            [
                ("t1r1c1", "주소", false),
                ("t1r1c2", "", false),
                ("t1r2c1", "연락처", false),
                ("t1r2c2", "김철수", true),
                ("t1r3c1", "", true),
                ("t2r1c1", "안", false),
                ("t1r3c2", "끝", false)
            ]
        );
    }
}

#[test]
fn a_field_says_what_it_is_made_of_and_the_form_controls_are_listed() {
    let editor = HwpEditor::open(&hwpx(&form())).unwrap();
    let kinds: Vec<_> = editor.fields().unwrap().into_iter().map(|field| field.kind).collect();
    assert_eq!(kinds, [FieldKind::ClickHere, FieldKind::Cell, FieldKind::ClickHere]);
    assert_eq!(editor.forms().unwrap(), []);
    let editor = HwpEditor::open(&hwpx(&controls())).unwrap();
    let listed: Vec<_> = editor.forms().unwrap().into_iter().map(|form| (form.name, form.kind, form.label, form.checked, form.value)).collect();
    assert_eq!(
        listed,
        [
            ("동의".to_owned(), FormKind::CheckBox, "동의함".to_owned(), true, String::new()),
            ("구분".to_owned(), FormKind::ComboBox, String::new(), false, "개인".to_owned()),
        ]
    );
}

#[test]
fn a_filled_form_reads_back_from_either_format() {
    for bytes in both(&form()) {
        for format in FORMATS {
            let mut editor = HwpEditor::open(&bytes).unwrap();
            editor.set_field("field:성명", "홍길동").unwrap();
            editor.set_field("field:성명#2", "이영희").unwrap();
            editor.set_field("field:주소칸", "서울시\n종로구").unwrap();
            editor.set_cell("t2r1c1", "속").unwrap();
            let saved = editor.save(format).unwrap();
            assert_eq!(saved.lost, [""; 0]);
            assert_eq!(read(&saved.bytes).text, "신청인 홍길동 귀하\n주소\t서울시\n종로구\t\n연락처\t이영희\t\n속\t\t끝\n\n--- header ---\n2025년 신청서");
            let reopened = HwpEditor::open(&saved.bytes).unwrap();
            assert_eq!(reopened.format(), format);
            let values: Vec<_> = reopened.fields().unwrap().into_iter().map(|field| field.value).collect();
            assert_eq!(values, ["홍길동", "서울시\n종로구", "이영희"]);
        }
    }
}

#[test]
fn an_emptied_field_can_be_filled_again() {
    for bytes in both(&form()) {
        let mut editor = HwpEditor::open(&bytes).unwrap();
        editor.set_field("field:성명#2", "").unwrap();
        let emptied = editor.save(HangulFormat::Hwpx).unwrap().bytes;
        let mut editor = HwpEditor::open(&emptied).unwrap();
        assert_eq!(editor.fields().unwrap()[2].value, "");
        editor.set_field("field:성명#2", "박민수").unwrap();
        assert!(read(&editor.save(HangulFormat::Hwp).unwrap().bytes).text.contains("연락처\t박민수\t"));
    }
}

#[test]
fn replacing_reaches_every_part_and_leaves_the_rest() {
    let body = p(&(header(&p(&t("2025년 1월"))) + &t("2025년 계획, 2025년") + &footnote(&p(&t("2025년 자료")))))
        + &p(&table(1, 2, &[cell(0, 0, "2025년"), cell(0, 1, "그대로")]))
        + &p(&text_box(&p(&t("상자 2025년"))))
        + &p(&(t("20") + &equation("x") + &t("25년")));
    for bytes in both(&body) {
        for format in FORMATS {
            let mut editor = HwpEditor::open(&bytes).unwrap();
            assert_eq!(editor.replace_text("2025년", "2026년도").unwrap(), Replaced { replaced: 6, skipped: 1 });
            assert_eq!(editor.replace_text("없는 말", "x").unwrap(), Replaced::default());
            let text = read(&editor.save(format).unwrap().bytes).text;
            assert_eq!(
                text,
                "2026년도 계획, 2026년도[note 1]\n2026년도\t그대로\t\n상자 2026년도\n20$x$25년\n\n--- notes ---\n[note 1] 2026년도 자료\n\n--- header ---\n2026년도 1월"
            );
        }
    }
}

/// The type, numbering and level of every heading in the header of a `.hwpx`, those a `default` holds for older programs left out.
fn headings(bytes: &[u8]) -> Vec<String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let header = std::io::read_to_string(zip.by_name("Contents/header.xml").unwrap()).unwrap();
    let shown = header.split("<hp:default>").enumerate().map(|(at, part)| if at == 0 { part } else { part.split_once("</hp:default>").unwrap().1 });
    shown.flat_map(|part| part.split("<hh:heading ").skip(1).map(|tag| tag.split("/>").next().unwrap().to_owned())).collect()
}

#[test]
fn every_style_keeps_its_heading_and_level_through_a_save() {
    let expected: Vec<_> = (0..10).map(|level| format!(r#"type="OUTLINE" idRef="0" level="{level}""#)).collect();
    // Hangul has written levels 8 to 10 under either namespace.
    for namespace in ["2016/paragraph", "2021/metatag"] {
        let shapes: String = expected
            .iter()
            .enumerate()
            .map(|(id, heading)| {
                let heading = format!("<hh:heading {heading}/>");
                let placed = if id < 7 {
                    heading
                } else {
                    format!(
                        r#"<hp:switch><hp:case hp:required-namespace="http://www.hancom.co.kr/hwpml/{namespace}">{heading}</hp:case><hp:default><hh:heading type="NONE" idRef="0" level="0"/></hp:default></hp:switch>"#
                    )
                };
                format!(r#"<hh:paraPr id="{id}">{placed}</hh:paraPr>"#)
            })
            .collect();
        let mut package = Package::new(&form());
        let header = package.part("Contents/header.xml");
        let text = String::from_utf8(std::mem::take(header)).unwrap();
        let (before, rest) = text.split_once(r#"<hh:paraProperties itemCnt="2">"#).unwrap();
        let after = rest.split_once("</hh:paraProperties>").unwrap().1;
        let before = before.replace("<hh:head ", r#"<hh:head xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" "#);
        *header = format!(r#"{before}<hh:paraProperties itemCnt="10">{shapes}</hh:paraProperties>{after}"#).into_bytes();
        let mut editor = HwpEditor::open(&package.build()).unwrap();
        editor.set_cell("t1r1c1", "바뀐 값").unwrap();
        assert_eq!(headings(&editor.save(HangulFormat::Hwpx).unwrap().bytes), expected, "{namespace}");
        let hwp = editor.save(HangulFormat::Hwp).unwrap().bytes;
        assert_eq!(headings(&HwpEditor::open(&hwp).unwrap().save(HangulFormat::Hwpx).unwrap().bytes), expected, "{namespace}, through a .hwp");
    }
}

#[test]
fn an_edit_that_cannot_be_made_changes_nothing() {
    let bytes = hwpx(&form());
    let mut editor = HwpEditor::open(&bytes).unwrap();
    let before = editor.read().unwrap();
    assert!(matches!(editor.set_field("field:없음", "x"), Err(HwpError::UnknownAddress { .. })));
    assert!(matches!(editor.set_cell("t9r1c1", "x"), Err(HwpError::UnknownAddress { .. })));
    assert!(matches!(editor.set_cell("t1r3c1", "x"), Err(HwpError::NotFillable { .. })));
    assert!(matches!(editor.set_cell("t1r1c1", "x\u{1}"), Err(HwpError::NotFillable { .. })));
    assert!(matches!(editor.replace_text("", "x"), Err(HwpError::EmptySearch)));
    assert_eq!(editor.read().unwrap(), before);
}
