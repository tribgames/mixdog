//! The files a finished turn produced (`collectTurnArtifacts` of
//! `session-runtime/handoff-attachments.mjs`): the paths its final reply and its tool calls name,
//! read once each inside the session's folders, typed and stored as attachments. Every file read
//! goes through the statefile lane functions, so the caller runs [`collect_turn_artifacts`] inside
//! a lane job and hands it a `store` for the attachment bytes (see [`store_attachment`]).

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use mixdog_js::{JsRegex, js_trim, value_to_string};
use mixdog_protocol::hangul::HangulFormat;
use mixdog_protocol::media::{identify_media, media_format, media_format_of_name};
use mixdog_rt::InLane;
use mixdog_statefile::{IoLane, WriteLane, metadata, read_range, symlink_metadata};
use mixdog_store::blobs::BlobStore;
use serde_json::{Map, Value, json};

use super::artifacts::sensitive;
use super::runtime_state::truthy;

/// `HANDOFF_LIMITS.count`.
const MAX_FILES: usize = 8;
/// `MAX_ATTACHMENT_BLOB_BYTES`: the largest blob the attachment store accepts.
const MAX_BLOB_BYTES: usize = 64 * 1024 * 1024;
const HEAD_BYTES: usize = 4096;

const IMAGE_TYPES: [(&str, &str); 5] = [(".png", "image/png"), (".jpg", "image/jpeg"), (".jpeg", "image/jpeg"), (".gif", "image/gif"), (".webp", "image/webp")];
const DOCUMENT_TYPES: [(&str, &str); 8] = [
    (".pdf", "application/pdf"),
    (".docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    (".pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    (".xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    (".xlsm", "application/vnd.ms-excel.sheet.macroEnabled.12"),
    (".doc", "application/msword"),
    (".xls", "application/vnd.ms-excel"),
    (".ppt", "application/vnd.ms-powerpoint"),
];
const TEXT_TYPES: [(&str, &str); 6] =
    [(".md", "text/markdown"), (".html", "text/html"), (".htm", "text/html"), (".csv", "text/csv"), (".json", "application/json"), (".svg", "image/svg+xml")];
const TEXT_EXTENSIONS: &str = ".mdx .txt .log .jsonl .yaml .yml .toml .xml .tsv .js .jsx .mjs .cjs .ts .tsx .mts .cts .py .rb .rs .go .java .kt .swift .cs .cpp .cc .c .h .hh .hpp .sh .zsh .ps1 .bat .cmd .sql .css .scss .sass .vue .svelte .ini .conf .cfg .gql .graphql";
const SUPPORTED_IMAGE_MIME_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];
const OFFICE_WRITE_ACTIONS: [&str; 10] = ["author", "create", "batch", "render", "save", "finalize", "secure", "commit", "refine", "design"];

static PATCH_FILE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^\*\*\* (?:Add File|Update File|Move to): (.+)$", "gm"));
static MARKDOWN_LINK: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\]\(\s*<?([^)\s>]+)>?\s*\)", "g"));
static BACKTICK_PATH: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"`([^`\s]+\.[A-Za-z0-9]{1,8})`", "g"));
static ABSOLUTE_PATH: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r#"(?:^|[\s(])((?:[A-Za-z]:[\\/]|\/)[^\s"'<>|*?()[\]`]+\.[A-Za-z0-9]{1,8})"#, "g"));
static URL_SCHEME: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^[a-z][a-z0-9+.-]*://", "i"));
static NOT_A_FILE_LINK: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:https?|mailto|data):", "i"));
static FILE_SCHEME: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^file:///?", "i"));
static FRAGMENT: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"#.*$", ""));
static POSITION: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r":\d+(?::\d+)?$", ""));

/// `{ files, omitted }`; each file `{ path, name, kind, mimeType, size, id? }`.
#[derive(Debug, PartialEq)]
pub struct Artifacts {
    pub files: Vec<Value>,
    pub omitted: usize,
}

impl Artifacts {
    pub fn to_json(&self) -> Value {
        json!({"files": self.files, "omitted": self.omitted})
    }
}

#[derive(Clone, Copy)]
struct Typ {
    kind: &'static str,
    mime: &'static str,
}

fn same_platform_path(path: &str) -> String {
    if cfg!(windows) { path.to_lowercase() } else { path.to_owned() }
}

/// `path.resolve(base, path)`, lexically.
fn resolve(base: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    let joined = if path.is_absolute() { path.to_path_buf() } else { base.join(path) };
    let mut parts: Vec<Component> = Vec::new();
    for part in joined.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(parts.last(), Some(Component::Normal(_))) {
                    parts.pop();
                }
            }
            other => parts.push(other),
        }
    }
    parts.iter().collect()
}

fn within(root: &Path, path: &Path) -> bool {
    let base = same_platform_path(&root.to_string_lossy());
    let target = same_platform_path(&path.to_string_lossy());
    let prefix = if base.ends_with(std::path::MAIN_SEPARATOR) { base.clone() } else { format!("{base}{}", std::path::MAIN_SEPARATOR) };
    target == base || target.starts_with(&prefix)
}

#[cfg(unix)]
fn file_number(info: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (info.dev(), info.ino())
}

#[cfg(not(unix))]
fn file_number(_info: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}

/// `extname`.
fn extname(name: &str) -> &str {
    match name.rfind('.') {
        Some(0) | None => "",
        Some(dot) => &name[dot..],
    }
}

/// `classify(name, head)`.
fn classify(name: &str, head: &[u8]) -> Option<Typ> {
    let ext = extname(name).to_lowercase();
    let find = |table: &[(&'static str, &'static str)]| table.iter().find(|(e, _)| *e == ext).map(|(_, mime)| *mime);
    if let Some(mime) = find(&IMAGE_TYPES) {
        return Some(Typ { kind: "image", mime });
    }
    let pdf = head.starts_with(b"%PDF-");
    if let Some(mime) = find(&DOCUMENT_TYPES).or_else(|| HangulFormat::of_name(name).map(HangulFormat::mime)) {
        return Some(Typ { kind: "file", mime: if pdf { "application/pdf" } else { mime } });
    }
    if pdf {
        return Some(Typ { kind: "file", mime: "application/pdf" });
    }
    let text_ext = find(&TEXT_TYPES).is_some() || TEXT_EXTENSIONS.split(' ').any(|e| e == ext);
    if text_ext {
        return Some(Typ { kind: "text", mime: find(&TEXT_TYPES).unwrap_or("text/plain") });
    }
    if let Some(format) = identify_media("", name, head).or_else(|| media_format_of_name(name)) {
        return Some(Typ { kind: "file", mime: format.mime });
    }
    if ext.is_empty() && !head.is_empty() && !head.contains(&0) {
        return Some(Typ { kind: "text", mime: "text/plain" });
    }
    None
}

/// The type the whole of `bytes` shows for a file its name (and head) made `typ`; `Err` says what is wrong with it.
fn typed_by_bytes(typ: Typ, name: &str, bytes: &[u8]) -> Result<Typ, String> {
    // An empty file is the store's own refusal.
    if bytes.is_empty() {
        return Ok(typ);
    }
    if typ.kind == "image" {
        let gif = || bytes.starts_with(b"GIF8").then_some("image/gif");
        let mime =
            crate::media::image_api::raster_mime(bytes).or_else(gif).ok_or("is named as an image, but its content is not a PNG, JPEG, GIF or WebP image")?;
        return Ok(Typ { kind: "image", mime });
    }
    if typ.kind == "text" {
        if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
            return Err("is UTF-16 text; save it as UTF-8 to attach it".to_owned());
        }
        if bytes.contains(&0) {
            return Err("holds binary data, not text".to_owned());
        }
        if std::str::from_utf8(bytes).is_err() {
            return Err("is not UTF-8 text".to_owned());
        }
        return Ok(typ);
    }
    if let Some(named) = media_format(typ.mime) {
        let format = identify_media("", name, bytes).ok_or_else(|| format!("is named as {}, but its content is not audio or video", named.description()))?;
        return Ok(Typ { kind: "file", mime: format.mime });
    }
    Ok(typ)
}

/// `limitsOf(kind)`: `(each, total, slot)`.
fn limits_of(kind: &str) -> (u64, u64, usize) {
    match kind {
        "image" => (12_000_000, 22_500_000, 0),
        "text" => (750_000, 850_000, 1),
        _ => (20 * 1024 * 1024, 21_000_000, 2),
    }
}

/// `createBudget`: running totals per kind.
#[derive(Default)]
struct Budget([u64; 3]);

impl Budget {
    fn take(&mut self, kind: &str, size: u64) -> bool {
        let (each, total, slot) = limits_of(kind);
        if size > each || self.0[slot] + size > total {
            return false;
        }
        self.0[slot] += size;
        true
    }
}

struct ContainedFile {
    path: PathBuf,
    name: String,
    typ: Option<Typ>,
    bytes: Option<Vec<u8>>,
    size: u64,
    /// Why the file cannot be attached though its name is of an accepted type.
    problem: Option<String>,
}

/// `decodeURI`: percent escapes decoded except those of reserved characters; `None` for a
/// malformed sequence (Node throws there).
fn decode_uri(text: &str) -> Option<String> {
    const RESERVED: &str = ";/?:@&=+$,#";
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    let hex = |at: usize| -> Option<u8> {
        if bytes.get(at) != Some(&b'%') {
            return None;
        }
        let pair = bytes.get(at + 1..at + 3)?;
        u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()
    };
    while i < bytes.len() {
        if bytes[i] != b'%' {
            let ch = text[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let first = hex(i)?;
        if first < 0x80 {
            if RESERVED.contains(first as char) {
                out.push_str(&text[i..i + 3]);
            } else {
                out.push(first as char);
            }
            i += 3;
            continue;
        }
        let count = match first {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return None,
        };
        let mut sequence = vec![first];
        for n in 1..count {
            let next = hex(i + 3 * n)?;
            if next & 0xC0 != 0x80 {
                return None;
            }
            sequence.push(next);
        }
        out.push_str(std::str::from_utf8(&sequence).ok()?);
        i += 3 * count;
    }
    Some(out)
}

/// `replyPaths`: file references in a reply's text; URLs never count.
fn reply_paths(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut add = |raw: &str| {
        let value = js_trim(raw);
        if value.is_empty() || NOT_A_FILE_LINK.is_match(value) {
            return;
        }
        let strip = |regex: &JsRegex, text: String| regex.replace_all_with(&text, |_| String::new());
        let value = strip(&POSITION, strip(&FRAGMENT, strip(&FILE_SCHEME, value.to_owned())));
        let value = decode_uri(&value).unwrap_or(value);
        if !value.is_empty() {
            found.push(value);
        }
    };
    for regex in [&*MARKDOWN_LINK, &*BACKTICK_PATH, &*ABSOLUTE_PATH] {
        for caps in regex.captures_iter(text) {
            if let Some(path) = caps.get(1) {
                add(path);
            }
        }
    }
    found
}

/// `textOf(content)`.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|part| match part {
                Value::String(text) => text.as_str(),
                other => other.get("text").and_then(Value::as_str).unwrap_or(""),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// `String(call?.function?.name || call?.name || '')`.
fn call_name(call: &Value) -> String {
    [call.pointer("/function/name"), call.get("name")].into_iter().flatten().find(|v| truthy(v)).map(value_to_string).unwrap_or_default()
}

/// `callArgs(call)`: the call's arguments as an object (parsed when text); anything else is empty.
fn call_args(call: &Value) -> Value {
    let given = [call.pointer("/function/arguments"), call.get("arguments"), call.get("input")].into_iter().flatten().find(|v| !v.is_null());
    let args = match given {
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
        Some(other) => other.clone(),
        None => Value::Null,
    };
    if args.is_object() || args.is_array() { args } else { Value::Object(Map::new()) }
}

fn trimmed(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_str).map(js_trim).filter(|s| !s.is_empty()).map(str::to_owned).into_iter().collect()
}

/// `toolCallOutputs(call, written)`: the paths one tool call wrote or produced; `written` leaves out what `visualize` opens.
fn tool_call_outputs(call: &Value, written: bool) -> Vec<String> {
    let name = call_name(call);
    let args = call_args(call);
    let action = args.get("action").and_then(Value::as_str).unwrap_or("");
    match name.as_str() {
        "edit" => trimmed(args.get("file_path")),
        "apply_patch" => {
            let patch = args.get("patch").filter(|v| truthy(v)).map(value_to_string).unwrap_or_default();
            PATCH_FILE.captures_iter(&patch).filter_map(|caps| caps.get(1).map(|path| js_trim(path).to_owned())).collect()
        }
        "media" if action == "generate" || action == "status" => trimmed(args.get("path")),
        "office" if OFFICE_WRITE_ACTIONS.contains(&action) => [trimmed(args.get("output")), trimmed(args.get("path"))].concat(),
        "visualize" => {
            let input = args.get("input").cloned().unwrap_or(Value::Null);
            let targets = if !written && action == "open" { input.get("targets").and_then(Value::as_array).cloned().unwrap_or_default() } else { Vec::new() };
            let targets: Vec<String> = targets.iter().filter_map(Value::as_str).filter(|t| !URL_SCHEME.is_match(t)).map(str::to_owned).collect();
            trimmed(input.get("output")).into_iter().chain(targets).collect()
        }
        _ => Vec::new(),
    }
}

/// `turnArtifactCandidates(messages)`: what the final reply names, then media, office and
/// visualize outputs, then the files the turn edited. `written`: only the files it created or modified (no reply paths, no
/// visualize open targets).
fn turn_artifact_candidates(messages: &Value, written: bool) -> Vec<String> {
    let list: &[Value] = messages.as_array().map_or(&[], Vec::as_slice);
    let assistant = |message: &Value| message.get("role").and_then(Value::as_str) == Some("assistant");
    let content_of = |message: &Value| text_of(message.get("content").unwrap_or(&Value::Null));
    let reply = list.iter().rev().find(|m| assistant(m) && !js_trim(&content_of(m)).is_empty());
    let (mut produced, mut edited) = (Vec::new(), Vec::new());
    for message in list.iter().filter(|m| assistant(m)) {
        let calls = ["tool_calls", "toolCalls"].iter().find_map(|key| message.get(*key).and_then(Value::as_array)).map_or(&[][..], Vec::as_slice);
        for call in calls {
            let bucket = if matches!(call_name(call).as_str(), "edit" | "apply_patch") { &mut edited } else { &mut produced };
            bucket.extend(tool_call_outputs(call, written));
        }
    }
    let mut out = reply.filter(|_| !written).map(|m| reply_paths(&content_of(m))).unwrap_or_default();
    out.extend(produced);
    out.extend(edited);
    out
}

/// A readable candidate with its lexical and canonical keys.
struct Readable {
    file: ContainedFile,
    lexical: String,
    key: String,
}

/// The path-only entry of a file (`pathEntry`).
fn path_entry(file: &ContainedFile) -> Value {
    let (kind, mime) = file.typ.map_or(("file", "application/octet-stream"), |t| (t.kind, t.mime));
    json!({
        "path": file.path.to_string_lossy(),
        "name": file.name,
        "kind": kind,
        "mimeType": mime,
        "size": file.size,
    })
}

static REPORT_TOKEN: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r#"[^\s`"'<>()\[\],;|]+"#, ""));
static TRAILING_PUNCTUATION: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"[.:!?]+$", ""));
static HAS_EXTENSION: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\.[A-Za-z0-9]{1,8}$", ""));

/// The prompt parts and attachment records of a call's `attachments` (`resolveHandoffAttachments`).
#[derive(Debug, Default, PartialEq)]
pub struct Handoff {
    /// The stored reference parts a forwarded prompt carries (`referencePart`).
    pub parts: Vec<Value>,
    /// `{ id, attachmentRef, kind, name, mimeType, size }` of each.
    pub records: Vec<Value>,
}

/// `ATTACHMENT_ID`.
fn is_attachment_id(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// An attachment a conversation shows: its id, kind, name and type.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    id: String,
    kind: &'static str,
    name: String,
    mime: String,
}

/// `conversationAttachments(messages)`: the handles of the attachments a conversation already shows, newest last. Only what
/// the runtime recorded in structured fields counts: a user message's attachment records and stored reference parts, and a
/// room speech row's stored files. Assistant and tool messages hold what a model or tool wrote and never name one.
///
/// The resolution rule ([`shown_attachment`] reads it): a handle is a name and the bytes shown under it. A name resolves to
/// the bytes most recently shown under that name; only a record or part that carries the name in its own message makes it
/// newer, so other names sharing those bytes never move it. A part that carries no name never changes what any name
/// resolves to: in a message that names its bytes it adds nothing, and elsewhere (a row stored before records held names)
/// it is shown under the generic name `attachment`. An id resolves to its bytes, under the newest handle that shows them.
fn conversation_attachments(messages: &Value) -> Vec<Shown> {
    // `String(a || b).slice(0, limit)`, `None` when neither is truthy.
    let text = |values: [Option<&Value>; 2], limit: usize| {
        values.into_iter().flatten().find(|v| truthy(v)).map(|v| mixdog_js::slice_utf16(&value_to_string(v), limit))
    };
    let mut found: Vec<Shown> = Vec::new();
    for message in messages.as_array().map_or(&[][..], Vec::as_slice) {
        let meta = message.get("meta");
        let user = message.get("role").and_then(Value::as_str) == Some("user");
        let room = meta.and_then(|m| m.get("room"));
        let speech = meta.and_then(|m| m.get("source")).and_then(Value::as_str) == Some(mixdog_core_base::rooms::ids::ROOM_ROW_SOURCE)
            && room.and_then(|r| r.get("kind")).and_then(Value::as_str) == Some("speech");
        if !user && !speech {
            continue;
        }
        // What the message shows: (id, kind, name, type), its records first.
        let mut shown: Vec<(String, &'static str, Option<String>, Option<String>)> = Vec::new();
        let mut show = |id: Option<&Value>, kind: Option<&str>, name: Option<String>, mime: Option<String>| {
            let id = id.filter(|v| truthy(v)).map(value_to_string).unwrap_or_default();
            let kind = match kind {
                Some("image") => "image",
                Some("text") => "text",
                _ => "file",
            };
            if is_attachment_id(&id) {
                shown.push((id, kind, name, mime));
            }
        };
        let records = crate::bots::delivery::rows::normalize_attachments(meta.and_then(|m| m.get("transcript")).and_then(|t| t.get("attachments")));
        for record in &records {
            show(
                record.get("id"),
                record.get("kind").and_then(Value::as_str),
                text([record.get("name"), None], 200),
                text([record.get("mimeType"), None], 100),
            );
        }
        let content = message.get("content").and_then(Value::as_array).filter(|_| user);
        let room_parts = room.and_then(|r| r.get("parts")).and_then(Value::as_array);
        for part in content.into_iter().flatten().chain(room_parts.into_iter().flatten()) {
            let Some(kind) = part.get("type").and_then(Value::as_str).filter(|k| matches!(*k, "image" | "file" | "text")) else { continue };
            if !part.get("attachmentRef").is_some_and(truthy) || (kind == "text" && !part.get("textKind").is_some_and(truthy)) {
                continue;
            }
            let (name, mime) = (text([part.get("filename"), part.get("name")], 200), text([part.get("mimeType"), part.get("mediaType")], 100));
            show(part.get("attachmentRef"), Some(kind), name, mime);
        }
        let named: Vec<String> = shown.iter().filter(|(_, _, name, _)| name.is_some()).map(|(id, ..)| id.clone()).collect();
        for (id, kind, name, mime) in shown {
            if name.is_none() && named.contains(&id) {
                continue;
            }
            let name = name.unwrap_or_else(|| "attachment".to_owned());
            if let Some(at) = found.iter().position(|handle| handle.id == id && handle.name == name) {
                let handle = found.remove(at);
                found.push(handle);
                continue;
            }
            // A stored text part states no type: it takes the type its bytes were shown with.
            let mime = mime
                .or_else(|| found.iter().rev().find(|handle| handle.id == id).map(|handle| handle.mime.clone()))
                .unwrap_or_else(|| (if kind == "image" { "image/png" } else { "application/octet-stream" }).to_owned());
            found.push(Shown { id, kind, name, mime });
        }
    }
    for handle in found.iter_mut().filter(|handle| handle.kind == "file") {
        let untyped = handle.mime == "application/octet-stream";
        if let Some(format) = media_format(&handle.mime).or_else(|| media_format_of_name(&handle.name).filter(|_| untyped)) {
            format.mime.clone_into(&mut handle.mime);
        }
    }
    found
}

/// Where the user picked the attachment `shown`, as the newest message that shows it says.
fn shown_source(messages: &Value, shown: &Shown) -> Option<String> {
    let user = messages.as_array().into_iter().flatten().rev().filter(|message| message["role"] == "user");
    user.filter_map(|message| message["content"].as_array())
        .flatten()
        .find(|part| part["attachmentRef"] == shown.id && part["filename"] == shown.name && part["sourcePath"].is_string())
        .and_then(|part| part["sourcePath"].as_str().map(str::to_owned))
}

/// `referencePart`: a stored reference part of one attachment, as a desktop prompt carries it.
fn reference_part(kind: &str, reference: &str, mime: &str, name: &str, size: u64, source: Option<&str>) -> Value {
    let mut part = Map::new();
    part.insert("type".into(), json!(kind));
    if kind == "text" {
        part.insert("textKind".into(), json!("file"));
    }
    part.insert("attachmentRef".into(), json!(reference));
    part.insert("sizeBytes".into(), json!(size));
    part.insert("mimeType".into(), json!(mime));
    part.insert("filename".into(), json!(name));
    if let Some(source) = source {
        part.insert("sourcePath".into(), json!(source));
    }
    Value::Object(part)
}

/// The reference [`store_attachment`] stores `bytes` under, and its refusals, with nothing stored.
pub fn attachment_reference(bytes: &[u8]) -> Result<String, String> {
    check_attachment(bytes)?;
    Ok(mixdog_store::blobs::digest_of(bytes).as_str().trim_start_matches("sha256:").to_owned())
}

fn check_attachment(bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("prompt attachment is empty".to_owned());
    }
    if bytes.len() > MAX_BLOB_BYTES {
        return Err("prompt attachment exceeds the 64 MiB input limit".to_owned());
    }
    Ok(())
}

/// `storeAttachmentBuffer(bytes)`: the bytes stored under their content address; the reference is
/// the digest's 64 hex digits.
pub fn store_attachment<L: WriteLane>(blobs: &BlobStore, lane: &InLane<L>, bytes: &[u8]) -> Result<String, String> {
    check_attachment(bytes)?;
    let digest = blobs.put(lane, bytes).map_err(|e| e.to_string())?;
    Ok(digest.as_str().trim_start_matches("sha256:").to_owned())
}

/// What a caller gives `collect_turn_artifacts` besides the messages.
pub struct Options {
    /// The directory relative paths are read from; the process directory when empty.
    pub cwd: String,
    /// The session's folders (already resolved); a file outside them is left out.
    pub roots: Vec<PathBuf>,
    /// Mixdog's home and data folders as [`sensitive_scopes`] makes them.
    pub scopes: Vec<Vec<String>>,
}
fn base_dir(cwd: &str) -> PathBuf {
    if cwd.is_empty() { std::env::current_dir().unwrap_or_default() } else { PathBuf::from(cwd) }
}
/// `sessionRoots(session)`: the session's folders (its cwd, project and worktree, as the caller
/// lists them), each resolved to its real path; an empty, missing or filesystem-root one is left
/// out, and a folder listed twice counts once. Reads the file system: run it in a lane job.
pub fn session_roots(candidates: &[String]) -> Vec<PathBuf> {
    let base = base_dir("");
    let mut roots: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        if js_trim(candidate).is_empty() {
            continue;
        }
        let Ok(real) = mixdog_workspace::pathguard::canonical(&resolve(&base, candidate)) else { continue };
        if real.parent().is_none() {
            continue;
        }
        let key = same_platform_path(&real.to_string_lossy());
        if !roots.iter().any(|root| same_platform_path(&root.to_string_lossy()) == key) {
            roots.push(real);
        }
    }
    roots
}
pub use sensitive::scopes as sensitive_scopes;
/// The identity of an opened file: its device and file number where the OS gives them, and its
/// creation time.
#[derive(PartialEq)]
struct Identity {
    file: (u64, u64),
    created: Option<std::time::SystemTime>,
}
fn identity(info: &std::fs::Metadata) -> Identity {
    Identity { file: file_number(info), created: info.created().ok() }
}
/// `samePathAndHandle`: every directory on the way to `real` is a real directory, never a link,
/// and the final entry is the file that was opened.
fn same_path_and_handle<L: IoLane>(lane: &InLane<L>, real: &Path, opened: &Identity) -> bool {
    let mut chain: Vec<&Path> = real.ancestors().take_while(|ancestor| ancestor.parent().is_some()).collect();
    chain.reverse();
    for (index, current) in chain.iter().enumerate() {
        let Ok(info) = symlink_metadata(lane, current) else { return false };
        if info.file_type().is_symlink() {
            return false;
        }
        let last = index + 1 == chain.len();
        if !last && !info.is_dir() {
            return false;
        }
        if last {
            return info.is_file() && identity(&info) == *opened;
        }
    }
    false
}
/// For each file a caller named, keyed by the name as given (trimmed): whether the caller's session lets `read` open it
/// without asking; `Err` is why not. Consulted only for a file outside the session's folders.
pub type OutsideReads = HashMap<String, Result<(), String>>;
/// Which files a read may reach.
#[derive(Clone, Copy)]
enum Reach<'a> {
    /// Only files inside [`Options::roots`]: what is collected without being named.
    Roots,
    /// A file the caller named ([`admit_named`]).
    Named(&'a OutsideReads),
}
/// `raw`, a file the caller named for a handoff, from `options.cwd`: resolved and refused as the `read` tool resolves and
/// refuses it, and outside `options.roots` admitted only where `outside` lets the caller's session `read` it unasked;
/// `what` names it in a refusal. Reads the file system: run it in a lane job.
pub fn admit_named(raw: &str, options: &Options, outside: &OutsideReads, what: &str) -> Result<PathBuf, String> {
    let value = js_trim(raw);
    // Judged before the first touch: a refused share is never contacted.
    let absolute = mixdog_tools::fs::admit_read_path(&base_dir(&options.cwd), value)
        .map_err(|refusal| format!("{what} \"{value}\" cannot be read in this session: {}", refusal.strip_prefix("Error: ").unwrap_or(&refusal)))?;
    // A missing file is judged where it would be; its read then fails on its own.
    let real = mixdog_workspace::pathguard::canonical(&absolute).unwrap_or_else(|_| absolute.clone());
    if !options.roots.iter().any(|root| within(root, &real)) {
        let why = match outside.get(value) {
            Some(Ok(())) => return Ok(absolute),
            Some(Err(why)) => why.strip_prefix("Error: ").unwrap_or(why).to_owned(),
            None => "it was not judged".to_owned(),
        };
        return Err(format!("{what} \"{value}\" is outside this session's folders, and this session's `read` does not open it without asking: {why}"));
    }
    Ok(absolute)
}
/// `readContained`: one file within `reach`, read once; `Err` is the reason it was left out, in Node's words without
/// the surface that leads them (`handoffError`).
fn read_contained<L: IoLane>(lane: &InLane<L>, raw: &str, options: &Options, reach: Reach<'_>) -> Result<ContainedFile, String> {
    let value = js_trim(raw);
    if value.is_empty() || value.contains('\0') {
        return Err("an attachment path is empty or invalid".to_owned());
    }
    let absolute = match reach {
        Reach::Roots => resolve(&base_dir(&options.cwd), value),
        Reach::Named(outside) => admit_named(value, options, outside, "attachment")?,
    };
    let missing = || format!("attachment \"{value}\" does not exist");
    let unreadable = |error: &std::io::Error| match error.kind() {
        std::io::ErrorKind::PermissionDenied => format!("attachment \"{value}\" cannot be read: permission denied"),
        std::io::ErrorKind::NotFound => missing(),
        _ => format!("attachment \"{value}\" cannot be read: {error}"),
    };
    let unreached = |error: &std::io::Error| if error.kind() == std::io::ErrorKind::PermissionDenied { unreadable(error) } else { missing() };
    let info = metadata(lane, &absolute).map_err(|error| unreached(&error))?;
    if !info.is_file() {
        return Err(format!("attachment \"{value}\" is not a file"));
    }
    let opened = identity(&info);
    let real = mixdog_workspace::pathguard::canonical(&absolute).map_err(|error| unreached(&error))?;
    if matches!(reach, Reach::Roots) && !options.roots.iter().any(|root| within(root, &real)) {
        return Err(format!("attachment \"{value}\" is outside this session's folders"));
    }
    if sensitive::is_sensitive(&absolute, &options.scopes) || sensitive::is_sensitive(&real, &options.scopes) {
        return Err(format!("attachment \"{value}\" can hold credentials or secrets and is never attached"));
    }
    if !same_path_and_handle(lane, &real, &opened) {
        return Err(format!("attachment \"{value}\" changed while it was opened"));
    }
    let name = real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let head = read_range(lane, &real, 0, HEAD_BYTES).map_err(|error| unreadable(&error))?;
    let mut typ = classify(&name, &head);
    let mut problem = None;
    // At most `each + 1` bytes are ever read, whatever the file claims or grows to.
    let bytes = match typ {
        Some(named) => {
            let each = limits_of(named.kind).0 as usize;
            let read = read_range(lane, &real, 0, each + 1).map_err(|error| unreadable(&error))?;
            (read.len() <= each).then_some(read)
        }
        None => None,
    };
    if let (Some(named), Some(bytes)) = (typ, &bytes) {
        match typed_by_bytes(named, &name, bytes) {
            Ok(shown) => typ = Some(shown),
            Err(why) => problem = Some(why),
        }
    }
    if !same_path_and_handle(lane, &real, &opened) {
        return Err(format!("attachment \"{value}\" changed while it was read"));
    }
    let size = bytes.as_ref().map_or(info.len(), |b| b.len() as u64);
    Ok(ContainedFile { path: real, name, typ, bytes, size, problem })
}
/// `readableCandidates`: the distinct files among `candidates` that can be read inside the roots.
fn readable_candidates<L: IoLane>(lane: &InLane<L>, candidates: &[String], options: &Options) -> Vec<Readable> {
    let base = base_dir(&options.cwd);
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for candidate in candidates {
        let lexical = same_platform_path(&resolve(&base, candidate).to_string_lossy());
        if !seen.insert(lexical.clone()) {
            continue;
        }
        let Ok(file) = read_contained(lane, candidate, options, Reach::Roots) else { continue };
        let key = same_platform_path(&file.path.to_string_lossy());
        if key != lexical && seen.contains(&key) {
            continue;
        }
        seen.insert(key.clone());
        files.push(Readable { file, lexical, key });
    }
    files
}
/// `reportNames`: whether `report` names the produced file `item` among `found`: by its full path or a cwd-relative path
/// resolving to it exactly, or by its bare file name when no other produced file shares that name.
fn report_names(report: &str, item: &Readable, found: &[Readable], cwd: &str) -> bool {
    let flat = |value: &str| value.replace('\\', "/");
    if flat(report).contains(&flat(&item.file.path.to_string_lossy())) {
        return true;
    }
    let plain = REPORT_TOKEN
        .find_iter(report)
        .map(|at| &report[at])
        .map(|token| TRAILING_PUNCTUATION.replace_all_with(&POSITION.replace_all_with(token, |_| String::new()), |_| String::new()))
        .filter(|token| HAS_EXTENSION.is_match(token) && !URL_SCHEME.is_match(token));
    let refs: Vec<String> = reply_paths(report).into_iter().chain(plain).collect();
    let unique = found.iter().filter(|other| other.file.name == item.file.name).count() == 1;
    let base = base_dir(cwd);
    for reference in refs {
        let mut normalized = flat(&reference);
        while let Some(rest) = normalized.strip_prefix("./") {
            normalized = rest.to_owned();
        }
        if !normalized.contains('/') {
            if unique && normalized == item.file.name {
                return true;
            }
            continue;
        }
        let key = same_platform_path(&resolve(&base, &reference).to_string_lossy());
        if key == item.lexical || key == item.key {
            return true;
        }
    }
    false
}
/// `collectUnreportedWrites(messages, { cwd, roots, report })`: the files one turn created or modified, inside the roots,
/// that `report` (the text handed to the owner) does not name, as path-only entries; nothing is stored.
pub fn collect_unreported_writes<L: IoLane>(lane: &InLane<L>, messages: &Value, options: &Options, report: &str) -> Artifacts {
    let found = readable_candidates(lane, &turn_artifact_candidates(messages, true), options);
    let unnamed: Vec<&Readable> = found.iter().filter(|item| !report_names(report, item, &found, &options.cwd)).collect();
    Artifacts { files: unnamed.iter().take(MAX_FILES).map(|item| path_entry(&item.file)).collect(), omitted: unnamed.len().saturating_sub(MAX_FILES) }
}
/// `collectTurnArtifacts(messages, { cwd, roots })`: the files one turn (see `turn_slice`)
/// produced, inside the roots. A file that fits a prompt's types and limits is stored through
/// `store` and carries its attachment `id`; otherwise it is a path-only entry. Secret files,
/// folders and anything outside the roots are left out silently; at most eight are kept and the rest counted.
pub fn collect_turn_artifacts<L: IoLane>(lane: &InLane<L>, messages: &Value, options: &Options, store: &dyn Fn(&[u8]) -> Result<String, String>) -> Artifacts {
    let mut files = Vec::new();
    let mut omitted = 0;
    let mut budget = Budget::default();
    for Readable { file, .. } in readable_candidates(lane, &turn_artifact_candidates(messages, false), options) {
        if files.len() >= MAX_FILES {
            omitted += 1;
            continue;
        }
        let mut entry = path_entry(&file);
        if let (Some(typ), Some(bytes), None) = (file.typ, &file.bytes, &file.problem) {
            let storable = typ.kind != "image" || SUPPORTED_IMAGE_MIME_TYPES.contains(&typ.mime);
            if storable
                && budget.take(typ.kind, bytes.len() as u64)
                && let Ok(id) = store(bytes)
            {
                entry["id"] = Value::String(id);
            }
        }
        files.push(entry);
    }
    Artifacts { files, omitted }
}
/// The distinct, non-empty references of an `attachments` list, at most `MAX_FILES`.
fn handoff_references(refs: &Value) -> Result<Vec<&str>, String> {
    let Some(given) = refs.as_array().filter(|list| list.iter().all(Value::is_string)) else {
        return Err("attachments must be a list of attachment ids or file paths".to_owned());
    };
    let mut list: Vec<&str> = Vec::new();
    for reference in given.iter().filter_map(Value::as_str).map(js_trim).filter(|r| !r.is_empty()) {
        if !list.contains(&reference) {
            list.push(reference);
        }
    }
    if list.len() > MAX_FILES {
        return Err(format!("at most {MAX_FILES} attachments can be passed at once"));
    }
    Ok(list)
}

/// The handle of `known` a reference names, by id or by name, as [`conversation_attachments`]' rule resolves it.
fn shown_attachment<'a>(known: &'a [Shown], reference: &str) -> Option<&'a Shown> {
    known.iter().rev().find(|s| if is_attachment_id(reference) { s.id == reference } else { s.name == reference })
}
/// The refusal for `reference`, which no attachment of the conversation is named and no file is (`why`, the read's
/// refusal): where the conversation shows attachments, it names every handle of them instead of saying no file exists. The
/// list has no cap of its own: the conversation is the caller's model context, which its window already bounds, and the
/// one meant may be any of them (an upload stored without a name has no other handle).
fn unshown(why: String, reference: &str, known: &[Shown]) -> String {
    if known.is_empty() || why != format!("attachment \"{reference}\" does not exist") {
        return why;
    }
    let handles: Vec<String> = known.iter().rev().map(|shown| format!("\"{}\" {}", shown.name, shown.id)).collect();
    format!(
        "attachment \"{reference}\" is no file and names no attachment of this conversation; pass the id of the one meant (name id, newest first): {}",
        handles.join(", ")
    )
}

/// The references of `refs` that [`resolve_handoff_attachments`] reads as files: those the caller's conversation
/// (`messages`) shows no attachment for.
pub fn handoff_paths(refs: &Value, messages: &Value) -> Vec<String> {
    let Ok(list) = handoff_references(refs) else { return Vec::new() };
    let known = conversation_attachments(messages);
    list.into_iter().filter(|reference| !is_attachment_id(reference) && shown_attachment(&known, reference).is_none()).map(str::to_owned).collect()
}
/// `resolveHandoffAttachments(refs,{ messages, roots, cwd, surface })`: the prompt parts for the `attachments` of a
/// `session` or `agent` call. Each reference is an attachment the caller's conversation shows (`messages`), by its id or
/// by its file name (the newest of that name), or a file the caller names ([`admit_named`] against `outside`), which is
/// read once and stored through `store`. `stored_len` answers the size of a stored attachment
/// (`readAttachmentBuffer(id).length`), `None` when the store no longer holds it. `Err` is the text Node throws: an
/// unknown id, a path `read` refuses, a secret file, an unsupported type or a limit, naming the reference.
#[allow(clippy::too_many_arguments, reason = "one resolution, its inputs as Node's call passes them")]
pub fn resolve_handoff_attachments<L: IoLane>(
    lane: &InLane<L>,
    refs: &Value,
    messages: &Value,
    options: &Options,
    outside: &OutsideReads,
    surface: &str,
    stored_len: &dyn Fn(&str) -> Option<u64>,
    store: &dyn Fn(&[u8]) -> Result<String, String>,
) -> Result<Handoff, String> {
    let refused = |message: String| format!("{surface}: {message}");
    if refs.is_null() {
        return Ok(Handoff::default());
    }
    let list = handoff_references(refs).map_err(refused)?;
    let known = conversation_attachments(messages);
    let mut budget = Budget::default();
    let mut out = Handoff::default();
    for reference in list {
        let by_id = is_attachment_id(reference);
        let shown = shown_attachment(&known, reference);
        if by_id && shown.is_none() {
            return Err(refused(format!("attachment {reference} is not in this conversation")));
        }
        let (id, kind, name, mime, size, source) = match shown {
            Some(shown) => {
                let size = stored_len(&shown.id).ok_or_else(|| refused(format!("attachment \"{reference}\" is no longer stored")))?;
                (shown.id.clone(), shown.kind, shown.name.clone(), shown.mime.clone(), size, shown_source(messages, shown))
            }
            None => {
                let file = read_contained(lane, reference, options, Reach::Named(outside)).map_err(|why| refused(unshown(why, reference, &known)))?;
                let Some(typ) = file.typ else {
                    return Err(refused(format!(
                        "attachment \"{reference}\" is not an image, PDF, Office, audio, video or text file; give its path in the message instead"
                    )));
                };
                let Some(bytes) = file.bytes else {
                    return Err(refused(format!("attachment \"{reference}\" is larger than the attachment limit; give its path in the message instead")));
                };
                if let Some(why) = file.problem {
                    return Err(refused(format!("attachment \"{reference}\" {why}")));
                }
                if typ.kind == "image" && !SUPPORTED_IMAGE_MIME_TYPES.contains(&typ.mime) {
                    return Err(refused(format!("attachment \"{reference}\" is not a PNG, JPEG, GIF or WebP image")));
                }
                // The store's own refusal (an empty file) is thrown as it is, without the surface.
                let source = file.path.to_string_lossy().into_owned();
                (store(&bytes)?, typ.kind, file.name, typ.mime.to_owned(), bytes.len() as u64, Some(source))
            }
        };
        if !budget.take(kind, size) {
            return Err(refused(format!("attachment \"{name}\" exceeds the attachment size limits")));
        }
        out.parts.push(reference_part(kind, &id, &mime, &name, size, source.as_deref()));
        out.records.push(json!({ "id": id, "attachmentRef": id, "kind": kind, "name": name, "mimeType": mime, "size": size }));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use mixdog_rt::{CancellationToken, DurabilityIo, LaneToken};

    use super::*;

    #[test]
    fn percent_escapes_decode_as_decode_uri_does() {
        assert_eq!(decode_uri("sp%20ace.txt").as_deref(), Some("sp ace.txt"));
        assert_eq!(decode_uri("a%2Fb%23c%E2%82%AC").as_deref(), Some("a%2Fb%23c\u{20ac}"));
        assert_eq!(decode_uri("%E0%A4%A.txt"), None);
        assert_eq!(decode_uri("%C0%80"), None);
    }

    fn on_lane<R: Send + 'static>(job: impl FnOnce(&InLane<DurabilityIo>) -> R + Send + 'static) -> R {
        let lanes = mixdog_rt::testing::tokens();
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async { lanes.durability_io.submit(&CancellationToken::new(), job).unwrap().await.unwrap() })
    }
    /// An agent's report lists the files its turn wrote that the report does not name: here the one it left out.
    #[test]
    fn unreported_writes_are_the_edited_files_the_report_does_not_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = mixdog_workspace::pathguard::canonical(dir.path()).unwrap();
        let (named, unnamed) = (root.join("named.txt"), root.join("unnamed.txt"));
        let (a, b) = (named.clone(), unnamed.clone());
        on_lane(move |lane| {
            for file in [&a, &b] {
                mixdog_statefile::append_file(lane, file, b"x").unwrap();
            }
        });
        let edit = |path: &Path| json!({ "role": "assistant", "content": "", "toolCalls": [{ "name": "edit", "arguments": { "file_path": path.to_string_lossy() } }] });
        let messages = Value::Array(vec![edit(&named), edit(&unnamed)]);
        let report = format!("Edited {}", named.display());
        let cwd = root.to_string_lossy().into_owned();
        let found = on_lane(move |lane| collect_unreported_writes(lane, &messages, &Options { cwd, roots: vec![root], scopes: Vec::new() }, &report));
        let names: Vec<&str> = found.files.iter().filter_map(|file| file["name"].as_str()).collect();
        assert_eq!((names, found.omitted), (vec!["unnamed.txt"], 0));
    }
    /// 0.1 s of 8 kHz mono 16-bit silence.
    fn wav() -> Vec<u8> {
        let header = [&b"RIFF"[..], &1636_u32.to_le_bytes(), b"WAVEfmt ", &16_u32.to_le_bytes(), &[1, 0, 1, 0], &8000_u32.to_le_bytes()].concat();
        [header, 16_000_u32.to_le_bytes().to_vec(), vec![2, 0, 16, 0], b"data".to_vec(), 1600_u32.to_le_bytes().to_vec(), vec![0; 1600]].concat()
    }

    /// `refs` handed over from a folder holding `files`, with a conversation showing `messages`.
    fn handed(files: Vec<(&'static str, Vec<u8>)>, messages: Value, refs: Value) -> Result<Vec<Value>, String> {
        let dir = tempfile::tempdir().unwrap();
        let root = mixdog_workspace::pathguard::canonical(dir.path()).unwrap();
        on_lane(move |lane| {
            for (name, bytes) in files {
                mixdog_statefile::append_file(lane, &root.join(name), &bytes).unwrap();
            }
            let options = Options { cwd: root.to_string_lossy().into_owned(), roots: vec![root.clone()], scopes: Vec::new() };
            let store = |bytes: &[u8]| Ok(mixdog_store::blobs::digest_of(bytes).as_str().trim_start_matches("sha256:").to_owned());
            resolve_handoff_attachments(lane, &refs, &messages, &options, &OutsideReads::new(), "agent", &|_| Some(9), &store).map(|found| found.parts)
        })
    }

    #[test]
    fn an_audio_or_video_file_is_handed_over_as_a_file_part_of_its_canonical_type() {
        // An MP3 frame and the next one's start; a WebM whose name says so; a WAV misnamed `.mp3` is what its bytes are.
        let mut mp3 = vec![0; 834];
        for at in [0, 417] {
            mp3[at..at + 4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        }
        let mp4 = [&[0, 0, 0, 16][..], b"ftypisom", &[0; 4]].concat();
        let files = vec![("a.wav", wav()), ("b.mp3", mp3), ("c.mp4", mp4), ("d.mp3", wav())];
        let parts = handed(files, Value::Null, json!(["a.wav", "b.mp3", "c.mp4", "d.mp3"])).unwrap();
        let shown: Vec<(&str, &str)> = parts.iter().map(|part| (part["type"].as_str().unwrap(), part["mimeType"].as_str().unwrap())).collect();
        assert_eq!(shown, [("file", "audio/wav"), ("file", "audio/mpeg"), ("file", "video/mp4"), ("file", "audio/wav")]);
    }

    #[test]
    fn a_hangul_document_is_handed_over_as_a_file_part_of_its_type() {
        let files = vec![("form.hwp", b"\xd0\xcf\x11\xe0".to_vec()), ("form.HWPX", b"PK\x03\x04".to_vec())];
        let parts = handed(files, Value::Null, json!(["form.hwp", "form.HWPX"])).unwrap();
        let shown: Vec<(&str, &str)> = parts.iter().map(|part| (part["type"].as_str().unwrap(), part["mimeType"].as_str().unwrap())).collect();
        assert_eq!(shown, [("file", "application/x-hwp"), ("file", "application/hwp+zip")]);
    }

    #[test]
    fn an_audio_file_the_conversation_shows_goes_on_under_its_canonical_type() {
        let (named, untyped) = ("a".repeat(64), "b".repeat(64));
        let part = |id: &str, name: &str, mime: &str| json!({ "type": "file", "attachmentRef": id, "filename": name, "mimeType": mime });
        let messages =
            json!([{ "role": "user", "content": [part(&named, "memo.wav", "audio/x-wav"), part(&untyped, "talk.mp3", "application/octet-stream")] }]);
        let parts = handed(Vec::new(), messages, json!([named, "talk.mp3"])).unwrap();
        assert_eq!((parts[0]["mimeType"].as_str(), parts[1]["mimeType"].as_str()), (Some("audio/wav"), Some("audio/mpeg")));
    }

    #[test]
    fn a_file_that_is_not_what_its_name_says_is_refused_with_the_reason() {
        let refused = |name: &'static str, bytes: &[u8]| handed(vec![(name, bytes.to_vec())], Value::Null, json!([name])).unwrap_err();
        assert_eq!(refused("a.txt", b"ab\0cd"), "agent: attachment \"a.txt\" holds binary data, not text");
        assert_eq!(refused("a.csv", b"\xc7\xd1\xb1\xdb\n"), "agent: attachment \"a.csv\" is not UTF-8 text");
        assert_eq!(refused("a.md", b"\xff\xfea\0"), "agent: attachment \"a.md\" is UTF-16 text; save it as UTF-8 to attach it");
        assert_eq!(
            refused("a.png", b"<html>not found</html>"),
            "agent: attachment \"a.png\" is named as an image, but its content is not a PNG, JPEG, GIF or WebP image"
        );
        assert_eq!(refused("a.mp3", b"<html>not found</html>"), "agent: attachment \"a.mp3\" is named as MP3 audio, but its content is not audio or video");
        assert_eq!(
            refused("a.zip", b"PK\x03\x04"),
            "agent: attachment \"a.zip\" is not an image, PDF, Office, audio, video or text file; give its path in the message instead"
        );
    }

    #[test]
    fn a_handed_over_file_says_where_it_is_and_a_shown_one_where_the_user_picked_it() {
        let parts = handed(vec![("notes.md", b"hello\n".to_vec())], Value::Null, json!(["notes.md"])).unwrap();
        let source = Path::new(parts[0]["sourcePath"].as_str().expect("its path"));
        assert!(source.is_absolute() && source.ends_with("notes.md"), "{}", source.display());
        let id = "a".repeat(64);
        let picked = json!({ "type": "file", "attachmentRef": id, "filename": "plan.pdf", "mimeType": "application/pdf", "sourcePath": "/home/me/plan.pdf" });
        let shown = json!([{ "role": "user", "content": [picked] }]);
        assert_eq!(handed(Vec::new(), shown, json!(["plan.pdf"])).unwrap()[0]["sourcePath"], "/home/me/plan.pdf");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_may_not_be_read_says_so_and_not_that_it_is_missing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = mixdog_workspace::pathguard::canonical(dir.path()).unwrap();
        let refused = on_lane(move |lane| {
            let file = root.join("a.md");
            mixdog_statefile::append_file(lane, &file, b"x").unwrap();
            mixdog_fsio::set_permissions(lane, &file, std::fs::Permissions::from_mode(0o000)).unwrap();
            // A superuser reads it all the same.
            if read_range(lane, &file, 0, 1).is_ok() {
                return None;
            }
            let options = Options { cwd: root.to_string_lossy().into_owned(), roots: vec![root.clone()], scopes: Vec::new() };
            read_contained(lane, "a.md", &options, Reach::Named(&OutsideReads::new())).err()
        });
        if let Some(refused) = refused {
            assert_eq!(refused, "attachment \"a.md\" cannot be read: permission denied");
        }
    }

    #[test]
    fn a_turns_audio_file_is_stored_and_one_that_is_not_audio_is_named_by_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = mixdog_workspace::pathguard::canonical(dir.path()).unwrap();
        let found = on_lane(move |lane| {
            mixdog_statefile::append_file(lane, &root.join("memo.wav"), &wav()).unwrap();
            mixdog_statefile::append_file(lane, &root.join("fake.mp3"), b"not sound").unwrap();
            let messages = json!([{ "role": "assistant", "content": "See `memo.wav` and `fake.mp3`." }]);
            let options = Options { cwd: root.to_string_lossy().into_owned(), roots: vec![root.clone()], scopes: Vec::new() };
            collect_turn_artifacts(lane, &messages, &options, &|_| Ok("id".to_owned()))
        });
        assert_eq!((found.files[0]["mimeType"].as_str(), found.files[0]["id"].as_str()), (Some("audio/wav"), Some("id")));
        assert_eq!((found.files[1]["name"].as_str(), found.files[1].get("id")), (Some("fake.mp3"), None));
    }

    #[test]
    fn a_stored_attachment_is_readable_under_its_reference() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_path_buf();
        let blobs = BlobStore::new(&data);
        let reference = on_lane(move |lane| store_attachment(&blobs, lane, b"hello\n")).unwrap();
        assert_eq!(reference.len(), 64);
        let stored = data.join(mixdog_store::schema::blob::BLOB_DIR).join(&reference[..2]).join(&reference);
        assert_eq!(mixdog_statefile::read_content(&stored).unwrap().unwrap(), b"hello\n");
        let blobs = BlobStore::new(&data);
        assert!(on_lane(move |lane| store_attachment(&blobs, lane, b"")).is_err());
    }
    #[test]
    fn session_roots_are_real_distinct_non_root_folders() {
        let dir = tempfile::tempdir().unwrap();
        let real = mixdog_workspace::pathguard::canonical(dir.path()).unwrap();
        let inner = real.join("inner");
        let made = inner.clone();
        on_lane(move |lane| mixdog_statefile::create_private_dir_all(lane, &made).unwrap());
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let roots = session_roots(&[
            String::new(),
            "  ".into(),
            text(&real),
            text(&real.join("inner").join("..")),
            text(&inner),
            text(&real.join("missing")),
            text(real.ancestors().last().unwrap()),
        ]);
        assert_eq!(roots, [real, inner]);
    }
    /// A file the caller names is admitted inside the session's folders whatever its `read` answers, and outside them
    /// only where that `read` opens it unasked, refused with the reason elsewhere; `~/` names the home folder, as it
    /// does to `read`.
    #[test]
    fn a_named_file_outside_the_folders_is_admitted_only_where_read_runs_unasked() {
        let dir = tempfile::tempdir().unwrap();
        let base = mixdog_workspace::pathguard::canonical(dir.path()).unwrap();
        let (root, other) = (base.join("proj"), base.join("other"));
        let (a, b) = (root.clone(), other.clone());
        on_lane(move |lane| {
            mixdog_statefile::create_private_dir_all(lane, &a.join("~")).unwrap();
            mixdog_statefile::create_private_dir_all(lane, &b).unwrap();
            mixdog_statefile::append_file(lane, &a.join("inside.md"), b"x").unwrap();
            mixdog_statefile::append_file(lane, &a.join("~").join("notes.md"), b"x").unwrap();
            mixdog_statefile::append_file(lane, &b.join("outside.md"), b"x").unwrap();
        });
        let options = Options { cwd: root.to_string_lossy().into_owned(), roots: vec![root.clone()], scopes: Vec::new() };
        let outside = other.join("outside.md").to_string_lossy().into_owned();
        let verdicts = |verdict: Result<(), String>| {
            OutsideReads::from([(outside.clone(), verdict.clone()), ("inside.md".to_owned(), verdict.clone()), ("~/notes.md".to_owned(), verdict)])
        };
        let (free, asks) = (verdicts(Ok(())), verdicts(Err("Error: tool \"read\" denied by hook: no".to_owned())));
        assert!(admit_named(&outside, &options, &free, "file").is_ok());
        assert_eq!(
            admit_named(&outside, &options, &asks, "file"),
            Err(format!(
                "file \"{outside}\" is outside this session's folders, and this session's `read` does not open it without asking: tool \"read\" denied by hook: no"
            ))
        );
        assert!(admit_named("inside.md", &options, &asks, "file").is_ok());
        let home = admit_named("~/notes.md", &options, &free, "file").unwrap();
        assert!(!home.starts_with(&root), "{}", home.display());
    }
}
