//! `capture mode="zoom"` over a stored frame (`observation/capture-zoom.ts`, `zoom-region.ts`, `zoom-shot.ts`).

use std::sync::Mutex;
use std::time::Instant;

use mixdog_core_api::HostChannel;
use mixdog_core_api::domain::computer::ComputerError;
use mixdog_core_api::domain::computer::CoordinateSpace;
use mixdog_core_api::domain::tool::ImageData;
use mixdog_core_api::domain::tool::ToolPart;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::computer_backend::ProcessComputerBackend;
use super::computer_backend::parts_of;
use super::computer_capture::DEFAULT_MAX_WIDTH;
use super::computer_capture::DEFAULT_QUALITY;
use super::computer_capture::MAX_MAX_WIDTH;
use super::computer_capture::MIN_MAX_WIDTH;
use super::computer_capture::bounded_integer;
use super::computer_capture::read_command;
use super::computer_command::text;
use super::computer_frames::Frame;
use super::computer_frames::FrameStore;
use super::computer_frames::covered_content_message;
use super::computer_frames::project_box_in_space;
use super::computer_frames::project_point_in_space;
use super::computer_frames::space_mismatch_message;
use super::computer_frames::stale_frame_error;
use super::computer_pixels::ComputerBlobs;
use super::computer_pixels::DisplayOcr;
use super::computer_pixels::check_shape;
use super::computer_pixels::fetch;
use super::computer_pixels::read_displays;
use super::computer_pixels::recognize;

/// `DEFAULT_OCR_MAX_WORDS`: the words a zoom's recognition asks for.
const DEFAULT_OCR_MAX_WORDS: i64 = 300;

/// The smallest edge of a zoom region, in frame pixels (`zoomGeometry`).
const MIN_REGION_EDGE: i64 = 8;

/// A rectangle in physical screen pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

/// The surface the latest zoom frame was cut from (`CaptureFrame.windowX..windowHeight`, which `Frame` does not carry). Frames
/// are held one at a time, so only the latest zoom's is kept, under its id.
static ZOOM_BASE: Mutex<Option<(String, Rect)>> = Mutex::new(None);

fn stale(message: &str) -> ComputerError {
    ComputerError::Failed { code: "stale_frame".into(), message: format!("stale_frame: {message}") }
}

fn integer(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9e15).map(|f| f as i64))
}

/// `zoomRegionOf`: `[x0,y0,x1,y1]` in the frame's declared coordinate space.
fn region_of(command: &Map<String, Value>, space: CoordinateSpace) -> Result<[i64; 4], ComputerError> {
    let invalid = || ComputerError::InvalidInput {
        reason: match space {
            CoordinateSpace::FramePixels => "zoom requires region [x0,y0,x1,y1] in frame_id image coordinates".into(),
            CoordinateSpace::Normalized1000 => {
                "zoom requires region [x0,y0,x1,y1] in normalized 0..999 coordinates (exclusive far edges x1,y1 up to 1000)".into()
            }
        },
    };
    let items = command.get("region").and_then(Value::as_array).filter(|items| items.len() == 4).ok_or_else(invalid)?;
    let mut region = [0; 4];
    for (slot, item) in region.iter_mut().zip(items) {
        *slot = integer(item).ok_or_else(invalid)?;
    }
    Ok(region)
}

/// `zoomGeometry`: the region checked against the frame it names, as the physical rectangle it covers (halves round up, as `Math.round`).
#[cfg_attr(not(test), expect(dead_code, reason = "unit tests cover default frame-pixel zoom regions through physical_region"))]
fn physical_region(frame: &Frame, region: [i64; 4]) -> Result<Rect, ComputerError> {
    physical_region_in_space(frame, region, CoordinateSpace::FramePixels)
}

fn physical_region_in_space(frame: &Frame, region: [i64; 4], space: CoordinateSpace) -> Result<Rect, ComputerError> {
    let [x0, y0, x1, y1] = region;
    let scaled = |v: i64, size: i64, denom: i64| {
        let value = (2 * i128::from(v) * i128::from(size) + i128::from(denom)).div_euclid(2 * i128::from(denom));
        i64::try_from(value).unwrap_or(i64::MAX)
    };
    let (denom_x, denom_y) = match space {
        CoordinateSpace::FramePixels => {
            if x0 < 0 || y0 < 0 || x1 > frame.capture_width || y1 > frame.capture_height || x1 - x0 < MIN_REGION_EDGE || y1 - y0 < MIN_REGION_EDGE {
                return Err(ComputerError::InvalidInput {
                    reason: format!(
                        "zoom region [x0,y0,x1,y1] must be at least 8x8 and inside frame {}x{}; received [{x0},{y0},{x1},{y1}]",
                        frame.capture_width, frame.capture_height
                    ),
                });
            }
            (frame.capture_width, frame.capture_height)
        }
        CoordinateSpace::Normalized1000 => {
            let fx0 = scaled(x0, frame.capture_width, 1000);
            let fy0 = scaled(y0, frame.capture_height, 1000);
            let fx1 = scaled(x1, frame.capture_width, 1000);
            let fy1 = scaled(y1, frame.capture_height, 1000);
            if x0 < 0
                || y0 < 0
                || x0 >= 1000
                || y0 >= 1000
                || x1 > 1000
                || y1 > 1000
                || x0 >= x1
                || y0 >= y1
                || fx1 - fx0 < MIN_REGION_EDGE
                || fy1 - fy0 < MIN_REGION_EDGE
            {
                return Err(ComputerError::InvalidInput {
                    reason: format!(
                        "zoom region [x0,y0,x1,y1] must use normalized 0..999 near edges with exclusive far edges up to 1000 (at least 8x8 frame pixels); received [{x0},{y0},{x1},{y1}]"
                    ),
                });
            }
            (1000, 1000)
        }
    };
    let x = |v: i64| frame.origin_x + scaled(v, frame.physical_width, denom_x);
    let y = |v: i64| frame.origin_y + scaled(v, frame.physical_height, denom_y);
    Ok(Rect { x: x(x0), y: y(y0), width: x(x1) - x(x0), height: y(y1) - y(y0) })
}

/// The surface `frame` was cut from: the one its zoom recorded, else its own rectangle (a capture's frame is the whole window).
fn base_of(frame: &Frame) -> Rect {
    let recorded = ZOOM_BASE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    match recorded.as_ref() {
        Some((id, base)) if *id == frame.id => *base,
        _ => Rect { x: frame.origin_x, y: frame.origin_y, width: frame.physical_width, height: frame.physical_height },
    }
}

/// The helper's `window_capture` for the crop: the region in physical screen pixels from the window's full-resolution surface.
fn crop_command(window_id: &str, region: Rect, max_width: i64, quality: i64, command: &Map<String, Value>) -> Map<String, Value> {
    let mut request = read_command("window_capture");
    request.insert("window_id".into(), json!(window_id));
    request.insert("max_width".into(), json!(max_width));
    request.insert("quality".into(), json!(quality));
    request.insert("region".into(), json!({ "x": region.x, "y": region.y, "width": region.width, "height": region.height }));
    request.insert("preserve_resolution".into(), json!(true));
    if wants_ocr(command) {
        request.insert("include_ocr".into(), json!(true));
        if let Some(language) = command.get("ocr_language").filter(|language| !language.is_null()) {
            request.insert("ocr_language".into(), language.clone());
        }
    }
    request
}

fn wants_ocr(command: &Map<String, Value>) -> bool {
    command.get("include_ocr") == Some(&Value::Bool(true))
}

/// `acquireZoomShot`: a fresh shot whose surface is not the one the frame was cut from is a stale frame, never a mis-cropped zoom.
/// The helper reports the whole surface it cut the region from as `surface {x,y,width,height}`, and the rectangle it delivered as
/// `x`, `y`, `width`, `height`.
fn check_surface(result: &Map<String, Value>, base: Rect) -> Result<(), ComputerError> {
    let surface = result.get("surface").and_then(Value::as_object);
    let edge = |key: &str| surface.and_then(|surface| surface.get(key)).and_then(integer);
    match (edge("x"), edge("y"), edge("width"), edge("height")) {
        (Some(x), Some(y), Some(width), Some(height)) if (Rect { x, y, width, height }) == base => Ok(()),
        (Some(_), Some(_), Some(_), Some(_)) => Err(stale("native capture geometry changed; capture fresh state")),
        _ => Err(stale("native capture did not report the surface it was cut from; capture fresh state")),
    }
}

/// The crop must be the region that was asked for, at its shape (`frameQualityIssue` on the zoom image): an image of another
/// rectangle never becomes a frame whose coordinates would land elsewhere.
fn check_crop(result: &Map<String, Value>, region: Rect, image: (i64, i64)) -> Result<(), ComputerError> {
    let edge = |key: &str| result.get(key).and_then(integer);
    if (edge("x"), edge("y"), edge("width"), edge("height")) != (Some(region.x), Some(region.y), Some(region.width), Some(region.height)) {
        return Err(stale("native capture did not cut the requested region; capture fresh state"));
    }
    check_shape((region.width, region.height), image)
}

/// `zoomFrame`: the crop's own frame, keeping the parent's window identity.
fn zoom_frame(parent: &Frame, id: String, region: Rect, capture: (i64, i64), space: CoordinateSpace) -> Frame {
    Frame {
        id,
        window_id: parent.window_id.clone(),
        related_window_ids: parent.related_window_ids.clone(),
        origin_x: region.x,
        origin_y: region.y,
        physical_width: region.width,
        physical_height: region.height,
        capture_width: capture.0,
        capture_height: capture.1,
        space,
        idle: parent.idle.clone(),
    }
}

/// `recognizeZoomText`: the crop's own text lines, projected from the zoom frame's pixels into `space`.
/// Unreadable text is a reason to keep the pixels, never to fail the crop.
fn recognized_text(result: &Map<String, Value>, frame_size: (i64, i64), space: CoordinateSpace) -> String {
    let Some(ocr) = result.get("ocr").and_then(Value::as_object) else { return "\nOCR unavailable: recognition failed".into() };
    if let Some(error) = ocr.get("error").and_then(Value::as_str).filter(|error| !error.is_empty()) {
        return format!("\nOCR unavailable: {error}");
    }
    let lines = ocr.get("lines").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    if lines.is_empty() {
        return "\nOCR recognized no text in this region.".into();
    }
    let number = |line: &Value, key: &str| line.get(key).and_then(Value::as_f64).unwrap_or(f64::NAN);
    let rows: Vec<String> = lines
        .iter()
        .map(|line| {
            let (x, y, width, height) = (number(line, "x"), number(line, "y"), number(line, "width"), number(line, "height"));
            let text = line.get("text").and_then(Value::as_str).unwrap_or_default();
            match space {
                CoordinateSpace::FramePixels => format!("[{x},{y} {width}x{height}] {text}"),
                CoordinateSpace::Normalized1000 => {
                    if x.is_finite() && y.is_finite() && width.is_finite() && height.is_finite() {
                        let [nx, ny, nw, nh] = project_box_in_space(x, y, width, height, 0, 0, frame_size.0, frame_size.1, frame_size.0, frame_size.1, space)
                            .unwrap_or_else(|| {
                                let (px, py) = project_point_in_space(x.round() as i64, y.round() as i64, frame_size.0, frame_size.1, space);
                                [px, py, 1, 1]
                            });
                        format!("[{nx},{ny} {nw}x{nh}] {text}")
                    } else {
                        format!("[{x},{y} {width}x{height}] {text}")
                    }
                }
            }
        })
        .collect();
    let language = ocr.get("language").and_then(Value::as_str).unwrap_or_default();
    let boxes_clause = match space {
        CoordinateSpace::FramePixels => "boxes are pixels in this frame",
        CoordinateSpace::Normalized1000 => "boxes are normalized 0..999 in this frame",
    };
    format!("\nOCR {} lines, language {language}; {boxes_clause}:\n{}", rows.len(), rows.join("\n"))
}

/// `captureZoom`: the region of a frame the backend holds, re-captured from the window's own surface and cut out; the crop is the
/// backend's new frame.
pub(super) async fn zoom(
    backend: &ProcessComputerBackend,
    command: Map<String, Value>,
    space: CoordinateSpace,
    cancel: &CancellationToken,
) -> Result<Vec<ToolPart>, ComputerError> {
    let quality = bounded_integer(&command, "quality", DEFAULT_QUALITY, 0, 100, "quality")?;
    let max_width = bounded_integer(&command, "maxWidth", DEFAULT_MAX_WIDTH, MIN_MAX_WIDTH, MAX_MAX_WIDTH, "maxWidth")?;
    let region = region_of(&command, space)?;
    let frame_id = text(&command, "frame_id");
    let frame = backend.frames.lookup(Some(frame_id), Instant::now())?.ok_or_else(|| stale(&format!("unknown frame_id {frame_id} in this session")))?;
    if frame.space != space {
        return Err(stale_frame_error(space_mismatch_message(&frame.id, frame.space, space)));
    }
    let physical = physical_region_in_space(&frame, region, space)?;
    let Some(window_id) = frame.window_id.as_deref() else {
        return Err(stale(&format!("exact capture source is unavailable ({})", frame.id)));
    };
    let base = base_of(&frame);

    let result = backend.exchange_pixels(crop_command(window_id, physical, max_width, quality, &command), cancel).await?;
    check_surface(&result, base)?;
    let mut parts = parts_of(&result)?;
    let Some(ToolPart::Image { mime, data, width, height }) = parts.get_mut(1) else {
        return Err(ComputerError::Failed { code: "computer_failed".into(), message: format!("zoom capture returned no image ({})", frame.id) });
    };
    let edge = |key: &str| result.get(key).and_then(integer).filter(|edge| *edge > 0);
    let size = edge("image_width").zip(edge("image_height")).unwrap_or((physical.width, physical.height));
    check_crop(&result, physical, size)?;
    let bytes = if let ImageData::Bytes(bytes) = data { bytes.len() } else { 0 };
    let encoding = if mime.as_str() == "image/jpeg" { format!("JPEG quality {quality}") } else { "PNG".to_string() };
    (*width, *height) = (u32::try_from(size.0).ok(), u32::try_from(size.1).ok());

    // The crop is the session's only frame from here (`framesBySession.clear()`, `rememberFrame`).
    let zoom_id = format!("frame-{}", uuid::Uuid::new_v4().simple());
    let [x0, y0, x1, y1] = region;
    // A crop of a window whose browser stopped drawing its page is shown with the capture's warning and issues no frame to act in.
    if let Some(warning) = backend.frames.judge_covered(window_id, &[&result]).first().map(|window| covered_content_message(window)) {
        parts[0] = ToolPart::Text(format!(
            "Zoom of {} region ({x0},{y0})-({x1},{y1}) ({}x{}, {bytes} bytes, {encoding}); image_id={zoom_id} window_id={window_id}\n{warning}",
            frame.id, size.0, size.1
        ));
        parts.truncate(2);
        backend.frames.clear();
        backend.frames.remember_covered(zoom_frame(&frame, zoom_id, physical, size, space), warning);
        return Ok(parts);
    }
    let recognized = if wants_ocr(&command) { recognized_text(&result, size, space) } else { String::new() };
    let description = format!(
        "Zoom of {} region ({x0},{y0})-({x1},{y1}) ({}x{}, {bytes} bytes, {encoding}); frame_id={zoom_id}; {}{recognized}",
        frame.id,
        size.0,
        size.1,
        space.description_clause()
    );
    *ZOOM_BASE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((zoom_id.clone(), base));
    backend.frames.clear();
    backend.frames.remember(zoom_frame(&frame, zoom_id, physical, size, space));
    parts[0] = ToolPart::Text(description);
    Ok(parts)
}

/// `recognizeZoomText`: the crop the desktop delivered is what the recognizer reads, so its boxes are projected from the zoom frame's pixels into `space`.
async fn display_recognition(
    ocr: Option<&dyn DisplayOcr>,
    command: &Map<String, Value>,
    crop: &[u8],
    frame_size: (i64, i64),
    space: CoordinateSpace,
    cancel: &CancellationToken,
) -> Result<String, ComputerError> {
    if !wants_ocr(command) {
        return Ok(String::new());
    }
    if ocr.is_none() {
        return Ok("\nOCR unavailable: the display's pixels carry no text recognition".to_owned());
    }
    let language = command.get("ocr_language").and_then(Value::as_str);
    Ok(recognized_text(&recognize(ocr, crop, language, DEFAULT_OCR_MAX_WORDS, cancel).await?, frame_size, space))
}

/// `captureZoom` over a display frame: the region of the display the frame was cut from, asked of the desktop at full resolution
/// (`host/computer/pixels` with the region in physical pixels) and cut out there; the crop is the store's new frame, of the same display.
/// A display whose layout changed since the frame was issued is a stale frame (`assertDisplayUnchanged`). `include_ocr` recognizes the
/// crop with `ocr` (`recognizeZoomText`); with no recognizer attached the reply says the display's pixels carry no recognition.
#[cfg_attr(not(test), expect(dead_code, reason = "unit tests cover default frame-pixel display zoom through zoom_display"))]
pub(super) async fn zoom_display(
    desktop: &dyn HostChannel,
    blobs: &dyn ComputerBlobs,
    frames: &FrameStore,
    ocr: Option<&dyn DisplayOcr>,
    command: Map<String, Value>,
    cancel: &CancellationToken,
) -> Result<Vec<ToolPart>, ComputerError> {
    zoom_display_in_space(desktop, blobs, frames, ocr, command, CoordinateSpace::FramePixels, cancel).await
}

/// [`zoom_display`] interpreting `region` and stating coordinates in `space`.
pub(super) async fn zoom_display_in_space(
    desktop: &dyn HostChannel,
    blobs: &dyn ComputerBlobs,
    frames: &FrameStore,
    ocr: Option<&dyn DisplayOcr>,
    command: Map<String, Value>,
    space: CoordinateSpace,
    cancel: &CancellationToken,
) -> Result<Vec<ToolPart>, ComputerError> {
    let quality = bounded_integer(&command, "quality", DEFAULT_QUALITY, 0, 100, "quality")?;
    let max_width = bounded_integer(&command, "maxWidth", DEFAULT_MAX_WIDTH, MIN_MAX_WIDTH, MAX_MAX_WIDTH, "maxWidth")?;
    let region = region_of(&command, space)?;
    let frame_id = text(&command, "frame_id");
    let frame = frames.lookup(Some(frame_id), Instant::now())?.ok_or_else(|| stale(&format!("unknown frame_id {frame_id} in this session")))?;
    if frame.space != space {
        return Err(stale_frame_error(space_mismatch_message(&frame.id, frame.space, space)));
    }
    let source = frames.display_of(&frame.id).ok_or_else(|| stale(&format!("exact capture source is unavailable ({})", frame.id)))?;
    let physical = physical_region_in_space(&frame, region, space)?;

    let displays = read_displays(desktop, cancel).await?;
    frames.assert_display_unchanged(&displays)?;
    let display = displays.iter().find(|display| display.id == source.display_id).ok_or_else(|| stale(&format!("display layout changed ({})", frame.id)))?;
    let pixels = fetch(desktop, blobs, display, max_width, quality, Some([physical.x, physical.y, physical.width, physical.height]), cancel).await?;
    let delivered = Rect { x: pixels.source.x, y: pixels.source.y, width: pixels.source.width, height: pixels.source.height };
    if delivered != physical {
        return Err(stale("native capture did not cut the requested region; capture fresh state"));
    }

    // The crop is the session's only frame from here (`framesBySession.clear()`, `rememberFrame`).
    let zoom_id = format!("frame-{}", uuid::Uuid::new_v4().simple());
    let [x0, y0, x1, y1] = region;
    let recognized = display_recognition(ocr, &command, &pixels.bytes, pixels.capture, space, cancel).await?;
    let encoding = if pixels.mime == "image/jpeg" { format!("JPEG quality {quality}") } else { "PNG".to_string() };
    let description = format!(
        "Zoom of {} region ({x0},{y0})-({x1},{y1}) ({}x{}, {} bytes, {encoding}); frame_id={zoom_id}; {}{recognized}",
        frame.id,
        pixels.capture.0,
        pixels.capture.1,
        pixels.bytes.len(),
        space.description_clause()
    );
    let image = ToolPart::Image {
        mime: pixels.mime,
        data: ImageData::Bytes(pixels.bytes),
        width: u32::try_from(pixels.capture.0).ok(),
        height: u32::try_from(pixels.capture.1).ok(),
    };
    frames.remember_display(zoom_frame(&frame, zoom_id, physical, pixels.capture, space), source);
    Ok(vec![ToolPart::Text(description), image])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        Frame {
            id: "frame-a".into(),
            window_id: Some("hwnd:0x3".into()),
            related_window_ids: Some(vec!["hwnd:0x3".into()]),
            origin_x: -1920,
            origin_y: 100,
            physical_width: 300,
            physical_height: 200,
            capture_width: 200,
            capture_height: 100,
            space: CoordinateSpace::FramePixels,
            idle: None,
        }
    }

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn reason(error: ComputerError) -> String {
        match error {
            ComputerError::InvalidInput { reason } => reason,
            ComputerError::Failed { message, .. } => message,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn a_region_maps_through_a_scaled_offset_frame() {
        // 1.5 physical pixels per frame pixel: 10 -> 15, 51 -> 76.5 rounds up to 77, 20 -> 40, 60 -> 120.
        let rect = physical_region(&frame(), [10, 20, 51, 60]).unwrap();
        assert_eq!(rect, Rect { x: -1920 + 15, y: 100 + 40, width: 77 - 15, height: 120 - 40 });
    }

    #[test]
    fn a_region_outside_the_frame_or_too_small_is_refused() {
        for region in [[-1, 0, 50, 50], [0, 0, 201, 50], [0, 0, 50, 101], [0, 0, 7, 50], [10, 10, 40, 17]] {
            let message = reason(physical_region(&frame(), region).unwrap_err());
            assert!(message.starts_with("zoom region [x0,y0,x1,y1] must be at least 8x8 and inside frame 200x100; received ["), "{message}");
        }
        assert!(region_of(&object(json!({"region":[0,0,10]})), CoordinateSpace::FramePixels).is_err());
        assert!(region_of(&object(json!({"region":[0,0,10.5,10]})), CoordinateSpace::FramePixels).is_err());
        assert_eq!(region_of(&object(json!({"region":[0,0,10.0,10]})), CoordinateSpace::FramePixels).unwrap(), [0, 0, 10, 10]);
    }

    #[test]
    fn the_helper_is_asked_for_the_region_at_full_resolution() {
        let rect = Rect { x: 5, y: 6, width: 70, height: 80 };
        let command = crop_command("hwnd:0x3", rect, 1280, 55, &object(json!({"include_ocr":true,"ocr_language":"en-US"})));
        assert_eq!(
            Value::Object(command),
            json!({"action":"window_capture","read_only":true,"pointer_feedback":false,"window_id":"hwnd:0x3","max_width":1280,"quality":55,
                   "region":{"x":5,"y":6,"width":70,"height":80},"preserve_resolution":true,"include_ocr":true,"ocr_language":"en-US"})
        );
        assert!(!crop_command("w", rect, 1280, 55, &Map::new()).contains_key("include_ocr"));
    }

    #[test]
    fn a_moved_surface_is_a_stale_frame() {
        let base = base_of(&frame());
        assert_eq!(base, Rect { x: -1920, y: 100, width: 300, height: 200 });
        assert!(check_surface(&object(json!({"surface":{"x":-1920,"y":100,"width":300,"height":200},"x":-1900,"width":10})), base).is_ok());
        let unreported = reason(check_surface(&object(json!({"x":-1920,"y":100,"width":300,"height":200})), base).unwrap_err());
        assert!(unreported.starts_with("stale_frame: native capture did not report the surface"), "{unreported}");
        let moved = check_surface(&object(json!({"surface":{"x":-1900,"y":100,"width":300,"height":200}})), base).unwrap_err();
        assert_eq!(
            moved,
            ComputerError::Failed { code: "stale_frame".into(), message: "stale_frame: native capture geometry changed; capture fresh state".into() }
        );
    }

    #[test]
    fn only_the_requested_region_at_its_shape_becomes_a_frame() {
        let region = Rect { x: -1905, y: 140, width: 62, height: 80 };
        let delivered = object(json!({"x":-1905,"y":140,"width":62,"height":80}));
        assert!(check_crop(&delivered, region, (62, 80)).is_ok());
        assert!(check_crop(&delivered, region, (124, 160)).is_ok());
        // The whole window delivered under the region's geometry, and a squashed image, are both refused.
        let whole = reason(check_crop(&object(json!({"x":-1920,"y":100,"width":300,"height":200})), region, (62, 80)).unwrap_err());
        assert!(whole.starts_with("stale_frame: native capture did not cut the requested region"), "{whole}");
        let squashed = check_crop(&delivered, region, (300, 200)).unwrap_err();
        assert_eq!(
            squashed,
            ComputerError::Failed {
                code: "coordinate_mismatch".into(),
                message: "coordinate_mismatch: capture dimensions do not match the target coordinate space".into()
            }
        );
    }

    #[test]
    fn the_crop_is_a_frame_of_its_own_in_the_parents_window() {
        let rect = Rect { x: -1905, y: 140, width: 62, height: 80 };
        let zoom = zoom_frame(&frame(), "frame-z".into(), rect, (124, 160), CoordinateSpace::FramePixels);
        assert_eq!((zoom.window_id.as_deref(), zoom.origin_x, zoom.origin_y, zoom.physical_width, zoom.capture_width), (Some("hwnd:0x3"), -1905, 140, 62, 124));
        // A zoom of the zoom maps through the crop's own origin.
        let inner = physical_region(&zoom, [0, 0, 124, 160]).unwrap();
        assert_eq!((inner.x, inner.y, inner.width, inner.height), (-1905, 140, 62, 80));
    }

    #[test]
    fn recognized_lines_are_listed_in_the_frames_pixels() {
        let result = object(json!({"ocr":{"language":"en-US","lines":[{"x":1,"y":2,"width":30,"height":9,"text":"Save"}]}}));
        assert_eq!(
            recognized_text(&result, (200, 100), CoordinateSpace::FramePixels),
            "\nOCR 1 lines, language en-US; boxes are pixels in this frame:\n[1,2 30x9] Save"
        );
        assert_eq!(recognized_text(&object(json!({"ocr":{"lines":[]}})), (200, 100), CoordinateSpace::FramePixels), "\nOCR recognized no text in this region.");
        assert_eq!(recognized_text(&object(json!({"ocr":{"error":"no engine"}})), (200, 100), CoordinateSpace::FramePixels), "\nOCR unavailable: no engine");
    }

    use super::super::computer_pixels::fakes::Blobs;
    use super::super::computer_pixels::fakes::Desktop;

    /// A display frame of the second display (3000x1500 physical at (-3000, 0), shown at 1500x750) the desktop still lays out so.
    fn display_world() -> (Desktop, Blobs, FrameStore) {
        let displays = json!([
            {"index": 0, "id": "6", "primary": true, "scale_factor": 1.0, "width": 800, "height": 600, "x": 0, "y": 0},
            {"index": 1, "id": "7", "primary": false, "scale_factor": 2.0, "width": 1500, "height": 750, "x": -3000, "y": 0},
        ]);
        // Region [100,50,300,150] of the frame is physical (-2800, 100) 400x200, delivered at 400x200.
        let reply = json!({
            "blob": {"digest": "sha256:bb", "byteLength": 3, "mimeType": "image/jpeg"}, "captureWidth": 400, "captureHeight": 200,
            "source": {"x": -2800, "y": 100, "width": 400, "height": 200, "scaleFactor": 2.0, "displayId": "7", "windowId": null},
            "backend": "screen", "capturedAt": 1.0, "attempts": [],
        });
        let frames = FrameStore::default();
        let mut shown = frame();
        (shown.window_id, shown.related_window_ids, shown.id) = (None, None, "frame-d".into());
        (shown.origin_x, shown.origin_y, shown.physical_width, shown.physical_height, shown.capture_width, shown.capture_height) =
            (-3000, 0, 3000, 1500, 1500, 750);
        frames.remember_display(
            shown,
            super::super::computer_frames::DisplaySource { display_id: "7".into(), x: -3000, y: 0, width: 3000, height: 1500, scale_factor: 2.0 },
        );
        (Desktop::new(displays, reply), Blobs([("sha256:bb".to_owned(), b"abc".to_vec())].into()), frames)
    }

    fn run<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(future)
    }

    /// A display frame is zoomable: the region is asked of the desktop in physical pixels, and the crop is a display frame of its own
    /// that a click maps through and a zoom of it zooms again.
    #[test]
    fn a_display_frame_zooms_into_a_display_frame_of_its_own() {
        let (desktop, blobs, frames) = display_world();
        let parts = run(zoom_display(
            &desktop,
            &blobs,
            &frames,
            None,
            object(json!({"frame_id":"frame-d","region":[100,50,300,150],"include_ocr":true})),
            &CancellationToken::new(),
        ))
        .unwrap();
        let ToolPart::Text(text) = &parts[0] else { panic!("text first") };
        assert!(text.starts_with("Zoom of frame-d region (100,50)-(300,150) (400x200, 3 bytes, JPEG quality 55); frame_id=frame-"), "{text}");
        assert!(text.ends_with("\nOCR unavailable: the display's pixels carry no text recognition"), "{text}");
        assert_eq!(parts[1], ToolPart::Image { mime: "image/jpeg".into(), data: ImageData::Bytes(b"abc".to_vec()), width: Some(400), height: Some(200) });
        let asked = desktop.asked.lock().unwrap().clone();
        let request = &asked.iter().find(|(method, _)| method == "host/computer/pixels").unwrap().1;
        assert_eq!(request["region"], json!({"x": -2800, "y": 100, "width": 400, "height": 200}));
        assert_eq!(request["target"]["displayId"], "7");
        let zoom_id = text.split("frame_id=").nth(1).unwrap().split(';').next().unwrap().to_owned();
        assert!(frames.lookup(Some("frame-d"), Instant::now()).is_err());
        let held = frames.lookup(Some(&zoom_id), Instant::now()).unwrap().unwrap();
        assert_eq!((held.origin_x, held.origin_y, held.physical_width, held.capture_width), (-2800, 100, 400, 400));
        assert_eq!(frames.display_of(&zoom_id).map(|source| source.display_id), Some("7".to_owned()));
        let mut click = object(json!({"action":"click","x":200,"y":100,"frame_id":zoom_id}));
        super::super::computer_frames::map_step(&frames, &mut click).unwrap();
        assert_eq!((click["x"].clone(), click["y"].clone()), (json!(-2600), json!(200)));
    }

    struct Reads(Map<String, Value>);

    #[async_trait::async_trait]
    impl DisplayOcr for Reads {
        async fn recognize(&self, image: &[u8], _: Option<&str>, limit: i64, _: &CancellationToken) -> Result<Map<String, Value>, ComputerError> {
            assert_eq!((image, limit), (&b"abc"[..], 300));
            Ok(self.0.clone())
        }
    }

    /// `include_ocr` on a display zoom lists the crop's text lines, whose boxes are the zoom frame's pixels.
    #[test]
    fn a_display_zoom_recognizes_its_crop() {
        let (desktop, blobs, frames) = display_world();
        let reads = Reads(object(json!({"language": "en-US", "words": [], "lines": [{"text": "Hello", "x": 1, "y": 2, "width": 30, "height": 9}]})));
        let parts = run(zoom_display(
            &desktop,
            &blobs,
            &frames,
            Some(&reads),
            object(json!({"frame_id":"frame-d","region":[100,50,300,150],"include_ocr":true})),
            &CancellationToken::new(),
        ))
        .unwrap();
        let ToolPart::Text(text) = &parts[0] else { panic!("text first") };
        assert!(
            text.ends_with(
                "
OCR 1 lines, language en-US; boxes are pixels in this frame:
[1,2 30x9] Hello"
            ),
            "{text}"
        );
    }

    #[test]
    fn a_zoom_of_a_display_frame_after_the_layout_changed_is_stale() {
        let (desktop, blobs, frames) = display_world();
        *desktop.displays.lock().unwrap() =
            json!([{"index": 0, "id": "7", "primary": true, "scale_factor": 2.0, "width": 1280, "height": 720, "x": 0, "y": 0}]);
        let error =
            run(zoom_display(&desktop, &blobs, &frames, None, object(json!({"frame_id":"frame-d","region":[100,50,300,150]})), &CancellationToken::new()))
                .unwrap_err();
        assert_eq!(error, ComputerError::Failed { code: "stale_frame".into(), message: "stale_frame: display layout changed (frame-d)".into() });
        assert!(desktop.asked.lock().unwrap().iter().all(|(method, _)| method != "host/computer/pixels"));
    }

    #[test]
    fn a_display_zoom_of_another_rectangle_is_refused() {
        let (desktop, blobs, frames) = display_world();
        desktop.pixels.lock().unwrap().as_mut().unwrap()["source"]["x"] = json!(-3000);
        let error =
            run(zoom_display(&desktop, &blobs, &frames, None, object(json!({"frame_id":"frame-d","region":[100,50,300,150]})), &CancellationToken::new()))
                .unwrap_err();
        assert!(reason(error).starts_with("stale_frame: native capture did not cut the requested region"));
        // A frame that is no display frame has no display to ask.
        let window = FrameStore::default();
        window.remember(frame());
        let error = run(zoom_display(&desktop, &blobs, &window, None, object(json!({"frame_id":"frame-a","region":[0,0,50,50]})), &CancellationToken::new()))
            .unwrap_err();
        assert!(reason(error).starts_with("stale_frame: exact capture source is unavailable"));
    }

    #[test]
    fn normalized_1000_zoom_maps_regions_states_convention_and_refuses_out_of_range() {
        // Exclusive far edge 1000 is accepted: [250, 500, 750, 1000] over physical 300x200 at (-1920, 100) maps to (-1845, 200, 150x100).
        let rect = physical_region_in_space(&frame(), [250, 500, 750, 1000], CoordinateSpace::Normalized1000).unwrap();
        assert_eq!(rect, Rect { x: -1920 + 75, y: 100 + 100, width: 150, height: 100 });
        let full = physical_region_in_space(&frame(), [0, 0, 1000, 1000], CoordinateSpace::Normalized1000).unwrap();
        assert_eq!(full, Rect { x: -1920, y: 100, width: 300, height: 200 });

        // Refusal text agrees with the declared range: 0..999 near edges, exclusive far edges up to 1000.
        for bad_region in [[0, 0, 1050, 500], [0, 0, 1001, 500], [1000, 0, 1000, 500]] {
            let bad = reason(physical_region_in_space(&frame(), bad_region, CoordinateSpace::Normalized1000).unwrap_err());
            assert!(bad.contains("0..999 near edges with exclusive far edges up to 1000"), "{bad}");
        }

        let (desktop, blobs, frames) = display_world();
        // Zooming a FramePixels display frame under Normalized1000 is refused as a space mismatch.
        let mismatch = run(zoom_display_in_space(
            &desktop,
            &blobs,
            &frames,
            None,
            object(json!({"frame_id":"frame-d","region":[100,100,1000,1000]})),
            CoordinateSpace::Normalized1000,
            &CancellationToken::new(),
        ))
        .unwrap_err();
        assert!(matches!(&mismatch, ComputerError::Failed { code, message } if code == "stale_frame" && message.contains("normalized_1000")), "{mismatch:?}");

        // Re-issue the display frame in Normalized1000 so normalized zoom succeeds and binds the crop to Normalized1000.
        let mut norm_shown = frames.lookup(Some("frame-d"), Instant::now()).unwrap().unwrap();
        norm_shown.space = CoordinateSpace::Normalized1000;
        let source = frames.display_of("frame-d").unwrap();
        frames.remember_display(norm_shown, source);
        // Display frame physical 3000x1500 at (-3000, 0): normalized [100, 100, 1000, 1000] -> (-2700, 150, 2700x1350).
        desktop.pixels.lock().unwrap().as_mut().unwrap()["source"] =
            json!({"x": -2700, "y": 150, "width": 2700, "height": 1350, "scaleFactor": 2.0, "displayId": "7", "windowId": null});
        desktop.pixels.lock().unwrap().as_mut().unwrap()["captureWidth"] = json!(600);
        desktop.pixels.lock().unwrap().as_mut().unwrap()["captureHeight"] = json!(300);
        let reads = Reads(object(json!({
            "language": "en-US",
            "words": [],
            "lines": [{"text": "Save", "x": 150, "y": 75, "width": 120, "height": 60}]
        })));
        let parts = run(zoom_display_in_space(
            &desktop,
            &blobs,
            &frames,
            Some(&reads),
            object(json!({"frame_id":"frame-d","region":[100,100,1000,1000],"include_ocr":true})),
            CoordinateSpace::Normalized1000,
            &CancellationToken::new(),
        ))
        .unwrap();
        let ToolPart::Text(text) = &parts[0] else { panic!("text first") };
        assert!(text.contains(CoordinateSpace::Normalized1000.description_clause()), "{text}");
        assert!(text.contains("OCR 1 lines, language en-US; boxes are normalized 0..999 in this frame:\n[250,250 200x200] Save"), "{text}");
        assert!(!text.contains("boxes are pixels in this frame"), "{text}");

        // The shown zoom OCR box centre (250+100=350, 250+100=350) maps to the exact same physical centre as frame pixel (210, 105) on 600x300.
        let zoom_id = text.split("frame_id=").nth(1).unwrap().split(';').next().unwrap();
        let mut click = object(json!({"action": "click", "x": 350, "y": 350, "frame_id": zoom_id}));
        super::super::computer_frames::map_step_in_space(&frames, &mut click, CoordinateSpace::Normalized1000).unwrap();
        assert_eq!((click["x"].as_i64().unwrap(), click["y"].as_i64().unwrap()), (-2700 + 945, 150 + 472));
    }
}
