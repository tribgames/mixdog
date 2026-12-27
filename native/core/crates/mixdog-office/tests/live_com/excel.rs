//! The `[excel]` profile: persistent Excel sessions, and what Excel reads and writes as the portable reader and writer do.

use serde_json::{Value, json};

use super::{Live, items, matches, number, stringify, wait_for_process_exit};

#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn excel_a_background_session_opens_no_window_and_preserves_utf8_text() {
    let Some(live) = Live::start() else { return };
    let background = live.call(json!({ "action": "create", "path": live.path("background-한글.xlsx"), "format": "xlsx", "mode": "background" }));
    assert_eq!(background["mode"], "background");
    assert_eq!(background["ownership"], "owned");
    assert_ne!(background["visible"], true, "a background session opens no window");
    let session = background["session"].clone();

    let batch = live.call(json!({
        "action": "batch",
        "session": session,
        "operations": [
            { "op": "set_cell", "sheet": "Sheet1", "cell": "A1", "value": "하이하이하이" },
            { "op": "set_cell", "sheet": "Sheet1", "cell": "B1", "value": 21 },
            { "op": "set_range", "sheet": "Sheet1", "range": "C1:D1", "values": [[true, 22.5]] },
            { "op": "append_row", "sheet": "Sheet1", "values": ["추가 행", 23] },
            { "op": "add_validation", "sheet": "Sheet1", "range": "E1:E3", "formula1": "Yes,No", "inputMessage": "Choose a value" },
            { "op": "freeze_panes", "sheet": "Sheet1", "row": 2 },
            { "op": "set_sheet_view", "sheet": "Sheet1", "showGridlines": false, "zoom": 95 }
        ]
    }));
    let isolation = &batch["backgroundIsolation"];
    assert_eq!(isolation["observedVisibleWindows"], json!([]), "{}", stringify(&batch));
    assert_eq!(isolation["hiddenWindows"], 0, "{}", stringify(&batch));
    assert_eq!(isolation["focusRestorations"], 0, "{}", stringify(&batch));
    assert_eq!(isolation["ownedForeground"], false, "{}", stringify(&batch));

    let get = |target: &str| live.call(json!({ "action": "get", "session": session, "target": target }));
    assert_eq!(get("/sheet[Sheet1]/cell[A1]")["element"]["value"], "하이하이하이");
    assert_eq!(get("/sheet[Sheet1]/cell[B1]")["element"]["value"], 21);
    assert_eq!(get("/sheet[Sheet1]/cell[D1]")["element"]["value"], 22.5);
    assert_eq!(get("/sheet[Sheet1]/cell[B2]")["element"]["value"], 23);
    let validated = live.call(json!({ "action": "snapshot", "session": session }));
    let sheet = &validated["document"]["sheets"][0];
    assert_eq!(sheet["validationCount"], 1);
    assert_eq!(sheet["validations"][0]["ranges"], json!(["E1:E3"]));
    assert_eq!(sheet["validations"][0]["type"], "list");
    assert_eq!(sheet["validations"][0]["formula1"], "\"Yes,No\"");

    let validation = live.call(json!({ "action": "validate", "session": session }));
    assert_eq!(validation["ok"], true, "{}", stringify(&validation));
    assert_eq!(validation["native"]["opened"], true);
    live.close(&session);
}

#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn excel_inserting_a_row_moves_the_formula_references_below_it() {
    let Some(live) = Live::start() else { return };
    let created = live.create("rows.xlsx", "xlsx", "background", json!([{ "op": "set_cell", "sheet": "Sheet1", "cell": "B2", "value": 23 }]));
    let session = created["session"].clone();
    live.call(json!({
        "action": "batch",
        "session": session,
        "operations": [
            { "op": "set_formula", "sheet": "Sheet1", "cell": "G2", "formula": "=B2*2" },
            { "op": "insert_rows", "sheet": "Sheet1", "row": 2, "count": 1 },
            { "op": "merge_cells", "sheet": "Sheet1", "range": "H1:I1" },
            { "op": "unmerge_cells", "sheet": "Sheet1", "range": "H1:I1" },
            { "op": "define_name", "name": "MixdogInput", "refersTo": "Sheet1!$B$1" },
            { "op": "set_hyperlink", "sheet": "Sheet1", "cell": "J1", "address": "https://mix.dog", "text": "Mixdog" }
        ]
    }));
    let shifted = live.call(json!({ "action": "get", "session": session, "target": "/sheet[Sheet1]/cell[G3]" }));
    assert!(matches("B3", "", shifted["element"]["formula"].as_str().unwrap_or_default()));
    live.call(json!({ "action": "batch", "session": session, "operations": [{ "op": "delete_rows", "sheet": "Sheet1", "row": 2, "count": 1 }] }));
    live.close(&session);
}

#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn excel_issues_report_a_formula_error_and_the_financial_model_audit_covers_every_cell() {
    let Some(live) = Live::start() else { return };
    let created = live.create(
        "audit.xlsx",
        "xlsx",
        "background",
        json!([
            { "op": "set_formula", "sheet": "Sheet1", "cell": "A1501", "formula": "=1/0" },
            { "op": "set_cell", "sheet": "Sheet1", "cell": "B1501", "value": 99 },
            { "op": "add_sheet", "name": "Checks" },
            { "op": "set_cell", "sheet": "Checks", "cell": "A1", "value": "Tie-out" },
            { "op": "set_formula", "sheet": "Checks", "cell": "B1", "formula": "=1=2" }
        ]),
    );
    let session = created["session"].clone();
    let formula_issues = live.call(json!({ "action": "issues", "session": session }));
    assert!(items(&formula_issues["issues"]).iter().any(|issue| issue["code"] == "formula_error" && issue["path"] == "/sheet[Sheet1]/cell[A1501]"));
    let audit = live.call(json!({ "action": "issues", "session": session, "auditProfile": "financial-model" }));
    assert_eq!(audit["auditCoverage"]["mode"], "full");
    assert_eq!(audit["auditCoverage"]["complete"], true);
    assert_eq!(audit["auditCoverage"]["scannedCells"], audit["auditCoverage"]["totalCells"]);
    assert!(items(&audit["issues"]).iter().any(|issue| issue["code"] == "hardcode_missing_source" && issue["path"] == "/sheet[Sheet1]/cell[B1501]"));
    assert!(items(&audit["issues"]).iter().any(|issue| issue["code"] == "failed_check" && issue["path"] == "/sheet[Checks]/cell[B1]"));
    live.close(&session);
}

#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn excel_a_snapshot_over_the_size_asked_for_comes_back_in_pages_not_as_a_text_preview() {
    let Some(live) = Live::start() else { return };
    let created = live.create(
        "paged.xlsx",
        "xlsx",
        "background",
        json!([
            { "op": "set_cell", "sheet": "Sheet1", "cell": "A1", "value": "하이하이하이" },
            { "op": "set_cell", "sheet": "Sheet1", "cell": "B1", "value": 21 },
            { "op": "set_formula", "sheet": "Sheet1", "cell": "G2", "formula": "=B1*2" },
            { "op": "set_hyperlink", "sheet": "Sheet1", "cell": "J1", "address": "https://mix.dog", "text": "Mixdog" },
            { "op": "set_cell", "sheet": "Sheet1", "cell": "B1501", "value": 99 }
        ]),
    );
    let session = created["session"].clone();
    let compact = live.call(json!({ "action": "snapshot", "session": session, "sheet": "Sheet1", "limit": 10_000, "maxChars": 100_000 }));
    let compact_sheet = &compact["document"]["sheets"][0];
    assert_eq!(compact_sheet["representation"], "row-blocks");
    assert_eq!(items(&compact_sheet["cells"]).len(), 0, "row blocks carry the cells");
    let narrow = live.call(json!({ "action": "snapshot", "session": session, "maxChars": 4000 }));
    assert!(narrow["preview"].is_null(), "{}", &stringify(&narrow)[..400.min(stringify(&narrow).len())]);
    assert!(narrow["document"]["sheets"].is_array());
    assert!(stringify(&narrow).encode_utf16().count() <= 4000 + 2000, "the page fits the size the caller asked for");
    assert!(!items(&compact_sheet["rowBlocks"]).is_empty());
    assert_eq!(compact["document"]["pagination"]["scanned"], 10_000);
    assert_eq!(compact_sheet["rowBlocks"][0]["values"][0][0], "하이하이하이");
    live.close(&session);
}

#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn excel_a_failed_batch_leaves_the_document_as_it_was() {
    let Some(live) = Live::start() else { return };
    let created = live.create("atomic.xlsx", "xlsx", "background", json!([{ "op": "set_cell", "sheet": "Sheet1", "cell": "A1", "value": "하이하이하이" }]));
    let session = created["session"].clone();
    let failed = live.raw(json!({
        "action": "batch",
        "session": session,
        "operations": [
            { "op": "set_cell", "sheet": "Sheet1", "cell": "A1", "value": "복원되어야 함" },
            { "op": "unsupported_operation" }
        ]
    }));
    assert_eq!(failed["isError"], true);
    let kept = live.call(json!({ "action": "get", "session": session, "target": "/sheet[Sheet1]/cell[A1]" }));
    assert_eq!(kept["element"]["value"], "하이하이하이");
    live.close(&session);
}

#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn excel_a_rolled_back_transaction_restores_the_cell_it_changed() {
    let Some(live) = Live::start() else { return };
    let created = live.create("rollback.xlsx", "xlsx", "background", json!([{ "op": "set_cell", "sheet": "Sheet1", "cell": "A1", "value": "하이하이하이" }]));
    let session = created["session"].clone();
    live.call(json!({ "action": "begin", "session": session }));
    live.call(
        json!({ "action": "batch", "session": session, "operations": [{ "op": "set_cell", "sheet": "Sheet1", "cell": "A1", "value": "트랜잭션 임시값" }] }),
    );
    let diff = live.call(json!({ "action": "diff", "session": session }));
    assert!(number(&diff["transaction"]["diff"]["summary"]["modified"]) > 0.0);
    live.call(json!({ "action": "rollback", "session": session }));
    let restored = live.call(json!({ "action": "get", "session": session, "target": "/sheet[Sheet1]/cell[A1]" }));
    assert_eq!(restored["element"]["value"], "하이하이하이");
    live.close(&session);
}

#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn excel_a_visible_session_is_reused_by_a_second_open_and_ends_with_its_process() {
    let Some(live) = Live::start() else { return };
    let visible_path = live.path("visible-한글.xlsx");
    let visible = live.call(json!({ "action": "create", "path": visible_path, "format": "xlsx", "mode": "visible" }));
    assert_eq!(visible["mode"], "visible");
    assert_eq!(visible["ownership"], "owned");
    assert_eq!(visible["visible"], true);
    assert!(number(&visible["appPid"]) > 0.0);
    assert!(number(&visible["windowHwnd"]) > 0.0);

    let reused = live.call(json!({ "action": "open", "path": visible_path, "mode": "visible" }));
    assert_eq!(reused["session"], visible["session"]);
    assert_eq!(reused["reused"], true);

    live.call(json!({
        "action": "batch",
        "session": visible["session"],
        "operations": [{ "op": "set_cell", "sheet": "Sheet1", "cell": "A1", "value": "한글-日本語-中文" }],
        "save": true
    }));
    let visible_cell = live.call(json!({ "action": "get", "session": visible["session"], "target": "/sheet[Sheet1]/cell[A1]" }));
    assert_eq!(visible_cell["element"]["value"], "한글-日本語-中文");
    let visible_snapshot = live.call(json!({ "action": "snapshot", "session": visible["session"] }));
    assert_eq!(visible_snapshot["document"]["selection"]["available"], true);
    assert_eq!(visible_snapshot["document"]["selection"]["sheet"], "Sheet1");
    assert!(matches(r"^/sheet\[Sheet1\]/range\[", "", visible_snapshot["document"]["selection"]["target"].as_str().unwrap_or_default()));
    live.call(json!({
        "action": "batch",
        "session": visible["session"],
        "operations": [{
            "op": "add_provenance",
            "sheet": "Sheet1",
            "cell": "A1",
            "source": { "document": "source-model.xlsx", "target": "/sheet[Inputs]/cell[C3]", "label": "Revenue" }
        }]
    }));
    let sourced = live.call(json!({ "action": "snapshot", "session": visible["session"] }));
    assert!(matches(
        r"Source: source-model\.xlsx#/sheet\[Inputs\]/cell\[C3\]",
        "",
        sourced["document"]["sheets"][0]["notes"][0]["text"].as_str().unwrap_or_default()
    ));

    live.call(json!({ "action": "close", "session": visible["session"], "save": true }));
    assert!(wait_for_process_exit(visible["appPid"].as_u64().expect("appPid")));
}

#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn excel_a_text_excel_would_type_as_a_date_a_number_or_a_truth_value_stays_text() {
    let Some(live) = Live::start() else { return };
    let texts = [
        "1",
        "1,234",
        "12,345.6",
        "15%",
        "12.5%",
        "-500000",
        ".5",
        "007",
        "1-1",
        "1/2",
        "2026/10/05",
        "2026-10-05",
        "1e3",
        "(100)",
        "10:30",
        "TRUE",
        "#N/A",
        "214-86-12345",
    ];
    let operations = json!([
        { "op": "set_style", "range": "B1", "properties": { "numberFormat": "0.0" } },
        { "op": "set_range", "range": format!("A1:A{}", texts.len()), "values": texts.iter().map(|text| json!([text])).collect::<Vec<_>>() },
        { "op": "set_cell", "cell": "B1", "value": "3-4" },
        { "op": "set_cell", "cell": "B2", "value": "2,500" },
        { "op": "append_row", "values": ["1-3", "7", "9%"] }
    ]);
    let read = |mode: &str| -> Vec<Value> {
        let created = live.create(&format!("typed-{mode}.xlsx"), "xlsx", mode, operations.clone());
        let snapshot = live.call(json!({
            "action": "snapshot",
            "session": created["session"],
            "sheet": "Sheet1",
            "range": format!("A1:C{}", texts.len() + 1),
            "includeStyles": true
        }));
        live.close(&created["session"]);
        items(&snapshot["document"]["sheets"][0]["cells"])
            .iter()
            .map(|cell| json!([cell["ref"], cell["value"], cell["style"]["numberFormat"].as_str().unwrap_or("")]))
            .collect()
    };
    let excel = read("background");
    let cell = |reference: &str| excel.iter().find(|entry| entry[0] == reference).unwrap_or_else(|| panic!("no cell {reference}")).clone();
    // "1-1" as an item number, a fraction, a slashed date, an exponent, a time, a truth value, and an error stay text, under the
    // format their cell had ('0.0' on B1).
    for reference in ["A8", "A9", "A10", "A11", "A13", "A14", "A15", "A16", "A17", "A18", "A19"] {
        assert!(cell(reference)[1].is_string(), "{}", stringify(&cell(reference)));
    }
    assert_eq!(cell("B1"), json!(["B1", "3-4", "0.0"]));
    assert_eq!(cell("A2"), json!(["A2", 1234, "#,##0"]));
    assert_eq!(cell("A5"), json!(["A5", 0.125, "0.00%"]));
    assert_eq!(cell("A12"), json!(["A12", 46300, "yyyy-mm-dd"]));
    assert_eq!(excel, read("portable"));
}

// The Excel snapshot reads a sheet's values and formulas in one array each and settles "nothing withheld" with one question (its
// visible cells are the whole range); only otherwise are rows and columns walked. EntireRow.Hidden reads False on a range whose
// rows are mixed, and taken for that answer it reported a hidden row and column as shown.
#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn excel_the_snapshot_names_hidden_rows_and_columns_and_reads_formulas_from_the_sheet() {
    let Some(live) = Live::start() else { return };
    let created = live.create(
        "withheld.xlsx",
        "xlsx",
        "background",
        json!([
            { "op": "set_range", "sheet": "Sheet1", "range": "A1:C3", "values": [["지역", "매출", "비고"], ["서울", 120, "본사"], ["부산", 80, "허브"]] },
            { "op": "set_cell", "sheet": "Sheet1", "cell": "A4", "value": "합계" },
            { "op": "set_formula", "sheet": "Sheet1", "cell": "B4", "formula": "=SUM(B2:B3)" }
        ]),
    );
    let read = || -> Value {
        let snapshot = live.call(json!({ "action": "snapshot", "session": created["session"], "sheet": "Sheet1" }));
        items(&snapshot["document"]["sheets"]).iter().find(|entry| entry["name"] == "Sheet1").cloned().unwrap_or(Value::Null)
    };
    let shown = read();
    // Nothing withheld reads absent, as the portable reader answers it.
    let or_empty = |value: &Value| if value.is_null() { json!([]) } else { value.clone() };
    assert_eq!(json!([or_empty(&shown["hiddenRows"]), or_empty(&shown["hiddenColumns"])]), json!([[], []]));
    let fourth: Vec<Value> = items(&shown["cells"])
        .iter()
        .map(|cell| json!([cell["ref"], cell["value"], if cell["formula"].is_null() { Value::Null } else { cell["formula"].clone() }]))
        .filter(|entry| entry[0].as_str().is_some_and(|reference| reference.ends_with('4')))
        .collect();
    assert_eq!(Value::Array(fourth), json!([["A4", "합계", null], ["B4", 200, "=SUM(B2:B3)"]]));
    live.call(json!({
        "action": "batch",
        "session": created["session"],
        "operations": [
            { "op": "set_column_visibility", "sheet": "Sheet1", "column": "C", "visible": false },
            { "op": "set_row_visibility", "sheet": "Sheet1", "row": 3, "visible": false }
        ]
    }));
    let withheld = read();
    assert_eq!(json!([withheld["hiddenRows"], withheld["hiddenColumns"]]), json!([[3], ["C"]]));
    live.close(&created["session"]);
}

#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn excel_copy_sheet_copies_and_insert_columns_takes_a_column_letter() {
    let Some(live) = Live::start() else { return };
    let created =
        live.create("sheets.xlsx", "xlsx", "background", json!([{ "op": "set_range", "sheet": "Sheet1", "range": "A1:B2", "values": [["a", "b"], [1, 2]] }]));
    let edited = live.call(json!({
        "action": "batch",
        "session": created["session"],
        "operations": [{ "op": "copy_sheet", "sheet": "Sheet1", "name": "사본" }, { "op": "insert_columns", "sheet": "Sheet1", "column": "B", "count": 1 }]
    }));
    let result_of = |op: &str| items(&edited["results"]).iter().find(|result| result["op"] == op).cloned().unwrap_or(Value::Null);
    assert_eq!(result_of("copy_sheet")["sheet"], "사본");
    assert_eq!(result_of("insert_columns")["column"], 2);
    let missing = live.refused(json!({ "action": "batch", "session": created["session"], "operations": [{ "op": "delete_sheet", "sheet": "없는 시트" }] }));
    assert!(matches(r"Worksheet not found: 없는 시트", "", &missing), "{missing}");
    live.close(&created["session"]);
}
