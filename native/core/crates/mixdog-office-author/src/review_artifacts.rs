//! `authoring/pptx-review-artifacts.mjs`: what the author call and the standalone render hand back besides the
//! pages: the composition receipt (an authored deck read against the brief it was written to) and the contact sheet
//! written beside the deck. Author and standalone render expose the same review artifacts; QA uses the raw page
//! preview, so contact sheets never enter pixel-level page checks.
//!
//! The receipt itself (`pptx-receipt.mjs`, the rendered air of `quality/render-air.mjs`, the session snapshot it is
//! read from) belongs to the engine; [`Receipts`] is the seam through which this module asks for them.

use mixdog_fonts::registry::Registry;
use mixdog_fsio::WriteProof;
use mixdog_js::to_number_of;
use mixdog_office_base::values::truthy;
use mixdog_office_base::write_note::WriteNote;
use serde_json::{Map, Value};

use crate::contact_sheet::{ContactSheet, DEFAULT_WIDTH, write_contact_sheet};

/// Up to four slides arrive as page images the reader already sees in order; the sheet's pixels repeat them. The
/// file is written either way.
pub const CONTACT_SHEET_IMAGE_MIN_PAGES: usize = 4;

/// What a review reads of the session the deck belongs to.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ReviewSession {
    /// A PDF of designed pages (`authoredFrame`): the receipt its working deck was read into at author time.
    pub authored_frame: bool,
    /// That receipt (`frameReceipt`).
    pub frame_receipt: Option<Value>,
    /// The deck was written by `author` (`authored === true`), so it has a brief to be read against.
    pub authored: bool,
}

/// The engine's receipt functions the review calls.
pub trait Receipts {
    /// `readCompositionReceipt`: the session's saved deck read against its brief (the snapshot with styles, then
    /// `compositionReceipt`); `None` when the snapshot cannot be taken.
    fn composition_receipt(&self) -> Option<Value>;
    /// `renderedAirByPage` of the page images, then `attachRenderedAir` onto the receipt; the receipt stays as it is
    /// when the air cannot be measured.
    fn attach_rendered_air(&self, receipt: &mut Value, images: &[Value]);
    /// `receiptForDelivery`: the receipt as the result carries it.
    fn for_delivery(&self, receipt: Value) -> Value;
}

/// `Number(value) || 0`.
fn count_of(value: Option<&Value>) -> f64 {
    let number = to_number_of(value);
    if number.is_nan() { 0.0 } else { number }
}

/// The receipt of the deck behind `preview`, or `None` when it has none.
fn receipt_of(session: &ReviewSession, receipts: &dyn Receipts, preview: &Value, images: &[Value]) -> Option<Value> {
    let found = if session.authored_frame {
        session.frame_receipt.clone()
    } else if session.authored {
        receipts.composition_receipt()
    } else {
        None
    };
    let mut receipt = found.filter(truthy)?;
    receipts.attach_rendered_air(&mut receipt, images);
    // A render of some pages answers for those pages; the deck line still reads the whole sequence.
    let mut rendered: Vec<f64> = Vec::new();
    for image in images {
        let page = to_number_of(image.get("page"));
        if page > 0.0 && !rendered.contains(&page) {
            rendered.push(page);
        }
    }
    if !rendered.is_empty() && (rendered.len() as f64) < count_of(preview.get("pageCount")) {
        if let Some(slides) = receipt.get_mut("slides").and_then(Value::as_array_mut) {
            slides.retain(|slide| rendered.contains(&to_number_of(slide.get("slide"))));
        }
    }
    Some(receipts.for_delivery(receipt))
}

/// The preview with the review artifacts added: `receipt` where the deck has one, `contactSheet` (the sheet without its
/// pixels) where the deck has two pages or more, and the sheet as a last image (`page: 0`) past four slides. A sheet
/// that could not be made leaves the result without one.
pub fn pptx_review_artifacts<P: WriteProof>(
    proof: &P,
    registry: &Registry,
    note: &dyn WriteNote,
    session: &ReviewSession,
    receipts: &dyn Receipts,
    preview: &Value,
) -> Value {
    let mut result: Map<String, Value> = preview.as_object().cloned().unwrap_or_default();
    let images: Vec<Value> = match preview.get("_images") {
        Some(Value::Array(list)) => list.clone(),
        _ => Vec::new(),
    };
    result.insert("_images".to_owned(), Value::Array(images.clone()));
    if let Some(receipt) = receipt_of(session, receipts, preview, &images) {
        result.insert("receipt".to_owned(), receipt);
    }
    // A preview without a string `output` has nowhere to put the sheet (Node's `extname` throws and the sheet is skipped).
    if let Some(output) = preview.get("output").and_then(Value::as_str)
        && let Ok(Some(sheet)) = write_contact_sheet(proof, registry, note, &images, output, DEFAULT_WIDTH)
    {
        attach_sheet(&mut result, &sheet, preview, images.len());
    }
    Value::Object(result)
}

fn attach_sheet(result: &mut Map<String, Value>, sheet: &ContactSheet, preview: &Value, image_count: usize) {
    let meta = sheet.meta();
    result.insert("contactSheet".to_owned(), Value::Object(meta.clone()));
    let declared = count_of(preview.get("pageCount"));
    let pages = if declared == 0.0 { image_count as f64 } else { declared };
    if pages > CONTACT_SHEET_IMAGE_MIN_PAGES as f64 {
        let mut image = Map::new();
        image.insert("page".to_owned(), Value::from(0));
        image.extend(meta);
        image.insert("data".to_owned(), Value::String(sheet.data.clone()));
        if let Some(Value::Array(list)) = result.get_mut("_images") {
            list.push(Value::Object(image));
        }
    }
}
