//! Function-length summary for a check/fix run. Spans come from the code-graph engine's outline
//! records (the rows `code_graph mode:"outline"` prints as `kind name (Lstart-end)`), so the counts
//! match what the graph reports. Reading the graph is behind [`OutlineSource`].

use std::collections::HashMap;
use std::path::Path;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const FILE_BATCH: usize = 200;
const LONGEST_COUNT: usize = 5;

#[async_trait]
pub trait OutlineSource: Send + Sync {
    /// Outline records (`{rel, lang, symbols:[{kind,name,startLine,endLine}]}`) for the files.
    /// A cancelled `cancel` stops the work and answers an error.
    async fn outline(&self, cwd: &Path, rels: &[String], cancel: &CancellationToken) -> Result<Vec<Value>, String>;
}

fn has_span(symbol: &Value) -> bool {
    ["startLine", "endLine"].iter().all(|k| symbol.get(*k).is_some_and(|v| v.as_f64().is_some()))
}

fn extension(rel: &str) -> String {
    Path::new(rel).extension().map_or_else(|| "unknown".to_owned(), |e| format!(".{}", e.to_string_lossy()))
}

/// Counts functions over 50/100/150 lines in `files` (project-relative). Files whose language
/// emits no spans are listed under `notMeasured`, never counted as short.
pub async fn summarize_function_lengths(source: &dyn OutlineSource, cwd: &Path, files: &[String], cancel: &CancellationToken) -> Value {
    let mut functions: Vec<(String, String, i64)> = Vec::new();
    let mut spanned = std::collections::HashSet::new();
    let mut seen: HashMap<String, String> = HashMap::new();
    for chunk in files.chunks(FILE_BATCH) {
        let records = match source.outline(cwd, chunk, cancel).await {
            Ok(r) => r,
            Err(e) => return json!({"measured": false, "note": format!("function lengths not measured: {e}")}),
        };
        for record in records {
            let rel = record["rel"].as_str().unwrap_or("").replace('\\', "/");
            let language = record["lang"].as_str().filter(|l| !l.is_empty()).map_or_else(|| extension(&rel), str::to_owned);
            seen.insert(rel.clone(), language.clone());
            let symbols = record["symbols"].as_array().cloned().unwrap_or_default();
            if symbols.iter().any(has_span) {
                spanned.insert(language);
            }
            for s in symbols.iter().filter(|s| matches!(s["kind"].as_str(), Some("function" | "method" | "constructor")) && has_span(s)) {
                functions.push((
                    rel.clone(),
                    s["name"].as_str().unwrap_or("").to_owned(),
                    s["endLine"].as_f64().unwrap_or(0.0) as i64 - s["startLine"].as_f64().unwrap_or(0.0) as i64 + 1,
                ));
            }
        }
    }
    for file in files {
        let rel = file.replace('\\', "/");
        seen.entry(rel.clone()).or_insert_with(|| extension(&rel));
    }
    let not_measured: Vec<String> = seen.values().filter(|l| !spanned.contains(*l)).cloned().collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    let over = |limit: i64| functions.iter().filter(|f| f.2 > limit).count();
    let total = functions.len();
    let (o50, o100, o150) = (over(50), over(100), over(150));
    functions.sort_by_key(|function| std::cmp::Reverse(function.2));
    let mut out = json!({
        "measured": true, "functions": total, "over50": o50, "over100": o100, "over150": o150,
        "longest": functions.iter().take(LONGEST_COUNT).map(|f| json!({"path": f.0, "name": f.1, "lines": f.2})).collect::<Vec<_>>(),
    });
    if !not_measured.is_empty() {
        out["notMeasured"] = json!(not_measured);
    }
    out
}
