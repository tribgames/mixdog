//! Content operations applied to a written document: they change what a reader finds, and a batch that fails changes nothing.

use std::path::PathBuf;

use mixdog_fsio::Unlaned;
use mixdog_office_base::write_note::NoWriteNote;
use mixdog_office_pdf::writer::create_pdf;
use mixdog_office_pdf::{ContentOperations, LayoutOptions, PdfSource, apply_batch, extract_pdf_text_layout};
use mixdog_pdf::embed::FontEnv;
use mixdog_raster::svg::SvgFonts;
use serde_json::{Value, json};

fn content() -> ContentOperations {
    ContentOperations::new(FontEnv::default(), SvgFonts::none(), None, None)
}

fn three_pages(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("mixdog-office-pdf-ops-{}-{name}", std::process::id()));
    mixdog_testkit::create_dir_all(&directory);
    let path = directory.join("doc.pdf");
    let blocks = json!([
        { "type": "paragraph", "text": "Section 1 opens the report." },
        { "type": "pagebreak" },
        { "type": "paragraph", "text": "Section 2 follows." },
        { "type": "pagebreak" },
        { "type": "paragraph", "text": "Section 3 closes it." }
    ]);
    create_pdf(&Unlaned, &FontEnv::default(), &SvgFonts::none(), &path.to_string_lossy(), &json!({ "blocks": blocks })).expect("written");
    path
}

fn words(path: &std::path::Path) -> String {
    let layout = extract_pdf_text_layout(&Unlaned, PdfSource::Path(path), &LayoutOptions::default()).expect("a layout");
    layout.pages.iter().flat_map(|page| page.items.iter().map(|item| item.text.as_str())).collect::<Vec<_>>().join(" ")
}

fn run(path: &std::path::Path, operations: &[Value]) -> Result<Vec<Value>, String> {
    apply_batch(&Unlaned, &NoWriteNote, path, operations, &content()).map_err(|error| error.to_string())
}

#[test]
fn text_added_to_a_page_is_found_by_the_next_reader() {
    let path = three_pages("add");
    assert!(!words(&path).contains("APPROVED"));
    let rows = run(&path, &[json!({ "op": "add_text", "text": "APPROVED", "page": 1, "x": 72, "y": 72, "size": 14 })]).expect("applied");
    assert_eq!(rows.len(), 1, "one result row per operation");
    assert!(words(&path).contains("APPROVED"));
    assert!(words(&path).contains("Section 1"), "what was there stays");
}

#[test]
fn a_highlight_changes_the_file_and_leaves_the_text_readable() {
    let path = three_pages("mark");
    let before = mixdog_testkit::read(&path);
    run(&path, &[json!({ "op": "highlight", "find": "Section 2" })]).expect("applied");
    assert_ne!(mixdog_testkit::read(&path), before);
    assert!(words(&path).contains("Section 2 follows"));
}

#[test]
fn a_highlight_that_finds_nothing_names_the_pages_it_looked_at() {
    let path = three_pages("none");
    let refused = run(&path, &[json!({ "op": "highlight", "find": "nowhere", "pages": [1, 3] })]).unwrap_err();
    assert_eq!(refused, "highlight found no text matching \"nowhere\" in pages 1, 3; check the snapshot text or pass page, x, y, width, height");
}

#[test]
fn a_batch_that_fails_midway_leaves_the_document_as_it_was() {
    let path = three_pages("atomic");
    let before = mixdog_testkit::read(&path);
    let operations = [json!({ "op": "highlight", "find": "Section 1" }), json!({ "op": "highlight", "find": "text that is not there" })];
    assert!(run(&path, &operations).is_err());
    assert!(mixdog_testkit::read(&path) == before, "the first operation was not kept");
}

#[test]
fn an_auto_link_with_no_address_on_the_pages_says_what_to_pass_instead() {
    let path = three_pages("nourls");
    let refused = run(&path, &[json!({ "op": "add_link", "urls": true })]).unwrap_err();
    assert_eq!(refused, "add_link urls:true found no http(s) address in the selected pages; pass find or a box instead");
}

#[test]
fn an_auto_link_points_each_address_on_the_page_at_itself_without_its_trailing_punctuation() {
    let path = three_pages("urls");
    run(&path, &[json!({ "op": "add_text", "text": "see https://example.test/a, now", "page": 1, "x": 72, "y": 600 })]).expect("stamped");
    let rows = run(&path, &[json!({ "op": "add_link", "urls": true, "page": 1 })]).expect("linked");
    assert_eq!(rows[0]["links"], json!(1));
    assert_eq!(rows[0]["urls"], json!(["https://example.test/a"]));
}

#[test]
fn a_merge_appends_the_pages_of_another_document_and_reports_where_they_start() {
    let path = three_pages("merge-into");
    let other = three_pages("merge-from");
    let rows =
        run(&path, &[json!({ "op": "merge_pdf", "sources": [{ "path": other.to_string_lossy(), "pages": [2], "title": "Second" }], "bookmarks": true })])
            .expect("merged");
    assert_eq!(rows[0]["pagesAdded"], json!(1));
    assert_eq!(rows[0]["pageCount"], json!(4));
    assert_eq!(rows[0]["bookmarks"], json!(1));
    assert_eq!(rows[0]["sources"][0]["pages"], json!([2]));
    assert_eq!(rows[0]["sources"][0]["at"], json!(4));
    assert_eq!(rows[0]["sources"][0]["title"], json!("Second"));
    assert!(words(&path).contains("Section 2 follows"));
}

#[test]
fn a_merge_at_an_index_inserts_each_source_after_the_one_before_it() {
    let path = three_pages("merge-at");
    let other = three_pages("merge-at-from");
    let rows = run(&path, &[json!({ "op": "merge_pdf", "sources": [other.to_string_lossy(), other.to_string_lossy()], "index": 1 })]).expect("merged");
    assert_eq!(rows[0]["pagesAdded"], json!(6));
    assert_eq!(rows[0]["sources"][0]["at"], json!(1));
    assert_eq!(rows[0]["sources"][1]["at"], json!(4));
    assert_eq!(rows[0]["pageCount"], json!(9));
}

#[test]
fn a_compress_row_reports_the_size_the_file_ended_with() {
    let path = three_pages("compress");
    let before = mixdog_testkit::read(&path).len();
    let rows = run(&path, &[json!({ "op": "compress" })]).expect("applied");
    let after = mixdog_testkit::read(&path).len();
    assert_eq!(rows[0]["bytesAfter"], json!(after));
    assert_eq!(rows[0]["changed"], json!(after != before));
    assert!(rows[0]["note"].as_str().is_some_and(|note| note.contains("images are not resampled") || note.contains("Images are not resampled")));
}

#[test]
fn a_file_written_beside_the_document_replaces_nothing_unless_asked() {
    let path = three_pages("beside");
    let kept = path.with_file_name("doc-002.pdf");
    mixdog_testkit::write(&kept, b"mine");
    let refused = run(&path, &[json!({ "op": "extract_pages", "page": 1, "output": "doc-002.pdf" })]).unwrap_err();
    assert!(refused.contains("already exists") && refused.contains("overwrite:true"), "{refused}");
    assert!(run(&path, &[json!({ "op": "split_pages" })]).is_err());
    assert!(!path.with_file_name("doc-001.pdf").exists(), "a refused split writes no part");
    assert_eq!(mixdog_testkit::read(&kept), b"mine");
    run(&path, &[json!({ "op": "split_pages", "overwrite": true })]).expect("replaced when asked");
    assert!(words(&kept).contains("Section 2"));
    mixdog_testkit::remove_dir_all(path.parent().expect("folder"));
}

#[test]
fn a_split_that_names_a_page_twice_writes_a_part_for_each_and_a_padded_full_path_is_taken() {
    let path = three_pages("twice");
    let rows = run(&path, &[json!({ "op": "split_pages", "pages": [1, 1, 2] })]).expect("split");
    let names: Vec<String> = rows[0]["files"]
        .as_array()
        .expect("files")
        .iter()
        .map(|file| PathBuf::from(file["output"].as_str().expect("output")).file_name().expect("name").to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["doc-001.pdf", "doc-001-2.pdf", "doc-002.pdf"]);
    let elsewhere = three_pages("twice-elsewhere").with_file_name("preview.pdf");
    run(
        &path,
        &[json!({ "op": "preview_fields", "output": format!(" {} ", elsewhere.display()), "boxes": [{ "page": 1, "x": 9, "y": 9, "width": 9, "height": 9 }] })],
    )
    .expect("previewed");
    assert!(elsewhere.exists());
    for folder in [path.parent().expect("folder"), elsewhere.parent().expect("folder")] {
        mixdog_testkit::remove_dir_all(folder);
    }
}

#[test]
fn a_name_cannot_lead_out_of_the_documents_folder() {
    let path = three_pages("escape");
    let folder = path.parent().expect("folder");
    let elsewhere = three_pages("escape-elsewhere");
    let note = folder.join("note.txt");
    mixdog_testkit::write(&note, b"attached");
    let climbing = format!("../{}/up.txt", elsewhere.parent().and_then(|folder| folder.file_name()).expect("name").to_string_lossy());
    let absolute = elsewhere.with_file_name("absolute.txt").to_string_lossy().into_owned();
    for name in [climbing.as_str(), absolute.as_str(), "inside/note.txt"] {
        run(&path, &[json!({ "op": "add_attachment", "path": note.to_string_lossy(), "name": name })]).expect("attached");
    }
    for name in [&climbing, &absolute] {
        let refused = run(&path, &[json!({ "op": "extract_attachment", "name": name })]).unwrap_err();
        assert!(refused.contains("outside"), "{refused}");
        assert!(!folder.join(name).exists());
        let refused = run(&path, &[json!({ "op": "extract_attachment", "name": name, "overwrite": true })]).unwrap_err();
        assert!(refused.contains("outside"), "{refused}");
    }
    assert!(run(&path, &[json!({ "op": "extract_pages", "page": 1, "output": climbing })]).is_err());
    run(&path, &[json!({ "op": "extract_attachment", "name": "inside/note.txt" })]).expect("a name inside the folder");
    assert_eq!(mixdog_testkit::read(folder.join("inside").join("note.txt")), b"attached");
    run(&path, &[json!({ "op": "extract_attachment", "name": climbing, "output": absolute })]).expect("the full path the caller chose");
    assert_eq!(mixdog_testkit::read(&absolute), b"attached");
    for folder in [folder, elsewhere.parent().expect("folder")] {
        mixdog_testkit::remove_dir_all(folder);
    }
}
