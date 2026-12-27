pub mod design_review_stage;
pub mod fix_operations;
pub mod preview_stage;
pub mod review_assembly;

use std::path::Path;

use mixdog_fsio::WriteProof;
use mixdog_js::to_number_of;
use mixdog_office_base::formats::is_unpaged_format;
use mixdog_office_base::values::truthy;
use mixdog_office_pdf::adapter::{SnapshotOptions, snapshot_pdf};
use mixdog_office_quality::forced_breaks::{BreakPreview, BreakSession, forced_break_pages};
use mixdog_office_quality::pipeline::normalize_office_review_issues;
use mixdog_office_quality::rendered::{RenderedOptions, is_small_worksheet_document, review_rendered_office_pages};
use serde_json::{Map, Value, json};

use self::design_review_stage::DesignStage;
use self::fix_operations::qa_fix_operations;
use self::preview_stage::list;
use self::review_assembly::{Assembly, assemble_qa_review};
use crate::actions::{Host, Machine};
use crate::batch::{BatchHost, apply_batch};
use crate::inspect::issues;
use crate::render::{RenderEngine, recalculate_for_review};
use crate::session::SessionHandle;
use crate::session::open::SessionCloser;
use crate::session::registry::lock;
use crate::transactions::{TransactionError, persist_office_transaction};

/// The page numbers a review reads as blank (`blank_page` at `/page[n]`).
fn blank_pages(review: &Value) -> Vec<f64> {
    list(review.get("issues"))
        .iter()
        .filter(|issue| issue.get("code").and_then(Value::as_str) == Some("blank_page"))
        .filter_map(|issue| issue.get("path").and_then(Value::as_str)?.strip_prefix("/page[")?.strip_suffix(']')?.parse().ok())
        .collect()
}

/// The issues of the rendered-page review as the gate reads them: severities settled by their code, so the review shows the severity
/// finalize blocks on. A page is read blank from its ink, which a worksheet page of a few cells barely has; a page that `occupied` names
/// carries text in the PDF it was drawn from, so it is not blank and the reading is dropped.
fn settle_rendered_issues(review: &mut Value, occupied: &[f64]) {
    let mut issues = list(review.get("issues"));
    issues.retain(|issue| {
        let page = issue.get("path").and_then(Value::as_str).and_then(|path| path.strip_prefix("/page[")?.strip_suffix(']')?.parse::<f64>().ok());
        !(issue.get("code").and_then(Value::as_str) == Some("blank_page") && page.is_some_and(|page| occupied.contains(&page)))
    });
    if let Some(fields) = review.as_object_mut() {
        fields.insert("issues".to_owned(), Value::Array(normalize_office_review_issues(&issues)));
    }
}

fn preview_summary(preview: &Value) -> Value {
    let mut shown = Map::new();
    for key in ["output", "pageCount", "visualCoverage", "images", "reviewToken"] {
        if let Some(value) = preview.get(key) {
            shown.insert(key.to_owned(), value.clone());
        }
    }
    shown.insert("reused".to_owned(), Value::Bool(preview.get("reused") == Some(&Value::Bool(true))));
    if let Some(available) = preview.get("exportAvailable") {
        shown.insert("exportAvailable".to_owned(), available.clone());
    }
    Value::Object(shown)
}

impl<P: WriteProof, H: Host, C: SessionCloser, R: RenderEngine, B: BatchHost> Machine<'_, P, H, C, R, B> {
    fn review_rendered_pages(
        &self,
        handle: &SessionHandle,
        format: &str,
        target: &str,
        preview: &Value,
        images: &[Value],
        design: &DesignStage,
    ) -> Result<Value, TransactionError> {
        let (html_source, edits, frame) = {
            let session = lock(handle);
            (session.authored.html_source.clone(), session.authored.html_source_edits > 0, session.authored.frame)
        };
        let output = preview.get("output").and_then(Value::as_str).unwrap_or_default();
        let forced = forced_break_pages(
            self.inspect().snapshot.proof,
            &BreakSession { format, target: Path::new(target), html_source: html_source.as_deref().map(Path::new), html_source_edits: edits },
            &BreakPreview { has_images: !images.is_empty(), output, export_available: preview.get("exportAvailable").and_then(Value::as_bool) },
        )?;
        let document = design.current_snapshot.as_ref().and_then(|read| read.get("document")).unwrap_or(&Value::Null);
        let mut review = review_rendered_office_pages(
            images,
            &RenderedOptions {
                format: format.to_owned(),
                page_roles: design.page_roles.clone(),
                small_worksheet: format == "xlsx" && is_small_worksheet_document(document),
                page_count: to_number_of(preview.get("pageCount")),
                designed_pages: frame,
                forced_break_pages: forced.map(|pages| pages.into_iter().map(|page| page as f64).collect()),
            },
        )?;
        let occupied = if format == "xlsx" { self.pages_with_text(output, &review) } else { Vec::new() };
        settle_rendered_issues(&mut review, &occupied);
        Ok(review)
    }

    fn keep_review_in_transaction(&self, handle: &SessionHandle, review: &Value) -> Result<(), TransactionError> {
        let in_transaction = {
            let mut session = lock(handle);
            match session.state.transaction_mut() {
                Some(transaction) => {
                    transaction.review = Some(review.clone());
                    true
                }
                None => false,
            }
        };
        if in_transaction {
            persist_office_transaction(&self.batch.transactions(), handle, None).map_err(TransactionError::Failed)?;
        }
        Ok(())
    }

    /// `qa(session, args, cwd, { reuseRender })`.
    pub async fn qa(&self, handle: &SessionHandle, args: &Value, cwd: &str, reuse_render: bool) -> Result<Value, TransactionError> {
        // A portable workbook is calculated before it is read or drawn: the pixels then show the values the file holds, and
        // finalize's own recalculation finds nothing to change, so the review token the caller brings back is still the current
        // one. Recalculating only at finalize made every first render of a formula workbook stale by construction.
        recalculate_for_review(self.engine(), handle).await?;
        let before = issues(self.inspect(), handle, args).await?;
        let (format, backend, target) = {
            let session = lock(handle);
            (session.format.clone(), session.backend, session.target.clone())
        };
        let auto_fix = args.get("autoFix") == Some(&Value::Bool(true));
        let fixes = if auto_fix { qa_fix_operations(&format, backend, &list(before.get("issues"))) } else { Vec::new() };
        let mut fixed: Option<Value> = None;
        if !fixes.is_empty() {
            fixed = Some(apply_batch(self.batch, handle, &json!({ "operations": fixes, "audit": false })).await?);
        }
        let after = if fixes.is_empty() { before.clone() } else { issues(self.inspect(), handle, args).await? };
        let structural = is_unpaged_format(&format);
        // The measure pass of the authoring loop: fit, bounds, contrast, and the fact sheet are read from the document, not from
        // pixels, so `render: false` skips the preview and the loop costs a few seconds instead of a render each turn. What only
        // the rendered page can show is left to the pass that follows.
        let measure_only = args.get("render") == Some(&Value::Bool(false)) && !structural;
        let cwd_path = Path::new(cwd);
        let preview = self.acquire_qa_preview(handle, args, cwd_path, reuse_render, structural, measure_only).await?;
        let compared = self.compare_qa_baseline(handle, args, cwd_path, &preview, structural, measure_only).await;
        let design = self.review_qa_design(handle, args).await;
        let images = list(preview.get("_images"));
        let render_review = if structural {
            json!({ "ok": true, "format": format, "pages": [], "issues": [] })
        } else {
            self.review_rendered_pages(handle, &format, &target, &preview, &images, &design)?
        };
        let (trust, created) = {
            let from_read = design.current_snapshot.as_ref().and_then(|read| read.get("trust")).filter(|trust| truthy(trust)).cloned();
            let session = lock(handle);
            (from_read.or_else(|| session.caches.trust_review.clone().filter(truthy)).unwrap_or(Value::Null), session.created)
        };
        let assembled = assemble_qa_review(&Assembly {
            format: &format,
            created,
            args,
            preview: &preview,
            baseline: &compared.baseline,
            visual_diff: &compared.visual_diff,
            diff_images: &compared.diff_images,
            before: &before,
            after: &after,
            fixes: fixes.len(),
            design: &design,
            render_review: &render_review,
            trust: &trust,
            created_at: self.now_iso(),
        });
        self.keep_review_in_transaction(handle, &assembled.review)?;
        let blocking = assembled.combined_issues_after.iter().any(|entry| matches!(entry.get("severity").and_then(Value::as_str), Some("error" | "warning")));
        let (id, mode, backend_name) = {
            let session = lock(handle);
            (session.id.clone(), session.mode.as_str(), session.backend.as_str())
        };
        let text = |value: Option<&Value>| value.filter(|value| truthy(value)).cloned().unwrap_or_else(|| json!(""));
        let mut all_images = images;
        all_images.extend(compared.diff_images.iter().cloned());
        Ok(json!({
            "ok": after.get("ok").is_some_and(truthy) && !blocking,
            "session": id,
            "mode": mode,
            "backend": backend_name,
            "autoFix": auto_fix,
            "fixes": fixes,
            "fixResult": fixed.unwrap_or(Value::Null),
            "issuesBefore": before.get("issues").cloned().unwrap_or(Value::Null),
            "issuesAfter": assembled.combined_issues_after,
            "review": assembled.review,
            "preview": preview_summary(&preview),
            "baseline": {
                "available": compared.baseline.get("available").cloned().unwrap_or(Value::Null),
                "output": text(compared.baseline.get("output")),
                "reason": text(compared.baseline.get("reason")),
            },
            "_images": all_images,
        }))
    }
}
/// Which of the `blank` pages carry text in the PDF they were drawn from (`output`): the pages the PDF read names as having no text
/// layer (`likelyScannedPages`, a list of page numbers) are blank, the others carry text. A PDF that cannot be read proves nothing.
fn pages_with_text<P: mixdog_fsio::ReadProof>(proof: &P, forms: &dyn mixdog_office_pdf::adapter::FormView, output: &str, blank: &[f64]) -> Vec<f64> {
    if blank.is_empty() || output.is_empty() {
        return Vec::new();
    }
    let options = SnapshotOptions::from_json(&json!({ "pages": blank, "maxChars": 100_000 }));
    let Ok(read) = snapshot_pdf(proof, Path::new(output), &options, forms) else { return Vec::new() };
    let without_text: Vec<f64> = list(read.get("likelyScannedPages")).iter().filter_map(Value::as_f64).collect();
    let read_pages: Vec<f64> = list(read.get("pages")).iter().filter_map(|page| page.get("index").and_then(Value::as_f64)).collect();
    read_pages.into_iter().filter(|page| !without_text.contains(page)).collect()
}
impl<P: WriteProof, H: Host, C: SessionCloser, R: RenderEngine, B: BatchHost> Machine<'_, P, H, C, R, B> {
    fn pages_with_text(&self, output: &str, review: &Value) -> Vec<f64> {
        let cx = &self.inspect().snapshot;
        pages_with_text(cx.proof, cx.forms, output, &blank_pages(review))
    }
}
