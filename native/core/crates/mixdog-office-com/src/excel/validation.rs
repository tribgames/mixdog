//! Data validation blocks and formula lineage (`Excel-ValidationRule`, `Excel-ValidationBlocks`, `Excel-FormulaPrecedents`,
//! `Excel-FormulaLineage`).

use crate::com::Result;
use crate::com::Value as Com;
use crate::ps::Value;
use crate::ps::convert;
use crate::ps::payload;

use super::cells::attempt;
use super::cells::get_with;
use super::cells::int_of;
use super::cells::is_null_or_dbnull;
use super::cells::ordered;
use super::cells::string_of;

/// The bounds of the portable reader's walk of a validated area.
const MAX_ROWS: i32 = 512;
const MAX_COLUMNS: i32 = 64;

/// `Excel-ValidationRule`: the one rule a range holds throughout (`type|operator|formula1|formula2`), or `None` when its
/// cells hold different ones: Excel answers a mixed range's validation with nothing rather than an error.
pub(super) fn validation_rule(range: &Com) -> Result<Option<String>> {
    let validation = range.member("Validation")?;
    // Excel refuses the type of a range whose cells hold different rules, and of a cell that holds none (0x800A03EC). The
    // PowerShell host read a property that could not be got as nothing, which is what "no one rule" is here.
    let Ok(kind) = validation.member("Type") else { return Ok(None) };
    if is_null_or_dbnull(&kind) {
        return Ok(None);
    }
    let operator = attempt(|| int_of(&validation.member("Operator")?)).unwrap_or(0);
    let formula1 = attempt(|| Ok(string_of(&validation.member("Formula1")?))).unwrap_or_default();
    let formula2 = attempt(|| Ok(string_of(&validation.member("Formula2")?))).unwrap_or_default();
    Ok(Some(format!("{}|{operator}|{formula1}|{formula2}", int_of(&kind)?)))
}

/// One run of cells that hold the same rule.
struct Run {
    rule: Option<String>,
    top: i32,
    bottom: i32,
    left: i32,
    right: i32,
}

/// `Excel-ValidationBlocks`: SpecialCells joins validated cells that touch into one area, so a list in B beside a number
/// rule in C reads back as one list over both. An area whose cells differ is split by column, a mixed column by cell, and
/// neighbouring runs that hold the same rule over the same rows are joined again; the bounds are the portable reader's
/// (512 x 64).
pub(super) fn validation_blocks(sheet: &Com, area: &Com) -> Result<Vec<Com>> {
    if validation_rule(area)?.is_some() {
        return Ok(vec![area.clone()]);
    }
    let top = int_of(&area.member("Row")?)?;
    let bottom = top + super::cells::min_int(int_of(&area.member("Rows")?.member("Count")?)?, MAX_ROWS)? - 1;
    let left = int_of(&area.member("Column")?)?;
    let right = left + super::cells::min_int(int_of(&area.member("Columns")?.member("Count")?)?, MAX_COLUMNS)? - 1;
    let item = |row: i32, column: i32| -> Result<Com> {
        let cells = sheet.member("Cells")?;
        get_with(&cells, "Item", &[Com::I4(row), Com::I4(column)])
    };
    let span = |first_row: i32, first_column: i32, last_row: i32, last_column: i32| -> Result<Com> {
        let from = item(first_row, first_column)?;
        let to = item(last_row, last_column)?;
        get_with(sheet, "Range", &[from, to])
    };
    let mut runs: Vec<Run> = Vec::new();
    for column in left..=right {
        let mut column_runs: Vec<Run> = Vec::new();
        let rule = validation_rule(&span(top, column, bottom, column)?)?;
        if rule.is_some() {
            column_runs.push(Run { rule, top, bottom, left: column, right: column });
        } else {
            for row in top..=bottom {
                let cell_rule = validation_rule(&item(row, column)?)?;
                let continues = column_runs.last().is_some_and(|last| last.rule == cell_rule);
                if continues {
                    if let Some(last) = column_runs.last_mut() {
                        last.bottom = row;
                    }
                } else {
                    column_runs.push(Run { rule: cell_rule, top: row, bottom: row, left: column, right: column });
                }
            }
        }
        for run in column_runs {
            let joined = runs.iter().position(|open| open.right == column - 1 && open.rule == run.rule && open.top == run.top && open.bottom == run.bottom);
            match joined {
                Some(at) => runs[at].right = column,
                None => runs.push(Run { rule: run.rule, top: run.top, bottom: run.bottom, left: column, right: column }),
            }
        }
    }
    let mut blocks = Vec::with_capacity(runs.len());
    for run in &runs {
        blocks.push(span(run.top, run.left, run.bottom, run.right)?);
    }
    Ok(blocks)
}

fn is_formula_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '.')
}

fn parse_formula_cell_at(formula: &str, pos: usize) -> Option<(String, usize)> {
    let bytes = formula.as_bytes();
    let mut i = pos;
    if i < bytes.len() && bytes[i] == b'$' {
        i += 1;
    }
    let col_start = i;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        i += 1;
    }
    let col_len = i - col_start;
    if !(1..=3).contains(&col_len) {
        return None;
    }
    let col = formula[col_start..i].to_ascii_uppercase();
    let mut col_num = 0u32;
    for b in col.bytes() {
        col_num = col_num * 26 + u32::from(b - b'A' + 1);
    }
    if col_num == 0 || col_num > 16_384 {
        return None;
    }
    if i < bytes.len() && bytes[i] == b'$' {
        i += 1;
    }
    let row_start = i;
    if i >= bytes.len() || !bytes[i].is_ascii_digit() || bytes[i] == b'0' {
        return None;
    }
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let row: u32 = formula[row_start..i].parse().ok()?;
    if row == 0 || row > 1_048_576 {
        return None;
    }
    if let Some(next) = formula[i..].chars().next()
        && (is_formula_ident_char(next) || matches!(next, '!' | '('))
    {
        return None;
    }
    Some((format!("{col}{row}"), i))
}

/// `Excel-FormulaPrecedents`: the cells and ranges a formula names, once each (ignoring string literals, function names,
/// and error literals; the key compared ignoring case), on the sheet written before the `!` or else the current one.
pub(super) fn formula_precedents(formula: &str, current_sheet: &str) -> Vec<Value> {
    let bytes = formula.as_bytes();
    let mut seen: Vec<String> = Vec::new();
    let mut output = Vec::new();
    let mut push_ref = |sheet: &str, reference: String, is_range: bool| {
        let key = format!("{sheet}!{reference}");
        if seen.iter().any(|known| payload::names_equal(known, &key)) {
            return;
        }
        seen.push(key);
        let kind = if is_range { "range" } else { "cell" };
        output.push(ordered(vec![
            ("sheet", Value::string(sheet)),
            ("ref", Value::String(reference.clone())),
            ("path", Value::String(format!("/sheet[{sheet}]/{kind}[{reference}]"))),
        ]));
    };
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'"' {
                        i += 1;
                        if i < bytes.len() && bytes[i] == b'"' {
                            i += 1;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
            }
            b'\'' => {
                i += 1;
                let mut sheet = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    let ch = formula[i..].chars().next().unwrap();
                    if ch == '\'' {
                        i += 1;
                        if i < bytes.len() && bytes[i] == b'\'' {
                            sheet.push('\'');
                            i += 1;
                            continue;
                        }
                        closed = true;
                        break;
                    }
                    sheet.push(ch);
                    i += ch.len_utf8();
                }
                if closed && i < bytes.len() && bytes[i] == b'!' {
                    i += 1;
                    if let Some((first, next)) = parse_formula_cell_at(formula, i) {
                        if bytes.get(next) == Some(&b':')
                            && let Some((second, after)) = parse_formula_cell_at(formula, next + 1)
                        {
                            push_ref(&sheet, format!("{first}:{second}"), true);
                            i = after;
                        } else {
                            push_ref(&sheet, first, false);
                            i = next;
                        }
                    }
                }
            }
            b'#' => {
                i += 1;
                while i < bytes.len() {
                    let ch = formula[i..].chars().next().unwrap();
                    if ch.is_alphanumeric() || matches!(ch, '/' | '_' | '!' | '?') {
                        i += ch.len_utf8();
                        if matches!(ch, '!' | '?') {
                            break;
                        }
                    } else {
                        break;
                    }
                }
            }
            _ => {
                let ch = formula[i..].chars().next().unwrap();
                let prev = formula[..i].chars().next_back();
                let starts_token = !prev.is_some_and(|p| is_formula_ident_char(p) || p == '#');
                if starts_token && ch != '$' && is_formula_ident_char(ch) {
                    let mut end = i;
                    while end < bytes.len() {
                        let c = formula[end..].chars().next().unwrap();
                        if !is_formula_ident_char(c) {
                            break;
                        }
                        end += c.len_utf8();
                    }
                    if bytes.get(end) == Some(&b'!') {
                        let sheet = &formula[i..end];
                        i = end + 1;
                        if let Some((first, next)) = parse_formula_cell_at(formula, i) {
                            if bytes.get(next) == Some(&b':')
                                && let Some((second, after)) = parse_formula_cell_at(formula, next + 1)
                            {
                                push_ref(sheet, format!("{first}:{second}"), true);
                                i = after;
                            } else {
                                push_ref(sheet, first, false);
                                i = next;
                            }
                        }
                        continue;
                    }
                }
                if starts_token
                    && (ch == '$' || ch.is_ascii_alphabetic())
                    && let Some((first, next)) = parse_formula_cell_at(formula, i)
                {
                    if bytes.get(next) == Some(&b':')
                        && let Some((second, after)) = parse_formula_cell_at(formula, next + 1)
                    {
                        push_ref(current_sheet, format!("{first}:{second}"), true);
                        i = after;
                    } else {
                        push_ref(current_sheet, first, false);
                        i = next;
                    }
                    continue;
                }
                i += ch.len_utf8();
            }
        }
    }
    output
}

/// `Excel-FormulaLineage`: for each entry (`path`, `formula`), the cells its formula names.
pub(super) fn formula_lineage(entries: &[Value], sheet_name: &str) -> Vec<Value> {
    entries
        .iter()
        .map(|entry| {
            let path = convert::to_ps_string(&payload::property(entry, "path"));
            let formula = payload::property(entry, "formula");
            let precedents = formula_precedents(&convert::to_ps_string(&formula), sheet_name);
            ordered(vec![
                ("path", Value::String(format!("{path}/lineage"))),
                ("from", payload::property(entry, "path")),
                ("formula", formula),
                ("precedents", Value::Array(precedents)),
            ])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(precedents: &[Value]) -> Vec<String> {
        precedents.iter().map(|entry| convert::to_ps_string(&payload::property(entry, "path"))).collect()
    }

    #[test]
    fn precedents_name_each_cell_once_on_its_own_sheet() {
        let found = formula_precedents("=SUM(A1:B2)+$C$3+'Data'!A1+Data!a1+A1", "Model");
        assert_eq!(refs(&found), ["/sheet[Model]/range[A1:B2]", "/sheet[Model]/cell[C3]", "/sheet[Data]/cell[A1]", "/sheet[Model]/cell[A1]"]);
    }

    #[test]
    fn formula_precedents_keep_ranges_whole_and_ignore_strings_and_functions() {
        let found = formula_precedents("=SUM(B2:B5)+ATAN2(1,1)+LOG10(10)+LEN(\"A1\")+IFERROR(B2:B5,#REF!)", "Model");
        assert_eq!(refs(&found), ["/sheet[Model]/range[B2:B5]"]);
    }

    #[test]
    fn a_sheet_name_with_spaces_and_a_sheet_key_compared_ignoring_case_are_one_precedent() {
        let found = formula_precedents("='My Sheet'!B4+'my sheet'!B4", "S");
        assert_eq!(refs(&found), ["/sheet[My Sheet]/cell[B4]"]);
    }

    #[test]
    fn lineage_wraps_each_entry_with_its_precedents() {
        let entry = ordered(vec![("path", Value::string("/sheet[S]/cell[C1]")), ("formula", Value::string("=A1+B1"))]);
        let lineage = formula_lineage(&[entry], "S");
        assert_eq!(
            crate::ps::json::to_json(&lineage[0], 6),
            "{\"path\":\"/sheet[S]/cell[C1]/lineage\",\"from\":\"/sheet[S]/cell[C1]\",\"formula\":\"=A1+B1\",\"precedents\":[{\"sheet\":\"S\",\"ref\":\"A1\",\"path\":\"/sheet[S]/cell[A1]\"},{\"sheet\":\"S\",\"ref\":\"B1\",\"path\":\"/sheet[S]/cell[B1]\"}]}"
        );
    }
}
