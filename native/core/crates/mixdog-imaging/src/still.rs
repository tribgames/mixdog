//! Still renditions of the media store: `renditions.mjs`'s `renditionSpec` and `encodeStill`, and the lossy WebP
//! encoder `encode.rs` calls for a resized WebP input (sharp's default WebP quality is 80).
//!
//! A rendition is the picture rotated upright by its EXIF orientation (a phone photo would otherwise land sideways in
//! the grid), fitted inside a square of the variant's edge without enlargement, and written as lossy WebP at the
//! variant's quality, the alpha kept when there is one. A source that does not decode has no rendition: Node's
//! `encodeStill` answers `null` and does not tell a missing decoder from a bad source either.

#[path = "webp.rs"]
mod webp;

use crate::decode::DEFAULT_PIXEL_LIMIT;
use crate::decode::Raster;
use crate::decode::decode;
use crate::resize::fit_inside_view;

pub(crate) use webp::encode_lossy as encode_webp;

/// One variant of a rendition (`SPECS` of `renditions.mjs`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StillSpec {
    /// The long edge in pixels.
    pub max_edge: u32,
    /// The WebP quality.
    pub quality: u8,
}

/// The gallery tile.
pub const THUMB: StillSpec = StillSpec { max_edge: 512, quality: 70 };

/// What a detail view shows.
pub const DISPLAY: StillSpec = StillSpec { max_edge: 2048, quality: 82 };

/// `renditionSpec`: the spec of a variant name, or `None` when the caller asked for the original.
pub fn rendition_spec(variant: &str) -> Option<StillSpec> {
    match variant {
        "thumb" => Some(THUMB),
        "display" => Some(DISPLAY),
        _ => None,
    }
}

/// `encodeStill`'s answer: the extension of the file (`.webp`) and its bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Still {
    pub extension: &'static str,
    pub data: Vec<u8>,
}

/// Turns `raster` upright for an EXIF `orientation` (1 to 8; anything else leaves it as it is): what sharp's `rotate()`
/// with no argument does.
pub(crate) fn orient(raster: Raster, orientation: u8) -> Raster {
    if !(2..=8).contains(&orientation) {
        return raster;
    }
    let (width, height, channels) = (raster.width as usize, raster.height as usize, raster.channels());
    let swaps = orientation >= 5;
    let (out_width, out_height) = if swaps { (height, width) } else { (width, height) };
    let mut data = vec![0u8; raster.data.len()];
    for out_y in 0..out_height {
        for out_x in 0..out_width {
            let (x, y) = match orientation {
                2 => (width - 1 - out_x, out_y),
                3 => (width - 1 - out_x, height - 1 - out_y),
                4 => (out_x, height - 1 - out_y),
                5 => (out_y, out_x),
                6 => (out_y, height - 1 - out_x),
                7 => (width - 1 - out_y, height - 1 - out_x),
                _ => (width - 1 - out_y, out_x),
            };
            let from = (y * width + x) * channels;
            let to = (out_y * out_width + out_x) * channels;
            data[to..to + channels].copy_from_slice(&raster.data[from..from + channels]);
        }
    }
    Raster { width: out_width as u32, height: out_height as u32, has_alpha: raster.has_alpha, data }
}

/// `encodeStill`: the lossy WebP rendition of the image in `bytes` for `spec`, or `None` when the bytes do not
/// decode (or cannot be written).
pub fn encode_still(bytes: &[u8], spec: StillSpec) -> Option<Still> {
    let decoded = decode(bytes, DEFAULT_PIXEL_LIMIT).ok()?;
    let upright = orient(decoded.raster, decoded.orientation);
    let fitted = fit_inside_view(&upright, spec.max_edge, spec.max_edge, true);
    let data = webp::encode_lossy(&fitted, spec.quality).ok()?;
    Some(Still { extension: ".webp", data })
}
