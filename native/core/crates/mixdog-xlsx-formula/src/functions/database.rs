//! Database functions over a worksheet table: a row of column labels, then one record a row. The criteria range has labels
//! of its own: the conditions of one row all hold for a record, and any row of them is enough.
use super::text::arg;
use crate::coerce::*;
use crate::eval::has_wildcard_units;
use crate::registry::Table;
use crate::value::{ErrorValue as E, Failure, Value as V};

#[allow(non_snake_case)]
mod exports {
    use super::*;
    functions!(DAVERAGE, DCOUNT, DCOUNTA, DGET, DMAX, DMIN, DPRODUCT, DSTDEV, DSTDEVP, DSUM, DVAR, DVARP);
}
pub use exports::FUNCTIONS;

fn cells(value: &V) -> &[V] {
    if let V::Array(items) = value { items } else { &[] }
}
fn upper(value: &V) -> V {
    value.text_units().map_or_else(|| value.clone(), |units| V::from_utf16(case_utf16(&units, true)))
}
/// The column a label names, whatever its case.
fn labelled(labels: &[V], label: &V) -> Option<usize> {
    let wanted = case_utf16(&to_js_utf16(label), true);
    labels.iter().position(|known| !known.is_blank() && case_utf16(&to_js_utf16(known), true) == wanted)
}
fn meets(value: &V, criterion: &V) -> Result<bool, Failure> {
    let Some(condition) = criterion.text_units() else {
        return Ok(js_strict_equals(value, criterion));
    };
    if has_wildcard_units(&condition) {
        return Err(Failure::unsupported("a database function with a wildcard criterion, which this engine does not match"));
    }
    let condition = case_utf16(&condition, true);
    let starts = |text: &str| condition.starts_with(&text.encode_utf16().collect::<Vec<_>>());
    let compares = starts(">") || (starts("<") && !starts("<>"));
    // `Number` reads spaces as 0; here they are text.
    let spaces = |units: &[u16]| !units.is_empty() && units.iter().all(|unit| char::from_u32(u32::from(*unit)).is_some_and(mixdog_js::is_js_space));
    if !compares && !starts("=") && !starts("<>") && (spaces(&condition) || utf16_number(&condition).is_nan()) {
        // Text without an operator finds what begins with it.
        return Ok(value.text_units().is_some_and(|text| case_utf16(&text, true).starts_with(&condition)));
    }
    if value.is_blank() {
        return Ok(!compares && meets_criteria(&V::Null, &V::from_utf16(condition)));
    }
    let operand = condition.iter().take_while(|unit| matches!(**unit, 60..=62)).count();
    if !value.is_text() && spaces(&condition[operand..]) {
        return Ok(starts("<>"));
    }
    Ok(meets_criteria(&upper(value), &V::from_utf16(condition)))
}
fn matching<'a>(database: &'a [V], criteria: &[V]) -> Result<Vec<&'a [V]>, Failure> {
    let columns: Vec<_> = cells(&criteria[0]).iter().map(|label| labelled(cells(&database[0]), label)).collect();
    let mut found = Vec::new();
    for record in database[1..].iter().map(cells) {
        let mut any = false;
        for conditions in criteria[1..].iter().map(cells) {
            let mut all = true;
            for (column, criterion) in columns.iter().zip(conditions).filter(|(_, criterion)| !criterion.is_blank()) {
                let Some(column) = column else {
                    return Err(Failure::unsupported("a database criterion under a label the table does not have"));
                };
                all = all && meets(&record[*column], criterion)?;
            }
            any = any || all;
        }
        if any {
            found.push(record);
        }
    }
    Ok(found)
}
fn run(name: &str, a: &[V]) -> Result<V, Failure> {
    let (database, field, criteria) = (arg(a, 0), arg(a, 1), arg(a, 2));
    let (database, criteria) = (cells(&database), cells(&criteria));
    if database.is_empty() || criteria.is_empty() {
        return Ok(V::Error(E::Value));
    }
    let labels = cells(&database[0]);
    let column = if field.is_text() {
        labelled(labels, &field)
    } else {
        // The position of the column, from 1.
        let position = to_js_number(&field).trunc();
        (position >= 1.0 && position <= labels.len() as f64).then(|| position as usize - 1)
    };
    let Some(column) = column else {
        return Ok(V::Error(E::Value));
    };
    let values: Vec<V> = matching(database, criteria)?.into_iter().map(|record| record[column].clone()).collect();
    match name {
        "DGET" => {
            return Ok(match values.as_slice() {
                [] => V::Error(E::Value),
                [only] => only.clone(),
                _ => V::Error(E::Num),
            });
        }
        "DCOUNT" => return Ok(V::Number(numbers(&values).len() as f64)),
        "DCOUNTA" => return Ok(V::Number(values.iter().filter(|value| !value.is_blank()).count() as f64)),
        _ => {}
    }
    if let Some(error) = any_error(&values) {
        return Ok(V::Error(error));
    }
    let values = numbers(&values);
    let count = values.len() as f64;
    let sum: f64 = values.iter().fold(0.0, |total, value| total + value);
    let divided = |total: f64, by: f64| if by > 0.0 { V::Number(total / by) } else { V::Error(E::Div0) };
    Ok(match name {
        "DSUM" => V::Number(sum),
        "DAVERAGE" => divided(sum, count),
        "DMAX" => V::Number(values.into_iter().reduce(mixdog_js::math::max).unwrap_or(0.0)),
        "DMIN" => V::Number(values.into_iter().reduce(mixdog_js::math::min).unwrap_or(0.0)),
        "DPRODUCT" => V::Number(values.into_iter().reduce(|product, value| product * value).unwrap_or(0.0)),
        _ => {
            let squares = values.iter().fold(0.0, |total, value| total + mixdog_js::math::pow(value - sum / count, 2.0));
            match divided(squares, if matches!(name, "DVARP" | "DSTDEVP") { count } else { count - 1.0 }) {
                V::Number(variance) if name.starts_with("DSTDEV") => V::Number(variance.sqrt()),
                variance => variance,
            }
        }
    })
}
