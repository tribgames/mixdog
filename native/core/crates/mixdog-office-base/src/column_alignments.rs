//! `shared/column-alignments.mjs`: figures are compared down the column, so they are set against the right edge and
//! the header sits over them. A currency sign may lead the figure (₩2,400,000, $120): an invoice's amounts are figures
//! too, and so is a Korean amount whose unit is spaced from its multiplier (2.6억 원), and a change in percentage
//! points (+13%p, 22%p), which set left of the percentages beside it.

use std::sync::LazyLock;

use mixdog_js::{JsRegex, js_to_lowercase, js_trim, value_to_string};
use serde_json::Value;

use crate::values::truthy;

static NUMERIC_CELL: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"^[(\-+−]?[₩$€£¥]?\s?[\d,.\s]+(?:%p?|(?:\s?[A-Za-z가-힣원$€£¥]{1,3}){0,2})\)?$", ""));
/// A first column of 1호, 2호 is a row label with a digit in it, not a figure to compare down the column: it stays
/// left unless every entry is a bare number.
static BARE_NUMBER_CELL: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^[(\-+]?[\d,.\s]+%?\)?$", ""));
static DIGIT: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\d", ""));

fn numeric(text: &str) -> bool {
    DIGIT.is_match(text) && NUMERIC_CELL.is_match(js_trim(text))
}

fn bare_number(text: &str) -> bool {
    DIGIT.is_match(text) && BARE_NUMBER_CELL.is_match(js_trim(text))
}

/// `figureColumnAlignments(rows, columns, declared, header)`: the text alignment of each column of a table given as
/// rows of strings. A declared alignment is kept (lower-cased), a column of figures sets right, everything else left.
/// The PDF writer and a Word table that declares none read their columns the same way.
pub fn figure_column_alignments<R, S>(rows: &[R], columns: usize, declared: &[Value], header: bool) -> Vec<String>
where
    R: AsRef<[S]>,
    S: AsRef<str>,
{
    (0..columns)
        .map(|column| {
            if let Some(stated) = declared.get(column).filter(|stated| truthy(stated)) {
                return js_to_lowercase(&value_to_string(stated));
            }
            let body: Vec<&str> = rows
                .iter()
                .skip(usize::from(header))
                .map(|row| row.as_ref().get(column).map_or("", AsRef::as_ref))
                .map(js_trim)
                .filter(|cell| !cell.is_empty())
                .collect();
            if body.is_empty() {
                return "left".to_owned();
            }
            let right = if column == 0 {
                body.iter().all(|cell| bare_number(cell))
            } else {
                body.iter().filter(|cell| numeric(cell)).count() as f64 / body.len() as f64 >= 0.6
            };
            String::from(if right { "right" } else { "left" })
        })
        .collect()
}
