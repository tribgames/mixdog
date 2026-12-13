//! Fit-inside resizing, as sharp does it with its default kernel: Lanczos3, a separable filter whose support grows
//! with the shrink factor (so a large reduction averages the area it covers), applied to premultiplied colour when
//! there is an alpha channel. The output size is libvips's rule: one scale for both axes (the larger of the two
//! ratios, so the picture fits inside the box), each side the rounded quotient, and never an enlargement when the
//! caller says so and the picture already fits.
//!
//! An axis that grows is not resampled with Lanczos3: libvips enlarges through the interpolator it infers from the
//! kernel, bicubic (Catmull-Rom) for Lanczos3, whose four taps ring far less at a hard edge than Lanczos3's six (which
//! is what keeps a flat-coloured picture small once it is written as a JPEG).

use std::borrow::Cow;

use crate::decode::Raster;

/// The size `resize(box_width, box_height, { fit: 'inside', withoutEnlargement })` gives a `width` x `height` image.
pub fn output_size(width: u32, height: u32, box_width: u32, box_height: u32, without_enlargement: bool) -> (u32, u32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let mut shrink = (w / f64::from(box_width)).max(h / f64::from(box_height));
    if without_enlargement && width <= box_width && height <= box_height {
        shrink = 1.0;
    }
    let side = |length: f64| ((length / shrink).round() as u32).max(1);
    (side(w), side(h))
}

/// The Lanczos kernel of three lobes.
fn lanczos3(x: f64) -> f64 {
    let x = x.abs();
    if x < 1e-9 {
        return 1.0;
    }
    if x >= 3.0 {
        return 0.0;
    }
    let pix = std::f64::consts::PI * x;
    3.0 * pix.sin() * (pix / 3.0).sin() / (pix * pix)
}

/// The cubic of Catmull and Rom (the bicubic of libvips: Keys with a of minus one half).
fn catmull_rom(x: f64) -> f64 {
    let x = x.abs();
    if x < 1.0 {
        1.0 + x * x * (1.5 * x - 2.5)
    } else if x < 2.0 {
        2.0 + x * (-4.0 + x * (2.5 - 0.5 * x))
    } else {
        0.0
    }
}

/// One axis of a resize: how many samples come in and go out.
#[derive(Clone, Copy)]
struct Kernel {
    in_len: u32,
    out_len: u32,
    scale: f64,
}

impl Kernel {
    fn new(in_len: u32, out_len: u32) -> Self {
        Self { in_len, out_len, scale: f64::from(in_len) / f64::from(out_len) }
    }

    fn grows(self) -> bool {
        self.scale < 1.0
    }

    /// Where output sample `out` sits on the input axis, and the first and last input samples its taps read before they are
    /// folded onto the edge samples.
    fn taps(self, out: u32) -> (f64, i64, i64) {
        let center = (f64::from(out) + 0.5) * self.scale - 0.5;
        if self.grows() {
            let base = center.floor() as i64;
            return (center, base - 1, base + 2);
        }
        let support = 3.0 * self.scale;
        (center, (center - support).ceil() as i64, (center + support).floor() as i64)
    }

    /// The most input samples the weights of one output sample cover.
    fn span(self) -> usize {
        let last = i64::from(self.in_len) - 1;
        (0..self.out_len)
            .map(|out| {
                let (_, first, end) = self.taps(out);
                (end.clamp(0, last) - first.clamp(0, last) + 1) as usize
            })
            .max()
            .unwrap_or(0)
    }

    /// The weights of output sample `out` into `weights` (normalised for Lanczos3), one for each input sample from the one
    /// answered; a tap past an edge reads the edge sample, so its weight is added to that sample's.
    fn weights(self, out: u32, weights: &mut Vec<f32>) -> usize {
        let last = i64::from(self.in_len) - 1;
        let (center, first, end) = self.taps(out);
        let start = first.clamp(0, last);
        weights.clear();
        weights.resize((end.clamp(0, last) - start + 1) as usize, 0.0);
        let mut sum = 0.0;
        for k in first..=end {
            let weight = if self.grows() { catmull_rom(k as f64 - center) } else { lanczos3((k as f64 - center) / self.scale) };
            weights[(k.clamp(0, last) - start) as usize] += weight as f32;
            sum += weight;
        }
        if !self.grows() {
            let sum = sum as f32;
            for weight in weights.iter_mut() {
                *weight /= sum;
            }
        }
        start as usize
    }
}

/// The weights of every output sample of the axis resampled second, [`Kernel::span`] of them to a sample.
struct Table {
    span: usize,
    starts: Vec<(usize, usize)>,
    weights: Vec<f32>,
}

impl Table {
    fn new(kernel: Kernel) -> Self {
        let (span, out_len) = (kernel.span(), kernel.out_len as usize);
        let mut starts = Vec::with_capacity(out_len);
        let mut weights = vec![0f32; out_len * span];
        let mut one = Vec::with_capacity(span);
        for out in 0..kernel.out_len {
            let start = kernel.weights(out, &mut one);
            weights[out as usize * span..][..one.len()].copy_from_slice(&one);
            starts.push((start, one.len()));
        }
        Self { span, starts, weights }
    }

    /// What [`Table::new`] allocates for `kernel`.
    fn bytes(kernel: Kernel) -> u64 {
        let span = kernel.span() as u64;
        u64::from(kernel.out_len) * (std::mem::size_of::<(usize, usize)>() as u64 + 4 * span) + 4 * span
    }

    fn of(&self, out: usize) -> (usize, &[f32]) {
        let (start, len) = self.starts[out];
        (start, &self.weights[out * self.span..][..len])
    }
}

/// Whether the x axis is resampled first: when it shrinks the picture at least as much as the y axis does.
fn across_first(width: u32, height: u32, out_width: u32, out_height: u32) -> bool {
    u64::from(out_width) * u64::from(height) <= u64::from(width) * u64::from(out_height)
}

/// Fits `raster` inside `box_width` x `box_height` keeping the aspect ratio. A result of the size the picture already
/// has is the picture itself.
pub fn fit_inside(raster: &Raster, box_width: u32, box_height: u32, without_enlargement: bool) -> Raster {
    fit_inside_view(raster, box_width, box_height, without_enlargement).into_owned()
}

pub(crate) fn fit_inside_view(raster: &Raster, box_width: u32, box_height: u32, without_enlargement: bool) -> Cow<'_, Raster> {
    let (out_w, out_h) = output_size(raster.width, raster.height, box_width, box_height, without_enlargement);
    if (out_w, out_h) == (raster.width, raster.height) {
        return Cow::Borrowed(raster);
    }
    Cow::Owned(resample(raster, out_w, out_h))
}

/// [`fit_inside`] of a picture that is not needed afterwards: it is let go as soon as the result is made.
pub(crate) fn fit_inside_owned(raster: Raster, box_width: u32, box_height: u32, without_enlargement: bool) -> Raster {
    let (out_w, out_h) = output_size(raster.width, raster.height, box_width, box_height, without_enlargement);
    if (out_w, out_h) == (raster.width, raster.height) {
        return raster;
    }
    resample(&raster, out_w, out_h)
}

/// What fitting a `width` x `height` picture of `channels` inside the box allocates beside the picture: the result, the line
/// of floats one output column or row is made from, the weights of the axis resampled second and of one output sample of the
/// other. Nothing when the picture keeps its size.
pub(crate) fn fit_bytes(width: u32, height: u32, channels: u64, box_width: u32, box_height: u32, without_enlargement: bool) -> u64 {
    let (out_w, out_h) = output_size(width, height, box_width, box_height, without_enlargement);
    if (out_w, out_h) == (width, height) {
        return 0;
    }
    let (x, y) = (Kernel::new(width, out_w), Kernel::new(height, out_h));
    let (first, second) = if across_first(width, height, out_w, out_h) { (x, y) } else { (y, x) };
    let line = u64::from(second.in_len) * channels * 4;
    u64::from(out_w) * u64::from(out_h) * channels + line + Table::bytes(second) + 4 * first.span() as u64
}

/// The separable resample of `raster` to `out_w` x `out_h`, streamed: for each output sample of the axis resampled first, the
/// line across the other axis is made in floats and resampled into the result, so no picture of floats is ever held.
fn resample(raster: &Raster, out_w: u32, out_h: u32) -> Raster {
    let channels = raster.channels();
    let (x, y) = (Kernel::new(raster.width, out_w), Kernel::new(raster.height, out_h));
    let (width, height) = (out_w as usize, out_h as usize);
    let mut data = vec![0u8; width * height * channels];
    let across = across_first(raster.width, raster.height, out_w, out_h);
    let (first, second) = if across { (x, y) } else { (y, x) };
    let table = Table::new(second);
    let mut weights = Vec::with_capacity(first.span());
    let mut line = vec![0f32; second.in_len as usize * channels];
    for outer in 0..first.out_len {
        let start = first.weights(outer, &mut weights);
        first_axis_line(raster, across, start, &weights, &mut line);
        for inner in 0..second.out_len as usize {
            let (start, taps) = table.of(inner);
            let mut acc = [0f32; 4];
            for (k, &weight) in taps.iter().enumerate() {
                let at = (start + k) * channels;
                for c in 0..channels {
                    acc[c] += weight * line[at + c];
                }
            }
            let (column, row) = if across { (outer as usize, inner) } else { (inner, outer as usize) };
            let at = (row * width + column) * channels;
            store(&acc[..channels], &mut data[at..at + channels], raster.has_alpha);
        }
    }
    Raster { width: out_w, height: out_h, has_alpha: raster.has_alpha, data }
}

/// The line of floats one output sample of the axis resampled first is made from, the input samples from `start` weighted by
/// `weights`: with `across`, output column `outer` with every input row resampled across into it, else output row `outer` with
/// every input column resampled down into it.
fn first_axis_line(raster: &Raster, across: bool, start: usize, weights: &[f32], line: &mut [f32]) {
    let channels = raster.channels();
    let (w_in, h_in) = (raster.width as usize, raster.height as usize);
    let mut px = [0f32; 4];
    if across {
        for row in 0..h_in {
            let mut acc = [0f32; 4];
            for (k, &weight) in weights.iter().enumerate() {
                load(raster, row * w_in + start + k, &mut px);
                for c in 0..channels {
                    acc[c] += weight * px[c];
                }
            }
            line[row * channels..(row + 1) * channels].copy_from_slice(&acc[..channels]);
        }
        return;
    }
    line.fill(0.0);
    for (k, &weight) in weights.iter().enumerate() {
        let base = (start + k) * w_in;
        for column in 0..w_in {
            load(raster, base + column, &mut px);
            for c in 0..channels {
                line[column * channels + c] += weight * px[c];
            }
        }
    }
}

/// Pixel `index` of `raster` as floats into `px`, its colour premultiplied by its alpha where it has one.
fn load(raster: &Raster, index: usize, px: &mut [f32; 4]) {
    let channels = raster.channels();
    let at = index * channels;
    if raster.has_alpha {
        let alpha = f32::from(raster.data[at + 3]) / 255.0;
        for (c, slot) in px.iter_mut().take(3).enumerate() {
            *slot = f32::from(raster.data[at + c]) * alpha;
        }
        px[3] = f32::from(raster.data[at + 3]);
    } else {
        for (c, slot) in px.iter_mut().take(channels).enumerate() {
            *slot = f32::from(raster.data[at + c]);
        }
    }
}

fn to_byte(value: f32) -> u8 {
    (value + 0.5).clamp(0.0, 255.0) as u8
}

/// One pixel of floats to bytes, unpremultiplying colour where there is an alpha channel.
fn store(pixel: &[f32], bytes: &mut [u8], premultiplied: bool) {
    if !premultiplied {
        for (byte, &value) in bytes.iter_mut().zip(pixel) {
            *byte = to_byte(value);
        }
        return;
    }
    let alpha = pixel[3];
    if alpha > 0.0 {
        let gain = 255.0 / alpha;
        bytes.copy_from_slice(&[to_byte(pixel[0] * gain), to_byte(pixel[1] * gain), to_byte(pixel[2] * gain), to_byte(alpha)]);
    } else {
        bytes.fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(width: u32, height: u32, rgba: Option<[u8; 4]>, rgb: [u8; 3]) -> Raster {
        let mut data = Vec::new();
        for _ in 0..width * height {
            data.extend_from_slice(&rgb);
            if let Some(rgba) = rgba {
                data.push(rgba[3]);
            }
        }
        Raster { width, height, has_alpha: rgba.is_some(), data }
    }

    #[test]
    fn the_output_size_is_one_scale_for_both_axes_rounded() {
        assert_eq!(output_size(1920, 1080, 1456, 831, true), (1456, 819));
        assert_eq!(output_size(100, 500, 200, 300, true), (60, 300));
        assert_eq!(output_size(4000, 100, 1568, 39, true), (1560, 39));
        assert_eq!(output_size(1, 1, 200, 200, false), (200, 200));
        assert_eq!(output_size(1, 1000, 2, 1568, false), (2, 1568));
    }

    #[test]
    fn without_enlargement_a_picture_inside_the_box_keeps_its_size() {
        assert_eq!(output_size(100, 50, 400, 400, true), (100, 50));
        assert_eq!(output_size(100, 50, 400, 400, false), (400, 200));
        // One side over the box shrinks the whole picture.
        assert_eq!(output_size(500, 50, 400, 400, true), (400, 40));
    }

    #[test]
    fn a_size_that_does_not_change_is_the_picture_itself() {
        let raster = flat(7, 5, None, [1, 2, 3]);
        assert_eq!(fit_inside(&raster, 7, 5, true), raster);
        assert_eq!(fit_inside(&raster, 70, 50, true), raster);
    }

    #[test]
    fn a_flat_picture_stays_flat_at_any_size() {
        let raster = flat(37, 23, None, [200, 100, 50]);
        for (w, h) in [(10, 6), (74, 46), (37, 5), (1, 1)] {
            let out = fit_inside(&raster, w, h, false);
            assert!(out.data.chunks_exact(3).all(|p| p == [200, 100, 50]), "{w}x{h}");
        }
    }

    #[test]
    fn halving_a_checkerboard_gives_its_mean() {
        let mut data = Vec::new();
        for y in 0..16u32 {
            for x in 0..16u32 {
                let v = if (x + y) % 2 == 0 { 0 } else { 255 };
                data.extend_from_slice(&[v, v, v]);
            }
        }
        let out = fit_inside(&Raster { width: 16, height: 16, has_alpha: false, data }, 8, 8, true);
        assert_eq!((out.width, out.height), (8, 8));
        // Away from the edges, where the filter reads replicated samples.
        for y in 3..5usize {
            for x in 3..5usize {
                let at = (y * 8 + x) * 3;
                assert!((120..=135).contains(&out.data[at]), "{x},{y}: {:?}", &out.data[at..at + 3]);
            }
        }
    }

    #[test]
    fn a_gradient_keeps_its_ends_and_order() {
        let mut data = Vec::new();
        for _y in 0..4 {
            for x in 0..64u32 {
                let v = (x * 4) as u8;
                data.extend_from_slice(&[v, v, v]);
            }
        }
        let out = fit_inside(&Raster { width: 64, height: 4, has_alpha: false, data }, 16, 1, true);
        assert_eq!((out.width, out.height), (16, 1));
        let reds: Vec<u8> = out.data.chunks_exact(3).map(|p| p[0]).collect();
        assert!(reds.windows(2).all(|pair| pair[1] + 3 >= pair[0]), "{reds:?}");
        assert!(reds[0] < 30 && reds[15] > 225, "{reds:?}");
    }

    #[test]
    fn colour_is_averaged_with_its_alpha_so_a_transparent_pixel_adds_none() {
        // Left half opaque red, right half fully transparent: the single output pixel is half-transparent red.
        let mut data = Vec::new();
        for x in 0..2 {
            data.extend_from_slice(if x == 0 { &[255, 0, 0, 255] } else { &[0, 255, 0, 0] });
        }
        let out = fit_inside(&Raster { width: 2, height: 1, has_alpha: true, data }, 1, 1, true);
        assert_eq!((out.width, out.height, out.has_alpha), (1, 1, true));
        assert!((120..=135).contains(&out.data[3]), "{:?}", out.data);
        assert!(out.data[0] >= 250 && out.data[1] <= 5, "{:?}", out.data);
    }

    #[test]
    fn enlarging_a_flat_pixel_fills_the_box() {
        let out = fit_inside(&flat(1, 1, Some([0, 0, 0, 255]), [10, 20, 30]), 200, 200, false);
        assert_eq!((out.width, out.height), (200, 200));
        assert!(out.data.chunks_exact(4).all(|p| p == [10, 20, 30, 255]));
    }
}
