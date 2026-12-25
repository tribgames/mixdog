//! Stored automation attachments (schedule and webhook rows) as prompt content
//! (automation-attachments.mjs). Each is `{kind: image|text|pdf|office|audio|video, name, mimeType, data}`;
//! text data is plain text, any other is base64. Text files inline into the prompt body, but a large one; that and the
//! others become the content parts the desktop composer submits.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_protocol::media::identify_media;
use mixdog_rt::LaneToken;
use serde_json::{Value, json};

use crate::lane::on_lane;

const KINDS: [&str; 6] = ["image", "text", "pdf", "office", "audio", "video"];
pub const MAX_ATTACHMENTS: usize = 8;
/// Base64 total across the items that are not text (the composer's combined file limit).
const MAX_BINARY_TOTAL: usize = 28_000_000;
const MAX_TEXT_TOTAL: usize = 200_000;

/// Validates and strips an attachments value to the persisted shape; `None` when it holds none, `Err` with the reason when
/// one of them cannot be kept.
pub fn normalize_attachments(value: &Value) -> Result<Option<Value>, String> {
    let Some(list) = value.as_array() else { return Ok(None) };
    let (mut out, mut binary, mut text) = (Vec::new(), 0usize, 0usize);
    if list.len() > MAX_ATTACHMENTS {
        return Err(format!("at most {MAX_ATTACHMENTS} attachments can be kept, {} were given", list.len()));
    }
    for entry in list {
        let kind = mixdog_js::js_trim(entry["kind"].as_str().unwrap_or_default());
        let data = entry["data"].as_str().unwrap_or_default();
        let mut name: String = mixdog_js::slice_utf16(entry["name"].as_str().unwrap_or_default(), 200);
        if name.is_empty() {
            name = format!("attachment-{}", out.len() + 1);
        }
        if !KINDS.contains(&kind) {
            return Err(format!("attachment \"{name}\": kind \"{kind}\" is not one of {}", KINDS.join(", ")));
        }
        if data.is_empty() {
            return Err(format!("attachment \"{name}\" is empty"));
        }
        // JS string length counts UTF-16 units.
        let size = data.encode_utf16().count();
        if kind == "text" {
            text += size;
            if text > MAX_TEXT_TOTAL {
                return Err("text attachments are too large together (200 KB max)".into());
            }
        } else {
            binary += size;
            if binary > MAX_BINARY_TOTAL {
                return Err("image, PDF, Office, audio and video attachments are too large together (28 MB max)".into());
            }
        }
        let default_mime = match kind {
            "pdf" => "application/pdf",
            "image" => "image/png",
            "office" => "application/octet-stream",
            _ => "text/plain",
        };
        let given = entry["mimeType"].as_str().filter(|m| !m.is_empty());
        let (kind, mime) = if matches!(kind, "audio" | "video") {
            let format = STANDARD.decode(data).ok().and_then(|bytes| identify_media(given.unwrap_or_default(), &name, &bytes));
            let format = format.ok_or_else(|| format!("attachment \"{name}\" is not an audio or video file of a known format"))?;
            (format.kind.name(), format.mime)
        } else {
            (kind, given.unwrap_or(default_mime))
        };
        out.push(json!({ "kind": kind, "name": name, "mimeType": mime, "data": data }));
    }
    Ok((!out.is_empty()).then(|| Value::Array(out)))
}

/// [`normalize_attachments`] on `lane`: a save can hold megabytes of base64 to decode.
pub async fn normalize_on_lane<L: LaneToken>(lane: L, value: Option<&Value>) -> Result<Option<Value>, String> {
    let Some(value) = value.filter(|value| value.is_array()).cloned() else { return Ok(None) };
    on_lane(lane, move || normalize_attachments(&value)).await.map_err(|error| error.to_string())?
}

fn entries(attachments: &Value) -> &[Value] {
    attachments.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn data_of(entry: &Value) -> &str {
    entry["data"].as_str().unwrap_or_default()
}

/// A text file in the prompt body: one whose length would not fill the context every run.
fn is_body_text(entry: &Value) -> bool {
    entry["kind"] == "text" && !mixdog_tools::fs::is_large_text(data_of(entry))
}

/// The content parts of the attachments that are not in the prompt body.
pub fn binary_parts(attachments: &Value) -> Vec<Value> {
    entries(attachments).iter().filter(|e| !data_of(e).is_empty()).filter_map(part_of).collect()
}

fn part_of(e: &Value) -> Option<Value> {
    match e["kind"].as_str() {
        Some("text") if !is_body_text(e) => Some(json!({
            "type": "file",
            "data": STANDARD.encode(data_of(e)),
            "mimeType": e["mimeType"].as_str().filter(|m| m.starts_with("text/")).unwrap_or("text/plain"),
            "filename": e["name"],
        })),
        Some("image") => Some(json!({
            "type": "image",
            "data": data_of(e),
            "mimeType": e["mimeType"].as_str().filter(|m| !m.is_empty()).unwrap_or("image/png"),
        })),
        Some(kind @ ("pdf" | "office" | "audio" | "video")) => Some(json!({
            "type": "file",
            "data": data_of(e),
            "mimeType": e["mimeType"].as_str().filter(|m| !m.is_empty()).unwrap_or(
                if kind == "pdf" { "application/pdf" } else { "application/octet-stream" }
            ),
            "filename": e["name"],
        })),
        _ => None,
    }
}

/// The prompt text with the text attachments of its body ([`is_body_text`]) appended.
pub fn prompt_text(prompt: &str, attachments: &Value) -> String {
    let files: Vec<String> = entries(attachments)
        .iter()
        .filter(|e| !data_of(e).is_empty() && is_body_text(e))
        .map(|e| format!("--- Attached file: {} ---\n{}", e["name"].as_str().unwrap_or_default(), data_of(e)))
        .collect();
    if files.is_empty() { prompt.to_string() } else { format!("{prompt}\n\n{}", files.join("\n\n")) }
}

/// The prompt content: a plain string without binary attachments, otherwise a parts array
/// (the text, then the image/file parts).
pub fn prompt_content(prompt: &str, attachments: &Value) -> Value {
    let text = prompt_text(prompt, attachments);
    let parts = binary_parts(attachments);
    if parts.is_empty() {
        return Value::String(text);
    }
    let mut content = vec![json!({"type": "text", "text": text})];
    content.extend(parts);
    Value::Array(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_valid_entries_are_kept_and_named() {
        let value = json!([{"kind": "text", "data": "hello"}, {"kind": "pdf", "name": "n.pdf", "data": "QUJD"}]);
        let out = normalize_attachments(&value).unwrap().unwrap();
        assert_eq!(out[0], json!({"kind":"text","name":"attachment-1","mimeType":"text/plain","data":"hello"}));
        assert_eq!(out[1], json!({"kind":"pdf","name":"n.pdf","mimeType":"application/pdf","data":"QUJD"}));
        assert_eq!(out.as_array().unwrap().len(), 2);
        assert_eq!(normalize_attachments(&json!([])).unwrap(), None);
        assert_eq!(normalize_attachments(&json!("x")).unwrap(), None);
    }

    #[test]
    fn an_entry_that_cannot_be_kept_refuses_the_save_with_its_reason() {
        let refused = |entry: Value| normalize_attachments(&json!([entry])).unwrap_err();
        assert_eq!(
            refused(json!({"kind": "archive", "name": "a.zip", "data": "UEs="})),
            "attachment \"a.zip\": kind \"archive\" is not one of image, text, pdf, office, audio, video"
        );
        assert_eq!(refused(json!({"kind": "image", "data": ""})), "attachment \"attachment-1\" is empty");
        assert_eq!(refused(json!("junk")), "attachment \"attachment-1\": kind \"\" is not one of image, text, pdf, office, audio, video");
        assert_eq!(
            refused(json!({"kind": "audio", "name": "a.mp3", "data": "aGVsbG8="})),
            "attachment \"a.mp3\" is not an audio or video file of a known format"
        );
        let nine = Value::Array(vec![json!({"kind": "text", "data": "x"}); 9]);
        assert_eq!(normalize_attachments(&nine).unwrap_err(), "at most 8 attachments can be kept, 9 were given");
    }

    #[test]
    fn audio_and_video_are_kept_under_the_type_their_bytes_show_and_ride_as_files() {
        let data = STANDARD.encode([&b"RIFF"[..], &4_u32.to_le_bytes(), b"WAVE"].concat());
        let kept = normalize_attachments(&json!([{"kind": "video", "name": "memo.wav", "mimeType": "audio/x-wav", "data": data}])).unwrap().unwrap();
        assert_eq!(kept[0], json!({"kind": "audio", "name": "memo.wav", "mimeType": "audio/wav", "data": data}));
        assert_eq!(binary_parts(&kept), [json!({"type": "file", "data": data, "mimeType": "audio/wav", "filename": "memo.wav"})]);
    }

    #[tokio::test]
    async fn a_save_decodes_its_attachments_on_the_lane() {
        let lane = mixdog_rt::testing::tokens().interactive_io;
        let given = json!([{"kind": "text", "data": "hello"}]);
        assert_eq!(normalize_on_lane(lane, Some(&given)).await, normalize_attachments(&given));
        let _refused = mixdog_rt::testing::refuse_jobs_on_this_thread();
        assert!(normalize_on_lane(lane, Some(&given)).await.is_err());
        assert_eq!(normalize_on_lane(lane, None).await, Ok(None), "nothing to decode");
    }

    /// A text file too large to repeat in every run rides as a file: the session's intake places it. A path a saved automation
    /// names is nobody's word for where its file came from, and is not kept.
    #[test]
    fn a_large_text_rides_as_a_file_and_no_attachment_names_a_path() {
        let large = "word ".repeat(30_000);
        let given = json!([
            { "kind": "text", "name": "small.txt", "data": "small", "sourcePath": "/p/small.txt" },
            { "kind": "text", "name": "log.json", "mimeType": "application/json", "data": large, "sourcePath": "/p/log.json" },
            { "kind": "pdf", "name": "r.pdf", "data": "QUJD", "sourcePath": "/p/r.pdf" },
        ]);
        let want = json!([
            { "type": "text", "text": "hi\n\n--- Attached file: small.txt ---\nsmall" },
            { "type": "file", "data": STANDARD.encode(&large), "mimeType": "text/plain", "filename": "log.json" },
            { "type": "file", "data": "QUJD", "mimeType": "application/pdf", "filename": "r.pdf" },
        ]);
        assert_eq!(prompt_content("hi", &normalize_attachments(&given).unwrap().unwrap()), want);
        assert_eq!(prompt_content("hi", &given), want, "a row saved with one tells no path either");
    }

    #[test]
    fn text_totals_are_capped() {
        let big = "a".repeat(MAX_TEXT_TOTAL + 1);
        let err = normalize_attachments(&json!([{"kind":"text","data":big}])).unwrap_err();
        assert_eq!(err, "text attachments are too large together (200 KB max)");
    }

    #[test]
    fn content_is_a_string_until_a_binary_part_rides_along() {
        let text_only = json!([{"kind":"text","name":"a.txt","mimeType":"text/plain","data":"body"}]);
        assert_eq!(prompt_content("hi", &text_only), json!("hi\n\n--- Attached file: a.txt ---\nbody"));
        assert_eq!(prompt_content("hi", &Value::Null), json!("hi"));
        let with_image = json!([{"kind":"image","name":"i.png","mimeType":"image/jpeg","data":"AAA"}]);
        assert_eq!(prompt_content("hi", &with_image), json!([{"type":"text","text":"hi"},{"type":"image","data":"AAA","mimeType":"image/jpeg"}]));
    }
}
