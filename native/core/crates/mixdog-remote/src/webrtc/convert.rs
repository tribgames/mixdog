//! Frame → I420 conversion for the encoder (BT.601 limited range, the matrix a VP8 receiver
//! assumes). Buffers are reused across frames so the steady state allocates nothing.

use mixdog_core_api::domain::media::MediaError;
use mixdog_core_api::domain::media::PixelFormat;
use mixdog_core_api::domain::media::VideoFrame;
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

use super::screen::taps;

/// The live view's pixel bound.
pub const MAX_DIMENSION: u32 = 8_192;

#[derive(Default)]
pub struct I420Buf {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

/// Where red, green and blue sit inside one source pixel.
struct Layout {
    bytes_per_pixel: usize,
    r: usize,
    g: usize,
    b: usize,
}

const BGR_X: Layout = Layout { bytes_per_pixel: 4, r: 2, g: 1, b: 0 };

fn invalid(reason: impl Into<String>) -> MediaError {
    MediaError::InvalidFrame { reason: reason.into() }
}

impl I420Buf {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fills the buffer from `frame`, sized to the frame.
    pub fn fill(&mut self, frame: &VideoFrame) -> Result<(), MediaError> {
        if frame.width == 0 || frame.height == 0 || frame.width > MAX_DIMENSION || frame.height > MAX_DIMENSION {
            return Err(invalid("frame size out of bounds"));
        }
        let (width, height) = (frame.width as usize, frame.height as usize);
        match frame.format {
            PixelFormat::Bgra | PixelFormat::Bgrx => {
                let stride = frame.stride as usize;
                if stride < width * BGR_X.bytes_per_pixel {
                    return Err(invalid("stride shorter than a row"));
                }
                self.check_len(frame)?;
                self.convert_packed_into(&frame.data, stride, width, height, &BGR_X);
            }
            PixelFormat::I420 => {
                self.check_len(frame)?;
                self.resize(width, height);
                let (y_len, c_len) = (width * height, width.div_ceil(2) * height.div_ceil(2));
                self.y.copy_from_slice(&frame.data[..y_len]);
                self.u.copy_from_slice(&frame.data[y_len..y_len + c_len]);
                self.v.copy_from_slice(&frame.data[y_len + c_len..y_len + 2 * c_len]);
            }
            PixelFormat::Jpeg => self.decode_jpeg_into(&frame.data, width, height)?,
        }
        Ok(())
    }

    fn check_len(&self, frame: &VideoFrame) -> Result<(), MediaError> {
        match frame.required_len() {
            Some(len) if frame.data.len() >= len => Ok(()),
            Some(_) => Err(invalid("frame data shorter than its geometry")),
            None => Ok(()),
        }
    }

    fn resize(&mut self, width: usize, height: usize) {
        self.width = width;
        self.height = height;
        let chroma = width.div_ceil(2) * height.div_ceil(2);
        self.y.resize(width * height, 0);
        self.u.resize(chroma, 0);
        self.v.resize(chroma, 0);
    }

    /// The decoded picture at `width` x `height`, stretched onto it when it was captured at another size.
    fn decode_jpeg_into(&mut self, data: &[u8], width: usize, height: usize) -> Result<(), MediaError> {
        let (mut decoder, held) = open_jpeg(data)?;
        let mut pixels = decoder.decode().map_err(jpeg_fault)?;
        if decoder.output_colorspace() == Some(ColorSpace::Luma) {
            pixels = pixels.into_iter().flat_map(|luma| [luma, 128, 128]).collect();
        }
        // The video's even size leaves out the last column or row of an odd one: scaled by one pixel, all of its text would blur.
        if held.0.wrapping_sub(width) <= 1 && held.1.wrapping_sub(height) <= 1 {
            self.take_ycbcr(&pixels, held.0 * 3, width, height);
        } else {
            self.stretch_ycbcr(&pixels, held, width, height);
        }
        Ok(())
    }

    /// Packed full-range Y, Cb and Cr (JFIF) into limited-range planes, each chroma sample the mean of its four.
    fn take_ycbcr(&mut self, src: &[u8], stride: usize, width: usize, height: usize) {
        self.resize(width, height);
        let luma = limited_range(LUMA_SPAN);
        for (out, row) in self.y.chunks_exact_mut(width).zip(src.chunks_exact(stride)) {
            for (out, pixel) in out.iter_mut().zip(row.as_chunks::<3>().0) {
                *out = luma[usize::from(pixel[0])];
            }
        }
        let chroma_width = width.div_ceil(2);
        let planes = self.u.chunks_exact_mut(chroma_width).zip(self.v.chunks_exact_mut(chroma_width));
        for (row, (u, v)) in planes.enumerate() {
            let above = &src[row * 2 * stride..][..width * 3];
            let below = &src[(row * 2 + 1).min(height - 1) * stride..][..width * 3];
            let blocks = above.chunks(6).zip(below.chunks(6));
            for ((u, v), (above, below)) in u.iter_mut().zip(v).zip(blocks) {
                let right = above.len() - 3;
                let sum = |at: usize| -> u32 { [above[at], above[right + at], below[at], below[right + at]].into_iter().map(u32::from).sum() };
                *u = limited(sum(1), CHROMA_SPAN, 4);
                *v = limited(sum(2), CHROMA_SPAN, 4);
            }
        }
    }

    /// The same of a picture of `held` pixels, drawn over the whole planes.
    fn stretch_ycbcr(&mut self, src: &[u8], held: (usize, usize), width: usize, height: usize) {
        self.resize(width, height);
        let chroma = (width.div_ceil(2), height.div_ceil(2));
        stretch(&mut self.y, (width, height), src, held, 0, LUMA_SPAN);
        stretch(&mut self.u, chroma, src, held, 1, CHROMA_SPAN);
        stretch(&mut self.v, chroma, src, held, 2, CHROMA_SPAN);
    }

    fn convert_packed_into(&mut self, src: &[u8], stride: usize, width: usize, height: usize, layout: &Layout) {
        self.resize(width, height);
        let chroma_width = width.div_ceil(2);
        let pixel = |x: usize, y: usize| -> (i32, i32, i32) {
            let at = y * stride + x * layout.bytes_per_pixel;
            (i32::from(src[at + layout.r]), i32::from(src[at + layout.g]), i32::from(src[at + layout.b]))
        };
        for row in 0..height {
            for col in 0..width {
                let (r, g, b) = pixel(col, row);
                self.y[row * width + col] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
            }
        }
        for crow in 0..height.div_ceil(2) {
            for ccol in 0..chroma_width {
                let (mut r, mut g, mut b, mut n) = (0, 0, 0, 0);
                for dy in 0..2 {
                    for dx in 0..2 {
                        let (x, y) = (ccol * 2 + dx, crow * 2 + dy);
                        if x < width && y < height {
                            let (pr, pg, pb) = pixel(x, y);
                            r += pr;
                            g += pg;
                            b += pb;
                            n += 1;
                        }
                    }
                }
                let (r, g, b) = (r / n, g / n, b / n);
                let at = crow * chroma_width + ccol;
                self.u[at] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
                self.v[at] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
            }
        }
    }
}

fn jpeg_fault(error: zune_jpeg::errors::DecodeErrors) -> MediaError {
    invalid(format!("jpeg: {error:?}"))
}

type OpenJpeg<'a> = (JpegDecoder<ZCursor<&'a [u8]>>, (usize, usize));

/// A JPEG of colours and a size the live view takes, by its header, and its size.
pub(super) fn open_jpeg(data: &[u8]) -> Result<OpenJpeg<'_>, MediaError> {
    let bound = MAX_DIMENSION as usize;
    // The encoder wants what a JPEG holds, luma and chroma: never made RGB, a picture costs half the time.
    let options = DecoderOptions::default().set_max_width(bound).set_max_height(bound).jpeg_set_out_colorspace(ColorSpace::YCbCr);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().map_err(jpeg_fault)?;
    match decoder.input_colorspace() {
        Some(ColorSpace::YCbCr) => {}
        Some(ColorSpace::Luma) => decoder.set_options(options.jpeg_set_out_colorspace(ColorSpace::Luma)),
        other => return Err(invalid(format!("jpeg colours {other:?}"))),
    }
    let size = decoder.dimensions().ok_or_else(|| invalid("jpeg: no header"))?;
    Ok((decoder, size))
}

const LUMA_SPAN: u32 = 219;
const CHROMA_SPAN: u32 = 224;

/// The sum of `count` full-range samples as one limited-range sample.
fn limited(full: u32, span: u32, count: u32) -> u8 {
    ((full * span + 127 * count) / (255 * count) + 16) as u8
}

fn limited_range(span: u32) -> [u8; 256] {
    std::array::from_fn(|full| limited(full as u32, span, 1))
}

/// Draws one `component` of a packed picture of `held` pixels over the whole of a plane of `size`, bilinear.
fn stretch(plane: &mut [u8], size: (usize, usize), src: &[u8], held: (usize, usize), component: usize, span: u32) {
    let range = limited_range(span);
    let along = |to: usize, from: usize| taps(0..to, 0.0, to as f64, 0.0, from as f64, from);
    let columns = along(size.0, held.0);
    // Rows as wide as the plane, in 1/256. Those above and below it serve every row of the plane drawn between them.
    let draw = |line: &mut Vec<u16>, row: usize| {
        let row = &src[row * held.0 * 3..][..held.0 * 3];
        let sample = |column: usize| u32::from(range[usize::from(row[column * 3 + component])]);
        line.clear();
        line.extend(columns.iter().map(|tap| (sample(tap.first) * (256 - tap.weight) + sample(tap.second) * tap.weight) as u16));
    };
    let (mut above, mut below) = ((usize::MAX, Vec::new()), (usize::MAX, Vec::new()));
    for (out, tap) in plane.chunks_exact_mut(size.0).zip(along(size.1, held.1)) {
        if above.0 != tap.first {
            std::mem::swap(&mut above, &mut below);
        }
        for (line, row) in [(&mut above, tap.first), (&mut below, tap.second)] {
            if line.0 != row {
                draw(&mut line.1, row);
                line.0 = row;
            }
        }
        for ((out, above), below) in out.iter_mut().zip(&above.1).zip(&below.1) {
            *out = ((u32::from(*above) * (256 - tap.weight) + u32::from(*below) * tap.weight + 0x8000) >> 16) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use base64::Engine;
    use bytes::Bytes;

    use super::super::screen::LockedSize;
    use super::super::screen::lock_frame;
    use super::*;

    fn frame(format: PixelFormat, width: u32, height: u32, stride: u32, data: Vec<u8>) -> VideoFrame {
        VideoFrame { width, height, stride, format, data: Bytes::from(data), seq: 0, captured_at: Duration::ZERO }
    }

    #[test]
    fn short_or_oversized_frames_are_refused() {
        let mut buf = I420Buf::new();
        assert!(buf.fill(&frame(PixelFormat::Bgra, 4, 4, 16, vec![0; 10])).is_err());
        assert!(buf.fill(&frame(PixelFormat::Bgra, 4, 4, 8, vec![0; 64])).is_err());
        assert!(buf.fill(&frame(PixelFormat::Bgra, 0, 4, 0, vec![])).is_err());
        assert!(buf.fill(&frame(PixelFormat::Jpeg, 4, 4, 0, vec![1, 2, 3])).is_err());
    }

    #[test]
    fn a_component_is_stretched_evenly_over_the_whole_plane() {
        // Black, then white: two pixels, twice.
        let src: Vec<u8> = [0, 255, 0, 255].iter().flat_map(|luma| [*luma, 128, 128]).collect();
        let mut plane = [0u8; 4 * 3];
        stretch(&mut plane, (4, 3), &src, (2, 2), 0, LUMA_SPAN);
        assert!(plane.chunks(4).all(|row| row == [16, 71, 180, 235]), "{plane:?}");
    }

    /// 17 by 17 pixels of pure red.
    const ODD_RED_JPEG: &str = concat!(
        "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDABALDA4MChAODQ4SERATGCgaGBYWGDEjJR0oOjM9PDkzODdASFxOQERXRTc4UG1RV19iZ2hnPk1xeXBkeFxlZ2P/",
        "2wBDARESEhgVGC8aGi9jQjhCY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2P/wAARCAARABEDASIAAhEBAxEB/",
        "8QAFQABAQAAAAAAAAAAAAAAAAAAAAX/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFgEBAQEAAAAAAAAAAAAAAAAAAAUG/8QAFBEBAAAAAAAAAAAAAAAAAAAAAP",
        "/aAAwDAQACEQMRAD8AigJbeAAAAAAP/9k="
    );

    #[test]
    fn a_jpeg_keeps_its_colours_at_the_even_size_and_when_scaled() {
        let jpeg = base64::engine::general_purpose::STANDARD.decode(ODD_RED_JPEG).unwrap();
        for size in [16, 8] {
            let mut buf = I420Buf::new();
            let taken = frame(PixelFormat::Jpeg, 17, 17, 0, jpeg.clone());
            buf.fill(&lock_frame(&taken, LockedSize { width: size, height: size }).unwrap()).unwrap();
            // The picture's own compression leaves its colour two steps off.
            let near = |plane: &[u8], value: u8| plane.iter().all(|sample| sample.abs_diff(value) <= 3);
            assert_eq!((buf.y.len(), buf.u.len(), buf.v.len()), ((size * size) as usize, (size * size / 4) as usize, (size * size / 4) as usize));
            assert!(near(&buf.y, 81) && near(&buf.u, 90) && near(&buf.v, 240), "{size}: {} {} {}", buf.y[0], buf.u[0], buf.v[0]);
        }
    }

    #[test]
    fn a_jpeg_past_the_bound_is_refused_by_its_header() {
        let mut jpeg = base64::engine::general_purpose::STANDARD.decode(ODD_RED_JPEG).unwrap();
        let sizes = jpeg.windows(2).position(|marker| marker == [0xff, 0xc0]).unwrap() + 5;
        for (side, taken) in [(MAX_DIMENSION, true), (MAX_DIMENSION + 1, false)] {
            jpeg[sizes..sizes + 2].copy_from_slice(&(side as u16).to_be_bytes());
            assert_eq!(open_jpeg(&jpeg).is_ok(), taken, "{side}");
        }
    }
}
