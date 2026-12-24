//! The Hangul digest. A form has hundreds of cells, so a table is its cells' text by address; the few that are merged or
//! take no text are listed beside it. The lines of text read as one text.

use serde_json::Value;

use super::common::{Object, entries, remove};

fn table_digest(table: &Value) -> Value {
    let mut digest = Object::new();
    digest.insert("table".to_owned(), table.get("path").cloned().unwrap_or(Value::Null));
    let (mut cells, mut merged, mut locked) = (Object::new(), Object::new(), Vec::new());
    for cell in table.get("cells").and_then(Value::as_array).into_iter().flatten() {
        let Some(address) = cell.get("path").and_then(Value::as_str) else { continue };
        cells.insert(address.to_owned(), cell.get("value").cloned().unwrap_or(Value::Null));
        let span = |key: &str| cell.get(key).and_then(Value::as_u64).unwrap_or(1);
        let (rows, columns) = (span("rowSpan"), span("columnSpan"));
        if rows > 1 || columns > 1 {
            merged.insert(address.to_owned(), Value::from(format!("{rows} rows x {columns} columns")));
        }
        if cell.get("locked").is_some() {
            locked.push(Value::from(address));
        }
    }
    digest.insert("cells".to_owned(), Value::Object(cells));
    if !merged.is_empty() {
        digest.insert("merged".to_owned(), Value::Object(merged));
    }
    if !locked.is_empty() {
        digest.insert("notFillable".to_owned(), Value::Array(locked));
    }
    Value::Object(digest)
}

/// The field with its address under the name the operation takes it by.
fn field_digest(field: &Value) -> Value {
    let Value::Object(map) = field else { return field.clone() };
    Value::Object(entries(map).into_iter().map(|(key, value)| (if key == "path" { "field".to_owned() } else { key.clone() }, value.clone())).collect())
}

/// The document a model reads.
pub fn hwp_document_digest(document: &Value) -> Value {
    let Value::Object(map) = document else { return document.clone() };
    let mut digest = Object::new();
    for (key, value) in entries(map) {
        let list = value.as_array();
        match (key.as_str(), list) {
            (_, Some(items)) if items.is_empty() => {}
            ("fields", Some(fields)) => {
                digest.insert(key.clone(), Value::Array(fields.iter().map(field_digest).collect()));
            }
            ("tables", Some(tables)) => {
                digest.insert(key.clone(), Value::Array(tables.iter().map(table_digest).collect()));
            }
            ("lines", Some(lines)) => {
                let text: Vec<&str> = lines.iter().filter_map(|line| line.get("text").and_then(Value::as_str)).collect();
                digest.insert("text".to_owned(), Value::from(text.join("\n")));
            }
            _ => {
                digest.insert(key.clone(), value.clone());
            }
        }
    }
    remove(&mut digest, "file");
    Value::Object(digest)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_table_is_its_text_by_address_and_the_lines_are_one_text() {
        let document = json!({
            "format": "hwp", "file": "C:/a.hwp", "fieldCount": 1,
            "fields": [{ "path": "field:성명", "kind": "click-here", "value": "", "prompt": "이름" }],
            "tables": [{ "path": "t1", "cells": [
                { "path": "t1r1c1", "value": "주소", "columnSpan": 2 },
                { "path": "t1r2c1", "value": "", "locked": "it holds a table" },
            ] }],
            "lines": [{ "path": "line:1", "text": "신청서" }, { "path": "line:3", "text": "끝" }],
            "notRead": [],
        });
        assert_eq!(
            hwp_document_digest(&document),
            json!({
                "format": "hwp", "fieldCount": 1,
                "fields": [{ "field": "field:성명", "kind": "click-here", "value": "", "prompt": "이름" }],
                "tables": [{ "table": "t1", "cells": { "t1r1c1": "주소", "t1r2c1": "" }, "merged": { "t1r1c1": "1 rows x 2 columns" }, "notFillable": ["t1r2c1"] }],
                "text": "신청서\n끝",
            })
        );
    }
}
