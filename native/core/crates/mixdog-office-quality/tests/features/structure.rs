//! The structure review of a document snapshot: what it reports for a Word document, a workbook and a deck, in the order
//! and wording a person fixing the document reads.

use mixdog_office_quality::structure::review_office_structure;
use serde_json::{Value, json};

fn codes(issues: &[Value]) -> Vec<&str> {
    issues.iter().map(|issue| issue["code"].as_str().expect("code")).collect()
}

fn only<'a>(issues: &'a [Value], code: &str) -> Vec<&'a Value> {
    issues.iter().filter(|issue| issue["code"] == code).collect()
}

fn cell(reference: &str, value: Value) -> Value {
    json!({ "ref": reference, "value": value })
}

fn bold_cell(reference: &str, value: Value) -> Value {
    json!({ "ref": reference, "value": value, "style": { "bold": true } })
}

fn xlsx(sheet: Value) -> Vec<Value> {
    let mut sheet = sheet;
    sheet["name"] = json!("Data");
    review_office_structure(Some("xlsx"), &json!({ "sheets": [sheet] }), "")
}

#[test]
fn an_error_value_in_a_cell_is_an_error_at_that_cell() {
    let issues = xlsx(json!({ "cells": [cell("B2", json!("#DIV/0!")), cell("B3", json!("#N/A"))] }));
    assert_eq!(codes(&issues), ["formula_error", "formula_error"]);
    assert_eq!(issues[0]["severity"], "error");
    assert_eq!(issues[0]["path"], "/sheet[Data]/cell[B2]");
    assert_eq!(issues[0]["message"], "Formula evaluates to #DIV/0!.");
}

#[test]
fn a_total_row_must_be_set_apart_and_a_chart_must_not_plot_it() {
    let cells = json!([bold_cell("A1", json!("Item")), cell("A2", json!("Rent")), cell("B2", json!(100)), cell("A3", json!("Total")), cell("B3", json!(100))]);
    let issues = xlsx(json!({ "cells": cells, "charts": [{ "series": [{ "formula": "Data!$B$2:$B$3" }] }] }));
    let unmarked = only(&issues, "total_row_unmarked");
    assert_eq!(unmarked.len(), 1);
    assert_eq!(unmarked[0]["path"], "/sheet[Data]/cell[A3]");
    assert_eq!(unmarked[0]["message"], "The \"Total\" row is set like the rows it sums; set it bold with a rule above (set_style bold, borders.top).");
    let plotted = only(&issues, "chart_includes_total_row");
    assert_eq!(plotted.len(), 1);
    assert_eq!(plotted[0]["message"], "Chart source includes total or subtotal row 3; separate summary rows from comparison series.");
    assert_eq!(plotted[0]["path"], "/sheet[Data]/chart");
    let marked = json!([cell("A2", json!("Rent")), bold_cell("A3", json!("Total"))]);
    assert!(only(&xlsx(json!({ "cells": marked })), "total_row_unmarked").is_empty());
}

#[test]
fn a_chart_that_stops_a_row_short_of_its_data_is_reported() {
    let cells: Vec<Value> = (2..=6).map(|n| cell(&format!("B{n}"), json!(n * 10))).collect();
    let short = xlsx(json!({ "cells": cells, "charts": [{ "series": [{ "formula": "Data!$B$2:$B$5" }] }] }));
    let found = only(&short, "chart_stops_short_of_data");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["message"], "Chart source stops at row 5 while the columns it reads hold data through row 6; widen the series range.");
    let whole = xlsx(json!({ "cells": cells, "charts": [{ "series": [{ "formula": "Data!$B$2:$B$6" }] }] }));
    assert!(only(&whole, "chart_stops_short_of_data").is_empty());
}
