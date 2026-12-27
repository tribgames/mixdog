//! The formula audit of a workbook snapshot (external links, inconsistent and hard-coded formulas, double counted totals,
//! number-format drift, unmarked inputs, the checks sheet and merging into a host result) and the workbook conventions.

use mixdog_ooxml::xlsx_formula_audit::{AuditOptions, audit_xlsx_formulas, single_cell_references};
use serde_json::{Map, Value, json};

// ---- src/runtime/office/xlsx-formula-audit.test.mjs

/// A snapshot sheet whose cells carry their path.
fn sheet(name: &str, cells: &[(&str, Value)]) -> Value {
    let cells: Vec<Value> = cells
        .iter()
        .map(|(reference, entry)| {
            let mut cell = Map::new();
            cell.insert("ref".to_owned(), json!(reference));
            cell.insert("path".to_owned(), json!(format!("/sheet[{name}]/cell[{reference}]")));
            cell.extend(entry.as_object().expect("a cell").clone());
            Value::Object(cell)
        })
        .collect();
    json!({ "name": name, "path": format!("/sheet[{name}]"), "cells": cells })
}

fn with(sheet: &Value, extra: Value) -> Value {
    let mut merged = sheet.as_object().expect("a sheet").clone();
    merged.extend(extra.as_object().expect("fields").clone());
    Value::Object(merged)
}

fn audit(sheets: &[Value], profile: &str, names: &[&str], defined: &[Value]) -> Vec<mixdog_ooxml::xlsx_audit_support::Issue> {
    let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    audit_xlsx_formulas(sheets, &AuditOptions { audit_profile: profile, sheet_names: &names, defined_names: defined })
}

fn codes_at(issues: &[mixdog_ooxml::xlsx_audit_support::Issue], code: &str) -> Vec<String> {
    issues.iter().filter(|issue| issue.code == code).map(|issue| issue.path.clone()).collect()
}

#[test]
fn a_formula_reading_a_defined_name_that_links_to_another_workbook_is_an_external_link() {
    let rates = sheet(
        "Plan",
        &[
            ("B2", json!({ "formula": "=FxRate*A2", "value": 1300 })),
            ("B3", json!({ "formula": "=FxRateLocal*A3", "value": 1 })),
            ("B4", json!({ "formula": "=\"FxRate\"&A4", "value": "FxRate1" })),
            ("B5", json!({ "formula": "=Local*A5", "value": 2 })),
        ],
    );
    let defined = [
        json!({ "name": "FxRate", "refersTo": "[1]Rates!$B$2" }),
        json!({ "name": "FxRateLocal", "refersTo": "Plan!$A$1" }),
        json!({ "name": "Local", "refersTo": "Plan!$A$1" }),
    ];
    let findings = audit(std::slice::from_ref(&rates), "", &[], &defined);
    assert_eq!(codes_at(&findings, "external_link_reference"), ["/sheet[Plan]/cell[B2]"]);
    let message = &findings.iter().find(|issue| issue.code == "external_link_reference").expect("a finding").message;
    assert!(message.contains("reads FxRate, a defined name"), "{message}");
    assert!(codes_at(&audit(&[rates], "", &[], &[]), "external_link_reference").is_empty());
}

#[test]
fn a_total_whose_range_covers_a_subtotal_of_the_same_rows_is_reported_under_every_profile() {
    let doubled = sheet(
        "Ops",
        &[
            ("A1", json!({ "value": "Region" })),
            ("B2", json!({ "value": 10 })),
            ("B3", json!({ "value": 20 })),
            ("B4", json!({ "value": 30 })),
            ("B5", json!({ "formula": "SUM(B2:B4)", "value": 60 })),
            ("B6", json!({ "formula": "SUM(B2:B5)", "value": 120 })),
        ],
    );
    let issues = audit(&[doubled], "", &[], &[]);
    assert_eq!(codes_at(&issues, "subtotal_double_counted"), ["/sheet[Ops]/cell[B6]"]);
    assert!(issues.iter().find(|issue| issue.code == "subtotal_double_counted").expect("a finding").message.contains("covers B5"));
}

fn model_sheet() -> Value {
    sheet(
        "Model",
        &[
            ("A1", json!({ "value": "Growth", "style": { "bold": true } })),
            ("B1", json!({ "value": 0.05 })),
            ("B2", json!({ "value": 100 })),
            ("C2", json!({ "formula": "B2*(1+$B$1)", "value": 105 })),
            ("D2", json!({ "formula": "C2*(1+$B$1)", "value": 110.25 })),
            ("E2", json!({ "formula": "D2*1.1", "value": 121.3 })),
            ("F2", json!({ "formula": "E2*(1+$B$1)", "value": 127.3 })),
            ("G2", json!({ "formula": "F2*(1+$B$1)", "value": 133.7 })),
            ("B3", json!({ "value": 10 })),
            ("C3", json!({ "formula": "B3+1", "value": 11 })),
            ("D3", json!({ "value": 12 })),
            ("E3", json!({ "formula": "D3+1", "value": 13 })),
            ("F3", json!({ "value": 14 })),
            ("B4", json!({ "formula": "B2/B3", "value": 10 })),
            ("B5", json!({ "value": 15, "style": { "numberFormat": "0.0%" } })),
            ("B6", json!({ "value": 2024, "style": { "numberFormat": "#,##0" } })),
            ("B7", json!({ "formula": "Input Sheet!B2+'Input Sheet'!B3", "value": 3 })),
            ("B8", json!({ "formula": "'[1]Returns Analysis'!$B$2", "value": 9 })),
            ("B9", json!({ "value": 7 })),
            ("B10", json!({ "value": 8 })),
        ],
    )
}

#[test]
fn financial_model_audit_reports_modelling_discipline() {
    let model = model_sheet();
    let financial = audit(std::slice::from_ref(&model), "financial-model", &["Model", "Input Sheet"], &[]);
    assert_eq!(codes_at(&financial, "inline_constant_in_formula"), ["/sheet[Model]/cell[E2]"]);
    assert_eq!(codes_at(&financial, "formula_pattern_inconsistency"), ["/sheet[Model]/cell[E2]"]);
    assert_eq!(codes_at(&financial, "formula_inconsistency"), ["/sheet[Model]/cell[D3]"]);
    assert_eq!(codes_at(&financial, "rogue_hardcode"), ["/sheet[Model]/cell[F3]"]);
    assert_eq!(codes_at(&financial, "unguarded_division"), ["/sheet[Model]/cell[B4]"]);
    assert_eq!(codes_at(&financial, "percentage_stored_as_whole"), ["/sheet[Model]/cell[B5]"]);
    assert_eq!(codes_at(&financial, "year_with_thousands_separator"), ["/sheet[Model]/cell[B6]"]);
    assert_eq!(codes_at(&financial, "unquoted_sheet_reference"), ["/sheet[Model]/cell[B7]"]);
    assert_eq!(codes_at(&financial, "external_link_reference"), ["/sheet[Model]/cell[B8]"]);
    assert_eq!(codes_at(&financial, "input_cells_unmarked"), ["/sheet[Model]"]);
    assert_eq!(financial.iter().find(|issue| issue.code == "input_cells_unmarked").expect("a finding").severity, "info");
}

#[test]
fn a_pasted_result_between_the_formulas_of_a_downward_schedule_is_the_break_in_it() {
    let downward = sheet(
        "Schedule",
        &[
            ("A1", json!({ "value": "분기", "dataType": "text" })),
            ("B1", json!({ "value": "매출", "dataType": "text" })),
            ("C1", json!({ "value": "누계", "dataType": "text" })),
            ("A2", json!({ "value": "1분기", "dataType": "text" })),
            ("B2", json!({ "value": 100 })),
            ("C2", json!({ "formula": "SUM($B$2:B2)", "value": 100 })),
            ("A3", json!({ "value": "2분기", "dataType": "text" })),
            ("B3", json!({ "value": 110 })),
            ("C3", json!({ "formula": "SUM($B$2:B3)", "value": 210 })),
            ("A4", json!({ "value": "3분기", "dataType": "text" })),
            ("B4", json!({ "value": 120 })),
            ("C4", json!({ "value": 330 })),
            ("A5", json!({ "value": "4분기", "dataType": "text" })),
            ("B5", json!({ "value": 130 })),
            ("C5", json!({ "formula": "SUM($B$2:B5)", "value": 460 })),
        ],
    );
    let schedule = audit(&[downward], "financial-model", &["Schedule"], &[]);
    assert_eq!(codes_at(&schedule, "formula_inconsistency"), ["/sheet[Schedule]/cell[C4]"]);
    assert!(codes_at(&schedule, "rogue_hardcode").is_empty());
}

#[test]
fn numbers_stored_as_text_are_reported_but_a_year_written_as_text_is_not() {
    let textual = sheet(
        "Text",
        &[
            ("A2", json!({ "value": "1,234", "dataType": "text" })),
            ("B2", json!({ "value": "15%", "dataType": "text" })),
            ("C2", json!({ "value": "2024", "dataType": "text" })),
            ("D2", json!({ "value": "Q1 2024", "dataType": "text" })),
            ("E2", json!({ "value": "42" })),
        ],
    );
    assert_eq!(codes_at(&audit(&[textual], "", &[], &[]), "number_stored_as_text"), ["/sheet[Text]/cell[A2]", "/sheet[Text]/cell[B2]"]);
}

#[test]
fn financial_model_audit_flags_a_single_reference_past_the_populated_extent_never_a_range_or_another_sheet() {
    let found: Vec<String> = single_cell_references("=SUM(B2:B9)/B10+'Other Sheet'!Z99+Other!C40+$D$3").into_iter().map(|entry| entry.reference).collect();
    assert_eq!(found, ["B10", "D3"]);
    let model = sheet(
        "Model",
        &[
            ("A1", json!({ "value": "Revenue", "dataType": "text" })),
            ("B1", json!({ "value": 100 })),
            ("B2", json!({ "value": 110 })),
            ("B3", json!({ "value": 120 })),
            ("C3", json!({ "formula": "SUM(B1:B100)", "value": 330 })),
            // The populated extent ends at row 5, column C: B6 is one row past it, D2 one column.
            ("C4", json!({ "formula": "B6*2", "value": 0 })),
            ("C5", json!({ "formula": "Other!Z99+D2", "value": 0 })),
        ],
    );
    let findings = audit(std::slice::from_ref(&model), "financial-model", &[], &[]);
    assert_eq!(codes_at(&findings, "formula_reads_beyond_data"), ["/sheet[Model]/cell[C4]", "/sheet[Model]/cell[C5]"]);
    assert!(findings.iter().find(|issue| issue.path.ends_with("[C4]")).expect("a finding").message.contains("reads B6,"));
    assert!(findings.iter().find(|issue| issue.path.ends_with("[C5]")).expect("a finding").message.contains("reads D2,"));
    assert!(!audit(&[model], "", &[], &[]).iter().any(|issue| issue.code == "formula_reads_beyond_data"));
}

fn notes_model() -> Value {
    sheet(
        "Model",
        &[
            ("B1", json!({ "value": 0.05, "note": "user brief 2026-09-06" })),
            ("B2", json!({ "value": 100 })),
            ("C2", json!({ "formula": "B2*(1+$B$1)", "value": 105 })),
            ("E9", json!({ "value": 42 })),
        ],
    )
}

fn checks_sheet() -> Value {
    with(
        &sheet(
            "Checks",
            &[
                ("A1", json!({ "value": "Revenue ties" })),
                ("B1", json!({ "formula": "ROUND(Model!C2-105,2)=0", "value": true })),
                ("B2", json!({ "formula": "Model!B2=99", "cachedValue": false, "value": false })),
                ("B3", json!({ "value": 3 })),
            ],
        ),
        json!({ "notes": [{ "cell": "B3", "text": "count of checks" }] }),
    )
}

#[test]
fn financial_model_audit_reads_notes_and_the_checks_sheet() {
    let findings = audit(&[notes_model(), checks_sheet()], "financial-model", &[], &[]);
    assert_eq!(codes_at(&findings, "hardcode_missing_source"), ["/sheet[Model]/cell[B2]"]);
    assert_eq!(codes_at(&findings, "failed_check"), ["/sheet[Checks]/cell[B2]"]);
}

#[test]
fn portable_formulas_quote_multi_word_sheet_names_and_prefix_post_2007_functions() {
    use mixdog_ooxml::xlsx_contract::{normalize_xlsx_formula, quote_unquoted_sheet_references};
    let names: Vec<String> = ["Summary", "Input Sheet", "O'Brien"].iter().map(|name| (*name).to_owned()).collect();
    let normalize = |formula: &str| normalize_xlsx_formula(&json!(formula), "", Some(names.as_slice())).expect("a formula");
    assert_eq!(normalize("=Input Sheet!B2+'Input Sheet'!B3&\"Input Sheet!\""), "'Input Sheet'!B2+'Input Sheet'!B3&\"Input Sheet!\"");
    assert_eq!(normalize("=O'Brien!A1"), "'O''Brien'!A1");
    assert_eq!(normalize("=Summary!A1+IFS(A1>0,1,TRUE,0)"), "Summary!A1+_xlfn.IFS(A1>0,1,TRUE,0)");
    // Without a sheet list (an Excel session) a multi-word token before `!` and a reference is still a sheet name.
    assert_eq!(quote_unquoted_sheet_references("=SUM(Data 2024!A1:A5)+My Sheet!$B$2+Plan!C1"), "=SUM('Data 2024'!A1:A5)+'My Sheet'!$B$2+Plan!C1");
    assert_eq!(quote_unquoted_sheet_references("=SUM(A1:C3 Sheet2!B2:D4)&\"My Sheet!A1\""), "=SUM(A1:C3 Sheet2!B2:D4)&\"My Sheet!A1\"");
    assert_eq!(quote_unquoted_sheet_references("=IF(A1=\"x\", Sheet2!B1, 'Input Sheet'!B1)"), "=IF(A1=\"x\", Sheet2!B1, 'Input Sheet'!B1)");
}
