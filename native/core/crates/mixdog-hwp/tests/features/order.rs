//! Objects keep their place among the characters. What an edited copy reads as is what the same document reads as when it
//! is written with the new text in the first place.

use mixdog_hwp::HangulFormat;
use mixdog_hwp::HwpEditor;
use mixdog_hwp::Replaced;

use crate::fixture::*;

const FORMATS: [HangulFormat; 2] = [HangulFormat::Hwp, HangulFormat::Hwpx];

fn objects() -> Vec<(&'static str, String)> {
    vec![
        ("equation", equation("x over 2")),
        ("footnote", footnote(&p(&t("주석")))),
        ("table", table(1, 2, &[cell(0, 0, "칸"), cell(0, 1, "둘째")])),
        ("picture", picture("그림")),
        ("text box", text_box(&p(&t("상자")))),
        ("two of them", equation("a") + &footnote(&p(&t("주")))),
    ]
}

/// The document in both formats, with the file its pictures show.
fn with_picture(body: &str) -> [Vec<u8>; 2] {
    let mut package = Package::new(body);
    let list = String::from_utf8(package.part("Contents/content.hpf").clone()).unwrap();
    let item = r#"<opf:item id="image1" href="BinData/image1.bmp" media-type="image/bmp" isEmbeded="1"/></opf:manifest>"#;
    *package.part("Contents/content.hpf") = list.replace("</opf:manifest>", item).into_bytes();
    package.parts.push(("BinData/image1.bmp".to_owned(), b"BM\x3a\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x01\0\0\0\x01\0\0\0\x01\0\x18\0".to_vec()));
    let hwpx = package.build();
    let hwp = HwpEditor::open(&hwpx).unwrap().save(HangulFormat::Hwp).unwrap().bytes;
    [hwpx, hwp]
}

/// Edits `before` in both formats, saves in both, and compares with `after`.
fn compare(name: &str, before: &str, after: &str, edit: impl Fn(&mut HwpEditor)) {
    for (bytes, wanted) in with_picture(before).iter().zip(with_picture(after)) {
        let wanted = read(&wanted);
        let mut editor = HwpEditor::open(bytes).unwrap();
        edit(&mut editor);
        let edited = editor.read().unwrap();
        assert_eq!((&edited.text, edited.read, edited.in_file), (&wanted.text, wanted.read, wanted.read), "{name}, unsaved");
        for format in FORMATS {
            let saved = editor.save(format).unwrap_or_else(|error| panic!("{name}, saved as {format:?}: {error}"));
            assert_eq!(read(&saved.bytes).text, wanted.text, "{name}, saved as {format:?}");
        }
    }
}

#[test]
fn replaced_text_stays_on_its_side_of_an_object() {
    for (name, object) in objects() {
        let line = |left: &str, right: &str| p(&(t(left) + &object + &t(right))) + &p(&t("끝"));
        for (find, with) in [("의", "에서의"), ("의 값", "값"), ("의 값", ""), ("값", "해답"), ("함수 ", "식"), ("수 ", ""), (" ", "  ")] {
            compare(
                &format!("{name}: {find:?} to {with:?}"),
                &line("함수 ", "의 값"),
                &line(&"함수 ".replace(find, with), &"의 값".replace(find, with)),
                |editor| {
                    assert!(editor.replace_text(find, with).unwrap().replaced > 0);
                },
            );
        }
    }
}

#[test]
fn a_character_between_two_objects_is_replaced_between_them() {
    for (name, object) in objects() {
        let line = |a: &str, b: &str| p(&(object.clone() + &t(a) + &object + &t(b) + &object));
        for with in ["", "다", "나라 말"] {
            compare(&format!("{name}: 가 to {with:?}"), &line("가", "나"), &line(with, "나"), |editor| {
                assert_eq!(editor.replace_text("가", with).unwrap(), Replaced { replaced: 1, skipped: 0 });
            });
            compare(&format!("{name}: 나 to {with:?}"), &line("가", "나"), &line("가", with), |editor| {
                assert_eq!(editor.replace_text("나", with).unwrap(), Replaced { replaced: 1, skipped: 0 });
            });
        }
    }
}

#[test]
fn a_field_between_objects_is_filled_emptied_and_filled_again_in_its_place() {
    for (name, object) in objects() {
        let line = |shown: &str| p(&(t("앞") + &object + &field(1, "성명", "이름을 입력", shown) + &object + &t("뒤")));
        let set = |value: &'static str| move |editor: &mut HwpEditor| editor.set_field("field:성명", value).unwrap();
        compare(&format!("{name}: filled"), &line("이름을 입력"), &line("홍길동"), set("홍길동"));
        compare(&format!("{name}: emptied"), &line("이름을 입력"), &line(""), set(""));
        compare(&format!("{name}: filled when empty"), &line(""), &line("홍길동"), set("홍길동"));
        compare(&format!("{name}: twice"), &line("이름"), &line("이영희"), |editor| {
            set("")(editor);
            set("이영희")(editor);
        });
    }
}

#[test]
fn fields_that_touch_are_each_filled_in_their_own_place() {
    let line = |a: &str, b: &str| p(&(field(1, "가", "첫째", a) + &field(2, "나", "둘째", b) + &equation("x") + &t("끝")));
    compare("the first", &line("", ""), &line("하나", ""), |editor| editor.set_field("field:가", "하나").unwrap());
    compare("the second", &line("", ""), &line("", "둘"), |editor| editor.set_field("field:나", "둘").unwrap());
    compare("both", &line("일", "이"), &line("하나", "둘"), |editor| {
        editor.set_field("field:나", "둘").unwrap();
        editor.set_field("field:가", "하나").unwrap();
    });
}

#[test]
fn an_object_in_a_cell_keeps_its_place_and_a_cell_beside_it_is_filled() {
    let form = |text: &str, value: &str| {
        let cells = [Cell { paragraphs: p(&(t("값 ") + &equation("y") + &t(text))), ..cell(0, 0, "") }, cell(0, 1, value)];
        p(&table(1, 2, &cells))
    };
    compare("cells", &form("의 합", ""), &form("들의 합", "셋\t넷"), |editor| {
        editor.replace_text("의", "들의").unwrap();
        editor.set_cell("t1r1c2", "셋\t넷").unwrap();
    });
}

#[test]
fn a_read_after_an_edit_is_judged_on_the_edited_document() {
    for bytes in both(&(p(&t("아주 긴 원래의 문장입니다")) + &p(&table(1, 1, &[cell(0, 0, "긴 칸 내용")])) + &p(&field(1, "성명", "이름", "김수한무"))))
    {
        let mut editor = HwpEditor::open(&bytes).unwrap();
        editor.replace_text("아주 긴 원래의 ", "").unwrap();
        editor.set_cell("t1r1c1", "칸").unwrap();
        editor.set_field("field:성명", "김").unwrap();
        let reading = editor.read().unwrap();
        assert_eq!((reading.unread.as_slice(), reading.read), (&[][..], reading.in_file));
        assert_eq!(reading.read.characters, 7);
    }
}
