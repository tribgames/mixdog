use mixdog_fsio::Unlaned;
use mixdog_ooxml::fingerprint::{document_fingerprint, document_fingerprint_bytes};
use mixdog_ooxml::opc::add_package_relationship;
use mixdog_ooxml::package::{open_package_bytes, package_buffer};
use mixdog_ooxml::portable::replace_across_runs;
use mixdog_ooxml::zipio::Package;
use serde_json::json;

use crate::support::Doc;

#[test]
fn a_package_written_and_read_again_keeps_every_part_byte_for_byte_and_in_order() {
    let mut package = Package::new();
    package.set("[Content_Types].xml", "<Types/>");
    package.set("word/document.xml", "<w:document>한글</w:document>");
    package.set("word/media/a.bin", vec![0u8, 1, 2, 255]);
    let bytes = package.generate().expect("a package");
    let again = Package::load(&bytes).expect("read back");
    assert_eq!(again.names(), package.names());
    assert_eq!(again.file("word/media/a.bin"), Some(&[0u8, 1, 2, 255][..]));
    assert_eq!(again.text("word/document.xml"), "<w:document>한글</w:document>");
    let mut smaller = again;
    smaller.remove("word/media/a.bin");
    assert!(!smaller.contains("word/media/a.bin") && smaller.contains("word/document.xml"));
    assert!(Package::load(b"not a zip at all").is_err());
    assert!(open_package_bytes(b"not a zip at all", "memo.docx").is_err());
}

#[test]
fn validation_reports_a_relationship_whose_target_part_is_missing() {
    let doc = Doc::new("docx");
    doc.assert_valid();
    let mut package = doc.package();
    add_package_relationship(
        &mut package,
        "word/_rels/document.xml.rels",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image",
        "media/none.png",
        "",
    );
    std::fs::write(&doc.path, package_buffer(&package).expect("a buffer")).expect("written");
    let report = doc.validate();
    assert_eq!(report["ok"], json!(false), "{report}");
    assert!(!report["missingRelationships"].as_array().expect("a list").is_empty(), "{report}");
}

#[test]
fn validation_reports_a_missing_main_part_and_a_part_that_is_not_xml() {
    let doc = Doc::new("docx");
    let mut package = doc.package();
    package.set("word/styles.xml", "<w:styles><unclosed></w:styles>");
    std::fs::write(&doc.path, package_buffer(&package).expect("a buffer")).expect("written");
    let report = doc.validate();
    assert_eq!(report["ok"], json!(false));
    assert!(!report["malformedXml"].as_array().expect("a list").is_empty(), "{report}");
    package.remove("word/document.xml");
    std::fs::write(&doc.path, package_buffer(&package).expect("a buffer")).expect("written");
    let report = doc.validate();
    assert!(report["missing"].as_array().expect("a list").iter().any(|name| name == "word/document.xml"), "{report}");
}

#[test]
fn the_fingerprint_follows_the_content_and_not_the_save() {
    let doc = Doc::new("docx");
    let before = document_fingerprint(&Unlaned, &doc.path, "docx").expect("a fingerprint");
    assert_eq!(document_fingerprint(&Unlaned, &doc.path, "docx").expect("again"), before);
    let bytes = std::fs::read(&doc.path).expect("the file");
    assert_eq!(document_fingerprint_bytes(&bytes, "docx").expect("bytes"), before);
    doc.apply(json!([{ "op": "append_text", "text": "changed" }]));
    assert_ne!(document_fingerprint(&Unlaned, &doc.path, "docx").expect("after"), before);
    assert!(document_fingerprint_bytes(b"junk", "docx").is_err());
}

#[test]
fn a_replacement_matches_across_run_boundaries_and_lands_in_the_first_run() {
    let xml = "<w:p><w:r><w:t>Hel</w:t></w:r><w:r><w:t>lo wor</w:t></w:r><w:r><w:t>ld!</w:t></w:r></w:p>";
    let replaced = replace_across_runs(xml, "w:t", "Hello world", "Bye").expect("a replacement");
    assert_eq!(replaced.count, 1);
    assert!(replaced.xml.contains(">Bye<") && replaced.xml.contains(">!<"), "{}", replaced.xml);
    assert_eq!(replace_across_runs(xml, "w:t", "absent", "x").expect("none").count, 0);
}
