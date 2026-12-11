//! Studio's edits of a finished picture: its background cut out, an upscale, a change described in words
//! to the whole of it or to one area painted on it, or its frame widened. Each image model offers the
//! edits its controls allow, on every lane: Dreamina cuts out and upscales with its own reworks; elsewhere
//! an edit is a generation from the picture with an instruction of its own, and a changed area or a
//! widened frame is laid back over the original so nothing else in it changes.

use std::io::Cursor;

use base64::Engine as _;
use image::imageops::{self, FilterType};
use image::{DynamicImage, GrayImage, ImageFormat, Luma, RgbImage, Rgba, RgbaImage};
use serde_json::{Map, Value, json};

use super::dreamina::{self, DREAMINA_LANE, EDIT_CUTOUT, EDIT_UPSCALE};
use super::jobs::{MediaFailure, MediaOutput};

const CUTOUT_PROMPT: &str =
    "Remove the background of this image completely. Keep the main subject exactly as it is, with clean edges, on a fully transparent background.";
const UPSCALE_PROMPT: &str = "Recreate this exact image at a higher resolution. Keep the composition, subjects, colors, text and every detail the same; only render it sharper, with finer detail.";

/// The tint an area is shown to the model in, half over the picture.
const HIGHLIGHT: [u8; 3] = [255, 0, 255];
/// Unmistakable mask color for added expand borders so image-to-image models replace them instead of keeping a gray matte.
const BORDER: Rgba<u8> = Rgba([HIGHLIGHT[0], HIGHLIGHT[1], HIGHLIGHT[2], 255]);
/// Largest canvas edge an expansion builds, matching the highest 4K image output providers accept.
const MAX_EXPAND_EDGE: u32 = 4096;
/// Studio's refusal when an area edit arrives with no painted pixels.
pub const STUDIO_EMPTY_MASK_ERROR: &str = "Paint the area to change first.";
/// Agent-facing refusal when an area edit's mask image has no opaque pixels.
pub const AGENT_EMPTY_MASK_ERROR: &str = "The area edit mask has no opaque pixels; mark the area to change with opaque pixels (alpha > 0) in the mask image.";
/// Doubt reported on a kept expand result when an added border edge still looks mostly like the magenta marker.
pub const EXPAND_MARKER_WARNING: &str = "The expanded border may still contain unfilled magenta marker pixels.";
/// Warning recorded on a restart-recovered area edit when its original picture or mask could not be read to re-apply the mask.
pub const RECOVERY_AREA_UNBLENDED_WARNING: &str =
    "This area edit finished after a restart, but its original picture or mask could not be read, so the raw model output was saved without masking.";
/// Warning recorded on a restart-recovered expand edit when its original picture could not be read to re-blend the frame.
pub const RECOVERY_EXPAND_UNBLENDED_WARNING: &str =
    "This expand edit finished after a restart, but its original picture could not be read, so the raw model output was saved without re-blending.";

/// Rewrites Studio-specific edit refusals so the agent `media` tool explains what is wrong with its input.
pub fn for_agent(mut failure: MediaFailure) -> MediaFailure {
    if failure.code.as_deref() == Some("MEDIA_EDIT_INVALID") && failure.message == STUDIO_EMPTY_MASK_ERROR {
        failure.message = AGENT_EMPTY_MASK_ERROR.to_owned();
    }
    failure
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditId {
    Cutout,
    Upscale,
    Area,
    /// A change in words to the whole picture.
    Retouch,
    Expand,
}

impl EditId {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "cutout" => Some(Self::Cutout),
            "upscale" => Some(Self::Upscale),
            "area" => Some(Self::Area),
            "retouch" => Some(Self::Retouch),
            "expand" => Some(Self::Expand),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Cutout => "cutout",
            Self::Upscale => "upscale",
            Self::Area => "area",
            Self::Retouch => "retouch",
            Self::Expand => "expand",
        }
    }
}

/// One edit as a start request names it:
/// `edit: { id, assetId, resolution?, mode?, detail?, upscaleModel?, ratio?, instruction?, mask? }`.
#[derive(Debug, Clone)]
pub struct EditRequest {
    pub id: EditId,
    /// The studio picture the edit works on.
    pub asset_id: String,
    /// The size an upscale reaches.
    pub resolution: String,
    /// A Dreamina upscale's kind (`normal`, which keeps the size, or `pro`), its detail strength and the
    /// upscale model it names instead of one: empty for the rework's own choice.
    pub mode: String,
    pub detail: String,
    pub upscale_model: String,
    /// The aspect ratio a widened frame takes.
    pub ratio: String,
    /// What changes in the area.
    pub instruction: String,
    /// The area as drawn: a picture, at any size, whose opaque pixels are the area.
    pub mask: Vec<u8>,
}

fn invalid(message: &str) -> MediaFailure {
    MediaFailure::new(message, "MEDIA_EDIT_INVALID")
}

fn failed(message: &str) -> MediaFailure {
    MediaFailure::new(message, "MEDIA_EDIT_FAILED")
}

impl EditRequest {
    /// The request's `edit`, when it names one; a malformed one is an error, never ignored.
    pub fn from_json(value: Option<&Value>) -> Result<Option<Self>, MediaFailure> {
        let Some(value) = value.filter(|value| !value.is_null()) else { return Ok(None) };
        let mask = value.get("mask").and_then(Value::as_str).map(mixdog_js::js_trim).and_then(decode_base64);
        Self::from_persisted(value, mask).map(Some)
    }

    /// Reconstructs an edit request from saved edit metadata and an optional raw mask image (for restart recovery).
    pub fn from_persisted(value: &Value, mask: Option<Vec<u8>>) -> Result<Self, MediaFailure> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(|text| mixdog_js::js_trim(text).to_owned()).unwrap_or_default();
        let id = EditId::parse(&text("id")).ok_or_else(|| invalid("The edit is not one Studio knows."))?;
        let asset_id = text("assetId");
        if asset_id.is_empty() {
            return Err(invalid("The edit names no picture."));
        }
        let detail = match value.get("detail") {
            Some(Value::Number(number)) => number.to_string(),
            _ => text("detail"),
        };
        let edit = Self {
            id,
            asset_id,
            resolution: text("resolution"),
            mode: text("mode"),
            detail,
            upscale_model: text("upscaleModel"),
            ratio: text("ratio"),
            instruction: text("instruction"),
            mask: Vec::new(),
        };
        match id {
            EditId::Upscale if edit.resolution.is_empty() && edit.mode != "normal" => Err(invalid("An upscale needs the size to reach.")),
            EditId::Expand if ratio_of(&edit.ratio).is_none() => Err(invalid("Widening needs an aspect ratio such as 16:9.")),
            EditId::Retouch if edit.instruction.is_empty() => Err(invalid("Say what to change in the picture.")),
            EditId::Area => {
                if edit.instruction.is_empty() {
                    return Err(invalid("Say what to change in the area."));
                }
                let mask = mask.filter(|bytes| !bytes.is_empty()).ok_or_else(|| invalid("The area's mask is not a picture."))?;
                Ok(Self { mask, ..edit })
            }
            _ => Ok(edit),
        }
    }

    /// What the saved result keeps of the edit that made it: all of it but the painted area.
    pub fn meta(&self) -> Value {
        let mut meta = json!({ "id": self.id.name(), "assetId": self.asset_id });
        for (key, value) in [
            ("resolution", &self.resolution),
            ("mode", &self.mode),
            ("detail", &self.detail),
            ("upscaleModel", &self.upscale_model),
            ("ratio", &self.ratio),
            ("instruction", &self.instruction),
        ] {
            if !value.is_empty() {
                meta[key] = json!(value);
            }
        }
        meta
    }
}

/// The bytes of base64 or of a base64 `data:` URL.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let payload = text.split_once(";base64,").map_or(text, |(_, data)| data);
    base64::engine::general_purpose::STANDARD.decode(payload.trim()).ok().filter(|bytes| !bytes.is_empty())
}

/// Width over height of a ratio such as `16:9`.
fn ratio_of(value: &str) -> Option<f64> {
    let (width, height) = value.split_once(':')?;
    let (width, height) = (width.trim().parse::<f64>().ok()?, height.trim().parse::<f64>().ok()?);
    (width > 0.0 && height > 0.0).then(|| width / height)
}

/// The width and height of a size such as `1536x1024`.
fn size_of(value: &str) -> Option<(f64, f64)> {
    let (width, height) = value.split_once('x')?;
    let (width, height) = (width.parse::<f64>().ok()?, height.parse::<f64>().ok()?);
    (width > 0.0 && height > 0.0).then_some((width, height))
}

/// Width over height of a size such as `1536x1024`.
fn size_ratio(value: &str) -> Option<f64> {
    size_of(value).map(|(width, height)| width / height)
}

fn values(controls: &Value, key: &str) -> Vec<String> {
    controls.get(key).and_then(Value::as_array).map(|values| values.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

/// A size of 2K or more (`2K`, `4k`): what an upscale reaches.
fn upscales(value: &str) -> bool {
    value.strip_suffix(['K', 'k']).and_then(|size| size.parse::<f64>().ok()).is_some_and(|size| size >= 2.0)
}

/// How many pictures a model takes: none where its controls say 0, the generator's five where they say nothing.
fn picture_room(controls: &Value) -> u64 {
    controls.get("maxReferences").and_then(Value::as_f64).map_or(5, |room| room.max(0.0) as u64)
}

/// The edits a model of `lane` offers by its effective controls: `{ cutout?: {}, upscale?: { resolutions, modes?,
/// detail?, models? }, area?: {}, retouch?: {}, expand?: { ratios } }`; a Dreamina upscale offers what the installed
/// CLI's upscale accepts.
pub fn offered(lane: &str, controls: &Value) -> Value {
    let mut edits = Map::new();
    let dreamina = lane == DREAMINA_LANE;
    let takes_picture = picture_room(controls) > 0;
    if dreamina || (takes_picture && values(controls, "background").iter().any(|value| value == "transparent")) {
        edits.insert("cutout".into(), json!({}));
    }
    if dreamina {
        if let Some(upscale) = dreamina::upscale_edit(controls) {
            edits.insert("upscale".into(), upscale);
        }
    } else if takes_picture {
        let resolutions: Vec<String> = values(controls, "resolution").into_iter().filter(|value| upscales(value)).collect();
        if !resolutions.is_empty() {
            edits.insert("upscale".into(), json!({ "resolutions": resolutions }));
        }
    }
    if takes_picture {
        edits.insert("area".into(), json!({}));
        edits.insert("retouch".into(), json!({}));
        let ratios: Vec<String> = values(controls, "aspectRatio").into_iter().filter(|ratio| ratio_of(ratio).is_some()).collect();
        if !ratios.is_empty() {
            edits.insert("expand".into(), json!({ "ratios": ratios }));
        }
    }
    Value::Object(edits)
}

/// Whether `offered` holds the edit as asked: an upscale's size (none for a `normal` one), kind, detail strength
/// and upscale model, and a widening's ratio, among its own.
pub fn offers(offered: &Value, edit: &EditRequest) -> bool {
    let entry = &offered[edit.id.name()];
    let holds = |key: &str, value: &str| entry[key].as_array().is_some_and(|values| values.iter().any(|v| v.as_str() == Some(value)));
    let detail_holds = || {
        let range = &entry["detail"];
        edit.detail.parse::<i64>().is_ok_and(|detail| {
            range.is_object() && range["min"].as_i64().is_none_or(|min| detail >= min) && range["max"].as_i64().is_none_or(|max| detail <= max)
        })
    };
    match edit.id {
        _ if entry.is_null() => false,
        EditId::Upscale => {
            let sized = if edit.mode == "normal" { edit.resolution.is_empty() } else { holds("resolutions", &edit.resolution) };
            sized
                && (edit.mode.is_empty() || holds("modes", &edit.mode))
                && (edit.detail.is_empty() || detail_holds())
                && (edit.upscale_model.is_empty() || holds("models", &edit.upscale_model))
        }
        EditId::Expand => holds("ratios", &edit.ratio),
        _ => true,
    }
}

/// The Dreamina rework that makes the edit on its own, with its options: its cutout and its upscale.
pub fn dreamina_rework(lane: &str, edit: &EditRequest) -> Option<(&'static str, Value)> {
    if lane != DREAMINA_LANE {
        return None;
    }
    match edit.id {
        EditId::Cutout => Some((EDIT_CUTOUT, json!({}))),
        EditId::Upscale => {
            let mut options = Map::new();
            for (key, value) in [("resolution", &edit.resolution), ("mode", &edit.mode), ("detail", &edit.detail), ("upscaleModel", &edit.upscale_model)] {
                if !value.is_empty() {
                    options.insert(key.into(), json!(value));
                }
            }
            Some((EDIT_UPSCALE, Value::Object(options)))
        }
        EditId::Area | EditId::Retouch | EditId::Expand => None,
    }
}

/// What an edit asks of the model, and how its result is finished.
pub struct Prepared {
    pub prompt: String,
    /// What the edit runs with: the frame nearest the picture's, and the edit's own setting.
    pub options: Value,
    /// The pictures the model is given, encoded.
    pub pictures: Vec<Vec<u8>>,
    pub finish: Finish,
}

/// How an edit's result becomes the saved picture.
pub enum Finish {
    /// As the model made it.
    Keep,
    /// The result shown over `base` by `weight` (0 keeps `base`, 255 shows the result), at `base`'s size.
    /// `expand_inner` is `Some((left, top, width, height))` for expand edits so leftover marker bands report a warning without discarding the result.
    Blend { base: RgbaImage, weight: GrayImage, expand_inner: Option<(u32, u32, u32, u32)> },
}

/// Prepares `edit` of `source` for a model with `controls` that takes `max_pictures` pictures.
/// Blocking: it decodes and encodes pictures.
pub fn prepare(edit: &EditRequest, controls: &Value, max_pictures: usize, source: &[u8]) -> Result<Prepared, MediaFailure> {
    let picture = image::load_from_memory(source).map_err(|_| invalid("The picture to edit could not be read."))?.to_rgba8();
    let (width, height) = picture.dimensions();
    let mut options = Map::new();
    let (prompt, pictures, finish) = match edit.id {
        EditId::Cutout => {
            options.insert("background".into(), json!("transparent"));
            cutout_frame(controls, (width, height), &mut options);
            (CUTOUT_PROMPT.to_owned(), vec![jpeg(&picture)?], Finish::Keep)
        }
        EditId::Upscale => {
            options.insert("resolution".into(), json!(edit.resolution));
            nearest_frame(controls, width as f64 / height as f64, &mut options);
            (UPSCALE_PROMPT.to_owned(), vec![jpeg(&picture)?], Finish::Keep)
        }
        EditId::Area => {
            let weight = area_weight(&edit.mask, width, height)?;
            if weight.pixels().all(|pixel| pixel[0] == 0) {
                return Err(invalid(STUDIO_EMPTY_MASK_ERROR));
            }
            let guide = highlighted(&picture, &weight);
            nearest_frame(controls, width as f64 / height as f64, &mut options);
            let (prompt, pictures) = if max_pictures >= 2 {
                (
                    format!(
                        "The first image is the picture to edit. The second is the same picture with the area to change highlighted in magenta. Change only that area: {}. Keep everything outside it exactly as in the first image, and do not draw the highlight.",
                        edit.instruction
                    ),
                    vec![jpeg(&picture)?, jpeg(&guide)?],
                )
            } else {
                (
                    format!(
                        "This picture has one area highlighted in magenta. Change only that area: {}. Keep everything else exactly as it is, and do not keep the highlight.",
                        edit.instruction
                    ),
                    vec![jpeg(&guide)?],
                )
            };
            (prompt, pictures, Finish::Blend { base: picture, weight, expand_inner: None })
        }
        EditId::Retouch => {
            nearest_frame(controls, width as f64 / height as f64, &mut options);
            let prompt = format!("Edit this picture: {}. Keep everything the change does not touch exactly as it is.", edit.instruction);
            (prompt, vec![jpeg(&picture)?], Finish::Keep)
        }
        EditId::Expand => {
            let target = ratio_of(&edit.ratio).ok_or_else(|| invalid("Widening needs an aspect ratio such as 16:9."))?;
            let (raw_width, raw_height) =
                if target > width as f64 / height as f64 { ((height as f64) * target, height as f64) } else { (width as f64, (width as f64) / target) };
            if !raw_width.is_finite() || !raw_height.is_finite() {
                return Err(invalid("Widening needs an aspect ratio such as 16:9."));
            }
            let longest = raw_width.max(raw_height);
            let scale = if longest > f64::from(MAX_EXPAND_EDGE) { f64::from(MAX_EXPAND_EDGE) / longest } else { 1.0 };
            let frame_width = (raw_width * scale).round().clamp(1.0, f64::from(MAX_EXPAND_EDGE)) as u32;
            let frame_height = (raw_height * scale).round().clamp(1.0, f64::from(MAX_EXPAND_EDGE)) as u32;
            let inner_width = ((width as f64) * scale).round().clamp(1.0, f64::from(frame_width)) as u32;
            let inner_height = ((height as f64) * scale).round().clamp(1.0, f64::from(frame_height)) as u32;
            if (frame_width, frame_height) == (inner_width, inner_height) {
                return Err(invalid("The picture already has that shape."));
            }
            let inner = if (inner_width, inner_height) == (width, height) {
                picture
            } else {
                imageops::resize(&picture, inner_width, inner_height, FilterType::Lanczos3)
            };
            let (left, top) = ((frame_width - inner_width) / 2, (frame_height - inner_height) / 2);
            let mut sent = RgbaImage::from_pixel(frame_width, frame_height, BORDER);
            imageops::overlay(&mut sent, &inner, i64::from(left), i64::from(top));
            let mut base = RgbaImage::from_pixel(frame_width, frame_height, Rgba([0, 0, 0, 0]));
            imageops::replace(&mut base, &inner, i64::from(left), i64::from(top));
            let weight = border_weight((frame_width, frame_height), (left, top, inner_width, inner_height));
            options.insert("aspectRatio".into(), json!(edit.ratio));
            (expand_prompt(left, top), vec![jpeg(&sent)?], Finish::Blend { base, weight, expand_inner: Some((left, top, inner_width, inner_height)) })
        }
    };
    Ok(Prepared { prompt, options: Value::Object(options), pictures, finish })
}

fn expand_prompt(left: u32, top: u32) -> String {
    let sides = match (left > 0, top > 0) {
        (true, false) => "on the left and right",
        (false, true) => "on the top and bottom",
        _ => "around the edges",
    };
    format!(
        "Outpaint this picture to fill the entire frame. Completely replace the solid bright magenta borders {sides} by seamlessly extending the scene outward to the edges, matching its style, colors, lighting, and perspective. Keep the central picture unchanged and leave no magenta, border, or seam."
    )
}

/// Asks for the frame nearest a picture `shape` wide over high: the model's nearest aspect ratio, or its nearest fixed size.
fn nearest_frame(controls: &Value, shape: f64, options: &mut Map<String, Value>) {
    let nearest = |candidates: Vec<(String, f64)>| {
        candidates.into_iter().min_by(|a, b| (a.1.ln() - shape.ln()).abs().total_cmp(&(b.1.ln() - shape.ln()).abs())).map(|(value, _)| value)
    };
    if let Some(ratio) = nearest(values(controls, "aspectRatio").into_iter().filter_map(|value| ratio_of(&value).map(|ratio| (value, ratio))).collect()) {
        options.insert("aspectRatio".into(), json!(ratio));
    } else if let Some(size) = nearest(values(controls, "size").into_iter().filter_map(|value| size_ratio(&value).map(|ratio| (value, ratio))).collect()) {
        options.insert("size".into(), json!(size));
    }
}

/// A cutout's frame: the shape [`nearest_frame`] picks, at the smallest output size whose longer side is not shorter
/// than the `width` by `height` picture's, else the largest. A fixed size (`1536x1024`) is that many pixels, chosen
/// among the sizes of the picked shape. A resolution (`2K`, or `512` pixels) is defined by area, about as many pixels
/// as a square K × 1024 on a side, so at ratio r its longer side is that side × √max(r, 1/r).
fn cutout_frame(controls: &Value, (width, height): (u32, u32), options: &mut Map<String, Value>) {
    let shape = f64::from(width) / f64::from(height);
    let longer = f64::from(width.max(height));
    nearest_frame(controls, shape, options);
    let covering = |candidates: Vec<(String, f64)>| {
        let enough = candidates.iter().filter(|(_, side)| *side >= longer).min_by(|a, b| a.1.total_cmp(&b.1));
        enough.or_else(|| candidates.iter().max_by(|a, b| a.1.total_cmp(&b.1))).map(|(value, _)| value.clone())
    };
    if let Some((picked_width, picked_height)) = options.get("size").and_then(Value::as_str).and_then(size_of) {
        let sizes = values(controls, "size")
            .into_iter()
            .filter_map(|value| size_of(&value).filter(|(w, h)| w * picked_height == h * picked_width).map(|(w, h)| (value, w.max(h))))
            .collect();
        if let Some(size) = covering(sizes) {
            options.insert("size".into(), json!(size));
        }
    }
    let ratio = options.get("aspectRatio").and_then(Value::as_str).and_then(ratio_of).unwrap_or(shape);
    let stretch = ratio.max(ratio.recip()).sqrt();
    let resolutions = values(controls, "resolution").into_iter().filter_map(|value| square_side(&value).map(|side| (value, side * stretch))).collect();
    if let Some(resolution) = covering(resolutions) {
        options.insert("resolution".into(), json!(resolution));
    }
}

/// The side of the square a resolution holds as many pixels as (`2K` → 2048, `512` → 512); `None` for `auto`.
fn square_side(value: &str) -> Option<f64> {
    let side = match value.strip_suffix(['K', 'k']) {
        Some(thousands) => thousands.parse::<f64>().ok()? * 1024.0,
        None => value.parse::<f64>().ok()?,
    };
    (side > 0.0 && side.is_finite()).then_some(side)
}

/// The soft edge an area fades over: a 256th of the picture's shorter side, a pixel at least.
fn feather(width: u32, height: u32) -> f32 {
    (width.min(height) as f32 / 256.0).max(1.0)
}

/// The drawn area at the picture's size, softened inward so unpainted pixels stay at zero weight.
fn area_weight(mask: &[u8], width: u32, height: u32) -> Result<GrayImage, MediaFailure> {
    let drawn = image::load_from_memory(mask).map_err(|_| invalid("The area's mask is not a picture."))?.to_rgba8();
    let opaque = GrayImage::from_fn(drawn.width(), drawn.height(), |x, y| Luma([drawn.get_pixel(x, y)[3]]));
    let (fitted, coverage) = if drawn.dimensions() == (width, height) {
        (opaque.clone(), opaque)
    } else {
        (imageops::resize(&opaque, width, height, FilterType::Triangle), imageops::resize(&opaque, width, height, FilterType::Nearest))
    };
    let blurred = imageops::blur(&fitted, feather(width, height));
    Ok(GrayImage::from_fn(width, height, |x, y| {
        let cov = u16::from(coverage.get_pixel(x, y)[0]);
        if cov == 0 {
            Luma([0])
        } else {
            let soft = u16::from(blurred.get_pixel(x, y)[0]);
            Luma([((soft * cov) / 255).max(1) as u8])
        }
    }))
}

/// Where a widened frame shows the model's picture: all of the new border, fading out over the
/// picture's edges on the sides the frame grew.
fn border_weight((width, height): (u32, u32), (left, top, inner_width, inner_height): (u32, u32, u32, u32)) -> GrayImage {
    let fade = feather(inner_width, inner_height) * 2.0;
    GrayImage::from_fn(width, height, |x, y| {
        let inside = x >= left && x < left + inner_width && y >= top && y < top + inner_height;
        if !inside {
            return Luma([255]);
        }
        let mut edge = f32::MAX;
        if left > 0 {
            edge = edge.min((x - left) as f32).min((left + inner_width - 1 - x) as f32);
        }
        if top > 0 {
            edge = edge.min((y - top) as f32).min((top + inner_height - 1 - y) as f32);
        }
        Luma([(255.0 * (1.0 - edge / fade)).clamp(0.0, 255.0) as u8])
    })
}

/// The picture with its area tinted, for the model to see where to work.
fn highlighted(picture: &RgbaImage, weight: &GrayImage) -> RgbaImage {
    let mut guide = picture.clone();
    for (x, y, pixel) in guide.enumerate_pixels_mut() {
        if weight.get_pixel(x, y)[0] >= 128 {
            for (channel, tint) in HIGHLIGHT.iter().enumerate() {
                pixel[channel] = ((u16::from(pixel[channel]) + u16::from(*tint)) / 2) as u8;
            }
        }
    }
    guide
}

/// A picture as the model is sent it: a JPEG at 92, any transparency laid on white.
fn jpeg(picture: &RgbaImage) -> Result<Vec<u8>, MediaFailure> {
    let flat = RgbImage::from_fn(picture.width(), picture.height(), |x, y| {
        let pixel = picture.get_pixel(x, y);
        let alpha = u16::from(pixel[3]);
        image::Rgb([0, 1, 2].map(|channel| ((u16::from(pixel[channel]) * alpha + 255 * (255 - alpha)) / 255) as u8))
    });
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 92)
        .encode_image(&flat)
        .map_err(|_| failed("The picture could not be prepared for the model."))?;
    Ok(bytes)
}

/// Whether a decoded output pixel still matches the bright-magenta expand border (`BORDER`),
/// allowing moderate diffusion/JPEG channel drift without matching ordinary pinks or purples.
fn is_marker_pixel(pixel: &Rgba<u8>) -> bool {
    let [r, g, b, a] = pixel.0;
    a >= 128 && r >= 200 && g <= 60 && b >= 200 && r.abs_diff(b) <= 45
}

/// True when an added band still holds a line along the frame's edge (a column of a side band, a row of a top or
/// bottom band) that is mostly the magenta marker, while the original picture's adjacent edge was not already mostly
/// that colour. Lines, not the band's share: a strip left on the outer edge is a small part of its band, and magenta
/// in the painted scene seldom runs the frame's full length.
fn leaves_expand_marker(made: &RgbaImage, base: &RgbaImage, (left, top, inner_width, inner_height): (u32, u32, u32, u32)) -> bool {
    let (width, height) = made.dimensions();
    let mostly_marker = |image: &RgbaImage, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>| {
        let total = xs.len() * ys.len();
        let marker = ys.flat_map(|y| xs.clone().map(move |x| (x, y))).filter(|&(x, y)| is_marker_pixel(image.get_pixel(x, y))).count();
        total > 0 && marker * 2 >= total
    };
    let right_start = left + inner_width;
    let bottom_start = top + inner_height;
    let edge_strip = (inner_width.min(inner_height) / 16).clamp(1, 8);
    let column = |x: u32| (x..x + 1, 0..height);
    let row = |y: u32| (0..width, y..y + 1);
    let bands = [
        ((0..left).map(column).collect::<Vec<_>>(), (left..(left + edge_strip).min(right_start), top..bottom_start)),
        ((right_start..width).map(column).collect(), (right_start.saturating_sub(edge_strip).max(left)..right_start, top..bottom_start)),
        ((0..top).map(row).collect(), (left..right_start, top..(top + edge_strip).min(bottom_start))),
        ((bottom_start..height).map(row).collect(), (left..right_start, bottom_start.saturating_sub(edge_strip).max(top)..bottom_start)),
    ];
    bands.into_iter().any(|(lines, (ex, ey))| lines.into_iter().any(|(xs, ys)| mostly_marker(made, xs, ys)) && !mostly_marker(base, ex, ey))
}

impl Finish {
    /// The saved picture of one result. Blocking: it decodes and encodes it.
    /// Never discards a paid expand result on the magenta colour heuristic: keeps it and records a warning.
    pub fn apply(&self, mut output: MediaOutput) -> Result<MediaOutput, MediaFailure> {
        let Self::Blend { base, weight, expand_inner } = self else { return Ok(output) };
        let made = image::load_from_memory(&output.bytes).map_err(|_| failed("The edited picture could not be read."))?.to_rgba8();
        let made = if made.dimensions() == base.dimensions() { made } else { imageops::resize(&made, base.width(), base.height(), FilterType::Lanczos3) };
        if let Some(inner) = *expand_inner
            && leaves_expand_marker(&made, base, inner)
        {
            output.meta.insert("warning".into(), json!(EXPAND_MARKER_WARNING));
        }
        let mut blended = base.clone();
        for (x, y, pixel) in blended.enumerate_pixels_mut() {
            let shown = weight.get_pixel(x, y)[0];
            if shown == 0 {
                continue;
            }
            let over = made.get_pixel(x, y);
            if shown == 255 {
                *pixel = *over;
                continue;
            }
            let w0 = u32::from(pixel[3]) * u32::from(255 - shown);
            let w1 = u32::from(over[3]) * u32::from(shown);
            let a_sum = w0 + w1;
            if let Some(a_sum) = std::num::NonZeroU32::new(a_sum) {
                for channel in 0..3 {
                    pixel[channel] = ((u32::from(pixel[channel]) * w0 + u32::from(over[channel]) * w1) / a_sum.get()) as u8;
                }
                pixel[3] = (a_sum.get() / 255) as u8;
            } else {
                *pixel = Rgba([0, 0, 0, 0]);
            }
        }
        let mut bytes = Vec::new();
        DynamicImage::ImageRgba8(blended)
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .map_err(|_| failed("The edited picture could not be saved."))?;
        Ok(MediaOutput { bytes, mime: "image/png".to_owned(), ..output })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(picture: &RgbaImage) -> Vec<u8> {
        let mut bytes = Vec::new();
        DynamicImage::ImageRgba8(picture.clone()).write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png).unwrap();
        bytes
    }

    fn solid(width: u32, height: u32, color: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(width, height, Rgba(color))
    }

    fn edit(id: EditId) -> EditRequest {
        EditRequest {
            id,
            asset_id: "a".into(),
            resolution: String::new(),
            mode: String::new(),
            detail: String::new(),
            upscale_model: String::new(),
            ratio: String::new(),
            instruction: String::new(),
            mask: Vec::new(),
        }
    }

    #[test]
    fn each_model_offers_the_edits_its_controls_allow() {
        let chatgpt = json!({ "size": ["auto", "1024x1024", "1536x1024"], "background": ["auto", "transparent", "opaque"], "maxReferences": 5 });
        assert_eq!(offered("openai-oauth", &chatgpt), json!({ "cutout": {}, "area": {}, "retouch": {} }));
        let gemini = json!({ "aspectRatio": ["auto", "1:1", "16:9"], "resolution": ["1K", "2K", "4K"], "maxReferences": 14 });
        assert_eq!(
            offered("gemini", &gemini),
            json!({ "upscale": { "resolutions": ["2K", "4K"] }, "area": {}, "retouch": {}, "expand": { "ratios": ["1:1", "16:9"] } })
        );
        let text_only = json!({ "aspectRatio": ["1:1"], "resolution": ["1K", "2K"], "background": ["transparent"], "maxReferences": 0 });
        assert_eq!(offered("openrouter", &text_only), json!({}), "no picture in, so no edits at all");
        let dreamina = json!({ "aspectRatio": ["1:1", "21:9"], "resolution": ["1K"], "maxReferences": 16, "reworks": [
            { "model": "edit:upscale", "resolution": ["2K", "4K", "8K"], "mode": ["normal", "pro"], "detail": { "min": 1, "max": 100, "default": 50 },
              "upscaleModel": ["image_upscale_paz"] },
            { "model": "edit:cutout" }
        ] });
        assert_eq!(
            offered(DREAMINA_LANE, &dreamina),
            json!({ "cutout": {}, "upscale": { "resolutions": ["2K", "4K", "8K"], "modes": ["normal", "pro"], "detail": { "min": 1, "max": 100, "default": 50 },
                "models": ["image_upscale_paz"] }, "area": {}, "retouch": {}, "expand": { "ratios": ["1:1", "21:9"] } })
        );
        let mut upscale = edit(EditId::Upscale);
        upscale.resolution = "8K".into();
        assert!(!offers(&offered("gemini", &gemini), &upscale), "a size the model does not make");
        assert!(!offers(&offered("gemini", &gemini), &edit(EditId::Cutout)));
        let on_dreamina = offered(DREAMINA_LANE, &dreamina);
        upscale.detail = "70".into();
        assert!(offers(&on_dreamina, &upscale));
        upscale.detail = "101".into();
        assert!(!offers(&on_dreamina, &upscale), "a detail strength above the CLI's range");
        upscale.detail.clear();
        upscale.upscale_model = "image_upscale_other".into();
        assert!(!offers(&on_dreamina, &upscale), "an upscale model the CLI does not name");
        assert!(!offers(&offered("gemini", &gemini), &EditRequest { upscale_model: "image_upscale_paz".into(), ..upscale.clone() }), "Gemini names none");
        let plain = EditRequest { mode: "normal".into(), ..edit(EditId::Upscale) };
        assert!(offers(&on_dreamina, &plain), "a plain upscale keeps its size");
        assert!(!offers(&on_dreamina, &EditRequest { resolution: "4K".into(), ..plain }), "a plain upscale takes no size");
        assert!(offers(&offered(DREAMINA_LANE, &json!({ "maxReferences": 16 })), &edit(EditId::Cutout)));
        assert!(offered(DREAMINA_LANE, &json!({ "maxReferences": 16 }))["upscale"].is_null(), "no upscale where the CLI names none");
    }

    #[test]
    fn a_cutout_asks_for_the_smallest_size_that_covers_the_picture() {
        let banana = json!({
            "aspectRatio": ["auto", "1:1", "16:9"],
            "resolution": ["auto", "1K", "2K", "4K"],
            "background": ["auto", "transparent", "opaque"],
            "maxReferences": 14
        });
        let chatgpt = crate::media::lanes::chatgpt_image_controls();
        let framed = |controls: &Value, width: u32, height: u32| {
            let mut options = Map::new();
            cutout_frame(controls, (width, height), &mut options);
            Value::Object(options)
        };
        assert_eq!(framed(&banana, 3840, 2160), json!({ "aspectRatio": "16:9", "resolution": "4K" }), "Google's 2K at 16:9 is 2720x1530");
        assert_eq!(framed(&banana, 2720, 1530), json!({ "aspectRatio": "16:9", "resolution": "2K" }), "Google's own 2K picture at 16:9");
        assert_eq!(framed(&banana, 2048, 2048), json!({ "aspectRatio": "1:1", "resolution": "2K" }));
        assert_eq!(framed(&banana, 8192, 8192), json!({ "aspectRatio": "1:1", "resolution": "4K" }), "the largest when none covers it");
        assert_eq!(framed(&chatgpt, 3840, 2160), json!({ "size": "3840x2160" }));
        assert_eq!(framed(&chatgpt, 2048, 2048), json!({ "size": "2048x2048" }));
        assert_eq!(framed(&chatgpt, 1000, 1000), json!({ "size": "1024x1024" }));
        assert!(offers(&offered("gemini", &banana), &edit(EditId::Cutout)));
        let prepared = prepare(&edit(EditId::Cutout), &banana, 14, &png(&solid(64, 64, [0, 128, 0, 255]))).unwrap();
        assert_eq!(prepared.options, json!({ "background": "transparent", "aspectRatio": "1:1", "resolution": "1K" }));
    }

    #[test]
    fn area_retouch_and_upscale_ask_for_no_size_beyond_the_users() {
        let banana = json!({ "aspectRatio": ["auto", "1:1", "16:9"], "resolution": ["auto", "1K", "2K", "4K"], "maxReferences": 14 });
        let source = png(&solid(64, 64, [0, 128, 0, 255]));
        let mut retouch = edit(EditId::Retouch);
        retouch.instruction = "make it warmer".into();
        assert_eq!(prepare(&retouch, &banana, 14, &source).unwrap().options, json!({ "aspectRatio": "1:1" }));
        let mut area = edit(EditId::Area);
        area.instruction = "make it blue".into();
        area.mask = png(&solid(64, 64, [255, 255, 255, 255]));
        assert_eq!(prepare(&area, &banana, 14, &source).unwrap().options, json!({ "aspectRatio": "1:1" }));
        let mut upscale = edit(EditId::Upscale);
        upscale.resolution = "4K".into();
        assert_eq!(prepare(&upscale, &banana, 14, &source).unwrap().options, json!({ "resolution": "4K", "aspectRatio": "1:1" }));
    }

    #[test]
    fn an_area_edit_changes_only_the_painted_area() {
        let source = solid(64, 64, [255, 0, 0, 255]);
        let mut mask = solid(64, 64, [0, 0, 0, 0]);
        for (x, _, pixel) in mask.enumerate_pixels_mut() {
            if x < 32 {
                *pixel = Rgba([255, 255, 255, 255]);
            }
        }
        let mut area = edit(EditId::Area);
        area.instruction = "make it blue".into();
        area.mask = png(&mask);
        let controls = json!({ "aspectRatio": ["1:1", "16:9"] });
        let prepared = prepare(&area, &controls, 4, &png(&source)).unwrap();
        assert_eq!(prepared.pictures.len(), 2, "the picture and its highlighted copy");
        assert!(prepared.prompt.contains("make it blue"));
        assert_eq!(prepared.options, json!({ "aspectRatio": "1:1" }));
        let made = MediaOutput::new(png(&solid(32, 32, [0, 0, 255, 255])), "image/png", None);
        let saved = image::load_from_memory(&prepared.finish.apply(made).unwrap().bytes).unwrap().to_rgba8();
        assert_eq!(saved.dimensions(), (64, 64));
        assert_eq!(saved.get_pixel(10, 30), &Rgba([0, 0, 255, 255]), "inside the area");
        for y in 0..64 {
            for x in 32..64 {
                assert_eq!(saved.get_pixel(x, y), &Rgba([255, 0, 0, 255]), "outside it at ({x}, {y}), boundary included");
            }
        }
        let mut empty = area;
        empty.mask = png(&solid(8, 8, [0, 0, 0, 0]));
        let err = prepare(&empty, &controls, 4, &png(&source)).err().unwrap();
        assert_eq!(err.code.as_deref(), Some("MEDIA_EDIT_INVALID"));
        assert_eq!(err.message, STUDIO_EMPTY_MASK_ERROR, "Studio keeps its own wording");
        let agent_err = for_agent(err);
        assert_eq!(agent_err.code.as_deref(), Some("MEDIA_EDIT_INVALID"));
        assert_eq!(agent_err.message, AGENT_EMPTY_MASK_ERROR);
    }

    #[test]
    fn expanding_a_large_portrait_caps_the_canvas_and_keeps_original_transparency() {
        let tall = solid(512, 4096, [255, 0, 0, 255]);
        let mut wide = edit(EditId::Expand);
        wide.ratio = "8:1".into();
        let prepared = prepare(&wide, &json!({ "aspectRatio": ["8:1"] }), 4, &png(&tall)).unwrap();
        let sent = image::load_from_memory(&prepared.pictures[0]).unwrap();
        assert_eq!((sent.width(), sent.height()), (4096, 512), "canvas edge is bounded instead of 32768x4096");

        let mut translucent = solid(64, 32, [0, 0, 0, 0]);
        for y in 8..24 {
            for x in 16..48 {
                translucent.put_pixel(x, y, Rgba([100, 150, 200, 128]));
            }
        }
        let mut square = edit(EditId::Expand);
        square.ratio = "1:1".into();
        let prepared = prepare(&square, &json!({ "aspectRatio": ["1:1"] }), 4, &png(&translucent)).unwrap();
        let made = MediaOutput::new(png(&solid(64, 64, [0, 255, 0, 255])), "image/png", None);
        let saved = image::load_from_memory(&prepared.finish.apply(made).unwrap().bytes).unwrap().to_rgba8();
        assert_eq!(saved.get_pixel(32, 2), &Rgba([0, 255, 0, 255]), "new border from the model");
        assert_eq!(saved.get_pixel(4, 20), &Rgba([0, 0, 0, 0]), "fully transparent pixels stay transparent");
        assert_eq!(saved.get_pixel(32, 32), &Rgba([100, 150, 200, 128]), "semi-transparent pixels keep their alpha");
    }

    #[test]
    fn a_change_in_words_goes_to_the_whole_picture_and_keeps_what_the_model_made() {
        let mut retouch = edit(EditId::Retouch);
        retouch.instruction = "make it warmer".into();
        let prepared = prepare(&retouch, &json!({ "size": ["1024x1024", "1536x1024"] }), 1, &png(&solid(30, 20, [0, 0, 0, 255]))).unwrap();
        assert!(prepared.prompt.contains("make it warmer"), "{}", prepared.prompt);
        assert_eq!(prepared.pictures.len(), 1);
        assert_eq!(prepared.options, json!({ "size": "1536x1024" }), "the fixed size nearest the picture's shape");
        assert!(matches!(prepared.finish, Finish::Keep));
        let unworded = EditRequest::from_json(Some(&json!({ "id": "retouch", "assetId": "a" })));
        assert_eq!(unworded.err().unwrap().code.as_deref(), Some("MEDIA_EDIT_INVALID"));
    }

    #[test]
    fn a_widened_frame_keeps_the_picture_and_takes_the_new_border_from_the_model() {
        let source = solid(64, 32, [255, 0, 0, 255]);
        let mut expand = edit(EditId::Expand);
        expand.ratio = "1:1".into();
        let prepared = prepare(&expand, &json!({ "aspectRatio": ["1:1"] }), 4, &png(&source)).unwrap();
        assert_eq!(prepared.options, json!({ "aspectRatio": "1:1" }));
        let sent = image::load_from_memory(&prepared.pictures[0]).unwrap();
        assert_eq!((sent.width(), sent.height()), (64, 64), "the picture in its new frame");
        let made = MediaOutput::new(png(&solid(64, 64, [0, 255, 0, 255])), "image/png", None);
        let saved = image::load_from_memory(&prepared.finish.apply(made).unwrap().bytes).unwrap().to_rgba8();
        assert_eq!(saved.get_pixel(32, 2), &Rgba([0, 255, 0, 255]), "the new border");
        assert_eq!(saved.get_pixel(32, 32), &Rgba([255, 0, 0, 255]), "the picture");
        let mut same = expand;
        same.ratio = "2:1".into();
        assert_eq!(prepare(&same, &json!({}), 4, &png(&source)).err().unwrap().code.as_deref(), Some("MEDIA_EDIT_INVALID"));
    }

    #[test]
    fn expand_marks_added_borders_in_magenta_and_tells_the_model_to_replace_them() {
        let is_magenta = |pixel: &Rgba<u8>| pixel[0] >= 240 && pixel[1] <= 15 && pixel[2] >= 240;
        let source = solid(256, 144, [255, 255, 255, 255]);

        let mut wide = edit(EditId::Expand);
        wide.ratio = "21:9".into();
        let prepared = prepare(&wide, &json!({ "aspectRatio": ["21:9"] }), 6, &png(&source)).unwrap();
        let sent = image::load_from_memory(&prepared.pictures[0]).unwrap().to_rgba8();
        assert_eq!(sent.dimensions(), (336, 144));
        assert!(is_magenta(sent.get_pixel(16, 72)), "left band must be bright magenta, got {:?}", sent.get_pixel(16, 72));
        assert!(is_magenta(sent.get_pixel(320, 72)), "right band must be bright magenta, got {:?}", sent.get_pixel(320, 72));
        let center = sent.get_pixel(168, 72);
        assert!(center[0] >= 240 && center[1] >= 240 && center[2] >= 240, "center picture stays white, got {center:?}");
        let lower = prepared.prompt.to_ascii_lowercase();
        assert!(lower.contains("magenta") && lower.contains("replace") && lower.contains("left and right"), "{}", prepared.prompt);
        assert!(!lower.contains("gray"), "{}", prepared.prompt);

        let mut tall = edit(EditId::Expand);
        tall.ratio = "1:1".into();
        let prepared = prepare(&tall, &json!({ "aspectRatio": ["1:1"] }), 6, &png(&source)).unwrap();
        let sent = image::load_from_memory(&prepared.pictures[0]).unwrap().to_rgba8();
        assert_eq!(sent.dimensions(), (256, 256));
        assert!(is_magenta(sent.get_pixel(128, 16)), "top band must be bright magenta, got {:?}", sent.get_pixel(128, 16));
        assert!(is_magenta(sent.get_pixel(128, 240)), "bottom band must be bright magenta, got {:?}", sent.get_pixel(128, 240));
        let lower = prepared.prompt.to_ascii_lowercase();
        assert!(lower.contains("magenta") && lower.contains("replace") && lower.contains("top and bottom"), "{}", prepared.prompt);
        assert!(!lower.contains("gray"), "{}", prepared.prompt);
    }

    #[tokio::test]
    async fn expand_run_keeps_result_with_warning_when_marker_remains_and_saves_painted_results_cleanly() {
        use std::sync::Arc;
        use std::time::Duration;

        use async_trait::async_trait;
        use sha2::Digest as _;

        use super::super::jobs::{GeneratedMedia, GenerationRequest, JobEvent, MediaGenerator, MediaJobs, ResolvedMedia};
        use super::super::store::MediaStore;

        struct TestVault;

        #[async_trait]
        impl mixdog_core_api::domain::image_supply::ImageSupply for TestVault {
            async fn inline(&self, base64: &str) -> Result<mixdog_image_egress::Manifest, mixdog_core_api::domain::image_supply::SupplyError> {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(base64)
                    .map_err(|_| mixdog_core_api::domain::image_supply::SupplyError::NotAnImage("not base64".into()))?;
                Ok(mixdog_image_egress::Manifest {
                    validator_version: 1,
                    original: sha2::Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect(),
                    name: String::new(),
                    encoded_len: bytes.len() as u64,
                    outcome: mixdog_image_egress::Outcome::Accepted {
                        kind: mixdog_image_egress::ImageKind::Jpeg,
                        width: 1,
                        height: 1,
                        frames: 1,
                        rendition: None,
                    },
                })
            }
            async fn stored(&self, _: &str) -> Result<mixdog_image_egress::Manifest, mixdog_core_api::domain::image_supply::SupplyError> {
                Err(mixdog_core_api::domain::image_supply::SupplyError::Missing)
            }
            async fn bytes(
                &self,
                _: &mixdog_image_egress::Manifest,
                _: mixdog_image_egress::Choice,
            ) -> Result<Arc<[u8]>, mixdog_core_api::domain::image_supply::SupplyError> {
                Err(mixdog_core_api::domain::image_supply::SupplyError::Missing)
            }
        }

        struct FixedOutput(Vec<u8>);

        #[async_trait]
        impl MediaGenerator for FixedOutput {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                Ok(ResolvedMedia {
                    kind: kind.into(),
                    lane: lane.into(),
                    model: model.into(),
                    max_references: 6,
                    request_model: None,
                    controls: json!({ "aspectRatio": ["16:9", "21:9"], "maxReferences": 6 }),
                })
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
            async fn generate(&self, _: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                Ok(GeneratedMedia::single(self.0.clone(), "image/png", None, None, None))
            }
        }

        async fn run_expand(store: &Arc<MediaStore>, source_id: &str, model_output: Vec<u8>) -> Value {
            let jobs = MediaJobs::new(store.clone(), Arc::new(FixedOutput(model_output)), Some(1));
            let mut updates = jobs.subscribe();
            let input = json!({
                "lane": DREAMINA_LANE,
                "kind": "image",
                "model": "seedream_5.0_lite",
                "prompt": "a blue teapot",
                "edit": { "id": "expand", "assetId": source_id, "ratio": "21:9" },
            });
            let started = jobs.start(&input).await.unwrap();
            let id = started["id"].as_str().unwrap().to_owned();
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let snapshot = jobs.get(&id).unwrap();
                    if snapshot["status"] != "running" && snapshot["status"] != "queued" {
                        return snapshot;
                    }
                    if let Ok(JobEvent::Changed(next)) = updates.recv().await
                        && next["id"] == id
                        && next["status"] != "running"
                        && next["status"] != "queued"
                    {
                        return next;
                    }
                }
            })
            .await
            .expect("expand job settled")
        }

        mixdog_core_api::domain::image_supply::install(Arc::new(TestVault));
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let source_bytes = png(&solid(256, 144, [255, 255, 255, 255]));
        let source = store.save_asset("image", DREAMINA_LANE, "seedream_5.0_lite", "a blue teapot", json!({}), "image/png", &source_bytes, Map::new()).unwrap();
        let source_id = source["id"].as_str().unwrap().to_owned();

        // Model leaves slightly drifted magenta marker in the added 40px bands: paid result is kept and saved with a warning.
        let unfilled = RgbaImage::from_fn(336, 144, |x, _| if !(40..296).contains(&x) { Rgba([242, 16, 240, 255]) } else { Rgba([255, 255, 255, 255]) });
        let warned_run = run_expand(&store, &source_id, png(&unfilled)).await;
        assert_eq!(warned_run["status"], "done", "{warned_run}");
        assert_eq!(warned_run["warning"], EXPAND_MARKER_WARNING, "{warned_run}");
        let warned_id = warned_run["assetId"].as_str().expect("paid expand result must still be saved");
        assert_ne!(warned_id, source_id);
        let warned_asset = store.find_asset_by_job_or_id(warned_id).unwrap().unwrap();
        assert_eq!(warned_asset["warning"], EXPAND_MARKER_WARNING);
        assert_eq!(store.list_assets(None, None, None, "").unwrap()["total"], 2);

        // Model paints only the inner part of each band and leaves a 19px marker strip on the outer edges (47.5% of
        // each band): paid result is still kept and saved with a warning.
        let strip = RgbaImage::from_fn(336, 144, |x, _| {
            if !(19..317).contains(&x) {
                Rgba([242, 16, 240, 255])
            } else if !(40..296).contains(&x) {
                Rgba([120, 180, 240, 255])
            } else {
                Rgba([255, 255, 255, 255])
            }
        });
        let strip_run = run_expand(&store, &source_id, png(&strip)).await;
        assert_eq!(strip_run["status"], "done", "{strip_run}");
        assert_eq!(strip_run["warning"], EXPAND_MARKER_WARNING, "{strip_run}");
        let strip_id = strip_run["assetId"].as_str().expect("strip expand result must still be saved");
        let strip_asset = store.find_asset_by_job_or_id(strip_id).unwrap().unwrap();
        assert_eq!(strip_asset["warning"], EXPAND_MARKER_WARNING);
        assert_eq!(store.list_assets(None, None, None, "").unwrap()["total"], 3);

        // Model paints over the marker, including a legitimate magenta detail (~15% of the left band): succeeds cleanly with no warning.
        let painted = RgbaImage::from_fn(336, 144, |x, y| {
            if x < 20 && (20..64).contains(&y) {
                Rgba([255, 0, 255, 255])
            } else if !(40..296).contains(&x) {
                Rgba([120, 180, 240, 255])
            } else {
                Rgba([255, 255, 255, 255])
            }
        });
        let ok_run = run_expand(&store, &source_id, png(&painted)).await;
        assert_eq!(ok_run["status"], "done", "{ok_run}");
        assert!(ok_run.get("warning").is_none(), "clean expand must not warn: {ok_run}");
        let saved_id = ok_run["assetId"].as_str().unwrap();
        assert_ne!(saved_id, source_id);
        let saved_asset = store.find_asset_by_job_or_id(saved_id).unwrap().unwrap();
        assert!(saved_asset.get("warning").is_none(), "clean expand asset must not carry warning: {saved_asset}");
        assert_eq!(store.list_assets(None, None, None, "").unwrap()["total"], 4, "painted expand is saved as a new asset");
        let (_, saved_bytes) = store.read_original(saved_id, u64::MAX).unwrap().unwrap();
        let saved = image::load_from_memory(&saved_bytes).unwrap().to_rgba8();
        assert_eq!(saved.dimensions(), (336, 144));
        assert_eq!(saved.get_pixel(10, 40), &Rgba([255, 0, 255, 255]), "legitimate magenta detail in new area is kept");
        assert_eq!(saved.get_pixel(320, 72), &Rgba([120, 180, 240, 255]), "painted border is kept");
        assert_eq!(saved.get_pixel(168, 72), &Rgba([255, 255, 255, 255]), "original center is kept");
    }
}
