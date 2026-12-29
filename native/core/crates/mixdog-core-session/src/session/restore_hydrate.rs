//! The attachments of a `restoreQueued` reply (`take-entries.mjs`): the queued entries' pasted images
//! and texts and file parts come back with their bytes, read from the prompt attachment store
//! (`hydratePastedAttachments`, `hydrateRestorableFileParts`). A referenced blob that is gone for good
//! is dropped alone and counted into `notice`, never the prompt that carried it; a read that may pass
//! (a busy file) fails the call, so nothing is rewritten around it.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_agent::message_row::COMPOSER_CAPTION;
use mixdog_core_api::CoreError;
use mixdog_core_base::support::failed;
use mixdog_js::JsRegex;
use mixdog_protocol::message_class::user_text::Blobs;
use mixdog_protocol::message_class::user_text::UserText;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_store::blobs::LaneBlobs;
use serde_json::Map;
use serde_json::Value;

use super::prompt_submission::LaneAttachments;
use super::prompt_submission::pasted_text;
use super::prompt_submission::reference_of;
use super::user_facts::AttachmentStore;
use super::user_facts::BlobError;
use super::user_text::FEEDBACK_OPEN;

/// Where a file was picked: a prompt handed back is sent again with it.
const SOURCE_PATH: &str = "sourcePath";

/// The blob's bytes; `None` when it is permanently unreadable.
fn read(store: &AttachmentStore, lane: &InLane<InteractiveIo>, reference: &str) -> Result<Option<Vec<u8>>, CoreError> {
    match store.read_blob(lane, reference) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(BlobError::Permanent) => Ok(None),
        Err(BlobError::Invalid(message) | BlobError::Transient(message)) => Err(failed("session", message)),
    }
}

/// `hydrate(entries, kind, read)`: each referenced entry gets `field` set to what `encode` makes of its bytes, an
/// unreadable one is dropped, anything else stays as queued.
fn hydrate_map(
    store: &AttachmentStore,
    lane: &InLane<InteractiveIo>,
    map: &mut Value,
    field: &str,
    encode: fn(Vec<u8>) -> String,
    unreadable: &mut usize,
) -> Result<(), CoreError> {
    let Value::Object(entries) = map else { return Ok(()) };
    let mut out = Map::new();
    for (key, mut raw) in std::mem::take(entries) {
        let Some(reference) = raw.is_object().then(|| reference_of(&raw).map(str::to_owned)).flatten() else {
            out.insert(key, raw);
            continue;
        };
        match read(store, lane, &reference)? {
            Some(bytes) => {
                raw[field] = Value::String(encode(bytes));
                out.insert(key, raw);
            }
            None => *unreadable += 1,
        }
    }
    *entries = out;
    Ok(())
}

/// `materializePastedTexts`' entry ([`pasted_text`], `attachments/store.mjs:478-512`) over a Stop's hand-back: an inline pasted text
/// an entry still holds (one queued without the `turn/start` intake, which stores every one) is kept as a content-addressed blob and
/// the entry states `attachmentRef`, `sizeBytes` and `chars` in place of the text, so the reply reads it back as every other
/// ([`hydrate`]). A referenced entry, and anything else, stays as queued.
pub(super) fn materialize_texts(store: &AttachmentStore, lane: &InLane<InteractiveIo>, map: &mut Value) -> Result<(), CoreError> {
    let Value::Object(entries) = map else { return Ok(()) };
    let store = LaneAttachments { store, lane };
    for raw in entries.values_mut() {
        if !raw.is_object() || reference_of(raw).is_some() || !raw.get("text").is_some_and(Value::is_string) {
            continue;
        }
        // A refusal is answered with Node's own sentence, as `saveBuffer`'s throw reaches the caller.
        let taken = pasted_text(&store, raw).map_err(|message| failed("session", message))?;
        if let Some((_, entry)) = taken {
            *raw = entry;
        }
    }
    Ok(())
}

/// `hydrateRestorableFileParts(content)`: `{ type: 'file', data, mimeType, filename }` with the bytes inlined as base64.
fn hydrate_files(store: &AttachmentStore, lane: &InLane<InteractiveIo>, parts: &[Value], unreadable: &mut usize) -> Result<Vec<Value>, CoreError> {
    let text = |part: &Value, key: &str| part.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut out = Vec::new();
    for part in parts.iter().filter(|part| part["type"] == "file") {
        let mime_type = text(part, "mimeType").filter(|t| !t.is_empty()).or_else(|| text(part, "mediaType")).unwrap_or_default();
        let filename = text(part, "filename").unwrap_or_default();
        let data = match reference_of(part) {
            None => match text(part, "data").filter(|data| !data.is_empty()) {
                Some(data) => data,
                None => continue,
            },
            Some(reference) => match read(store, lane, reference)? {
                Some(bytes) => STANDARD.encode(bytes),
                None => {
                    *unreadable += 1;
                    continue;
                }
            },
        };
        let mut file = serde_json::json!({ "type": "file", "data": data, "mimeType": mime_type, "filename": filename });
        if let Some(source) = text(part, SOURCE_PATH) {
            file[SOURCE_PATH] = Value::String(source);
        }
        out.push(file);
    }
    Ok(out)
}

/// `reply` of [`super::actor`]'s `restored_reply`, its references read: `pastedImages` get `content` (base64),
/// `pastedTexts` get `text`, `content` is the file parts with their data, and `notice` leads when something was dropped.
pub(super) fn hydrate(store: &AttachmentStore, lane: &InLane<InteractiveIo>, mut reply: Value) -> Result<Value, CoreError> {
    let mut unreadable = 0;
    if let Some(images) = reply.get_mut("pastedImages") {
        hydrate_map(store, lane, images, "content", |bytes| STANDARD.encode(bytes), &mut unreadable)?;
    }
    if let Some(texts) = reply.get_mut("pastedTexts") {
        hydrate_map(store, lane, texts, "text", |bytes| String::from_utf8_lossy(&bytes).into_owned(), &mut unreadable)?;
    }
    let Value::Object(mut old) = reply else { return Ok(reply) };
    let files = match old.get("content").and_then(Value::as_array) {
        Some(parts) => hydrate_files(store, lane, parts, &mut unreadable)?,
        None => Vec::new(),
    };
    old.shift_remove("content");
    let mut out = Map::new();
    if unreadable > 0 {
        let verb = if unreadable == 1 { " was" } else { "s were" };
        out.insert("notice".into(), Value::String(format!("{unreadable} attachment{verb} no longer available and dropped.")));
    }
    out.extend(old);
    if !files.is_empty() {
        out.insert("content".into(), Value::Array(files));
    }
    Ok(Value::Object(out))
}

/// The line the client sends ahead of an image for the model: its name and sizes (`image_metadata_text`), the place an upload was
/// put at.
static IMAGE_CAPTION: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^\[(?:Image|Image source|Uploaded to the server): [^\r\n]+\]$", ""));

fn is_image(part: &Value) -> bool {
    matches!(part.get("type").and_then(Value::as_str), Some("image" | "input_image"))
}

/// The caption of the image at `at`: the text part ahead of it, when it reads as one and is not what the person `typed`.
fn image_caption<'a>(content: &'a [Value], at: usize, typed: Option<&str>) -> Option<&'a str> {
    let part = content.get(at.checked_sub(1)?)?;
    let plain = part.get("type").and_then(Value::as_str) == Some("text") && reference_of(part).is_none();
    let text = part.get("text").and_then(Value::as_str).filter(|_| plain)?;
    let caption = text.split('\n').all(|line| IMAGE_CAPTION.is_match(line));
    let own = typed.is_some_and(|typed| mixdog_js::js_trim(typed) == mixdog_js::js_trim(text));
    (caption && !own).then_some(text)
}

/// The parts of a prompt without the captions of its images, which go back to a composer with the images themselves.
pub(super) fn without_captions<'a>(content: &'a [Value], typed: Option<&str>) -> Vec<&'a Value> {
    let captions = |at: usize| content.get(at + 1).is_some_and(is_image) && image_caption(content, at + 1, typed).is_some();
    content.iter().enumerate().filter(|(at, _)| !captions(*at)).map(|(_, part)| part).collect()
}

static TEXT_TOKEN: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\[(Pasted text|File) #(\d+)[^\]\r\n]*\]", "g"));
static IMAGE_TOKEN: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\[Image #(\d+)[^\]\r\n]*\]", "g"));
/// Every token a composer writes for an attachment: one sequence numbers them all.
static NUMBERED: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\[(?:Pasted text|File|PDF|Image) #(\d+)", "g"));

fn numbers_in(text: &str) -> impl Iterator<Item = u64> + '_ {
    NUMBERED.captures_iter(text).map(|token| token.get(1).map_or(0, token_number))
}

/// `textKind` of a part that names a stored pasted or attached text.
fn stored_text_kind(part: &Value) -> Option<&str> {
    let kind = part.get("textKind").and_then(Value::as_str).filter(|kind| matches!(*kind, "paste" | "file"))?;
    (part.get("type").and_then(Value::as_str) == Some("text") && reference_of(part).is_some()).then_some(kind)
}

/// A stored prompt's text as it was written, and the stored texts in it by the number of their tokens.
///
/// The intake split the text at each token that names a stored text and put that text's part in its place
/// (`expand_text_tokens`), so the parts one after another are the text again once the tokens are back. They read as in
/// `typed`, the text the client said the person wrote: its tokens stand in the order of the parts, those the intake left in
/// the text among them. Without one, a stored text takes a number nothing else in the prompt has.
fn written<'a>(blobs: &dyn Blobs, content: &'a [Value], typed: Option<&str>) -> (String, BTreeMap<u64, &'a Value>) {
    let parts: Vec<&Value> = without_captions(content, typed).into_iter().filter(|part| part.get("type").and_then(Value::as_str) == Some("text")).collect();
    let inline = parts.iter().filter_map(|part| part.get("text").and_then(Value::as_str));
    let mut used: BTreeSet<u64> = typed.into_iter().chain(inline).flat_map(numbers_in).chain(content.iter().map(paste_id)).collect();
    let mut tokens = typed.into_iter().flat_map(|typed| TEXT_TOKEN.captures_iter(typed));
    let mut shown = UserText::new(blobs);
    let mut text = String::new();
    let mut texts: BTreeMap<u64, &Value> = BTreeMap::new();
    let mut after_text = false;
    for part in parts {
        let mut alone = || shown.text(Some(&Value::Array(vec![part.clone()])));
        if let Some(kind) = stored_text_kind(part) {
            let given = tokens.next().filter(|token| (token.get(1) == Some("File")) == (kind == "file"));
            let given = given.and_then(|token| Some((token.get(0)?, token.get(2).map(token_number)?)));
            // One text named twice stands in the text twice.
            let free = |number: &u64| *number > 0 && texts.get(number).is_none_or(|held| reference_of(held) == reference_of(part));
            let number = match given.filter(|(_, number)| free(number)) {
                Some((token, number)) => {
                    text.push_str(token);
                    number
                }
                None => {
                    let number = (1..).find(|number| !used.contains(number)).expect("a free number");
                    text.push_str(&alone().replacen("#1", &format!("#{number}"), 1));
                    number
                }
            };
            used.insert(number);
            texts.insert(number, part);
            after_text = false;
            continue;
        }
        let piece = alone();
        for _ in TEXT_TOKEN.captures_iter(&piece) {
            tokens.next();
        }
        // Two texts with nothing between them were sent apart, as feedback always is.
        let apart = after_text || part.get("text").and_then(Value::as_str).is_some_and(|raw| raw.starts_with(FEEDBACK_OPEN));
        if apart && !piece.is_empty() && !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&piece);
        after_text |= !piece.is_empty();
    }
    (text, texts)
}

/// `restorableAttachmentsFromPrompt` (`attachments/prompt-restore.mjs`): the composer's restore payload of a stored,
/// materialized user prompt, as references: its text ([`written`]), its pasted texts under the numbers they have there, and
/// each image reference part under its `pasteId`, else the id of the image token at its position, else the next free id,
/// with its [`image_caption`]. Answers `(text, pastedTexts, pastedImages)`, each map `None` when empty.
fn restorable_attachments(blobs: &dyn Blobs, content: &[Value], typed: Option<&str>) -> (String, Option<Value>, Option<Value>) {
    let image_refs: Vec<(&Value, Option<&str>)> = content
        .iter()
        .enumerate()
        .filter(|(_, part)| part.get("type").and_then(Value::as_str) == Some("image") && reference_of(part).is_some())
        .map(|(at, part)| (part, image_caption(content, at, typed)))
        .collect();
    let (text, texts) = written(blobs, content, typed);
    let images = restorable_images(&image_refs, &text);
    let object =
        |entries: BTreeMap<u64, Value>| (!entries.is_empty()).then(|| Value::Object(entries.into_iter().map(|(id, entry)| (id.to_string(), entry)).collect()));
    let texts = texts.into_iter().map(|(id, part)| (id, restorable_text(id, part))).collect();
    (text, object(texts), object(images))
}

fn truthy_text(part: &Value, key: &str) -> Option<String> {
    part.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned)
}

/// `Number(text)` of a digit run; an id is used only when it is not zero.
fn token_number(digits: &str) -> u64 {
    digits.parse::<u64>().unwrap_or(0)
}

/// The pasted-text entry of a stored text.
fn restorable_text(id: u64, part: &Value) -> Value {
    let mut entry = Map::new();
    entry.insert("id".into(), Value::from(id));
    entry.insert("source".into(), Value::from(stored_text_kind(part)));
    entry.insert("attachmentRef".into(), part["attachmentRef"].clone());
    if let Some(size) = part.get("sizeBytes") {
        entry.insert("sizeBytes".into(), size.clone());
    }
    for key in ["filename", "mimeType", SOURCE_PATH] {
        if let Some(value) = truthy_text(part, key) {
            entry.insert(key.into(), Value::from(value));
        }
    }
    Value::Object(entry)
}

/// `Number(part.pasteId)`, 0 for none.
fn paste_id(part: &Value) -> u64 {
    match part.get("pasteId") {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => mixdog_js::js_trim(s).parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

/// The pasted-image entries by id: a part's `pasteId`, else the id of the image token at its position, else the next id no
/// token of the prompt's text holds.
fn restorable_images(image_refs: &[(&Value, Option<&str>)], text: &str) -> BTreeMap<u64, Value> {
    let image_ids: Vec<u64> = IMAGE_TOKEN.captures_iter(text).map(|token| token.get(1).map_or(0, token_number)).collect();
    let mut used: BTreeSet<u64> = numbers_in(text).collect();
    let mut next_id = 1;
    let mut images: BTreeMap<u64, Value> = BTreeMap::new();
    for (index, (part, caption)) in image_refs.iter().enumerate() {
        let paste_id = paste_id(part);
        let mut id = if paste_id != 0 { paste_id } else { image_ids.get(index).copied().unwrap_or(0) };
        if id == 0 || images.contains_key(&id) {
            while used.contains(&next_id) {
                next_id += 1;
            }
            id = next_id;
            used.insert(id);
        }
        let mut entry = Map::new();
        entry.insert("id".into(), Value::from(id));
        entry.insert("type".into(), Value::from("image"));
        entry.insert(
            "mediaType".into(),
            Value::from(truthy_text(part, "mimeType").or_else(|| truthy_text(part, "mediaType")).unwrap_or_else(|| "image/png".to_owned())),
        );
        entry.insert("attachmentRef".into(), part["attachmentRef"].clone());
        if let Some(size) = part.get("sizeBytes") {
            entry.insert("sizeBytes".into(), size.clone());
        }
        for key in ["filename", SOURCE_PATH, "originalRef", mixdog_agent::message_row::ORIGINAL_MIME] {
            if let Some(value) = truthy_text(part, key) {
                entry.insert(key.into(), Value::from(value));
            }
        }
        if let Some(caption) = truthy_text(part, COMPOSER_CAPTION).or_else(|| caption.map(str::to_owned)) {
            entry.insert("metadataText".into(), Value::from(caption));
        }
        // The place the image was sent at: the entries are keyed by id, which lists them numerically.
        entry.insert("order".into(), Value::from(index));
        images.insert(id, Value::Object(entry));
    }
    images
}

/// The sentence a rewind answers a composer that cannot hold file parts (`rewind.mjs`, `restoreFiles: false`).
pub(super) const REWIND_FILES_REFUSAL: &str = "this message has PDF/Office attachments the terminal composer cannot restore; edit it in the desktop app";

/// The restore payload of a rewind to the stored prompt `content` (`rewindToItem`, `rewind.mjs`): refused untouched when
/// the composer cannot hold its file parts, else its text as it was written, its pasted texts and images and its file parts
/// with their bytes (`hydrateTolerantly`); `typed` is the text the client said the person wrote. `None` for a prompt that
/// is plain text.
pub(super) fn rewind_restore(
    store: &AttachmentStore,
    lane: &InLane<InteractiveIo>,
    content: &Value,
    typed: Option<&str>,
    restore_files: bool,
) -> Result<Option<Value>, CoreError> {
    let Some(parts) = content.as_array() else { return Ok(None) };
    if !restore_files && parts.iter().any(|part| part.get("type").and_then(Value::as_str) == Some("file")) {
        return Err(failed("thread", REWIND_FILES_REFUSAL));
    }
    let (text, texts, images) = restorable_attachments(&LaneBlobs { blobs: &store.0, lane }, parts, typed);
    let mut raw = Map::new();
    raw.insert("text".into(), Value::String(text));
    if let Some(images) = images {
        raw.insert("pastedImages".into(), images);
    }
    if let Some(texts) = texts {
        raw.insert("pastedTexts".into(), texts);
    }
    raw.insert("content".into(), content.clone());
    hydrate(store, lane, Value::Object(raw)).map(Some)
}

#[cfg(test)]
mod rewind_tests {
    use mixdog_protocol::message_class::user_text::ReadError;
    use serde_json::json;

    use super::*;

    fn reference(fill: char) -> String {
        fill.to_string().repeat(64)
    }

    struct Gone;

    impl Blobs for Gone {
        fn text_within(&self, _hex: &str, _max_bytes: u64) -> Result<Option<String>, ReadError> {
            Err(ReadError::Missing)
        }
    }

    /// The stored texts go back where the text the person wrote has their tokens, under the numbers they have there; a token
    /// of a binary file, or a line of theirs that reads as one, takes none. An image is keyed by its `pasteId`, else its
    /// token, else the next free id; the maps list their ids in ascending order.
    #[test]
    fn a_stored_prompt_gives_back_its_text_and_its_references() {
        let content = [
            json!({ "type": "text", "text": "look\nat " }),
            json!({ "type": "text", "textKind": "paste", "attachmentRef": reference('a'), "sizeBytes": 12 }),
            json!({ "type": "text", "text": "[File #1: r.docx]\n[Pasted text #5, mine] " }),
            json!({ "type": "text", "textKind": "file", "attachmentRef": reference('b'), "sizeBytes": 5, "filename": "n.md", "mimeType": "text/markdown", "sourcePath": "/p/n.md" }),
            json!({ "type": "text", "text": " [Image #7] [Image #9]" }),
            json!({ "type": "image", "attachmentRef": reference('c'), "sizeBytes": 9, "mimeType": "image/jpeg", "pasteId": 7, "originalRef": reference('e'), "originalMediaType": "image/png" }),
            json!({ "type": "image", "attachmentRef": reference('d'), "sizeBytes": 3, "filename": "shot.png", "sourcePath": "/p/shot.png" }),
            json!({ "type": "image", "attachmentRef": "short" }),
            json!({ "type": "file", "attachmentRef": reference('f'), "mimeType": "application/x", "filename": "r.docx" }),
        ];
        let typed = "look\nat [Pasted text #3 +2 lines][File #1: r.docx]\n[Pasted text #5, mine] [File #2: n.md] [Image #7] [Image #9]";
        let (text, texts, images) = restorable_attachments(&Gone, &content, Some(typed));
        assert_eq!(text, typed);
        assert_eq!(
            texts,
            Some(json!({
                "2": { "id": 2, "source": "file", "attachmentRef": reference('b'), "sizeBytes": 5, "filename": "n.md", "mimeType": "text/markdown", "sourcePath": "/p/n.md" },
                "3": { "id": 3, "source": "paste", "attachmentRef": reference('a'), "sizeBytes": 12 },
            }))
        );
        assert_eq!(texts.unwrap().as_object().unwrap().keys().collect::<Vec<_>>(), ["2", "3"]);
        assert_eq!(
            images,
            Some(json!({
                "7": { "id": 7, "type": "image", "mediaType": "image/jpeg", "attachmentRef": reference('c'), "sizeBytes": 9, "originalRef": reference('e'), "originalMediaType": "image/png", "order": 0 },
                "9": { "id": 9, "type": "image", "mediaType": "image/png", "attachmentRef": reference('d'), "sizeBytes": 3, "filename": "shot.png", "sourcePath": "/p/shot.png", "order": 1 },
            }))
        );
        // Of a client that did not say what was written: each stored text, and an image without an id, take a number nothing has.
        let (text, texts, images) = restorable_attachments(&Gone, &[&content[..4], &content[5..7]].concat(), None);
        assert_eq!(text, "look\nat [Pasted text #2][File #1: r.docx]\n[Pasted text #5, mine] [File #3: n.md]");
        assert_eq!(texts.unwrap().as_object().unwrap().keys().collect::<Vec<_>>(), ["2", "3"]);
        assert_eq!(images.unwrap().as_object().unwrap().keys().collect::<Vec<_>>(), ["4", "7"]);
        assert_eq!(restorable_attachments(&Gone, &[json!({ "type": "text", "text": "plain" })], None), ("plain".to_owned(), None, None));
    }

    /// A queued prompt taken back to the composer: its images were sent as [b (id 2), a (id 1)]; the reply's table, keyed by
    /// ids, lists them [1, 2], and each entry says the place its image was sent at, the second entry's after the first's.
    #[test]
    fn a_queued_prompt_handed_back_says_the_order_its_images_were_sent_in() {
        use super::super::actor::Taken;
        use super::super::actor::restored_reply;
        use super::super::state::Queued;
        let queued = |qid: &str, parts: &[(char, Option<u64>)], pasted: Value| Queued {
            qid: qid.into(),
            entry: json!({
                "message": parts.iter().map(|(fill, paste)| {
                    let mut part = json!({ "type": "image", "attachmentRef": reference(*fill), "sizeBytes": 7, "mimeType": "image/png" });
                    if let Some(id) = paste { part["pasteId"] = json!(id); }
                    part
                }).collect::<Vec<_>>(),
                "options": { "pastedImages": pasted },
            }),
            display: Value::Null,
        };
        let entry = |id: u64, fill: char, name: &str| json!({ "id": id, "type": "image", "attachmentRef": reference(fill), "sizeBytes": 7, "mediaType": "image/png", "filename": name });
        let first = queued("q1", &[('b', Some(2)), ('a', Some(1))], json!({ "1": entry(1, 'a', "a.png"), "2": entry(2, 'b', "b.png") }));
        // A 1.5.5 composer sent no paste id: the entry takes the part holding its bytes.
        let second = queued("q2", &[('d', None), ('c', None)], json!({ "3": entry(3, 'c', "c.png"), "4": entry(4, 'd', "d.png") }));
        let reply = restored_reply(&[Taken::of(&first), Taken::of(&second)], None);
        let images = reply["pastedImages"].as_object().expect("images");
        let order: Vec<(&str, &Value)> = images.iter().map(|(key, image)| (key.as_str(), &image["order"])).collect();
        assert_eq!(order, [("1", &json!(1)), ("2", &json!(0)), ("3", &json!(3)), ("4", &json!(2))], "{reply}");
        // Otherwise each entry stands as queued, for a client that reads no `order`.
        let mut plain = images["1"].clone();
        plain.as_object_mut().unwrap().shift_remove("order");
        assert_eq!(plain, entry(1, 'a', "a.png"));
    }
}
