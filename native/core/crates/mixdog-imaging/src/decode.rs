//! Decoding, as sharp (libvips) does it for the five formats the image calls meet: JPEG, PNG, GIF (first frame),
//! WebP (lossy, lossless and animated: first frame) and TIFF. The format is sniffed from the bytes, never from the
//! extension.
//!
//! What comes out is always 8-bit RGB or RGBA in sRGB: libvips converts grey to RGB, palette and 16-bit to 8-bit
//! truecolour and an ICC-tagged image to sRGB before it resizes or re-encodes. The metadata width and height are the
//! stored ones (not rotated by the EXIF orientation, which sharp ignores unless asked), and the orientation is
//! exposed for the callers that rotate. The whole image is decoded once: a corrupt stream that the header does not
//! show is rejected here, as `decodedImageMeta` does, and the pixel limit is enforced before any pixel is read.
//!
//! SVG buffers are rasterized through resvg. HEIF files are read by `crate::avif` (sharp accepts them even when a
//! caller labels the bytes as PNG): AVIF is decoded, HEVC HEIC is rejected with libheif's sentence.

use std::borrow::Cow;
use std::io::Cursor;

use image::ColorType;
use image::ImageDecoder;
use image::ImageError;
use image::Limits;
use image::codecs::gif::GifDecoder;
use image::codecs::tiff::TiffDecoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::Orientation;
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;
use zune_jpeg::errors::DecodeErrors;

use crate::color;
use crate::color::CmykConverter;
use crate::error::EMPTY_BUFFER;
use crate::error::ImagingError;
use crate::error::PIXEL_LIMIT;
use crate::error::PNG_READ;
use crate::error::UNSUPPORTED_FORMAT;
use crate::error::corrupt_header;
use crate::validate::MAX_CUMULATIVE_PIXELS;
use crate::validate::MAX_FRAMES;

/// `limitInputPixels` of `decodedImageMeta`: 64 Mi pixels.
pub const DECODE_PIXEL_LIMIT: u64 = 64 * 1024 * 1024;

/// sharp's own default `limitInputPixels` (0x3FFF * 0x3FFF), which a call that names none runs under.
pub const DEFAULT_PIXEL_LIMIT: u64 = 0x3FFF * 0x3FFF;

/// The formats the decoder takes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Format {
    Jpeg,
    Png,
    Gif,
    Webp,
    Tiff,
    Svg,
    /// HEIF (AVIF, or HEVC that cannot be decoded), which libvips names `heif`.
    Avif,
}

impl Format {
    /// What libvips sees in the first bytes.
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            Some(Self::Png)
        } else if bytes.starts_with(b"GIF8") {
            Some(Self::Gif)
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else if bytes.starts_with(&[b'I', b'I', 0x2A, 0x00])
            || bytes.starts_with(&[b'M', b'M', 0x00, 0x2A])
            || bytes.starts_with(&[b'I', b'I', 0x2B, 0x00])
            || bytes.starts_with(&[b'M', b'M', 0x00, 0x2B])
        {
            Some(Self::Tiff)
        } else if crate::avif::is_heif(bytes) {
            Some(Self::Avif)
        } else if bytes.starts_with(&[0x1f, 0x8b]) || Self::looks_like_svg_text(bytes) {
            // XML (including declarations/comments) and SVGZ are parsed by usvg;
            // malformed SVG still fails the actual decode.
            Some(Self::Svg)
        } else {
            None
        }
    }

    /// Markup is taken as SVG only when `<svg` (any case) is in its first 1000 bytes, as libvips' svgload asks:
    /// other XML or HTML stays an unsupported image format, the sentence sharp gives for it.
    fn looks_like_svg_text(bytes: &[u8]) -> bool {
        let text = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        text.iter().copied().find(|byte| !byte.is_ascii_whitespace()) == Some(b'<')
            && bytes[..bytes.len().min(1000)].windows(4).any(|window| window.eq_ignore_ascii_case(b"<svg"))
    }

    /// sharp's `metadata().format`, which names the image type of a result: `image/<name>`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Jpeg => "jpeg",
            Self::Png => "png",
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Tiff => "tiff",
            Self::Svg => "svg",
            Self::Avif => "heif",
        }
    }

    /// The IANA media type of bytes in this format.
    pub fn media_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Tiff => "image/tiff",
            Self::Svg => "image/svg+xml",
            Self::Avif => "image/avif",
        }
    }

    /// Every format the decoder takes.
    pub const ALL: [Self; 7] = [Self::Jpeg, Self::Png, Self::Gif, Self::Webp, Self::Tiff, Self::Svg, Self::Avif];

    /// The file extensions of this format, lower case with the dot, the one a written file gets first.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Jpeg => &[".jpg", ".jpeg", ".jpe", ".jfif"],
            Self::Png => &[".png"],
            Self::Gif => &[".gif"],
            Self::Webp => &[".webp"],
            Self::Tiff => &[".tif", ".tiff"],
            Self::Svg => &[".svg"],
            Self::Avif => &[".avif"],
        }
    }

    /// The format a file extension names (without the dot, any case), by [`Format::extensions`].
    pub fn from_extension(extension: &str) -> Option<Self> {
        let dotted = format!(".{}", extension.to_ascii_lowercase());
        Self::ALL.into_iter().find(|format| format.extensions().contains(&dotted.as_str()))
    }

    /// Whether a web browser draws this format itself (everything the decoder takes but TIFF).
    pub fn browsers_draw(self) -> bool {
        self != Self::Tiff
    }

    /// The media type of a file extension (without the dot) of an image a web browser draws itself: what a preview or a
    /// served page may name by extension.
    pub fn browser_media_type(extension: &str) -> Option<&'static str> {
        Self::from_extension(extension).filter(|format| format.browsers_draw()).map(Self::media_type)
    }

    /// The format a media type names (the table of [`Format::media_type`] read backwards).
    pub fn from_media_type(media_type: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|format| format.media_type() == media_type)
    }

    /// The format an image of this one is handed on in: the four raster types every model provider accepts as an
    /// image (PNG, JPEG, GIF, WebP) stay as they are; anything else (markup, TIFF, AVIF) goes on as a PNG.
    pub fn carried_as(self) -> Self {
        match self {
            Self::Jpeg | Self::Png | Self::Gif | Self::Webp => self,
            Self::Tiff | Self::Svg | Self::Avif => Self::Png,
        }
    }
}

/// 8-bit pixels, RGB (3 bytes a pixel) or RGBA (4), row after row.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub has_alpha: bool,
    pub data: Vec<u8>,
}

impl Raster {
    pub fn channels(&self) -> usize {
        if self.has_alpha { 4 } else { 3 }
    }

    /// The pixels as RGBA (alpha 255 where there is none).
    pub fn to_rgba(&self) -> Vec<u8> {
        if self.has_alpha {
            return self.data.clone();
        }
        let mut rgba = Vec::with_capacity(self.data.len() / 3 * 4);
        for pixel in self.data.as_chunks::<3>().0.iter() {
            rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
        }
        rgba
    }
}

/// A decoded image.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Decoded {
    pub format: Format,
    /// The stored width, not rotated by the orientation.
    pub width: u32,
    /// The stored height, not rotated by the orientation.
    pub height: u32,
    /// The EXIF orientation, 1 to 8 (1 when there is none): for a caller that rotates.
    pub orientation: u8,
    /// The pixels in sRGB.
    pub raster: Raster,
}

impl Decoded {
    /// The picture turned upright by its orientation: what a re-encode writes, which carries no EXIF to turn it by.
    pub(crate) fn upright(self) -> Self {
        let raster = crate::still::orient(self.raster, self.orientation);
        Self { format: self.format, width: raster.width, height: raster.height, orientation: 1, raster }
    }
}

/// Where a failure happened, which decides the libvips sentence.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Header,
    Data,
}

/// The sentence libvips gives for a failure of `format` at `stage`: a header it cannot read is "corrupt header" with
/// the loader's own words; a failure inside the pixel data carries the loader's words alone (libpng and libjpeg), or
/// the same corrupt-header text (GIF and WebP, which libvips parses whole on opening).
fn corrupt(format: Format, stage: Stage) -> ImagingError {
    let sentence = match (format, stage) {
        (Format::Png, Stage::Data) => PNG_READ.to_owned(),
        (Format::Png, Stage::Header) => corrupt_header(""),
        (Format::Jpeg, Stage::Data) => JPEG_PREMATURE_END.to_owned(),
        (Format::Jpeg, Stage::Header) => corrupt_header(JPEG_PREMATURE_END),
        (Format::Gif, _) => corrupt_header("gifload_buffer: Unexpected end of GIF source data"),
        (Format::Webp, _) => corrupt_header("webp: unable to parse image"),
        (Format::Tiff, Stage::Header) => UNSUPPORTED_FORMAT.to_owned(),
        (Format::Tiff, Stage::Data) => "tiff2vips: read error".to_owned(),
        (Format::Svg, _) => corrupt_header("invalid SVG data"),
        (Format::Avif, _) => corrupt_header("heif: Invalid input: Unspecified: Corrupt frame detected (2.0)"),
    };
    ImagingError::invalid(sentence)
}

const JPEG_PREMATURE_END: &str = "VipsJpeg: premature end of JPEG image";

fn image_error(format: Format, stage: Stage, error: &ImageError) -> ImagingError {
    match error {
        ImageError::Limits(_) => ImagingError::invalid(PIXEL_LIMIT),
        ImageError::Unsupported(_) => ImagingError::invalid(UNSUPPORTED_FORMAT),
        ImageError::IoError(io) => io_error(format, stage, io),
        _ => corrupt(format, stage),
    }
}

/// An out-of-memory text is the machine's failure, not a judgement of the bytes (Node's `isEnvironmentError`).
fn io_error(format: Format, stage: Stage, io: &std::io::Error) -> ImagingError {
    let classified = ImagingError::from_message(&io.to_string());
    if classified.is_environment() { classified } else { corrupt(format, stage) }
}

fn png_error(stage: Stage, error: &png::DecodingError) -> ImagingError {
    match error {
        png::DecodingError::LimitsExceeded => ImagingError::invalid(PIXEL_LIMIT),
        png::DecodingError::IoError(io) => io_error(Format::Png, stage, io),
        _ => corrupt(Format::Png, stage),
    }
}

fn jpeg_error(error: &DecodeErrors, stage: Stage) -> ImagingError {
    match (error, stage) {
        (DecodeErrors::LargeDimensions(_), _) => ImagingError::invalid(PIXEL_LIMIT),
        (DecodeErrors::HuffmanDecode(_) | DecodeErrors::DqtError(_), _) => ImagingError::invalid(corrupt_header("VipsJpeg: Bogus Huffman table definition")),
        _ => corrupt(Format::Jpeg, stage),
    }
}

fn check_pixels(width: u32, height: u32, limit: u64) -> Result<(), ImagingError> {
    if u64::from(width) * u64::from(height) > limit { Err(ImagingError::invalid(PIXEL_LIMIT)) } else { Ok(()) }
}

/// Decodes `bytes` (the whole image, every pixel) and refuses an image of more than `pixel_limit` pixels.
pub fn decode(bytes: &[u8], pixel_limit: u64) -> Result<Decoded, ImagingError> {
    decode_within(bytes, pixel_limit, u64::MAX)
}

/// [`decode`] that also refuses, from the headers and before any pixel buffer is allocated, an image whose decoding is
/// estimated to hold more than `budget` bytes at once, an admission estimate rather than a ceiling the allocator enforces (the
/// decoder's own buffer, the 8-bit RGB(A) copy made of it where the two
/// differ, and what the decoder allocates from its headers beside them: JPEG coefficient planes and row buffers, PNG rows, a GIF
/// frame and its palette indices beside its screen, a WebP's embedded frames and metadata chunks), so that a small file that
/// declares a large canvas cannot make this allocate it; a header that cannot be followed far enough to count that is refused. An
/// SVG is rasterized at its declared size here; [`rasterize_svg`] renders one at a chosen size.
pub fn decode_within(bytes: &[u8], pixel_limit: u64, budget: u64) -> Result<Decoded, ImagingError> {
    let bounds = Bounds { pixel_limit, budget, fit: None };
    admit_or_decode(bytes, bounds, true)?.ok_or_else(|| ImagingError::environment("a decode answered no picture"))
}

/// Whether [`decode_within`] decodes `bytes` rather than refusing them before it allocates their picture: the same checks of the
/// same headers, with nothing decoded after them (an SVG, whose bounds are checked as it is rasterized, is rasterized and dropped;
/// an AVIF's container is parsed).
pub fn admit_within(bytes: &[u8], pixel_limit: u64, budget: u64) -> Result<(), ImagingError> {
    admit_or_decode(bytes, Bounds { pixel_limit, budget, fit: None }, false).map(drop)
}

/// [`decode_within`] of a picture that is then handled as `fit` says, which the budget holds too.
pub(crate) fn decode_to_fit(bytes: &[u8], pixel_limit: u64, budget: u64, fit: Fit) -> Result<Decoded, ImagingError> {
    let bounds = Bounds { pixel_limit, budget, fit: Some(fit) };
    admit_or_decode(bytes, bounds, true)?.ok_or_else(|| ImagingError::environment("a decode answered no picture"))
}

/// What a caller does with a decoded picture before it lets it go: fits it inside `width` x `height` without enlarging it
/// ([`crate::resize::fit_inside_owned`]), and with `upright` turns the result by its orientation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fit {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) upright: bool,
}

/// What a decode is held to.
#[derive(Clone, Copy, Debug)]
struct Bounds {
    pixel_limit: u64,
    budget: u64,
    fit: Option<Fit>,
}

impl Bounds {
    /// Fails with the pixel-limit sentence unless the most a decode holds, `peak`, and the `width` x `height` picture of `channels`
    /// it answers with what is allocated beside it, are each within the budget. Beside the picture: the copy a colour conversion
    /// works through, and the fit: the resize, or a turned copy of a picture that keeps its size (a resized picture is let go
    /// before its result is turned, so the result and its turned copy hold no more than the picture and the resize did).
    fn hold(self, peak: u64, width: u32, height: u32, channels: u64) -> Result<(), ImagingError> {
        let picture = u64::from(width) * u64::from(height) * channels;
        let fit = self.fit.map_or(0, |fit| match crate::resize::fit_bytes(width, height, channels, fit.width, fit.height, true) {
            0 if fit.upright => picture,
            resize => resize,
        });
        within(peak.max(picture + fit.max(color::WORKING_BYTES)), self.budget)
    }

    /// [`Bounds::hold`] of a picture already decoded.
    fn hold_decoded(self, decoded: &Decoded) -> Result<(), ImagingError> {
        self.hold(0, decoded.width, decoded.height, decoded.raster.channels() as u64)
    }

    /// Whether a colour profile can be applied to the `width` x `height` picture of `channels`: the picture, the chunk the
    /// conversion works through, what the conversion allocates and the `profile` bytes held for it are within the budget. A
    /// profile that cannot is not used, and the picture keeps its stored colours.
    fn converts(self, width: u32, height: u32, channels: u64, profile: u64) -> bool {
        let picture = u64::from(width) * u64::from(height) * channels;
        picture.saturating_add(color::WORKING_BYTES + color::CONVERSION_BYTES).saturating_add(profile) <= self.budget
    }
}

/// [`decode_within`] when `decode`, else [`admit_within`].
fn admit_or_decode(bytes: &[u8], bounds: Bounds, decode: bool) -> Result<Option<Decoded>, ImagingError> {
    if bytes.is_empty() {
        return Err(ImagingError::invalid(EMPTY_BUFFER));
    }
    match Format::sniff(bytes) {
        None => Err(ImagingError::invalid(UNSUPPORTED_FORMAT)),
        Some(Format::Jpeg) => decode_jpeg(bytes, bounds, decode),
        Some(Format::Png) => decode_png(bytes, bounds, decode),
        Some(Format::Gif) => {
            let frame = gif_frame_bytes(bytes)?;
            // The decoder gathers the metadata as it opens, before the frame is charged with it.
            let metadata = gif_metadata_bytes(bytes);
            within(metadata, bounds.budget)?;
            decode_with(GifDecoder::new(Cursor::new(bytes)), Format::Gif, bounds, frame.saturating_add(metadata), None, decode)
        }
        Some(Format::Webp) => decode_webp(bytes, bounds, decode),
        Some(Format::Tiff) => decode_tiff(bytes, bounds, decode),
        Some(Format::Svg) => {
            let decoded = rasterize_svg(bytes, bounds.pixel_limit, None)?;
            bounds.hold_decoded(&decoded)?;
            Ok(Some(decoded))
        }
        Some(Format::Avif) => decode_heif(bytes, bounds, decode),
    }
}

/// A WebP, its chunks read before the decoder, whose constructor walks every frame's header: an animation past the frames import
/// counts is shown to it only up to the end of its first frame, and one that cannot be read is refused without it, a canvas beyond
/// the limit first as the decoder would refuse it.
fn decode_webp(bytes: &[u8], bounds: Bounds, decode: bool) -> Result<Option<Decoded>, ImagingError> {
    let hold = match webp_hold(bytes, bounds.budget, false) {
        Ok(hold) => hold,
        Err(error) => {
            if let Some((width, height)) = webp_canvas(bytes) {
                check_pixels(width, height, bounds.pixel_limit)?;
            }
            return Err(error);
        }
    };
    let canvas = WebPDecoder::new(WebpView::of(bytes, hold.cut)).map_err(|error| image_error(Format::Webp, Stage::Header, &error))?.dimensions();
    check_pixels(canvas.0, canvas.1, bounds.pixel_limit)?;
    // The profile and the orientation come from the chunks counted, never from the decoder: it allocates whatever range it has filed
    // under their kinds, and its walk can file one the bytes do not hold.
    let whole = |chunk: Option<(u64, u64)>| chunk.and_then(|(at, size)| bytes.get(at as usize..(at + size) as usize));
    let orientation = whole(hold.exif).and_then(Orientation::from_exif_chunk).map_or(1, Orientation::to_exif);
    decode_with(WebPDecoder::new(WebpView::of(bytes, hold.cut)), Format::Webp, bounds, hold.first, Some((whole(hold.icc), orientation)), decode)
}

/// A HEIF file: the container parse charged and the primary picture held to v1.5.5's admission estimate before either runs; the
/// picture answered beside what is allocated with it either way round, as a quarter turn of the container leaves it.
fn decode_heif(bytes: &[u8], bounds: Bounds, decode: bool) -> Result<Option<Decoded>, ImagingError> {
    let plan = crate::avif::plan_avif(bytes, bounds.pixel_limit, bounds.budget)?;
    let channels = if plan.has_alpha { 4 } else { 3 };
    bounds.hold(0, plan.width, plan.height, channels)?;
    bounds.hold(0, plan.height, plan.width, channels)?;
    if !decode {
        return Ok(None);
    }
    let image = plan.decode()?;
    let decoded = Decoded { format: Format::Avif, width: image.width, height: image.height, orientation: 1, raster: image.raster };
    bounds.hold_decoded(&decoded)?;
    Ok(Some(decoded))
}

/// Fails with the pixel-limit sentence when `peak` bytes are more than `budget`.
fn within(peak: u64, budget: u64) -> Result<(), ImagingError> {
    if peak > budget { Err(ImagingError::invalid(PIXEL_LIMIT)) } else { Ok(()) }
}

/// An SVG rasterized, by default at its declared size under `pixel_limit`, or (`fit`) at the size that fits inside the
/// given box without enlargement, in which case nothing larger than that size is ever allocated, whatever canvas the
/// document declares. The raster retains straight alpha like the other decoders; tiny-skia renders premultiplied
/// sRGB. Metadata uses sharp's default density (72 DPI).
pub fn rasterize_svg(bytes: &[u8], pixel_limit: u64, fit: Option<(u32, u32)>) -> Result<Decoded, ImagingError> {
    use resvg::{tiny_skia, usvg};
    let options = svg_options();
    let text = crate::svg_limits::document_text(bytes)?;
    let document = crate::svg_limits::parse(&text)?;
    let tree = usvg::Tree::from_xmltree(&document, &options).map_err(|_| corrupt(Format::Svg, Stage::Header))?;
    let size = tree.size().to_int_size();
    let (declared_width, declared_height) = (size.width(), size.height());
    let (width, height) = match fit {
        Some((box_width, box_height)) => crate::resize::output_size(declared_width, declared_height, box_width, box_height, true),
        None => {
            check_pixels(declared_width, declared_height, pixel_limit)?;
            (declared_width, declared_height)
        }
    };
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or_else(|| ImagingError::environment("cannot allocate SVG raster"))?;
    let transform = tiny_skia::Transform::from_scale(width as f32 / declared_width as f32, height as f32 / declared_height as f32);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let raster = Raster { width, height, has_alpha: true, data: straight_rgba(&pixmap) };
    Ok(Decoded { format: Format::Svg, width, height, orientation: 1, raster })
}

/// usvg options at sharp's 72 DPI over the process-wide system font database; an SVG buffer has no base URL, so no
/// external image reference resolves (embedded data images are still read by usvg).
fn svg_options() -> resvg::usvg::Options<'static> {
    use resvg::usvg;
    use std::sync::{Arc, OnceLock};
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let fonts = FONTS
        .get_or_init(|| {
            let mut fonts = usvg::fontdb::Database::new();
            fonts.load_system_fonts();
            Arc::new(fonts)
        })
        .clone();
    usvg::Options {
        dpi: 72.0,
        fontdb: fonts,
        image_href_resolver: usvg::ImageHrefResolver { resolve_string: Box::new(|_, _| None), ..usvg::ImageHrefResolver::default() },
        ..usvg::Options::default()
    }
}

/// The pixmap as straight-alpha RGBA: the premultiplied byte over the alpha, truncated, which is what libvips writes
/// (tiny-skia's own demultiply rounds).
fn straight_rgba(pixmap: &resvg::tiny_skia::Pixmap) -> Vec<u8> {
    pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let alpha = u32::from(pixel.alpha());
            let straight = |channel: u8| (u32::from(channel) * 255).checked_div(alpha).map_or(0, |straight| straight.min(255) as u8);
            [straight(pixel.red()), straight(pixel.green()), straight(pixel.blue()), pixel.alpha()]
        })
        .collect()
}

/// The dimensions of the image after one full decode: sharp's `decodedImageMeta`.
pub fn decoded_dimensions(bytes: &[u8]) -> Result<(u32, u32), ImagingError> {
    decode(bytes, DECODE_PIXEL_LIMIT).map(|decoded| (decoded.width, decoded.height))
}

/// The size a browser draws the picture at, from the headers in `head`, the start of its file, with nothing decoded: a JPEG's is
/// turned by its EXIF orientation. `None` for a format that states it elsewhere (SVG, AVIF, TIFF) and for headers `head` cuts off.
pub fn drawn_size(head: &[u8]) -> Option<(u32, u32)> {
    let (width, height) = match Format::sniff(head)? {
        Format::Png => {
            let side = |at: usize| head.get(at..at + 4).map(|side| u32::from_be_bytes([side[0], side[1], side[2], side[3]]));
            (side(16)?, side(20)?)
        }
        Format::Gif => {
            let side = |at: usize| head.get(at..at + 2).map(|side| u32::from(u16::from_le_bytes([side[0], side[1]])));
            (side(6)?, side(8)?)
        }
        Format::Webp => webp_canvas(head)?,
        Format::Jpeg => {
            let mut header = JpegDecoder::new(ZCursor::new(head));
            header.decode_headers().ok()?;
            let info = header.info()?;
            let (width, height) = (u32::from(info.width), u32::from(info.height));
            let turned = header.exif().and_then(|exif| Orientation::from_exif_chunk(exif)).is_some_and(|orientation| orientation.to_exif() > 4);
            if turned { (height, width) } else { (width, height) }
        }
        Format::Tiff | Format::Svg | Format::Avif => return None,
    };
    (width > 0 && height > 0).then_some((width, height))
}

/// The EXIF orientation of the picture as its decode answers it (1 when there is none), from the headers with nothing decoded: a
/// JPEG's may be cut off after them, any other file is given whole. `None` when they cannot be read.
pub fn stored_orientation(bytes: &[u8]) -> Option<u8> {
    let of = |exif: Option<&[u8]>| exif.and_then(Orientation::from_exif_chunk).map_or(1, Orientation::to_exif);
    Some(match Format::sniff(bytes)? {
        Format::Jpeg => {
            let mut header = JpegDecoder::new(ZCursor::new(bytes));
            header.decode_headers().ok()?;
            of(header.exif().map(Vec::as_slice))
        }
        Format::Png => of(png_metadata(bytes).exif),
        Format::Webp => of(webp_hold(bytes, u64::MAX, false).ok()?.exif.and_then(|(at, size)| bytes.get(at as usize..(at + size) as usize))),
        Format::Tiff => tiff_metadata(bytes).1,
        Format::Gif | Format::Svg | Format::Avif => 1,
    })
}

/// A TIFF whose strips are JPEG-compressed YCbCr is read here: the `image` crate refuses that colour type. The
/// strips come out as YCbCr samples, which libjpeg (what libvips asks for RGB) turns into RGB with its fixed-point
/// tables, reproduced below. Every other TIFF goes through the `image` decoder. Either way the profile and the orientation
/// are read where they lie ([`tiff_metadata`]), never copied out by the decoder.
fn decode_tiff(bytes: &[u8], bounds: Bounds, decode: bool) -> Result<Option<Decoded>, ImagingError> {
    use tiff::ColorType as TiffColor;
    use tiff::decoder::Decoder;
    use tiff::decoder::DecodingResult;
    use tiff::decoder::Limits as TiffLimits;

    let metadata = tiff_metadata(bytes);
    let mut reader = match Decoder::new(Cursor::new(bytes)) {
        Ok(reader) => reader.with_limits(TiffLimits::unlimited()),
        Err(_) if jpeg_tables_cut_off(bytes) => return Err(ImagingError::invalid(JPEG_TABLES_MISSING)),
        Err(_) => return decode_with(TiffDecoder::new(Cursor::new(bytes)), Format::Tiff, bounds, 0, Some(metadata), decode),
    };
    if !matches!(reader.colortype(), Ok(TiffColor::YCbCr(8))) {
        return decode_with(TiffDecoder::new(Cursor::new(bytes)), Format::Tiff, bounds, 0, Some(metadata), decode);
    }
    let (width, height) = reader.dimensions().map_err(|_| corrupt(Format::Tiff, Stage::Header))?;
    if width == 0 || height == 0 {
        return Err(corrupt(Format::Tiff, Stage::Header));
    }
    check_pixels(width, height, bounds.pixel_limit)?;
    // The YCbCr samples and the RGB made of them: six bytes a pixel.
    bounds.hold(u64::from(width) * u64::from(height) * 6, width, height, 3)?;
    if !decode {
        return Ok(None);
    }
    let (icc, orientation) = metadata;
    let samples = match reader.read_image() {
        Ok(DecodingResult::U8(samples)) => samples,
        _ => return Err(corrupt(Format::Tiff, Stage::Data)),
    };
    if samples.len() != width as usize * height as usize * 3 {
        return Err(corrupt(Format::Tiff, Stage::Data));
    }
    let mut data = Vec::with_capacity(samples.len());
    for pixel in samples.as_chunks::<3>().0.iter() {
        data.extend_from_slice(&ycbcr_to_rgb(pixel[0], pixel[1], pixel[2]));
    }
    drop((samples, reader));
    let mut raster = Raster { width, height, has_alpha: false, data };
    if let Some(icc) = icc.filter(|icc| !icc.is_empty() && bounds.converts(width, height, 3, 0)) {
        color::rgb_to_srgb(&mut raster.data, false, icc);
    }
    Ok(Some(Decoded { format: Format::Tiff, width, height, orientation, raster }))
}

/// The colour profile and the orientation of a TIFF's first directory, read where they lie as the TIFF decoder reads them (classic
/// and BigTIFF): the bytes of its `ICCProfile` entry (`None` when there is none or they are not all in the file) and its
/// `Orientation` (1 when there is none, or it is out of range).
fn tiff_metadata(bytes: &[u8]) -> (Option<&[u8]>, u8) {
    let little = match bytes.get(..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return (None, 1),
    };
    let read = |at: usize, size: usize| -> Option<u64> {
        let field = bytes.get(at..at.checked_add(size)?)?;
        Some(if little {
            field.iter().rev().fold(0, |value, &byte| value << 8 | u64::from(byte))
        } else {
            field.iter().fold(0, |value, &byte| value << 8 | u64::from(byte))
        })
    };
    // The width of an entry count, of an entry, and of a count or an offset in an entry.
    let ((count_size, entry_size, field_size), directory) = match read(2, 2) {
        Some(42) => ((2, 12, 4), read(4, 4)),
        Some(43) => ((8, 20, 8), read(8, 8)),
        _ => return (None, 1),
    };
    let Some(directory) = directory.and_then(|directory| usize::try_from(directory).ok()) else { return (None, 1) };
    let Some(entries) = read(directory, count_size) else { return (None, 1) };
    let (mut profile, mut orientation) = (None, 1);
    for index in 0..entries {
        let Some(at) = usize::try_from(index).ok().and_then(|index| index.checked_mul(entry_size)?.checked_add(directory + count_size)) else { break };
        let (Some(tag), Some(kind), Some(count)) = (read(at, 2), read(at + 2, 2), read(at + 4, field_size)) else { break };
        let value = at + 4 + field_size;
        match (tag, kind) {
            // Bytes, inline when they fit the value field.
            (34675, 1 | 7) => {
                let start = if count <= field_size as u64 { Some(value as u64) } else { read(value, field_size) };
                profile = start.and_then(|start| bytes.get(usize::try_from(start).ok()?..usize::try_from(start.checked_add(count)?).ok()?));
            }
            (274, 1 | 3 | 4) if count == 1 => {
                let size = match kind {
                    1 => 1,
                    3 => 2,
                    _ => 4,
                };
                orientation = read(value, size).map(|value| value.min(255) as u8).filter(|value| (1..=8).contains(value)).unwrap_or(1);
            }
            _ => {}
        }
    }
    (profile, orientation)
}

/// What libjpeg says inside libtiff when the shared tables of a JPEG-in-TIFF file (the `JPEGTables` tag) lie beyond
/// the end of the data: the strips then have no quantization table to use.
const JPEG_TABLES_MISSING: &str = "tiff2vips: Quantization table 0x00 was not defined";

/// Whether the first directory of a classic TIFF says its strips are JPEG-compressed and puts the value of its
/// `JPEGTables` entry where the data does not reach.
fn jpeg_tables_cut_off(bytes: &[u8]) -> bool {
    let little = match bytes.get(..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return false,
    };
    let read16 =
        |at: usize| bytes.get(at..at + 2).map(|pair| if little { u16::from_le_bytes([pair[0], pair[1]]) } else { u16::from_be_bytes([pair[0], pair[1]]) });
    let read32 = |at: usize| {
        bytes.get(at..at + 4).map(|quad| {
            let quad = [quad[0], quad[1], quad[2], quad[3]];
            if little { u32::from_le_bytes(quad) } else { u32::from_be_bytes(quad) }
        })
    };
    if read16(2) != Some(42) {
        return false;
    }
    let Some(directory) = read32(4).map(|offset| offset as usize) else { return false };
    let Some(entries) = read16(directory) else { return false };
    let (mut compression, mut tables_end) = (None, None);
    for index in 0..usize::from(entries) {
        let at = directory + 2 + index * 12;
        let (Some(tag), Some(count), Some(value)) = (read16(at), read32(at + 4), read32(at + 8)) else { return false };
        match tag {
            259 => compression = read16(at + 8),
            347 if count > 4 => tables_end = Some(u64::from(value) + u64::from(count)),
            _ => {}
        }
    }
    compression == Some(7) && tables_end.is_some_and(|end| end > bytes.len() as u64)
}

/// libjpeg's YCbCr to RGB (`jdcolor.c`): 16-bit fixed point with the same rounding.
fn ycbcr_to_rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    const SCALE: i32 = 16;
    const HALF: i32 = 1 << (SCALE - 1);
    let fix = |value: f64| (value * f64::from(1 << SCALE) + 0.5) as i32;
    let (y, cb, cr) = (i32::from(y), i32::from(cb) - 128, i32::from(cr) - 128);
    let red = y + ((fix(1.402) * cr + HALF) >> SCALE);
    let green = y + ((-fix(0.34414) * cb + HALF - fix(0.71414) * cr) >> SCALE);
    let blue = y + ((fix(1.772) * cb + HALF) >> SCALE);
    [red.clamp(0, 255) as u8, green.clamp(0, 255) as u8, blue.clamp(0, 255) as u8]
}

/// One decode by an `image` decoder as `opened`; `held` is what the headers say the decoder allocates beside its output, and
/// `metadata` the profile and orientation when they are not to be asked of the decoder. Nothing past the checks when not `decode`.
fn decode_with<D: ImageDecoder>(
    opened: Result<D, ImageError>,
    format: Format,
    bounds: Bounds,
    held: u64,
    metadata: Option<(Option<&[u8]>, u8)>,
    decode: bool,
) -> Result<Option<Decoded>, ImagingError> {
    let mut decoder = opened.map_err(|error| image_error(format, Stage::Header, &error))?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(corrupt(format, Stage::Header));
    }
    check_pixels(width, height, bounds.pixel_limit)?;
    let color = decoder.color_type();
    let total = usize::try_from(decoder.total_bytes()).map_err(|_| ImagingError::invalid(PIXEL_LIMIT))?;
    let peak = (total as u64).saturating_add(rgb_copy(color, width, height)).saturating_add(held);
    bounds.hold(peak, width, height, if color.has_alpha() { 4 } else { 3 })?;
    if !decode {
        return Ok(None);
    }
    // The pixel limit and the budget above are the only bounds, as for libvips: the TIFF reader's own default caps its buffers at
    // 256 MiB, which a 16-bit image under the limit can exceed.
    decoder.set_limits(Limits::no_limits()).map_err(|error| image_error(format, Stage::Header, &error))?;
    let (icc, orientation) = match metadata {
        Some((icc, orientation)) => (icc.map(Cow::Borrowed), orientation),
        None => (decoder.icc_profile().ok().flatten().map(Cow::Owned), decoder.orientation().map(Orientation::to_exif).unwrap_or(1)),
    };
    let mut buffer = vec![0u8; total];
    decoder.read_image(&mut buffer).map_err(|error| image_error(format, Stage::Data, &error))?;
    let mut raster = raster_of(color, buffer, width, height)?;
    // A profile read where it lies holds nothing beside the file; one the decoder copied out, its copy.
    let copied = match &icc {
        Some(Cow::Owned(icc)) => icc.len() as u64,
        _ => 0,
    };
    if let Some(icc) = icc.as_deref().filter(|icc| !icc.is_empty() && bounds.converts(width, height, raster.channels() as u64, copied)) {
        color::rgb_to_srgb(&mut raster.data, raster.has_alpha, icc);
    }
    Ok(Some(Decoded { format, width, height, orientation, raster }))
}

/// The 8-bit RGB(A) copy [`raster_of`] makes of a decoder's buffer of `color`, which is none when it already is that.
fn rgb_copy(color: ColorType, width: u32, height: u32) -> u64 {
    if matches!(color, ColorType::Rgb8 | ColorType::Rgba8) { 0 } else { u64::from(width) * u64::from(height) * if color.has_alpha() { 4 } else { 3 } }
}

/// A PNG as its reader is handed it: the file's bytes, with every `eXIf` chunk given as an empty one (its length, kind and checksum,
/// no data), so that the reader never gathers or copies a block of metadata, whatever its size; the orientation is read where the
/// chunk lies ([`png_metadata`]). The chunks keep their order, so the reader refuses what it refused before.
pub(crate) struct PngStream<'a> {
    bytes: &'a [u8],
    /// Where the next byte of the file is read, and the end of the run read as it is (the signature, then a chunk at a time).
    at: usize,
    end: usize,
    /// The empty `eXIf` chunk standing for one in the file, and how much of it has been read (all of it when none stands).
    stub: [u8; 12],
    stub_read: usize,
    read: u64,
}

impl<'a> PngStream<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        let mut stub = [0u8; 12];
        stub[4..8].copy_from_slice(b"eXIf");
        stub[8..].copy_from_slice(&png_crc(b"eXIf", &[]).to_be_bytes());
        Self { bytes, at: 0, end: bytes.len().min(8), stub, stub_read: 12, read: 0 }
    }
}

impl std::io::BufRead for PngStream<'_> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.stub_read < self.stub.len() {
            return Ok(&self.stub[self.stub_read..]);
        }
        if self.at == self.end {
            match self.bytes.get(self.at..self.at + 8) {
                Some(header) => {
                    let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
                    let next = self.at.saturating_add(12).saturating_add(length).min(self.bytes.len());
                    if &header[4..8] == b"eXIf" {
                        (self.at, self.end, self.stub_read) = (next, next, 0);
                        return Ok(&self.stub);
                    }
                    self.end = next;
                }
                None => self.end = self.bytes.len(),
            }
        }
        Ok(&self.bytes[self.at..self.end])
    }

    fn consume(&mut self, amount: usize) {
        self.read += amount as u64;
        if self.stub_read < self.stub.len() {
            self.stub_read += amount;
        } else {
            self.at += amount;
        }
    }
}

impl std::io::Read for PngStream<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let available = std::io::BufRead::fill_buf(self)?;
        let count = available.len().min(out.len());
        out[..count].copy_from_slice(&available[..count]);
        std::io::BufRead::consume(self, count);
        Ok(count)
    }
}

/// Where it stands only: the PNG reader reads forward.
impl std::io::Seek for PngStream<'_> {
    fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
        match position {
            std::io::SeekFrom::Current(0) => Ok(self.read),
            _ => Err(std::io::ErrorKind::Unsupported.into()),
        }
    }
}

/// The checksum of a PNG chunk of `kind` holding `data`.
fn png_crc(kind: &[u8], data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(kind);
    crc.update(data);
    crc.sum()
}

/// A PNG reader of [`PngStream`] with the text and profile chunks skipped: it gathers nothing of the file's metadata. It is held
/// to no allocation limit of its own: that limit is a count it takes every frame's row out of and never gives back, which an
/// animation within the frame caps runs out; what it holds at once its callers charge from its header ([`PNG_OPENING_BYTES`]
/// before it is opened, [`png_rows`] after). Palettes and samples under 8 bits are expanded, 16-bit samples kept, as `image` reads
/// a PNG.
pub(crate) fn png_reader(bytes: &[u8]) -> Result<png::Reader<PngStream<'_>>, png::DecodingError> {
    let mut decoder = png::Decoder::new_with_limits(PngStream::new(bytes), png::Limits { bytes: usize::MAX });
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_ignore_text_chunk(true);
    decoder.set_transformations(png::Transformations::EXPAND);
    decoder.read_info()
}

/// The metadata of a PNG as its reader would keep it, found where it lies in the file: the data of the first `eXIf` chunk and the
/// zlib stream of the first `iCCP` chunk before the image data whose checksums hold (the reader skips a chunk whose checksum is
/// wrong and drops a later one of the kind as a duplicate). The profile is `None` when that chunk names no profile or another
/// compression than the reader knows.
struct PngMetadata<'a> {
    exif: Option<&'a [u8]>,
    profile: Option<&'a [u8]>,
}

fn png_metadata(bytes: &[u8]) -> PngMetadata<'_> {
    let mut metadata = PngMetadata { exif: None, profile: None };
    let (mut at, mut profiled) = (8usize, false);
    while let Some(header) = bytes.get(at..at + 8) {
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let kind = &header[4..8];
        if matches!(kind, b"IDAT" | b"IEND") {
            break;
        }
        let Some(data) = bytes.get(at + 8..).and_then(|rest| rest.get(..length)) else { break };
        let intact =
            || bytes.get(at + 8 + length..at + 12 + length).is_some_and(|sum| u32::from_be_bytes([sum[0], sum[1], sum[2], sum[3]]) == png_crc(kind, data));
        if kind == b"eXIf" && metadata.exif.is_none() && intact() {
            metadata.exif = Some(data);
        }
        if kind == b"iCCP" && !profiled && intact() {
            profiled = true;
            metadata.profile = iccp_stream(data);
        }
        at += 12 + length;
    }
    metadata
}

/// The zlib stream of an `iCCP` chunk's `data`, after its profile name (1 to 79 bytes and a zero) and its compression method,
/// which must be 0.
fn iccp_stream(data: &[u8]) -> Option<&[u8]> {
    let name = data.iter().take(80).position(|&byte| byte == 0).filter(|&length| length > 0)?;
    match data.get(name + 1..)? {
        [0, stream @ ..] => Some(stream),
        _ => None,
    }
}

/// What inflating a profile allocates beside the profile: the inflater's state and the 32 KiB it looks back on.
const INFLATER_BYTES: u64 = 64 << 10;

/// The profile a PNG's zlib `stream` holds, inflated into one buffer of the size the profile's header declares, allocated once
/// and never grown. It is used only when the stream ends exactly there, its checksum verified: `None` when the stream or that
/// size is beyond [`color::PROFILE_LIMIT`] (a stream larger than the limit can only inflate to more), the size is less than a
/// profile's header and tag count, the stream holds less or more than that size, its checksum is wrong or missing, or it is
/// corrupt.
fn png_profile(stream: &[u8]) -> Option<Vec<u8>> {
    if stream.len() > color::PROFILE_LIMIT {
        return None;
    }
    let mut inflater = flate2::Decompress::new(true);
    let mut size = [0u8; 4];
    let (written, ended) = inflate(&mut inflater, stream, &mut size)?;
    let declared = u32::from_be_bytes(size) as usize;
    if ended || written < size.len() || !(132..=color::PROFILE_LIMIT).contains(&declared) {
        return None;
    }
    let mut profile = vec![0u8; declared];
    profile[..size.len()].copy_from_slice(&size);
    let (written, mut ended) = inflate(&mut inflater, stream, &mut profile[size.len()..])?;
    if written < declared - size.len() {
        return None;
    }
    // A stream whose last byte filled the buffer may not have read its checksum yet: one byte more must find the end and no data.
    if !ended {
        ended = inflate(&mut inflater, stream, &mut [0u8; 1])? == (0, true);
    }
    ended.then_some(profile)
}

/// Inflates `stream` from where `inflater` stands into `out` until `out` is full, the stream ends or no more can be done: how
/// much was written and whether the stream ended (for a zlib stream, with its checksum verified); `None` for a corrupt stream.
fn inflate(inflater: &mut flate2::Decompress, stream: &[u8], out: &mut [u8]) -> Option<(usize, bool)> {
    let mut written = 0;
    loop {
        let (read, before) = (inflater.total_in(), inflater.total_out());
        let status = inflater.decompress(stream.get(read as usize..)?, &mut out[written..], flate2::FlushDecompress::None).ok()?;
        written += (inflater.total_out() - before) as usize;
        if status == flate2::Status::StreamEnd {
            return Some((written, true));
        }
        if written == out.len() || (inflater.total_in(), inflater.total_out()) == (read, before) {
            return Some((written, false));
        }
    }
}

/// What a PNG reader allocates as it opens: the first 128 KiB of its buffer of inflated rows, its inflater's tables and its chunk
/// state (with the palette and transparency it copies, under 2 KiB).
pub(crate) const PNG_OPENING_BYTES: u64 = (128 + 64) << 10;

/// What the PNG reader allocates beside the frame it writes, from its row length (with the filter byte). Its buffer of inflated
/// rows holds the rows unfiltered since it last shifted them out (four, or 128 KiB when that is more, each shift waiting for the
/// row in hand to be done), the row before the one in hand, that row, and the 32 KiB the inflater looks back on and two of its
/// 8 KiB steps, but never more than the frame's rows and one step: `buffer` bytes at most. It opens with room for 128 rows or 128
/// KiB, whichever is less, and grows only when it is short of one step beyond what it holds, to twice its room or that step when
/// that is more (only from under one step): its last growth moves it from half its final room to the whole, both held at once,
/// and its final room is the first of that sequence to reach `buffer`. An animation's frames reuse it. Beside it: two rows of its
/// own for an image cut short, and a written row for an interlaced one.
pub(crate) fn png_rows(reader: &png::Reader<PngStream<'_>>) -> u64 {
    const STEP: u64 = 8 << 10;
    let info = reader.info();
    let raw = info.raw_row_length() as u64;
    // Every Adam7 pass row starts with its own filter byte: at most seven more bytes a row.
    let frame = (raw + if info.interlaced { 7 } else { 0 }) * u64::from(info.height);
    let shifted = (4 * raw).next_multiple_of(64).max(128 << 10) + raw;
    let buffer = (shifted + raw + (48 << 10)).min(frame + STEP);
    let mut room = (raw * u64::from(info.height.min(128))).next_multiple_of(256).min(128 << 10);
    let mut held = room;
    while room < buffer {
        let grown = (2 * room).max(STEP);
        held = room + grown;
        room = grown;
    }
    let written = if info.interlaced { reader.output_line_size(info.width).unwrap_or(0) as u64 } else { 0 };
    held + 2 * raw + written + PNG_OPENING_BYTES
}

/// A PNG read by [`png_reader`], opened once what opening it allocates is known to fit, its frame and rows charged from its header
/// before the frame is allocated. Its orientation is read where it lies; its profile is inflated last, by [`png_profile`], when the
/// largest profile, the inflater and the conversion fit beside the picture: a profile that does not is not used, as one the
/// decoder cannot read is not.
fn decode_png(bytes: &[u8], bounds: Bounds, decode: bool) -> Result<Option<Decoded>, ImagingError> {
    within(PNG_OPENING_BYTES, bounds.budget)?;
    let mut reader = png_reader(bytes).map_err(|error| png_error(Stage::Header, &error))?;
    let (width, height) = reader.info().size();
    if width == 0 || height == 0 {
        return Err(corrupt(Format::Png, Stage::Header));
    }
    check_pixels(width, height, bounds.pixel_limit)?;
    let (samples, depth) = reader.output_color_type();
    let color = png_color(samples, depth)?;
    let total = reader.output_buffer_size().ok_or_else(|| ImagingError::invalid(PIXEL_LIMIT))?;
    // The reader's rows beside the frame, then the RGB(A) copy beside it once the reader is let go.
    let decoding = (total as u64).saturating_add(png_rows(&reader));
    let converting = (total as u64).saturating_add(rgb_copy(color, width, height));
    bounds.hold(decoding.max(converting), width, height, if color.has_alpha() { 4 } else { 3 })?;
    if !decode {
        return Ok(None);
    }
    let metadata = png_metadata(bytes);
    let orientation = metadata.exif.and_then(Orientation::from_exif_chunk).map_or(1, Orientation::to_exif);
    let mut buffer = vec![0u8; total];
    reader.next_frame(&mut buffer).map_err(|error| png_error(Stage::Data, &error))?;
    drop(reader);
    if depth == png::BitDepth::Sixteen {
        for sample in buffer.as_chunks_mut::<2>().0 {
            *sample = u16::from_be_bytes(*sample).to_ne_bytes();
        }
    }
    let mut raster = raster_of(color, buffer, width, height)?;
    let inflating = color::PROFILE_LIMIT as u64 + INFLATER_BYTES;
    let profile = metadata.profile.filter(|_| bounds.converts(width, height, raster.channels() as u64, inflating)).and_then(png_profile);
    if let Some(icc) = profile {
        color::rgb_to_srgb(&mut raster.data, raster.has_alpha, &icc);
    }
    Ok(Some(Decoded { format: Format::Png, width, height, orientation, raster }))
}

/// The `image` colour type of what the PNG decoder writes.
fn png_color(samples: png::ColorType, depth: png::BitDepth) -> Result<ColorType, ImagingError> {
    use png::BitDepth::Eight;
    use png::BitDepth::Sixteen;
    Ok(match (samples, depth) {
        (png::ColorType::Grayscale, Eight) => ColorType::L8,
        (png::ColorType::Grayscale, Sixteen) => ColorType::L16,
        (png::ColorType::GrayscaleAlpha, Eight) => ColorType::La8,
        (png::ColorType::GrayscaleAlpha, Sixteen) => ColorType::La16,
        (png::ColorType::Rgb, Eight) => ColorType::Rgb8,
        (png::ColorType::Rgb, Sixteen) => ColorType::Rgb16,
        (png::ColorType::Rgba, Eight) => ColorType::Rgba8,
        (png::ColorType::Rgba, Sixteen) => ColorType::Rgba16,
        _ => return Err(ImagingError::invalid(UNSUPPORTED_FORMAT)),
    })
}

/// A GIF frame's rectangle and whether its rows are interlaced.
#[derive(Clone, Copy, Debug)]
struct GifFrame {
    left: u16,
    top: u16,
    width: u16,
    height: u16,
    interlaced: bool,
}

/// The frames of a GIF in file order, from the blocks walked as the GIF decoder walks them. A frame is answered once its
/// descriptor and local colour table are there (the decoder allocates for it only after them), and the walk ends where the
/// blocks do not lead on.
fn gif_frames(bytes: &[u8]) -> impl Iterator<Item = GifFrame> + '_ {
    let mut at = bytes.get(10).map(|&flags| 13 + if flags & 0x80 != 0 { 3 << ((flags & 7) + 1) } else { 0 });
    std::iter::from_fn(move || {
        let (frame, next) = next_gif_frame(bytes, at?)?;
        at = Some(next);
        Some(frame)
    })
}

/// The frame whose block or extensions start at `at`, and where the block after its data starts.
fn next_gif_frame(bytes: &[u8], mut at: usize) -> Option<(GifFrame, usize)> {
    let u16_at = |at: usize| bytes.get(at..at + 2).map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
    // Sub-blocks from `at` to the empty one, and where they end (past the bytes when they are cut short).
    let sub_blocks = |mut at: usize| {
        while let Some(&size) = bytes.get(at) {
            at += 1 + usize::from(size);
            if size == 0 {
                return at;
            }
        }
        usize::MAX
    };
    loop {
        match *bytes.get(at)? {
            0x2C => {
                let flags = *bytes.get(at + 9)?;
                let frame =
                    GifFrame { left: u16_at(at + 1)?, top: u16_at(at + 3)?, width: u16_at(at + 5)?, height: u16_at(at + 7)?, interlaced: flags & 0x40 != 0 };
                let table = if flags & 0x80 != 0 { 3 << ((flags & 7) + 1) } else { 0 };
                bytes.get(at + 9 + table)?;
                // The LZW code size, then the data.
                return Some((frame, sub_blocks(at + 11 + table)));
            }
            0x21 => at = sub_blocks(at + 2),
            _ => return None,
        }
    }
}

/// The GIF decoder's LZW tables and block buffers.
const GIF_DECODER_BYTES: u64 = 64 << 10;

/// The palette indices the GIF decoder converts a frame's rows to RGBA from: the whole frame, or a row of an interlaced one.
fn gif_indices(frame: GifFrame) -> u64 {
    u64::from(frame.width) * if frame.interlaced { 1 } else { u64::from(frame.height) }
}

/// What the GIF decoder holds for the first frame beside the screen: the frame's palette indices, its LZW state, and the frame's
/// RGBA unless it spans the screen's width from its left edge and ends above its bottom (then it is read in place).
fn gif_frame_bytes(bytes: &[u8]) -> Result<u64, ImagingError> {
    let screen = bytes.get(6..10).map(|size| (u16::from_le_bytes([size[0], size[1]]), u16::from_le_bytes([size[2], size[3]])));
    let (Some((screen_width, screen_height)), Some(frame)) = (screen, gif_frames(bytes).next()) else {
        return Err(corrupt(Format::Gif, Stage::Header));
    };
    let pixels = u64::from(frame.width) * u64::from(frame.height);
    let in_place = frame.left == 0 && frame.width == screen_width && u32::from(frame.top) + u32::from(frame.height) <= u32::from(screen_height);
    Ok(GIF_DECODER_BYTES + gif_indices(frame) + if in_place { 0 } else { pixels * 4 })
}

/// What the GIF decoder holds of a GIF's metadata: it gathers the data of an `ICCRGBG1012` and an `XMP DataXMP` application
/// extension (the XMP with a length byte a sub-block) into a list that grows by doubling, under three times what it gathers while
/// the old allocation and the new are both held, and `image` copies the profile out. Counted over every such extension in the
/// file, whichever the decoder reaches.
pub(crate) fn gif_metadata_bytes(bytes: &[u8]) -> u64 {
    // Sub-blocks from `at` to the empty one: their data, how many there are, and where the block after them starts.
    let sub_blocks = |mut at: usize| {
        let (mut data, mut count) = (0u64, 0u64);
        while let Some(&size) = bytes.get(at) {
            at += 1 + usize::from(size);
            if size == 0 {
                return (data, count, Some(at));
            }
            data += u64::from(size);
            count += 1;
        }
        (data, count, None)
    };
    let Some(&flags) = bytes.get(10) else { return 0 };
    let mut at = 13 + if flags & 0x80 != 0 { 3 << ((flags & 7) + 1) } else { 0 };
    let (mut gathered, mut profile) = (0u64, 0u64);
    loop {
        let next = match (bytes.get(at), bytes.get(at + 1), bytes.get(at + 2)) {
            (Some(0x2C), ..) => {
                let Some(&flags) = bytes.get(at + 9) else { break };
                let table = if flags & 0x80 != 0 { 3 << ((flags & 7) + 1) } else { 0 };
                sub_blocks(at + 11 + table).2
            }
            (Some(0x21), Some(0xFF), Some(11)) => {
                let (data, count, next) = sub_blocks(at + 14);
                match bytes.get(at + 3..at + 14) {
                    Some(b"ICCRGBG1012") => {
                        gathered += data;
                        profile += data;
                    }
                    Some(b"XMP DataXMP") => gathered += data + count,
                    _ => {}
                }
                next
            }
            (Some(0x21), ..) => sub_blocks(at + 2).2,
            _ => None,
        };
        let Some(next) = next else { break };
        at = next;
    }
    3 * gathered + profile
}

/// The most the GIF decoder holds while its animation decodes the first `frames` frames of `bytes` on a `width` x `height`
/// screen, one after the other: the screen it keeps, a frame's RGBA and, unless the frame covers the screen from its corner, the
/// screen it is drawn onto, its LZW state, and the palette indices it converts from, a buffer kept from frame to frame that grows
/// by doubling.
pub(crate) fn gif_animation_bytes(bytes: &[u8], width: u32, height: u32, frames: usize) -> u64 {
    let screen = u64::from(width) * u64::from(height) * 4;
    let (mut length, mut capacity, mut most) = (0u64, 0u64, 0u64);
    for frame in gif_frames(bytes).take(frames) {
        let indices = gif_indices(frame);
        if indices > length {
            if indices > capacity {
                capacity = (2 * capacity).max(indices);
            }
            length = indices;
        }
        let covers = (frame.left, frame.top) == (0, 0) && (u32::from(frame.width), u32::from(frame.height)) == (width, height);
        let drawn = if covers { 0 } else { screen };
        most = most.max(screen + u64::from(frame.width) * u64::from(frame.height) * 4 + capacity + drawn);
    }
    GIF_DECODER_BYTES + most
}

/// What decoding a WebP allocates, read from its chunks as the WebP decoder reads them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WebpHold {
    /// Beside the output of [`decode_within`] (an animation's first frame): the metadata chunks it reads and the frame decode.
    pub(crate) first: u64,
    /// Everything decoding every frame of an animation one after the other holds at once (the frames `image` hands out
    /// included), when asked for; zero for a still or when not asked; `u64::MAX` for an animation holding the frame at which the
    /// validator refuses it, asked for or not (with nothing else counted when asked).
    pub(crate) frames: u64,
    /// Where the data of the first `ICCP` chunk starts and the size it declares (among the chunks before that frame).
    pub(crate) icc: Option<(u64, u64)>,
    /// The same of the first `EXIF` chunk.
    pub(crate) exif: Option<(u64, u64)>,
    /// For the first frame of an animation past the caps: the end of that frame's chunk, where the decoder is to stop reading.
    pub(crate) cut: Option<u64>,
}

impl WebpHold {
    /// Whether every frame, decoded one after the other, is within `budget`: what import requires of an animation it takes whole.
    pub(crate) fn frames_within(&self, budget: u64) -> bool {
        self.frames <= budget
    }
}

/// The first partition of a VP8 frame (19 bits of size) and one further partition (24 bits): the decoder allocates each at its
/// declared size before reading it, so one of each may be allocated beyond the bytes there are.
const VP8_FIRST_PARTITION: u64 = 1 << 19;
const VP8_PARTITION: u64 = 1 << 24;
/// The decoder's record of one macroblock (30 bytes), as a growing list may hold it twice over.
const VP8_MACROBLOCK: u64 = 64;

/// A VP8 key frame's size, from the frame header in `data`.
fn vp8_size(data: &[u8]) -> Option<(u32, u32)> {
    let header = data.get(..10)?;
    if header[0] & 1 != 0 || header[3..6] != [0x9d, 0x01, 0x2a] {
        return None;
    }
    Some((u32::from(u16::from_le_bytes([header[6], header[7]]) & 0x3FFF), u32::from(u16::from_le_bytes([header[8], header[9]]) & 0x3FFF)))
}

/// A VP8 frame decode of `width` x `height` from `data` bytes: its Y, U and V planes (kept after the decode), and its partitions
/// and macroblock records (freed with the decoder): the partitions read (at most `data`, and the list the last is read through,
/// twice that) and one of each kind allocated unread.
fn vp8_hold(width: u32, height: u32, data: usize) -> (u64, u64) {
    let columns = u64::from(width.div_ceil(16));
    let macroblocks = columns * u64::from(height.div_ceil(16));
    let transient = VP8_FIRST_PARTITION + VP8_PARTITION + 4 * data as u64 + (macroblocks + columns) * VP8_MACROBLOCK;
    (macroblocks * 384, transient)
}

/// A lossless decode's own buffers beside the pixels it writes: the predictor, colour and entropy subimages (a pixel of four
/// bytes for every 4x4 block at most, the entropy one also as 16-bit codes), the colour table and caches.
fn lossless_hold(width: u32, height: u32) -> u64 {
    u64::from(width.div_ceil(4)) * u64::from(height.div_ceil(4)) * 14 + (1 << 16)
}

/// [`lossless_hold`] of the lossless stream in `data` (`header`: as a `VP8L` chunk holds it) with the tables of its entropy codes.
/// Those are read only when the rest is within `budget`: else whatever holds this is refused whatever they add.
fn lossless_stream(width: u32, height: u32, data: &[u8], header: bool, budget: u64) -> Option<u64> {
    let hold = lossless_hold(width, height);
    if hold > budget {
        return Some(hold);
    }
    Some(hold + crate::webp_lossless::code_bytes(data, width, height, header)?)
}

/// The alpha of a lossy frame: its plane, and for a compressed one the lossless decode it comes out of (RGBA of the frame and
/// that decode's buffers). An `ALPH` chunk whose header is missing is counted as compressed with no codes (the decoder fails
/// reading that header).
fn alpha_hold(width: u32, height: u32, data: &[u8], budget: u64) -> Option<u64> {
    let pixels = u64::from(width) * u64::from(height);
    match data.first() {
        Some(header) if header & 0x03 == 0 => Some(pixels),
        Some(_) => Some(pixels * 5 + lossless_stream(width, height, &data[1..], false, budget)?),
        None => Some(pixels * 5 + lossless_hold(width, height)),
    }
}

fn riff_u24(bytes: &[u8], at: u64) -> Option<u32> {
    bytes.get(at as usize..at as usize + 3).map(|v| u32::from_le_bytes([v[0], v[1], v[2], 0]))
}

fn riff_u32(bytes: &[u8], at: u64) -> Option<u64> {
    bytes.get(at as usize..at as usize + 4).map(|v| u64::from(u32::from_le_bytes([v[0], v[1], v[2], v[3]])))
}

/// The kind and declared size of the chunk whose header is at `at`.
fn riff_chunk(bytes: &[u8], at: u64) -> Option<([u8; 4], u64)> {
    let kind = bytes.get(at as usize..at as usize + 4)?;
    Some(([kind[0], kind[1], kind[2], kind[3]], riff_u32(bytes, at + 4)?))
}

/// The bytes there are of `size` declared from `start`.
fn riff_data(bytes: &[u8], start: u64, size: u64) -> &[u8] {
    let len = bytes.len() as u64;
    &bytes[start.min(len) as usize..start.saturating_add(size).min(len) as usize]
}

fn riff_rounded(size: u64) -> u64 {
    size + (size & 1)
}

/// [`WebpHold`] of a WebP; an animation's later frames are read only for `frames`, as far as the validator would count them.
pub(crate) fn webp_hold(bytes: &[u8], budget: u64, frames: bool) -> Result<WebpHold, ImagingError> {
    webp_layout(bytes, budget, frames).ok_or_else(|| corrupt(Format::Webp, Stage::Header))
}

/// The size and alpha flag of a `VP8L` stream's header, read as the decoder reads it: after its signature and version.
fn vp8l_header(payload: &[u8]) -> Option<(u32, u32, bool)> {
    let header = payload.get(..5)?;
    let bits = u32::from_le_bytes([header[1], header[2], header[3], header[4]]);
    if header[0] != 0x2f || bits >> 29 != 0 {
        return None;
    }
    Some(((1 + bits) & 0x3FFF, (1 + (bits >> 14)) & 0x3FFF, (bits >> 28) & 1 != 0))
}

/// The canvas the decoder reads from a WebP's first chunk, where it can be read.
fn webp_canvas(bytes: &[u8]) -> Option<(u32, u32)> {
    let (kind, size) = riff_chunk(bytes, 12)?;
    match &kind {
        b"VP8 " => vp8_size(riff_data(bytes, 20, size)),
        b"VP8L" => vp8l_header(riff_data(bytes, 20, size)).map(|(width, height, _)| (width, height)),
        b"VP8X" => Some((riff_u24(bytes, 24)? + 1, riff_u24(bytes, 27)? + 1)),
        _ => None,
    }
}

/// A WebP as the decoder is shown it: the whole file, or up to [`WebpHold::cut`], with its RIFF size saying so and its `VP8X`
/// flags naming no EXIF or XMP chunk (any there lie after the frames).
struct WebpView<'a> {
    /// The RIFF header and the `VP8X` chunk header and flags, as shown.
    head: Vec<u8>,
    bytes: &'a [u8],
    at: u64,
}

impl<'a> WebpView<'a> {
    fn of(bytes: &'a [u8], cut: Option<u64>) -> Self {
        let bytes = cut.map_or(bytes, |cut| &bytes[..cut as usize]);
        let mut head = bytes[..bytes.len().min(21)].to_vec();
        if cut.is_some() && head.len() == 21 {
            head[4..8].copy_from_slice(&u32::try_from(bytes.len() - 8).unwrap_or(u32::MAX).to_le_bytes());
            head[20] &= !(0x08 | 0x04);
        }
        WebpView { head, bytes, at: 0 }
    }
}

impl std::io::Read for WebpView<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let available = std::io::BufRead::fill_buf(self)?;
        let count = available.len().min(out.len());
        out[..count].copy_from_slice(&available[..count]);
        std::io::BufRead::consume(self, count);
        Ok(count)
    }
}

impl std::io::BufRead for WebpView<'_> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        let at = self.at.min(self.bytes.len() as u64) as usize;
        Ok(if at < self.head.len() { &self.head[at..] } else { &self.bytes[at..] })
    }

    fn consume(&mut self, count: usize) {
        self.at += count as u64;
    }
}

impl std::io::Seek for WebpView<'_> {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        let (base, offset) = match to {
            std::io::SeekFrom::Start(at) => (at, 0),
            std::io::SeekFrom::End(offset) => (self.bytes.len() as u64, offset),
            std::io::SeekFrom::Current(offset) => (self.at, offset),
        };
        self.at = base.checked_add_signed(offset).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "a seek before the start"))?;
        Ok(self.at)
    }
}

/// [`WebpHold`] of a WebP, from its RIFF chunks as `image-webp` 0.2 walks them. `None` where the walk cannot go on, or where an
/// embedded frame says a size other than the one the decoder checks it against (it would have allocated that frame first).
fn webp_layout(bytes: &[u8], budget: u64, frames: bool) -> Option<WebpHold> {
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WEBP" {
        return None;
    }
    let riff = riff_u32(bytes, 4)?;
    let (kind, size) = riff_chunk(bytes, 12)?;
    let start = 20;
    match &kind {
        b"VP8 " => {
            let payload = riff_data(bytes, start, size);
            let (width, height) = vp8_size(payload)?;
            let (planes, transient) = vp8_hold(width, height, payload.len());
            Some(WebpHold { first: planes + transient, frames: 0, icc: None, exif: None, cut: None })
        }
        b"VP8L" => {
            let payload = riff_data(bytes, start, size);
            let (width, height, alpha) = vp8l_header(payload)?;
            let rgba = if alpha { 0 } else { u64::from(width) * u64::from(height) * 4 };
            Some(WebpHold { first: lossless_stream(width, height, payload, true, budget)? + rgba, frames: 0, icc: None, exif: None, cut: None })
        }
        b"VP8X" => webp_extended(bytes, start, size, riff, budget, frames),
        _ => None,
    }
}

/// [`webp_layout`] of an extended WebP whose `VP8X` chunk of `size` bytes starts at `start`.
fn webp_extended(bytes: &[u8], start: u64, size: u64, riff: u64, budget: u64, every_frame: bool) -> Option<WebpHold> {
    const KNOWN: [&[u8; 4]; 9] = [b"VP8 ", b"VP8L", b"VP8X", b"ANIM", b"ALPH", b"ICCP", b"EXIF", b"XMP ", b"ANMF"];
    let flags = *riff_data(bytes, start, size).first()?;
    let (width, height) = (riff_u24(bytes, start + 4)? + 1, riff_u24(bytes, start + 7)? + 1);
    width.checked_mul(height)?;
    let (alpha, animated) = (flags & 0x10 != 0, flags & 0x02 != 0);
    let canvas = u64::from(width) * u64::from(height);
    // The frame at which the validator, counting a canvas of pixels a frame, refuses an animation: one the decoder counts as soon
    // as it holds that many `ANMF` chunks, so the walk ends there, whether every frame is asked for or the first.
    let refused = u64::from(MAX_FRAMES).min(MAX_CUMULATIVE_PIXELS / canvas) + 1;
    // The first chunk of each kind, by where its data starts and the size it declares.
    let mut chunks: Vec<([u8; 4], u64, u64)> = Vec::new();
    let (mut frames, mut lossy, mut past) = (0u32, false, false);
    let mut position = start + riff_rounded(size);
    let end = position + riff.saturating_sub(12);
    while position < end {
        let Some((kind, size)) = riff_chunk(bytes, position) else { break };
        #[cfg(test)]
        tests::WALKED.with(|walked| walked.set(walked.get() + 1));
        let at = position + 8;
        position += 8 + riff_rounded(size);
        if KNOWN.contains(&&kind) && !chunks.iter().any(|(seen, ..)| *seen == kind) {
            chunks.push((kind, at, size));
        }
        if &kind == b"ANMF" {
            // A still holding an animation frame: the decoder would take chunks from inside that frame for the still's own.
            if !animated {
                return None;
            }
            frames += 1;
            if u64::from(frames) == refused {
                past = true;
                break;
            }
            if size < 24 {
                return None;
            }
            riff_u32(bytes, at + 12)?;
            if !lossy {
                let (sub, _) = riff_chunk(bytes, at + 16)?;
                lossy = matches!(&sub, b"VP8 " | b"ALPH");
            }
        }
    }
    if past && every_frame {
        return Some(WebpHold { first: 0, frames: u64::MAX, icc: None, exif: None, cut: None });
    }
    let found = |chunks: &[([u8; 4], u64, u64)], kind: &[u8; 4]| chunks.iter().find(|(seen, ..)| seen == kind).map(|&(_, at, size)| (at, size));
    let still = found(&chunks, b"VP8 ").is_some() != found(&chunks, b"VP8L").is_some();
    // Past the caps the metadata after the frames is not reached, and the decoder is not shown it either (see `cut`).
    if animated && (found(&chunks, b"ANIM").is_none() || found(&chunks, b"ANMF").is_none())
        || !past && flags & 0x08 != 0 && found(&chunks, b"EXIF").is_none()
        || !past && flags & 0x04 != 0 && found(&chunks, b"XMP ").is_none()
        || !animated && !still
    {
        return None;
    }
    let found = |kind: &[u8; 4]| found(&chunks, kind);
    // The profile and the EXIF block, read in place from these chunks (never through the decoder): charged at their declared sizes.
    let (icc, exif) = (found(b"ICCP"), found(b"EXIF"));
    let metadata = icc.map_or(0, |(_, size)| size) + exif.map_or(0, |(_, size)| size);
    if !animated {
        let first = still_hold(bytes, found, width, height, alpha, budget)?;
        return Some(WebpHold { first: metadata + first, frames: 0, icc, exif, cut: None });
    }
    // Frames one after the other from the first, each the decoder's way: a frame it refuses before allocating ends the count. All
    // of them only when asked (fewer than the validator refuses at, by the walk above).
    let (first_at, first_size) = found(b"ANMF")?;
    let (first, most) = frame_holds(bytes, first_at - 8, if every_frame { frames } else { 1 }, width, height, budget)?;
    // The canvas the frames are drawn on, and the RGB(A) picture of it `image` hands out (made RGBA when it is RGB).
    let output = canvas * if alpha { 4 } else { 3 };
    let frames = if past {
        u64::MAX
    } else if every_frame {
        canvas * 4 + output + most + if alpha { 0 } else { canvas * 4 }
    } else {
        0
    };
    let cut = past.then(|| (first_at + riff_rounded(first_size)).min(bytes.len() as u64));
    Some(WebpHold { first: metadata + canvas * 4 + first, frames, icc, exif, cut })
}

/// What a still extended WebP's frame decode holds, its chunks found by `found`: the lossless stream (and its RGBA when the canvas
/// has no alpha), or the lossy frame's planes beside the larger of its partitions and its alpha.
fn still_hold(bytes: &[u8], found: impl Fn(&[u8; 4]) -> Option<(u64, u64)>, width: u32, height: u32, alpha: bool, budget: u64) -> Option<u64> {
    if let Some((at, size)) = found(b"VP8L") {
        let rgba = if alpha { 0 } else { u64::from(width) * u64::from(height) * 4 };
        return Some(lossless_stream(width, height, riff_data(bytes, at, size), true, budget)? + rgba);
    }
    let (at, size) = found(b"VP8 ")?;
    let payload = riff_data(bytes, at, size);
    if vp8_size(payload)? != (width, height) {
        return None;
    }
    let (planes, transient) = vp8_hold(width, height, payload.len());
    let alpha = match (alpha, found(b"ALPH")) {
        (false, _) => 0,
        (true, Some((at, size))) => alpha_hold(width, height, riff_data(bytes, at, size), budget)?,
        (true, None) => alpha_hold(width, height, &[], budget)?,
    };
    Some(planes + transient.max(alpha))
}

/// What decoding each of up to `count` animation frames holds, from the `ANMF` chunk whose header is at `next` on, on a `width` x
/// `height` canvas: the first frame's and the most of any. A frame the decoder refuses before allocating ends the count.
fn frame_holds(bytes: &[u8], mut next: u64, count: u32, width: u32, height: u32, budget: u64) -> Option<(u64, u64)> {
    let (mut first, mut most) = (None, 0);
    for _ in 0..count {
        let Some((kind, anmf)) = riff_chunk(bytes, next) else { break };
        if &kind != b"ANMF" || anmf < 32 {
            break;
        }
        let at = next + 8;
        next += anmf + 8;
        let (Some(x), Some(y), Some(w), Some(h)) = (riff_u24(bytes, at), riff_u24(bytes, at + 3), riff_u24(bytes, at + 6), riff_u24(bytes, at + 9)) else {
            break;
        };
        let (x, y, w, h) = (x * 2, y * 2, w + 1, h + 1);
        if w > 16384 || h > 16384 || x + w > width || y + h > height {
            break;
        }
        let Some((sub, sub_size)) = riff_chunk(bytes, at + 16) else { break };
        if riff_rounded(sub_size) + 24 > anmf {
            break;
        }
        let pixels = u64::from(w) * u64::from(h);
        let payload = riff_data(bytes, at + 24, sub_size);
        let hold = match &sub {
            b"VP8 " => {
                if vp8_size(payload)? != (w, h) {
                    return None;
                }
                let (planes, transient) = vp8_hold(w, h, payload.len());
                planes + transient.max(pixels * 3)
            }
            b"VP8L" => pixels * 4 + lossless_stream(w, h, payload, true, budget)?,
            b"ALPH" => {
                if riff_rounded(sub_size) + 32 > anmf {
                    break;
                }
                let lossy_at = at + 24 + riff_rounded(sub_size);
                let Some((_, lossy_size)) = riff_chunk(bytes, lossy_at) else { break };
                if sub_size + lossy_size + 32 > anmf {
                    break;
                }
                let lossy = riff_data(bytes, lossy_at + 8, lossy_size);
                if vp8_size(lossy)? != (w, h) {
                    return None;
                }
                let (planes, transient) = vp8_hold(w, h, lossy.len());
                alpha_hold(w, h, payload, budget)? + planes + transient + pixels * 4
            }
            _ => break,
        };
        first.get_or_insert(hold);
        most = most.max(hold);
    }
    Some((first.unwrap_or(0), most))
}

/// 8-bit RGB or RGBA from what a decoder read: grey is spread over the three channels and 16-bit samples keep their
/// high byte (native-endian, as the decoders write them).
fn raster_of(color: ColorType, data: Vec<u8>, width: u32, height: u32) -> Result<Raster, ImagingError> {
    let high = |pair: &[u8]| (u16::from_ne_bytes([pair[0], pair[1]]) >> 8) as u8;
    let (has_alpha, data) = match color {
        ColorType::Rgb8 => (false, data),
        ColorType::Rgba8 => (true, data),
        ColorType::L8 => (false, data.iter().flat_map(|&v| [v, v, v]).collect()),
        ColorType::La8 => (true, data.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]).collect()),
        ColorType::L16 => (false, data.as_chunks::<2>().0.iter().flat_map(|p| [high(p); 3]).collect()),
        ColorType::La16 => (true, data.as_chunks::<4>().0.iter().flat_map(|p| [high(&p[..2]), high(&p[..2]), high(&p[..2]), high(&p[2..])]).collect()),
        ColorType::Rgb16 => (false, data.as_chunks::<2>().0.iter().map(|p| high(p)).collect()),
        ColorType::Rgba16 => (true, data.as_chunks::<2>().0.iter().map(|p| high(p)).collect()),
        _ => return Err(ImagingError::invalid(UNSUPPORTED_FORMAT)),
    };
    let raster = Raster { width, height, has_alpha, data };
    if raster.data.len() != width as usize * height as usize * raster.channels() {
        return Err(ImagingError::invalid(UNSUPPORTED_FORMAT));
    }
    Ok(raster)
}

/// Whether the file carries an Adobe APP14 marker, which means its CMYK inks are stored inverted.
fn has_adobe_marker(bytes: &[u8]) -> bool {
    let mut at = 2;
    while at + 4 <= bytes.len() && bytes[at] == 0xFF {
        let marker = bytes[at + 1];
        if marker == 0xFF {
            at += 1;
            continue;
        }
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            at += 2;
            continue;
        }
        if marker == 0xDA {
            return false;
        }
        let length = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
        if marker == 0xEE && length >= 7 && bytes.get(at + 4..at + 9) == Some(b"Adobe".as_slice()) {
            return true;
        }
        at += 2 + length;
    }
    false
}

/// Whether the stream ends with an end-of-image marker after its last scan. libjpeg warns "premature end of JPEG
/// file" when the data runs out before it, and sharp fails on a warning, so a truncated file is refused even when
/// every row it holds decoded.
fn has_end_of_image(bytes: &[u8]) -> bool {
    let mut at = 2;
    let mut in_scan = false;
    while at + 1 < bytes.len() {
        if bytes[at] != 0xFF {
            if in_scan {
                at += 1;
                continue;
            }
            return false;
        }
        let marker = bytes[at + 1];
        match marker {
            0xFF => at += 1,
            0x00 | 0xD0..=0xD7 => at += 2,
            0xD9 => return true,
            0xD8 | 0x01 => at += 2,
            _ => {
                if at + 4 > bytes.len() {
                    return false;
                }
                let length = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
                at += 2 + length.max(2);
                in_scan |= marker == 0xDA;
            }
        }
    }
    false
}

const JPEG_BOGUS_LENGTH: &str = "VipsJpeg: Bogus marker length";

/// Whether a marker libjpeg's `jpeg_read_header` checks by its length (SOF0/1/2/9/10, DRI, and the first SOS) says a
/// length its content does not have: libjpeg stops with "Bogus marker length" there. Markers are walked as
/// `read_markers` walks them; anything else it would refuse first (an unsupported SOF, SOS before SOF, an empty image,
/// a stream that runs out) gives no verdict here.
fn has_bogus_marker_length(bytes: &[u8]) -> bool {
    let length_at = |at: usize| bytes.get(at..at + 2).map(|pair| usize::from(u16::from_be_bytes([pair[0], pair[1]])));
    let mut at = 2;
    let mut saw_sof = false;
    while at + 1 < bytes.len() {
        if bytes[at] != 0xFF {
            return false;
        }
        let marker = bytes[at + 1];
        match marker {
            0xFF => at += 1,
            0xD8 | 0x01 | 0xD0..=0xD7 => at += 2,
            0xD9 => return false,
            _ => {
                let Some(length) = length_at(at + 2) else { return false };
                match marker {
                    0xC0 | 0xC1 | 0xC2 | 0xC9 | 0xCA => {
                        let Some(fields) = bytes.get(at + 4..at + 10) else { return false };
                        let (height, width, components) = (u16::from_be_bytes([fields[1], fields[2]]), u16::from_be_bytes([fields[3], fields[4]]), fields[5]);
                        if height == 0 || width == 0 || components == 0 {
                            return false;
                        }
                        if length != 8 + 3 * usize::from(components) {
                            return true;
                        }
                        saw_sof = true;
                    }
                    0xC3 | 0xC5..=0xC7 | 0xC8 | 0xCB | 0xCD..=0xCF => return false,
                    0xDA => {
                        let Some(&components) = bytes.get(at + 4) else { return false };
                        return saw_sof && (length != 6 + 2 * usize::from(components) || !(1..=4).contains(&components));
                    }
                    0xDD if length != 4 => return true,
                    _ => {}
                }
                at += 4 + length.saturating_sub(2);
            }
        }
    }
    false
}

/// A JPEG frame header and what its first scan header says, as the JPEG decoder reaches them.
struct JpegFrame<'a> {
    progressive: bool,
    width: u16,
    height: u16,
    /// Three bytes a component: id, sampling factors, table.
    components: &'a [u8],
    /// How many components the first scan holds; `None` when the walk ended before a scan header.
    scanned: Option<usize>,
}

/// The headers of a JPEG as the JPEG decoder reaches them.
struct JpegHeaders<'a> {
    /// The frame and first scan headers; `None` when the walk reaches no frame header.
    frame: Option<JpegFrame<'a>>,
    /// The bytes of the APP1, APP2 and APP13 segments before the first scan, which the decoder copies as it reads them (EXIF and
    /// XMP, ICC chunks and MPF, IPTC).
    copied: u64,
    /// Where the first scan header is (the end of the bytes when the walk reaches none).
    scan: u64,
}

/// The headers walked as zune-jpeg 0.5's strict header loop walks the bytes: fill bytes after `0xFF` skipped, at most three bytes
/// from one marker to the next, every segment but DRI (four bytes) skipped by its length, and the walk refused where the decoder
/// refuses (a second frame header, an end of image, DAC, DNL, a length under two).
fn jpeg_headers(bytes: &[u8]) -> JpegHeaders<'_> {
    let length_at = |at: usize| bytes.get(at..at + 2).map(|pair| usize::from(u16::from_be_bytes([pair[0], pair[1]])));
    let (mut copied, mut scan) = (0u64, bytes.len() as u64);
    let frame = (|| {
        let (mut at, mut last, mut since) = (2, 0u8, 0usize);
        let mut frame: Option<JpegFrame<'_>> = None;
        loop {
            let Some(&first) = bytes.get(at) else { return frame };
            let mut marker = first;
            at += 1;
            if (marker == 0xFF || marker == 0) && last == 0xFF {
                while marker == 0xFF || marker == 0 {
                    last = marker;
                    let Some(&next) = bytes.get(at) else { return frame };
                    marker = next;
                    at += 1;
                }
            }
            if last == 0xFF {
                if since > 3 {
                    return frame;
                }
                since = 0;
                match marker {
                    0xDA => {
                        scan = at as u64 - 2;
                        let mut frame = frame?;
                        frame.scanned = Some(usize::from(*bytes.get(at + 2)?));
                        return Some(frame);
                    }
                    0xD9 | 0xCC | 0xDC => return frame,
                    0xC0..=0xC2 => {
                        if frame.is_some() {
                            return frame;
                        }
                        let (Some(fields), Some(length)) = (bytes.get(at + 3..at + 8), length_at(at)) else { return None };
                        let count = usize::from(fields[4]);
                        frame = Some(JpegFrame {
                            progressive: marker == 0xC2,
                            height: u16::from_be_bytes([fields[0], fields[1]]),
                            width: u16::from_be_bytes([fields[2], fields[3]]),
                            components: bytes.get(at + 8..at + 8 + 3 * count)?,
                            scanned: None,
                        });
                        at += length;
                    }
                    0xDD => at += 4,
                    _ => match length_at(at) {
                        Some(length) if length >= 2 => {
                            if matches!(marker, 0xE1 | 0xE2 | 0xED) {
                                copied += length as u64;
                            }
                            at += length;
                        }
                        _ => return frame,
                    },
                }
            }
            last = marker;
            since += 1;
        }
    })();
    JpegHeaders { frame, copied, scan }
}

/// What the JPEG decoder holds beside its output while it decodes, read from the frame header's sampling factors and the first
/// scan header as the decoder sizes its buffers: the i16 coefficient planes, one per component, 64 coefficients a block, over the
/// MCUs of the frame, when the frame is progressive (SOF2) or a baseline frame's first scan leaves components to later scans
/// (nothing for an interleaved baseline frame); and its buffers of one MCU row ([`jpeg_rows`]). Refused when [`jpeg_headers`]
/// does not reach the scan header or finds another frame than the decoder's.
fn jpeg_working_bytes(frame: Option<JpegFrame<'_>>, info: &zune_jpeg::ImageInfo) -> Result<(u64, u64), ImagingError> {
    let frame = frame.filter(|frame| {
        frame.progressive == info.sof.is_progressive()
            && (frame.width, frame.height) == (info.width, info.height)
            && frame.components.len() / 3 == usize::from(info.components)
    });
    let Some(JpegFrame { progressive, width, height, components, scanned: Some(scanned) }) = frame else {
        return Err(corrupt(Format::Jpeg, Stage::Header));
    };
    let sampling: Vec<(u64, u64)> = components.as_chunks::<3>().0.iter().map(|c| (u64::from(c[1] >> 4).max(1), u64::from(c[1] & 0x0F).max(1))).collect();
    let (h_max, v_max) = sampling.iter().fold((1, 1), |(h, v), &(ch, cv)| (h.max(ch), v.max(cv)));
    // A grey frame is decoded as unsampled whatever it declares.
    let (sampling, h_max, v_max) = if sampling.len() == 1 { (vec![(1, 1)], 1, 1) } else { (sampling, h_max, v_max) };
    let rows = jpeg_rows(width, &sampling, h_max, v_max);
    if !progressive && scanned == components.len() / 3 {
        return Ok((0, rows));
    }
    let mcus = u64::from(width).div_ceil(8 * h_max) * u64::from(height).div_ceil(8 * v_max);
    Ok((sampling.iter().map(|&(h, v)| mcus * h * v * 64 * 2).sum(), rows))
}

/// The JPEG decoder's i16 buffers of one MCU row, from each component's `(horizontal, vertical)` sampling factors: per component
/// the row it inverse-transforms into (its stride, eight rows a vertical factor); in a subsampled frame, the two rows the
/// upsampler keeps, the first row it writes and its destination (grown by doubling to two MCU rows where it is short of them),
/// whatever the component's factors, as the decoder makes them for every component; and the upsampler's scratch of eight strides.
fn jpeg_rows(width: u16, sampling: &[(u64, u64)], h_max: u64, v_max: u64) -> u64 {
    let mcus_across = u64::from(width).div_ceil(8 * h_max);
    let subsampled = h_max != 1 || v_max != 1;
    let (mut samples, mut widest) = (0, 0);
    for &(h, v) in sampling {
        let stride = h * mcus_across * 8;
        widest = widest.max(stride);
        samples += stride * v * 8;
        if subsampled {
            let ratio = (h_max / h) * (v_max / v);
            let destination = stride * ratio * 2 * 8;
            let needed = 2 * stride * v * 8;
            let held = if needed > destination { (2 * destination).max(needed) } else { destination };
            samples += 2 * stride * v + v * stride * ratio + held;
        }
    }
    2 * (samples + widest * 8)
}

/// What the JPEG decoder holds besides its buffers of pixels: its Huffman and quantisation tables and its component records.
const JPEG_DECODER_BYTES: u64 = 64 << 10;

fn decode_jpeg(bytes: &[u8], bounds: Bounds, decode: bool) -> Result<Option<Decoded>, ImagingError> {
    let JpegHeaders { frame, copied, scan } = jpeg_headers(bytes);
    // Reading the headers copies their segments, the image information it answers copies them again, and the profile is assembled
    // from its chunks.
    within(3 * copied + JPEG_DECODER_BYTES, bounds.budget)?;
    // A truncated or damaged stream is an error, as it is for sharp (which fails on libjpeg warnings).
    let options = DecoderOptions::default().set_strict_mode(true).set_max_width(usize::from(u16::MAX)).set_max_height(usize::from(u16::MAX));
    let mut header = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    let headers = header.decode_headers();
    if let Err(error @ (DecodeErrors::HuffmanDecode(_) | DecodeErrors::DqtError(_))) = &headers {
        return Err(jpeg_error(error, Stage::Header));
    }
    if has_bogus_marker_length(bytes) {
        return Err(ImagingError::invalid(corrupt_header(JPEG_BOGUS_LENGTH)));
    }
    headers.map_err(|error| jpeg_error(&error, Stage::Header))?;
    let info = header.info().ok_or_else(|| corrupt(Format::Jpeg, Stage::Header))?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    if width == 0 || height == 0 {
        return Err(corrupt(Format::Jpeg, Stage::Header));
    }
    check_pixels(width, height, bounds.pixel_limit)?;
    let input = header.input_colorspace().unwrap_or(ColorSpace::Unknown);
    let icc = header.icc_profile().filter(|icc| !icc.is_empty());
    let orientation = header.exif().and_then(|exif| Orientation::from_exif_chunk(exif)).map(Orientation::to_exif).unwrap_or(1);
    let (coefficients, rows) = jpeg_working_bytes(frame, &info)?;
    drop((info, header));
    let pixels = u64::from(width) * u64::from(height);
    let icc_bytes = icc.as_ref().map_or(0, |icc| icc.len() as u64);
    // What the decode holds with the profile applied (`profiled`) or not. The decoder's samples, then the RGB made of grey or CMYK
    // ones once the decoder is let go; beside the samples while decoding, the coefficient planes, the row buffers, the tables, the
    // profile kept here, the segments the decoder copies (those before the first scan and any among the bytes after it), and a CMYK
    // profile's converter, made before the inks are decoded; beside the RGB, the conversion.
    let held = |profiled: bool| {
        let (samples, converted) = match input {
            ColorSpace::Luma => (1, 3),
            ColorSpace::CMYK if profiled => (4, 3),
            _ => (3, 0),
        };
        let conversion = if profiled { color::CONVERSION_BYTES } else { 0 };
        let converter = if input == ColorSpace::CMYK { conversion } else { 0 };
        let decoding = pixels * samples + coefficients + rows + JPEG_DECODER_BYTES + icc_bytes + copied + (bytes.len() as u64 - scan) + converter;
        let converting = pixels * (samples + converted) + icc_bytes + color::WORKING_BYTES + conversion;
        bounds.hold(decoding.max(converting), width, height, 3)
    };
    // The profile of RGB or CMYK samples is applied where its conversion fits; otherwise the picture keeps its stored colours (and
    // CMYK inks are taken to RGB by the decoder).
    let profiled = icc.is_some() && !matches!(input, ColorSpace::Luma | ColorSpace::YCCK) && held(true).is_ok();
    if !profiled {
        held(false)?;
    }
    if !decode {
        return Ok(None);
    }
    let icc = icc.filter(|_| profiled);
    let cmyk = if input == ColorSpace::CMYK { icc.as_deref().and_then(CmykConverter::new) } else { None };
    let output = match input {
        ColorSpace::Luma => ColorSpace::Luma,
        ColorSpace::CMYK if cmyk.is_some() => ColorSpace::CMYK,
        _ => ColorSpace::RGB,
    };
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options.jpeg_set_out_colorspace(output));
    let pixels = decoder.decode().map_err(|error| jpeg_error(&error, Stage::Data))?;
    drop(decoder);
    if !has_end_of_image(bytes) {
        return Err(corrupt(Format::Jpeg, Stage::Data));
    }
    let expected = width as usize * height as usize;
    let raster = match (output, &cmyk) {
        (ColorSpace::Luma, _) if pixels.len() == expected => Raster { width, height, has_alpha: false, data: pixels.iter().flat_map(|&v| [v, v, v]).collect() },
        (ColorSpace::CMYK, Some(converter)) if pixels.len() == expected * 4 => {
            let data = converter.convert(&pixels, has_adobe_marker(bytes)).ok_or_else(|| corrupt(Format::Jpeg, Stage::Data))?;
            Raster { width, height, has_alpha: false, data }
        }
        (ColorSpace::RGB, _) if pixels.len() == expected * 3 => {
            let mut data = pixels;
            // A CMYK file read as RGB has no RGB profile to apply.
            let rgb_profile = if input == ColorSpace::CMYK || input == ColorSpace::YCCK { None } else { icc.as_deref() };
            if let Some(icc) = rgb_profile {
                color::rgb_to_srgb(&mut data, false, icc);
            }
            Raster { width, height, has_alpha: false, data }
        }
        _ => return Err(corrupt(Format::Jpeg, Stage::Data)),
    };
    Ok(Some(Decoded { format: Format::Jpeg, width, height, orientation, raster }))
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// The chunk headers the walk of an extended WebP has read, on this thread.
        pub(super) static WALKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn the_format_is_sniffed_from_the_bytes() {
        assert_eq!(Format::sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(Format::Jpeg));
        assert_eq!(Format::sniff(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0]), Some(Format::Png));
        assert_eq!(Format::sniff(b"GIF89a"), Some(Format::Gif));
        assert_eq!(Format::sniff(b"RIFF\x10\0\0\0WEBPVP8 "), Some(Format::Webp));
        assert_eq!(Format::sniff(b"II*\0\x08\0\0\0"), Some(Format::Tiff));
        assert_eq!(Format::sniff(b"MM\0*\0\0\0\x08"), Some(Format::Tiff));
        assert_eq!(Format::sniff(b"RIFF\x10\0\0\0WAVEfmt "), None);
        assert_eq!(Format::sniff(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"), Some(Format::Svg));
        assert_eq!(Format::sniff(b"<?xml version=\"1.0\"?>\n<!-- c --><SVG/>"), Some(Format::Svg));
        assert_eq!(Format::sniff(b"<!doctype html><html><body>not an image</body></html>"), None);
        assert_eq!(Format::sniff(b"<?xml version=\"1.0\"?><note/>"), None);
        assert_eq!(Format::sniff(b"\0\0\0\x1cftypavif\0\0\0\0mif1avif"), Some(Format::Avif));
        assert_eq!(Format::sniff(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic"), Some(Format::Avif));
        assert_eq!(Format::sniff(b"\0\0\0\x14ftypisom\0\0\0\0isom"), None);
        assert_eq!(Format::sniff(b""), None);
    }

    #[test]
    fn an_empty_buffer_is_sharps_empty_buffer_error() {
        assert_eq!(decode(b"", DECODE_PIXEL_LIMIT).unwrap_err().sentence(), EMPTY_BUFFER);
    }

    #[test]
    fn bytes_that_are_no_image_are_unsupported() {
        let error = decode(b"hello world this is not an image", DECODE_PIXEL_LIMIT).unwrap_err();
        assert_eq!(error.sentence(), UNSUPPORTED_FORMAT);
        assert!(!error.is_environment());
    }

    #[test]
    fn a_png_header_is_enough_to_refuse_a_pixel_count_over_the_limit() {
        // A 1x1 PNG whose IHDR says 8200x8200 (67.24 M pixels): refused before any pixel is read.
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
        png.extend_from_slice(&8200u32.to_be_bytes());
        png.extend_from_slice(&8200u32.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        let error = decode(&png, DECODE_PIXEL_LIMIT).unwrap_err();
        assert!(error.sentence() == PIXEL_LIMIT || error.sentence().starts_with("Input buffer has corrupt header"), "{error}");
    }

    #[test]
    fn grey_and_sixteen_bit_samples_become_eight_bit_rgb() {
        let grey = raster_of(ColorType::L8, vec![10, 200], 2, 1).unwrap();
        assert_eq!((grey.has_alpha, grey.data.as_slice()), (false, [10, 10, 10, 200, 200, 200].as_slice()));
        let grey_alpha = raster_of(ColorType::La8, vec![10, 99], 1, 1).unwrap();
        assert_eq!((grey_alpha.has_alpha, grey_alpha.data.as_slice()), (true, [10, 10, 10, 99].as_slice()));
        let wide: Vec<u8> = [0x1234u16, 0xFFFF, 0x0000].iter().flat_map(|v| v.to_ne_bytes()).collect();
        let rgb = raster_of(ColorType::Rgb16, wide, 1, 1).unwrap();
        assert_eq!(rgb.data, [0x12, 0xFF, 0x00]);
        assert!(raster_of(ColorType::Rgb32F, vec![0; 12], 1, 1).is_err());
        assert!(raster_of(ColorType::Rgb8, vec![0; 5], 1, 1).is_err());
    }

    #[test]
    fn an_adobe_marker_is_found_before_the_scan() {
        let with = [0xFF, 0xD8, 0xFF, 0xEE, 0x00, 0x0E, b'A', b'd', b'o', b'b', b'e', 0, 100, 0, 0, 0, 0, 2, 0xFF, 0xDA, 0, 2];
        let without = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0, 0, 0xFF, 0xDA, 0, 2];
        assert!(has_adobe_marker(&with));
        assert!(!has_adobe_marker(&without));
    }

    #[test]
    fn raster_to_rgba_adds_an_opaque_alpha() {
        let raster = Raster { width: 1, height: 2, has_alpha: false, data: vec![1, 2, 3, 4, 5, 6] };
        assert_eq!(raster.to_rgba(), [1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn svg_buffers_decode_pixels_and_keep_straight_alpha() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="3"><rect width="4" height="3" fill="#336699" fill-opacity="0.5"/></svg>"##;
        let decoded = decode(svg, 12).unwrap();
        assert_eq!((decoded.width, decoded.height, decoded.format), (4, 3, Format::Svg));
        let pixel = &decoded.raster.data[..4];
        for (actual, expected) in pixel.iter().zip([51u8, 102, 153, 128]) {
            assert!(actual.abs_diff(expected) <= 1, "{pixel:?}");
        }
        assert_eq!(decode(svg, 11).unwrap_err().sentence(), PIXEL_LIMIT);
    }

    #[test]
    fn svg_physical_dimensions_use_sharps_default_density() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1in" height="1in"/>"#;
        let decoded = decode(svg, DECODE_PIXEL_LIMIT).unwrap();
        assert_eq!((decoded.width, decoded.height), (72, 72));
    }

    #[test]
    fn a_scan_header_of_the_wrong_length_is_libjpegs_bogus_marker_length() {
        // SOF0 (8x8, one component), then an SOS whose length (0x00FF) is not 6 + 2 * its one component.
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x08, 0x00, 0x08, 0x01, 0x01, 0x11, 0x00];
        bytes.extend_from_slice(&[0xFF, 0xDA, 0x00, 0xFF, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
        assert!(has_bogus_marker_length(&bytes));
        bytes[17..19].copy_from_slice(&[0x00, 0x08]);
        assert!(!has_bogus_marker_length(&bytes));
    }

    #[test]
    fn a_jpeg_without_its_end_of_image_marker_is_truncated() {
        let whole = [0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x03, 0x01, 0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD9];
        assert!(has_end_of_image(&whole));
        assert!(!has_end_of_image(&whole[..whole.len() - 2]));
        // An FFD9 inside a marker segment (an embedded thumbnail) is not the end of the image.
        let inside = [0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x06, 0xFF, 0xD9, 0x00, 0x00, 0xFF, 0xDA, 0x00, 0x03, 0x01, 0x12, 0x34];
        assert!(!has_end_of_image(&inside));
    }

    #[test]
    fn ycbcr_greys_stay_grey_and_the_extremes_clamp() {
        for value in [0u8, 17, 128, 255] {
            assert_eq!(ycbcr_to_rgb(value, 128, 128), [value; 3]);
        }
        assert_eq!(ycbcr_to_rgb(255, 255, 255), [255, 121, 255]);
        assert_eq!(ycbcr_to_rgb(0, 0, 0), [0, 135, 0]);
        assert!(!jpeg_tables_cut_off(b"not a tiff"));
    }

    fn webp_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut chunk = [&kind[..], &(data.len() as u32).to_le_bytes(), data].concat();
        if data.len() % 2 == 1 {
            chunk.push(0);
        }
        chunk
    }

    /// An animated WebP on a `width` x `height` canvas of 1x1 frames, each an `ANMF` holding one of `pictures` (whole chunks).
    fn animation(width: u32, height: u32, pictures: &[&[u8]]) -> Vec<u8> {
        let (w, h) = ((width - 1).to_le_bytes(), (height - 1).to_le_bytes());
        let mut body = [webp_chunk(b"VP8X", &[0x12, 0, 0, 0, w[0], w[1], w[2], h[0], h[1], h[2]]), webp_chunk(b"ANIM", &[0; 6])].concat();
        for picture in pictures {
            body.extend_from_slice(&webp_chunk(b"ANMF", &[&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 100, 0, 0, 0][..], picture].concat()));
        }
        [&b"RIFF"[..], &(body.len() as u32 + 4).to_le_bytes(), b"WEBP", &body].concat()
    }

    /// A 1x1 lossless frame that decodes, and one whose stream says a version no decoder reads.
    fn lossless_frames() -> (Vec<u8>, Vec<u8>) {
        let mut webp = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp).encode(&[1, 2, 3, 255], 1, 1, image::ExtendedColorType::Rgba8).unwrap();
        let at = webp.windows(4).position(|kind| kind == b"VP8L").unwrap();
        let bits = (1u32 << 28 | 1 << 29).to_le_bytes();
        (webp[at..].to_vec(), webp_chunk(b"VP8L", &[&[0x2f][..], &bits, &[0; 5]].concat()))
    }

    #[test]
    fn a_first_frame_decode_never_reads_the_later_frames() {
        let (good, bad) = lossless_frames();
        let bytes = animation(4, 4, &[&good, &bad]);
        assert!(webp_hold(&bytes, 1 << 40, true).is_err());
        let hold = webp_hold(&bytes, 1 << 40, false).unwrap();
        assert_eq!(hold.frames, 0);
        assert_eq!(hold.first, webp_hold(&animation(4, 4, &[&good]), 1 << 40, false).unwrap().first);
    }

    #[test]
    fn an_animation_is_read_no_further_than_the_frame_the_validator_refuses() {
        let (good, bad) = lossless_frames();
        let read = |width: u32, height: u32, good_frames: usize| {
            let pictures: Vec<&[u8]> = std::iter::repeat_n(&good[..], good_frames).chain([&bad[..]]).collect();
            webp_hold(&animation(width, height, &pictures), 1 << 40, true).map(|hold| hold.frames)
        };
        // A canvas of 2^28 pixels: the validator refuses at the ninth frame, so a bad ninth frame is never read; a bad eighth is.
        assert_eq!(read(16384, 16384, 8).ok(), Some(u64::MAX));
        assert!(read(16384, 16384, 7).is_err());
        // The frame past the 2,000 the validator counts is never read; the last of them is.
        assert_eq!(read(1, 1, MAX_FRAMES as usize).ok(), Some(u64::MAX));
        assert!(read(1, 1, MAX_FRAMES as usize - 1).is_err());
    }

    #[test]
    fn import_refuses_an_animation_past_the_frame_cap_without_reaching_the_frames_after_it() {
        use crate::validate::Reject;
        let validate = |bytes: &[u8]| crate::validate::validate(bytes, mixdog_image_egress::admission::global(), &Default::default());
        let (good, _) = lossless_frames();
        // An `ANMF` too short to hold a frame header, which the decoder's constructor refuses as soon as it reaches it.
        let short = webp_chunk(b"ANMF", &[0; 8]);
        let mut past_the_cap = animation(1, 1, &vec![&good[..]; MAX_FRAMES as usize + 1]);
        let riff = u32::from_le_bytes(past_the_cap[4..8].try_into().unwrap()) + short.len() as u32;
        past_the_cap[4..8].copy_from_slice(&riff.to_le_bytes());
        past_the_cap.extend_from_slice(&short);
        assert_eq!(webp_hold(&past_the_cap, 1 << 40, true).unwrap().frames, u64::MAX);
        assert_eq!(validate(&past_the_cap), Err(Reject::TooLarge));
        // A first-frame decode (a stored attachment's thumbnail) is shown the file only up to the end of its first frame.
        let decoded = decode_within(&past_the_cap, DECODE_PIXEL_LIMIT, 1 << 30).unwrap();
        assert_eq!((decoded.width, decoded.height), (1, 1));
        assert!(admit_within(&past_the_cap, DECODE_PIXEL_LIMIT, 1 << 30).is_ok());
        let within_the_cap = animation(1, 1, &vec![&good[..]; MAX_FRAMES as usize]);
        assert!(decode_within(&within_the_cap, DECODE_PIXEL_LIMIT, 1 << 30).is_ok());
        assert_eq!(validate(&animation(1, 1, &[&good, &good, &good])).map(|verdict| verdict.frames), Ok(3));
    }

    #[test]
    fn a_past_the_cap_animation_gets_its_first_frame_thumbnail_from_a_walk_that_stops_at_the_cap() {
        // A 320x320 lossless picture of one opaque colour: every code a single symbol, so its pixels take no bits.
        let size = (319u32 | 319 << 14).to_le_bytes();
        let picture = webp_chunk(b"VP8L", &[&[0x2f][..], &size, &[0x88, 0x88, 0xfe, 0x07]].concat());
        let side = 319u32.to_le_bytes();
        let header = [0, 0, 0, 0, 0, 0, side[0], side[1], side[2], side[0], side[1], side[2], 100, 0, 0, 0];
        let frame = webp_chunk(b"ANMF", &[&header[..], &picture].concat());
        let mut body = [webp_chunk(b"VP8X", &[0x12, 0, 0, 0, side[0], side[1], side[2], side[0], side[1], side[2]]), webp_chunk(b"ANIM", &[0; 6])].concat();
        for _ in 0..3000 {
            body.extend_from_slice(&frame);
        }
        let bytes = [&b"RIFF"[..], &(body.len() as u32 + 4).to_le_bytes(), b"WEBP", &body].concat();
        assert!(bytes.len() <= 512 * 1024, "{} bytes", bytes.len());
        // The walk reads the `ANIM` header and the frames' up to the 2,001st, the frame import refuses at, and no further.
        WALKED.with(|walked| walked.set(0));
        let hold = webp_hold(&bytes, 1 << 30, false).unwrap();
        assert_eq!(WALKED.with(std::cell::Cell::get), 1 + u64::from(MAX_FRAMES) + 1);
        // The decoder is shown the file up to the end of the first frame.
        assert_eq!(hold.cut, Some((12 + 18 + 14 + frame.len()) as u64));
        WALKED.with(|walked| walked.set(0));
        let thumbnail = crate::tool_jpeg::encode_attachment_thumbnail(&bytes, 320, 82).unwrap();
        assert_eq!((thumbnail.width, thumbnail.height), (320, 320));
        assert!(WALKED.with(std::cell::Cell::get) <= 1 + u64::from(MAX_FRAMES) + 1);
        let validated = crate::validate::validate(&bytes, mixdog_image_egress::admission::global(), &Default::default());
        assert_eq!(validated, Err(crate::validate::Reject::TooLarge));
        assert!(!crate::tool_jpeg::attachment_thumbnail_admitted(&bytes));
    }

    #[test]
    fn a_still_holding_animation_frames_is_refused_at_the_first_without_a_second_walk() {
        let (good, _) = lossless_frames();
        let frame = webp_chunk(b"ANMF", &[&[0; 16][..], &good].concat());
        let mut body = [webp_chunk(b"VP8X", &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), good.clone()].concat();
        for _ in 0..5000 {
            body.extend_from_slice(&frame);
        }
        let bytes = [&b"RIFF"[..], &(body.len() as u32 + 4).to_le_bytes(), b"WEBP", &body].concat();
        for every_frame in [false, true] {
            WALKED.with(|walked| walked.set(0));
            assert!(webp_hold(&bytes, 1 << 30, every_frame).is_err());
            // The still's own chunk and the first frame's.
            assert_eq!(WALKED.with(std::cell::Cell::get), 2);
        }
        // Refused with the walk's own error, never handed on to the decoder, whose constructor would walk every frame.
        let walked = webp_hold(&bytes, 1 << 30, false).unwrap_err().sentence().to_owned();
        assert_eq!(decode_within(&bytes, DECODE_PIXEL_LIMIT, 1 << 30).unwrap_err().sentence(), walked);
        assert_eq!(admit_within(&bytes, DECODE_PIXEL_LIMIT, 1 << 30).unwrap_err().sentence(), walked);
        let validated = crate::validate::validate(&bytes, mixdog_image_egress::admission::global(), &Default::default());
        assert_eq!(validated, Err(crate::validate::Reject::Corrupt));
        assert!(!crate::tool_jpeg::attachment_thumbnail_admitted(&bytes));
    }

    #[test]
    fn the_original_of_an_animation_is_handed_over_only_when_every_frame_is_admitted() {
        let (good, bad) = lossless_frames();
        let broken_later = animation(4, 4, &[&good, &bad]);
        assert!(admit_within(&broken_later, DECODE_PIXEL_LIMIT, 1 << 30).is_ok(), "the thumbnail decodes the first frame only");
        assert!(!crate::tool_jpeg::attachment_thumbnail_admitted(&broken_later));
        assert!(crate::tool_jpeg::attachment_thumbnail_admitted(&animation(4, 4, &[&good, &good])));
        assert!(!crate::tool_jpeg::attachment_thumbnail_admitted(&animation(1, 1, &vec![&good[..]; MAX_FRAMES as usize + 1])));
    }

    #[test]
    fn the_original_of_an_animation_import_refuses_as_beyond_the_budget_is_not_handed_over() {
        use crate::validate::Reject;
        let (good, _) = lossless_frames();
        // A 4096x4096 canvas with no alpha flag: a 1x1 first frame, then a full-canvas lossy frame with compressed alpha, whose
        // lossless alpha stream is five single-symbol codes and nothing else.
        let vp8 = webp_chunk(b"VP8 ", &[&[0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a][..], &4096u16.to_le_bytes(), &4096u16.to_le_bytes()].concat());
        let alph = webp_chunk(b"ALPH", &[0x01, 0x88, 0x88, 0x08]);
        let full = [0, 0, 0, 0, 0, 0, 0xff, 0x0f, 0, 0xff, 0x0f, 0, 100, 0, 0, 0];
        let mut body = [webp_chunk(b"VP8X", &[0x02, 0, 0, 0, 0xff, 0x0f, 0, 0xff, 0x0f, 0]), webp_chunk(b"ANIM", &[0; 6])].concat();
        body.extend_from_slice(&webp_chunk(b"ANMF", &[&[0; 16][..], &good].concat()));
        body.extend_from_slice(&webp_chunk(b"ANMF", &[&full[..], &alph, &vp8].concat()));
        let bytes = [&b"RIFF"[..], &(body.len() as u32 + 4).to_le_bytes(), b"WEBP", &body].concat();
        let budget = crate::validate::decode_budget(bytes.len() as u64, 0).unwrap();
        let hold = webp_hold(&bytes, budget, true).unwrap();
        assert!(!hold.frames_within(budget) && hold.frames != u64::MAX, "{} for {budget}", hold.frames);
        assert!(admit_within(&bytes, crate::validate::CANVAS_PIXEL_LIMIT, budget).is_ok(), "the thumbnail decodes the first frame");
        let validated = crate::validate::validate(&bytes, mixdog_image_egress::admission::global(), &Default::default());
        assert_eq!(validated, Err(Reject::TooLarge));
        assert!(!crate::tool_jpeg::attachment_thumbnail_admitted(&bytes));
    }

    #[test]
    fn a_lossless_header_of_every_bit_set_is_corrupt_not_an_overflow() {
        let bytes = [&b"RIFF"[..], &18u32.to_le_bytes(), b"WEBPVP8L", &5u32.to_le_bytes(), &[0x2f, 0xff, 0xff, 0xff, 0xff, 0]].concat();
        assert!(webp_hold(&bytes, 1 << 30, true).is_err());
        assert!(webp_hold(&bytes, 1 << 30, false).is_err());
        let validated = crate::validate::validate(&bytes, mixdog_image_egress::admission::global(), &Default::default());
        assert_eq!(validated, Err(crate::validate::Reject::Corrupt));
        assert!(decode_within(&bytes, DECODE_PIXEL_LIMIT, 1 << 30).is_err());
        assert!(!crate::tool_jpeg::attachment_thumbnail_admitted(&bytes));
    }
}
