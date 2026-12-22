#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "blocking file bodies run only as lane jobs (lanes::run_fallible); the service never calls them on an async thread"
)]

use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::path::Path;
use std::path::PathBuf;

use base64::Engine;
use serde_json::Value;
use serde_json::json;

use crate::error::WsError;
use crate::error::WsResult;
use crate::ident::handle_stat_with_version;
use crate::ident::mtime_ms;
use crate::inplace::open_authorized_ro;
use crate::nodeerr::AtPath;
use crate::pageserver::policy::file_extension;
use crate::pageserver::policy::page_asset_type;
use crate::pathguard::project_entry_path;

/// `REMOTE_PREVIEW_MAX_READ_BYTES`.
pub const RANGE_MAX: u64 = 4 * 1024 * 1024;
const UNSUPPORTED: &str = "This file type does not support an in-app preview.";

/// `FILE_PREVIEW_TYPES` (`shared/file-preview.ts`): the kind and mime of a browser-native preview.
pub fn file_preview_type(path: &Path) -> Option<(&'static str, &'static str)> {
    let extension = file_extension(path);
    if let Some(media_type) = mixdog_imaging::Format::browser_media_type(&extension) {
        return Some(("image", media_type));
    }
    Some(match extension.as_str() {
        "bmp" => ("image", "image/bmp"),
        "ico" => ("image", "image/x-icon"),
        "pdf" => ("pdf", "application/pdf"),
        "mp3" => ("audio", "audio/mpeg"),
        "wav" => ("audio", "audio/wav"),
        "ogg" | "oga" | "opus" => ("audio", "audio/ogg"),
        "m4a" => ("audio", "audio/mp4"),
        "aac" => ("audio", "audio/aac"),
        "flac" => ("audio", "audio/flac"),
        "mp4" => ("video", "video/mp4"),
        "m4v" => ("video", "video/x-m4v"),
        "webm" => ("video", "video/webm"),
        "ogv" => ("video", "video/ogg"),
        "mov" => ("video", "video/quicktime"),
        _ => return None,
    })
}

/// `previewProjectFile`: what the file is for a preview, its size and time.
pub fn preview_file(root: &Path, rel: &str) -> WsResult<Value> {
    let absolute = project_entry_path(root, rel)?;
    let (kind, mime) = file_preview_type(&absolute).ok_or_else(|| WsError::plain(UNSUPPORTED))?;
    let opened = open_authorized_ro(&absolute, root)?;
    let meta = opened.file.metadata().at("fstat", &absolute)?;
    Ok(json!({ "kind": kind, "mime": mime, "mtimeMs": mtime_ms(&meta), "size": meta.len() }))
}

/// The file a preview's read of `rel` under `root` may serve, and its type, or the refusal.
pub(crate) fn previewed(root: &Path, rel: &str) -> WsResult<(PathBuf, &'static str)> {
    let absolute = project_entry_path(root, rel)?;
    let mime = match file_preview_type(&absolute) {
        Some((_, mime)) => mime,
        // A preview's path must also start with `root` exactly as written, not only case-folded.
        None => page_asset_type(root, &absolute, None).filter(|_| absolute.strip_prefix(root).is_ok()).ok_or_else(|| WsError::plain(UNSUPPORTED))?,
    };
    Ok((absolute, mime))
}

/// `readPreviewRange`: up to `length` bytes of the file from `offset`, base64, with the file's size and time.
pub fn preview_range(root: &Path, rel: &str, offset: u64, length: u64) -> WsResult<Value> {
    let (absolute, mime) = previewed(root, rel)?;
    let mut opened = open_authorized_ro(&absolute, root)?;
    read_window(&mut opened.file, &absolute, mime, offset, length)
}

/// A window of an opened (and authorized) file. `version` names the file's content by device, inode, change time, modification time
/// and size: a reader joins windows only of one `version`, since size and modification time alone survive a replacement that keeps
/// its time.
pub(crate) struct Window {
    pub bytes: Vec<u8>,
    pub size: u64,
    pub mtime_ms: f64,
    pub version: String,
}

pub(crate) fn window(file: &mut std::fs::File, absolute: &Path, offset: u64, length: u64) -> WsResult<Window> {
    let (meta, stamp) = handle_stat_with_version(file).at("fstat", absolute)?;
    let wanted = length.min(meta.len().saturating_sub(offset)) as usize;
    let mut bytes = vec![0u8; wanted];
    let mut filled = 0;
    if wanted > 0 {
        file.seek(SeekFrom::Start(offset)).at("read", absolute)?;
        while filled < wanted {
            let read = file.read(&mut bytes[filled..]).at("read", absolute)?;
            if read == 0 {
                break;
            }
            filled += read;
        }
    }
    bytes.truncate(filled);
    let version = format!("{}:{}:{}:{}:{}", stamp.dev, stamp.ino, stamp.ctime_ns, stamp.mtime_ns, stamp.size);
    Ok(Window { bytes, size: meta.len(), mtime_ms: mtime_ms(&meta), version })
}

/// The [`window`] that [`preview_range`] answers; a visualize pane's read is the same answer (`visualize_pane::range`).
pub(crate) fn read_window(file: &mut std::fs::File, absolute: &Path, mime: &str, offset: u64, length: u64) -> WsResult<Value> {
    let window = window(file, absolute, offset, length)?;
    Ok(json!({
        "data": base64::engine::general_purpose::STANDARD.encode(&window.bytes),
        "mime": mime,
        "offset": offset,
        "mtimeMs": window.mtime_ms,
        "size": window.size,
        "version": window.version,
    }))
}
