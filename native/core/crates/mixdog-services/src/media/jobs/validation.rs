use std::sync::Arc;

use base64::Engine as _;
use serde_json::{Value, json};

use super::super::dreamina;
use super::super::store::MediaStore;
use super::{MAX_GENERATED_MEDIA_BYTES, MAX_REFERENCE_BYTES, MediaClip, MediaFailure, Reference, ResolvedMedia};

/// The job's reference list: absent (or null) is none; anything else must be a list of `{ base64 | ref, name? }` the model can take.
/// Every malformed entry and every entry past `max` is a blocker, all named at once, and the job does not start.
pub(super) fn references_of(value: Option<&Value>, max: usize) -> Result<Vec<Reference>, MediaFailure> {
    use mixdog_image_egress::{NotSent, Reason, Refusal};
    let entries = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => {
            return Err(MediaFailure::new("Nothing was sent. The reference images must be given as a list. Fix it and try again.", "MEDIA_REFERENCE_INVALID"));
        }
    };
    let mut references = Vec::new();
    let mut blockers = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        match Reference::from_json(entry) {
            Some(reference) => {
                if index >= max {
                    blockers.push(Refusal::new(super::super::references::reference_origin(index, &reference), Reason::OverCount { limit: max as u32 }));
                }
                references.push(reference);
            }
            None => {
                let name = entry.get("name").and_then(Value::as_str).unwrap_or_default();
                blockers.push(Refusal::new(
                    super::super::references::reference_origin(index, &Reference { name: name.to_owned(), ..Reference::base64("") }),
                    Reason::MalformedDataUrl,
                ));
            }
        }
    }
    if blockers.is_empty() {
        return Ok(references);
    }
    let not_sent = NotSent::new(blockers);
    let code =
        if not_sent.blockers.iter().all(|b| matches!(b.reason, Reason::OverCount { .. })) { "MEDIA_TOO_MANY_REFERENCES" } else { "MEDIA_REFERENCE_INVALID" };
    let mut failure = MediaFailure::new(not_sent.message(), code);
    failure.refusal = Some(Box::new(not_sent));
    Err(failure)
}

/// The blockers of a refused job as its snapshot carries them (`imageRefusal`): each reference by its place in the job's list and
/// its name, with the sentence that says what is wrong and what to do.
pub(in crate::media) fn refusal_json(not_sent: &mixdog_image_egress::NotSent) -> Value {
    let blockers: Vec<Value> = not_sent
        .blockers
        .iter()
        .map(|blocker| json!({ "reference": blocker.origin.part_path[0], "name": blocker.origin.display_name, "message": blocker.message() }))
        .collect();
    json!({ "blockers": blockers, "message": not_sent.message() })
}

pub(super) async fn validate_references(references: &mut [Reference]) -> Result<(), MediaFailure> {
    use super::super::references::{ReferenceSource, reference_origin};
    use mixdog_core_api::domain::image_supply::{SupplyError, data_url_payload, installed};
    use mixdog_image_egress::{NotSent, Outcome, Reason, Refusal};

    let unavailable =
        |why: &str| MediaFailure::new(format!("Nothing was sent. The reference images could not be checked ({why})."), "MEDIA_REFERENCE_UNAVAILABLE");
    let mut blockers = Vec::new();
    for (index, reference) in references.iter_mut().enumerate() {
        let source = match &reference.source {
            ReferenceSource::Base64(data) => {
                let payload = if data.starts_with("data:") { data_url_payload(data) } else { Some(data.as_str()) };
                match payload {
                    None | Some("") => Err(Reason::MalformedDataUrl),
                    Some(payload) if payload.len() > MAX_REFERENCE_BYTES.div_ceil(3) * 4 => Err(Reason::TooLarge),
                    Some(payload) => Ok((payload, false)),
                }
            }
            ReferenceSource::Stored(digest) => Ok((digest.as_str(), true)),
        };
        let (data, stored) = match source {
            Ok(source) => source,
            Err(reason) => {
                blockers.push(Refusal::new(reference_origin(index, reference), reason));
                continue;
            }
        };
        let supply = installed().ok_or_else(|| unavailable("image storage is not available"))?;
        let manifest = if stored { supply.stored(data).await } else { supply.inline(data).await };
        let reason = match manifest {
            Ok(manifest) if manifest.encoded_len > MAX_REFERENCE_BYTES as u64 => Reason::TooLarge,
            Ok(manifest) => match manifest.outcome {
                Outcome::Accepted { .. } => {
                    // Keep the validated vault identity so egress does not re-import the inline payload.
                    reference.source = ReferenceSource::Stored(manifest.original);
                    continue;
                }
                Outcome::Refused { text } => Reason::ImportRefused(text),
            },
            Err(SupplyError::Missing) => Reason::Missing,
            Err(SupplyError::Corrupt) => Reason::Corrupt,
            Err(SupplyError::NotAnImage(_)) => Reason::MalformedDataUrl,
            Err(SupplyError::Unavailable(why)) => return Err(unavailable(&why)),
        };
        blockers.push(Refusal::new(reference_origin(index, reference), reason));
    }
    if blockers.is_empty() {
        return Ok(());
    }
    let refusal = NotSent::new(blockers);
    let mut failure = MediaFailure::new(refusal.message(), "MEDIA_REFERENCE_INVALID");
    failure.refusal = Some(Box::new(refusal));
    Err(failure)
}

fn clip_kind(mime: &str) -> Option<&'static str> {
    let mime = mime.to_ascii_lowercase();
    if mime.starts_with("video/") {
        Some("video")
    } else if mime.starts_with("audio/") {
        Some("audio")
    } else {
        None
    }
}

/// The job's clips: absent (or null) is none; anything else is a list of `{ assetId }` (a video or an
/// audio clip of the studio) or `{ base64, mime, name? }` (a picked file). The first entry that cannot
/// be used refuses the job, by its place in the list.
pub(super) async fn clips_of(store: &Arc<MediaStore>, value: Option<&Value>) -> Result<Vec<MediaClip>, MediaFailure> {
    let entries = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return Err(MediaFailure::new("Nothing was sent. The clips must be given as a list. Fix it and try again.", "MEDIA_REFERENCE_INVALID")),
    };
    let refused = |index: usize, why: &str| MediaFailure::new(format!("Nothing was sent. Clip {} {why}", index + 1), "MEDIA_REFERENCE_INVALID");
    let mut clips = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
        let name = text("name").unwrap_or_default().to_owned();
        if let Some(id) = text("assetId") {
            let owned = id.to_owned();
            let read =
                store.run(move |store| store.read_original(&owned, MAX_GENERATED_MEDIA_BYTES as u64)).await.and_then(|read| read).map_err(
                    |error| match error {
                        super::super::store::MediaError::TooLarge => refused(index, "is larger than a studio file can be."),
                        other => MediaFailure::new(format!("Nothing was sent. Clip {} could not be read: {other}", index + 1), "MEDIA_REFERENCE_UNAVAILABLE"),
                    },
                )?;
            let Some((asset, bytes)) = read else { return Err(refused(index, "is no longer in the studio.")) };
            let mime = asset["mime"].as_str().unwrap_or_default().to_owned();
            let kind = match (asset["kind"].as_str(), clip_kind(&mime)) {
                (Some("video"), Some("video")) => "video",
                (Some("audio"), Some("audio")) => "audio",
                _ => return Err(refused(index, "is not a video or an audio clip.")),
            };
            let name = if name.is_empty() { asset["id"].as_str().unwrap_or_default().to_owned() } else { name };
            clips.push(MediaClip { kind, mime, name, bytes: bytes.into(), asset: Some(asset) });
            continue;
        }
        let (Some(data), Some(mime)) = (text("base64"), text("mime")) else { return Err(refused(index, "names neither a studio file nor a picked one.")) };
        let Some(kind) = clip_kind(mime) else { return Err(refused(index, "is not a video or an audio file.")) };
        if data.len() > MAX_GENERATED_MEDIA_BYTES.div_ceil(3) * 4 {
            return Err(refused(index, "is larger than a studio file can be."));
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| refused(index, "could not be read."))?;
        clips.push(MediaClip { kind, mime: mime.to_ascii_lowercase(), name, bytes: bytes.into(), asset: None });
    }
    Ok(clips)
}

/// Each choice an option names: its key, and the control listing the values the model takes.
pub(in crate::media) const CHOICES: [(&str, &str); 11] = [
    ("aspectRatio", "aspectRatio"),
    ("resolution", "resolution"),
    ("size", "size"),
    ("quality", "quality"),
    ("background", "background"),
    ("thinking", "thinking"),
    ("audio", "audio"),
    ("format", "format"),
    ("search", "search"),
    ("referenceMode", "referenceModes"),
    ("videoOperation", "videoOperations"),
];

/// Refuses a choice the model's controls do not list, whichever way the run was started: the lane would be sent a
/// setting the model does not take. A Dreamina rework is in no catalog and takes its own settings, checked where it
/// runs; `auto` is no choice, every lane leaves it to the model.
pub(super) fn check_choices(resolved: &ResolvedMedia, options: &Value) -> Result<(), MediaFailure> {
    if resolved.lane == dreamina::DREAMINA_LANE && dreamina::is_edit(&resolved.model) {
        return Ok(());
    }
    for (key, control) in CHOICES {
        let Some(value) =
            options.get(key).filter(|value| !value.is_null()).map(mixdog_js::value_to_string).filter(|value| !value.is_empty() && value != "auto")
        else {
            continue;
        };
        if !resolved.controls[control].as_array().is_some_and(|listed| listed.iter().any(|entry| entry.as_str() == Some(value.as_str()))) {
            return Err(MediaFailure::new(format!("{} does not take {key} \"{value}\".", resolved.model), "MEDIA_OPTION_UNSUPPORTED"));
        }
    }
    Ok(())
}

/// Whether the model takes the job's clips: an edit or an extension reworks exactly one video, and any
/// other generation takes at most the videos and audio clips its controls name.
pub(super) fn check_clips(clips: &[MediaClip], resolved: &ResolvedMedia, options: &Value) -> Result<(), MediaFailure> {
    let count = |kind: &str| clips.iter().filter(|clip| clip.kind == kind).count();
    let (videos, audios) = (count("video"), count("audio"));
    let controls = &resolved.controls;
    if let Some(operation) = options.get("videoOperation").and_then(Value::as_str).filter(|operation| !operation.is_empty()) {
        let offered = controls["videoOperations"].as_array().is_some_and(|operations| operations.iter().any(|offered| offered == operation));
        if !offered {
            return Err(MediaFailure::new(format!("{} cannot {operation} a video.", resolved.model), "MEDIA_OPTION_UNSUPPORTED"));
        }
        if videos != 1 || audios != 0 {
            return Err(MediaFailure::new(format!("A video {operation} works from exactly one video."), "MEDIA_TOO_MANY_REFERENCES"));
        }
        return Ok(());
    }
    let limit = |key: &str| controls[key].as_u64().unwrap_or(0) as usize;
    for (given, most, what) in [(videos, limit("maxVideoReferences"), "video"), (audios, limit("maxAudioReferences"), "audio clip")] {
        if given > most {
            let message = if most == 0 {
                format!("{} takes no {what} references; remove them and try again.", resolved.model)
            } else {
                format!("{} takes at most {most} {what} references; {given} were given.", resolved.model)
            };
            return Err(MediaFailure::new(message, "MEDIA_TOO_MANY_REFERENCES"));
        }
    }
    Ok(())
}
