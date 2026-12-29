//! Documents and media the read tool extracts: PDFs and OOXML through the extension pool, notebooks, and images.

use super::*;

fn pdf_pages_body(header: String, pages: Vec<(u64, String, bool)>, mut bodies: HashMap<u64, Scanned>) -> Body {
    let mut text = header;
    let mut blocks: Vec<ToolPart> = Vec::new();
    let mut text_bytes = 0usize;
    let flush = |text: &mut String, blocks: &mut Vec<ToolPart>, text_bytes: &mut usize| {
        if !text.is_empty() {
            let remaining = output_max_bytes().saturating_sub(*text_bytes).max(1);
            *text_bytes = text_bytes.saturating_add(text.len());
            blocks.push(ToolPart::Text(cap_pdf_text(std::mem::take(text), remaining)));
        }
    };
    for (page, page_text, _) in pages {
        let gap = if text.is_empty() { "" } else { "\n\n" };
        match bodies.remove(&page) {
            Some(Scanned::Image(image)) => {
                text.push_str(&format!("{gap}--- Page {page} (scanned; page image follows) ---"));
                flush(&mut text, &mut blocks, &mut text_bytes);
                blocks.push(image);
            }
            body => {
                let (tag, body) = match body {
                    Some(Scanned::Note(shown)) => ("", shown),
                    Some(Scanned::Ocr(read)) => (" (OCR of a scanned page)", read),
                    None => ("", page_text),
                    Some(Scanned::Image(_)) => unreachable!(),
                };
                text.push_str(&format!("{gap}--- Page {page}{tag} ---\n"));
                let max = output_max_bytes().saturating_sub(text_bytes).max(1);
                text.push_str(byte_prefix(&body, max.saturating_add(4).saturating_sub(text.len())));
            }
        }
    }
    flush(&mut text, &mut blocks, &mut text_bytes);
    if blocks.len() == 1 && matches!(blocks.first(), Some(ToolPart::Text(_))) {
        let Some(ToolPart::Text(text)) = blocks.pop() else { unreachable!() };
        return Body::text(text);
    }
    Body { parts: blocks, rich: true, ..Body::default() }
}

fn notebook_null_property(key: &str) -> String {
    format!("Error: ipynb parse failed — Cannot read properties of null (reading '{key}')")
}

/// A notebook cell's output images, each as its media type and base64 data.
type NotebookImages = Vec<(&'static str, String)>;

fn notebook_code_cell(cell: &JsonValue, index: usize, full_path: &str) -> Result<(String, NotebookImages), String> {
    let mut block = notebook_text(cell.get("source")).unwrap_or_default();
    let mut images: NotebookImages = Vec::new();
    for out in cell.get("outputs").and_then(JsonValue::as_array).map(Vec::as_slice).unwrap_or_default() {
        if out.is_null() {
            return Err(notebook_null_property("data"));
        }
        let data = out.get("data").filter(|d| js_truthy(d));
        let field = |key: &str| data.and_then(|d| d.get(key)).filter(|v| js_truthy(v));
        if let Some(raw) = field("text/plain").or_else(|| out.get("text").filter(|v| js_truthy(v))) {
            let text = notebook_text(Some(raw)).unwrap_or_default();
            let length = mixdog_js::utf16_len(&text);
            if (raw.is_string() || raw.is_array()) && length > IPYNB_OUTPUT_MAX_CHARS {
                block.push_str(&format!(
                    "\n# Output: [large output omitted — {length} chars; inspect with: cat \"{full_path}\" | jq '.cells[{index}].outputs']"
                ));
                continue;
            }
            block.push_str(&format!("\n# Output:\n{text}"));
        } else if let Some((mime, raw)) = field("image/png").map(|v| ("image/png", v)).or_else(|| field("image/jpeg").map(|v| ("image/jpeg", v))) {
            images.push((mime, notebook_text(Some(raw)).unwrap_or_default()));
            block.push_str(&format!("\n# Output: [image output — cell {index}]"));
        }
    }
    Ok((block, images))
}

fn ext_error_text(e: &ExtError) -> String {
    format!("Error: {}", ext_error_message(e))
}

/// What a failed extension call says: the worker's own message, or what kept the call from it.
fn ext_error_message(e: &ExtError) -> String {
    match e {
        ExtError::Failed { message, .. } => message.clone(),
        ExtError::Unavailable { reason } => format!("document extraction unavailable: {reason}"),
        ExtError::Cancelled => "document extraction cancelled".to_owned(),
        ExtError::Overloaded => "document extraction is overloaded; retry shortly".to_owned(),
        ExtError::HostExited { .. } | ExtError::UnknownWorker => "document extraction worker exited; retry".to_owned(),
    }
}

/// `extractPdfText`'s answer to an extraction pdf.js failed; a call that never reached it keeps its own text.
fn pdf_extraction_failed(e: &ExtError) -> String {
    match e {
        ExtError::Failed { message, .. } => format!("Error: PDF extraction failed — {message}"),
        other => ext_error_text(other),
    }
}

/// `pdfInspectError`: a PDF pdf.js would not open, password-protected or not valid.
fn pdf_inspect_error(abs: &AbsPath, e: &ExtError) -> String {
    let ExtError::Failed { message, .. } = e else { return ext_error_text(e) };
    let label = pdf_file_label(abs);
    if message.to_lowercase().contains("password") {
        format!("Error: this PDF is password-protected and cannot be read ({label}).")
    } else {
        format!("Error: {label} is not a valid PDF ({message}).")
    }
}

/// `pdfFileLabel`: the PDF's file name.
fn pdf_file_label(abs: &AbsPath) -> String {
    abs.as_path().file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `parsePagesArg`: no pages (absent, null or empty) is `None`, else `"N"` or `"N-M"` (1-based, at most
/// `READ_PDF_MAX_PAGES_PER_CALL` pages) as JavaScript numbers; a refusal is its `Error:` text.
fn parse_pages_arg(pages: Option<&JsonValue>) -> Result<Option<(f64, f64)>, String> {
    let given = match pages {
        None | Some(JsonValue::Null) => return Ok(None),
        Some(JsonValue::String(s)) if s.is_empty() => return Ok(None),
        Some(JsonValue::String(s)) => s,
        Some(other) => {
            let kind = match other {
                JsonValue::Number(_) => "number",
                JsonValue::Bool(_) => "boolean",
                _ => "object",
            };
            return Err(format!("Error: pages must be a string like \"1-5\"; got {kind}"));
        }
    };
    static FORM: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let trimmed = mixdog_js::js_trim(given);
    let Some(caps) = FORM.get_or_init(|| regex::Regex::new(r"^([0-9]+)(?:-([0-9]+))?$").expect("a fixed pattern")).captures(trimmed) else {
        return Err(format!("Error: pages \"{trimmed}\" not in \"N\" or \"N-M\" form (1-based positive integers)"));
    };
    let from = mixdog_js::string_to_number(&caps[1]);
    let to = caps.get(2).map_or(from, |m| mixdog_js::string_to_number(m.as_str()));
    let n = mixdog_js::number_to_string;
    if from < 1.0 || to < 1.0 {
        return Err(format!("Error: pages \"{trimmed}\" out of range — page numbers are 1-based"));
    }
    if to < from {
        return Err(format!("Error: pages \"{trimmed}\" inverted — end ({}) precedes start ({})", n(to), n(from)));
    }
    if to - from + 1.0 > READ_PDF_MAX_PAGES_PER_CALL as f64 {
        return Err(format!("Error: pages \"{trimmed}\" spans {} pages; max {READ_PDF_MAX_PAGES_PER_CALL} per request — narrow the range", n(to - from + 1.0)));
    }
    Ok(Some((from, to)))
}

/// `pageHasTextLayer`: the page's text holds `PDF_TEXT_LAYER_MIN_CHARS` UTF-16 units besides white space.
fn page_has_text_layer(text: &str) -> bool {
    text.chars().filter(|c| !mixdog_js::is_js_space(*c)).map(char::len_utf16).sum::<usize>() >= PDF_TEXT_LAYER_MIN_CHARS
}

/// `pageList`: the pages, past six cut to the first six and an ellipsis.
fn page_list(pages: &[u64]) -> String {
    let shown = pages.iter().take(6).map(u64::to_string).collect::<Vec<_>>().join(", ");
    if pages.len() > 6 { format!("{shown}, …") } else { shown }
}

/// `capPdfText`: the text cut to `max` bytes of UTF-8, the cut marked.
fn cap_pdf_text(mut text: String, max: usize) -> String {
    if text.len() > max {
        text.truncate(byte_prefix(&text, max).len());
        text.push_str("\n\n");
        text.push_str(&cap_marker(&format_cap_size(max), "PDF text cut", None, "read a narrower pages range"));
    }
    text
}

fn take_text(value: &mut JsonValue, key: &str) -> Option<String> {
    match value.get_mut(key)?.take() {
        JsonValue::String(text) => Some(text),
        _ => None,
    }
}

pub(super) fn image_inline_refusal(display: &str, size: u64) -> String {
    format!(
        "Error: image \"{display}\" is {size} bytes, over the {IMAGE_MAX_BYTES}-byte inline-view cap (image resizing unavailable: install the optional \"sharp\" dependency to auto-downsample). Convert/resize before reading."
    )
}

fn pdf_image_stream_error(message: &str) -> ExtError {
    ExtError::Failed { code: "failed".to_owned(), message: message.to_owned() }
}

/// Consume exactly one checked image length, reusing its chunk when already contiguous.
fn take_pdf_image(chunks: &mut VecDeque<Vec<u8>>, offset: &mut usize, size: usize) -> Vec<u8> {
    if *offset == 0 && chunks.front().is_some_and(|chunk| chunk.len() == size) {
        return chunks.pop_front().expect("image chunk");
    }
    let mut image = Vec::with_capacity(size);
    while image.len() < size {
        let chunk = chunks.front().expect("checked image length");
        let taken = (chunk.len() - *offset).min(size - image.len());
        image.extend_from_slice(&chunk[*offset..*offset + taken]);
        *offset += taken;
        if *offset == chunk.len() {
            chunks.pop_front();
            *offset = 0;
        }
    }
    image
}

/// What a page without a text layer shows (`scannedPageBodies`): its page image, or a note in place of its text.
enum Scanned {
    Image(ToolPart),
    Note(String),
    /// What the OCR engine read off the page.
    Ocr(String),
}

/// The image type of a path by its extension (`imageMimeForPath`).
pub(super) fn image_ext(raw: &str) -> Option<&'static str> {
    match Path::new(raw).extension()?.to_string_lossy().to_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// The bytes [`sniffed_image`] reads: the longest signature it checks (WebP's `RIFF....WEBP`).
pub(super) const IMAGE_SIGNATURE_BYTES: u64 = 12;

/// The image type of a path with no extension, by its signature (`SNIFFED_IMAGE_TYPES`).
pub(super) fn sniffed_image(head: &[u8]) -> Option<&'static str> {
    // Every signature below lies within the first `IMAGE_SIGNATURE_BYTES`.
    if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF8") {
        Some("image/gif")
    } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// `imageMetadataText`: the line that precedes a resized image.
fn image_metadata(image: &ResizedImage, source: &str) -> String {
    let (ow, oh, dw, dh) = (image.original_w, image.original_h, image.display_w, image.display_h);
    if ow == 0 || oh == 0 || dw == 0 || dh == 0 {
        return format!("[Image source: {source}]");
    }
    let mut parts = vec![format!("source: {source}"), format!("{ow}x{oh}")];
    if ow != dw || oh != dh {
        let scale = mixdog_js::math::to_fixed(f64::from(ow) / f64::from(dw), 2);
        parts.push(format!("displayed at {dw}x{dh}. Multiply coordinates by {scale} to map to the original image."));
    } else {
        parts.push(format!("displayed at {dw}x{dh}"));
    }
    format!("[Image: {}]", parts.join(", "))
}
/// `joinedNotebookText(value) || ''` as a template inserts it: an array joined with nothing (each element as
/// `String` gives it, null as empty), anything else as `String(value)`; a falsy result is none.
fn notebook_text(value: Option<&JsonValue>) -> Option<String> {
    let value = value.filter(|v| js_truthy(v))?;
    let text = match value {
        JsonValue::Array(items) => items
            .iter()
            .map(|item| match item {
                JsonValue::Null => String::new(),
                JsonValue::String(s) => s.clone(),
                other => mixdog_js::value_to_string(other),
            })
            .collect(),
        JsonValue::String(s) => s.clone(),
        other => mixdog_js::value_to_string(other),
    };
    (!text.is_empty()).then_some(text)
}

use mixdog_js::truthy as js_truthy;
use mixdog_ooxml_text::hangul::HangulFormat;
use mixdog_ooxml_text::hangul::hangul_format;

/// `capNotebookText`: text blocks kept until `max` UTF-16 units, the one that crosses it cut, then the cut marked;
/// image blocks pass uncounted.
fn cap_notebook_text(blocks: Vec<ToolPart>, max: usize) -> Vec<ToolPart> {
    let mut running = 0usize;
    let mut truncated = false;
    let mut capped = Vec::new();
    for block in blocks {
        let ToolPart::Text(text) = &block else {
            capped.push(block);
            continue;
        };
        if running >= max {
            truncated = true;
            continue;
        }
        let length = mixdog_js::utf16_len(text);
        if running + length > max {
            capped.push(ToolPart::Text(mixdog_js::slice_utf16(text, max - running)));
            running = max;
            truncated = true;
        } else {
            running += length;
            capped.push(block);
        }
    }
    if truncated {
        capped.push(ToolPart::Text(format!(
            "\n\n{}",
            cap_marker(&format_cap_size(max), "notebook cells cut", None, "grep the notebook for the cell text you need")
        )));
    }
    capped
}

/// A regular file named `.ipynb` (any case, as Node lowercases `extname`).
pub(super) fn is_notebook(stat: &mixdog_core_api::domain::fs::FileStat, raw: &str) -> bool {
    stat.kind == EntryKind::File && Path::new(raw.trim()).extension().is_some_and(|x| x.eq_ignore_ascii_case("ipynb"))
}

/// A document the extension host extracts.
pub(super) enum Document {
    Pdf,
    Ooxml,
}

fn document_ext(ext: &std::ffi::OsStr) -> Option<Document> {
    match ext.to_string_lossy().to_lowercase().as_str() {
        "pdf" => Some(Document::Pdf),
        "docx" | "pptx" | "xlsx" | "xlsm" | "hwp" | "hwpx" => Some(Document::Ooxml),
        _ => None,
    }
}

/// Whether the name alone says that a read of a small file at `path` takes its bytes whole, and so tells them
/// ([`ToolOutput::read_files`]): the extension host opens a document itself.
pub(in crate::fs) fn reads_whole(path: &Path) -> bool {
    path.extension().is_some_and(|ext| document_ext(ext).is_none())
}

/// The document a file is, as `readMediaFile` tells it by the name: a PDF by its `.pdf` extension, or by its signature
/// on a path with no extension (`sniffedMediaType`); an Office file by its extension. A Hangul document is one by its
/// container under any name, for sites serve it under names of their own. Any other file is read as text or binary,
/// whatever its bytes.
pub(super) fn document_kind(bytes: &[u8], raw: &str) -> Option<Document> {
    match Path::new(raw).extension() {
        None if bytes.starts_with(b"%PDF-") => Some(Document::Pdf),
        Some(ext) if document_ext(ext).is_some() => document_ext(ext),
        // The bare signature of a 3.x file is also how a text about it may begin.
        _ if !bytes.starts_with(b"HWP") && hangul_format(bytes).is_some() => Some(Document::Ooxml),
        _ => None,
    }
}

/// Node's `Buffer.from(text, 'base64')`: the standard and URL-safe alphabets, every other character (line breaks
/// included) skipped, decoding ended by the first `=`; a trailing lone sextet carries no byte. Node reads the string's
/// UTF-16 code units through their low byte (nbytes `Base64Decode` over `uint16_t`), so `Ł` (U+0141) counts as `A` and
/// `丽` (U+4E3D) as `=`; an astral character is a surrogate pair, whose high half (0xD8xx-0xDBxx) has a low byte of its
/// own, `=` for U+1F600's 0xD83D.
fn node_base64(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for unit in text.encode_utf16() {
        let b = unit as u8;
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

impl ReadTool {
    /// One extension-pool call over `abs`, with access approved for only that path.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    fn ext_stream(
        &self,
        ctx: &ToolContext,
        method: &str,
        params: JsonValue,
        abs: &AbsPath,
    ) -> Result<Result<Box<dyn mixdog_core_api::domain::common::EventSource<ExtFrame>>, ExtError>, ToolError> {
        let Some(pool) = &self.ext else {
            return Err(fail(
                ToolErrorCode::Unavailable { capability: method.to_owned(), reason: "no extension host".to_owned() },
                format!("Error: {method} is unavailable: no extension host"),
            ));
        };
        let call = ExtCall { thread: ctx.thread_id.clone(), method: method.to_owned(), params, paths: vec![abs.clone()] };
        Ok(pool.call(call))
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError contract")]
    async fn ext_call(&self, ctx: &ToolContext, method: &str, params: JsonValue, abs: &AbsPath) -> Result<Result<JsonValue, ExtError>, ToolError> {
        let mut stream = match self.ext_stream(ctx, method, params, abs)? {
            Ok(s) => s,
            Err(e) => return Ok(Err(e)),
        };
        loop {
            match guarded(ctx, "read", stream.next()).await? {
                Some(ExtFrame::Chunk(_)) => {}
                Some(ExtFrame::Done(done)) => return Ok(done),
                None => return Ok(Err(ExtError::UnknownWorker)),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    pub(super) async fn document(
        &self,
        ctx: &ToolContext,
        abs: &AbsPath,
        stat: &mixdog_core_api::domain::fs::FileStat,
        document: Document,
        bytes: &[u8],
        pages: Option<&JsonValue>,
        mode: Mode,
    ) -> Result<Body, ToolError> {
        let mut body = match document {
            // A PDF read records no snapshot (`readMediaFile` calls `_recordReadSnapshot` for OOXML and notebooks only).
            Document::Pdf => return self.pdf(ctx, abs, bytes, stat.len, pages, matches!(mode, Mode::Child { .. })).await,
            Document::Ooxml => self.ooxml_text(ctx, abs).await?,
        };
        if let Some(v) = FileVersion::of(stat)
            && !body.failed()
        {
            body.observed = Some(Observed { path: fwd(abs.as_path()), version: v, meta: SnapshotMeta { replace_existing: true, ..SnapshotMeta::new("read") } });
        }
        Ok(body)
    }

    /// `extractOoxmlText` within the read's output budget (`READ_MAX_OUTPUT_BYTES`), run by the extension host: the
    /// document's text, or its failure as `Error:` text.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn ooxml_text(&self, ctx: &ToolContext, abs: &AbsPath) -> Result<Body, ToolError> {
        let params = serde_json::json!({ "path": fwd(abs.as_path()), "maxOutputBytes": output_max_bytes() });
        Ok(Body::text(match self.ext_call(ctx, "ooxml.text", params, abs).await? {
            Ok(mut value) => take_text(&mut value, "text").unwrap_or_default(),
            // A release worker ends on a panic of the Hangul engine, and would again on the same file.
            Err(ExtError::HostExited { .. }) if HangulFormat::of_name(&abs.as_path().to_string_lossy()).is_some() => {
                "Error: the Hangul document engine stopped on this file; it may be damaged — save it again in Hangul, then read that copy".to_owned()
            }
            Err(e) => ext_error_text(&e),
        }))
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn pdf(&self, ctx: &ToolContext, abs: &AbsPath, bytes: &[u8], size: u64, pages: Option<&JsonValue>, text_only: bool) -> Result<Body, ToolError> {
        let range = match parse_pages_arg(pages) {
            Ok(range) => range,
            Err(refusal) => return Ok(Body::text(refusal)),
        };
        let path = fwd(abs.as_path());
        // A file without the %PDF- signature: pdf.js reports why it is not one (`extractPdfTextBody`).
        if !bytes.starts_with(b"%PDF-") {
            let page_range = range.map(|(from, to)| serde_json::json!({ "from": from, "to": to }));
            let params = serde_json::json!({ "path": path, "extractText": true, "maxPages": "unlimited", "maxOutputBytes": output_max_bytes(), "pageRange": page_range });
            return Ok(Body::text(match self.ext_call(ctx, "pdf.inspect", params, abs).await? {
                Ok(mut value) => {
                    take_text(&mut value, "text").filter(|text| !text.is_empty()).unwrap_or_else(|| "(no text content extracted from PDF)".to_owned())
                }
                Err(e) => pdf_extraction_failed(&e),
            }));
        }
        let native = range.is_none() && !text_only && ctx.options.pdf_page_images && ctx.options.pdf_native_document && size <= MAX_PDF_BYTES;
        let mut params = serde_json::json!({ "path": path, "maxPages": "unlimited" });
        if native {
            params["includeSha256"] = JsonValue::Bool(true);
        }
        let inspected = match self.ext_call(ctx, "pdf.inspect", params, abs).await? {
            Ok(value) => value,
            Err(e) => return Ok(Body::text(pdf_inspect_error(abs, &e))),
        };
        let page_count = inspected["pageCount"].as_u64().unwrap_or(0);
        if let Some((from, to)) = range {
            if from > page_count as f64 {
                let given = pages.and_then(JsonValue::as_str).unwrap_or_default();
                return Ok(Body::text(format!(
                    "Error: pages \"{given}\" out of range — this PDF has {page_count} page{}",
                    if page_count == 1 { "" } else { "s" }
                )));
            }
            return self.pdf_page_range(ctx, abs, page_count, (from as u64, to.min(page_count as f64) as u64), None, false).await;
        }
        if page_count > PDF_WHOLE_READ_MAX_PAGES {
            let note = format!(
                "Showing the first {PDF_PREVIEW_PAGES} pages; pass pages (e.g. \"{}-{}\", up to {READ_PDF_MAX_PAGES_PER_CALL} per call) to read the pages the request needs",
                PDF_PREVIEW_PAGES + 1,
                page_count.min(PDF_PREVIEW_PAGES + 10)
            );
            return self.pdf_page_range(ctx, abs, page_count, (1, PDF_PREVIEW_PAGES), Some(note), text_only).await;
        }
        if native {
            let data = read_range(ctx, abs, &display_path(abs.as_path(), &ctx.cwd), 0, MAX_PDF_BYTES + 1).await?;
            // Metadata alone cannot prove that the reread is the same PDF the worker opened.
            if data.len() as u64 > MAX_PDF_BYTES || inspected["sha256"].as_str() != Some(format!("{:x}", Sha256::digest(&data)).as_str()) {
                let reason = format!("Error: PDF {} changed during inspection; read it again.", pdf_file_label(abs));
                return Err(fail(ToolErrorCode::Failed { reason: reason.clone() }, reason));
            }
            return Ok(Body { parts: vec![ToolPart::Document { mime: "application/pdf".to_owned(), data }], rich: true, ..Body::default() });
        }
        self.pdf_page_range(ctx, abs, page_count, (1, page_count.max(1)), None, text_only).await
    }

    /// `readPdfPageRange`: the range's header, then each page in order, a page with a text layer as its text and one
    /// without as `scannedPageBodies` gives it. The text is capped at the read's output budget; images pass uncounted.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn pdf_page_range(
        &self,
        ctx: &ToolContext,
        abs: &AbsPath,
        page_count: u64,
        (from, to): (u64, u64),
        note: Option<String>,
        text_only: bool,
    ) -> Result<Body, ToolError> {
        let params = serde_json::json!({
            "path": fwd(abs.as_path()),
            "extractText": true,
            "readPages": true,
            "maxPages": "unlimited",
            "maxOutputBytes": output_max_bytes(),
            "pageRange": { "from": from, "to": to },
        });
        let mut extracted = match self.ext_call(ctx, "pdf.inspect", params, abs).await? {
            Ok(value) => value,
            Err(e) => return Ok(Body::text(pdf_extraction_failed(&e))),
        };
        let pages: Vec<_> = extracted
            .get_mut("pages")
            .and_then(JsonValue::as_array_mut)
            .into_iter()
            .flatten()
            .map(|entry| {
                let text = take_text(entry, "text").unwrap_or_default();
                let layer = entry["hasTextLayer"].as_bool().unwrap_or_else(|| page_has_text_layer(&text));
                (entry["page"].as_u64().unwrap_or(0), text, layer)
            })
            .collect();
        drop(extracted);
        let scanned: Vec<u64> = pages.iter().filter(|(_, _, layer)| !layer).map(|(page, _, _)| *page).collect();
        let bodies = self.scanned_page_bodies(ctx, abs, &scanned, text_only).await?;
        let layer = if scanned.is_empty() { "every page has a text layer".to_owned() } else { format!("scanned (no text layer): {}", page_list(&scanned)) };
        let note = note.map(|note| format!(". {note}")).unwrap_or_default();
        let header = format!("[PDF {}: pages {from}-{to} of {page_count}; {layer}{note}]", pdf_file_label(abs));
        Ok(pdf_pages_body(header, pages, bodies))
    }

    /// `scannedPageBodies`: each page without a text layer as its page image for a model that reads images
    /// (`pageMode: 'image'`), as the OCR engine's text for one that does not (`'ocr'`), or as a note in a batch
    /// (`textOnly`); a render or a recognition that fails leaves every such page a note.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn scanned_page_bodies(&self, ctx: &ToolContext, abs: &AbsPath, scanned: &[u64], text_only: bool) -> Result<HashMap<u64, Scanned>, ToolError> {
        let mut bodies = HashMap::new();
        if scanned.is_empty() {
            return Ok(bodies);
        }
        if text_only {
            for &page in scanned {
                let note = format!("(no text layer: a scanned page. Read this PDF on its own with pages=\"{page}\" to see it as an image or OCR text.)");
                bodies.insert(page, Scanned::Note(note));
            }
            return Ok(bodies);
        }
        if ctx.options.pdf_page_ocr {
            let params = serde_json::json!({ "path": fwd(abs.as_path()), "pages": scanned });
            match self.ext_call(ctx, "pdf.ocr", params, abs).await? {
                Ok(mut value) => {
                    for entry in value.as_array_mut().into_iter().flatten() {
                        let read = take_text(entry, "text").filter(|text| !text.is_empty()).unwrap_or_else(|| "(OCR found no text on this page)".to_owned());
                        bodies.insert(entry["page"].as_u64().unwrap_or(0), Scanned::Ocr(read));
                    }
                }
                Err(e) => {
                    let note = format!(
                        "(no text layer, and OCR is unavailable here: {}. OCR language data downloads on first use, so this needs a network connection once; after that it works offline. A model that accepts images can read these pages as page images instead.)",
                        ext_error_message(&e)
                    );
                    bodies.extend(scanned.iter().map(|&page| (page, Scanned::Note(note.clone()))));
                }
            }
            return Ok(bodies);
        }
        match self.render_pdf_pages(ctx, abs, scanned).await? {
            Ok(images) => bodies.extend(images.into_iter().map(|(page, image)| (page, Scanned::Image(image)))),
            Err(e) => {
                let note = format!("(no text layer, and the page image could not be rendered: {})", ext_error_message(&e));
                bodies.extend(scanned.iter().map(|&page| (page, Scanned::Note(note.clone()))));
            }
        }
        Ok(bodies)
    }

    /// `renderPdfPageImages`: the pages' images, `PDF_RENDER_BATCH` pages a `pdf.render` call; each image is its byte
    /// count's share of the call's chunks, in `images` order.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn render_pdf_pages(&self, ctx: &ToolContext, abs: &AbsPath, pages: &[u64]) -> Result<Result<Vec<(u64, ToolPart)>, ExtError>, ToolError> {
        let mut out = Vec::new();
        for batch in pages.chunks(PDF_RENDER_BATCH) {
            let params = serde_json::json!({ "path": fwd(abs.as_path()), "pages": batch, "maxWidth": PDF_PAGE_IMAGE_WIDTH });
            let mut stream = match self.ext_stream(ctx, "pdf.render", params, abs)? {
                Ok(stream) => stream,
                Err(e) => return Ok(Err(e)),
            };
            let mut chunks = VecDeque::new();
            let mut received = 0usize;
            let value = loop {
                match guarded(ctx, "read", stream.next()).await? {
                    Some(ExtFrame::Chunk(bytes)) => {
                        received = received.saturating_add(bytes.len());
                        if received > batch.len() * PDF_PAGE_IMAGE_MAX_BYTES {
                            return Ok(Err(pdf_image_stream_error("page images exceed the attachment byte limit")));
                        }
                        if !bytes.is_empty() {
                            chunks.push_back(bytes);
                        }
                    }
                    Some(ExtFrame::Done(Ok(value))) => break value,
                    Some(ExtFrame::Done(Err(error))) => return Ok(Err(error)),
                    None => return Ok(Err(ExtError::UnknownWorker)),
                }
            };
            let Some(images) = value["images"].as_array().filter(|images| images.len() == batch.len()) else {
                return Ok(Err(pdf_image_stream_error("the renderer returned the wrong number of images")));
            };
            let mut offset = 0;
            for (image, &page) in images.iter().zip(batch) {
                let size = image["bytes"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
                if image["page"].as_u64() != Some(page) || size == 0 || size > received || size > PDF_PAGE_IMAGE_MAX_BYTES {
                    return Ok(Err(pdf_image_stream_error("invalid page image length or page number")));
                }
                let data = take_pdf_image(&mut chunks, &mut offset, size);
                received -= size;
                let pixels = |key: &str| image[key].as_u64().and_then(|n| u32::try_from(n).ok());
                out.push((
                    page,
                    ToolPart::Image {
                        mime: image["mimeType"].as_str().unwrap_or("image/png").to_owned(),
                        data: ImageData::Bytes(data),
                        width: pixels("width"),
                        height: pixels("height"),
                    },
                ));
            }
            if received != 0 {
                return Ok(Err(pdf_image_stream_error("extra bytes after the page images")));
            }
        }
        Ok(Ok(out))
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    pub(super) async fn notebook(&self, ctx: &ToolContext, e: &Entry, abs: &AbsPath, size: u64, text_only: bool) -> Result<Body, ToolError> {
        let failed = |text: String| Ok(Body { error: true, ..Body::text(text) });
        if e.ranged && !e.injected {
            return failed(IPYNB_RANGE_REFUSAL.to_owned());
        }
        if size > MAX_FILE_BYTES {
            return failed(format!("Error: notebook too large (size: {size}B, cap: {MAX_FILE_BYTES}B) — use a cell range to narrow"));
        }
        let text = match ctx.files.read(ctx.io.interactive, abs.clone(), ReadRange::default()).await {
            Ok(read) => {
                note_read(abs, &read.bytes, || hash_bytes(&read.bytes));
                String::from_utf8_lossy(&read.bytes).into_owned()
            }
            Err(err) => return Err(fs_failure(&err, &display_path(abs.as_path(), &ctx.cwd))),
        };
        if let Some(message) = mixdog_js::v8_json_parse_error(&text) {
            return failed(format!("Error: ipynb parse failed — {message}"));
        }
        let notebook: JsonValue = serde_json::from_str(&text).unwrap_or(JsonValue::Null);
        let full_path = abs.as_path().to_string_lossy().into_owned();
        if notebook.is_null() {
            return failed(notebook_null_property("cells"));
        }
        let cells = notebook.get("cells").and_then(JsonValue::as_array).cloned().unwrap_or_default();
        // Blocks in notebook order: runs of rendered cells as one text, each embedded image after its cell.
        let mut blocks: Vec<ToolPart> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        let mut text_len = 0usize;
        let flush = |texts: &mut Vec<String>, blocks: &mut Vec<ToolPart>| {
            if !texts.is_empty() {
                blocks.push(ToolPart::Text(texts.join("\n\n")));
                texts.clear();
            }
        };
        for (index, cell) in cells.iter().enumerate() {
            if cell.is_null() {
                return failed(notebook_null_property("cell_type"));
            }
            match cell.get("cell_type").and_then(JsonValue::as_str) {
                Some("markdown") => {
                    let source = notebook_text(cell.get("source")).unwrap_or_default();
                    text_len += mixdog_js::utf16_len(&source);
                    texts.push(source);
                }
                Some("code") => {
                    let (block, images) = match notebook_code_cell(cell, index, &full_path) {
                        Ok(rendered) => rendered,
                        Err(message) => return failed(message),
                    };
                    let fenced = format!("```python\n{block}\n```");
                    text_len += mixdog_js::utf16_len(&fenced);
                    texts.push(fenced);
                    if !text_only && !images.is_empty() {
                        flush(&mut texts, &mut blocks);
                        for (mime, b64) in images {
                            blocks.extend(self.notebook_image(ctx, &format!("{full_path} [cell {index}]"), &b64, mime).await);
                        }
                    }
                }
                _ => {}
            }
        }
        flush(&mut texts, &mut blocks);
        if text_len > output_max_bytes() {
            blocks = cap_notebook_text(blocks, output_max_bytes());
        }
        if blocks.is_empty() {
            return Ok(Body::text("(empty notebook)"));
        }
        if !blocks.iter().any(|b| matches!(b, ToolPart::Image { .. })) {
            let joined = blocks.iter().map(|b| if let ToolPart::Text(t) = b { t.as_str() } else { "" }).collect::<Vec<_>>().join("\n\n");
            return Ok(Body::text(if joined.is_empty() { "(empty notebook)".to_owned() } else { joined }));
        }
        Ok(Body { parts: blocks, rich: true, ..Body::default() })
    }

    /// `imageBlocksFromBuffer` (after Node's `Buffer.from(b64, 'base64')`) for a notebook image: its resize note and the resized image, or nothing when it
    /// cannot be resized (the cell keeps its placeholder).
    async fn notebook_image(&self, ctx: &ToolContext, source: &str, b64: &str, mime: &'static str) -> Vec<ToolPart> {
        let bytes = node_base64(b64);
        let Some(images) = &self.images else { return Vec::new() };
        if bytes.is_empty() {
            return Vec::new();
        }
        let format = mime.split('/').nth(1).unwrap_or("png");
        match guarded(ctx, "read", images.resize(&ctx.thread_id, &bytes, format)).await {
            Ok(Ok(Some(image))) => match base64::engine::general_purpose::STANDARD.decode(&image.data_base64) {
                Ok(data) => vec![
                    ToolPart::Text(image_metadata(&image, source)),
                    ToolPart::Image { mime: image.mime, data: ImageData::Bytes(data), width: None, height: None },
                ],
                Err(_) => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// `readImageAsContent`: the resized image behind its metadata line; without a resizer, the
    /// original under the inline-view cap.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    pub(super) async fn image_body(&self, ctx: &ToolContext, display: &str, bytes: Vec<u8>, mime: &'static str) -> Result<Body, ToolError> {
        let body = self.image_content(ctx, display, bytes, mime).await?;
        // Every answer of an image read, its refusals too, is a structured result to a batch.
        Ok(Body { rich: true, ..body })
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn image_content(&self, ctx: &ToolContext, display: &str, bytes: Vec<u8>, mime: &'static str) -> Result<Body, ToolError> {
        if bytes.is_empty() {
            return Ok(Body::text(format!("Error: image \"{display}\" is empty (0 bytes).")));
        }
        let format = mime.split('/').nth(1).unwrap_or("png");
        let resized = match &self.images {
            Some(images) => guarded(ctx, "read", images.resize(&ctx.thread_id, &bytes, format)).await?,
            None => Ok(None),
        };
        match resized {
            Err(ImageResizeError::Invalid) => Ok(Body::text(format!("Error: image \"{display}\" is invalid or corrupt and was not attached."))),
            // The host failing is not sharp being absent: the image was never judged.
            Err(ImageResizeError::Host(e)) => Err(fail(
                ToolErrorCode::Unavailable { capability: "image resize".to_owned(), reason: format!("the extension host failed: {e:?}") },
                format!("Error: image \"{display}\" could not be resized: the extension host failed ({e:?})"),
            )),
            Ok(Some(image)) => {
                let Ok(data) = base64::engine::general_purpose::STANDARD.decode(&image.data_base64) else {
                    return Err(fail(
                        ToolErrorCode::Unavailable { capability: "image resize".to_owned(), reason: "the resizer returned invalid base64".to_owned() },
                        format!("Error: image \"{display}\" could not be resized: the resizer returned invalid base64"),
                    ));
                };
                Ok(Body {
                    parts: vec![
                        ToolPart::Text(image_metadata(&image, display)),
                        ToolPart::Image { mime: image.mime, data: ImageData::Bytes(data), width: None, height: None },
                    ],
                    ..Body::default()
                })
            }
            Ok(None) => {
                if bytes.len() > IMAGE_MAX_BYTES {
                    return Ok(Body::text(image_inline_refusal(display, bytes.len() as u64)));
                }
                let base64_len = bytes.len().div_ceil(3) * 4;
                if base64_len > IMAGE_MAX_BASE64 {
                    return Ok(Body::text(format!(
                        "Error: image \"{display}\" base64 size {base64_len} exceeds the {IMAGE_MAX_BASE64}-byte API limit (image resizing unavailable). Resize before reading."
                    )));
                }
                Ok(Body { parts: vec![ToolPart::Image { mime: mime.to_owned(), data: ImageData::Bytes(bytes), width: None, height: None }], ..Body::default() })
            }
        }
    }
}
