//! The page of a JBIG2 stream (T.88 7.4.8): the buffer the regions are composed onto, filled with the default pixel by
//! the page information segment, and its delivery as the image the PDF filter produces.

use super::BitStream;
use super::image::{ComposeOp, Image};
use std::ops::Range;

/// The page buffer. It has the size of the PDF image (the page information segment's own size is not used) and its
/// bytes start as 0 (white).
pub struct Page {
    image: Image,
}

/// What the page information segment (type 48) says that matters here.
pub struct PageInfo {
    pub width: u32,
    pub height: u32,
    /// The page is filled with black rather than white.
    pub default_black: bool,
    /// The height a striped page is allocated with when its own height is unknown (0xFFFFFFFF).
    pub max_stripe_height: u16,
}

impl PageInfo {
    /// Reads the segment data: width, height, resolutions, flags, striping.
    pub fn read(stream: &mut BitStream) -> Option<PageInfo> {
        let width = stream.read_u32()?;
        let height = stream.read_u32()?;
        stream.read_u32()?;
        stream.read_u32()?;
        let flags = stream.read_u8()?;
        let striping = stream.read_u16()?;
        Some(PageInfo { width, height, default_black: flags & 4 != 0, max_stripe_height: striping & 0x7fff })
    }

    /// The bitmap a page without a given buffer is allocated as: a page whose size the decoder cannot allocate fails.
    pub fn can_allocate(&self) -> bool {
        let height = if self.height == u32::MAX { u32::from(self.max_stripe_height) } else { self.height };
        i32::try_from(self.width).is_ok_and(|w| i32::try_from(height).is_ok_and(|h| Image::new(w, h).is_some()))
    }
}

impl Page {
    /// A white page of the PDF image's size; `None` when the decoder could not allocate it.
    pub fn new(width: i32, height: i32) -> Option<Page> {
        Some(Page { image: Image::new(width, height)? })
    }

    /// The page information's default pixel.
    pub fn fill(&mut self, black: bool) {
        self.image.fill(black);
    }

    pub fn image(&self) -> &Image {
        &self.image
    }

    /// Composes the rows `rows` of a decoded region onto the page at (`x`, `y`).
    pub fn compose(&mut self, region: &Image, x: i32, y: i32, op: ComposeOp, rows: Range<i32>) {
        region.compose_rows_to(&mut self.image, x, y, op, rows);
    }

    /// The image the filter delivers: 0 = black, `(width + 7) / 8` bytes per row (the padding bits of a row come out
    /// as the page holds them, inverted).
    pub fn into_output(self) -> Vec<u8> {
        let width = self.image.width() as usize;
        let stride = self.image.stride();
        let pitch = width.div_ceil(8);
        let mut out = Vec::with_capacity(pitch * self.image.height() as usize);
        for row in self.image.data().chunks_exact(stride) {
            out.extend(row[..pitch].iter().map(|b| !b));
        }
        out
    }
}
