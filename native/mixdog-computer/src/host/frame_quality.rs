//! Whether a captured frame is usable: empty, mismatched or flat near-black or
//! near-white (observation/frame-quality.ts, shared/common.ts:33-42).

const SAMPLE_LIMIT: usize = 4096;
const CHROME_MARGIN: usize = 8;
const NEAR_BLACK: u8 = 4;
const NEAR_WHITE: u8 = 251;
const UNUSABLE_RATIO: f64 = 0.995;

/// Why a frame carries no usable pixels: a code the plan matches and its text.
#[derive(Debug, PartialEq)]
pub struct Issue {
    pub reason: &'static str,
    pub message: &'static str,
}

impl Issue {
    /// The refusal a capture failure carries (`reason: message`).
    pub fn text(&self) -> String {
        format!("{}: {}", self.reason, self.message)
    }
}

fn issue(reason: &'static str, message: &'static str) -> Option<Issue> {
    Some(Issue { reason, message })
}

/// The window's content area inside the frame, in frame pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

fn frame_region(pixels: &[u8], (width, height): (usize, usize), expected: (i32, i32), content: Option<Region>) -> Result<Region, Issue> {
    if width == 0 || height == 0 || pixels.is_empty() {
        return Err(Issue { reason: "empty_frame", message: "capture returned an empty pixel frame" });
    }
    let expected_ratio = f64::from(expected.0) / f64::from(expected.1.max(1));
    let actual_ratio = width as f64 / height as f64;
    let aspect_error = (actual_ratio - expected_ratio).abs() / expected_ratio.max(0.0001);
    if !aspect_error.is_finite() || aspect_error > 0.05 {
        return Err(Issue { reason: "coordinate_mismatch", message: "capture dimensions do not match the target coordinate space" });
    }
    if pixels.len() / 4 == 0 {
        return Err(Issue { reason: "empty_frame", message: "capture returned no readable pixel data" });
    }
    let region = content.unwrap_or(Region { x: 0, y: 0, width: width as i32, height: height as i32 });
    let fits = region.x >= 0
        && region.y >= 0
        && region.width > 0
        && region.height > 0
        && i64::from(region.x) + i64::from(region.width) <= width as i64
        && i64::from(region.y) + i64::from(region.height) <= height as i64;
    if !fits {
        return Err(Issue { reason: "coordinate_mismatch", message: "window client bounds do not fit the captured surface" });
    }
    Ok(region)
}

fn sample_extremes(pixels: &[u8], width: usize, region: Region) -> (usize, usize, usize) {
    let (rx, ry) = (region.x as usize, region.y as usize);
    let (rw, rh) = (region.width as usize, region.height as usize);
    let margin = CHROME_MARGIN.min(rw.min(rh) / 8);
    let interior_width = rw.saturating_sub(margin * 2).max(1);
    let interior_height = rh.saturating_sub(margin * 2).max(1);
    let interior = interior_width * interior_height;
    let stride = (interior / SAMPLE_LIMIT).max(1);
    let (mut sampled, mut black, mut white) = (0usize, 0usize, 0usize);
    for pixel in (0..interior).step_by(stride) {
        let offset = ((ry + margin + pixel / interior_width) * width + rx + margin + pixel % interior_width) * 4;
        let channel = |at: usize| pixels.get(offset + at).copied().unwrap_or(0);
        let (blue, green, red) = (channel(0), channel(1), channel(2));
        sampled += 1;
        if red <= NEAR_BLACK && green <= NEAR_BLACK && blue <= NEAR_BLACK {
            black += 1;
        }
        if red >= NEAR_WHITE && green >= NEAR_WHITE && blue >= NEAR_WHITE {
            white += 1;
        }
    }
    (sampled, black, white)
}

/// Judges `pixels` (four bytes each; the colour channels are tested alike, so
/// their order does not matter) of a `width` x `height` frame against the
/// `expected` size of its target, sampling the interior of `content` (the whole
/// frame when None) so a window's border cannot make an empty frame look
/// usable (frameQualityIssue).
pub fn frame_quality_issue(pixels: &[u8], (width, height): (usize, usize), expected: (i32, i32), content: Option<Region>) -> Option<Issue> {
    let region = match frame_region(pixels, (width, height), expected, content) {
        Ok(region) => region,
        Err(found) => return Some(found),
    };
    let (sampled, black, white) = sample_extremes(pixels, width, region);
    let ratio = |count: usize| count as f64 / sampled.max(1) as f64;
    if ratio(black) >= UNUSABLE_RATIO {
        return issue("blank_black_frame", "capture is effectively all black; no coordinate frame was issued");
    }
    if ratio(white) >= UNUSABLE_RATIO {
        return issue("blank_white_frame", "capture is effectively all white; no coordinate frame was issued");
    }
    None
}

/// The judgment of a PNG frame: one that cannot be read is empty.
pub fn png_quality_issue(png: &[u8], expected: (i32, i32), content: Option<Region>) -> Option<Issue> {
    match decode_png(png) {
        Some((pixels, size)) => frame_quality_issue(&pixels, size, expected, content),
        None => issue("empty_frame", "capture returned no readable pixel data"),
    }
}

/// 8-bit RGBA pixels and the size of a PNG; Windows frames are always that.
#[cfg(windows)]
pub(super) fn decode_png(png: &[u8]) -> Option<(Vec<u8>, (usize, usize))> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut pixels).ok()?;
    let rgba = frame.color_type == png::ColorType::Rgba && frame.bit_depth == png::BitDepth::Eight;
    rgba.then(|| {
        pixels.truncate(frame.buffer_size());
        (pixels, (frame.width as usize, frame.height as usize))
    })
}

/// Only Windows produces window surfaces through this plan.
#[cfg(not(windows))]
pub(super) fn decode_png(_png: &[u8]) -> Option<(Vec<u8>, (usize, usize))> {
    None
}
