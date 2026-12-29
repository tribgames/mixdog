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
use crate::decode::Fit;
use crate::decode::Format;
use crate::decode::Raster;
use crate::decode::decode;
use crate::decode::decode_to_fit;
use crate::decode::png_reader;
use crate::resize::fit_inside_owned;
use crate::resize::fit_inside_view;
use crate::tool_jpeg::attachment_bounds;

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

/// A still picture made to be shown on one screen: lossy WebP, upright.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Fitted {
    /// The size the original is drawn at, upright.
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// The picture in `bytes` fitted inside `width` x `height` without enlargement at [`DISPLAY`]'s quality, or `None` for one that
/// moves (one frame of it is not the picture), one that is drawn at any size (SVG) and one the bounds of an attachment's decode
/// refuse.
pub fn encode_fitted(bytes: &[u8], width: u32, height: u32) -> Option<Fitted> {
    if moves(bytes) {
        return None;
    }
    let (pixel_limit, budget) = attachment_bounds(bytes).ok()?;
    let edge = width.max(height);
    let decoded = decode_to_fit(bytes, pixel_limit, budget, Fit { width: edge, height: edge, upright: true }).ok()?;
    let turned = decoded.orientation >= 5;
    let (box_width, box_height) = if turned { (height, width) } else { (width, height) };
    let drawn = if turned { (decoded.height, decoded.width) } else { (decoded.width, decoded.height) };
    let upright = orient(fit_inside_owned(decoded.raster, box_width, box_height, true), decoded.orientation);
    let data = webp::encode_lossy(&upright, DISPLAY.quality).ok()?;
    Some(Fitted { width: drawn.0, height: drawn.1, data })
}

fn moves(bytes: &[u8]) -> bool {
    match Format::sniff(bytes) {
        Some(Format::Gif) => true,
        Some(Format::Webp) => bytes.get(12..16) == Some(b"VP8X") && bytes.get(20).is_some_and(|flags| flags & 0x02 != 0),
        Some(Format::Png) => png_reader(bytes).is_ok_and(|reader| reader.info().animation_control.is_some()),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header().unwrap().write_image_data(&vec![120; (width * height * 3) as usize]).unwrap();
        out
    }

    /// A picture is fitted inside the box with its shape kept and its own size told; a smaller one keeps its size; what moves is
    /// left to its original.
    #[test]
    fn a_picture_is_fitted_to_the_screen_and_a_moving_one_is_not() {
        let fitted = encode_fitted(&png(400, 200), 100, 300).unwrap();
        assert_eq!((fitted.width, fitted.height), (400, 200));
        assert_eq!(crate::drawn_size(&fitted.data), Some((100, 50)));
        assert_eq!(crate::drawn_size(&encode_fitted(&png(40, 20), 100, 300).unwrap().data), Some((40, 20)));
        assert!(encode_fitted(b"GIF89a\x01\x00\x01\x00\x00\x00\x00;", 100, 100).is_none());
        assert!(encode_fitted(b"not a picture", 100, 100).is_none());
    }
}
