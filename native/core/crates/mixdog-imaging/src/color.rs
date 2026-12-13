//! Colour management: libvips converts an image that carries an ICC profile to sRGB before it does anything else
//! (perceptual intent, 8 bit), and an image with CMYK inks to RGB through its profile. moxcms does the same here.
//!
//! A profile that cannot be read, or that does not describe the colour space of the pixels, leaves the pixels as they
//! are: libvips catches the failed transform and goes on with the untouched image. So does one beyond the limits below, which
//! bound what a conversion allocates whatever the profile holds.

use std::sync::Arc;

use moxcms::ColorProfile;
use moxcms::DataColorSpace;
use moxcms::Layout;
use moxcms::Transform8BitExecutor;
use moxcms::TransformOptions;

/// Pixels converted per call, so the working copy of a very large image stays small (a multiple of 3 and of 4).
const CHUNK_PIXELS: usize = 1 << 16;

/// The copy of one chunk a conversion works through (of CMYK inks, at most four bytes a pixel).
pub(crate) const WORKING_BYTES: u64 = CHUNK_PIXELS as u64 * 4;

/// The largest colour profile read, whole or inflated: a profile beyond it is not used and the picture keeps its stored colours.
/// Display and camera profiles are a few hundred bytes to a few kilobytes, lookup-table display and press profiles up to about
/// 3 MB; the profile parser itself refuses 10 MB.
pub const PROFILE_LIMIT: usize = 8 << 20;

/// The most bytes of the tags a conversion parses (the colorants, tone curves, white and black points, adaptation, code points and
/// the perceptual device-to-connection table; every text, measurement and other table is left out): beyond it the profile is not
/// used. Its largest part is that table, at most about 1 MB in a press profile (a 17-point CMYK grid of 16-bit samples is 0.5 MB).
pub const CONVERSION_TAGS_LIMIT: usize = 2 << 20;

/// The most a conversion through a profile allocates beside the pixels, the chunk it works through and the profile handed to it:
/// the copy of the tags it parses, what parsing them makes (each tag at most once more, a table's three curve sets and grid at
/// most four times), the parsed table taken to floats for the transform (four bytes a sample at most), and the transform's own
/// grids and curves.
pub const CONVERSION_BYTES: u64 = 9 * CONVERSION_TAGS_LIMIT as u64 + (4 << 20);

/// Converts 8-bit RGB (3 bytes a pixel) or RGBA (4 bytes, alpha kept) pixels from the colour space of `icc` to sRGB,
/// in place. Anything but an RGB-space profile is left alone.
pub fn rgb_to_srgb(data: &mut [u8], has_alpha: bool, icc: &[u8]) {
    let Some(transform) = to_srgb(has_alpha, icc) else { return };
    let stride = if has_alpha { 4 } else { 3 };
    for chunk in data.chunks_mut(CHUNK_PIXELS * stride) {
        let source = chunk.to_vec();
        if moxcms::TransformExecutor::transform(transform.as_ref(), &source, chunk).is_err() {
            // A failed transform is skipped like libvips skips it: the chunk keeps its colours (a transform that
            // wrote a part leaves the part, which is no worse than the profile's own range).
            chunk.copy_from_slice(&source);
        }
    }
}

/// The tags a conversion to sRGB (perceptual, the default intent) reads of a source profile. The device-to-connection tables of
/// the other intents, every connection-to-device table, the gamut table and the text and measurement tags are never read for it.
const CONVERSION_TAGS: [&[u8; 4]; 14] =
    [b"rXYZ", b"gXYZ", b"bXYZ", b"rTRC", b"gTRC", b"bTRC", b"kTRC", b"wtpt", b"lumi", b"meas", b"cicp", b"chad", b"bkpt", b"A2B0"];

/// `icc` with only the tags its conversion reads ([`CONVERSION_TAGS`]; of a kind listed twice the last, which the parser keeps),
/// each copied once into a profile allocated at its size, so that what parsing it makes is bounded by the bytes copied (a text tag
/// whose records all name one long string is never parsed). `None` when `icc` is beyond [`PROFILE_LIMIT`], its tag table or a
/// tag kept does not lie within it, the tags kept are beyond [`CONVERSION_TAGS_LIMIT`], or it has a table of another intent and
/// none of the perceptual one (the parser then takes no conversion from it).
fn conversion_profile(icc: &[u8]) -> Option<Vec<u8>> {
    if icc.len() > PROFILE_LIMIT {
        return None;
    }
    let read = |at: &[u8]| u32::from_be_bytes([at[0], at[1], at[2], at[3]]) as usize;
    let count = read(icc.get(128..132)?);
    let table = icc.get(132..count.checked_mul(12)?.checked_add(132)?)?;
    let mut kept = [None; CONVERSION_TAGS.len()];
    let mut other_intent = false;
    for entry in table.as_chunks::<12>().0 {
        other_intent |= matches!(&entry[..4], b"A2B1" | b"A2B2");
        let Some(slot) = CONVERSION_TAGS.iter().position(|tag| entry[..4] == tag[..]) else { continue };
        let (offset, size) = (read(&entry[4..8]), read(&entry[8..12]));
        offset.checked_add(size).filter(|&end| end <= icc.len())?;
        kept[slot] = Some((offset, size));
    }
    if other_intent && kept[CONVERSION_TAGS.len() - 1].is_none() {
        return None;
    }
    if kept.iter().flatten().map(|&(_, size)| size).sum::<usize>() > CONVERSION_TAGS_LIMIT {
        return None;
    }
    let data_at = 132 + 12 * kept.iter().flatten().count();
    let length = data_at + kept.iter().flatten().map(|&(_, size)| size.next_multiple_of(4)).sum::<usize>();
    let mut profile = Vec::with_capacity(length);
    profile.extend_from_slice(&icc[..128]);
    profile[..4].copy_from_slice(&(length as u32).to_be_bytes());
    profile.extend_from_slice(&(kept.iter().flatten().count() as u32).to_be_bytes());
    let mut at = data_at;
    for (tag, &(_, size)) in CONVERSION_TAGS.iter().zip(&kept).filter_map(|(tag, kept)| Some((tag, kept.as_ref()?))) {
        profile.extend_from_slice(*tag);
        profile.extend_from_slice(&(at as u32).to_be_bytes());
        profile.extend_from_slice(&(size as u32).to_be_bytes());
        at += size.next_multiple_of(4);
    }
    for &(offset, size) in kept.iter().flatten() {
        profile.extend_from_slice(&icc[offset..offset + size]);
        profile.resize(profile.len().next_multiple_of(4), 0);
    }
    Some(profile)
}

/// `icc` parsed for a conversion: only what [`conversion_profile`] keeps of it is handed to the parser.
fn parsed(icc: &[u8]) -> Option<ColorProfile> {
    ColorProfile::new_from_slice(&conversion_profile(icc)?).ok()
}

/// The transform from an RGB-space `icc` to sRGB; `None` when the profile cannot be read, is not RGB, or yields no transform.
fn to_srgb(has_alpha: bool, icc: &[u8]) -> Option<Arc<Transform8BitExecutor>> {
    let profile = parsed(icc)?;
    if profile.color_space != DataColorSpace::Rgb {
        return None;
    }
    let layout = if has_alpha { Layout::Rgba } else { Layout::Rgb };
    profile.create_transform_8bit(layout, &ColorProfile::new_srgb(), layout, TransformOptions::default()).ok()
}

/// [`rgb_to_srgb`] for a decoder that has no libvips behaviour to match (the OS HEIC codec): a profile that cannot be read, that
/// is not RGB, or whose transform fails on any pixel is an error, and the pixels are then not to be used.
#[cfg(any(windows, test))]
pub fn rgb_to_srgb_exactly(data: &mut [u8], has_alpha: bool, icc: &[u8]) -> Result<(), ProfileUnusable> {
    let transform = to_srgb(has_alpha, icc).ok_or(ProfileUnusable)?;
    let stride = if has_alpha { 4 } else { 3 };
    for chunk in data.chunks_mut(CHUNK_PIXELS * stride) {
        let source = chunk.to_vec();
        moxcms::TransformExecutor::transform(transform.as_ref(), &source, chunk).map_err(|_| ProfileUnusable)?;
    }
    Ok(())
}

/// An embedded colour profile that cannot take the pixels to sRGB.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg(any(windows, test))]
pub struct ProfileUnusable;

/// The CMYK-to-sRGB transform of a CMYK profile.
pub(crate) struct CmykConverter {
    transform: Arc<Transform8BitExecutor>,
    /// What black point compensation does to one sRGB channel value (see [`black_point_curve`]).
    compensation: [u8; 256],
}

impl CmykConverter {
    /// `None` when `icc` is not a readable CMYK profile.
    pub(crate) fn new(icc: &[u8]) -> Option<Self> {
        let profile = parsed(icc)?;
        if profile.color_space != DataColorSpace::Cmyk {
            return None;
        }
        // Eight-bit CMYK shares the layout of eight-bit RGBA.
        let transform = profile.create_transform_8bit(Layout::Rgba, &ColorProfile::new_srgb(), Layout::Rgb, TransformOptions::default()).ok()?;
        let compensation = black_point_curve(black_luminance(&profile).unwrap_or(0.0));
        Some(Self { transform, compensation })
    }

    /// `cmyk` is 4 bytes a pixel; an Adobe file stores the inks inverted (255 is no ink), which `inverted` undoes as
    /// libvips does. The answer is 3 bytes a pixel.
    pub(crate) fn convert(&self, cmyk: &[u8], inverted: bool) -> Option<Vec<u8>> {
        let mut rgb = vec![0u8; cmyk.len() / 4 * 3];
        for (source, target) in cmyk.chunks(CHUNK_PIXELS * 4).zip(rgb.chunks_mut(CHUNK_PIXELS * 3)) {
            let inks: Vec<u8> = if inverted { source.iter().map(|ink| 255 - ink).collect() } else { source.to_vec() };
            moxcms::TransformExecutor::transform(self.transform.as_ref(), &inks, target).ok()?;
            for value in target.iter_mut() {
                *value = self.compensation[usize::from(*value)];
            }
        }
        Some(rgb)
    }
}

/// The luminance (Y, white being 1) of the darkest colorant of a CMYK profile: every ink at its full strength, read
/// through the profile and kept neutral and no lighter than L* 50, as lcms2 detects a black point.
fn black_luminance(profile: &ColorProfile) -> Option<f64> {
    // ProPhoto RGB is a D50 space with a plain 1.8 power curve, so its linear luminance is a fixed mix of the three.
    let transform = profile.create_transform_f32(Layout::Rgba, &ColorProfile::new_pro_photo_rgb(), Layout::Rgb, TransformOptions::default()).ok()?;
    let mut black = [0f32; 3];
    moxcms::TransformExecutor::transform(transform.as_ref(), &[1.0, 1.0, 1.0, 1.0], &mut black).ok()?;
    let linear = |value: f32| f64::from(value).max(0.0).powf(1.8);
    let luminance = 0.288_040_2 * linear(black[0]) + 0.711_874_1 * linear(black[1]) + 0.000_085_7 * linear(black[2]);
    // L* 50 is a luminance of 0.1842.
    Some(luminance.clamp(0.0, 0.184_187_5))
}

/// Black point compensation for an sRGB destination whose own black is 0: libvips asks lcms to map the profile's black
/// onto the destination's, which in linear light takes `y` off every channel and rescales what is left. As each
/// channel moves alone, the whole conversion is one table over the 256 channel values.
fn black_point_curve(y: f64) -> [u8; 256] {
    let mut curve = [0u8; 256];
    for (value, slot) in curve.iter_mut().enumerate() {
        let encoded = value as f64 / 255.0;
        let linear = if encoded <= 0.04045 { encoded / 12.92 } else { ((encoded + 0.055) / 1.055).powf(2.4) };
        let compensated = ((linear - y) / (1.0 - y)).max(0.0);
        let back = if compensated <= 0.003_130_8 { compensated * 12.92 } else { 1.055 * compensated.powf(1.0 / 2.4) - 0.055 };
        *slot = (back * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    }
    curve
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_that_cannot_be_read_leaves_the_pixels() {
        let mut pixels = vec![10, 20, 30, 40, 50, 60];
        rgb_to_srgb(&mut pixels, false, b"not an icc profile");
        assert_eq!(pixels, [10, 20, 30, 40, 50, 60]);
        assert!(CmykConverter::new(b"not an icc profile").is_none());
    }

    #[test]
    fn the_srgb_profile_maps_an_srgb_pixel_to_itself_within_a_step() {
        let srgb = ColorProfile::new_srgb().encode().expect("sRGB encodes");
        let mut pixels = vec![200, 100, 50, 255, 0, 128, 0, 0, 0, 255, 255, 255];
        let original = pixels.clone();
        rgb_to_srgb(&mut pixels, false, &srgb);
        for (got, want) in pixels.iter().zip(&original) {
            assert!(got.abs_diff(*want) <= 2, "{pixels:?} vs {original:?}");
        }
    }

    #[test]
    fn alpha_survives_a_conversion() {
        let srgb = ColorProfile::new_srgb().encode().expect("sRGB encodes");
        let mut pixels = vec![200, 100, 50, 77, 10, 20, 30, 255];
        rgb_to_srgb(&mut pixels, true, &srgb);
        assert_eq!([pixels[3], pixels[7]], [77, 255]);
    }

    #[test]
    fn an_exact_conversion_refuses_a_profile_it_cannot_apply_and_applies_one_it_can() {
        let mut pixels = vec![10, 20, 30, 255];
        assert_eq!(rgb_to_srgb_exactly(&mut pixels, true, b"not an icc profile"), Err(ProfileUnusable));
        let gray = ColorProfile::new_gray_with_gamma(2.2).encode().expect("gray encodes");
        assert_eq!(rgb_to_srgb_exactly(&mut pixels, true, &gray), Err(ProfileUnusable), "a gray profile does not describe RGB pixels");
        let srgb = ColorProfile::new_srgb().encode().expect("sRGB encodes");
        let mut pixels = vec![200, 100, 50, 77];
        assert_eq!(rgb_to_srgb_exactly(&mut pixels, true, &srgb), Ok(()));
        assert!(pixels[0].abs_diff(200) <= 2 && pixels[3] == 77, "{pixels:?}");
    }

    #[test]
    fn an_rgb_profile_is_not_a_cmyk_profile() {
        let srgb = ColorProfile::new_srgb().encode().expect("sRGB encodes");
        assert!(CmykConverter::new(&srgb).is_none());
    }

    #[test]
    fn black_point_compensation_keeps_white_and_takes_the_black_to_zero() {
        let none = black_point_curve(0.0);
        assert!((0..=255).all(|value| none[value].abs_diff(value as u8) <= 1));
        let curve = black_point_curve(0.0159);
        assert_eq!((curve[0], curve[255]), (0, 255));
        assert_eq!(curve[30], 0, "a value at the black's own luminance is black");
        assert!(curve[128] < 128 && curve[128] > 120);
    }
}
