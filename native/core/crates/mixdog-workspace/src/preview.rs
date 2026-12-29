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

use crate::error::Reason;
use crate::error::WsError;
use crate::error::WsResult;
use crate::ident::FileId;
use crate::ident::FileVersion;
use crate::ident::StatVersion;
use crate::ident::handle_stat_with_version;
use crate::ident::mtime_ms;
use crate::inplace::open_authorized_ro;
use crate::media_lease::LeaseOf;
use crate::media_lease::Mint;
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

/// How often an answer is made for a file that keeps changing under it before that is told.
const SETTLE_TRIES: usize = 3;

/// `answer`, made anew when the file changed while it was made.
pub(crate) fn settled<T>(mut answer: impl FnMut() -> WsResult<T>) -> WsResult<T> {
    for _ in 1..SETTLE_TRIES {
        match answer() {
            Err(error) if error.reason == Reason::Changed => {}
            done => return done,
        }
    }
    answer()
}

/// `previewProjectFile`: what the file is for a preview, its size, time and version, a picture as `fit` asks for it, and the lease
/// `mint` gives of an image, audio or video.
pub(crate) fn preview_file(root: &Path, rel: &str, fit: Option<&crate::fitted::FitAsk>, mint: Option<Mint<'_>>) -> WsResult<Value> {
    settled(|| {
        let absolute = project_entry_path(root, rel)?;
        let (kind, mime) = file_preview_type(&absolute).ok_or_else(|| WsError::plain(UNSUPPORTED))?;
        let mut opened = open_authorized_ro(&absolute, root)?;
        let stamp = window(&mut opened.file, &absolute, 0, 0)?;
        let mut answer = json!({ "kind": kind, "mime": mime, "mtimeMs": stamp.mtime_ms, "size": stamp.size, "version": stamp.version() });
        if let Some(fit) = fit.filter(|_| kind == "image") {
            crate::fitted::add(&mut opened.file, &absolute, &stamp, fit, &mut answer)?;
        }
        if kind != "pdf" {
            let version = stamp.media_version();
            if let Some(mint) = mint {
                answer["mediaAssetId"] = json!(mint(LeaseOf { root, rel, mime, version: Some(&version) })?);
            }
            answer["mediaVersion"] = json!(version);
        }
        Ok(answer)
    })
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
    settled(|| {
        let (absolute, mime) = previewed(root, rel)?;
        let mut opened = open_authorized_ro(&absolute, root)?;
        read_window(&mut opened.file, &absolute, mime, offset, length)
    })
}

/// A window of an opened (and authorized) file, all of it of the file as `stamp` names it.
pub(crate) struct Window {
    pub bytes: Vec<u8>,
    pub size: u64,
    pub mtime_ms: f64,
    pub stamp: StatVersion,
}

impl Window {
    /// The file's content by device, inode, change time, modification time and size: a reader joins windows only of one version, since
    /// size and modification time alone survive a replacement that keeps its time.
    pub fn version(&self) -> String {
        let stamp = &self.stamp;
        format!("{}:{}:{}:{}:{}", stamp.dev, stamp.ino, stamp.ctime_ns, stamp.mtime_ns, stamp.size)
    }

    /// The version the media lane names the same file by (`LeasedFile::version`): what a phone keeps its bytes under.
    pub fn media_version(&self) -> String {
        let StatVersion { mtime_ns, size, ino, dev, .. } = self.stamp;
        crate::transfer::version_string(&FileVersion { id: FileId { volume: dev, index: ino }, size, mtime_ns })
    }
}

/// All bytes of the file `of` was read of, or its refusal once it changed.
pub(crate) fn whole(file: &mut std::fs::File, absolute: &Path, of: &Window) -> WsResult<Vec<u8>> {
    let read = window(file, absolute, 0, of.size)?;
    if read.stamp == of.stamp { Ok(read.bytes) } else { Err(WsError::changed()) }
}

#[cfg(test)]
thread_local! {
    /// Told the file of each read of [`window`] on this thread, just before it.
    pub(crate) static READING: std::cell::RefCell<Option<Box<dyn FnMut(&Path)>>> = const { std::cell::RefCell::new(None) };
}

/// Up to `length` bytes of the file from `offset`, refused as changed when they were written meanwhile.
pub(crate) fn window(file: &mut std::fs::File, absolute: &Path, offset: u64, length: u64) -> WsResult<Window> {
    let (meta, stamp) = handle_stat_with_version(file).at("fstat", absolute)?;
    let wanted = length.min(meta.len().saturating_sub(offset)) as usize;
    let mut bytes = vec![0u8; wanted];
    let mut filled = 0;
    if wanted > 0 {
        #[cfg(test)]
        READING.with_borrow_mut(|told| told.iter_mut().for_each(|told| told(absolute)));
        file.seek(SeekFrom::Start(offset)).at("read", absolute)?;
        while filled < wanted {
            let read = file.read(&mut bytes[filled..]).at("read", absolute)?;
            if read == 0 {
                break;
            }
            filled += read;
        }
        if handle_stat_with_version(file).at("fstat", absolute)?.1 != stamp {
            return Err(WsError::changed());
        }
    }
    bytes.truncate(filled);
    Ok(Window { bytes, size: meta.len(), mtime_ms: mtime_ms(&meta), stamp })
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
        "version": window.version(),
    }))
}
