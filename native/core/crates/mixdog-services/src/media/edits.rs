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
const EXPAND_PROMPT: &str = "This picture sits in the middle of a larger frame whose border is plain gray. Extend the scene outward to fill the whole frame naturally, matching its style, lighting and perspective, and keep the picture in the middle unchanged.";

/// The tint an area is shown to the model in, half over the picture.
const HIGHLIGHT: [u8; 3] = [255, 0, 255];
/// What a widened frame holds around the picture before the model fills it.
const BORDER: Rgba<u8> = Rgba([128, 128, 128, 255]);
/// Largest canvas edge an expansion builds, matching the highest 4K image output providers accept.
const MAX_EXPAND_EDGE: u32 = 4096;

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

/// One edit as a start request names it: `edit: { id, assetId, resolution?, ratio?, instruction?, mask? }`.
#[derive(Debug, Clone)]
pub struct EditRequest {
    pub id: EditId,
    /// The studio picture the edit works on.
    pub asset_id: String,
    /// The size an upscale reaches.
    pub resolution: String,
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
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(|text| mixdog_js::js_trim(text).to_owned()).unwrap_or_default();
        let id = EditId::parse(&text("id")).ok_or_else(|| invalid("The edit is not one Studio knows."))?;
        let asset_id = text("assetId");
        if asset_id.is_empty() {
            return Err(invalid("The edit names no picture."));
        }
        let edit = Self { id, asset_id, resolution: text("resolution"), ratio: text("ratio"), instruction: text("instruction"), mask: Vec::new() };
        match id {
            EditId::Upscale if edit.resolution.is_empty() => Err(invalid("An upscale needs the size to reach.")),
            EditId::Expand if ratio_of(&edit.ratio).is_none() => Err(invalid("Widening needs an aspect ratio such as 16:9.")),
            EditId::Retouch if edit.instruction.is_empty() => Err(invalid("Say what to change in the picture.")),
            EditId::Area => {
                if edit.instruction.is_empty() {
                    return Err(invalid("Say what to change in the area."));
                }
                let mask = decode_base64(&text("mask")).ok_or_else(|| invalid("The area's mask is not a picture."))?;
                Ok(Some(Self { mask, ..edit }))
            }
            _ => Ok(Some(edit)),
        }
    }

    /// What the saved result keeps of the edit that made it: all of it but the painted area.
    pub fn meta(&self) -> Value {
        let mut meta = json!({ "id": self.id.name(), "assetId": self.asset_id });
        for (key, value) in [("resolution", &self.resolution), ("ratio", &self.ratio), ("instruction", &self.instruction)] {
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

/// Width over height of a size such as `1536x1024`.
fn size_ratio(value: &str) -> Option<f64> {
    let (width, height) = value.split_once('x')?;
    let (width, height) = (width.parse::<f64>().ok()?, height.parse::<f64>().ok()?);
    (width > 0.0 && height > 0.0).then(|| width / height)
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

/// The edits a model of `lane` offers by its effective controls:
/// `{ cutout?: {}, upscale?: { resolutions }, area?: {}, retouch?: {}, expand?: { ratios } }`.
pub fn offered(lane: &str, controls: &Value) -> Value {
    let mut edits = Map::new();
    let dreamina = lane == DREAMINA_LANE;
    let takes_picture = picture_room(controls) > 0;
    if dreamina || (takes_picture && values(controls, "background").iter().any(|value| value == "transparent")) {
        edits.insert("cutout".into(), json!({}));
    }
    let resolutions: Vec<String> = if dreamina {
        dreamina::edit_values(EDIT_UPSCALE, "image").iter().map(|value| (*value).to_owned()).collect()
    } else if takes_picture {
        values(controls, "resolution").into_iter().filter(|value| upscales(value)).collect()
    } else {
        Vec::new()
    };
    if !resolutions.is_empty() {
        edits.insert("upscale".into(), json!({ "resolutions": resolutions }));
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

/// Whether `offered` holds the edit as asked, an upscale's size and a widening's ratio among its own.
pub fn offers(offered: &Value, edit: &EditRequest) -> bool {
    let entry = &offered[edit.id.name()];
    let holds = |key: &str, value: &str| entry[key].as_array().is_some_and(|values| values.iter().any(|v| v.as_str() == Some(value)));
    match edit.id {
        _ if entry.is_null() => false,
        EditId::Upscale => holds("resolutions", &edit.resolution),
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
        EditId::Upscale => Some((EDIT_UPSCALE, json!({ "resolution": edit.resolution }))),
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
    Blend { base: RgbaImage, weight: GrayImage },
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
            nearest_frame(controls, width as f64 / height as f64, &mut options);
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
                return Err(invalid("Paint the area to change first."));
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
            (prompt, pictures, Finish::Blend { base: picture, weight })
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
            (EXPAND_PROMPT.to_owned(), vec![jpeg(&sent)?], Finish::Blend { base, weight })
        }
    };
    Ok(Prepared { prompt, options: Value::Object(options), pictures, finish })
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

impl Finish {
    /// The saved picture of one result. Blocking: it decodes and encodes it.
    pub fn apply(&self, output: MediaOutput) -> Result<MediaOutput, MediaFailure> {
        let Self::Blend { base, weight } = self else { return Ok(output) };
        let made = image::load_from_memory(&output.bytes).map_err(|_| failed("The edited picture could not be read."))?.to_rgba8();
        let made = if made.dimensions() == base.dimensions() { made } else { imageops::resize(&made, base.width(), base.height(), FilterType::Lanczos3) };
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
            if a_sum == 0 {
                *pixel = Rgba([0, 0, 0, 0]);
            } else {
                for channel in 0..3 {
                    pixel[channel] = ((u32::from(pixel[channel]) * w0 + u32::from(over[channel]) * w1) / a_sum) as u8;
                }
                pixel[3] = (a_sum / 255) as u8;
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
        EditRequest { id, asset_id: "a".into(), resolution: String::new(), ratio: String::new(), instruction: String::new(), mask: Vec::new() }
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
        let dreamina = json!({ "aspectRatio": ["1:1", "21:9"], "resolution": ["1K"], "maxReferences": 16 });
        assert_eq!(
            offered(DREAMINA_LANE, &dreamina),
            json!({ "cutout": {}, "upscale": { "resolutions": ["2K", "4K", "8K"] }, "area": {}, "retouch": {}, "expand": { "ratios": ["1:1", "21:9"] } })
        );
        let mut upscale = edit(EditId::Upscale);
        upscale.resolution = "8K".into();
        assert!(!offers(&offered("gemini", &gemini), &upscale), "a size the model does not make");
        assert!(!offers(&offered("gemini", &gemini), &edit(EditId::Cutout)));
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
        assert_eq!(prepare(&empty, &controls, 4, &png(&source)).err().unwrap().code.as_deref(), Some("MEDIA_EDIT_INVALID"));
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
}
