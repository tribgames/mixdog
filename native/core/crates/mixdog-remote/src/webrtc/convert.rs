//! Frame → I420 conversion for the encoder (BT.601 limited range, the matrix a VP8 receiver
//! assumes). Buffers are reused across frames so the steady state allocates nothing.

use mixdog_core_api::domain::media::MediaError;
use mixdog_core_api::domain::media::PixelFormat;
use mixdog_core_api::domain::media::VideoFrame;

use super::screen::LockedSize;
use super::screen::scaled_bgrx;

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
const RGB: Layout = Layout { bytes_per_pixel: 3, r: 0, g: 1, b: 2 };
const GRAY: Layout = Layout { bytes_per_pixel: 1, r: 0, g: 0, b: 0 };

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

    /// The decoded picture at `width` x `height`, scaled onto it when it was captured at another size.
    fn decode_jpeg_into(&mut self, data: &[u8], width: usize, height: usize) -> Result<(), MediaError> {
        let mut decoder = jpeg_decoder::Decoder::new(data);
        let pixels = decoder.decode().map_err(|e| invalid(format!("jpeg: {e}")))?;
        let info = decoder.info().ok_or_else(|| invalid("jpeg: no header"))?;
        if (usize::from(info.width), usize::from(info.height)) != (width, height) {
            let scaled = scaled_bgrx(&pixels, info, LockedSize { width: width as u32, height: height as u32 })?;
            self.convert_packed_into(&scaled, width * BGR_X.bytes_per_pixel, width, height, &BGR_X);
            return Ok(());
        }
        let layout = match info.pixel_format {
            jpeg_decoder::PixelFormat::RGB24 => &RGB,
            jpeg_decoder::PixelFormat::L8 => &GRAY,
            other => return Err(invalid(format!("jpeg pixel format {other:?}"))),
        };
        self.convert_packed_into(&pixels, width * layout.bytes_per_pixel, width, height, layout);
        Ok(())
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bytes::Bytes;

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
}
