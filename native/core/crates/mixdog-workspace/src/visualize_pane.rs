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

use crate::error::WsError;
use crate::error::WsResult;
use crate::ident::mtime_ms;
use crate::inplace::open_authorized_ro;
use crate::nodeerr::AtPath;
use crate::pageserver::policy::page_asset_type;
use crate::pathguard::canonical;
use crate::pathguard::comparable;
use crate::pathguard::project_entry_path;
use crate::pathguard::resolve;
use crate::preview::file_preview_type;
use crate::preview::read_window;
use crate::preview::window;

/// Largest HTML page file hashed into a `contentId` for client caching; larger pages still open without a content identity
/// (skipping the client page cache).
pub const PAGE_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Largest HTML page a phone holds (`REMOTE_PREVIEW_MAX_BYTES`): the most [`page`] reads.
const PAGE_READ_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// The most page text one [`page`] answer carries, its large inline data left out; a longer page is read by range.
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
    let mime = match own {
        // The converted PDF lives in the document cache outside the root; a phone reads a document's pages instead.
        Some(pane) if pane.kind == "document" => return Err(WsError::plain("The document preview is unavailable.")),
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
    let served = served(scope, rel)?;
    let mut opened = open_authorized_ro(&served.absolute, &served.root)?;
    read_window(&mut opened.file, &served.absolute, served.mime, offset, length)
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
/// [`PAGE_MAX_BYTES`]. The media-lane lease of an image, audio or video pane is the service's (`visualize_pane_file`).
pub fn file(scope: &PaneScope, index: usize) -> WsResult<Value> {
    let OpenPane { pane, rel, served, mut file } = open_pane(scope, index)?;
    let meta = file.metadata().at("fstat", &served.absolute)?;
    let mut answer = json!({ "kind": pane.kind, "mime": served.mime, "size": meta.len(), "mtimeMs": mtime_ms(&meta), "rel": rel });
    if pane.kind == "html" && meta.len() <= PAGE_MAX_BYTES {
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        std::io::Read::read_to_end(&mut std::io::Read::take(&mut file, PAGE_MAX_BYTES + 1), &mut bytes).at("read", &served.absolute)?;
        if bytes.len() as u64 <= PAGE_MAX_BYTES {
            answer["contentId"] = json!(content_id(pane, &hex(&Sha256::digest(&bytes))));
        }
    }
    Ok(answer)
}

/// [`file`] of an HTML pane for a phone that takes the page with it: `version` names the bytes answered, as a range's does, and
/// `page` with `data` carries the page's text (base64) unless the phone holds the page of this identity (`known`). In that text
/// every `data:` body of [`PART_MIN_BYTES`] or more is one token, `page.token` with the part's index and a closing `z`;
/// `page.parts` says where each lies in the file, names its content and gives a picture's size, so the text is shown before its
/// pictures cross and an unchanged picture crosses once.
pub fn page(scope: &PaneScope, index: usize, known: Option<&str>) -> WsResult<Value> {
    let OpenPane { pane, rel, served, mut file } = open_pane(scope, index)?;
    let read = window(&mut file, &served.absolute, 0, PAGE_READ_MAX_BYTES)?;
    let mut answer = json!({
        "kind": pane.kind, "mime": served.mime, "size": read.size, "mtimeMs": read.mtime_ms, "rel": rel, "version": read.version, "assets": true,
    });
    if (read.bytes.len() as u64) < read.size {
        return Ok(answer);
    }
    let hash = hex(&Sha256::digest(&read.bytes));
    let id = content_id(pane, &hash);
    if known != Some(id.as_str()) {
        // Named after the page's own hash, a token cannot already stand in the page.
        let token = format!("mxp{}n", &hash[..24]);
        let (text, parts) = page_text(&read.bytes, &token);
        if text.len() <= PAGE_TEXT_MAX_BYTES {
            answer["page"] = json!({ "token": token, "parts": parts });
            answer["data"] = json!(BASE64.encode(&text));
        }
    }
    answer["contentId"] = json!(id);
    Ok(answer)
}

/// `bytes` with every long base64 `data:` body replaced by its token, and the parts taken out.
fn page_text(bytes: &[u8], token: &str) -> (Vec<u8>, Vec<Value>) {
    static MARK: std::sync::OnceLock<regex::bytes::Regex> = std::sync::OnceLock::new();
    let mark = MARK.get_or_init(|| regex::bytes::Regex::new(";base64,").expect("a literal"));
    let (mut text, mut parts, mut kept) = (Vec::new(), Vec::new(), 0);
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
        text.extend_from_slice(&bytes[kept..start]);
        text.extend_from_slice(format!("{token}{}z", parts.len()).as_bytes());
        parts.push(part);
        kept = start + length;
    }
    text.extend_from_slice(&bytes[kept..]);
    (text, parts)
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
/// each other in `data` (base64), a file's from its `at`, as far as `room` holds whole files.
pub fn assets(scope: &PaneScope, asks: &[AssetAsk], room: u64) -> Value {
    let room = room.min(ASSETS_MAX_BYTES);
    let mut data = Vec::new();
    let assets: Vec<Value> =
        asks.iter().take(ASSETS_MAX).map(|ask| asset(scope, ask, room, &mut data).unwrap_or_else(|error| json!({ "error": error.message }))).collect();
    json!({ "assets": assets, "data": BASE64.encode(&data) })
}

fn asset(scope: &PaneScope, ask: &AssetAsk, room: u64, data: &mut Vec<u8>) -> WsResult<Value> {
    let served = served(scope, &ask.rel)?;
    let mut file = open_authorized_ro(&served.absolute, &served.root)?.file;
    let picture = served.mime.starts_with("image/");
    let head = window(&mut file, &served.absolute, 0, if picture { HEAD_BYTES } else { 0 })?;
    let mut answer = json!({ "mime": served.mime, "size": head.size, "mtimeMs": head.mtime_ms, "version": head.version });
    if let Some((width, height)) = mixdog_imaging::drawn_size(&head.bytes).filter(|_| picture) {
        answer["width"] = json!(width);
        answer["height"] = json!(height);
    }
    if (1..=ask.most).contains(&head.size) && ask.known.as_deref() != Some(head.version.as_str()) && data.len() as u64 + head.size <= room {
        let whole = window(&mut file, &served.absolute, 0, head.size)?;
        if whole.version == head.version && whole.bytes.len() as u64 == whole.size {
            answer["at"] = json!(data.len());
            data.extend_from_slice(&whole.bytes);
        }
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
        let page = file(&scope, 0).unwrap();
        assert_eq!((page["kind"].clone(), page["rel"].clone(), page["size"].clone()), (json!("html"), json!("site/index.html"), json!(9)));
        let expected = hex(&Sha256::digest(b"<p>hi</p>"));
        assert_eq!(page["contentId"], json!(format!("live:{expected}")));
        assert_eq!(file(&scope, 1).unwrap()["mime"], json!("image/png"));
        assert!(file(&scope, 1).unwrap().get("contentId").is_none());
        let css = range(&scope, "site/app.css", 0, 100).unwrap();
        assert_eq!((css["mime"].clone(), css["size"].clone()), (json!("text/css; charset=utf-8"), json!(3)));
        assert_eq!(range(&scope, "pic.png", 1, 100).unwrap()["offset"], json!(1));
        for refused in ["notes.txt", "site/.git/x.css", "../outside.css"] {
            assert!(range(&scope, refused, 0, 10).is_err(), "{refused}");
        }
        assert_eq!(file(&scope, 9).unwrap_err().message, "This visualize pane is closed.");
        // Without an HTML pane no folder serves assets: only the pane's own file.
        let images = PaneScope { root: root.clone(), panes: vec![pane("image", &root.join("pic.png"), &root)] };
        assert_eq!(range(&images, "site/app.css", 0, 10).unwrap_err().message, NOT_IN_TAB);
        assert!(range(&images, "pic.png", 0, 10).is_ok());
        // An inline pane has no file to serve.
        let mut inline = pane("html", &root.join("site/index.html"), &root);
        inline.inline = true;
        let inline = PaneScope { root: root.clone(), panes: vec![inline] };
        assert_eq!(range(&inline, "site/index.html", 0, 10).unwrap_err().message, NOT_IN_TAB);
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

    /// The page comes with its pane: its text with each large inline body named by a token and a part that says where it lies, what
    /// it is and how large its picture is; a phone that holds the page of this identity is sent none of it.
    #[test]
    fn a_page_comes_with_its_pane_without_its_large_inline_data_and_not_at_all_when_known() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        let picture = BASE64.encode(png_of(640, 360, 20_000));
        let small = BASE64.encode(b"small");
        let html = format!("<p>안녕</p><img src=\"data:image/png;base64,{picture}\"><img src=\"data:image/png;base64,{small}\"><p>end</p>");
        std::fs::write(root.join("index.html"), &html).unwrap();
        let scope = PaneScope { root: root.clone(), panes: vec![pane("html", &root.join("index.html"), &root)] };
        let answer = page(&scope, 0, None).unwrap();
        assert_eq!(answer["contentId"], file(&scope, 0).unwrap()["contentId"]);
        assert_eq!(answer["version"], range(&scope, "index.html", 0, 1).unwrap()["version"]);
        let (token, part) = (answer["page"]["token"].as_str().unwrap(), &answer["page"]["parts"][0]);
        let text = String::from_utf8(data_of(&answer)).unwrap();
        assert_eq!(text, html.replace(&picture, &format!("{token}0z")));
        assert_eq!((part["width"].clone(), part["height"].clone(), part["length"].clone()), (json!(640), json!(360), json!(picture.len())));
        assert_eq!(answer["page"]["parts"].as_array().unwrap().len(), 1, "a small body stays in the text");
        let body = range(&scope, "index.html", part["offset"].as_u64().unwrap(), part["length"].as_u64().unwrap()).unwrap();
        assert_eq!(data_of(&body), picture.as_bytes());

        let known = page(&scope, 0, answer["contentId"].as_str()).unwrap();
        assert_eq!(known["contentId"], answer["contentId"]);
        assert!(known.get("data").is_none() && known.get("page").is_none(), "{known}");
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
