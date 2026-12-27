//! The page rasteriser: a page drawn to RGBA the way pdf.js draws it on `@napi-rs/canvas` in Node
//! (`page.render({ canvas, canvasContext, viewport, background: 'rgb(255,255,255)' })` of
//! `src/runtime/office/pdf/pdf-render.mjs`), over [`mixdog_raster::canvas::Canvas`] (tiny-skia).
//!
//! The page's operator list ([`crate::oplist::get_operator_list`]) is executed by the painter, pdf.js's `CanvasGraphics`:
//! the white background, the viewport transform, fills and strokes with every line state and dash, clipping (non-zero
//! and even-odd, intersected through `W` and `W*`, the bounding boxes of forms and groups, text clip modes), image
//! XObjects, inline images and image masks (drawn as pdf.js chooses to: halved while oversized, interpolated by the
//! image's `Interpolate` or the output scale, placed on whole pixels when axis aligned), optional content, and text in
//! every rendering mode drawn from glyph outlines supplied through [`FontDrawing`].
//!
//! Cancellation is the document's: the check runs between operators and before each image is decoded, and a cancelled
//! page fails with [`crate::PdfError::Cancelled`]. A page is rendered by one call on one thread; pages are rendered in
//! parallel by calling it from one lane job per page, each with a document opened from the same bytes (a
//! [`Document`] is not shared between threads).
//!
//! Beyond paths, images and text, the painter draws what pdf.js draws with the rest of its display layer: Type3 glyph
//! procedures (`text.rs`), shadings of every type and the `sh` operator (`shading.rs`), tiling and shading patterns
//! as fill, stroke, text and image mask colours (`pattern.rs`), and transparency groups, soft masks, constant alpha
//! and blend modes (`transparency.rs`). Two things pdf.js does are not done: knockout groups paint as ordinary groups,
//! and a non-isolated group does not take a copy of its backdrop with it.

mod images;
mod painter;
mod pattern;
mod shading;
mod text;
mod transparency;

use mixdog_raster::canvas::Canvas;

use std::collections::HashMap;
use std::sync::Arc;

use crate::document::Document;
use crate::error::{PdfError, Result};
use crate::oplist::{self, FontHandle, FontProvider, OperatorList};
use crate::page::Page;

pub use self::text::{AccentDraw, DrawnFont, FontDrawing, GlyphDraw};

use self::painter::{OptionalContentConfig, Painter, raster};

/// How a page is rendered.
pub struct RenderOptions<'a> {
    /// The viewport scale (`page.getViewport({ scale })`): pixels per point.
    pub scale: f64,
    /// The fonts of the operator-list pass (`translateFont`); `None` reads a page without text.
    pub fonts: Option<&'a dyn FontProvider>,
    /// The glyph outlines of those fonts; `None` draws no text (said once).
    pub drawing: Option<&'a dyn FontDrawing>,
}

/// A rendered page: the canvas (white background, the page painted on it), its size in pixels.
pub struct RenderedPage {
    pub canvas: Canvas,
}

impl RenderedPage {
    pub fn width(&self) -> u32 {
        self.canvas.width()
    }

    pub fn height(&self) -> u32 {
        self.canvas.height()
    }

    /// The pixels as straight RGBA8 (`getImageData`).
    pub fn rgba(&self) -> Result<Vec<u8>> {
        let data = self.canvas.get_image_data(0, 0, self.canvas.width(), self.canvas.height()).map_err(raster)?;
        Ok(data.into_data())
    }

    /// The page as a PNG file (`canvas.toBuffer('image/png')`).
    pub fn to_png(&self) -> Result<Vec<u8>> {
        self.canvas.to_png().map_err(raster)
    }
}

/// Renders `page`: its operator list, then the list painted.
pub fn render_page(document: &Document, page: &Page, options: &RenderOptions<'_>) -> Result<RenderedPage> {
    let operators = oplist::get_page_operators(document, page, options.fonts)?;
    paint_operator_list(document, page, &operators.list, options, operators.fonts)
}

/// Paints an operator list of `page` (the list [`render_page`] reads, or one built by the caller) on a white canvas of
/// the size of the page's viewport at `options.scale` (`Math.ceil` of the viewport's width and height). A list built by
/// the caller does not bring its fonts, so the text of its Type3 fonts moves the text position and draws nothing.
pub fn render_operator_list(document: &Document, page: &Page, list: &OperatorList, options: &RenderOptions<'_>) -> Result<RenderedPage> {
    paint_operator_list(document, page, list, options, Vec::new())
}

/// The list painted, with the fonts it was made with (their Type3 glyph procedures).
fn paint_operator_list(document: &Document, page: &Page, list: &OperatorList, options: &RenderOptions<'_>, fonts: Vec<FontHandle>) -> Result<RenderedPage> {
    document.guard().check_now()?;
    let viewport = page.viewport(options.scale);
    let (width, height) = (viewport.width.ceil(), viewport.height.ceil());
    if !(width >= 1.0 && height >= 1.0 && width <= f64::from(u32::MAX) && height <= f64::from(u32::MAX)) {
        return Err(PdfError::Unknown(format!("a page of {width} by {height} pixels cannot be rendered")));
    }
    let mut canvas = Canvas::new(width as u32, height as u32).map_err(raster)?;
    canvas.set_fill_color("rgb(255,255,255)");
    canvas.fill_rect(0.0, 0.0, width as f32, height as f32);
    canvas.set_fill_color("#000000");
    let m = viewport.transform;
    canvas.transform(m[0] as f32, m[1] as f32, m[2] as f32, m[3] as f32, m[4] as f32, m[5] as f32);
    let resources = page.resources(document)?;
    let optional_content = OptionalContentConfig::read(document)?;
    let mut painter = Painter::new(canvas, document, resources, options.drawing, optional_content);
    let type3: HashMap<String, FontHandle> = fonts.into_iter().filter(|font| font.type3.is_some()).map(|font| (font.loaded_name.clone(), font)).collect();
    painter.type3_fonts = Arc::new(type3);
    painter.execute(list)?;
    Ok(RenderedPage { canvas: painter.into_base_canvas() })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::document::OpenOptions;

    /// A one-page PDF whose content stream is `content`.
    fn pdf(media_box: &str, content: &[u8]) -> Vec<u8> {
        pdf_with(media_box, content, "<< >>", &[])
    }

    /// A stream object: `dict` entries (without `/Length`) and the bytes.
    fn stream(dict: &str, bytes: &[u8]) -> Vec<u8> {
        [format!("<< {dict} /Length {} >>\nstream\n", bytes.len()).as_bytes(), bytes, b"\nendstream"].concat()
    }

    /// A one-page PDF with `resources` for its page and `extra` objects, numbered from 5.
    fn pdf_with(media_box: &str, content: &[u8], resources: &str, extra: &[Vec<u8>]) -> Vec<u8> {
        let mut objects: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}] /Contents 4 0 R /Resources {resources} >>").into_bytes(),
            stream("", content),
        ];
        objects.extend(extra.iter().cloned());
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        let size = objects.len() + 1;
        out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
        for offset in offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
        out
    }

    #[test]
    fn a_cancelled_document_stops_the_render() {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let options = OpenOptions { cancel: Some(Arc::new(move || flag.load(Ordering::Relaxed))), ..OpenOptions::default() };
        let document = Document::open(pdf("0 0 10 10", b"0 0 5 5 re f"), &options).expect("opens while running");
        let page = document.page(0).expect("page");
        let render_options = RenderOptions { scale: 1.0, fonts: None, drawing: None };
        assert!(render_page(&document, &page, &render_options).is_ok());
        stop.store(true, Ordering::Relaxed);
        assert!(matches!(render_page(&document, &page, &render_options), Err(PdfError::Cancelled)));
    }
}
