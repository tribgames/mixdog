//! The `[word]` profile: persistent Word sessions, and what Word reads and writes as the portable reader and writer do.

use serde_json::{Value, json};

use super::{Live, base64_decode, items, matches, mentions, number, stringify};

#[test]
#[ignore = "starts Microsoft Word; MIXDOG_TEST_LIVE_OFFICE=1"]
fn persistent_word_sessions_create_save_and_read_unicode_content() {
    let Some(live) = Live::start() else { return };
    let word = live.call(json!({ "action": "create", "path": live.path("문서.docx"), "format": "docx", "mode": "visible" }));
    assert!(number(&word["appPid"]) > 0.0);
    assert!(number(&word["windowHwnd"]) > 0.0);
    let session = word["session"].clone();
    live.call(json!({
        "action": "batch",
        "session": session,
        "operations": [
            { "op": "append_text", "text": "한글-日本語-中文 {{ name }}" },
            { "op": "set_header_footer", "section": 1, "kind": "header", "text": "Owner {{owner}}" },
            { "op": "fill_template", "tokens": { "name": "길동", "owner": "Mixdog" }, "strict": true },
            {
                "op": "add_table",
                "values": [["Metric", "Value"], ["Revenue", "120"], ["Summary", "Ready"]],
                "properties": { "borders": true, "columnWidths": [110, 110], "alignment": "center" }
            },
            { "op": "set_table_cell_style", "table": 1, "row": 1, "col": 1, "properties": { "fillColor": "D9EAF7", "bold": true } },
            { "op": "merge_table_cells", "table": 1, "row": 3, "col": 1, "colSpan": 2 },
            {
                "op": "set_paragraph_format",
                "paragraph": 1,
                "properties": { "spacingAfter": 6, "keepWithNext": true, "tabStops": [{ "position": 240, "alignment": "right", "leader": "dot" }] }
            }
        ]
    }));
    let snapshot = live.call(json!({ "action": "snapshot", "session": session }));
    let document = &snapshot["document"];
    assert!(mentions(document, "한글-日本語-中文"));
    assert!(mentions(document, "한글-日本語-中文 길동"));
    assert!(mentions(document, "Owner Mixdog"));
    assert!(!mentions(document, "{{"));
    assert_ne!(document["paragraphs"][0]["style"], "System.__ComObject");
    assert!(!document["paragraphs"][0]["style"].as_str().unwrap_or_default().is_empty());
    assert_eq!(document["tableCount"], 1);
    assert_eq!(document["tables"][0]["rows"][0]["cells"][0]["text"], "Metric");
    assert_eq!(document["tables"][0]["alignment"], 1);
    assert_eq!(items(&document["tables"][0]["columnWidths"]).len(), 2);
    assert_eq!(document["paragraphs"][0]["format"]["spacingAfter"], 6);

    let comment_batch = live.call(json!({
        "action": "batch",
        "session": session,
        "operations": [
            { "op": "add_comment", "find": "한글-日本語-中文", "text": "검토 의견" },
            { "op": "add_comment_reply", "comment": 1, "text": "답글 확인" },
            { "op": "set_comment_resolved", "comment": 1, "resolved": true }
        ]
    }));
    assert_eq!(comment_batch["results"][0]["anchor"], "phrase", "the result says the comment spans the phrase");
    let commented = live.document(&session);
    assert_eq!(commented["commentCount"], 1);
    assert_eq!(commented["comments"][0]["text"], "검토 의견");
    assert_eq!(commented["comments"][0]["anchoredText"], "한글-日本語-中文");
    assert_eq!(items(&commented["comments"][0]["replies"]).len(), 1);
    assert_eq!(commented["comments"][0]["replies"][0]["text"], "답글 확인");
    assert_eq!(commented["comments"][0]["resolved"], true);
    live.call(json!({ "action": "batch", "session": session, "operations": [{ "op": "delete_comment", "comment": 1 }] }));
    assert_eq!(live.document(&session)["commentCount"], 0);
    live.call(json!({
        "action": "batch",
        "session": session,
        "operations": [{
            "op": "add_provenance",
            "paragraph": 1,
            "source": { "document": "source-model.xlsx", "target": "/sheet[Inputs]/cell[C3]", "label": "Revenue" }
        }]
    }));
    let sourced = live.document(&session);
    assert!(matches(r"Source: source-model\.xlsx#/sheet\[Inputs\]/cell\[C3\]", "", sourced["comments"][0]["text"].as_str().unwrap_or_default()));
    live.call(json!({
        "action": "batch",
        "session": session,
        "operations": [{ "op": "track_changes", "enabled": true }, { "op": "append_text", "text": "추적 변경" }, { "op": "track_changes", "enabled": false }]
    }));
    let revised = live.document(&session);
    assert!(number(&revised["revisionCount"]) > 0.0);
    assert!(items(&revised["revisions"]).iter().any(|revision| revision["text"].as_str().unwrap_or_default().contains("추적 변경")));
    live.call(json!({ "action": "batch", "session": session, "operations": [{ "op": "resolve_revision", "revision": 1, "resolution": "accept" }] }));
    let resolved = live.document(&session);
    assert!(number(&resolved["revisionCount"]) < number(&revised["revisionCount"]));
    let professional = live.call(json!({
        "action": "batch",
        "session": session,
        "operations": [
            { "op": "add_bookmark", "name": "MixdogStart", "find": "한글-日本語-中文" },
            { "op": "add_hyperlink", "find": "한글-日本語-中文", "address": "https://mix.dog" },
            { "op": "set_list", "paragraph": 1, "kind": "bullet" },
            { "op": "insert_break", "kind": "page" },
            { "op": "add_page_numbers", "section": 1, "includeTotal": true },
            { "op": "insert_toc", "lowerHeadingLevel": 1, "upperHeadingLevel": 3 }
        ]
    }));
    let ops: Vec<&str> = items(&professional["results"]).iter().map(|result| result["op"].as_str().unwrap_or_default()).collect();
    assert_eq!(ops, ["add_bookmark", "add_hyperlink", "set_list", "insert_break", "add_page_numbers", "insert_toc"]);
    live.close(&session);
}

// The default header used to land on the first page only: the HeadersFooters collection, handed through an if-expression, was
// unrolled into an array whose Item(1) is the first-page story. A picture went to the document start, the footer read "Page 1 of
// 1", and a sheet added later came first in the workbook.
#[test]
#[ignore = "starts Microsoft Word; MIXDOG_TEST_LIVE_OFFICE=1"]
fn word_a_background_word_session_writes_the_header_the_picture_and_the_page_number_where_the_portable_writer_does() {
    let Some(live) = Live::start() else { return };
    let picture = live.path("dot.png");
    std::fs::write(&picture, base64_decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="))
        .expect("the picture");
    let created = live.create(
        "stories.docx",
        "docx",
        "background",
        json!([
            { "op": "append_text", "text": "본문 첫 단락" },
            { "op": "append_text", "text": "그림 앞 제목", "style": "Heading 1" },
            { "op": "add_image", "path": picture, "width": 24, "height": 24, "altText": "점" },
            { "op": "set_header_footer", "kind": "header", "text": "머리글 · 운영기획팀" },
            { "op": "add_page_numbers" }
        ]),
    );
    let snapshot = live.document(&created["session"]);
    let stories = &snapshot["sections"][0]["stories"];
    let headers: Vec<Value> = items(stories).iter().filter(|story| story["location"] == "header").map(|story| json!([story["kind"], story["text"]])).collect();
    assert_eq!(Value::Array(headers), json!([["primary", "머리글 · 운영기획팀"]]), "{}", stringify(stories));
    live.close(&created["session"]);
    let package = live.package("stories.docx");
    let document = package.text("word/document.xml");
    assert!(matches(r#"<w:headerReference w:type="default""#, "", &document));
    assert!(!document.contains("<w:titlePg/>"));
    // The picture follows the heading it was appended after, not the document start.
    // Word writes a Korean phrase as several runs (the East Asian font hint ends at the space), so the text is read without its
    // markup. Node's `indexOf` answered -1 for a split phrase and the comparison held without looking.
    let drawing = document.find("<w:drawing>").expect("a picture");
    let before: String = {
        let mut text = String::new();
        let mut in_tag = false;
        for c in document[..drawing].chars() {
            match c {
                '<' => in_tag = true,
                '>' => in_tag = false,
                c if !in_tag => text.push(c),
                _ => {}
            }
        }
        text
    };
    assert!(before.contains("그림 앞 제목"), "picture before its heading: {before}");
    assert!(before.contains("본문 첫 단락"), "picture before the body: {before}");
    let footers: Vec<String> = package.names().into_iter().filter(|name| matches(r"^word/footer\d*\.xml$", "", name)).map(|name| package.text(&name)).collect();
    let numbered = footers.iter().find(|xml| xml.contains("PAGE")).expect("a footer carries the PAGE field");
    assert!(!matches(r"NUMPAGES|Page ", "", numbered));
}

#[test]
#[ignore = "starts Microsoft Word; MIXDOG_TEST_LIVE_OFFICE=1"]
fn word_a_background_word_session_reports_and_settles_a_redline_like_the_portable_reader() {
    let Some(live) = Live::start() else { return };
    let word = live.call(json!({ "action": "create", "path": live.path("redline.docx"), "format": "docx", "mode": "background" }));
    let session = word["session"].clone();
    live.call(json!({
        "action": "batch",
        "session": session,
        "operations": [
            { "op": "append_text", "text": "Alpha one." },
            { "op": "append_text", "text": "Beta two." },
            { "op": "add_table", "values": [["Item", "Price"], ["Widget", "old"]] },
            { "op": "track_changes", "enabled": true },
            { "op": "replace_text", "find": "one", "replace": "uno", "author": "Alice" },
            { "op": "replace_text", "find": "two", "replace": "dos", "author": "Bob" },
            { "op": "replace_text", "find": "old", "replace": "new", "author": "Bob" },
            { "op": "track_changes", "enabled": false }
        ]
    }));
    let before = live.document(&session);
    // Paragraph text is the accepted view; the struck-through words sit beside it.
    let tracked: Vec<&Value> = items(&before["paragraphs"]).iter().filter(|paragraph| super::truthy(&paragraph["tracked"])).collect();
    let pairs: Vec<Value> = tracked.iter().map(|paragraph| json!([paragraph["text"], paragraph["deletedText"]])).collect();
    assert_eq!(Value::Array(pairs), json!([["Alpha uno.", "one"], ["Beta dos.", "two"], ["new", "old"]]));
    assert!(tracked.iter().all(|paragraph| items(&paragraph["revisions"]).len() == 2));
    // A revision in a table names its cell, as the portable reader does, not the body-wide paragraph count Word keeps.
    let at: Vec<Value> = items(&before["revisions"]).iter().map(|revision| revision["at"].clone()).collect();
    let expected = vec![
        tracked[0]["path"].clone(),
        tracked[0]["path"].clone(),
        tracked[1]["path"].clone(),
        tracked[1]["path"].clone(),
        json!("/body/tbl[1]/row[2]/cell[2]"),
        json!("/body/tbl[1]/row[2]/cell[2]"),
    ];
    assert_eq!(at, expected);
    assert_eq!(
        before["revisionAuthors"],
        json!([{ "author": "Alice", "insertions": 1, "deletions": 1 }, { "author": "Bob", "insertions": 2, "deletions": 2 }])
    );
    let cells = &before["tables"][0]["rows"][1]["cells"];
    assert_eq!(json!([cells[1]["text"], cells[1]["deletedText"], cells[1]["tracked"]]), json!(["new", "old", true]));
    assert!(cells[0]["tracked"].is_null(), "a revision touching only the neighbouring cell does not flag this one");

    let nobody = live.call(json!({
        "action": "batch",
        "session": session,
        "operations": [{ "op": "resolve_revisions", "resolution": "accept", "author": "Nobody", "allowNoChange": true }]
    }));
    assert_eq!(nobody["results"][0]["changed"], false);
    assert!(matches(r#""Alice", "Bob""#, "", nobody["results"][0]["note"].as_str().unwrap_or_default()));
    let bob =
        live.call(json!({ "action": "batch", "session": session, "operations": [{ "op": "resolve_revisions", "resolution": "accept", "author": "Bob" }] }));
    assert_eq!(bob["results"][0]["resolved"], 4);
    let after = live.document(&session);
    assert_eq!(after["revisionAuthors"], json!([{ "author": "Alice", "insertions": 1, "deletions": 1 }]));
    let texts: Vec<Value> =
        items(&after["paragraphs"]).iter().filter(|paragraph| super::truthy(&paragraph["tracked"])).map(|paragraph| paragraph["text"].clone()).collect();
    assert_eq!(Value::Array(texts), json!(["Alpha uno."]));
    let cell = &after["tables"][0]["rows"][1]["cells"][1];
    assert_eq!(json!([cell["text"], cell["tracked"]]), json!(["new", null]));
    live.close(&session);
}

#[test]
#[ignore = "starts Microsoft Word; MIXDOG_TEST_LIVE_OFFICE=1"]
fn word_move_paragraph_moves_the_paragraph_instead_of_deleting_it() {
    let Some(live) = Live::start() else { return };
    let operations: Vec<Value> = ["A", "B", "C", "D"].iter().map(|text| json!({ "op": "append_text", "text": text })).collect();
    let created = live.create("move.docx", "docx", "background", Value::Array(operations));
    let texts = || -> Vec<String> {
        items(&live.document(&created["session"])["paragraphs"])
            .iter()
            .map(|paragraph| paragraph["text"].as_str().unwrap_or_default().to_owned())
            .filter(|text| !text.is_empty())
            .collect()
    };
    let moved = |paragraph: i64, index: i64| {
        live.call(
            json!({ "action": "batch", "session": created["session"], "operations": [{ "op": "move_paragraph", "paragraph": paragraph, "index": index }] }),
        );
    };
    // Before the index-th paragraph that remains, or after the last one, as the portable writer moves it.
    moved(4, 2);
    assert_eq!(texts(), ["A", "D", "B", "C"]);
    moved(1, 9);
    assert_eq!(texts(), ["D", "B", "C", "A"]);
    live.close(&created["session"]);
}

#[test]
#[ignore = "starts Microsoft Word; MIXDOG_TEST_LIVE_OFFICE=1"]
fn word_set_paragraph_text_rewrites_a_table_cell_paragraph_without_adding_one() {
    let Some(live) = Live::start() else { return };
    let created = live.create(
        "cell.docx",
        "docx",
        "background",
        json!([{ "op": "append_text", "text": "첫 문단" }, { "op": "add_table", "values": [["가", "나"], ["다", "라"]] }, { "op": "append_text", "text": "표 뒤 문단" }]),
    );
    let listed = || -> Vec<String> {
        items(&live.document(&created["session"])["paragraphs"])
            .iter()
            .map(|paragraph| format!("{}:{}", paragraph["index"], paragraph["text"].as_str().unwrap_or_default()))
            .collect()
    };
    let before = listed();
    // Word numbers the cell paragraphs too: 2 is the first cell, and the paragraphs after it keep their numbers.
    live.call(json!({ "action": "batch", "session": created["session"], "operations": [{ "op": "set_paragraph_text", "paragraph": 2, "text": "수정" }] }));
    let expected: Vec<String> = before.iter().map(|entry| if entry == "2:가" { "2:수정".to_owned() } else { entry.clone() }).collect();
    assert_eq!(listed(), expected);
    // A cleared body paragraph stays in the reading, with its number to fill it by, as the portable reader lists it.
    live.call(json!({ "action": "batch", "session": created["session"], "operations": [{ "op": "set_paragraph_text", "paragraph": 1, "text": "" }] }));
    assert_eq!(listed()[0], "1:");
    live.close(&created["session"]);
}

// Word put a second table into the paragraph right after the first, and the two read back as one table; the portable writer keeps
// a paragraph between them, and so does Word now.
#[test]
#[ignore = "starts Microsoft Word; MIXDOG_TEST_LIVE_OFFICE=1"]
fn word_two_tables_added_in_a_row_stay_two_tables() {
    let Some(live) = Live::start() else { return };
    let created = live.create(
        "tables.docx",
        "docx",
        "background",
        json!([{ "op": "append_text", "text": "첫" }, { "op": "add_table", "rows": 1, "columns": 1, "values": [["A"]] }, { "op": "add_table", "rows": 1, "columns": 1, "values": [["B"]] }]),
    );
    let read = live.document(&created["session"]);
    assert_eq!(read["tableCount"], 2, "{}", stringify(&read["blockOrder"]));
    live.close(&created["session"]);
}
