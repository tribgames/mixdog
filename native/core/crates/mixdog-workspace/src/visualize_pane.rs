#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "blocking file bodies run only as lane jobs (lanes::run_fallible); the service never calls them on an async thread"
)]
//! A paired phone's reads of a visualize pane's files (Node `remote-visualize.ts`: `servedFile`, `visualizePaneFile`,
//! `visualizePaneRange`). Main hands the core each tab's panes with their resolved files (`mixdog_exthost::VisualizePanes`); a
//! phone only ever names a tab, a pane and a path relative to a pane's root. Containment is re-resolved on every call (a folder
//! swapped for a link to outside the root fails closed), and the bytes are read from the file as opened and authorized.

use std::path::Path;
use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use crate::error::Reason;
use crate::error::WsError;
use crate::error::WsResult;
use crate::ident::mtime_ms;
use crate::inplace::open_authorized_ro;
use crate::lanes::run_fallible;
use crate::media_lease::LeaseOf;
use crate::media_lease::Mint;
use crate::nodeerr::AtPath;
use crate::pageserver::policy::page_asset_type;
use crate::pathguard::canonical;
use crate::pathguard::comparable;
use crate::pathguard::project_entry_path;
use crate::pathguard::resolve;
use crate::preview::file_preview_type;
use crate::preview::previewed;
use crate::preview::read_window;
use crate::preview::settled;
use crate::preview::whole;
use crate::preview::window;

/// Largest HTML page file hashed into a `contentId` for client caching; larger pages still open without a content identity
/// (skipping the client page cache).
pub const PAGE_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Largest HTML page [`page`] reads for a phone that takes its large inline data in pieces (`PageAsk::large`), and for one of 1.5.10
/// or before, which holds each whole.
const PAGE_READ_MAX_BYTES: u64 = 256 * 1024 * 1024;
const PAGE_READ_WHOLE_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// The most pieces of a page one [`page`] call names: as many as the parts of the largest page leave between them.
const PAGE_PIECES_MAX: usize = PAGE_READ_MAX_BYTES as usize / PART_MIN_BYTES + 1;
/// The most page text one [`page`] answer carries, its large inline data left out.
const PAGE_TEXT_MAX_BYTES: usize = 8 * 1024 * 1024;
/// A `data:` body from this length on is left out of the page's text and read on its own.
const PART_MIN_BYTES: usize = 16 * 1024;
/// How much of a picture's start is read for its size.
const HEAD_BYTES: u64 = 64 * 1024;
/// The most files one [`assets`] call names, and the most bytes its answer carries.
pub const ASSETS_MAX: usize = 256;
const ASSETS_MAX_BYTES: u64 = 4 * 1024 * 1024;
const NOT_IN_TAB: &str = "This file is not part of the visualize tab.";
const UNSUPPORTED: &str = "This file type does not support an in-app preview.";

/// One pane of a tab as the desktop published it (`VisualizeHostPane`).
#[derive(Clone, Debug)]
pub struct TabPane {
    pub kind: String,
    /// The pane's resolved file; empty for an inline pane.
    pub path: PathBuf,
    /// The pane's root, else the tab's working directory (`rootOf`).
    pub root: PathBuf,
    pub inline: bool,
    pub version: Option<i64>,
}

/// What a request is read under: `root` is the folder its `rel` is relative to (the asked pane's root, else the tab's cwd), and
/// `panes` every pane of the tab.
#[derive(Clone, Debug)]
pub struct PaneScope {
    pub root: PathBuf,
    pub panes: Vec<TabPane>,
}

struct Served {
    root: PathBuf,
    absolute: PathBuf,
    mime: &'static str,
}

/// `servedFile`: the file a read of `rel` may serve for the tab, or the refusal. A tab's own file panes are always servable, an
/// HTML pane also serves the page assets the local page server would (hidden folders refused below the page's own folder chain),
/// and nothing else is part of the tab. Inline panes have no file, so never a page whose folder could serve project assets.
fn served(scope: &PaneScope, rel: &str) -> WsResult<Served> {
    let root = canonical(&scope.root)?;
    let rel = rel.replace('\\', "/");
    let absolute = project_entry_path(&root, &rel)?;
    let roots = [comparable(&scope.root), comparable(&root)];
    let group: Vec<&TabPane> = scope.panes.iter().filter(|pane| !pane.inline && roots.contains(&comparable(&pane.root))).collect();
    let own = group.iter().find(|pane| comparable(&resolve(&pane.path)) == comparable(&absolute));
    // A pane is the file it was opened as: one that a link now stands for, even inside the root, is another.
    if own.is_some() && canonical(&absolute).is_ok_and(|real| comparable(&real) != comparable(&absolute)) {
        return Err(WsError::plain(NOT_IN_TAB));
    }
    let mime = match own {
        // The document itself, as it is saved: what shows it is its converted PDF, read under a scope of its own.
        Some(pane) if pane.kind == "document" => Some(crate::fsops::mime_type(&absolute)),
        Some(pane) if pane.kind == "html" => page_asset_type(&root, &absolute, absolute.parent()),
        Some(_) => file_preview_type(&absolute).map(|(_, mime)| mime),
        None => {
            let pages: Vec<&&TabPane> = group.iter().filter(|pane| pane.kind == "html").collect();
            if pages.is_empty() {
                return Err(WsError::plain(NOT_IN_TAB));
            }
            pages.iter().find_map(|page| page_asset_type(&root, &absolute, resolve(&page.path).parent()))
        }
    };
    let mime = mime.ok_or_else(|| WsError::plain(UNSUPPORTED))?;
    Ok(Served { root, absolute, mime })
}

/// `AUTHORIZED_COPY_MAX_BYTES` (`remote-file-preview.ts`): the largest file copied for rendering.
const COPY_MAX_BYTES: u64 = 256 * 1024 * 1024;

/// Copies in use by folder: the same bytes asked for twice at once share one copy, removed when its last user is done
/// (`remote-file-preview.ts` `copies`).
static COPIES: std::sync::Mutex<Option<std::collections::HashMap<PathBuf, usize>>> = std::sync::Mutex::new(None);
/// The folder every copy lives in, made once and fresh for this process (Node's `authorizedCopiesRoot`).
static COPIES_ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn copies() -> std::sync::MutexGuard<'static, Option<std::collections::HashMap<PathBuf, usize>>> {
    COPIES.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A private, stable input for work another process does by path (a conversion, a rasterizer): the bytes read through the
/// authorized open handle of `rel` within `root` (Node's `withAuthorizedFile`, `remote-file-preview.ts:133`), in a folder only the
/// core made, never the original path, which could be swapped for a link and restored around the read. The folder is removed
/// when the last user of it drops.
pub struct PrivateCopy {
    dir: PathBuf,
    /// The copy's folder and file name: what the other process is asked for.
    pub root: PathBuf,
    pub rel: String,
}

impl Drop for PrivateCopy {
    fn drop(&mut self) {
        let mut held = copies();
        let Some(users) = held.as_mut().and_then(|map| map.get_mut(&self.dir)) else { return };
        *users -= 1;
        if *users == 0 {
            if let Some(map) = held.as_mut() {
                map.remove(&self.dir);
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// Copies `rel` (within `root`) to a [`PrivateCopy`], keeping its name (the format is told by the extension) and its modification
/// time. The folder is named after the content, the time and the name, so a conversion cache keyed by path and time keeps hitting
/// and a folder belongs to exactly one copy.
pub fn private_copy(root: &Path, rel: &str) -> WsResult<PrivateCopy> {
    let root = canonical(root)?;
    let absolute = project_entry_path(&root, &rel.replace('\\', "/"))?;
    let mut opened = open_authorized_ro(&absolute, &root)?;
    let meta = opened.file.metadata().at("fstat", &absolute)?;
    if meta.len() > COPY_MAX_BYTES {
        return Err(WsError::plain("This file is too large to preview remotely."));
    }
    let name = absolute.file_name().map(|name| name.to_string_lossy().into_owned()).ok_or_else(|| WsError::plain(NOT_IN_TAB))?;
    let base = COPIES_ROOT.get_or_init(|| std::env::temp_dir().join(format!("mixdog-authorized-copies-{}", uuid::Uuid::new_v4()))).clone();
    std::fs::create_dir_all(&base).at("mkdir", &base)?;
    let staging = base.join(format!("{}.part", uuid::Uuid::new_v4()));
    let mut hash = stream_to_staging(&mut opened.file, &absolute, &staging, &meta)?;
    let mtime = mtime_ms(&meta);
    hash.update(format!("\0{mtime}\0{name}").as_bytes());
    let key: String = hex(&hash.finalize()).chars().take(32).collect();
    publish_copy(&staging, base.join(key), name)
}

fn stream_to_staging(source: &mut std::fs::File, absolute: &Path, staging: &Path, meta: &std::fs::Metadata) -> WsResult<Sha256> {
    let mut hash = Sha256::new();
    let mut out = std::fs::File::create_new(staging).at("open", staging)?;
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let read = std::io::Read::read(source, &mut buffer).at("read", absolute)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > COPY_MAX_BYTES {
            let _ = std::fs::remove_file(staging);
            return Err(WsError::plain("This file is too large to preview remotely."));
        }
        hash.update(&buffer[..read]);
        std::io::Write::write_all(&mut out, &buffer[..read]).at("write", staging)?;
    }
    if let Ok(modified) = meta.modified() {
        let _ = out.set_modified(modified);
    }
    Ok(hash)
}

fn publish_copy(staging: &Path, dir: PathBuf, name: String) -> WsResult<PrivateCopy> {
    let mut held = copies();
    let users = held.get_or_insert_with(Default::default).entry(dir.clone()).or_insert(0);
    if *users == 0 {
        // No one holds a folder of this name: it is made fresh, so nothing left behind can stand in for the copy.
        let _ = std::fs::remove_dir_all(&dir);
        let made = std::fs::create_dir(&dir).at("mkdir", &dir).and_then(|()| std::fs::rename(staging, dir.join(&name)).at("rename", &dir));
        if let Err(error) = made {
            let _ = std::fs::remove_file(staging);
            if let Some(map) = held.as_mut() {
                map.remove(&dir);
            }
            return Err(error);
        }
    } else {
        let _ = std::fs::remove_file(staging);
    }
    if let Some(users) = held.as_mut().and_then(|map| map.get_mut(&dir)) {
        *users += 1;
    }
    drop(held);
    Ok(PrivateCopy { root: dir.clone(), dir, rel: name })
}

/// `visualizePaneRange`: up to `length` bytes of `rel` from `offset` (base64), as a project file preview's range answers.
pub fn range(scope: &PaneScope, rel: &str, offset: u64, length: u64) -> WsResult<Value> {
    settled(|| {
        let served = served(scope, rel)?;
        let mut opened = open_authorized_ro(&served.absolute, &served.root)?;
        read_window(&mut opened.file, &served.absolute, served.mime, offset, length)
    })
}

use mixdog_js::hex_encode as hex;

struct OpenPane<'a> {
    pane: &'a TabPane,
    rel: String,
    served: Served,
    file: std::fs::File,
}

fn open_pane(scope: &PaneScope, index: usize) -> WsResult<OpenPane<'_>> {
    let pane = scope.panes.get(index).ok_or_else(|| WsError::plain("This visualize pane is closed."))?;
    let root = canonical(&pane.root)?;
    let rel = relative(&root, &pane.path)?;
    let pane_scope = PaneScope { root: pane.root.clone(), panes: scope.panes.clone() };
    let served = served(&pane_scope, &rel)?;
    let file = open_authorized_ro(&served.absolute, &served.root)?.file;
    Ok(OpenPane { pane, rel, served, file })
}

fn content_id(pane: &TabPane, hash: &str) -> String {
    pane.version.map_or_else(|| format!("live:{hash}"), |version| format!("v{version}:{hash}"))
}

/// `visualizePaneFile`: what pane `index` loads. The file is the pane's own, relative to its root; an HTML pane also carries the
/// content identity its page cache is keyed on (`live` or `v<version>`, and the sha-256 of the bytes) when it is within
/// [`PAGE_MAX_BYTES`], any other the version its ranges name, a picture as `fit` asks for it, and the media-lane lease `mint` gives
/// of an image, audio or video pane.
pub(crate) fn file(scope: &PaneScope, index: usize, fit: Option<&crate::fitted::FitAsk>, mint: Option<Mint<'_>>) -> WsResult<Value> {
    settled(|| file_once(scope, index, fit, mint))
}

fn file_once(scope: &PaneScope, index: usize, fit: Option<&crate::fitted::FitAsk>, mint: Option<Mint<'_>>) -> WsResult<Value> {
    let OpenPane { pane, rel, served, mut file } = open_pane(scope, index)?;
    let stamp = window(&mut file, &served.absolute, 0, 0)?;
    let mut answer = json!({ "kind": pane.kind, "mime": served.mime, "size": stamp.size, "mtimeMs": stamp.mtime_ms, "rel": rel });
    if pane.kind != "html" {
        answer["version"] = json!(stamp.version());
    }
    if let Some(fit) = fit.filter(|_| pane.kind == "image") {
        crate::fitted::add(&mut file, &served.absolute, &stamp, fit, &mut answer)?;
    }
    if pane.kind == "html" && stamp.size <= PAGE_MAX_BYTES {
        answer["contentId"] = json!(content_id(pane, &hex(&Sha256::digest(whole(&mut file, &served.absolute, &stamp)?))));
    }
    if streamed(served.mime) {
        let version = stamp.media_version();
        if let Some(mint) = mint.filter(|_| matches!(pane.kind.as_str(), "image" | "audio" | "video")) {
            let asset = mint(LeaseOf { root: &served.root, rel: &rel, mime: served.mime, version: Some(&version) })?;
            answer["mediaAssetId"] = json!(asset);
        }
        answer["mediaVersion"] = json!(version);
    }
    Ok(answer)
}

/// A type the media lane may stream.
fn streamed(mime: &str) -> bool {
    ["image/", "audio/", "video/"].iter().any(|kind| mime.starts_with(kind))
}

/// What a phone asks of a page: none of its text when the page is of the identity `known`, its start (`first` bytes from its body
/// on) with all that describes it, the whole of it without either, or pieces of its file by offset and length (`ranges`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageAsk {
    pub known: Option<String>,
    pub first: Option<u64>,
    pub ranges: Option<Vec<(u64, u64)>>,
    /// The phone takes a page of more than [`PAGE_READ_WHOLE_MAX_BYTES`].
    pub large: bool,
}

/// The turns of the reads that hold a page (or, in the service's other one, a picture) whole: one at a time, so however many a
/// device asks for, one is held and one thread reads it. A read of pieces takes none.
pub(crate) struct PageTurns {
    lane: mixdog_rt::InteractiveIo,
    turn: std::sync::Arc<tokio::sync::Semaphore>,
}

impl PageTurns {
    pub(crate) fn new(lane: mixdog_rt::InteractiveIo) -> Self {
        Self { lane, turn: std::sync::Arc::new(tokio::sync::Semaphore::new(1)) }
    }

    /// `read` of `ask` as a job of the lane, which keeps its turn until it ends even when its caller is gone.
    pub(crate) async fn run(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
        ask: PageAsk,
        read: impl FnOnce(&PageAsk) -> WsResult<Value> + Send + 'static,
    ) -> WsResult<Value> {
        let turn = if ask.ranges.is_some() { None } else { self.turn(cancel).await? };
        run_fallible(self.lane, cancel, move || {
            let _turn = turn;
            read(&ask)
        })
        .await
    }

    pub(crate) async fn turn(&self, cancel: &tokio_util::sync::CancellationToken) -> WsResult<Option<tokio::sync::OwnedSemaphorePermit>> {
        let turn = cancel.run_until_cancelled(self.turn.clone().acquire_owned()).await;
        Ok(turn.ok_or_else(|| WsError::new(Reason::Cancelled, "The request was cancelled."))?.ok())
    }
}

/// [`file`] of an HTML pane for a phone that takes the page with it: `version` names the bytes answered, as a range's does, and
/// `page` with `data` carries the page's text (base64) as far as `ask` goes. In that text every `data:` body of
/// [`PART_MIN_BYTES`] or more is one token, `page.token` with the part's index and a closing `z`; `page.parts` says where each lies
/// in the file, names its content and gives a picture's size, so the text is shown before its pictures cross and an unchanged
/// picture crosses once. A text answered only in part goes on at `page.next` in the file. For all of that the file is read whole;
/// pieces of it are read alone and answered one after another in `data`.
pub fn page(scope: &PaneScope, index: usize, ask: &PageAsk) -> WsResult<Value> {
    settled(|| {
        let OpenPane { pane, rel, served, file } = open_pane(scope, index)?;
        page_of(file, &served, (pane.kind.as_str(), rel.as_str()), |hash| content_id(pane, hash), ask)
    })
}

/// [`page`] of an HTML file a project's preview may serve (`crate::preview::preview_range`), named `shown` as it was asked for.
pub fn project_page(root: &Path, rel: &str, shown: &str, ask: &PageAsk) -> WsResult<Value> {
    settled(|| {
        let served = project_file(root, rel)?;
        if !served.mime.starts_with("text/html") {
            return Err(WsError::plain(UNSUPPORTED));
        }
        let file = open_authorized_ro(&served.absolute, &served.root)?.file;
        page_of(file, &served, ("html", shown), |hash| format!("live:{hash}"), ask)
    })
}

fn project_file(root: &Path, rel: &str) -> WsResult<Served> {
    let (absolute, mime) = previewed(root, rel)?;
    Ok(Served { root: root.to_path_buf(), absolute, mime })
}

fn page_of(mut file: std::fs::File, served: &Served, (kind, rel): (&str, &str), id: impl Fn(&str) -> String, ask: &PageAsk) -> WsResult<Value> {
    let most = if ask.large { PAGE_READ_MAX_BYTES } else { PAGE_READ_WHOLE_MAX_BYTES };
    let too_long = file.metadata().at("fstat", &served.absolute)?.len() > most;
    let whole = if ask.ranges.is_some() || too_long { 0 } else { most };
    let read = window(&mut file, &served.absolute, 0, whole)?;
    let mut answer = json!({
        "kind": kind, "mime": served.mime, "size": read.size, "mtimeMs": read.mtime_ms, "rel": rel, "version": read.version(), "assets": true,
    });
    if let Some(ranges) = &ask.ranges {
        let (data, version) = pieces(&mut file, &served.absolute, ranges, read.version())?;
        answer["data"] = json!(BASE64.encode(data));
        answer["version"] = json!(version);
        return Ok(answer);
    }
    if (read.bytes.len() as u64) < read.size {
        return Ok(answer);
    }
    let hash = hex(&Sha256::digest(&read.bytes));
    let id = id(&hash);
    if ask.known.as_deref() != Some(id.as_str()) {
        // Named after the page's own hash, a token cannot already stand in the page.
        let token = format!("mxp{}n", &hash[..24]);
        let PageText { text, parts, marks } = page_text(&read.bytes, &token);
        let mut end = ask.first.map_or(text.len(), |first| start_of(&text, usize::try_from(first).unwrap_or(usize::MAX)));
        if ask.first.is_some() || end <= PAGE_TEXT_MAX_BYTES {
            // No answer ends within a token.
            if let Some(mark) = marks.iter().find(|mark| (mark.start..mark.end).contains(&end)) {
                end = mark.end;
            }
            let next = marks.iter().rev().find(|mark| mark.end <= end).map_or(end, |mark| mark.next + end - mark.end);
            answer["page"] = json!({ "token": token, "parts": parts });
            if next < read.bytes.len() {
                answer["page"]["next"] = json!(next);
            }
            answer["data"] = json!(BASE64.encode(&text[..end]));
        }
    }
    answer["contentId"] = json!(id);
    Ok(answer)
}

/// The pieces `ranges` of the file, one after another as far as it has them, and its version when the last was read.
fn pieces(file: &mut std::fs::File, absolute: &Path, ranges: &[(u64, u64)], mut version: String) -> WsResult<(Vec<u8>, String)> {
    let length = ranges.iter().fold(0_u64, |sum, (_, length)| sum.saturating_add(*length));
    if ranges.len() > PAGE_PIECES_MAX || length > PAGE_TEXT_MAX_BYTES as u64 {
        return Err(WsError::invalid("ranges is invalid."));
    }
    let mut data = Vec::new();
    for (offset, length) in ranges {
        let piece = window(file, absolute, *offset, *length)?;
        data.extend_from_slice(&piece.bytes);
        version = piece.version();
    }
    Ok((data, version))
}

/// Where the start of a page's `text` ends: `first` bytes from its body on, or at its end when no more than that is left.
fn start_of(text: &[u8], first: usize) -> usize {
    static BODY: std::sync::OnceLock<regex::bytes::Regex> = std::sync::OnceLock::new();
    let body = BODY.get_or_init(|| regex::bytes::Regex::new(r"(?i-u)<body[\s>]").expect("a literal"));
    let end = body.find(text).map_or(0, |found| found.start()).saturating_add(first).min(PAGE_TEXT_MAX_BYTES);
    if text.len() <= end.saturating_add(first).min(PAGE_TEXT_MAX_BYTES) { text.len() } else { end }
}

/// A page's text with every long base64 `data:` body replaced by its token, no further than just past [`PAGE_TEXT_MAX_BYTES`], and
/// all the parts taken out of the page.
#[derive(Default)]
struct PageText {
    text: Vec<u8>,
    parts: Vec<Value>,
    marks: Vec<Mark>,
}

/// Where a token lies in the text, and where the file goes on after the part it stands for.
struct Mark {
    start: usize,
    end: usize,
    next: usize,
}

fn page_text(bytes: &[u8], token: &str) -> PageText {
    static MARK: std::sync::OnceLock<regex::bytes::Regex> = std::sync::OnceLock::new();
    let mark = MARK.get_or_init(|| regex::bytes::Regex::new(";base64,").expect("a literal"));
    let (mut page, mut kept) = (PageText::default(), 0);
    let add = |text: &mut Vec<u8>, piece: &[u8]| {
        let room = (PAGE_TEXT_MAX_BYTES + 1).saturating_sub(text.len());
        text.extend_from_slice(&piece[..piece.len().min(room)]);
    };
    for found in mark.find_iter(bytes) {
        let start = found.end();
        if start < kept {
            continue;
        }
        let body = &bytes[start..];
        let coded = body.iter().position(|byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))).unwrap_or(body.len());
        let length = coded + body[coded..].iter().take(2).take_while(|byte| **byte == b'=').count();
        if length < PART_MIN_BYTES {
            continue;
        }
        let body = &body[..length];
        let mut part = json!({ "offset": start, "length": length, "id": hex(&Sha256::digest(body)) });
        let head = &body[..length.min(HEAD_BYTES as usize) / 4 * 4];
        if let Some((width, height)) = BASE64.decode(head).ok().and_then(|head| mixdog_imaging::drawn_size(&head)) {
            part["width"] = json!(width);
            part["height"] = json!(height);
        }
        add(&mut page.text, &bytes[kept..start]);
        kept = start + length;
        if page.text.len() <= PAGE_TEXT_MAX_BYTES {
            let start = page.text.len();
            page.text.extend_from_slice(format!("{token}{}z", page.parts.len()).as_bytes());
            page.marks.push(Mark { start, end: page.text.len(), next: kept });
        }
        page.parts.push(part);
    }
    add(&mut page.text, &bytes[kept..]);
    page
}
/// One file a page names, as [`assets`] is asked for it: its bytes too when it has at most `most` of them and is not the `known` version.
#[derive(Clone, Debug)]
pub struct AssetAsk {
    pub rel: String,
    pub most: u64,
    pub known: Option<String>,
}

/// `visualizePaneAssets`: many files of a page in one answer, each held to the same checks as [`range`]. `assets[i]` describes the
/// file asked at `i` (type, size, time, version, a picture's size) or says in `error` why it is not served; the bytes wanted follow
/// each other in `data` (base64), a file's from its `at`, as far as `room` holds whole files. One left for later that the media lane may
/// stream has its `mediaVersion` and the lease `mint` gives of it, if any.
pub(crate) fn assets(scope: &PaneScope, asks: &[AssetAsk], room: u64, mint: Option<Mint<'_>>) -> Value {
    assets_of(asks, room, mint, |ask| served(scope, &ask.rel))
}

/// [`assets`] of a page of a project, each held to the checks of a preview's range (`crate::preview::preview_range`) under the folder
/// and name `target` gives it, or its refusal.
pub fn project_assets(asks: &[AssetAsk], room: u64, target: impl Fn(&AssetAsk) -> WsResult<(PathBuf, String)>) -> Value {
    assets_of(asks, room, None, |ask| target(ask).and_then(|(root, rel)| project_file(&root, &rel)))
}

fn assets_of(asks: &[AssetAsk], room: u64, mint: Option<Mint<'_>>, serve: impl Fn(&AssetAsk) -> WsResult<Served>) -> Value {
    let room = room.min(ASSETS_MAX_BYTES);
    let mut data = Vec::new();
    let mut answer = |ask: &AssetAsk| settled(|| asset(&serve(ask)?, ask, room, mint, &mut data));
    let assets: Vec<Value> = asks.iter().take(ASSETS_MAX).map(|ask| answer(ask).unwrap_or_else(|error| json!({ "error": error.message }))).collect();
    json!({ "assets": assets, "data": BASE64.encode(&data) })
}

fn asset(served: &Served, ask: &AssetAsk, room: u64, mint: Option<Mint<'_>>, data: &mut Vec<u8>) -> WsResult<Value> {
    let mut file = open_authorized_ro(&served.absolute, &served.root)?.file;
    let picture = served.mime.starts_with("image/");
    let head = window(&mut file, &served.absolute, 0, if picture { HEAD_BYTES } else { 0 })?;
    let mut answer = json!({ "mime": served.mime, "size": head.size, "mtimeMs": head.mtime_ms, "version": head.version() });
    if let Some((width, height)) = mixdog_imaging::drawn_size(&head.bytes).filter(|_| picture) {
        answer["width"] = json!(width);
        answer["height"] = json!(height);
    }
    if (1..=ask.most).contains(&head.size) && ask.known.as_deref() != answer["version"].as_str() && data.len() as u64 + head.size <= room {
        let bytes = whole(&mut file, &served.absolute, &head)?;
        if bytes.len() as u64 == head.size {
            answer["at"] = json!(data.len());
            data.extend_from_slice(&bytes);
        }
    }
    if streamed(served.mime) && head.size > HEAD_BYTES && answer.get("at").is_none() {
        let version = head.media_version();
        match mint.map(|mint| mint(LeaseOf { root: &served.root, rel: &ask.rel, mime: served.mime, version: Some(&version) })) {
            Some(Ok(asset)) => answer["mediaAssetId"] = json!(asset),
            Some(Err(error)) if error.reason == Reason::Changed => return Err(error),
            // Without a lease a phone reads the file by its ranges.
            Some(Err(_)) | None => {}
        }
        answer["mediaVersion"] = json!(version);
    }
    Ok(answer)
}

/// `relative(root, pane.path)` with `/` separators: the pane's file under its own root, else the refusal of a file outside it.
fn relative(root: &Path, path: &Path) -> WsResult<String> {
    let path = resolve(path);
    if !comparable(&path).starts_with(comparable(root)) {
        return Err(WsError::plain(NOT_IN_TAB));
    }
    // `comparable` folds case on Windows: the name is taken from the resolved path itself.
    let name: PathBuf = path.components().skip(root.components().count()).collect();
    Ok(name.to_string_lossy().replace('\\', "/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(scope: &PaneScope, index: usize, fit: Option<&crate::fitted::FitAsk>) -> WsResult<Value> {
        super::file(scope, index, fit, None)
    }

    fn assets(scope: &PaneScope, asks: &[AssetAsk], room: u64) -> Value {
        super::assets(scope, asks, room, None)
    }
    fn pane(kind: &str, path: &Path, root: &Path) -> TabPane {
        TabPane { kind: kind.into(), path: path.to_path_buf(), root: root.to_path_buf(), inline: false, version: None }
    }

    /// A tab's pane file and the assets of its page are served; anything else in the folder, a hidden folder under the page's chain
    /// and a file outside the root are not; a pane's file keeps its content identity for the page cache.
    #[test]
    fn a_tab_serves_its_own_panes_and_its_pages_assets_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("site/.git")).unwrap();
        std::fs::write(root.join("site/index.html"), "<p>hi</p>").unwrap();
        std::fs::write(root.join("site/app.css"), "p{}").unwrap();
        std::fs::write(root.join("site/.git/x.css"), "p{}").unwrap();
        std::fs::write(root.join("notes.txt"), "secret").unwrap();
        std::fs::write(root.join("pic.png"), [1, 2, 3]).unwrap();
        let scope =
            PaneScope { root: root.clone(), panes: vec![pane("html", &root.join("site/index.html"), &root), pane("image", &root.join("pic.png"), &root)] };
        let page = file(&scope, 0, None).unwrap();
        assert_eq!((page["kind"].clone(), page["rel"].clone(), page["size"].clone()), (json!("html"), json!("site/index.html"), json!(9)));
        let expected = hex(&Sha256::digest(b"<p>hi</p>"));
        assert_eq!(page["contentId"], json!(format!("live:{expected}")));
        assert_eq!(file(&scope, 1, None).unwrap()["mime"], json!("image/png"));
        assert!(file(&scope, 1, None).unwrap().get("contentId").is_none());
        let css = range(&scope, "site/app.css", 0, 100).unwrap();
        assert_eq!((css["mime"].clone(), css["size"].clone()), (json!("text/css; charset=utf-8"), json!(3)));
        assert_eq!(range(&scope, "pic.png", 1, 100).unwrap()["offset"], json!(1));
        for refused in ["notes.txt", "site/.git/x.css", "../outside.css"] {
            assert!(range(&scope, refused, 0, 10).is_err(), "{refused}");
        }
        assert_eq!(file(&scope, 9, None).unwrap_err().message, "This visualize pane is closed.");
        // Without an HTML pane no folder serves assets: only the pane's own file.
        let images = PaneScope { root: root.clone(), panes: vec![pane("image", &root.join("pic.png"), &root)] };
        assert_eq!(range(&images, "site/app.css", 0, 10).unwrap_err().message, NOT_IN_TAB);
        assert!(range(&images, "pic.png", 0, 10).is_ok());
        // An Office document is read as the file it is, and named by its own type.
        std::fs::write(root.join("deck.pptx"), "PK").unwrap();
        let office = PaneScope { root: root.clone(), panes: vec![pane("document", &root.join("deck.pptx"), &root)] };
        let deck = file(&office, 0, None).unwrap();
        assert_eq!((deck["rel"].clone(), deck["mime"].clone(), deck["size"].clone()), (json!("deck.pptx"), json!("application/octet-stream"), json!(2)));
        assert_eq!(data_of(&range(&office, "deck.pptx", 0, 10).unwrap()), b"PK");
        assert!(range(&office, "notes.txt", 0, 10).is_err());
        // An inline pane has no file to serve.
        let mut inline = pane("html", &root.join("site/index.html"), &root);
        inline.inline = true;
        let inline = PaneScope { root: root.clone(), panes: vec![inline] };
        assert_eq!(range(&inline, "site/index.html", 0, 10).unwrap_err().message, NOT_IN_TAB);
    }

    /// A pane whose folder became a link to another folder of the same root is not read through it.
    #[test]
    fn a_pane_is_not_read_through_a_link_that_came_to_stand_in_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        for folder in ["media", "private"] {
            std::fs::create_dir(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("clip.mp4"), folder).unwrap();
        }
        let scope = PaneScope { root: root.clone(), panes: vec![pane("video", &root.join("media/clip.mp4"), &root)] };
        assert_eq!(data_of(&range(&scope, "media/clip.mp4", 0, 10).unwrap()), b"media");
        std::fs::remove_dir_all(root.join("media")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("private"), root.join("media")).unwrap();
        #[cfg(windows)]
        std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(root.join("media")).arg(root.join("private")).output().unwrap();
        assert!(root.join("media/clip.mp4").exists());
        assert_eq!(range(&scope, "media/clip.mp4", 0, 10).unwrap_err().message, NOT_IN_TAB);
        assert_eq!(file(&scope, 0, None).unwrap_err().message, NOT_IN_TAB);
    }

    fn png_of(width: u32, height: u32, filler: usize) -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.resize(bytes.len() + filler, 7);
        bytes
    }

    fn data_of(answer: &Value) -> Vec<u8> {
        BASE64.decode(answer["data"].as_str().unwrap()).unwrap()
    }

    /// A phone that asks for a picture made for its screen gets it with what the file is: a small file as it is, a large one fitted
    /// and with its own size, none of it when the phone holds that version, and only its description without the question or when it
    /// is no picture.
    #[test]
    fn a_picture_pane_carries_the_picture_the_phones_screen_fits() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        let small = png_of(40, 20, 0);
        std::fs::write(root.join("small.png"), &small).unwrap();
        let mut state = 1_u32;
        let noise = std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        });
        let noise = noise.take(1000 * 500 * 3).collect();
        let noisy = mixdog_imaging::Raster { width: 1000, height: 500, has_alpha: false, data: noise };
        std::fs::write(root.join("large.png"), mixdog_imaging::encode::encode_in_format(&noisy, mixdog_imaging::Format::Png).unwrap()).unwrap();
        std::fs::write(root.join("broken.png"), png_of(1000, 500, 200_000)).unwrap();
        let scope =
            PaneScope { root: root.clone(), panes: ["small.png", "large.png", "broken.png"].map(|name| pane("image", &root.join(name), &root)).to_vec() };
        let ask = |known: Option<&Value>| crate::fitted::FitAsk { width: 100, height: 400, known: known.and_then(Value::as_str).map(str::to_owned) };
        assert_eq!(data_of(&file(&scope, 0, Some(&ask(None))).unwrap()), small);
        let large = file(&scope, 1, Some(&ask(None))).unwrap();
        assert_eq!((large["width"].clone(), large["height"].clone(), large["fitted"].clone()), (json!(1000), json!(500), json!("image/webp")));
        assert_eq!(mixdog_imaging::drawn_size(&data_of(&large)), Some((100, 50)));
        assert_eq!(large["version"], range(&scope, "large.png", 0, 1).unwrap()["version"]);
        assert_eq!(file(&scope, 1, Some(&ask(None))).unwrap(), large, "asked again");
        assert!(file(&scope, 1, Some(&ask(Some(&large["version"])))).unwrap().get("data").is_none());
        assert!(file(&scope, 1, None).unwrap().get("data").is_none());
        assert!(file(&scope, 2, Some(&ask(None))).unwrap().get("data").is_none());
    }

    /// Many files of a page in one answer: the bytes asked for, whole files only and within the room given; a picture's size without
    /// its bytes; a known version not sent again; a file the tab does not serve refused on its own, as a range read refuses it.
    #[test]
    fn a_pages_files_are_answered_together_each_under_the_checks_of_a_range_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        std::fs::write(root.join("index.html"), "<p>hi</p>").unwrap();
        std::fs::write(root.join("a.css"), "a{}").unwrap();
        std::fs::write(root.join("b.css"), "b{color:red}").unwrap();
        std::fs::write(root.join("shot.png"), png_of(1200, 700, 100_000)).unwrap();
        std::fs::write(root.join("notes.log"), "secret").unwrap();
        let scope = PaneScope { root: root.clone(), panes: vec![pane("html", &root.join("index.html"), &root)] };
        let ask = |rel: &str, most: u64, known: Option<&str>| AssetAsk { rel: rel.into(), most, known: known.map(str::to_owned) };
        let answer = assets(&scope, &[ask("a.css", 100, None), ask("shot.png", 100, None), ask("b.css", 100, None), ask("notes.log", 100, None)], 1_000);
        let found = &answer["assets"];
        assert_eq!(data_of(&answer), b"a{}b{color:red}");
        assert_eq!((found[0]["at"].clone(), found[2]["at"].clone()), (json!(0), json!(3)));
        assert_eq!((found[1]["width"].clone(), found[1]["height"].clone()), (json!(1200), json!(700)));
        assert!(found[1].get("at").is_none(), "a picture past the bytes asked for is described, not sent");
        assert_eq!(found[3], json!({ "error": range(&scope, "notes.log", 0, 10).unwrap_err().message }));
        assert!(assets(&scope, &[ask("../outside.css", 100, None)], 1_000)["assets"][0]["error"].is_string());

        let known = found[0]["version"].as_str();
        let again = assets(&scope, &[ask("a.css", 100, known), ask("b.css", 100, None)], 5);
        assert_eq!(data_of(&again), b"", "one is known, the other over the room given");
        assert_eq!(again["assets"][0]["version"], found[0]["version"]);
    }

    /// A page of more than 64 MiB is described to any phone, and its text sent only to one that says it takes that.
    #[test]
    fn a_page_a_phone_cannot_hold_is_sent_only_where_it_is_taken_in_pieces() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        let page_file = std::fs::File::create(root.join("index.html")).unwrap();
        page_file.set_len(PAGE_READ_WHOLE_MAX_BYTES + 1).unwrap();
        let scope = PaneScope { root: root.clone(), panes: vec![pane("html", &root.join("index.html"), &root)] };
        let ask = |large| PageAsk { first: Some(7), large, ..PageAsk::default() };
        let older = page(&scope, 0, &ask(false)).unwrap();
        assert_eq!((older.get("page"), older["size"].clone()), (None, json!(PAGE_READ_WHOLE_MAX_BYTES + 1)));
        assert_eq!(page(&scope, 0, &ask(true)).unwrap()["page"]["next"], json!(7));
    }

    /// What another process renders is the bytes that were authorized: a private copy made through the opened handle holds them
    /// whatever is done to the path afterwards (swapped for other bytes, or for a link out of the root), and a path that already
    /// leaves the root is refused before any copy exists.
    #[test]
    fn a_private_copy_holds_the_authorized_bytes_whatever_the_path_becomes() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.pdf"), "OUTSIDE").unwrap();
        std::fs::write(root.join("deck.pdf"), "INSIDE").unwrap();
        let copy = private_copy(&root, "deck.pdf").unwrap();
        let read = |copy: &PrivateCopy| std::fs::read_to_string(copy.root.join(&copy.rel)).unwrap();
        assert_eq!(read(&copy), "INSIDE");
        // Between the check and a later open the path is replaced by a link to a file outside the root.
        std::fs::remove_file(root.join("deck.pdf")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path().join("secret.pdf"), root.join("deck.pdf")).unwrap();
        #[cfg(not(unix))]
        std::fs::write(root.join("deck.pdf"), "SWAPPED").unwrap();
        assert_eq!(read(&copy), "INSIDE", "the copy is not the path");
        #[cfg(unix)]
        assert!(private_copy(&root, "deck.pdf").is_err(), "a link out of the root is refused, not copied");
        let folder = copy.root.clone();
        drop(copy);
        assert!(!folder.exists(), "the copy is removed with its last user");
    }
}
