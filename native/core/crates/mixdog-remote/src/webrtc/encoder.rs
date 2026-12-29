//! The VP8 encoder (libvpx). The core encodes VP8 only (RFC 7742 §5: every WebRTC browser can
//! receive it).

use std::num::NonZeroUsize;

use bytes::Bytes;
use mixdog_core_api::domain::media::MediaError;
use shiguredo_libvpx as vpx;

use super::convert::I420Buf;

/// The finest quantizer of a picture that rests, and of one that just changed. Finer than this, text in motion looks no sharper, and the
/// one picture whose movement is not found takes three times the bytes; the path then holds up the next, which has moved further still.
const FINEST_AT_REST: usize = 4;
const FINEST_IN_MOTION: usize = 28;

/// Lowest target libvpx's rate control is given.
pub const MIN_BITRATE_BPS: u32 = 100_000;
/// The most a picture in motion takes before any limit or estimate narrows it: a phone's whole screen of small text at 30 pictures a
/// second takes 6 Mbps while it scrolls. One at rest takes next to nothing.
pub const DEFAULT_BITRATE_BPS: u32 = 8_000_000;
/// Cadence libvpx's rate control assumes; the actual pacing is the track's.
pub(super) const RATE_CONTROL_FPS: usize = 30;

/// How far the encoder looks for where a part of the picture went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Search {
    /// As far as a page scrolls between two pictures: scrolled text then costs a third of the bytes and stays sharp.
    Far,
    /// Half as far, for half the time.
    Near,
}

impl Search {
    /// libvpx takes a speed below zero as it stands. One above it is only where its own choice begins, which never goes back to a speed
    /// that looks far.
    fn cpu_used(self) -> usize {
        let speed: isize = match self {
            Self::Far => -3,
            Self::Near => -6,
        };
        // The binding passes the bits on, and libvpx reads them as signed.
        speed.cast_unsigned()
    }
}

/// Two take a third off the time of a picture and cost next to nothing; more mostly wait for one another, awake.
const THREADS: NonZeroUsize = NonZeroUsize::new(2).unwrap();

pub struct EncodedFrame {
    pub data: Bytes,
    pub keyframe: bool,
}

pub struct Vp8Encoder {
    inner: vpx::Encoder,
    width: usize,
    height: usize,
    search: Search,
    bitrate_bps: u32,
    finest: usize,
}

fn encoder_error(context: &str, error: impl std::fmt::Display) -> MediaError {
    MediaError::Encoder { detail: format!("{context}: {error}") }
}

impl Vp8Encoder {
    fn build(width: usize, height: usize, bitrate_bps: u32, search: Search) -> Result<vpx::Encoder, MediaError> {
        let mut config = vpx::EncoderConfig::new(width, height, vpx::ImageFormat::I420, vpx::CodecConfig::Vp8(vpx::Vp8Config::default()));
        config.fps_numerator = RATE_CONTROL_FPS;
        config.fps_denominator = 1;
        config.target_bitrate = bitrate_bps as usize;
        config.min_quantizer = FINEST_AT_REST;
        config.max_quantizer = 56;
        config.deadline = vpx::EncodingDeadline::Realtime;
        config.rate_control = vpx::RateControlMode::Cbr;
        config.cpu_used = Some(search.cpu_used());
        config.threads = Some(THREADS);
        // No keyframe timer: keyframes come from requests (new viewer, picture loss, size
        // change); loss is repaired by NACK. Left out, libvpx makes one every 128 pictures.
        config.keyframe_interval = NonZeroUsize::new(i32::MAX as usize);
        config.error_resilient = false;
        vpx::Encoder::new(config).map_err(|e| encoder_error("vp8 init", e))
    }

    pub fn new(width: usize, height: usize, bitrate_bps: u32, search: Search) -> Result<Self, MediaError> {
        let bitrate_bps = bitrate_bps.max(MIN_BITRATE_BPS);
        Ok(Self { inner: Self::build(width, height, bitrate_bps, search)?, width, height, search, bitrate_bps, finest: FINEST_AT_REST })
    }

    pub fn fits(&self, width: usize, height: usize) -> bool {
        self.width == width && self.height == height
    }

    pub fn search(&self) -> Search {
        self.search
    }

    pub fn bitrate_bps(&self) -> u32 {
        self.bitrate_bps
    }

    pub fn set_bitrate(&mut self, bitrate_bps: u32) -> Result<(), MediaError> {
        let bitrate_bps = bitrate_bps.max(MIN_BITRATE_BPS);
        if bitrate_bps == self.bitrate_bps {
            return Ok(());
        }
        self.inner
            .reconfigure(&vpx::ReconfigureParams { target_bitrate: Some(bitrate_bps as usize), ..Default::default() })
            .map_err(|e| encoder_error("vp8 bitrate", e))?;
        self.bitrate_bps = bitrate_bps;
        Ok(())
    }

    /// Encodes one picture of the encoder's size, `moving` when one of a page that rests would come after it. `None` when libvpx emitted nothing.
    pub fn encode(&mut self, picture: &I420Buf, moving: bool, force_keyframe: bool) -> Result<Option<EncodedFrame>, MediaError> {
        debug_assert!(self.fits(picture.width, picture.height));
        let finest = if moving { FINEST_IN_MOTION } else { FINEST_AT_REST };
        if finest != self.finest {
            self.inner
                .reconfigure(&vpx::ReconfigureParams { min_quantizer: Some(finest), ..Default::default() })
                .map_err(|e| encoder_error("vp8 quantizer", e))?;
            self.finest = finest;
        }
        self.inner
            .encode(&vpx::ImageData::I420 { y: &picture.y, u: &picture.u, v: &picture.v }, &vpx::EncodeOptions { force_keyframe })
            .map_err(|e| encoder_error("vp8 encode", e))?;
        let mut out = None;
        while let Some(frame) = self.inner.next_frame() {
            out = Some(EncodedFrame { data: Bytes::copy_from_slice(frame.data()), keyframe: frame.is_keyframe() });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(width: usize, height: usize, shift: usize) -> I420Buf {
        let mut buf = I420Buf::new();
        buf.width = width;
        buf.height = height;
        buf.y = (0..width * height).map(|n| ((n + shift) % 200) as u8 + 20).collect();
        let chroma = width.div_ceil(2) * height.div_ceil(2);
        buf.u = vec![128; chroma];
        buf.v = vec![128; chroma];
        buf
    }

    #[test]
    fn first_frame_is_a_keyframe_that_decodes_at_size() {
        let mut encoder = Vp8Encoder::new(64, 48, 500_000, Search::Far).unwrap();
        let frame = encoder.encode(&gradient(64, 48, 0), true, false).unwrap().unwrap();
        assert!(frame.keyframe);
        let mut decoder = vpx::Decoder::new(vpx::DecoderConfig::new(vpx::DecoderCodec::Vp8)).unwrap();
        decoder.decode(&frame.data).unwrap();
        let decoded = decoder.next_frame().unwrap().unwrap();
        assert_eq!((decoded.width(), decoded.height()), (64, 48));
    }

    /// A picture as busy as text, `scrolled` rows down a longer one.
    fn text(width: usize, height: usize, scrolled: usize) -> I420Buf {
        let mut buf = gradient(width, height, 0);
        let ink = |n: usize| (n as u32).wrapping_mul(2_654_435_761) >> 28;
        buf.y = (0..width * height).map(|n| if ink(n % width / 3 + (n / width + scrolled) / 3 * 7919) > 9 { 40 } else { 230 }).collect();
        buf
    }

    #[test]
    fn scrolled_text_is_found_again_instead_of_drawn_anew() {
        let (width, height) = (640, 640);
        let mut encoder = Vp8Encoder::new(width, height, 8_000_000, Search::Far).unwrap();
        let mut sizes = (0..12).map(|n| encoder.encode(&text(width, height, n * 60), true, false).unwrap().unwrap().data.len());
        let whole = sizes.next().unwrap();
        let scrolled = sizes.last().unwrap();
        assert!(scrolled * 3 < whole, "{scrolled} of {whole} bytes");
    }
}
