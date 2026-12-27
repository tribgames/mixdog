//! The `[powerpoint]` profile: persistent PowerPoint sessions, and what PowerPoint reads and writes as the portable reader and
//! writer do.

use mixdog_ooxml::zipio::Package;
use serde_json::{Value, json};

use super::{Live, all_matches, capture, items, matches, mentions, number, stringify, strip};

/// The first shape of `slide` whose text holds `needle` (`shapes.find((shape) => shape.text?.includes(needle))`).
fn shape_with_text(slide: &Value, needle: &str) -> Value {
    items(&slide["shapes"]).iter().find(|shape| shape["text"].as_str().is_some_and(|text| text.contains(needle))).cloned().unwrap_or(Value::Null)
}

/// The first shape of `slide` that carries `key` (`shapes.find((shape) => shape.table)`).
fn shape_with(slide: &Value, key: &str) -> Value {
    items(&slide["shapes"]).iter().find(|shape| super::truthy(&shape[key])).cloned().unwrap_or(Value::Null)
}

/// The names of the series of a chart reading, in order.
fn series_names(chart: &Value) -> Value {
    Value::Array(items(&chart["series"]).iter().map(|series| series["name"].clone()).collect())
}

/// The part of `package` named like `^ppt/<folder>/<stem>\d+\.xml$`, first in package order.
fn part_like(package: &Package, folder: &str, stem: &str) -> String {
    let pattern = format!(r"^ppt/{folder}/{stem}\d+\.xml$");
    package.names().into_iter().find(|name| matches(&pattern, "", name)).unwrap_or_else(|| panic!("no {folder}/{stem} part"))
}

#[test]
#[ignore = "starts Microsoft PowerPoint; MIXDOG_TEST_LIVE_OFFICE=1"]
fn persistent_powerpoint_sessions_create_save_and_read_unicode_content() {
    let Some(live) = Live::start() else { return };
    let powerpoint = live.call(json!({ "action": "create", "path": live.path("발표.pptx"), "format": "pptx", "mode": "background" }));
    let isolation = &powerpoint["backgroundIsolation"];
    assert_eq!(isolation["strict"], true, "{}", stringify(&powerpoint));
    assert_eq!(isolation["isolatedProcess"], true, "{}", stringify(&powerpoint));
    assert_eq!(isolation["observedVisibleWindows"], json!([]), "{}", stringify(&powerpoint));
    assert_eq!(isolation["visibleOwnedWindows"], 0, "{}", stringify(&powerpoint));
    assert_eq!(isolation["ownedForeground"], false, "{}", stringify(&powerpoint));
    let session = powerpoint["session"].clone();
    let batch = live.call(json!({
        "action": "batch",
        "session": session,
        "operations": [
            { "op": "add_slide" },
            { "op": "add_textbox", "slide": 1, "text": "{{ title }} 한글-日本語-中文", "properties": { "left": 90, "top": 80, "width": 500, "height": 120, "fontSize": 24 } },
            {
                "op": "add_shape",
                "slide": 1,
                "shapeType": "rounded_rectangle",
                "paragraphs": [
                    { "text": "Card", "bold": true, "fontSize": 20, "color": "FFFFFF" },
                    { "text": "Bullet item", "bullet": true, "level": 0, "fontSize": 14, "color": "FFFFFF" }
                ],
                "properties": { "left": 40, "top": 240, "width": 180, "height": 80, "fillColor": "E8F0FE", "lineColor": "3367D6" }
            },
            { "op": "add_table", "slide": 1, "values": [["Metric", "Value"], ["Users", 42]], "left": 240, "top": 240, "width": 280, "height": 100 },
            {
                "op": "set_table_data",
                "slide": 1,
                "shape": 3,
                "values": [["Metric", "Actual", "Plan", "Status"], ["Users", 42, 45, "Track"], ["Calls", 18, 20, "Track"], ["Errors", 0, 0, "Pass"]]
            },
            { "op": "add_chart", "slide": 1, "chartType": "column", "title": "Initial", "left": 540, "top": 220, "width": 300, "height": 180 },
            {
                "op": "set_chart_data",
                "slide": 1,
                "shape": 4,
                "title": "Metrics",
                "categories": ["A", "B"],
                "series": [{ "name": "Actual", "values": [10, 20] }, { "name": "Plan", "values": [12, 18] }]
            },
            { "op": "set_chart_series", "slide": 1, "shape": 4, "series": 2, "chartType": "line", "secondaryAxis": true },
            { "op": "set_chart_trendline", "slide": 1, "shape": 4, "series": 1, "type": "linear" },
            { "op": "set_chart_error_bars", "slide": 1, "shape": 4, "series": 1, "amount": 2, "direction": "y" },
            { "op": "set_chart_data_labels", "slide": 1, "shape": 4, "series": 1, "showValue": true },
            { "op": "set_transition", "slide": 1, "effect": "fade", "duration": 1, "advanceOnTime": false },
            { "op": "add_animation", "slide": 1, "shape": 2, "effect": "fade", "trigger": "afterprevious", "duration": 0.5 },
            { "op": "set_shape", "slide": 1, "shape": 2, "properties": { "fillTransparency": 0.1, "marginLeft": 8, "marginRight": 8, "paragraphSpacing": 3 } },
            { "op": "add_comment", "slide": 1, "text": "차트와 전환 검토", "author": "Mixdog", "initials": "MD" },
            { "op": "align_shapes", "slide": 1, "shapes": [2, 3], "align": "top" },
            { "op": "set_hyperlink", "slide": 1, "shape": 2, "address": "https://mix.dog" },
            { "op": "z_order", "slide": 1, "shape": 2, "command": "front" },
            {
                "op": "add_chart",
                "slide": 1,
                "chartType": "column",
                "title": "One series",
                "categories": ["May", "June", "July"],
                "series": [{ "name": "Revenue", "values": [10, 12, 15] }],
                "left": 540,
                "top": 410,
                "width": 300,
                "height": 120
            },
            { "op": "set_notes", "slide": 1, "text": "Owner {{owner}}" },
            { "op": "fill_template", "tokens": { "title": "실제 템플릿", "owner": "Mixdog" }, "strict": true }
        ]
    }));
    let isolation = &batch["backgroundIsolation"];
    assert_eq!(isolation["strict"], true, "{}", stringify(&batch));
    assert_eq!(isolation["observedVisibleWindows"], json!([]), "{}", stringify(&batch));
    assert_eq!(isolation["visibleOwnedWindows"], 0, "{}", stringify(&batch));
    assert_eq!(isolation["ownedForeground"], false, "{}", stringify(&batch));
    assert_eq!(isolation["hiddenWindows"], 0, "{}", stringify(&batch));
    assert_eq!(isolation["focusRestorations"], 0, "{}", stringify(&batch));
    let snapshot = live.call(json!({ "action": "snapshot", "session": session }));
    let document = &snapshot["document"];
    assert!(mentions(document, "한글-日本語-中文"));
    assert!(mentions(document, "실제 템플릿"));
    assert_eq!(document["slides"][0]["notes"], "Owner Mixdog");
    // replace_text scoped to a slide reaches its speaker notes, as the portable writer's does.
    let scoped =
        live.call(json!({ "action": "batch", "session": session, "operations": [{ "op": "replace_text", "slide": 1, "find": "Owner", "replace": "Lead" }] }));
    assert_eq!(scoped["results"][0]["count"], 1);
    // A batch is atomic: a background deck has no window for PowerPoint's Undo, so the edit before a failed operation stayed in the
    // deck. It now reloads from the copy the batch started from.
    let failed = live.raw(json!({
        "action": "batch",
        "session": session,
        "operations": [{ "op": "replace_text", "slide": 1, "find": "실제 템플릿", "replace": "되돌려질 문구" }, { "op": "set_text", "slide": 1, "shape": 99, "text": "missing" }]
    }));
    assert_eq!(failed["isError"], true);
    let after_failure = live.call(json!({ "action": "snapshot", "session": session }));
    assert!(!mentions(&after_failure["document"], "되돌려질 문구"));
    assert!(mentions(&after_failure["document"], "실제 템플릿"));
    assert_eq!(after_failure["document"]["slides"][0]["notes"], "Lead Mixdog");
    assert!(number(&document["layoutCount"]) > 0.0);
    let slide = &document["slides"][0];
    let textbox = shape_with_text(slide, "실제 템플릿");
    assert_eq!(number(&textbox["left"]), 90.0);
    assert_eq!(number(&textbox["top"]), 80.0);
    assert_eq!(number(&textbox["width"]), 500.0);
    assert_eq!(number(&textbox["height"]), 120.0);
    assert_eq!(number(&textbox["font"]["size"]), 24.0);
    let table = shape_with(slide, "table");
    // The table grew from two columns to four inside the width it was given, as the portable writer sets it.
    assert_eq!(number(&table["width"]).round(), 280.0);
    assert_eq!(
        table["table"]["values"],
        json!([["Metric", "Actual", "Plan", "Status"], ["Users", "42", "45", "Track"], ["Calls", "18", "20", "Track"], ["Errors", "0", "0", "Pass"]])
    );
    let chart = shape_with(slide, "chart");
    assert_eq!(chart["chart"]["title"], "Metrics");
    assert_eq!(chart["chart"]["seriesCount"], 2);
    assert_eq!(chart["chart"]["series"][0]["trendlineCount"], 1);
    assert_eq!(chart["chart"]["series"][0]["hasErrorBars"], true);
    // Named as the portable reader and set_chart_series name it, not by Excel's enumeration number.
    assert_eq!(chart["chart"]["series"][1]["chartType"], "line");
    assert_eq!(chart["chart"]["series"][1]["axisGroup"], 2);
    let one_series = items(&slide["shapes"]).iter().find(|shape| shape["chart"]["title"] == "One series").cloned().unwrap_or(Value::Null);
    assert_eq!(one_series["chart"]["seriesCount"], 1);
    assert_eq!(items(&slide["comments"]).len(), 1);
    assert_eq!(items(&slide["animations"]).len(), 1);
    assert_ne!(slide["transition"]["effect"], 0);
    assert!(number(&document["designCount"]) > 0.0);
    assert!(matches(r"Bullet item", "", shape_with_text(slide, "Card")["text"].as_str().unwrap_or_default()));
    live.call(json!({
        "action": "batch",
        "session": session,
        "operations": [{
            "op": "add_provenance",
            "slide": 1,
            "shape": 1,
            "source": { "document": "source-model.xlsx", "target": "/sheet[Inputs]/cell[C3]", "label": "Revenue" }
        }]
    }));
    let sourced = live.document(&session);
    assert!(matches(r"Source: source-model\.xlsx#/sheet\[Inputs\]/cell\[C3\]", "", sourced["slides"][0]["notes"].as_str().unwrap_or_default()));
    let issues = live.call(json!({ "action": "issues", "session": session }));
    assert!(items(&issues["issues"]).iter().any(|issue| issue["code"] == "low_contrast"));
    let validation = live.call(json!({ "action": "validate", "session": session }));
    assert_eq!(validation["ok"], true, "{}", stringify(&validation));
    assert_eq!(validation["native"]["opened"], true);
    live.close(&session);

    let persisted = live.call(json!({ "action": "open", "path": live.path("발표.pptx"), "output": live.path("발표-재열기.pptx"), "mode": "background" }));
    let persisted_document = live.document(&persisted["session"]);
    let persisted_slide = &persisted_document["slides"][0];
    let persisted_chart = shape_with(persisted_slide, "chart");
    assert_eq!(persisted_chart["chart"]["seriesCount"], 2);
    assert_eq!(series_names(&persisted_chart["chart"]), json!(["Actual", "Plan"]));
    let persisted_one = items(&persisted_slide["shapes"]).iter().find(|shape| shape["chart"]["title"] == "One series").cloned().unwrap_or(Value::Null);
    assert_eq!(persisted_one["chart"]["seriesCount"], 1);
    assert_eq!(series_names(&persisted_one["chart"]), json!(["Revenue"]));
    live.close(&persisted["session"]);

    let imported = live.call(json!({ "action": "create", "path": live.path("가져오기.pptx"), "format": "pptx", "mode": "background" }));
    let imported_batch = live.call(json!({
        "action": "batch",
        "session": imported["session"],
        "operations": [{ "op": "import_slides", "path": live.path("발표.pptx"), "after": 0, "slides": [1] }]
    }));
    assert_eq!(imported_batch["results"][0]["count"], 1);
    let imported_snapshot = live.call(json!({ "action": "snapshot", "session": imported["session"] }));
    assert_eq!(imported_snapshot["document"]["slideCount"], 1, "{}", stringify(&json!({ "batch": imported_batch, "snapshot": imported_snapshot })));
    assert!(mentions(&imported_snapshot["document"]["slides"][0], "실제 템플릿"));
    assert_ne!(imported_snapshot["document"]["slides"][0]["transition"]["effect"], 0);
    live.close(&imported["session"]);
}

// decks the Node tests had pptxgenjs write

const NS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
const RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn relationships(items: &[(&str, &str, &str)]) -> String {
    let rows: String = items.iter().map(|(id, kind, target)| format!(r#"<Relationship Id="{id}" Type="{RELS}/{kind}" Target="{target}"/>"#)).collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rows}</Relationships>"#
    )
}

fn theme() -> String {
    let colors = ["dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"];
    let palette = ["000000", "FFFFFF", "1F2933", "F5F7FA", "2563EB", "2E7D4F", "8A5A00", "7C3AED", "DB2777", "0EA5E9", "2563EB", "7C3AED"];
    let scheme: String = colors.iter().zip(palette).map(|(name, value)| format!(r#"<a:{name}><a:srgbClr val="{value}"/></a:{name}>"#)).collect();
    let fill = r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#;
    let line = r#"<a:ln w="9525"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>"#;
    let effect = "<a:effectStyle><a:effectLst/></a:effectStyle>";
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Plain"><a:themeElements><a:clrScheme name="Plain">{scheme}</a:clrScheme><a:fontScheme name="Plain"><a:majorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="Plain"><a:fillStyleLst>{fill}{fill}{fill}</a:fillStyleLst><a:lnStyleLst>{line}{line}{line}</a:lnStyleLst><a:effectStyleLst>{effect}{effect}{effect}</a:effectStyleLst><a:bgFillStyleLst>{fill}{fill}{fill}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#
    )
}

/// A one-slide 16:9 deck (13.33 x 7.5 in, `LAYOUT_WIDE`) whose only master and layout hold no placeholder at all, the slide holding
/// `shapes`: what a pptxgenjs deck with `defineSlideMaster({ objects: [] })` is.
fn plain_deck(shapes: &str) -> Vec<u8> {
    let empty_tree = r#"<p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld>"#;
    let types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/slides/slide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/><Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/></Types>"#;
    let mut package = Package::new();
    package.set("[Content_Types].xml", types);
    package.set("_rels/.rels", relationships(&[("rId1", "officeDocument", "ppt/presentation.xml")]));
    package.set(
        "ppt/presentation.xml",
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentation {NS}><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#),
    );
    package.set(
        "ppt/_rels/presentation.xml.rels",
        relationships(&[
            ("rId1", "slideMaster", "slideMasters/slideMaster1.xml"),
            ("rId2", "slide", "slides/slide1.xml"),
            ("rId3", "theme", "theme/theme1.xml"),
        ]),
    );
    package.set(
        "ppt/slideMasters/slideMaster1.xml",
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldMaster {NS}>{empty_tree}<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst></p:sldMaster>"#),
    );
    package.set(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        relationships(&[("rId1", "slideLayout", "../slideLayouts/slideLayout1.xml"), ("rId2", "theme", "../theme/theme1.xml")]),
    );
    package.set(
        "ppt/slideLayouts/slideLayout1.xml",
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldLayout {NS} preserve="1" userDrawn="1"><p:cSld name="PLAIN"><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"#),
    );
    package.set("ppt/slideLayouts/_rels/slideLayout1.xml.rels", relationships(&[("rId1", "slideMaster", "../slideMasters/slideMaster1.xml")]));
    package.set("ppt/theme/theme1.xml", theme());
    package.set(
        "ppt/slides/slide1.xml",
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld {NS}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#),
    );
    package.set("ppt/slides/_rels/slide1.xml.rels", relationships(&[("rId1", "slideLayout", "../slideLayouts/slideLayout1.xml")]));
    package.generate().expect("the deck packs")
}

/// One table cell: `text` in a run of bold or regular type and an ink colour.
fn cell(text: &str, bold: bool, color: &str) -> String {
    let weight = if bold { r#" b="1""# } else { "" };
    format!(
        r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="ko-KR" sz="1600"{weight}><a:solidFill><a:srgbClr val="{color}"/></a:solidFill></a:rPr><a:t>{text}</a:t></a:r></a:p></a:txBody><a:tcPr/></a:tc>"#
    )
}

/// The options table of the Node test, written where pptxgenjs wrote it: 8 x 2.4 in, two columns of 4 in, rows of 0.6 in.
fn options_deck() -> Vec<u8> {
    let rows = [
        (cell("안", true, "52606D"), cell("판정", true, "52606D")),
        (cell("주간 전용", true, "1F2933"), cell("보류", false, "8A5A00")),
        (cell("야간 전용", true, "1F2933"), cell("채택", false, "2E7D4F")),
    ];
    let body: String = rows.iter().map(|(left, right)| format!(r#"<a:tr h="548640">{left}{right}</a:tr>"#)).collect();
    let frame = format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="2" name="Table 1"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="548640" y="1097280"/><a:ext cx="7315200" cy="1645920"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w="3657600"/><a:gridCol w="3657600"/></a:tblGrid>{body}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#
    );
    plain_deck(&frame)
}

/// A deck written to `name` in the scratch folder, closed again as the Node tests' author call left it (nothing open).
fn write_deck(live: &Live, name: &str, bytes: &[u8]) -> String {
    let path = live.path(name);
    std::fs::write(&path, bytes).expect("the deck");
    path
}

// A table grown by set_table_data: PowerPoint's Rows.Add copied the last row's cells but not their runs, and the added row read in
// black regular type under bold names and toned verdicts, where the portable writer repeats the row.
#[test]
#[ignore = "starts Microsoft PowerPoint; MIXDOG_TEST_LIVE_OFFICE=1"]
fn powerpoint_a_row_set_table_data_adds_takes_the_type_of_the_last_row_as_the_portable_writer_repeats_it() {
    let Some(live) = Live::start() else { return };
    let source = write_deck(&live, "options.pptx", &options_deck());
    let added_row = |mode: &str| -> Value {
        let output = live.path(&format!("{mode}.pptx"));
        let opened = live.call(json!({ "action": "open", "path": source, "mode": mode, "output": output }));
        live.call(json!({
            "action": "batch",
            "session": opened["session"],
            "operations": [{
                "op": "set_table_data",
                "slide": 1,
                "shape": 1,
                "values": [["안", "판정"], ["주간 전용", "보류"], ["야간 전용", "채택"], ["외주 위탁", "보류"]]
            }]
        }));
        let slide_xml = || -> String {
            live.call(json!({ "action": "save", "session": opened["session"] }));
            let package = live.package(&output);
            package.text("ppt/slides/slide1.xml")
        };
        let last_row = |slide: &str| -> Vec<Value> {
            let rows = all_matches(r"<a:tr\b[\s\S]*?</a:tr>", slide);
            all_matches(r"<a:tc\b[\s\S]*?</a:tc>", &rows[3])
                .iter()
                .map(|cell| {
                    let run = capture(r"<a:rPr\b[^>]*?(?:/>|>[\s\S]*?</a:rPr>)", "", cell, 0).unwrap_or_default();
                    // The cell's own fill, not one of its borders' (each border line carries a fill of its own).
                    let tc_pr = strip(
                        r"<a:ln\w*\b[^>]*?(?:/>|>[\s\S]*?</a:ln\w*>)",
                        &capture(r"<a:tcPr\b[^>]*/>|<a:tcPr\b[^>]*>[\s\S]*?</a:tcPr>", "", cell, 0).unwrap_or_default(),
                    );
                    json!({
                        "bold": matches(r#"\bb="1""#, "", &run),
                        "color": capture(r#"<a:srgbClr val="([0-9A-F]{6})""#, "i", &run, 1).unwrap_or_default().to_uppercase(),
                        "fill": capture(r#"<a:solidFill>\s*<a:srgbClr val="([0-9A-F]{6})""#, "i", &tc_pr, 1).unwrap_or_default().to_uppercase()
                    })
                })
                .collect()
        };
        let added = last_row(&slide_xml());
        // The added row copied the adopted verdict's green; set_table_cell_style retones it as the hold it is.
        live.call(json!({
            "action": "batch",
            "session": opened["session"],
            "operations": [{ "op": "set_table_cell_style", "slide": 1, "shape": 1, "row": 4, "col": 2, "properties": { "fillColor": "F5ECD9", "color": "8A5A00", "bold": true } }]
        }));
        let retoned = last_row(&slide_xml());
        live.close(&opened["session"]);
        let weight = |entry: &Value| json!({ "bold": entry["bold"], "color": entry["color"] });
        json!({ "added": added.iter().map(weight).collect::<Vec<_>>(), "retoned": retoned[1] })
    };
    let office = added_row("background");
    assert_eq!(office["added"], json!([{ "bold": true, "color": "1F2933" }, { "bold": false, "color": "2E7D4F" }]));
    assert_eq!(office["retoned"], json!({ "bold": true, "color": "8A5A00", "fill": "F5ECD9" }));
    assert_eq!(added_row("portable"), office);
}

#[test]
#[ignore = "starts Microsoft PowerPoint; MIXDOG_TEST_LIVE_OFFICE=1"]
fn powerpoint_a_data_refresh_that_names_no_categories_keeps_the_charts_own_as_the_portable_writer_does() {
    let Some(live) = Live::start() else { return };
    let read = |mode: &str| -> Value {
        let name = format!("refresh-{mode}.pptx");
        let created = live.create(
            &name,
            "pptx",
            mode,
            json!([
                { "op": "add_slide", "layout": "Blank" },
                { "op": "add_chart", "slide": 1, "chartType": "column", "categories": ["2024", "2025", "2026 전망"], "series": [{ "name": "수요", "values": [21, 27, 33] }] }
            ]),
        );
        live.call(json!({
            "action": "batch",
            "session": created["session"],
            "operations": [{ "op": "set_chart_data", "slide": 1, "shape": 1, "series": [{ "name": "수요", "values": [21, 28, 35] }] }]
        }));
        live.close(&created["session"]);
        let package = live.package(&name);
        let chart = package.text(&part_like(&package, "charts", "chart"));
        let cache = |tag: &str| -> Vec<String> {
            let block = capture(&format!(r"<c:{tag}>[\s\S]*?</c:{tag}>"), "", &chart, 0).unwrap_or_default();
            super::all_groups(r"<c:v>([^<]*)</c:v>", &block, 1)
        };
        let values: Vec<f64> = cache("val").iter().map(|text| text.parse().unwrap_or(f64::NAN)).collect();
        json!({ "categories": cache("cat"), "values": values })
    };
    // Refreshed without categories, PowerPoint's own had put Item 1, Item 2, Item 3 under the bars.
    let powerpoint = read("background");
    assert_eq!(powerpoint["categories"], json!(["2024", "2025", "2026 전망"]));
    let values: Vec<f64> = items(&powerpoint["values"]).iter().map(number).collect();
    assert_eq!(values, [21.0, 28.0, 35.0]);
    assert_eq!(powerpoint, read("portable"));
}

#[test]
#[ignore = "starts Microsoft PowerPoint; MIXDOG_TEST_LIVE_OFFICE=1"]
fn powerpoint_default_layout_and_data_label_names_work_in_any_powerpoint_language() {
    let Some(live) = Live::start() else { return };
    let created = live.create(
        "layouts.pptx",
        "pptx",
        "background",
        json!([
            { "op": "add_slide", "layout": "Title Only" },
            { "op": "add_slide", "layout": "title and content" },
            {
                "op": "add_chart",
                "slide": 1,
                "chartType": "column",
                "categories": ["A", "B"],
                "series": [{ "name": "S1", "values": [1, 2] }, { "name": "S2", "values": [3, 4] }]
            }
        ]),
    );
    let labelled = live.call(json!({
        "action": "batch",
        "session": created["session"],
        "operations": [{ "op": "set_chart_data_labels", "slide": 1, "shape": 2, "position": "outside_end" }]
    }));
    assert_eq!(labelled["results"][0]["series"], "all");
    live.close(&created["session"]);
    let package = live.package("layouts.pptx");
    let layout_type = |slide: usize| -> String {
        let rels = package.text(&format!("ppt/slides/_rels/slide{slide}.xml.rels"));
        let layout = capture(r"slideLayouts/(slideLayout\d+\.xml)", "", &rels, 1).expect("the slide's layout");
        capture(r#"<p:sldLayout\b[^>]*\btype="(\w+)""#, "", &package.text(&format!("ppt/slideLayouts/{layout}")), 1).expect("the layout's type")
    };
    assert_eq!([layout_type(1), layout_type(2)], ["titleOnly", "obj"]);
    let chart = package.text(&part_like(&package, "charts", "chart"));
    assert!(all_matches(r#"<c:dLblPos val="outEnd"/>"#, &chart).len() >= 2, "both series carry the named position");
}
