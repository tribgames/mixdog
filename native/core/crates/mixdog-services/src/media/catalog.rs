//! Studio's model catalog projection (`runtime/media/catalog.mjs` `projectMediaModels`): the live
//! provider rows of a lane reduced to the image and video models our adapters implement, with
//! their labels, controls and default order, and the catalog failures' safe diagnostics
//! (`catalog-errors.mjs`).

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::LazyLock;

use mixdog_js::js_trim;
use mixdog_js::locale_compare_en_numeric;
use mixdog_js::to_number;
use mixdog_js::value_to_string;
use regex::Regex;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// One selectable model of a lane (`{ id, label, controls, description?, requestModel?, brand? }`).
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub controls: Value,
    pub description: Option<String>,
    pub request_model: Option<String>,
    /// The brand the lane lists the model under, where it lists several: a gateway's maker, a Dreamina line.
    pub brand: Option<String>,
}

/// `{ image, video, audio }`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Projected {
    pub image: Vec<Model>,
    pub video: Vec<Model>,
    pub audio: Vec<Model>,
}

impl Projected {
    pub fn of(&self, kind: &str) -> &[Model] {
        match kind {
            "video" => &self.video,
            "audio" => &self.audio,
            _ => &self.image,
        }
    }

    fn of_mut(&mut self, kind: &str) -> &mut Vec<Model> {
        match kind {
            "video" => &mut self.video,
            "audio" => &mut self.audio,
            _ => &mut self.image,
        }
    }
}

/// xAI speech has no model of its own in the catalog: the lane's voices stand for it.
pub const XAI_SPEECH_MODEL: &str = "grok-tts";

/// The prebuilt voices every Gemini speech model speaks in, with the character Google gives each.
const GEMINI_VOICES: [(&str, &str); 30] = [
    ("Zephyr", "Bright"),
    ("Puck", "Upbeat"),
    ("Charon", "Informative"),
    ("Kore", "Firm"),
    ("Fenrir", "Excitable"),
    ("Leda", "Youthful"),
    ("Orus", "Firm"),
    ("Aoede", "Breezy"),
    ("Callirrhoe", "Easy-going"),
    ("Autonoe", "Bright"),
    ("Enceladus", "Breathy"),
    ("Iapetus", "Clear"),
    ("Umbriel", "Easy-going"),
    ("Algieba", "Smooth"),
    ("Despina", "Smooth"),
    ("Erinome", "Clear"),
    ("Algenib", "Gravelly"),
    ("Rasalgethi", "Informative"),
    ("Laomedeia", "Upbeat"),
    ("Achernar", "Soft"),
    ("Alnilam", "Firm"),
    ("Schedar", "Even"),
    ("Gacrux", "Mature"),
    ("Pulcherrima", "Forward"),
    ("Achird", "Friendly"),
    ("Zubenelgenubi", "Casual"),
    ("Vindemiatrix", "Gentle"),
    ("Sadachbia", "Lively"),
    ("Sadaltager", "Knowledgeable"),
    ("Sulafat", "Warm"),
];

/// The ChatGPT image engines the subscription draws with: `(id, label, description)`. The account
/// catalog names only orchestrators, so the engines are the ones OpenAI publishes for its image tool.
/// An API key lists its own engines, named here when they are these.
const CHATGPT_ENGINES: [(&str, &str, &str); 5] = [
    ("gpt-image-2", "GPT Image 2", "ChatGPT image engine: size, quality and a transparent background are yours to choose."),
    ("gpt-image-2.6-sunburst", "GPT Image 2.6 Sunburst", "Finer detail and steadier edits; draws animated GIFs."),
    ("gpt-image-2.6-flare", "GPT Image 2.6 Flare", "The fast GPT Image 2.6; draws animated GIFs."),
    ("gpt-image-2.5-sunburst", "GPT Image 2.5 Sunburst", "Detail-first GPT Image 2.5, up to the max quality setting."),
    ("gpt-image-2.5-flare", "GPT Image 2.5 Flare", "The fast GPT Image 2.5, up to the max quality setting."),
];

fn chatgpt_engine(id: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    CHATGPT_ENGINES.iter().find(|(engine, ..)| *engine == id)
}

/// Sizes accepted by older GPT Image engines (1, 1-mini, 1.5) and GPT Image 2.6.
const GPT_IMAGE_STANDARD_SIZES: [&str; 4] = ["auto", "1024x1024", "1536x1024", "1024x1536"];

/// What each ChatGPT engine takes beyond GPT Image 2's settings, the connection's `base`: engines
/// before 2.0 take only the standard sizes, 2.5 renders two finer qualities, and 2.6 draws only the
/// standard sizes, in a chosen format, a GIF of 2 to 16 frames among them.
fn chatgpt_engine_controls(base: Value, id: &str) -> Value {
    static VERSIONED: LazyLock<Regex> = LazyLock::new(|| re(r"^gpt-image-([0-9]+(?:\.[0-9]+)?)(?:-|$)"));
    let mut controls = base;
    if family_version(&VERSIONED, id).is_some_and(|version| version < 2.0) {
        controls["size"] = json!(GPT_IMAGE_STANDARD_SIZES);
    } else if id.starts_with("gpt-image-2.5-") {
        controls["quality"] = json!(["auto", "low", "medium", "high", "xhigh", "max"]);
    } else if id.starts_with("gpt-image-2.6-") {
        controls["size"] = json!(GPT_IMAGE_STANDARD_SIZES);
        controls["format"] = json!(["png", "jpeg", "webp", "gif"]);
        controls["frameRange"] = json!([2, 16]);
        if let Some(settings) = controls.as_object_mut() {
            settings.shift_remove("background");
        }
    }
    controls
}

const IMAGE_API_LANES: [&str; 2] = ["openrouter", "nano-gpt"];
const IMAGE_API_MAX_REFERENCES: f64 = 16.0;

/// The field a gateway row read from its video list carries: that list is apart from its image list.
pub const STUDIO_KIND: &str = "studioKind";

/// The NanoGPT video request fields a Studio request fills: its words, one start image and the settings
/// [`gateway_video_controls`] offers.
const NANO_GPT_VIDEO_FIELDS: [&str; 8] = ["prompt", "imageDataUrl", "imageUrl", "image", "duration", "aspect_ratio", "resolution", "generateAudio"];

/// `imageApiLane(laneId)`.
pub fn image_api_lane(lane: &str) -> bool {
    IMAGE_API_LANES.contains(&lane)
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a static pattern")
}

fn google_lane(lane: &str) -> bool {
    lane == "gemini" || lane == "antigravity-oauth"
}

fn grok_lane(lane: &str) -> bool {
    lane == "xai" || lane == "grok-oauth"
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn methods_allow(row: &Value, method: &str) -> bool {
    match row.get("supportedGenerationMethods") {
        Some(Value::Array(methods)) => methods.iter().any(|m| m.as_str() == Some(method)),
        _ => true,
    }
}

fn image_tool_supported(row: &Value, id: &str) -> bool {
    if row.get("supportsImageGeneration") == Some(&Value::Bool(false)) {
        return false;
    }
    if let Some(Value::Array(tools)) = row.get("supportedTools") {
        return tools.iter().any(|t| t.as_str() == Some("image_generation"));
    }
    if row.get("supportsImageGeneration") == Some(&Value::Bool(true)) {
        return true;
    }
    static MAJOR: LazyLock<Regex> = LazyLock::new(|| re(r"^gpt-([0-9]+)(?:[.-]|$)"));
    static EXCLUDED: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?:^|-)(?:codex|nano|pro|chat|audio|realtime|search)(?:-|$)"));
    let major = MAJOR.captures(id).and_then(|c| c[1].parse::<f64>().ok());
    major.is_some_and(|major| major >= 5.0) && !EXCLUDED.is_match(id)
}

/// The maker a gateway's listing names: OpenRouter's name before its colon, NanoGPT's owner.
fn listed_brand(lane: &str, row: &Value) -> Option<String> {
    let named = if lane == "openrouter" {
        row.get("name").and_then(Value::as_str).and_then(|name| name.split_once(": ")).map(|(maker, _)| maker)
    } else {
        row.get("owned_by").and_then(Value::as_str)
    };
    named.map(js_trim).filter(|maker| !maker.is_empty()).map(str::to_owned)
}

fn image_api_outputs_image(row: &Value) -> bool {
    let outputs = row.pointer("/architecture/output_modalities").and_then(Value::as_array);
    outputs.is_some_and(|o| o.iter().any(|m| m.as_str() == Some("image"))) && row.pointer("/capabilities/image_generation") != Some(&Value::Bool(false))
}

fn image_api_reference_cap(row: &Value) -> f64 {
    if let Some(descriptor) = row.pointer("/supported_parameters/input_references") {
        let max = to_number(descriptor.get("max").unwrap_or(&Value::Null));
        if descriptor.get("type").and_then(Value::as_str) == Some("range") && max.is_finite() {
            return max.trunc().clamp(0.0, IMAGE_API_MAX_REFERENCES);
        }
    }
    let inputs = row.pointer("/architecture/input_modalities").and_then(Value::as_array);
    let accepts =
        inputs.is_some_and(|i| i.iter().any(|m| m.as_str() == Some("image"))) && row.pointer("/capabilities/image_to_image") != Some(&Value::Bool(false));
    if accepts { IMAGE_API_MAX_REFERENCES } else { 0.0 }
}

fn image_api_controls(row: &Value) -> Value {
    let mut controls = Map::new();
    for (param, control) in [("aspect_ratio", "aspectRatio"), ("resolution", "resolution"), ("quality", "quality"), ("background", "background")] {
        let descriptor = row.pointer(&format!("/supported_parameters/{param}"));
        let values = match descriptor {
            Some(d) if d.get("type").and_then(Value::as_str) == Some("enum") => d.get("values").and_then(Value::as_array),
            _ => None,
        };
        let mut seen = HashSet::new();
        let values: Vec<Value> = values
            .map(|values| {
                values
                    .iter()
                    .map(|v| js_trim(&value_to_string(v)).to_owned())
                    .filter(|s| !s.is_empty())
                    .filter(|s| seen.insert(s.clone()))
                    .map(Value::String)
                    .collect()
            })
            .unwrap_or_default();
        if !values.is_empty() {
            controls.insert(control.into(), Value::Array(values));
        }
    }
    controls.insert("maxReferences".into(), json!(image_api_reference_cap(row) as i64));
    Value::Object(controls)
}

fn capable(row: &Value, capability: &str) -> bool {
    row.pointer(&format!("/capabilities/{capability}")) == Some(&Value::Bool(true))
}

fn nano_gpt_parameter<'a>(row: &'a Value, name: &str) -> Option<&'a Value> {
    row.pointer("/supported_parameters/parameters").and_then(|parameters| parameters.get(name))
}

/// Whether a gateway video model makes its clip from words or a start image, all a Studio request sends.
/// An OpenRouter model that names no lengths takes its length from a source clip (an edit, an upscale,
/// an avatar); a NanoGPT model says what it generates from and which of its fields it requires.
fn gateway_video_generates(lane: &str, row: &Value) -> bool {
    if lane == "openrouter" {
        return !listed_seconds(row.get("supported_durations")).is_empty();
    }
    let parameters = row.pointer("/supported_parameters/parameters").and_then(Value::as_object);
    let fillable = parameters
        .into_iter()
        .flatten()
        .filter(|(_, descriptor)| descriptor.get("required") == Some(&Value::Bool(true)))
        .all(|(name, _)| NANO_GPT_VIDEO_FIELDS.contains(&name.as_str()));
    (capable(row, "text_to_video") || capable(row, "image_to_video")) && fillable
}

/// Whole positive seconds, each once, shortest first.
fn whole_seconds(values: impl IntoIterator<Item = f64>) -> Vec<i64> {
    let mut seconds: Vec<i64> = values.into_iter().filter(|n| n.is_finite() && *n >= 1.0 && n.fract() == 0.0).map(|n| n as i64).collect();
    seconds.sort_unstable();
    seconds.dedup();
    seconds
}

fn listed_seconds(value: Option<&Value>) -> Vec<i64> {
    whole_seconds(value.and_then(Value::as_array).into_iter().flatten().map(to_number))
}

/// Lengths one second apart are a range; others are listed.
fn set_lengths(controls: &mut Map<String, Value>, seconds: Vec<i64>) {
    match (seconds.first(), seconds.last()) {
        (Some(first), Some(last)) if seconds.len() > 1 && last - first + 1 == seconds.len() as i64 => {
            controls.insert("durationRange".into(), json!([first, last]));
        }
        (Some(_), _) => {
            controls.insert("durations".into(), json!(seconds));
        }
        _ => {}
    }
}

/// A setting's values after Auto, the model's own choice, unless the model requires one.
fn set_choices(controls: &mut Map<String, Value>, control: &str, values: Vec<String>, optional: bool) {
    let mut seen = HashSet::new();
    let listed: Vec<String> = values.into_iter().filter(|value| value != "auto" && seen.insert(value.clone())).collect();
    if listed.is_empty() {
        return;
    }
    let choices: Vec<String> = if optional { std::iter::once("auto".to_owned()).chain(listed).collect() } else { listed };
    controls.insert(control.into(), json!(choices));
}

fn listed_texts(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().map(|value| js_trim(&value_to_string(value)).to_owned()).filter(|text| !text.is_empty()).collect()
}

/// A NanoGPT setting's option values; its empty value is Auto.
fn option_values(descriptor: Option<&Value>) -> Vec<String> {
    descriptor
        .and_then(|descriptor| descriptor.get("options"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|option| js_trim(&value_to_string(&option["value"])).to_owned())
        .map(|value| if value.is_empty() { "auto".to_owned() } else { value })
        .collect()
}

/// A NanoGPT length: its listed options, or its least to its most, by its step when that is more than a second.
fn set_nano_gpt_lengths(controls: &mut Map<String, Value>, descriptor: Option<&Value>) {
    let Some(descriptor) = descriptor else { return };
    if let Some(options) = descriptor.get("options").and_then(Value::as_array) {
        set_lengths(controls, whole_seconds(options.iter().map(|option| to_number(&option["value"]))));
        return;
    }
    let bound = |key: &str| descriptor.get(key).map(to_number).filter(|n| n.is_finite());
    let (Some(least), Some(most)) = (bound("min").map(|n| n.ceil().max(1.0)), bound("max").map(f64::floor)) else { return };
    match bound("step").filter(|step| *step > 1.0) {
        Some(step) => {
            set_lengths(controls, whole_seconds(std::iter::successors(Some(least), |n| Some(n + step)).take_while(|n| *n <= most)));
        }
        None if least < most => {
            controls.insert("durationRange".into(), json!([least as i64, most as i64]));
        }
        None if least == most => set_lengths(controls, vec![least as i64]),
        None => {}
    }
}

fn sound_choices(default_on: bool) -> Value {
    if default_on { json!(["on", "off"]) } else { json!(["off", "on"]) }
}

/// A gateway video model's pictures are the frames it pins: a first, and a last where it takes two.
fn set_frames(controls: &mut Map<String, Value>, pictures: u64) {
    controls.insert("maxReferences".into(), json!(pictures));
    if pictures > 0 {
        controls.insert("referenceModes".into(), json!(["first_last_frame"]));
        controls.insert("maxFrames".into(), json!(pictures));
    }
}

/// What a gateway video model renders, read from its own listing: its shapes and sizes, its lengths, the
/// frames it starts and ends on and whether it adds sound, each first at the model's own default.
fn gateway_video_controls(lane: &str, row: &Value) -> Value {
    let mut controls = Map::new();
    if lane == "openrouter" {
        set_choices(&mut controls, "aspectRatio", listed_texts(row.get("supported_aspect_ratios")), true);
        set_choices(&mut controls, "resolution", listed_texts(row.get("supported_resolutions")), true);
        set_lengths(&mut controls, listed_seconds(row.get("supported_durations")));
        let frames = listed_texts(row.get("supported_frame_images"));
        let has = |frame: &str| frames.iter().any(|listed| listed == frame);
        let pictures = match (has("first_frame"), has("last_frame")) {
            (true, true) => 2,
            (true, false) => 1,
            _ => 0,
        };
        set_frames(&mut controls, pictures);
        if let Some(on) = row.get("generate_audio").and_then(Value::as_bool) {
            controls.insert("audio".into(), sound_choices(on));
        }
        return Value::Object(controls);
    }
    for (parameter, control) in [("aspect_ratio", "aspectRatio"), ("resolution", "resolution")] {
        let descriptor = nano_gpt_parameter(row, parameter);
        let optional = descriptor.and_then(|d| d.get("required")) != Some(&Value::Bool(true));
        set_choices(&mut controls, control, option_values(descriptor), optional);
    }
    set_nano_gpt_lengths(&mut controls, nano_gpt_parameter(row, "duration"));
    set_frames(&mut controls, if capable(row, "image_to_video") { 1 } else { 0 });
    if !capable(row, "text_to_video") {
        controls.insert("minReferences".into(), json!(1));
    }
    if let Some(audio) = nano_gpt_parameter(row, "generateAudio").filter(|d| matches!(d["type"].as_str(), Some("boolean" | "switch"))) {
        controls.insert("audio".into(), sound_choices(audio["default"].as_bool().unwrap_or(false)));
    }
    Value::Object(controls)
}

fn kind_for(lane: &str, row: &Value, id: &str) -> Option<&'static str> {
    if row.get("deprecated") == Some(&Value::Bool(true)) || row.get("disabled") == Some(&Value::Bool(true)) {
        return None;
    }
    if image_api_lane(lane) {
        if row.get(STUDIO_KIND).and_then(Value::as_str) == Some("video") {
            return gateway_video_generates(lane, row).then_some("video");
        }
        return image_api_outputs_image(row).then_some("image");
    }
    if lane == "openai-oauth" {
        return image_tool_supported(row, id).then_some("image");
    }
    if lane == "openai" {
        return id.starts_with("gpt-image-").then_some("image");
    }
    if grok_lane(lane) {
        static IMAGE: LazyLock<Regex> = LazyLock::new(|| re(r"^grok-imagine-image(?:-|$)"));
        static VIDEO: LazyLock<Regex> = LazyLock::new(|| re(r"^grok-imagine-video(?:-|$)"));
        if IMAGE.is_match(id) {
            return Some("image");
        }
        if id == XAI_SPEECH_MODEL {
            return Some("audio");
        }
        return VIDEO.is_match(id).then_some("video");
    }
    if lane == "acp-antigravity" {
        return row.get("imageGeneration").and_then(Value::as_bool).unwrap_or(true).then_some("image");
    }
    if lane == "antigravity-oauth"
        && let Some(flag) = row.get("imageGeneration").and_then(Value::as_bool)
    {
        return flag.then_some("image");
    }
    if google_lane(lane) {
        static GEMINI_IMAGE: LazyLock<Regex> = LazyLock::new(|| re(r"^gemini-(?:.*(?:^|-)image|nano-banana)(?:-|$)"));
        if GEMINI_IMAGE.is_match(id) && methods_allow(row, "generateContent") {
            return Some("image");
        }
    }
    if lane == "gemini" {
        // Every Omni tier, every Veo generation from 3 on (the first to take this request's sizes and
        // lengths), every speech model and every Lyria model the key lists.
        static OMNI: LazyLock<Regex> = LazyLock::new(|| re(r"^gemini-omni-"));
        static VEO: LazyLock<Regex> = LazyLock::new(|| re(r"^veo-(?:[3-9]|[1-9][0-9]+)(?:\.[0-9]+)?-.*generate(?:-|$)"));
        static SPEECH: LazyLock<Regex> = LazyLock::new(|| re(r"^gemini-.*-tts(?:-|$)"));
        static MUSIC: LazyLock<Regex> = LazyLock::new(|| re(r"^lyria-"));
        if OMNI.is_match(id) {
            return Some("video");
        }
        if VEO.is_match(id) && methods_allow(row, "predictLongRunning") {
            return Some("video");
        }
        if (SPEECH.is_match(id) || MUSIC.is_match(id)) && methods_allow(row, "generateContent") {
            return Some("audio");
        }
    }
    None
}

fn version(id: &str) -> String {
    static LEAD: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:gpt|gemini|veo|lyria)-([0-9]+(?:\.[0-9]+)*)"));
    static ANY: LazyLock<Regex> = LazyLock::new(|| re(r"(?:image|video|omni)-([0-9]+(?:\.[0-9]+)*)"));
    LEAD.captures(id).or_else(|| ANY.captures(id)).map_or_else(|| "0".to_owned(), |c| c[1].to_owned())
}

fn is_preferred(lane: &str, kind: &str, id: &str) -> bool {
    static MINI: LazyLock<Regex> = LazyLock::new(|| re(r"(?:^|-)mini(?:-|$)"));
    if lane == "openai-oauth" {
        return !MINI.is_match(id);
    }
    if lane == "gemini" && kind == "video" {
        return id.starts_with("gemini-omni-");
    }
    if google_lane(lane) && kind != "video" {
        static DEMOTED: LazyLock<Regex> = LazyLock::new(|| re(r"-lite-|preview|experimental"));
        return !DEMOTED.is_match(id);
    }
    true
}

/// The `major.minor` a family name carries (`gemini-3.1-flash-image` → 3.1); `None` without one.
fn family_version(pattern: &Regex, id: &str) -> Option<f64> {
    pattern.captures(id).and_then(|captures| captures.get(1)).and_then(|version| version.as_str().parse().ok())
}

fn google_image_label(id: &str) -> Option<&'static str> {
    match id {
        "gemini-2.5-flash-image" => Some("Nano Banana · Gemini 2.5 Flash Image"),
        "gemini-3.1-flash-image" => Some("Nano Banana 2 · Gemini 3.1 Flash Image"),
        "gemini-3.1-flash-lite-image" => Some("Nano Banana 2 Lite · Gemini 3.1 Flash Lite Image"),
        "gemini-3-pro-image" => Some("Nano Banana Pro · Gemini 3 Pro Image"),
        "gemini-nano-banana-2.1" => Some("Nano Banana 2.1"),
        _ => None,
    }
}

/// What a Gemini image model takes beyond the lane's set, read from its family so a new generation of
/// one is offered what its line draws: the output sizes (`imageConfig.imageSize`; Auto is the model's
/// own, 1K or the size of the image it edits), the extra-wide and extra-tall ratios of the Flash line,
/// the fourteen reference images of the newer models and, on the API, their thinking levels, the
/// Google Search they can ground a picture in (image search on the Flash line) and, on Nano Banana 3
/// and its preview or dated releases only, the documented transparent or opaque background
/// (`imageConfig.background`). The gateway is not known to pass the background on, so it is not
/// offered there.
fn google_image_controls(lane: &str, id: &str) -> Value {
    static NANO_BANANA: LazyLock<Regex> = LazyLock::new(|| re(r"^gemini-nano-banana(?:-|$)"));
    static NANO_BANANA_3: LazyLock<Regex> = LazyLock::new(|| re(r"^gemini-nano-banana-3(?:-(?:preview|[0-9][0-9-]*))*$"));
    static FLASH: LazyLock<Regex> = LazyLock::new(|| re(r"^gemini-([0-9]+(?:\.[0-9]+)?)-flash-image(?:-|$)"));
    static FLASH_LITE: LazyLock<Regex> = LazyLock::new(|| re(r"^gemini-([0-9]+(?:\.[0-9]+)?)-flash-lite-image(?:-|$)"));
    static PRO: LazyLock<Regex> = LazyLock::new(|| re(r"^gemini-([0-9]+(?:\.[0-9]+)?)-pro-image(?:-|$)"));
    let wide = || {
        let mut aspects = super::lanes::gemini_image_controls()["aspectRatio"].as_array().cloned().unwrap_or_default();
        aspects.extend(["1:4", "4:1", "1:8", "8:1"].map(|ratio| json!(ratio)));
        aspects
    };
    let at_least = |pattern: &Regex, floor: f64| family_version(pattern, id).is_some_and(|version| version >= floor);
    let (mut controls, thinking, search) = if NANO_BANANA.is_match(id) {
        (
            json!({ "aspectRatio": wide(), "resolution": ["auto", "1K", "2K", "4K"], "maxReferences": 14 }),
            json!(["auto", "minimal", "medium", "high"]),
            json!(["off", "web", "image"]),
        )
    } else if at_least(&FLASH, 3.1) {
        (
            json!({ "aspectRatio": wide(), "resolution": ["auto", "512", "1K", "2K", "4K"], "maxReferences": 14 }),
            json!(["auto", "minimal", "high"]),
            json!(["off", "web", "image"]),
        )
    } else if at_least(&FLASH_LITE, 3.1) {
        (json!({}), json!(["auto", "minimal", "high"]), Value::Null)
    } else if at_least(&PRO, 3.0) {
        (json!({ "resolution": ["auto", "1K", "2K", "4K"], "maxReferences": 14 }), Value::Null, json!(["off", "web"]))
    } else {
        (json!({}), Value::Null, Value::Null)
    };
    if lane == "gemini" {
        if !thinking.is_null() {
            controls["thinking"] = thinking;
        }
        if !search.is_null() {
            controls["search"] = search;
        }
        if NANO_BANANA_3.is_match(id) {
            controls["background"] = json!(["auto", "transparent", "opaque"]);
        }
    }
    controls
}

/// What a Grok image model takes beyond the lane's set: from Image 2.0 on, a pinned quality.
fn grok_image_controls(id: &str) -> Value {
    static VERSIONED: LazyLock<Regex> = LazyLock::new(|| re(r"^grok-imagine-image-([0-9]+(?:\.[0-9]+)?)(?:-|$)"));
    if family_version(&VERSIONED, id).is_some_and(|version| version >= 2.0) { json!({ "quality": ["auto", "low", "medium"] }) } else { json!({}) }
}

/// What each Grok video model renders. The original model edits and extends videos and takes the lane's
/// seven references; from 1.5 on the line draws 1080p, and a full model takes fourteen reference images,
/// pinned frames (a first, up to four keyframes inside the clip and a last) and up to three of the
/// account's voices, while a Lite model takes a first frame only.
fn grok_video_controls(id: &str, voices: &Value) -> Value {
    static VERSIONED: LazyLock<Regex> = LazyLock::new(|| re(r"^grok-imagine-video-([0-9]+(?:\.[0-9]+)?)(?:-|$)"));
    static LITE: LazyLock<Regex> = LazyLock::new(|| re(r"-lite(?:-|$)"));
    if !family_version(&VERSIONED, id).is_some_and(|version| version >= 1.5) {
        return json!({
            "resolution": ["480p", "720p"],
            "referenceModes": ["first_last_frame", "references"],
            "maxFrames": 1,
            "referenceLimits": { "durationRange": [1, 10] },
            "videoOperations": ["edit", "extend"],
            "extendRange": [2, 10],
        });
    };
    if LITE.is_match(id) {
        return json!({ "resolution": ["480p", "720p", "1080p"], "maxReferences": 1, "referenceModes": ["first_last_frame"], "maxFrames": 1 });
    }
    let mut controls = json!({
        "resolution": ["480p", "720p", "1080p"],
        "maxReferences": 14,
        "maxFrames": 6,
        "referenceModes": ["first_last_frame", "references"],
        "referenceLimits": { "resolution": ["480p", "720p"] },
    });
    if voices.as_array().is_some_and(|voices| !voices.is_empty()) {
        controls["voices"] = voices.clone();
        controls["maxVoices"] = json!(3);
    }
    controls
}

/// The account's voices as Studio lists them: `{ id, label }`.
fn xai_voices(row: &Value) -> Value {
    let voices: Vec<Value> = row["voices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|voice| {
            let id = voice["voice_id"].as_str().filter(|id| !id.is_empty())?;
            let label = voice["name"].as_str().filter(|name| !name.is_empty()).unwrap_or(id);
            Some(json!({ "id": id, "label": label }))
        })
        .collect();
    Value::Array(voices)
}

/// Gemini Omni: 720p unless asked (1080p and 4K are upscaled, 360p is a draft), 3 to 15 seconds, up to
/// six reference images or a first and a last frame, up to three short reference videos, and edits and
/// extensions of a video of up to 15 seconds by 3 to 10 seconds. A preview renders 720p clips of up to
/// ten seconds from images alone.
fn omni_controls(id: &str) -> Value {
    if id.contains("preview") {
        return json!({
            "resolution": ["720p"],
            "durations": [],
            "durationsByResolution": Value::Null,
            "durationRange": [3, 10],
            "maxReferences": 6,
            "referenceModes": ["first_last_frame", "references"],
            "maxFrames": 2,
        });
    }
    json!({
        "resolution": ["720p", "1080p", "4k", "360p"],
        "durations": [],
        "durationsByResolution": Value::Null,
        "durationRange": [3, 15],
        "firstLastFrameDurationRange": [3, 10],
        "maxReferences": 6,
        "referenceModes": ["first_last_frame", "references"],
        "maxFrames": 2,
        "maxVideoReferences": 3,
        "videoOperations": ["edit", "extend"],
        "extendRange": [3, 10],
    })
}

/// A Gemini speech model speaks in one of the prebuilt voices; a Lyria model composes from words, and
/// Lyria 3 and later also from up to ten pictures.
fn gemini_audio_controls(id: &str) -> Value {
    if id.starts_with("lyria-") {
        static VERSIONED: LazyLock<Regex> = LazyLock::new(|| re(r"^lyria-([0-9]+(?:\.[0-9]+)?)(?:-|$)"));
        let max_references = if family_version(&VERSIONED, id).is_some_and(|version| version >= 3.0) { 10 } else { 0 };
        return json!({ "maxReferences": max_references });
    }
    let voices: Vec<Value> = GEMINI_VOICES.iter().map(|(name, character)| json!({ "id": name, "label": format!("{name} · {character}") })).collect();
    json!({ "voices": voices, "maxReferences": 0 })
}

fn strip_models_prefix(text: &str) -> &str {
    text.strip_prefix("models/").unwrap_or(text)
}

/// Official tiers and generations stay intact; no quality ranking is inferred.
fn model_label(lane: &str, row: &Value, id: &str) -> String {
    let first = ["displayName", "display", "label", "name"].iter().find_map(|key| row.get(*key).filter(|v| truthy(Some(v))));
    let mut label = strip_models_prefix(&first.map_or_else(|| id.to_owned(), value_to_string)).to_owned();
    if grok_lane(lane) && id == XAI_SPEECH_MODEL {
        label = "Grok Speech".to_owned();
    } else if grok_lane(lane) {
        static QUALITY: LazyLock<Regex> = LazyLock::new(|| re(r"-quality$"));
        static DASH_DIGIT: LazyLock<Regex> = LazyLock::new(|| re(r"-([0-9])"));
        let mut text = id.to_owned();
        if let Some(rest) = text.strip_prefix("grok-imagine-image") {
            text = format!("Grok Imagine Image{rest}");
        } else if let Some(rest) = text.strip_prefix("grok-imagine-video") {
            text = format!("Grok Imagine Video{rest}");
        }
        let text = QUALITY.replace(&text, " Quality").into_owned();
        label = DASH_DIGIT.replace(&text, " $1").into_owned();
    } else if google_lane(lane) {
        static PREVIEW_TAIL: LazyLock<Regex> = LazyLock::new(|| re(r"-preview(?:-.*)?$"));
        if let Some(known) = google_image_label(&PREVIEW_TAIL.replace(id, "")) {
            label = known.to_owned();
        }
    } else if lane == "openai"
        && let Some((_, known, _)) = chatgpt_engine(id)
    {
        label = (*known).to_owned();
    }
    static PREVIEW: LazyLock<Regex> = LazyLock::new(|| re(r"-preview(?:-|$)"));
    static EXPERIMENTAL: LazyLock<Regex> = LazyLock::new(|| re(r"-experimental(?:-|$)"));
    if PREVIEW.is_match(id) && !label.to_lowercase().contains("preview") {
        label.push_str(" (Preview)");
    }
    if EXPERIMENTAL.is_match(id) && !label.to_lowercase().contains("experimental") {
        label.push_str(" (Experimental)");
    }
    label
}

struct Candidate {
    model: Model,
    created: f64,
    advertised_order: Option<u64>,
}

fn compare(a: &Candidate, b: &Candidate) -> Ordering {
    static UNSTABLE: LazyLock<Regex> = LazyLock::new(|| re(r"preview|experimental"));
    let unstable = |c: &Candidate| UNSTABLE.is_match(&c.model.id);
    unstable(a)
        .cmp(&unstable(b))
        .then_with(|| b.created.partial_cmp(&a.created).unwrap_or(Ordering::Equal))
        .then_with(|| locale_compare_en_numeric(&version(&b.model.id), &version(&a.model.id)))
        .then_with(|| locale_compare_en_numeric(&b.model.id, &a.model.id))
}

/// `Number(value) || 0`.
fn created_of(row: &Value) -> f64 {
    let n = to_number(row.get("created").unwrap_or(&Value::Null));
    if n.is_nan() { 0.0 } else { n }
}

/// `projectMediaModels(lane, rows)`.
pub fn project_media_models(lane: &str, rows: &[Value]) -> Projected {
    if lane == super::dreamina::DREAMINA_LANE {
        return super::dreamina::project(rows);
    }
    let mut found: [Vec<Candidate>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut seen = HashSet::new();
    // The account's voices: Grok speaks in them and its video model lends them to the people it draws.
    let voices = if grok_lane(lane) { rows.iter().find(|row| row["id"] == XAI_SPEECH_MODEL).map_or_else(|| json!([]), xai_voices) } else { json!([]) };
    for (row_index, row) in rows.iter().enumerate() {
        let raw = ["id", "name"].iter().find_map(|key| row.get(*key).filter(|v| truthy(Some(v)))).map(value_to_string).unwrap_or_default();
        let id = js_trim(strip_models_prefix(&raw)).to_owned();
        if id.is_empty() {
            continue;
        }
        let Some(kind) = kind_for(lane, row, &id) else { continue };
        if !seen.insert((kind, id.clone())) {
            continue;
        }
        let controls = if image_api_lane(lane) {
            if kind == "video" { gateway_video_controls(lane, row) } else { image_api_controls(row) }
        } else if grok_lane(lane) {
            match kind {
                "video" => grok_video_controls(&id, &voices),
                "audio" => json!({ "voices": voices, "maxReferences": 0 }),
                _ => grok_image_controls(&id),
            }
        } else if lane == "gemini" && id.starts_with("gemini-omni-") {
            omni_controls(&id)
        } else if lane == "gemini" && kind == "audio" {
            gemini_audio_controls(&id)
        } else if google_lane(lane) && kind == "image" {
            google_image_controls(lane, &id)
        } else if lane == "openai" {
            chatgpt_engine_controls(super::lanes::openai_image_controls(), &id)
        } else {
            json!({})
        };
        let advertised_order = if lane == "antigravity-oauth" && row.get("imageGeneration") == Some(&Value::Bool(true)) {
            Some(row.get("imageGenerationOrder").and_then(Value::as_u64).unwrap_or(row_index as u64))
        } else {
            None
        };
        let description = if lane == "acp-antigravity" {
            row.get("description").and_then(Value::as_str).map(js_trim).filter(|d| !d.is_empty()).map(str::to_owned)
        } else if lane == "openai" {
            chatgpt_engine(&id).map(|(_, _, description)| (*description).to_owned())
        } else {
            None
        };
        let brand = if image_api_lane(lane) { listed_brand(lane, row) } else { None };
        let model = Model { label: model_label(lane, row, &id), id, controls, description, request_model: None, brand };
        let slot = match kind {
            "video" => 1,
            "audio" => 2,
            _ => 0,
        };
        found[slot].push(Candidate { model, created: created_of(row), advertised_order });
    }
    let [image, video, audio] = found;
    let mut result = Projected::default();
    for (kind, mut candidates) in [("image", image), ("video", video), ("audio", audio)] {
        if candidates.iter().any(|c| c.advertised_order.is_some()) {
            candidates.sort_by(|a, b| match (a.advertised_order, b.advertised_order) {
                (Some(ao), Some(bo)) => ao.cmp(&bo),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => compare(a, b),
            });
        } else {
            candidates.sort_by(compare);
            if let Some(at) = candidates.iter().position(|c| is_preferred(lane, kind, &c.model.id)).filter(|at| *at > 0) {
                let preferred = candidates.remove(at);
                candidates.insert(0, preferred);
            }
        }
        *result.of_mut(kind) = candidates.into_iter().map(|c| c.model).collect();
    }
    if lane == "openai-oauth" {
        // The account catalog lists orchestrators, not image engines: the engines run under the first one.
        result.image = result.image.first().map_or_else(Vec::new, |orchestrator| {
            CHATGPT_ENGINES
                .iter()
                .map(|(id, label, description)| Model {
                    id: (*id).to_owned(),
                    label: (*label).to_owned(),
                    description: Some((*description).to_owned()),
                    request_model: Some(orchestrator.id.clone()),
                    controls: chatgpt_engine_controls(super::lanes::chatgpt_image_controls(), id),
                    brand: None,
                })
                .collect()
        });
    }
    result
}

/// `MESSAGES[code]` of `catalog-errors.mjs`.
pub fn catalog_message(code: &str) -> Option<&'static str> {
    Some(match code {
        "MEDIA_BILLING_BLOCKED" => "API credits exhausted or spending limit reached. Check provider billing.",
        "MEDIA_AUTH_REJECTED" => "Authentication failed. Check the API key or reconnect the account.",
        "MEDIA_ACCESS_DENIED" => "Model catalog access denied. Check account permissions.",
        "MEDIA_RATE_LIMITED" => "Too many requests. Wait a moment and retry.",
        "MEDIA_CATALOG_TIMEOUT" => "Model catalog request timed out. Retry after checking the connection.",
        "MEDIA_CATALOG_UNAVAILABLE" => "Model catalog unavailable. Retry after checking the provider connection.",
        _ => return None,
    })
}

/// A catalog request's failure: the code a caller set (`catalogHttpError`) or the error's name.
#[derive(Debug, Clone, Default)]
pub struct CatalogFailure {
    pub code: Option<String>,
    pub timed_out: bool,
    /// Optional plain-language diagnostic authored by Mixdog (e.g. an ACP readiness failure);
    /// HTTP provider fetches leave this `None` so raw upstream error strings are never surfaced.
    pub message: Option<String>,
}

/// `catalogDiagnostic(error)`: the safe `(code, message)`.
pub fn catalog_diagnostic(failure: &CatalogFailure) -> (&'static str, &'static str) {
    const KNOWN: [&str; 6] =
        ["MEDIA_BILLING_BLOCKED", "MEDIA_AUTH_REJECTED", "MEDIA_ACCESS_DENIED", "MEDIA_RATE_LIMITED", "MEDIA_CATALOG_TIMEOUT", "MEDIA_CATALOG_UNAVAILABLE"];
    let code = match failure.code.as_deref() {
        Some(code) if KNOWN.contains(&code) => KNOWN.iter().find(|k| **k == code).copied().unwrap_or("MEDIA_CATALOG_UNAVAILABLE"),
        _ if failure.timed_out => "MEDIA_CATALOG_TIMEOUT",
        _ => "MEDIA_CATALOG_UNAVAILABLE",
    };
    (code, catalog_message(code).unwrap_or_default())
}

/// `catalogHttpError(status, text)`'s code.
pub fn catalog_http_code(status: u16, text: &str) -> &'static str {
    static BILLING: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)credit|spending limit|billing|insufficient_quota|payment required|account suspended"));
    let meta = super::upstream::google_error_meta(text);
    if meta.capacity_exhausted {
        return if status == 429 { "MEDIA_RATE_LIMITED" } else { "MEDIA_CATALOG_UNAVAILABLE" };
    }
    if status == 429 && meta.is_google_quota_or_retry() {
        return "MEDIA_RATE_LIMITED";
    }
    if status == 402 || meta.billing_disabled || BILLING.is_match(text) {
        return "MEDIA_BILLING_BLOCKED";
    }
    if status == 429 {
        return "MEDIA_RATE_LIMITED";
    }
    match status {
        401 => "MEDIA_AUTH_REJECTED",
        403 => "MEDIA_ACCESS_DENIED",
        408 | 504 => "MEDIA_CATALOG_TIMEOUT",
        _ => "MEDIA_CATALOG_UNAVAILABLE",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_openai_gpt_image_engines_advertise_only_standard_sizes() {
        let rows = [
            json!({"id": "gpt-image-1", "created": 1}),
            json!({"id": "gpt-image-1-mini", "created": 2}),
            json!({"id": "gpt-image-1.5", "created": 3}),
            json!({"id": "gpt-image-2", "created": 4}),
        ];
        let projected = project_media_models("openai", &rows);
        let sizes = |id: &str| projected.image.iter().find(|m| m.id == id).unwrap().controls["size"].clone();
        let standard = json!(["auto", "1024x1024", "1536x1024", "1024x1536"]);
        assert_eq!(sizes("gpt-image-1"), standard);
        assert_eq!(sizes("gpt-image-1-mini"), standard);
        assert_eq!(sizes("gpt-image-1.5"), standard);
        assert!(sizes("gpt-image-2").as_array().unwrap().contains(&json!("2048x2048")));
    }

    #[test]
    fn lyria_3_models_advertise_pictures_and_xai_speech_advertises_none() {
        let gemini_rows = [
            json!({"name": "models/lyria-3-clip-preview", "supportedGenerationMethods": ["generateContent"]}),
            json!({"name": "models/lyria-3-pro-preview", "supportedGenerationMethods": ["generateContent"]}),
            json!({"name": "models/lyria-2", "supportedGenerationMethods": ["generateContent"]}),
        ];
        let projected = project_media_models("gemini", &gemini_rows);
        let max_refs = |id: &str| projected.audio.iter().find(|m| m.id == id).unwrap().controls["maxReferences"].clone();
        assert_eq!(max_refs("lyria-3-clip-preview"), json!(10));
        assert_eq!(max_refs("lyria-3-pro-preview"), json!(10));
        assert_eq!(max_refs("lyria-2"), json!(0));

        let xai_rows = [json!({"id": XAI_SPEECH_MODEL, "voices": [{"voice_id": "eve", "name": "Eve"}]})];
        let xai = project_media_models("xai", &xai_rows);
        assert_eq!(xai.audio[0].controls["maxReferences"], json!(0));
    }

    #[test]
    fn gateway_model_id_listed_for_both_image_and_video_keeps_both_rows() {
        let rows = [
            json!({"id": "vendor/shared", "architecture": {"output_modalities": ["image"]}}),
            json!({"id": "vendor/shared", "studioKind": "video", "supported_durations": [4, 8]}),
            json!({"id": "vendor/shared", "studioKind": "video", "supported_durations": [4, 8]}),
        ];
        let projected = project_media_models("openrouter", &rows);
        assert_eq!(projected.image.len(), 1);
        assert_eq!(projected.video.len(), 1);
        assert_eq!(projected.image[0].id, "vendor/shared");
        assert_eq!(projected.video[0].id, "vendor/shared");
    }

    #[test]
    fn video_catalog_advertises_conditional_reference_and_frame_limits() {
        let grok = project_media_models("xai", &[json!({"id": "grok-imagine-video"}), json!({"id": "grok-imagine-video-1.5"})]);
        let orig = grok.video.iter().find(|m| m.id == "grok-imagine-video").unwrap();
        let v15 = grok.video.iter().find(|m| m.id == "grok-imagine-video-1.5").unwrap();
        assert_eq!(orig.controls["referenceLimits"], json!({"durationRange": [1, 10]}));
        assert_eq!(v15.controls["referenceLimits"], json!({"resolution": ["480p", "720p"]}));

        let gemini = project_media_models("gemini", &[json!({"name": "models/gemini-omni-flash"})]);
        assert_eq!(gemini.video[0].controls["firstLastFrameDurationRange"], json!([3, 10]));
    }

    #[test]
    fn only_nano_banana_3_on_the_api_key_lane_offers_a_background_and_its_cutout() {
        let ids = [
            "gemini-nano-banana-3",
            "gemini-nano-banana-2.1",
            "gemini-nano-banana-4",
            "gemini-nano-banana-3.5",
            "gemini-nano-banana-3-lite",
            "gemini-3.1-flash-image",
            "gemini-3-pro-image",
            "gemini-nano-banana-3-preview",
            "gemini-nano-banana-3-preview-12-2026",
            "gemini-nano-banana-3-001",
        ];
        let rows = ids.map(|id| json!({"name": format!("models/{id}"), "supportedGenerationMethods": ["generateContent"]}));
        let effective = |lane: &str, id: &str| {
            let mut controls = crate::media::lanes::gemini_image_controls();
            let projected = project_media_models(lane, &rows);
            for (key, value) in projected.image.iter().find(|m| m.id == id).unwrap().controls.as_object().unwrap() {
                controls[key] = value.clone();
            }
            controls
        };
        let banana = effective("gemini", "gemini-nano-banana-3");
        assert_eq!(banana["background"], json!(["auto", "transparent", "opaque"]));
        assert!(super::super::edits::offered("gemini", &banana).get("cutout").is_some());
        for id in &ids[1..7] {
            assert!(effective("gemini", id).get("background").is_none(), "{id} has no background setting");
        }
        for id in &ids[7..] {
            assert_eq!(effective("gemini", id)["background"], banana["background"], "{id} is a release of Nano Banana 3");
        }
        let gateway = effective("antigravity-oauth", "gemini-nano-banana-3");
        assert!(gateway.get("background").is_none(), "the gateway is not known to pass the background on");
        assert!(super::super::edits::offered("antigravity-oauth", &gateway).get("cutout").is_none());
    }
}
