//! Hangul documents through the Office tool: a form filled and saved in both formats, and each thing the tool refuses.

use mixdog_fsio::Unlaned;
use mixdog_hwp::{HangulFormat, HwpEditor};
use serde_json::{Value, json};

use crate::hwp_fixture::{Cell, Package, cell, controls, field, header_word, hwp, hwpx, p, read, t, table, with_header_word};
use crate::support::Harness;

/// The place of the flags in a `.hwp`'s file header.
const FLAGS: u64 = 36;

/// A heading, a click-here field in a sentence, and a table with a named cell.
fn form() -> String {
    let cells = [cell(0, 0, "주소"), Cell { name: "주소칸", ..cell(0, 1, "") }, cell(1, 0, "연락처"), cell(1, 1, ""), cell(2, 0, "비고"), cell(2, 1, "그대로")];
    p(&t("2025년 신청서")) + &p(&(t("신청인 ") + &field(1, "성명", "이름을 입력", "이름을 입력") + &t(" 귀하"))) + &p(&table(3, 2, &cells))
}

fn office_with(name: &str, bytes: &[u8]) -> Harness {
    let office = Harness::new();
    mixdog_fsio::write(&Unlaned, office.docs.join(name), bytes).unwrap();
    office
}

fn bytes_of(office: &Harness, name: &str) -> Vec<u8> {
    mixdog_fsio::read(&Unlaned, office.docs.join(name)).unwrap()
}

fn open(office: &Harness, name: &str) -> Value {
    let opened = office.call(json!({ "action": "open", "path": name }));
    assert!(opened["session"].is_string(), "{opened}");
    opened
}

fn batch(office: &Harness, opened: &Value, operations: Value) -> Value {
    office.call(json!({ "action": "batch", "session": opened["session"], "operations": operations }))
}

#[track_caller]
fn assert_refused(answer: &Value, says: &str) {
    let error = answer["error"].as_str().unwrap_or_else(|| panic!("not refused: {answer}"));
    assert!(error.contains(says), "{error}");
}

#[test]
fn a_form_is_listed_filled_and_saved_in_both_formats_with_nothing_else_changed() {
    for (name, bytes) in [("form.hwpx", hwpx(&form())), ("form.hwp", hwp(&form()))] {
        let office = office_with(name, &bytes);
        let opened = open(&office, name);
        assert_eq!((&opened["mode"], &opened["backend"]), (&json!("portable"), &json!("mixdog-hwp")), "{opened}");
        let read_first = office.call(json!({ "action": "snapshot", "session": opened["session"] }));
        let document = &read_first["document"];
        assert_eq!(
            document["fields"],
            json!([
                { "field": "field:성명", "kind": "click-here", "value": "", "prompt": "이름을 입력" },
                { "field": "field:주소칸", "kind": "table-cell", "value": "" },
            ]),
            "{read_first}"
        );
        assert_eq!(
            document["tables"],
            json!([{ "table": "t1", "cells": { "t1r1c1": "주소", "t1r1c2": "", "t1r2c1": "연락처", "t1r2c2": "", "t1r3c1": "비고", "t1r3c2": "그대로" } }])
        );
        let filled = batch(
            &office,
            &opened,
            json!([
                { "op": "set_field", "field": "성명", "text": "홍길동" },
                { "op": "set_table_cell", "table": 1, "row": 2, "col": 2, "text": "02-123-4567" },
                { "op": "replace_text", "find": "2025년", "replace": "2026년" },
            ]),
        );
        assert_eq!(filled["ok"], true, "{filled}");
        assert_eq!(bytes_of(&office, name), bytes, "the original is untouched");
        for copy in ["copy.hwp", "copy.hwpx"] {
            let saved = office.call(json!({ "action": "save", "session": opened["session"], "output": copy }));
            assert!(saved["output"].as_str().is_some_and(|output| output.ends_with(copy)), "{saved}");
            let bytes = bytes_of(&office, copy);
            assert_eq!(Some(HwpEditor::open(&bytes).unwrap().format()), HangulFormat::of_name(copy));
            let expected =
                read(&hwpx(&form())).text.replace("2025년", "2026년").replace("이름을 입력", "홍길동").replace("연락처\t\t", "연락처\t02-123-4567\t");
            assert_eq!(read(&bytes).text, expected);
            let again = open(&office, copy);
            let cell = office.call(json!({ "action": "get", "session": again["session"], "target": "t1r2c2" }));
            assert_eq!(cell["element"]["value"], "02-123-4567", "{cell}");
        }
    }
}

#[test]
fn a_save_onto_the_original_and_a_finalize_end_with_the_edited_document() {
    let office = office_with("form.hwpx", &hwpx(&form()));
    let opened = open(&office, "form.hwpx");
    batch(&office, &opened, json!([{ "op": "set_field", "field": "field:주소칸", "text": "서울시\n종로구" }]));
    let saved = office.call(json!({ "action": "save", "session": opened["session"], "output": "form.hwpx" }));
    assert_eq!(saved["ok"], true, "{saved}");
    assert!(read(&bytes_of(&office, "form.hwpx")).text.contains("서울시\n종로구"));
    let issues = office.call(json!({ "action": "issues", "session": opened["session"] }));
    assert_eq!((&issues["issues"][0]["code"], &issues["issues"][0]["path"]), (&json!("unfilled_field"), &json!("field:성명")), "{issues}");
    let validated = office.call(json!({ "action": "validate", "session": opened["session"] }));
    assert_eq!((&validated["ok"], &validated["validation"]), (&json!(true), &json!("hangul-document-opens")), "{validated}");
    let finished = office.call(json!({ "action": "finalize", "session": opened["session"] }));
    assert_eq!((&finished["finalized"], &finished["closed"]), (&json!(true), &json!(true)), "{finished}");
}

#[test]
fn a_rolled_back_transaction_takes_the_edits_back() {
    let office = office_with("form.hwpx", &hwpx(&form()));
    let opened = open(&office, "form.hwpx");
    let session = &opened["session"];
    let begun = office.call(json!({ "action": "begin", "session": session }));
    assert_eq!(begun["ok"], true, "{begun}");
    batch(&office, &opened, json!([{ "op": "set_table_cell", "cell": "t1r2c2", "text": "바뀐 값" }]));
    let diff = office.call(json!({ "action": "diff", "session": session }));
    assert!(diff.to_string().contains("t1r2c2"), "{diff}");
    office.call(json!({ "action": "rollback", "session": session }));
    let cell = office.call(json!({ "action": "get", "session": session, "target": "t1r2c2" }));
    assert_eq!(cell["element"]["value"], "", "{cell}");
}

#[test]
fn a_batch_that_fails_midway_or_changes_nothing_leaves_the_document() {
    let office = office_with("form.hwpx", &hwpx(&form()));
    let opened = open(&office, "form.hwpx");
    let failed =
        batch(&office, &opened, json!([{ "op": "set_field", "field": "성명", "text": "홍길동" }, { "op": "set_field", "field": "없음", "text": "x" }]));
    assert_refused(&failed, "operation 2: no field is named \"없음\"; the document has field:성명, field:주소칸");
    let unmatched = batch(&office, &opened, json!([{ "op": "replace_text", "find": "없는 말", "replace": "x" }]));
    assert_refused(&unmatched, "없는 말");
    let after = office.call(json!({ "action": "snapshot", "session": opened["session"] }));
    assert_eq!(after["document"]["fields"][0]["value"], "", "{after}");
}

#[test]
fn a_save_that_cannot_be_written_keeps_the_file_that_was_there() {
    let office = office_with("form.hwpx", &hwpx(&form()));
    let opened = open(&office, "form.hwpx");
    mixdog_fsio::create_dir_all(&Unlaned, office.docs.join("folder.hwp")).unwrap();
    assert_refused(&office.call(json!({ "action": "save", "session": opened["session"], "output": "folder.hwp" })), "is a directory");
    let kept = bytes_of(&office, "form.hwpx");
    mixdog_fsio::write(&Unlaned, office.docs.join("form.hwpx"), &kept[..kept.len() / 2]).unwrap();
    mixdog_fsio::write(&Unlaned, office.docs.join("target.hwp"), b"earlier").unwrap();
    assert_refused(&office.call(json!({ "action": "save", "session": opened["session"], "output": "target.hwp" })), "");
    assert_eq!(bytes_of(&office, "target.hwp"), b"earlier");
}

/// The form as a user left it who replaced "그대로" in Hangul.
fn users_version() -> Vec<u8> {
    hwpx(&form().replace("그대로", "사용자 수정"))
}

const CHANGED: &str = "changed on disk since it was opened here, so nothing was written: open it again";

fn fill(office: &Harness, opened: &Value, text: &str) -> Value {
    batch(office, opened, json!([{ "op": "set_field", "field": "성명", "text": text }]))
}

#[test]
fn a_save_over_an_original_the_user_changed_is_refused() {
    let office = office_with("form.hwpx", &hwpx(&form()));
    let opened = open(&office, "form.hwpx");
    assert_eq!(fill(&office, &opened, "홍길동")["ok"], true);
    let original = office.docs.join("form.hwpx");
    mixdog_fsio::write(&Unlaned, &original, users_version()).unwrap();
    let save = |output: &str| office.call(json!({ "action": "save", "session": opened["session"], "output": output }));
    assert_refused(&save("form.hwpx"), CHANGED);
    assert_eq!(bytes_of(&office, "form.hwpx"), users_version());
    assert_eq!(save("other.hwpx")["ok"], true);
    // Bytes that are the same again are no change, and a copy the session saved is held to the same rule.
    mixdog_fsio::write(&Unlaned, &original, hwpx(&form())).unwrap();
    assert_eq!(save("form.hwpx")["ok"], true);
    assert_eq!(save("form.hwpx")["ok"], true);
    mixdog_fsio::write(&Unlaned, office.docs.join("other.hwpx"), users_version()).unwrap();
    assert_refused(&save("other.hwpx"), CHANGED);
}

#[test]
fn a_first_batch_on_a_changed_source_is_refused_until_it_is_opened_again() {
    let office = office_with("form.hwpx", &hwpx(&form()));
    let opened = open(&office, "form.hwpx");
    mixdog_fsio::write(&Unlaned, office.docs.join("form.hwpx"), users_version()).unwrap();
    assert_refused(&fill(&office, &opened, "홍길동"), CHANGED);
    assert!(!office.docs.join("form.mixdog-edit.hwpx").exists());
    let again = open(&office, "form.hwpx");
    assert!(again.to_string().contains("사용자 수정"), "{again}");
    assert_eq!(fill(&office, &again, "홍길동")["ok"], true);
    let edited = read(&bytes_of(&office, "form.mixdog-edit.hwpx")).text;
    assert!(edited.contains("홍길동") && edited.contains("사용자 수정"), "{edited}");
}

#[test]
fn a_batch_on_an_edit_copy_the_user_changed_is_refused_until_it_is_opened_again() {
    let office = office_with("form.hwpx", &hwpx(&form()));
    let opened = open(&office, "form.hwpx");
    assert_eq!(fill(&office, &opened, "홍길동")["ok"], true);
    mixdog_fsio::write(&Unlaned, office.docs.join("form.mixdog-edit.hwpx"), users_version()).unwrap();
    assert_refused(&fill(&office, &opened, "김철수"), CHANGED);
    assert_eq!(bytes_of(&office, "form.mixdog-edit.hwpx"), users_version());
    let again = open(&office, "form.mixdog-edit.hwpx");
    assert!(again.to_string().contains("사용자 수정"), "{again}");
    assert_eq!(fill(&office, &again, "김철수")["ok"], true);
}

#[test]
fn a_batch_after_a_failed_one_or_a_rollback_is_no_change_from_outside() {
    let office = office_with("form.hwpx", &hwpx(&form()));
    let opened = open(&office, "form.hwpx");
    assert_eq!(fill(&office, &opened, "홍길동")["ok"], true);
    assert_refused(&batch(&office, &opened, json!([{ "op": "replace_text", "find": "없는 말", "replace": "x" }])), "없는 말");
    office.call(json!({ "action": "begin", "session": opened["session"] }));
    assert_eq!(fill(&office, &opened, "이영희")["ok"], true);
    assert_eq!(office.call(json!({ "action": "rollback", "session": opened["session"] }))["rolledBack"], true);
    assert_eq!(fill(&office, &opened, "김철수")["ok"], true);
}

#[test]
fn a_page_image_is_refused() {
    let office = office_with("form.hwpx", &hwpx(&form()));
    let opened = open(&office, "form.hwpx");
    assert_refused(&office.call(json!({ "action": "render", "session": opened["session"] })), "no page images here: check its values with action:'snapshot'");
}

#[test]
fn an_attached_live_or_visible_session_is_refused() {
    let office = office_with("form.hwpx", &hwpx(&form()));
    let says = "cannot be attached or shown in a window here: open it with mode:'auto'";
    assert_refused(&office.call(json!({ "action": "attach", "path": "form.hwpx" })), says);
    for mode in ["attach", "live", "visible"] {
        assert_refused(&office.call(json!({ "action": "open", "path": "form.hwpx", "mode": mode })), says);
    }
}

#[test]
fn a_document_from_nothing_is_refused() {
    let office = office_with("form.csv", b"a,b\n");
    let says = "cannot be created from nothing here: open an existing .hwp or .hwpx form";
    assert_refused(&office.call(json!({ "action": "create", "path": "new.hwpx" })), says);
    for format in ["hwp", "hwpx"] {
        assert_refused(&office.call(json!({ "action": "create", "format": format })), says);
    }
    let opened = open(&office, "form.csv");
    assert_refused(&office.call(json!({ "action": "save", "session": opened["session"], "output": "new.hwp" })), says);
    assert!(!office.docs.join("new.hwpx").exists() && !office.docs.join("new.hwp").exists());
}

#[test]
fn an_author_script_is_refused() {
    let office = Harness::new();
    let answer = office.call(json!({ "action": "author", "path": "new.hwpx", "script": "<p>글</p>" }));
    assert_refused(&answer, "takes no author script: open an existing .hwp or .hwpx form");
}

#[test]
fn an_export_to_pdf_or_word_is_refused() {
    let office = office_with("form.hwpx", &hwpx(&form()));
    let opened = open(&office, "form.hwpx");
    for name in ["out.pdf", "out.docx"] {
        let says = "is saved as .hwp or .hwpx only: for PDF or Word, ask the user";
        assert_refused(&office.call(json!({ "action": "save", "session": opened["session"], "output": name })), says);
        assert!(!office.docs.join(name).exists());
    }
}

#[test]
fn a_hangul_3_document_is_refused() {
    let office = office_with("old.hwp", b"HWP Document File V3.00 \x1a\x01\x02\x03\x04\x05");
    assert_refused(
        &office.call(json!({ "action": "open", "path": "old.hwp" })),
        "version (3.00) cannot be opened — open it in Hangul and save a copy as .hwpx",
    );
}

#[test]
fn a_check_box_or_combo_box_is_shown_and_not_set() {
    let office = office_with("form.hwpx", &hwpx(&(form() + &controls())));
    let opened = open(&office, "form.hwpx");
    let shown = office.call(json!({ "action": "snapshot", "session": opened["session"] }));
    assert_eq!(
        shown["document"]["controls"],
        json!([
            { "path": "control:1", "name": "동의", "kind": "check-box", "value": true, "label": "동의함" },
            { "path": "control:2", "name": "구분", "kind": "combo-box", "value": "개인" },
        ]),
        "{shown}"
    );
    let set = |name: &str| batch(&office, &opened, json!([{ "op": "set_field", "field": name, "text": "x" }]));
    assert_refused(&set("동의"), "\"동의\" is a check box, which cannot be set here: ask the user to set it in Hangul");
    assert_refused(&set("control:2"), "\"control:2\" is a combo box, which cannot be set here");
}

#[test]
fn a_distribution_document_is_read_and_not_edited() {
    let mut package = Package::new(&form());
    let hpf = String::from_utf8(package.part("Contents/content.hpf").clone()).unwrap();
    *package.part("Contents/content.hpf") = hpf.replace(r#"version="""#, r#"version="" hpf:distribution="1""#).into_bytes();
    let office = office_with("form.hwpx", &package.build());
    let opened = open(&office, "form.hwpx");
    let shown = office.call(json!({ "action": "snapshot", "session": opened["session"] }));
    assert!(shown["document"]["text"].as_str().is_some_and(|text| text.contains("2025년 신청서")), "{shown}");
    assert!(shown["document"]["locked"].is_string(), "{shown}");
    assert_refused(&batch(&office, &opened, json!([{ "op": "replace_text", "find": "2025년", "replace": "x" }])), "distribution");
    assert!(!office.docs.join("form.mixdog-edit.hwpx").exists());
}

#[test]
fn a_password_or_rights_managed_document_is_refused() {
    let bytes = hwp(&form());
    let locked = |bit: u32| with_header_word(&bytes, FLAGS, header_word(&bytes, FLAGS) | bit);
    for (bit, says) in [(1 << 1, "password"), (1 << 4, "rights management (DRM) — open it in the program")] {
        let office = office_with("locked.hwp", &locked(bit));
        assert_refused(&office.call(json!({ "action": "open", "path": "locked.hwp" })), says);
    }
}
