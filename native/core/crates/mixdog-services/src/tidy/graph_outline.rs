//! The real [`OutlineSource`]: spans come from `mixdog_graph::outline::outline_files`, the same
//! walk `code_graph mode:"outline"` prints, so function lengths match what the graph reports.
//!
//! Each item and each of its members becomes one symbol `{kind, name, startLine, endLine}`; the
//! kind is the outline `symbolType` in the unified vocabulary (lower camel case, `typeParameter`
//! folded into `type`), and the lines are the zero-based range plus one. Import rows are not
//! symbols and are left out. The records are read through their `Serialize` form, which is the
//! `--outline` wire shape and the only part of the report that is public.

use std::path::Path;

use async_trait::async_trait;
use mixdog_graph::outline::{FileOutline, outline_files};
use mixdog_graph::scan::ScanError;
use mixdog_rt::{CpuBulk, LaneToken};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::function_length::OutlineSource;

/// Files outlined per `outline_files` call: the walk has no cancellation of its own, so the job
/// looks at the token between batches.
const CANCEL_CHECK_BATCH: usize = 16;

/// Outlines on the bounded cpu-bulk lane; a cancelled request stops the job at the next batch.
pub struct GraphOutlineSource {
    lane: CpuBulk,
}

impl GraphOutlineSource {
    pub fn new(lane: CpuBulk) -> Self {
        Self { lane }
    }
}

/// Feeds `rels` to `outline` in batches, looking at `cancel` before each one.
fn in_batches(rels: &[String], cancel: &CancellationToken, mut outline: impl FnMut(&[String]) -> Result<Vec<Value>, String>) -> Result<Vec<Value>, String> {
    let mut records = Vec::new();
    for batch in rels.chunks(CANCEL_CHECK_BATCH) {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        records.extend(outline(batch)?);
    }
    Ok(records)
}

fn outline_batches(root: &Path, rels: &[String], cancel: &CancellationToken) -> Result<Vec<Value>, String> {
    in_batches(rels, cancel, |batch| {
        let report = outline_files(root, batch, None).map_err(|e| match e {
            ScanError::Usage(m) | ScanError::Internal(m) => m,
        })?;
        Ok(report.files.iter().map(file_record).collect())
    })
}

/// The unified kind of an outline `symbolType` (already camelCase on the wire).
fn unified_symbol_kind(symbol_type: &str) -> &str {
    match symbol_type {
        "typeParameter" => "type",
        other => other,
    }
}

fn symbol(row: &Value) -> Option<Value> {
    let line = |pointer: &str| row.pointer(pointer).and_then(Value::as_u64).map(|n| n + 1);
    Some(json!({
        "kind": unified_symbol_kind(row.get("symbolType")?.as_str()?),
        "name": row.get("name")?.as_str()?,
        "startLine": line("/range/start/line")?,
        "endLine": line("/range/end/line")?,
    }))
}

/// One `{rel, lang, symbols}` record per outlined file. A file that failed to read or parse keeps
/// its record with no symbols, so it is counted as seen and never as short.
pub fn file_record(file: &FileOutline) -> Value {
    let mut symbols = Vec::new();
    for item in file.items.iter().filter_map(|i| serde_json::to_value(i).ok()) {
        if item.get("isImport") == Some(&Value::Bool(true)) {
            continue;
        }
        symbols.extend(symbol(&item));
        symbols.extend(item.get("members").and_then(Value::as_array).into_iter().flatten().filter_map(symbol));
    }
    json!({"rel": file.file, "lang": file.lang, "symbols": symbols})
}

#[async_trait]
impl OutlineSource for GraphOutlineSource {
    async fn outline(&self, cwd: &Path, rels: &[String], cancel: &CancellationToken) -> Result<Vec<Value>, String> {
        // An empty list would make the walk cover all of cwd, which is never what a scoped call means.
        if rels.is_empty() {
            return Ok(Vec::new());
        }
        let (root, rels, job_cancel) = (cwd.to_owned(), rels.to_vec(), cancel.clone());
        let job = self.lane.submit_wait(cancel, move |_| outline_batches(&root, &rels, &job_cancel)).await.map_err(|e| e.to_string())?;
        tokio::select! {
            done = job => done.map_err(|e| e.to_string())?,
            () = cancel.cancelled() => Err("cancelled".into()),
        }
    }
}
