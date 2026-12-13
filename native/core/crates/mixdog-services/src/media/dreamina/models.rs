//! The CLI's model rows as Studio offers them: each model's controls, the mode a generation's references run in,
//! and the flags its options become.

use mixdog_js::locale_compare_en_numeric;
use serde_json::{Map, Value, json};

use super::{Counts, value_text};
use crate::media::catalog::{Model, Projected};

/// Prompt-only modes first, then frames, then any references.
const IMAGE_MODES: [&str; 2] = ["t2i", "i2i"];
const VIDEO_MODES: [&str; 3] = ["t2v", "first_last_frame", "m2v"];
const AUDIO_MODES: [&str; 2] = ["tts", "music"];
/// Studio option → the CLI flag that carries it.
const OPTION_FLAGS: [(&str, &str); 6] = [
    ("aspectRatio", "--ratio"),
    ("resolution", "--resolution"),
    ("quality", "--quality"),
    ("background", "--background"),
    ("duration", "--duration"),
    ("count", "--count"),
];
/// The modes a video's references can run in, as a choice Studio offers.
const REFERENCE_MODES: [&str; 2] = ["first_last_frame", "m2v"];
/// The value that leaves a setting the model does not require to Dreamina.
const AUTO: &str = "auto";

fn flag<'a>(mode: &'a Value, name: &str) -> Option<&'a Value> {
    mode["flags"].as_array()?.iter().find(|entry| entry["flag"] == name)
}

fn listed(flag: &Value) -> Vec<String> {
    flag["values"].as_array().map(|values| values.iter().map(value_text).filter(|value| !value.is_empty()).collect()).unwrap_or_default()
}

/// Whether `value` asks for no flag: "auto" on one the model does not require and does not list itself.
fn leaves_to_dreamina(flag: &Value, value: &str) -> bool {
    value == AUTO && flag["required"] != true && !listed(flag).iter().any(|listed| listed == AUTO)
}

/// How many references of `media` (image, video or audio) a mode takes at most.
fn capacity(mode: &Value, media: &str) -> i64 {
    let refs = &mode["references"];
    let typed = refs["types"].as_array().into_iter().flatten().find(|entry| entry["mediaType"] == media);
    typed.map_or(0, |entry| entry["max"].as_i64().unwrap_or(0).min(refs["max"].as_i64().unwrap_or(0)))
}

/// Whether a mode takes exactly these references: as many in all as it allows, of each type as many as
/// that type allows, and only one of the types of each set it keeps apart (`mutuallyExclusiveTypes`, and from
/// CLI 1.5 each of `mutuallyExclusiveTypeGroups`).
fn accepts(mode: &Value, counts: Counts) -> bool {
    let refs = &mode["references"];
    let total = counts.total() as i64;
    if total < refs["min"].as_i64().unwrap_or(0) || total > refs["max"].as_i64().unwrap_or(0) {
        return false;
    }
    let mut apart = std::iter::once(&refs["mutuallyExclusiveTypes"]).chain(refs["mutuallyExclusiveTypeGroups"].as_array().into_iter().flatten());
    if apart.any(|group| group.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|media| counts.of(media) > 0).count() > 1) {
        return false;
    }
    ["image", "video", "audio"].into_iter().all(|media| {
        let given = counts.of(media) as i64;
        given == 0
            || refs["types"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|entry| entry["mediaType"] == media && entry["min"].as_i64().unwrap_or(0) <= given && given <= entry["max"].as_i64().unwrap_or(0))
    })
}

/// Whether Studio offers a mode: an image or a video mode with no scenario of its own, or any audio
/// mode (an audio model's scenarios are what it does).
fn offered(row: &Value, mode: &Value) -> bool {
    row["type"] == "audio" || mode.get("scenario").is_none_or(Value::is_null)
}

/// Whether an audio mode reads the words in a voice from the model's list: one that names the voice (by
/// `--voice-name` up to CLI 1.4, by a required `--voice-id` from 1.5), or plain speech that takes no references
/// a voice could come from.
fn reads_in_voice(row: &Value, mode: &Value) -> bool {
    row["type"] == "audio"
        && (flag(mode, "--voice-name").is_some()
            || flag(mode, "--voice-id").is_some_and(|voice| voice["required"] == true)
            || mode["references"]["max"].as_i64().unwrap_or(0) == 0)
}

pub(super) fn voice_only(row: &Value) -> bool {
    let modes: Vec<&Value> = row["modes"].as_array().into_iter().flatten().filter(|mode| offered(row, mode)).collect();
    !modes.is_empty() && modes.iter().all(|mode| reads_in_voice(row, mode))
}

/// The mode a generation with these references runs in: the reference mode the user chose when it
/// takes them, else one reference image is a video's first frame, two its first and last frames, more
/// (or any video or audio clip) a multi-reference generation. Speech in a chosen voice reads the text in
/// it; without one, the voice comes from the references or the words.
pub fn mode_for<'a>(row: &'a Value, counts: Counts, chosen: Option<&str>, voiced: bool) -> Option<&'a Value> {
    let modes = row["modes"].as_array()?;
    let order: &[&str] = match row["type"].as_str() {
        Some("video") => &VIDEO_MODES,
        Some("audio") => &AUDIO_MODES,
        _ => &IMAGE_MODES,
    };
    let pick = |fits: &dyn Fn(&&Value) -> bool| {
        if let Some(chosen) = chosen.filter(|_| counts.total() > 0)
            && let Some(mode) = modes.iter().filter(|mode| fits(mode)).find(|mode| mode["name"] == chosen)
        {
            return Some(mode);
        }
        order.iter().find_map(|name| modes.iter().filter(|mode| fits(mode)).find(|mode| mode["name"] == *name)).or_else(|| modes.iter().find(|mode| fits(mode)))
    };
    let fits = |mode: &&Value| offered(row, mode) && accepts(mode, counts);
    // A chosen voice goes first to a mode that reads in it, else to one for which a voice is optional.
    pick(&|mode| fits(mode) && reads_in_voice(row, mode) == voiced).or_else(|| pick(&|mode| voiced && fits(mode) && flag(mode, "--voice-id").is_some()))
}

/// The value a forbidden combination names for one parameter (`string_value`, `int_value`, …).
fn combination_value(entry: &Value) -> String {
    entry.as_object().into_iter().flatten().find(|(key, _)| key.ends_with("_value")).map(|(_, value)| value_text(value)).unwrap_or_default()
}

/// The combination of chosen flags the mode refuses, worded for the tile.
fn forbidden(mode: &Value, flags: &[String]) -> Option<String> {
    let combinations = match &mode["forbiddenParamCombinations"] {
        Value::Array(list) => list.iter().collect(),
        Value::Object(_) => vec![&mode["forbiddenParamCombinations"]],
        _ => Vec::new(),
    };
    combinations.into_iter().find_map(|combination| {
        let pairs: Vec<(String, String)> =
            combination.as_object()?.iter().map(|(param, entry)| (param.clone(), combination_value(entry))).filter(|(_, value)| !value.is_empty()).collect();
        let chosen = |param: &str, value: &str| flags.iter().any(|flag| *flag == format!("--{param}={value}"));
        (!pairs.is_empty() && pairs.iter().all(|(param, value)| chosen(param, value))).then(|| {
            let named: Vec<String> = pairs.iter().map(|(param, value)| format!("{param} {value}")).collect();
            format!("This model does not take {} with these references.", named.join(" and "))
        })
    })
}

/// The durations a mode offers: a list of lengths, or a continuous range.
fn durations(flag: &Value) -> Option<(&'static str, Value)> {
    if let Some(values) = flag["values"].as_array() {
        let lengths: Vec<i64> = values.iter().filter_map(|value| value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())).collect();
        return (!lengths.is_empty()).then(|| ("durations", json!(lengths)));
    }
    let (min, max) = (flag["min"].as_i64()?, flag["max"].as_i64()?);
    match flag["step"].as_i64().filter(|step| *step > 1) {
        Some(step) => Some(("durations", json!((min..=max).step_by(step as usize).collect::<Vec<_>>()))),
        None => Some(("durationRange", json!([min, max]))),
    }
}

/// A model's Studio controls: what its prompt-only mode offers, the most references of each type any of
/// its modes takes and how many its omni reference takes in all, the ways a video takes its pictures with
/// the most frames it pins, and the voices speech reads in.
fn controls(row: &Value) -> Value {
    let modes: Vec<&Value> = row["modes"].as_array().into_iter().flatten().filter(|mode| offered(row, mode)).collect();
    let mut controls = Map::new();
    if let Some(base) = mode_for(row, Counts::default(), None, false).or_else(|| modes.first().copied()) {
        for (option, name) in OPTION_FLAGS {
            let Some(declared) = flag(base, name) else { continue };
            if option == "duration" {
                if let Some((key, value)) = durations(declared) {
                    controls.insert(key.into(), value);
                }
                continue;
            }
            if option == "count" {
                if let Some(max) = declared["max"].as_i64().filter(|max| *max > 1) {
                    controls.insert("maxCount".into(), json!(max));
                }
                continue;
            }
            let mut values = listed(declared);
            if !values.is_empty() {
                // A setting the model does not require is Dreamina's own choice until one is picked, as on its site.
                if leaves_to_dreamina(declared, AUTO) {
                    values.insert(0, AUTO.to_owned());
                }
                controls.insert(option.into(), json!(values));
            }
        }
    }
    // A model that names no background of its own makes no transparent pictures: one asked for is cut out from
    // its background once made, at the price of a cutout.
    if row["type"] == "image" && !controls.contains_key("background") {
        controls.insert("background".into(), json!(["auto", "transparent"]));
        controls.insert("backgroundByCutout".into(), json!(true));
    }
    if let Some(reworks) = row.get("reworks").filter(|reworks| reworks.as_array().is_some_and(|reworks| !reworks.is_empty())) {
        controls.insert("reworks".into(), reworks.clone());
    }
    let most = |media: &str| modes.iter().map(|mode| capacity(mode, media)).max().unwrap_or(0);
    controls.insert("maxReferences".into(), json!(most("image")));
    for (key, media) in [("maxVideoReferences", "video"), ("maxAudioReferences", "audio")] {
        if most(media) > 0 {
            controls.insert(key.into(), json!(most(media)));
        }
    }
    // Omni reference may take fewer files in all than its types add up to: Seedance 2.0 takes 9, 3 and 3 within 12.
    let within = modes.iter().filter(|mode| mode["name"] == "m2v").find_map(|mode| {
        let total = mode["references"]["max"].as_i64().unwrap_or(0);
        let types: i64 = ["image", "video", "audio"].into_iter().map(|media| capacity(mode, media)).sum();
        (total < types).then_some(total)
    });
    if let Some(total) = within {
        controls.insert("maxTotalReferences".into(), json!(total));
    }
    let reference_modes: Vec<&str> = REFERENCE_MODES.into_iter().filter(|name| modes.iter().any(|mode| mode["name"] == *name)).collect();
    if row["type"] == "video" && !reference_modes.is_empty() {
        controls.insert("referenceModes".into(), json!(reference_modes));
        let frames = modes.iter().filter(|mode| mode["name"] == "first_last_frame").map(|mode| capacity(mode, "image")).max().unwrap_or(0);
        if frames > 0 {
            controls.insert("maxFrames".into(), json!(frames));
        }
    }
    if let Some(voices) = row.get("voices").filter(|voices| voices.as_array().is_some_and(|voices| !voices.is_empty())) {
        controls.insert("voices".into(), voices.clone());
    }
    // Speech that reads only in a listed voice has no choice of none, even if its voice list failed to load.
    if !modes.is_empty() && modes.iter().all(|mode| reads_in_voice(row, mode)) {
        controls.insert("voiceRequired".into(), json!(true));
    }
    Value::Object(controls)
}

/// A voice's tags as words: its gender, age and language as the service files them.
fn voice_tag(value: &str) -> Option<&'static str> {
    Some(match value {
        "男" => "Male",
        "女" => "Female",
        "幼儿" => "Child",
        "少年" => "Teen",
        "青年" => "Young adult",
        "中年" => "Middle-aged",
        "老年" => "Senior",
        "英文" => "English",
        "中文" => "Chinese",
        "日文" => "Japanese",
        "韩文" => "Korean",
        _ => return None,
    })
}

/// One `voice list` entry as Studio lists it: `{ id, label }`, the label its name and readable tags.
pub(super) fn voice_entry(voice: &Value) -> Option<Value> {
    let id = voice["voiceId"].as_str().filter(|id| !id.is_empty())?;
    let name = voice["voiceName"].as_str().filter(|name| !name.is_empty()).unwrap_or(id);
    let tags = voice["tags"].as_object().into_iter().flatten().filter_map(|(_, value)| value.as_str().and_then(voice_tag));
    let label = std::iter::once(name).chain(tags).collect::<Vec<_>>().join(" · ");
    Some(json!({ "id": id, "label": label }))
}

/// Takes the resolutions only a VIP plan renders off every mode of the rows.
pub(super) fn without_vip_resolutions(rows: &mut [Value]) {
    for mode in rows.iter_mut().filter_map(|row| row["modes"].as_array_mut()).flatten() {
        let vip: Vec<String> = match &mode["vipResolutions"] {
            Value::Array(values) => values.iter().map(value_text).collect(),
            Value::String(value) => vec![value.trim().to_owned()],
            _ => continue,
        };
        let Some(flags) = mode["flags"].as_array_mut() else { continue };
        for entry in flags.iter_mut().filter(|entry| entry["flag"] == "--resolution") {
            if let Some(values) = entry["values"].as_array_mut() {
                values.retain(|value| !vip.contains(&value_text(value)));
            }
        }
    }
}

/// The CLI's model rows as Studio models, each under its line: the lines in the order the CLI first lists
/// them, each newest first.
pub fn project(rows: &[Value]) -> Projected {
    let mut projected = Projected::default();
    for row in rows {
        let Some(id) = row["model"].as_str().filter(|id| !id.is_empty()) else { continue };
        let label = row["displayName"].as_str().filter(|label| !label.is_empty()).unwrap_or(id).to_owned();
        let model = Model { id: id.to_owned(), label, controls: controls(row), description: None, request_model: None, brand: None };
        match row["type"].as_str() {
            Some("image") => projected.image.push(model),
            Some("video") => projected.video.push(model),
            Some("audio") => projected.audio.push(model),
            _ => {}
        }
    }
    for models in [&mut projected.image, &mut projected.video, &mut projected.audio] {
        name_lines(models);
        newest_first(models);
    }
    projected
}

/// A model's line as its name gives it, the CLI naming no maker: the words before its version, without the
/// service's own name ("Dreamina Seedance 2.5 Flash" is Seedance), or the whole name when it has no version.
fn named_line(label: &str) -> String {
    let words: Vec<&str> = label.split_whitespace().collect();
    let words = words.strip_prefix(&["Dreamina"]).filter(|rest| !rest.is_empty()).unwrap_or(&words);
    let line: Vec<&str> = words.iter().copied().take_while(|word| version_word(word).is_none()).collect();
    if line.is_empty() { words.join(" ") } else { line.join(" ") }
}

/// A word of a model's name as the version it is, without its "v" ("v3" is 3); `None` for any other word.
fn version_word(word: &str) -> Option<&str> {
    let digits = word.strip_prefix(['v', 'V']).unwrap_or(word);
    digits.starts_with(|c: char| c.is_ascii_digit()).then_some(digits)
}

/// Every model's line, a line that extends a shorter one of the same kind being that one: "Nano Banana Pro"
/// is a Nano Banana, "Grok Imagine Video 1.5" a Grok Imagine.
fn name_lines(models: &mut [Model]) {
    let named: Vec<String> = models.iter().map(|model| named_line(&model.label)).collect();
    for (model, line) in models.iter_mut().zip(&named) {
        let shortest = named.iter().filter(|other| line.starts_with(&format!("{other} "))).min_by_key(|other| other.len());
        model.brand = Some(shortest.unwrap_or(line).clone());
    }
}

/// Each line's models together where the CLI first lists the line, newest first. Dreamina gives no release
/// dates, so a line's versions order its releases; a name without one follows the ones with one.
fn newest_first(models: &mut [Model]) {
    let mut lines: Vec<Option<String>> = Vec::new();
    for model in models.iter() {
        if !lines.contains(&model.brand) {
            lines.push(model.brand.clone());
        }
    }
    let line = |model: &Model| lines.iter().position(|known| *known == model.brand);
    models.sort_by(|a, b| line(a).cmp(&line(b)).then_with(|| locale_compare_en_numeric(named_version(&b.label), named_version(&a.label))));
}

/// The version a model's name carries; empty without one.
fn named_version(label: &str) -> &str {
    label.split_whitespace().find_map(version_word).unwrap_or_default()
}

/// The flags a generation's options become in `mode`. A flag the mode does not declare is set by its
/// sources (a video's first frame sets its shape); a value the mode does not offer is refused.
pub(in crate::media) fn option_flags(mode: &Value, kind: &str, options: &Value) -> Result<Vec<String>, String> {
    let mut flags = Vec::new();
    for (option, name) in OPTION_FLAGS {
        if option == "duration" && kind == "image" {
            continue;
        }
        let Some(declared) = flag(mode, name) else { continue };
        let value = options.get(option).map(value_text).unwrap_or_default();
        if value.is_empty() || leaves_to_dreamina(declared, &value) {
            continue;
        }
        let offered = listed(declared);
        let in_range = || {
            let number = value.parse::<i64>().ok();
            number.is_some_and(|number| declared["min"].as_i64().is_none_or(|min| number >= min) && declared["max"].as_i64().is_none_or(|max| number <= max))
        };
        let allowed = if offered.is_empty() { in_range() } else { offered.contains(&value) };
        if !allowed {
            return Err(format!("{value} is not offered for {} by this model.", name.trim_start_matches('-')));
        }
        flags.push(format!("{name}={value}"));
    }
    match forbidden(mode, &flags) {
        Some(refusal) => Err(refusal),
        None => Ok(flags),
    }
}
