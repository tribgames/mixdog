//! The workspace `DomainService`: maps the `project/*`, `projectFs/*`, `fs/*`, `search/*`, `transfer/*` and `lsp/*` wire
//! methods to this crate's services. Every `root` is resolved through the project registry, which is also the
//! project-boundary table for relay origins.

use std::io::Write as _;
use std::num::NonZeroU64;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::Weak;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use tokio_util::sync::CancellationToken;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::call::Reply;
use mixdog_core_api::call::Subscribe;
use mixdog_core_api::error::CoreError;
use mixdog_core_api::error::Precondition;
use mixdog_core_api::feed::FeedPosition;
use mixdog_core_api::feed::FeedSource;
use mixdog_core_api::feed::FeedView;
use mixdog_core_api::feed::ScopedFeeds;
use mixdog_core_api::feed::Window;
use mixdog_core_api::host::HostCapability;
use mixdog_core_api::host::HostChannel;
use mixdog_core_api::host::HostError;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_core_api::service::DomainService;
use mixdog_core_base::ops::{OpRecord as StoredOpRecord, OpState, PayloadDigest, op_record, replay_audience, set_op_row_outcome};
use mixdog_rt::CpuInteractive;
use mixdog_rt::InLane;
use serde_json::Value;
use serde_json::json;
use std::collections::HashMap;

use crate::catalog::Catalog;
use crate::catalog::OpRecord;
use crate::claims::Claims;
use crate::claims::path_claims;
use crate::error::Reason;
use crate::error::WsError;
use crate::error::WsResult;
use crate::feedpub::Publisher;
use crate::feedpub::ViewPublisher;
use crate::fsops;
use crate::fsops::BatchFile;
use crate::fsops::ProjectFs;
use crate::lanes::Lanes;
use crate::lanes::run_fallible;
use crate::lsp::DocumentInput;
use crate::lsp::LspManager;
use crate::lsp::LspSink;
use crate::pathguard::canonical_through_existing;
use crate::pathguard::project_entry_path;
use crate::recovery::Action;
use crate::recovery::RecoveryStore;
use crate::search::SearchSessions;
use crate::search::SessionConfig;
use crate::serverdownload::RemoteFileReader;
use crate::serverdownload::SERVER_DOWNLOAD_MAX_BYTES;
use crate::serverdownload::ServerDownloads;
use crate::textsearch::TextQuery;
use crate::transfer::Owner;
use crate::transfer::Transfers;
use crate::transfer::UPLOAD_MAX_BYTES;
use crate::transfer::unavailable;
use crate::watcher::ChangeKind;
use crate::watcher::ChangeSink;
use crate::watcher::FolderWatcher;
use mixdog_store::state::OpRow;
use mixdog_store::state::OpRowState;

mod file_calls;
mod lsp_calls;
mod project_calls;
mod transfer_calls;
mod watch_calls;

#[derive(Clone)]
struct WatchRoute {
    watch_id: String,
    publisher: Arc<Publisher>,
}

/// Publishes file watches. Search checks freshness at the shared watcher root,
/// before events are batched for individual subscribers.
struct Router {
    fs: Mutex<HashMap<String, WatchRoute>>,
}

impl ChangeSink for Router {
    fn changed(&self, watch_id: &str, paths: Vec<String>, kind: ChangeKind) {
        let route = self.fs.lock().expect("fs watches").get(watch_id).cloned();
        if let Some(route) = route {
            route.publisher.publish("fs/changed", json!({ "watchId": route.watch_id, "changedPaths": paths, "kind": kind.as_str() }), None);
        }
    }
}

const LSP_SECTION_SHARDS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LspSectionKind {
    Status,
    Diagnostics,
}

impl LspSectionKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Status => "lspStatus",
            Self::Diagnostics => "lspDiagnostics",
        }
    }
}

struct LspRow {
    revision: u64,
    order: u64,
    server_id: Option<NonZeroU64>,
    rel_path: Option<Box<str>>,
    value_json: Bytes,
}

fn owned_by_other_server(existing: Option<&Arc<LspRow>>, server_id: Option<NonZeroU64>) -> bool {
    let Some(server_id) = server_id else { return false };
    existing.is_some_and(|row| row.server_id.is_some_and(|live| live != server_id))
}

type LspShard = Vec<(Arc<str>, Arc<LspRow>)>;

#[derive(Clone)]
struct LspSection {
    shards: [Option<Arc<LspShard>>; LSP_SECTION_SHARDS],
    len: usize,
    json_bytes: usize,
}

impl Default for LspSection {
    fn default() -> Self {
        Self { shards: [const { None }; LSP_SECTION_SHARDS], len: 0, json_bytes: 0 }
    }
}

#[derive(Clone, Copy, Default)]
struct LspSectionOrder {
    sections: [Option<LspSectionKind>; 2],
    len: usize,
}

impl LspSectionOrder {
    fn touch(mut self, section: LspSectionKind) -> (Self, bool) {
        if self.sections[..self.len].contains(&Some(section)) {
            return (self, false);
        }
        self.sections[self.len] = Some(section);
        self.len += 1;
        (self, true)
    }

    fn iter(&self) -> impl Iterator<Item = LspSectionKind> + '_ {
        self.sections[..self.len].iter().flatten().copied()
    }
}

fn lsp_shard_index(key: &str) -> usize {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    ((hash ^ (hash >> 32)) as usize) & (LSP_SECTION_SHARDS - 1)
}

fn lsp_row_json_bytes(key: &str, row: &LspRow) -> usize {
    crate::feedpub::json_str_len(key).saturating_add(crate::feedpub::decimal_len(row.revision)).saturating_add(row.value_json.len()).saturating_add(24)
}

fn lsp_value_params_len(section: LspSectionKind, key: &str, revision: u64, value_json_len: usize) -> usize {
    40usize
        .saturating_add(crate::feedpub::json_str_len(section.as_str()))
        .saturating_add(crate::feedpub::json_str_len(key))
        .saturating_add(crate::feedpub::decimal_len(revision))
        .saturating_add(value_json_len)
}

fn lsp_removed_params_len(section: LspSectionKind, key: &str, revision: u64) -> usize {
    46usize
        .saturating_add(crate::feedpub::json_str_len(section.as_str()))
        .saturating_add(crate::feedpub::json_str_len(key))
        .saturating_add(crate::feedpub::decimal_len(revision))
}

fn empty_lsp_section() -> Arc<LspSection> {
    static EMPTY: OnceLock<Arc<LspSection>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(LspSection::default())))
}

impl LspSection {
    fn insert(&self, key: &str, revision: u64, server_id: Option<NonZeroU64>, rel_path: Option<&str>, value_json: Bytes, next_order: &mut u64) -> Self {
        let idx = lsp_shard_index(key);
        let mut next = self.clone();
        let rel_path = rel_path.filter(|r| !r.is_empty()).map(Box::<str>::from);
        let mut bucket = match &self.shards[idx] {
            Some(shard) => shard.as_slice().to_vec(),
            None => Vec::with_capacity(1),
        };
        match bucket.binary_search_by(|(existing, _)| existing.as_ref().cmp(key)) {
            Ok(pos) => {
                let old_bytes = lsp_row_json_bytes(bucket[pos].0.as_ref(), &bucket[pos].1);
                let row = Arc::new(LspRow { revision, order: bucket[pos].1.order, server_id, rel_path, value_json });
                let new_bytes = lsp_row_json_bytes(key, &row);
                bucket[pos].1 = row;
                next.json_bytes = next.json_bytes.saturating_sub(old_bytes).saturating_add(new_bytes);
            }
            Err(pos) => {
                *next_order += 1;
                let row = Arc::new(LspRow { revision, order: *next_order, server_id, rel_path, value_json });
                let new_bytes = lsp_row_json_bytes(key, &row);
                bucket.insert(pos, (Arc::from(key), row));
                next.len += 1;
                next.json_bytes = next.json_bytes.saturating_add(new_bytes);
            }
        }
        next.shards[idx] = Some(Arc::new(bucket));
        next
    }

    fn remove(&self, key: &str) -> Option<Self> {
        let idx = lsp_shard_index(key);
        let shard = self.shards[idx].as_ref()?;
        let pos = shard.binary_search_by(|(existing, _)| existing.as_ref().cmp(key)).ok()?;
        let old_bytes = lsp_row_json_bytes(shard[pos].0.as_ref(), &shard[pos].1);
        let mut next = self.clone();
        next.len -= 1;
        next.json_bytes = next.json_bytes.saturating_sub(old_bytes);
        if shard.len() == 1 {
            next.shards[idx] = None;
        } else {
            let mut bucket = Vec::with_capacity(shard.len() - 1);
            bucket.extend_from_slice(&shard[..pos]);
            bucket.extend_from_slice(&shard[pos + 1..]);
            next.shards[idx] = Some(Arc::new(bucket));
        }
        Some(next)
    }

    /// Removes every entry matching `predicate` in one pass, cloning each touched shard at most once
    /// while leaving untouched shards shared.
    fn remove_where(&self, mut predicate: impl FnMut(&LspRow) -> bool) -> Option<(Self, LspShard)> {
        let mut removed = Vec::new();
        let mut next: Option<Self> = None;
        for (idx, slot) in self.shards.iter().enumerate() {
            let Some(shard) = slot else { continue };
            let remove_count = shard.iter().filter(|(_, row)| predicate(row.as_ref())).count();
            if remove_count == 0 {
                continue;
            }
            let section = next.get_or_insert_with(|| self.clone());
            let mut kept = (remove_count < shard.len()).then(|| Vec::with_capacity(shard.len() - remove_count));
            for (key, row) in shard.iter() {
                if predicate(row.as_ref()) {
                    section.len -= 1;
                    section.json_bytes = section.json_bytes.saturating_sub(lsp_row_json_bytes(key.as_ref(), row));
                    removed.push((Arc::clone(key), Arc::clone(row)));
                } else if let Some(bucket) = kept.as_mut() {
                    bucket.push((Arc::clone(key), Arc::clone(row)));
                }
            }
            section.shards[idx] = kept.map(Arc::new);
        }
        next.map(|section| (section, removed))
    }

    fn iter(&self) -> impl Iterator<Item = (&Arc<str>, &Arc<LspRow>)> {
        self.shards.iter().flatten().flat_map(|shard| shard.iter().map(|(k, v)| (k, v)))
    }

    fn get(&self, key: &str) -> Option<&Arc<LspRow>> {
        let shard = self.shards[lsp_shard_index(key)].as_ref()?;
        let pos = shard.binary_search_by(|(existing, _)| existing.as_ref().cmp(key)).ok()?;
        Some(&shard[pos].1)
    }
}

fn write_lsp_section_rows(out: &mut Vec<u8>, section: &LspSection) {
    out.push(b'{');
    let mut rows: Vec<(&Arc<str>, &Arc<LspRow>)> = Vec::with_capacity(section.len);
    rows.extend(section.iter());
    rows.sort_unstable_by_key(|(_, row)| row.order);
    for (index, (key, row)) in rows.into_iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        serde_json::to_writer(&mut *out, key.as_ref()).expect("lsp section key json");
        out.extend_from_slice(br#":{"revision":"#);
        write!(&mut *out, "{}", row.revision).expect("writing to Vec cannot fail");
        out.extend_from_slice(br#","value":"#);
        out.extend_from_slice(&row.value_json);
        out.push(b'}');
    }
    out.push(b'}');
}

fn write_lsp_value_params(out: &mut Vec<u8>, section: LspSectionKind, key: &str, revision: u64, value_json: &[u8]) {
    out.extend_from_slice(br#"{"section":"#);
    serde_json::to_writer(&mut *out, section.as_str()).expect("lsp section json");
    out.extend_from_slice(br#","key":"#);
    serde_json::to_writer(&mut *out, key).expect("lsp key json");
    out.extend_from_slice(br#","revision":"#);
    write!(&mut *out, "{revision}").expect("writing to Vec cannot fail");
    out.extend_from_slice(br#","value":"#);
    out.extend_from_slice(value_json);
    out.push(b'}');
}

fn write_lsp_removed_params(out: &mut Vec<u8>, section: LspSectionKind, key: &str, revision: u64) {
    out.extend_from_slice(br#"{"section":"#);
    serde_json::to_writer(&mut *out, section.as_str()).expect("lsp section json");
    out.extend_from_slice(br#","key":"#);
    serde_json::to_writer(&mut *out, key).expect("lsp key json");
    out.extend_from_slice(br#","revision":"#);
    write!(&mut *out, "{revision}").expect("writing to Vec cannot fail");
    out.extend_from_slice(br#","removed":true}"#);
}

fn encode_empty_lsp_diagnostics(project_path: &str, rel_path: &str, uri: &str, server: &str) -> Bytes {
    let capacity = 61usize
        .saturating_add(crate::feedpub::json_str_len(project_path))
        .saturating_add(crate::feedpub::json_str_len(rel_path))
        .saturating_add(crate::feedpub::json_str_len(uri))
        .saturating_add(crate::feedpub::json_str_len(server));
    let mut out = Vec::with_capacity(capacity);
    out.extend_from_slice(br#"{"projectPath":"#);
    serde_json::to_writer(&mut out, project_path).expect("projectPath json");
    out.extend_from_slice(br#","relPath":"#);
    serde_json::to_writer(&mut out, rel_path).expect("relPath json");
    out.extend_from_slice(br#","uri":"#);
    serde_json::to_writer(&mut out, uri).expect("uri json");
    out.extend_from_slice(br#","server":"#);
    serde_json::to_writer(&mut out, server).expect("server json");
    out.extend_from_slice(br#","diagnostics":[]}"#);
    Bytes::from(out)
}

/// Persistent point-in-time read model of one `lsp:<root>` feed (`{section: {key: {revision, value}}}`),
/// shared directly with the scoped feed so per-file changes never duplicate the whole project JSON.
struct LspView {
    id: FeedId,
    sections: LspSectionOrder,
    status: Arc<LspSection>,
    diagnostics: Arc<LspSection>,
}

impl LspView {
    fn empty(id: FeedId) -> Self {
        let empty = empty_lsp_section();
        Self { id, sections: LspSectionOrder::default(), status: Arc::clone(&empty), diagnostics: empty }
    }

    fn encode_snapshot_bytes(&self, at: &FeedPosition) -> Bytes {
        let capacity = self.status.json_bytes.saturating_add(self.diagnostics.json_bytes).saturating_add(40);
        crate::feedpub::encode_snapshot_frame(&self.id, at, capacity, |out| {
            out.push(b'{');
            for (index, kind) in self.sections.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                let section = match kind {
                    LspSectionKind::Status => &self.status,
                    LspSectionKind::Diagnostics => &self.diagnostics,
                };
                serde_json::to_writer(&mut *out, kind.as_str()).expect("lsp section name json");
                out.push(b':');
                write_lsp_section_rows(out, section);
            }
            out.push(b'}');
        })
    }

    #[cfg(test)]
    fn snapshot_state(&self) -> Value {
        let at = FeedPosition { epoch: mixdog_core_api::mock::epoch(1), seq: 0 };
        let frame: Value = serde_json::from_slice(&self.encode_snapshot_bytes(&at)).expect("valid snapshot json");
        frame["params"]["state"].clone()
    }
}

impl FeedView for LspView {
    fn encode_snapshot(&self, _lane: &InLane<CpuInteractive>, at: FeedPosition, _window: &Window) -> Bytes {
        self.encode_snapshot_bytes(&at)
    }
}

struct LspProjectState {
    publisher: ViewPublisher,
    status_revision: u64,
    diagnostics_revision: u64,
    status_order: u64,
    diagnostics_order: u64,
    view: Arc<LspView>,
    closed: bool,
}

impl LspProjectState {
    fn next_revision(&mut self, section: LspSectionKind) -> u64 {
        let revision = match section {
            LspSectionKind::Status => &mut self.status_revision,
            LspSectionKind::Diagnostics => &mut self.diagnostics_revision,
        };
        *revision += 1;
        *revision
    }
}

/// One project's feed `lsp:<root>`: its per-section revisions and persistent read model.
struct LspProject {
    source: Arc<dyn FeedSource>,
    inner: Mutex<LspProjectState>,
}

pub(crate) struct LspFeeds {
    feeds: Arc<dyn ScopedFeeds>,
    by_project: Mutex<HashMap<String, Arc<LspProject>>>,
    case_insensitive_paths: bool,
}

/// Node's `statusKey` (`renderer/editor-language-store.ts:135`) without the project, which the feed
/// already names: the language, and the file too when the server answered for one document.
fn lsp_status_key_for_case(language: &str, rel_path: Option<&str>, case_insensitive: bool) -> String {
    match rel_path.filter(|r| !r.is_empty()) {
        Some(rel) => {
            let normalized = rel.replace('\\', "/");
            if case_insensitive { format!("{language}\0{}", normalized.to_lowercase()) } else { format!("{language}\0{normalized}") }
        }
        None => language.to_owned(),
    }
}

#[cfg(test)]
fn lsp_status_key_for(language: &str, rel_path: Option<&str>) -> String {
    lsp_status_key_for_case(language, rel_path, cfg!(any(windows, target_os = "macos")))
}

impl LspProject {
    fn new(feeds: &dyn ScopedFeeds, project: &str) -> Self {
        let id = FeedId::from(format!("lsp:{project}"));
        let view = Arc::new(LspView::empty(id.clone()));
        let publisher = ViewPublisher::create_ordered(feeds, id, Arc::clone(&view) as Arc<dyn FeedView>);
        let source = publisher.source();
        Self {
            source,
            inner: Mutex::new(LspProjectState {
                publisher,
                status_revision: 0,
                diagnostics_revision: 0,
                status_order: 0,
                diagnostics_order: 0,
                view,
                closed: false,
            }),
        }
    }

    fn source(&self) -> Arc<dyn FeedSource> {
        Arc::clone(&self.source)
    }

    fn publish_section(&self, section: LspSectionKind, key: &str, method: &str, value_json: Bytes, clears: bool) {
        self.publish_section_for(section, key, method, None, None, value_json, clears);
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_section_for(
        &self,
        section: LspSectionKind,
        key: &str,
        method: &str,
        server_id: Option<NonZeroU64>,
        rel_path: Option<&str>,
        value_json: Bytes,
        clears: bool,
    ) {
        let mut guard = self.inner.lock().expect("lsp project feed");
        let inner = &mut *guard;
        if inner.closed {
            return;
        }
        if clears && section == LspSectionKind::Diagnostics && owned_by_other_server(inner.view.diagnostics.get(key), server_id) {
            return;
        }
        let revision = inner.next_revision(section);
        let seq = inner.publisher.next_seq();
        let params_cap = lsp_value_params_len(section, key, revision, value_json.len());
        let value_frame = inner.publisher.encode_frame(seq, method, params_cap, |out| {
            write_lsp_value_params(out, section, key, revision, &value_json);
        });
        let (next_sections, touched_changed) = inner.view.sections.touch(section);
        if clears {
            // Follow empty-diagnostics clear with an explicit removal so live client mirrors evict the held row.
            let remove_revision = inner.next_revision(section);
            let remove_cap = lsp_removed_params_len(section, key, remove_revision);
            let remove_frame = inner.publisher.encode_frame(seq + 1, method, remove_cap, |out| {
                write_lsp_removed_params(out, section, key, remove_revision);
            });
            let next_section = match section {
                LspSectionKind::Status => inner.view.status.remove(key),
                LspSectionKind::Diagnostics => inner.view.diagnostics.remove(key),
            };
            let next_view = (touched_changed || next_section.is_some()).then(|| {
                let (status, diagnostics) = match section {
                    LspSectionKind::Status => {
                        (next_section.map(Arc::new).unwrap_or_else(|| Arc::clone(&inner.view.status)), Arc::clone(&inner.view.diagnostics))
                    }
                    LspSectionKind::Diagnostics => {
                        (Arc::clone(&inner.view.status), next_section.map(Arc::new).unwrap_or_else(|| Arc::clone(&inner.view.diagnostics)))
                    }
                };
                Arc::new(LspView { id: inner.view.id.clone(), sections: next_sections, status, diagnostics })
            });
            let feed_view = next_view.as_ref().map(|view| Arc::clone(view) as Arc<dyn FeedView>);
            if inner.publisher.publish_frames(&[value_frame, remove_frame], feed_view)
                && let Some(view) = next_view
            {
                inner.view = view;
            }
            return;
        }
        let next_view = match section {
            LspSectionKind::Status => {
                let status = Arc::new(inner.view.status.insert(key, revision, server_id, None, value_json, &mut inner.status_order));
                Arc::new(LspView { id: inner.view.id.clone(), sections: next_sections, status, diagnostics: Arc::clone(&inner.view.diagnostics) })
            }
            LspSectionKind::Diagnostics => {
                let diagnostics = Arc::new(inner.view.diagnostics.insert(key, revision, server_id, rel_path, value_json, &mut inner.diagnostics_order));
                Arc::new(LspView { id: inner.view.id.clone(), sections: next_sections, status: Arc::clone(&inner.view.status), diagnostics })
            }
        };
        if inner.publisher.publish_frames(&[value_frame], Some(Arc::clone(&next_view) as Arc<dyn FeedView>)) {
            inner.view = next_view;
        }
    }

    fn clear_document(&self, server_id: Option<NonZeroU64>, status_key: Option<&str>, uri: &str, empty_diag_json: Bytes) {
        let mut guard = self.inner.lock().expect("lsp project feed");
        let inner = &mut *guard;
        if inner.closed {
            return;
        }
        let clear_diag = !owned_by_other_server(inner.view.diagnostics.get(uri), server_id);
        let mut frames = Vec::with_capacity(3);
        let mut seq = inner.publisher.next_seq();
        let mut next_sections = inner.view.sections;
        let mut touched_changed = false;
        let next_status = if let Some(key) = status_key {
            let (updated, changed) = next_sections.touch(LspSectionKind::Status);
            next_sections = updated;
            touched_changed |= changed;
            let revision = inner.next_revision(LspSectionKind::Status);
            let cap = lsp_removed_params_len(LspSectionKind::Status, key, revision);
            frames.push(inner.publisher.encode_frame(seq, "lsp/status/updated", cap, |out| {
                write_lsp_removed_params(out, LspSectionKind::Status, key, revision);
            }));
            seq += 1;
            inner.view.status.remove(key)
        } else {
            None
        };
        let next_diagnostics = if clear_diag {
            let (updated, changed) = next_sections.touch(LspSectionKind::Diagnostics);
            next_sections = updated;
            touched_changed |= changed;
            let clear_revision = inner.next_revision(LspSectionKind::Diagnostics);
            let params_cap = lsp_value_params_len(LspSectionKind::Diagnostics, uri, clear_revision, empty_diag_json.len());
            frames.push(inner.publisher.encode_frame(seq, "lsp/diagnostics/updated", params_cap, |out| {
                write_lsp_value_params(out, LspSectionKind::Diagnostics, uri, clear_revision, &empty_diag_json);
            }));
            seq += 1;
            // Follow empty-diagnostics clear with an explicit removal so live client mirrors evict the held row.
            let remove_revision = inner.next_revision(LspSectionKind::Diagnostics);
            let remove_cap = lsp_removed_params_len(LspSectionKind::Diagnostics, uri, remove_revision);
            frames.push(inner.publisher.encode_frame(seq, "lsp/diagnostics/updated", remove_cap, |out| {
                write_lsp_removed_params(out, LspSectionKind::Diagnostics, uri, remove_revision);
            }));
            inner.view.diagnostics.remove(uri)
        } else {
            None
        };
        let next_view = (touched_changed || next_status.is_some() || next_diagnostics.is_some()).then(|| {
            Arc::new(LspView {
                id: inner.view.id.clone(),
                sections: next_sections,
                status: next_status.map(Arc::new).unwrap_or_else(|| Arc::clone(&inner.view.status)),
                diagnostics: next_diagnostics.map(Arc::new).unwrap_or_else(|| Arc::clone(&inner.view.diagnostics)),
            })
        });
        let feed_view = next_view.as_ref().map(|view| Arc::clone(view) as Arc<dyn FeedView>);
        if inner.publisher.publish_frames(&frames, feed_view)
            && let Some(view) = next_view
        {
            inner.view = view;
        }
    }

    fn clear_server_diagnostics(&self, project_path: &str, server_id: NonZeroU64, server: &str) {
        let mut guard = self.inner.lock().expect("lsp project feed");
        let inner = &mut *guard;
        if inner.closed {
            return;
        }
        let Some((next_diagnostics, mut owned)) = inner.view.diagnostics.remove_where(|row| row.server_id == Some(server_id)) else {
            return;
        };
        owned.sort_unstable_by_key(|(_, row)| row.order);
        let (next_sections, _) = inner.view.sections.touch(LspSectionKind::Diagnostics);
        let mut frames = Vec::with_capacity(owned.len() * 2);
        let mut seq = inner.publisher.next_seq();
        for (uri, row) in owned {
            let rel_path = row.rel_path.as_deref().unwrap_or_default();
            let empty_diag_json = encode_empty_lsp_diagnostics(project_path, rel_path, &uri, server);
            let clear_revision = inner.next_revision(LspSectionKind::Diagnostics);
            let params_cap = lsp_value_params_len(LspSectionKind::Diagnostics, &uri, clear_revision, empty_diag_json.len());
            frames.push(inner.publisher.encode_frame(seq, "lsp/diagnostics/updated", params_cap, |out| {
                write_lsp_value_params(out, LspSectionKind::Diagnostics, &uri, clear_revision, &empty_diag_json);
            }));
            seq += 1;
            let remove_revision = inner.next_revision(LspSectionKind::Diagnostics);
            let remove_cap = lsp_removed_params_len(LspSectionKind::Diagnostics, &uri, remove_revision);
            frames.push(inner.publisher.encode_frame(seq, "lsp/diagnostics/updated", remove_cap, |out| {
                write_lsp_removed_params(out, LspSectionKind::Diagnostics, &uri, remove_revision);
            }));
            seq += 1;
        }
        let next_view = Arc::new(LspView {
            id: inner.view.id.clone(),
            sections: next_sections,
            status: Arc::clone(&inner.view.status),
            diagnostics: Arc::new(next_diagnostics),
        });
        if inner.publisher.publish_frames(&frames, Some(Arc::clone(&next_view) as Arc<dyn FeedView>)) {
            inner.view = next_view;
        }
    }

    fn close(&self) {
        let mut inner = self.inner.lock().expect("lsp project feed");
        if inner.closed {
            return;
        }
        inner.closed = true;
        let empty = Arc::new(LspView::empty(inner.view.id.clone()));
        inner.view = Arc::clone(&empty);
        inner.publisher.close_with_view(empty);
    }

    #[cfg(test)]
    fn current_view(&self) -> Arc<LspView> {
        Arc::clone(&self.inner.lock().expect("lsp project feed").view)
    }

    #[cfg(test)]
    fn snapshot_state(&self) -> Value {
        self.current_view().snapshot_state()
    }

    #[cfg(test)]
    fn revisions(&self) -> (u64, u64) {
        let inner = self.inner.lock().expect("lsp project feed");
        (inner.status_revision, inner.diagnostics_revision)
    }
}

impl LspFeeds {
    pub(crate) fn new(feeds: Arc<dyn ScopedFeeds>) -> Self {
        Self { feeds, by_project: Mutex::default(), case_insensitive_paths: cfg!(any(windows, target_os = "macos")) }
    }

    #[cfg(test)]
    fn with_case_sensitivity(feeds: Arc<dyn ScopedFeeds>, case_insensitive_paths: bool) -> Self {
        Self { feeds, by_project: Mutex::default(), case_insensitive_paths }
    }

    fn status_key(&self, language: &str, rel_path: Option<&str>) -> String {
        lsp_status_key_for_case(language, rel_path, self.case_insensitive_paths)
    }

    /// The project's feed, as `lsp/subscribe` attaches to it (created on first use).
    pub(crate) fn source(&self, project: &str) -> Arc<dyn FeedSource> {
        self.project(project).source()
    }

    pub(crate) fn remove_project(&self, root: &Path) {
        let removed: Vec<Arc<LspProject>> = {
            let mut projects = self.by_project.lock().expect("lsp feeds");
            let doomed: Vec<String> =
                projects.keys().filter(|k| Path::new(k.as_str()) == root || crate::pathguard::is_within(root, Path::new(k.as_str()))).cloned().collect();
            doomed.into_iter().filter_map(|k| projects.remove(&k)).collect()
        };
        for project in removed {
            project.close();
        }
    }

    fn project(&self, project: &str) -> Arc<LspProject> {
        let mut projects = self.by_project.lock().expect("lsp feeds");
        if let Some(existing) = projects.get(project) {
            return Arc::clone(existing);
        }
        let created = Arc::new(LspProject::new(self.feeds.as_ref(), project));
        projects.insert(project.to_owned(), Arc::clone(&created));
        created
    }

    fn publish_diagnostics(&self, server_id: Option<NonZeroU64>, event: Value) {
        let project = event["projectPath"].as_str().unwrap_or_default();
        let uri = event["uri"].as_str().unwrap_or_default();
        let rel_path = server_id.and_then(|_| event["relPath"].as_str());
        let clears = event["diagnostics"].as_array().is_none_or(Vec::is_empty);
        let value_json = Bytes::from(serde_json::to_vec(&event).expect("lsp diagnostics json"));
        let feed = self.project(project);
        feed.publish_section_for(LspSectionKind::Diagnostics, uri, "lsp/diagnostics/updated", server_id, rel_path, value_json, clears);
    }

    fn clear_document_inner(&self, server_id: Option<NonZeroU64>, project_path: &str, server: &str, language_id: &str, rel_path: &str, uri: &str) {
        let value_json = encode_empty_lsp_diagnostics(project_path, rel_path, uri, server);
        let status_key = (!rel_path.is_empty()).then(|| self.status_key(language_id, Some(rel_path)));
        let feed = self.project(project_path);
        feed.clear_document(server_id, status_key.as_deref(), uri, value_json);
    }
}

impl LspSink for LspFeeds {
    fn status(&self, event: Value) {
        let project = event["projectPath"].as_str().unwrap_or_default();
        let key = self.status_key(event["languageId"].as_str().unwrap_or_default(), event["relPath"].as_str());
        let value_json = Bytes::from(serde_json::to_vec(&event).expect("lsp status json"));
        let feed = self.project(project);
        feed.publish_section(LspSectionKind::Status, &key, "lsp/status/updated", value_json, false);
    }

    fn diagnostics(&self, event: Value) {
        self.publish_diagnostics(None, event);
    }

    fn diagnostics_for_server(&self, server_id: u64, event: Value) {
        self.publish_diagnostics(NonZeroU64::new(server_id), event);
    }

    fn clear_document(&self, project_path: &str, server: &str, language_id: &str, rel_path: &str, uri: &str) {
        self.clear_document_inner(None, project_path, server, language_id, rel_path, uri);
    }

    fn clear_document_for_server(&self, server_id: u64, project_path: &str, server: &str, language_id: &str, rel_path: &str, uri: &str) {
        self.clear_document_inner(NonZeroU64::new(server_id), project_path, server, language_id, rel_path, uri);
    }

    fn clear_server_diagnostics(&self, project_path: &str, server_id: u64, server: &str) {
        let Some(server_id) = NonZeroU64::new(server_id) else { return };
        let feed = self.by_project.lock().expect("lsp feeds").get(project_path).cloned();
        if let Some(feed) = feed {
            feed.clear_server_diagnostics(project_path, server_id, server);
        }
    }
}

pub struct Deps {
    pub lanes: Lanes,
    pub feeds: Arc<dyn ScopedFeeds>,
    pub processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager>,
    /// The SCM engine's file list for zips (WP-SCM implements it).
    pub tracked: Arc<dyn crate::zip::TrackedFiles>,
    /// The core state store: project rows and op records.
    pub state: mixdog_store::state::CoreState,
    /// Host-private recovery journals live here, outside every project.
    pub recovery_dir: PathBuf,
    /// The desktop profile folder: editor backups, User/settings.json, the task workspace.
    pub user_data_dir: PathBuf,
    /// Transfer sources other domains serve (`mediaAsset`, `attachment`, `export`).
    pub sources: Vec<Arc<dyn crate::transfer::TransferSource>>,
    /// The shared `code_graph` tool, adapted (`project/codeGraph`); `None` answers `unsupported`.
    pub code_graph: Option<Arc<dyn CodeGraph>>,
    /// The turn review (`noteTurnWorktreeChange`): told of every change the service makes itself.
    /// Watcher batches are not told, as in Node, where the native search watcher is `canonical`
    /// and turn review capture follows tool boundaries only. `None` tells no one.
    pub turn_review: Option<Arc<dyn mixdog_core_api::turn_review::TurnReviewApi>>,
    /// The one "a folder is going away" hook set: `project/delete` runs it, worktree removal runs
    /// the same set. The language servers register here.
    pub releases: Arc<crate::release::FolderReleases>,
    /// The raw upload chunk the serving core advertises at `initialize` (`limits.maxBlobPutChunkBytes`), stated in the begin
    /// answer as a fact of the transfer. A sender takes the size from its connection's limits; this is for a UI that reads it here.
    pub upload_chunk_bytes: u64,
    /// Mixdog's own home and data folders (`MIXDOG_HOME`, `MIXDOG_DATA_DIR`): the only folders whose secret subset a paired device is kept from.
    pub secret_folders: Vec<PathBuf>,
}

/// The language servers rooted in a folder that goes away.
struct LspRelease {
    lsp: Arc<LspManager>,
    feeds: Arc<LspFeeds>,
}

#[async_trait::async_trait]
impl crate::release::FolderRelease for LspRelease {
    fn name(&self) -> &str {
        "language servers"
    }
    async fn release_under(&self, root: &Path) -> Result<(), String> {
        self.lsp.dispose_under(root).await;
        self.feeds.remove_project(root);
        Ok(())
    }
}

/// The `fs/watch` and search-index watches under a folder that goes away.
struct WatchesRelease {
    lanes: Lanes,
    watcher: Arc<FolderWatcher>,
    router: Arc<Router>,
    watches: Arc<Mutex<HashMap<WatchKey, Owned>>>,
    search: Arc<SearchSessions>,
}

#[async_trait::async_trait]
impl crate::release::FolderRelease for WatchesRelease {
    fn name(&self) -> &str {
        "folder watches"
    }
    async fn release_under(&self, root: &Path) -> Result<(), String> {
        let (watcher, router, watches, search, root) =
            (self.watcher.clone(), self.router.clone(), self.watches.clone(), self.search.clone(), root.to_path_buf());
        let job = move |_: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>| {
            crate::lanes::counted(move || {
                let resolved = crate::pathguard::resolved(&root);
                let roots = if crate::pathguard::comparable(&resolved) == crate::pathguard::comparable(&root) { vec![root] } else { vec![root, resolved] };
                let sub_ids: std::collections::HashSet<String> = watcher.subs_under(&roots).into_iter().collect();
                search.stop_under(&roots, &sub_ids);
                let matching = |path: &Path, watcher_id: &str| {
                    sub_ids.contains(watcher_id) || roots.iter().any(|r| crate::pathguard::is_within(r, path)) || {
                        let real = crate::pathguard::resolved(path);
                        roots.iter().any(|r| crate::pathguard::is_within(r, &real))
                    }
                };
                let doomed: Vec<(WatchKey, Owned)> = {
                    let mut map = watches.lock().expect("watches");
                    let keys: Vec<WatchKey> = map.iter().filter(|(_, w)| matching(&w.path, &w.watcher_id)).map(|(k, _)| k.clone()).collect();
                    keys.into_iter().filter_map(|k| map.remove(&k).map(|w| (k, w))).collect()
                };
                if !doomed.is_empty() {
                    let mut routes = router.fs.lock().expect("fs watches");
                    for (_, owned) in &doomed {
                        routes.remove(&owned.watcher_id);
                    }
                }
                for (key, owned) in doomed {
                    watcher.unwatch(&owned.watcher_id);
                    // Publish `lost` without closing the feed: `close()` drops queued frames from the transport lane
                    // before the client reads them, and dropping `owned.publisher` prevents any further push.
                    owned.publisher.publish("fs/changed", json!({ "watchId": key.id, "changedPaths": [], "kind": "lost" }), None);
                }
                watcher.settle()
            })()
        };
        let handle = mixdog_rt::LaneToken::submit(self.lanes.interactive, &CancellationToken::new(), job).map_err(|error| error.to_string())?;
        match handle.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(error.message),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// `project/codeGraph` runs the agent tools' `code_graph` tool (one instance, one cache): `args`
/// is the tool's own JSON with `cwd` the project, and the answer is the tool's text.
#[async_trait::async_trait]
pub trait CodeGraph: Send + Sync + 'static {
    async fn query(&self, cwd: &Path, args: Value, cancel: &tokio_util::sync::CancellationToken) -> WsResult<String>;
}

/// The links to the servers this PC is connected to, as far as a download to this PC needs them: the reader of one server's
/// files (`None` when no link to it is held).
pub trait RemoteFileReaders: Send + Sync {
    fn reader(&self, server_id: &str) -> Option<Arc<dyn RemoteFileReader>>;
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct WatchKey {
    owner: Owner,
    id: String,
}

struct Owned {
    watcher_id: String,
    path: PathBuf,
    publisher: Arc<Publisher>,
}

/// The paired devices' grants: the store and how a connection maps to its paired device.
struct PhoneGrants {
    store: Arc<crate::grants::GrantStore>,
    credential_of: Arc<dyn Fn(ConnectionId) -> Option<String> + Send + Sync>,
}

/// What a page lease is asked again before every response: a one-file lease of a window lives while its desktop grant does and
/// names that file; a paired device's one-file lease (no desktop token) and a project lease stand on the check the caller passed
/// when the URL was made, as the window's page server authorized them.
struct DesktopPageAuthority {
    grants: Arc<crate::desktop_grants::DesktopGrantStore>,
}

#[async_trait]
impl crate::pageserver::PageAuthority for DesktopPageAuthority {
    async fn check(&self, scope: &crate::pageserver::lease::PageScope, absolute: &Path) -> Result<(), crate::pageserver::Refusal> {
        use crate::pageserver::Refusal;
        match scope {
            // A virtual page is the caller's own content (the visualize page): no grant or folder to check; a closed owner's
            // leases end through `projectFs/localPage/revokeOwner`.
            crate::pageserver::lease::PageScope::Project
            | crate::pageserver::lease::PageScope::File { grant_token: None }
            | crate::pageserver::lease::PageScope::Virtual { .. } => Ok(()),
            crate::pageserver::lease::PageScope::File { grant_token: Some(token) } => match self.grants.still_granted(token, absolute).await {
                Ok(true) => Ok(()),
                Ok(false) => Err(Refusal::Denied),
                Err(_) => Err(Refusal::Transient),
            },
        }
    }
}

pub struct WorkspaceService {
    me: OnceLock<Weak<WorkspaceService>>,
    feeds: Arc<dyn ScopedFeeds>,
    lanes: Lanes,
    catalog: Catalog,
    fs: Arc<ProjectFs>,
    paths: Claims<PathBuf>,
    transfers: Arc<Transfers>,
    /// The text reads answered a window at a time, each held as the one read of its file ([`crate::readwindow`]).
    read_windows: crate::readwindow::ReadWindows,
    page_turns: crate::visualize_pane::PageTurns,
    watcher: Arc<FolderWatcher>,
    router: Arc<Router>,
    next_watch_id: AtomicU64,
    watches: Arc<Mutex<HashMap<WatchKey, Owned>>>,
    search: Arc<SearchSessions>,
    lsp: Arc<LspManager>,
    lsp_feeds: Arc<LspFeeds>,
    sources: Vec<Arc<dyn crate::transfer::TransferSource>>,
    code_graph: Option<Arc<dyn CodeGraph>>,
    turn_review: Option<Arc<dyn mixdog_core_api::turn_review::TurnReviewApi>>,
    backups: Arc<crate::editorcfg::Backups>,
    user_data: PathBuf,
    tracked: Arc<dyn crate::zip::TrackedFiles>,
    state: mixdog_store::state::CoreState,
    /// The desktop host's channel, for the methods only an Electron window can answer.
    host: OnceLock<Arc<dyn HostChannel>>,
    phone_grants: OnceLock<PhoneGrants>,
    /// The media leases of a paired device's streamable project-file previews (served by the relay media lane).
    project_leases: Arc<crate::media_lease::ProjectFileLeases>,
    /// The desktop's persisted one-file grants and the core's page server ([`Self::enable_desktop_files`]).
    desktop_grants: OnceLock<Arc<crate::desktop_grants::DesktopGrantStore>>,
    page_server: OnceLock<Arc<crate::pageserver::PageServer>>,
    /// The sweepers run once, whatever the number of calls to [WorkspaceService::spawn_idle_sweeper].
    sweepers: std::sync::Once,
    /// The user's Markdown default view, read when editor settings are (see [`Self::set_user_markdown_view`]).
    user_markdown_view: OnceLock<UserMarkdownView>,
    /// The task folder the host resolved (see [`Self::set_task_folder`]); unset: the default under the user data.
    task_folder: OnceLock<PathBuf>,
    /// Where a path inside a managed worktree is resolved to its owner Project (see [`ManagedProjects`]).
    managed: OnceLock<Arc<dyn ManagedProjects>>,
    releases: Arc<crate::release::FolderReleases>,
    secret_folders: Vec<PathBuf>,
    upload_chunk_bytes: u64,
    /// "Download to this PC" of a server window's files (`transfer/serverDownload/*`); the bytes come through [`Self::set_remote_files`].
    server_downloads: Arc<ServerDownloads>,
    remote_files: OnceLock<Arc<dyn RemoteFileReaders>>,
}

/// Node's `resolveManagedWorktree`, which the worktree manager owns: the registered Project that owns the ready managed
/// worktree at (or below) a path, and the folder's real path.
#[async_trait::async_trait]
pub trait ManagedProjects: Send + Sync {
    async fn owner(&self, path: &str) -> Option<(String, String)>;

    /// The worktree branch of Node's `projectRecoveryDirectory` (`session-host.ts`): for an absolute `path` that names no
    /// registered Project, the folder a recovery call works in when it lies in a managed worktree whose state is `ready`,
    /// `deleting` or `recovery` and whose Project is registered. `None` keeps the registry's refusal.
    async fn recovery_root(&self, path: &str) -> Option<PathBuf>;

    /// Node's `withWorktreeRecoveryStore` (`manager.mjs`), which every recovery call ran under: inside a managed worktree it
    /// records the journal store on the worktree and holds the repository lock through `run`; a restore needs a ready
    /// worktree. Elsewhere `run` runs as is.
    async fn recovery_store(
        &self,
        root: &Path,
        directory: &Path,
        action: RecoveryUse,
        run: std::pin::Pin<Box<dyn std::future::Future<Output = WsResult<Value>> + Send>>,
    ) -> WsResult<Value>;
}

/// What a recovery call does to a journal store, as Node's file host named it to the worktree manager.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryUse {
    Inspect,
    Restore,
    Discard,
}

/// Reads the user's Markdown default view.
type UserMarkdownView = Arc<dyn Fn() -> Option<String> + Send + Sync>;

fn s<'a>(params: &'a Value, key: &str) -> WsResult<&'a str> {
    params.get(key).and_then(Value::as_str).ok_or_else(|| WsError::invalid(format!("{key} is invalid.")))
}

/// A relay call's file as admitted (Node's `remoteFileTarget` answer): the registered project and the entry in it, or the
/// granted file's own folder and its name.
#[derive(Debug)]
pub struct RelayTarget {
    pub root: PathBuf,
    pub rel: String,
    pub absolute: PathBuf,
}

/// Node's plain `Error` for an entry beyond its folder (`projectEntryPathIn`), as the phone read it.
fn beyond_plain(error: WsError) -> WsError {
    if crate::pathguard::is_beyond_project(&error) { WsError::plain(error.message) } else { error }
}

fn opt_bool(params: &Value, key: &str) -> bool {
    params.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// `lone`: the query held an unpaired surrogate escape on the wire (now U+FFFD).
fn text_query(options: &Value, lone: bool) -> WsResult<TextQuery> {
    let text = |k: &str| options.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let query = text("query");
    if query.is_empty() || query.len() > 1000 {
        return Err(WsError::invalid("Search query is invalid."));
    }
    Ok(TextQuery {
        lone,
        query,
        regex: opt_bool(options, "regex"),
        match_case: opt_bool(options, "matchCase"),
        whole_word: opt_bool(options, "wholeWord"),
        include: text("include"),
        exclude: text("exclude"),
        max_results: options.get("maxResults").and_then(Value::as_u64).map(|n| n as usize),
    })
}

/// The op scope of a mutating method (the method table's `mutation: op(Scope)`).
fn op_scope(method: &str) -> Option<&'static str> {
    Some(match method {
        "project/create" | "project/touch" | "project/update" | "project/delete" | "project/ensureDirectory" => "project",
        "projectFs/writeText"
        | "projectFs/writeTextBatch"
        | "projectFs/create"
        | "projectFs/rename"
        | "projectFs/move"
        | "projectFs/copy"
        | "projectFs/trash"
        | "projectFs/replaceText"
        | "projectFs/recovery"
        | "projectFs/backup/write"
        | "projectFs/backup/delete"
        | "projectFs/workspaceFile/write" => "projectFs",
        "transfer/beginWrite" | "transfer/commit" | "transfer/trash/entry" => "transfer",
        "lsp/request" => "lsp",
        _ => return None,
    })
}

/// Registry changes commit their op row inside their own store transaction.
fn commits_op_itself(method: &str) -> bool {
    matches!(method, "project/create" | "project/touch" | "project/update" | "project/delete")
}

#[async_trait]
impl DomainService for WorkspaceService {
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        // `dispatch` needs `Arc<Self>` for lane closures; services are always held in an Arc.
        let this = self.me.get().and_then(Weak::upgrade).ok_or(CoreError::ConnectionClosed)?;
        // The OS trash is the window's (Node's `trashItem` host request): the path is confined here, the window moves it.
        if req.method.as_str() == "projectFs/trash" && opt_bool(&req.params, "viaHost") {
            let confined = async {
                let root = this.root(req.ctx.origin, &req.params).await?;
                let target = project_entry_path(&root, s(&req.params, "rel")?)?;
                if target == crate::pathguard::lexical(&root) {
                    return Err(WsError::invalid("Cannot trash the project root."));
                }
                this.hide_from_device(&req, vec![target.clone()]).await?;
                Ok::<_, WsError>(json!({ "path": target.to_string_lossy() }))
            };
            let host_params = confined.await.map_err(|e| this.map_error(&req, e))?;
            return this.host_files("host/files/trashItem", host_params).await.map(|_| Reply::Value(json!({})));
        }
        if let (Some(scope), Some(op)) = (op_scope(req.method.as_str()), req.op.as_ref()) {
            return this.with_op(&req, scope, op.to_string()).await;
        }
        if req.method.as_str() == "projectFs/localPageUrl" {
            let leased = async { this.local_page_url(&req, this.page_server()?).await };
            return leased.await.map(Reply::Value).map_err(|e| this.map_error(&req, e));
        }
        if req.method.as_str() == "projectFs/captureSnapshot" {
            // The path is confined here; the window only renders it. A one-file grant names the granted file alone.
            let confined = async {
                let (root, rel) = this.file_target(&req, &req.params).await?;
                project_entry_path(&root, &rel)?;
                let granted = req.params.get("accessToken").is_some();
                Ok::<_, WsError>(json!({ "root": root.to_string_lossy(), "rel": rel, "grant": granted }))
            };
            let host_params = confined.await.map_err(|e| this.map_error(&req, e))?;
            return this.host_files("host/capture/fileSnapshot", host_params).await.map(Reply::Value);
        }
        this.dispatch(&req, None).await.map_err(|e| this.map_error(&req, e))
    }

    fn methods(&self) -> &'static [&'static str] {
        &[
            "project/list",
            "project/read",
            "project/create",
            "project/touch",
            "project/update",
            "project/delete",
            "project/ensureDirectory",
            "project/directory",
            "project/recoveryDirectory",
            "project/taskWorkspace",
            "project/codeGraph",
            "projectFs/listDir",
            "projectFs/readText",
            "projectFs/stat",
            "projectFs/entryPath",
            "projectFs/previewFile",
            "projectFs/previewRange",
            "projectFs/readLocal",
            "projectFs/statLocal",
            "projectFs/browseDirs",
            "projectFs/captureSnapshot",
            "projectFs/localPageUrl",
            "projectFs/grant/describe",
            "projectFs/grant/redeem",
            "projectFs/localPage/revokeOwner",
            "projectFs/localPage/origin",
            "projectFs/localPage/assetType",
            "projectFs/localPage/virtual",
            "projectFs/writeText",
            "projectFs/writeTextBatch",
            "projectFs/create",
            "projectFs/rename",
            "projectFs/move",
            "projectFs/copy",
            "projectFs/trash",
            "projectFs/searchText",
            "projectFs/replaceText",
            "projectFs/recovery",
            "projectFs/backup/read",
            "projectFs/backup/write",
            "projectFs/backup/delete",
            "projectFs/workspaceFile/read",
            "projectFs/workspaceFile/write",
            "projectFs/readEditorSettings",
            "fs/watch",
            "fs/unwatch",
            "search/start",
            "search/update",
            "search/stop",
            "transfer/beginRead",
            "transfer/beginZip",
            "transfer/readRange",
            "transfer/authorizeRead",
            "transfer/redeemGrant",
            "transfer/finishRead",
            "transfer/endRead",
            "transfer/beginWrite",
            "transfer/writeChunk",
            "transfer/commit",
            "transfer/abort",
            "transfer/serverDownload/begin",
            "transfer/serverDownload/step",
            "transfer/serverDownload/finish",
            "transfer/serverDownload/abort",
            "transfer/serverDownload/check",
            "transfer/trash/info",
            "transfer/trash/entry",
            "transfer/grant/mint",
            "lsp/subscribe",
            "lsp/unsubscribe",
            "lsp/document",
            "lsp/request",
        ]
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

#[cfg(test)]
mod serverdownload_calls {
    use std::collections::HashMap;

    use base64::Engine;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::domain::mock::MockProcessManager;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;

    use super::*;

    pub(super) struct NoGit;

    #[async_trait]
    impl crate::zip::TrackedFiles for NoGit {
        async fn files(&self, _: &Path, _: &CancellationToken) -> Option<Vec<String>> {
            None
        }
        async fn ignored(&self, _: &Path, _: &CancellationToken) -> Option<u64> {
            None
        }
    }

    struct Server(Vec<u8>);

    #[async_trait]
    impl RemoteFileReader for Server {
        async fn stat(&self, _: &str, _: &str) -> WsResult<Value> {
            Ok(json!({ "size": self.0.len(), "mtimeMs": 1700.5 }))
        }
        async fn read_range(&self, _: &str, _: &str, offset: u64, length: u64) -> WsResult<Value> {
            let start = (offset as usize).min(self.0.len());
            let end = (start + length as usize).min(self.0.len());
            Ok(json!({
                "offset": offset,
                "size": self.0.len(),
                "mtimeMs": 1700.5,
                "data": base64::engine::general_purpose::STANDARD.encode(&self.0[start..end]),
            }))
        }
    }

    struct Links(HashMap<String, Vec<u8>>);

    impl RemoteFileReaders for Links {
        fn reader(&self, server_id: &str) -> Option<Arc<dyn RemoteFileReader>> {
            self.0.get(server_id).map(|bytes| Arc::new(Server(bytes.clone())) as Arc<dyn RemoteFileReader>)
        }
    }

    fn service(dir: &Path) -> Arc<WorkspaceService> {
        let tokens = mixdog_rt::testing::tokens();
        let (state, _) = mixdog_store::state::CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &dir.join("core.sqlite")).unwrap();
        WorkspaceService::new(Deps {
            lanes: Lanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                cpu_bulk: tokens.cpu_bulk,
            },
            feeds: Arc::new(MockScopedFeeds::new(MockLimits::default())),
            processes: Arc::new(MockProcessManager::default()),
            tracked: Arc::new(NoGit),
            state,
            recovery_dir: dir.join("recovery"),
            user_data_dir: dir.join("userData"),
            sources: Vec::new(),
            code_graph: None,
            turn_review: None,
            releases: crate::release::FolderReleases::new(),
            upload_chunk_bytes: mixdog_app_protocol::limits::Limits::default().max_blob_put_chunk_bytes,
            secret_folders: Vec::new(),
        })
        .unwrap()
    }

    async fn call(service: &WorkspaceService, method: &'static str, params: Value) -> Result<Value, CoreError> {
        let ctx = CallContext::connection(ConnectionId(2), mixdog_protocol::Origin::Local, CancellationToken::new());
        match service.call(CoreRequest { method: Method(method), params, op: None, ctx }).await? {
            Reply::Value(value) => Ok(value),
            Reply::Subscribe(_) => panic!("unexpected subscribe"),
        }
    }

    fn begin_params(downloads: &Path, server: &str, rel: &str) -> Value {
        json!({ "serverId": server, "downloadsDir": downloads.to_string_lossy(), "root": "/srv", "rel": rel })
    }

    fn parts(dir: &Path) -> usize {
        std::fs::read_dir(dir).map_or(0, |rows| rows.filter(|row| row.as_ref().unwrap().file_name().to_string_lossy().ends_with(".part")).count())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_task_folder_is_the_resolved_one_for_every_reader() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let cancel = CancellationToken::new();
        let default = service.task_workspace(&cancel).await.unwrap();
        assert!(default.ends_with(Path::new("workspace").join("unclassified")));
        let migrated = dir.path().join("old-tasks");
        service.set_task_folder(migrated.clone());
        let resolved = service.task_workspace(&cancel).await.unwrap();
        assert!(resolved.ends_with("old-tasks") && migrated.is_dir());
        let answered = call(&service, "project/taskWorkspace", json!({})).await.unwrap();
        assert_eq!(answered, json!({ "path": resolved.to_string_lossy() }));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_that_is_not_linked_is_not_connected() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let downloads = dir.path().join("downloads");
        let refused = |error: CoreError| format!("{error:?}").contains("This SSH server is not connected");
        assert!(refused(call(&service, "transfer/serverDownload/begin", begin_params(&downloads, "s1", "a.txt")).await.unwrap_err()));
        service.set_remote_files(Arc::new(Links(HashMap::new())));
        assert!(refused(call(&service, "transfer/serverDownload/begin", begin_params(&downloads, "s1", "a.txt")).await.unwrap_err()));
        assert!(!downloads.exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_download_runs_to_this_pcs_folder_under_a_free_name_and_may_then_be_opened() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        service.set_remote_files(Arc::new(Links(HashMap::from([("s1".to_owned(), b"0123456789".to_vec())]))));
        let downloads = dir.path().join("downloads");
        let mut paths = Vec::new();
        for _ in 0..2 {
            let begun = call(&service, "transfer/serverDownload/begin", begin_params(&downloads, "s1", "a/report.txt")).await.unwrap();
            assert_eq!((begun["name"].as_str(), begun["size"].as_u64()), (Some("report.txt"), Some(10)));
            let id = begun["downloadId"].as_str().unwrap().to_owned();
            assert_eq!(parts(&downloads), 1);
            let early = call(&service, "transfer/serverDownload/finish", json!({ "downloadId": id })).await.unwrap_err();
            assert!(format!("{early:?}").contains("incomplete"), "{early:?}");
            let stepped = call(&service, "transfer/serverDownload/step", json!({ "downloadId": id })).await.unwrap();
            assert_eq!((stepped["received"].as_u64(), stepped["size"].as_u64(), stepped["done"].as_bool()), (Some(10), Some(10), Some(true)));
            let again = call(&service, "transfer/serverDownload/step", json!({ "downloadId": id })).await.unwrap();
            assert_eq!(again["done"], json!(true));
            let finished = call(&service, "transfer/serverDownload/finish", json!({ "downloadId": id })).await.unwrap();
            paths.push(finished["path"].as_str().unwrap().to_owned());
            assert_eq!(parts(&downloads), 0);
            assert_eq!(call(&service, "transfer/serverDownload/abort", json!({ "downloadId": id })).await.unwrap(), json!(false));
        }
        assert_eq!(paths[0], downloads.join("report.txt").to_string_lossy());
        assert_eq!(paths[1], downloads.join("report (2).txt").to_string_lossy());
        assert_eq!(std::fs::read(&paths[1]).unwrap(), b"0123456789");
        assert_eq!(call(&service, "transfer/serverDownload/check", json!({ "path": paths[0] })).await.unwrap(), json!(true));
        let other = downloads.join("other.txt").to_string_lossy().into_owned();
        assert_eq!(call(&service, "transfer/serverDownload/check", json!({ "path": other })).await.unwrap(), json!(false));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_aborted_download_leaves_no_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        service.set_remote_files(Arc::new(Links(HashMap::from([("s1".to_owned(), b"abc".to_vec())]))));
        let downloads = dir.path().join("downloads");
        let begun = call(&service, "transfer/serverDownload/begin", begin_params(&downloads, "s1", "x.bin")).await.unwrap();
        let id = begun["downloadId"].as_str().unwrap();
        assert_eq!(parts(&downloads), 1);
        let discarded = service.server_downloads.discarded().notified();
        tokio::pin!(discarded);
        discarded.as_mut().enable();
        assert_eq!(call(&service, "transfer/serverDownload/abort", json!({ "downloadId": id })).await.unwrap(), json!(true));
        assert_eq!(call(&service, "transfer/serverDownload/abort", json!({ "downloadId": id })).await.unwrap(), json!(false));
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if parts(&downloads) == 0 {
                    return;
                }
                discarded.as_mut().await;
                discarded.set(service.server_downloads.discarded().notified());
                discarded.as_mut().enable();
            }
        })
        .await
        .expect("the part file is still there");
        assert!(call(&service, "transfer/serverDownload/step", json!({ "downloadId": id })).await.is_err());
        assert!(call(&service, "transfer/serverDownload/finish", json!({ "downloadId": id })).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lsp_feeds_clear_per_file_status_bound_revisions_and_remove_project_on_release() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let project = dir.path().join("proj");
        let project_str = project.to_string_lossy().into_owned();

        let keep_rel = "src/keep.rs";
        let keep_uri = "file:///proj/src/keep.rs";
        service.lsp_feeds.status(json!({
            "projectPath": project_str, "languageId": "rust", "status": "ready", "available": true, "server": "rust-analyzer"
        }));
        service.lsp_feeds.status(json!({
            "projectPath": project_str, "languageId": "rust", "relPath": keep_rel, "status": "ready", "available": true, "server": "rust-analyzer"
        }));
        service.lsp_feeds.diagnostics(json!({
            "projectPath": project_str, "relPath": keep_rel, "uri": keep_uri, "server": "rust-analyzer", "diagnostics": [{"message": "keep err"}]
        }));

        for i in 0..5 {
            let rel = format!("src/f{i}.rs");
            let uri = format!("file:///proj/{rel}");
            service.lsp_feeds.status(json!({
                "projectPath": project_str, "languageId": "rust", "relPath": rel, "status": "ready", "available": true, "server": "rust-analyzer"
            }));
            service.lsp_feeds.diagnostics(json!({
                "projectPath": project_str, "relPath": rel, "uri": uri, "server": "rust-analyzer", "diagnostics": [{"message": "err"}]
            }));
            service.lsp_feeds.clear_document(&project_str, "rust-analyzer", "rust", &rel, &uri);
        }

        {
            let entry = service.lsp_feeds.by_project.lock().unwrap().get(&project_str).cloned().expect("project feed present");
            assert_eq!(entry.revisions(), (12, 16), "revisions stay per section, not per file");
            let state = entry.snapshot_state();
            let statuses = state["lspStatus"].as_object().unwrap();
            assert_eq!(statuses.len(), 2, "closed per-file statuses removed while server and open doc remain");
            assert!(statuses.contains_key("rust"));
            assert!(statuses.contains_key("rust\0src/keep.rs"));
            let diagnostics = state["lspDiagnostics"].as_object().unwrap();
            assert_eq!(diagnostics.len(), 1, "closed diagnostics removed while open doc diagnostics remain");
            assert!(diagnostics.contains_key(keep_uri));
        }

        let failures = service.releases.release_under(&project).await;
        assert!(failures.is_empty());
        assert!(!service.lsp_feeds.by_project.lock().unwrap().contains_key(&project_str), "release_under removes project feed");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn closing_one_document_clears_lsp_feeds_without_emitting_stopped_status() {
        let feeds = Arc::new(MockScopedFeeds::new(MockLimits::default()));
        let lsp_feeds = LspFeeds::new(feeds.clone());
        let project = "/proj";

        lsp_feeds.status(json!({
            "projectPath": project, "languageId": "rust", "status": "ready", "available": true, "server": "rust-analyzer"
        }));
        let feed = feeds.find(&feeds.ids()[0]).expect("lsp feed created");
        let tap = mixdog_core_api::mock::FeedTap::attach(&feed);

        lsp_feeds.status(json!({
            "projectPath": project, "languageId": "rust", "relPath": "src/a.rs", "status": "ready", "available": true, "server": "rust-analyzer"
        }));
        lsp_feeds.diagnostics(json!({
            "projectPath": project, "relPath": "src/a.rs", "uri": "file:///proj/src/a.rs", "server": "rust-analyzer", "diagnostics": [{"message": "a"}]
        }));
        lsp_feeds.status(json!({
            "projectPath": project, "languageId": "rust", "relPath": "src/b.rs", "status": "ready", "available": true, "server": "rust-analyzer"
        }));
        lsp_feeds.diagnostics(json!({
            "projectPath": project, "relPath": "src/b.rs", "uri": "file:///proj/src/b.rs", "server": "rust-analyzer", "diagnostics": [{"message": "b"}]
        }));

        lsp_feeds.clear_document(project, "rust-analyzer", "rust", "src/a.rs", "file:///proj/src/a.rs");

        let frames = tap
            .notifications_until(|seen| {
                seen.iter()
                    .any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == "file:///proj/src/a.rs" && f["params"]["removed"] == json!(true))
            })
            .await;
        assert!(
            frames.iter().any(|f| {
                f["method"] == "lsp/status/updated"
                    && f["params"]["section"] == "lspStatus"
                    && f["params"]["key"] == "rust\0src/a.rs"
                    && f["params"]["removed"] == json!(true)
                    && f["params"].get("value").is_none()
            }),
            "closing a document must emit an explicit removed frame for its per-file status"
        );
        assert!(
            frames.iter().any(|f| {
                f["method"] == "lsp/diagnostics/updated"
                    && f["params"]["section"] == "lspDiagnostics"
                    && f["params"]["key"] == "file:///proj/src/a.rs"
                    && f["params"]["value"]["uri"] == "file:///proj/src/a.rs"
                    && f["params"]["value"]["diagnostics"] == json!([])
            }),
            "closing a document must still emit empty diagnostics to clear editor markers"
        );
        assert!(
            frames.iter().any(|f| {
                f["method"] == "lsp/diagnostics/updated"
                    && f["params"]["section"] == "lspDiagnostics"
                    && f["params"]["key"] == "file:///proj/src/a.rs"
                    && f["params"]["removed"] == json!(true)
                    && f["params"].get("value").is_none()
            }),
            "closing a document must emit an explicit removed frame for its diagnostics row"
        );
        assert!(
            !frames.iter().any(|f| f["method"] == "lsp/status/updated" && f["params"]["value"]["status"] == "stopped"),
            "closing a document must never broadcast lsp/status/updated with status=stopped"
        );

        let entry = lsp_feeds.by_project.lock().unwrap().get(project).cloned().unwrap();
        let late = mixdog_core_api::mock::FeedTap::attach_as(&feed, 2);
        let late_frames = late.notifications_until(|seen| seen.iter().any(|f| f["method"] == "feed/snapshot")).await;
        let late_state = late_frames.iter().find(|f| f["method"] == "feed/snapshot").expect("late snapshot")["params"]["state"].clone();
        for state in [entry.snapshot_state(), late_state] {
            let statuses = state["lspStatus"].as_object().unwrap();
            assert!(!statuses.contains_key("rust\0src/a.rs"));
            assert!(statuses.contains_key("rust"));
            assert!(statuses.contains_key("rust\0src/b.rs"));
            let diagnostics = state["lspDiagnostics"].as_object().unwrap();
            assert!(!diagnostics.contains_key("file:///proj/src/a.rs"));
            assert!(diagnostics.contains_key("file:///proj/src/b.rs"));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn case_sensitive_lsp_status_keys_do_not_collide_on_close() {
        let feeds = Arc::new(MockScopedFeeds::new(MockLimits::default()));
        let lsp_feeds = LspFeeds::with_case_sensitivity(feeds.clone(), false);
        let project = "/proj";

        lsp_feeds.status(json!({
            "projectPath": project, "languageId": "rust", "relPath": "src/Foo.rs", "status": "ready", "available": true, "server": "rust-analyzer"
        }));
        let feed = feeds.find(&feeds.ids()[0]).expect("lsp feed created");
        let tap = mixdog_core_api::mock::FeedTap::attach(&feed);

        lsp_feeds.status(json!({
            "projectPath": project, "languageId": "rust", "relPath": "src/foo.rs", "status": "ready", "available": true, "server": "rust-analyzer"
        }));
        lsp_feeds.clear_document(project, "rust-analyzer", "rust", "src/Foo.rs", "file:///proj/src/Foo.rs");

        let frames = tap
            .notifications_until(|seen| {
                seen.iter().any(|f| {
                    f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == "file:///proj/src/Foo.rs" && f["params"]["removed"] == json!(true)
                })
            })
            .await;
        assert!(
            frames.iter().any(|f| { f["method"] == "lsp/status/updated" && f["params"]["key"] == "rust\0src/Foo.rs" && f["params"]["removed"] == json!(true) }),
            "removal frame targets only the closed file's exact-case key"
        );
        assert!(
            !frames.iter().any(|f| f["method"] == "lsp/status/updated" && f["params"]["key"] == "rust\0src/foo.rs" && f["params"]["removed"] == json!(true)),
            "other case-distinct open file must not receive a removal frame"
        );

        let entry = lsp_feeds.by_project.lock().unwrap().get(project).cloned().unwrap();
        let late = mixdog_core_api::mock::FeedTap::attach_as(&feed, 2);
        let late_frames = late.notifications_until(|seen| seen.iter().any(|f| f["method"] == "feed/snapshot")).await;
        let late_state = late_frames.iter().find(|f| f["method"] == "feed/snapshot").expect("late snapshot")["params"]["state"].clone();
        for state in [entry.snapshot_state(), late_state] {
            let statuses = state["lspStatus"].as_object().unwrap();
            assert!(!statuses.contains_key("rust\0src/Foo.rs"));
            assert!(statuses.contains_key("rust\0src/foo.rs"));
        }

        // Case-insensitive platforms normalize backslash and case to one key; platform default follows cfg.
        assert_eq!(lsp_status_key_for_case("rust", Some("src\\Foo.rs"), true), "rust\0src/foo.rs");
        assert_eq!(lsp_status_key_for_case("rust", Some("src\\Foo.rs"), false), "rust\0src/Foo.rs");
        let expected_default = if cfg!(any(windows, target_os = "macos")) { "rust\0src/foo.rs" } else { "rust\0src/Foo.rs" };
        assert_eq!(lsp_status_key_for("rust", Some("src\\Foo.rs")), expected_default);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reopening_removed_project_publishes_on_fresh_lsp_feed() {
        let feeds = Arc::new(MockScopedFeeds::new(MockLimits::default()));
        let lsp_feeds = LspFeeds::new(feeds.clone());
        let project = "/proj-reopen";

        lsp_feeds.status(json!({
            "projectPath": project, "languageId": "rust", "status": "ready", "available": true, "server": "rust-analyzer"
        }));
        lsp_feeds.remove_project(Path::new(project));
        assert!(!lsp_feeds.by_project.lock().unwrap().contains_key(project));

        let _fresh_source = lsp_feeds.source(project);
        let fresh_feed = feeds.find(&mixdog_core_api::ids::FeedId::from(format!("lsp:{project}"))).expect("fresh lsp feed created");
        let tap = mixdog_core_api::mock::FeedTap::attach(&fresh_feed);
        let initial_frames = tap.notifications_until(|seen| seen.iter().any(|f| f["method"] == "feed/snapshot")).await;
        let initial_snap = initial_frames.iter().find(|f| f["method"] == "feed/snapshot").expect("fresh snapshot");
        assert_eq!(initial_snap["params"]["state"], json!({}));

        lsp_feeds.diagnostics(json!({
            "projectPath": project, "relPath": "src/main.rs", "uri": "file:///proj-reopen/src/main.rs",
            "server": "rust-analyzer", "diagnostics": [{"message": "reopened"}]
        }));
        let frames = tap
            .notifications_until(|seen| {
                seen.iter().any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["value"]["uri"] == "file:///proj-reopen/src/main.rs")
            })
            .await;
        assert!(frames.iter().any(|f| f["params"]["value"]["diagnostics"][0]["message"] == "reopened"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lsp_per_file_updates_share_untouched_rows_and_preserve_point_in_time_snapshots() {
        let feeds = Arc::new(MockScopedFeeds::new(MockLimits::default()));
        let lsp_feeds = LspFeeds::new(feeds.clone());
        let project = "/proj-shared";
        let uri_a = "file:///proj-shared/src/a.rs";
        let uri_b = "file:///proj-shared/src/b.rs";
        let uri_missing = "file:///proj-shared/src/missing.rs";

        lsp_feeds.status(json!({
            "projectPath": project, "languageId": "rust", "status": "ready", "available": true, "server": "rust-analyzer"
        }));
        lsp_feeds.diagnostics(json!({
            "projectPath": project, "relPath": "src/a.rs", "uri": uri_a, "server": "rust-analyzer", "diagnostics": [{"message": "a-v1"}]
        }));
        lsp_feeds.diagnostics(json!({
            "projectPath": project, "relPath": "src/b.rs", "uri": uri_b, "server": "rust-analyzer", "diagnostics": [{"message": "b-v1"}]
        }));

        let feed = feeds.find(&FeedId::from(format!("lsp:{project}"))).expect("lsp feed created");
        let tap = mixdog_core_api::mock::FeedTap::attach(&feed);
        let entry = lsp_feeds.by_project.lock().unwrap().get(project).cloned().expect("project present");

        let view_before = entry.current_view();
        let status_before = Arc::clone(&view_before.status);
        let b_row_before = Arc::clone(view_before.diagnostics.get(uri_b).expect("b diagnostics present"));
        let b_bytes_ptr_before = b_row_before.value_json.as_ptr();

        lsp_feeds.diagnostics(json!({
            "projectPath": project, "relPath": "src/a.rs", "uri": uri_a, "server": "rust-analyzer", "diagnostics": [{"message": "a-v2"}]
        }));

        let view_after = entry.current_view();
        assert!(Arc::ptr_eq(&status_before, &view_after.status), "diagnostics update must reuse untouched status section without cloning");
        let b_row_after = view_after.diagnostics.get(uri_b).expect("b diagnostics retained");
        assert!(Arc::ptr_eq(&b_row_before, b_row_after), "per-file update must share untouched file rows");
        assert_eq!(b_bytes_ptr_before, b_row_after.value_json.as_ptr(), "per-file update must not copy untouched diagnostic JSON bytes");

        assert_eq!(
            view_before.snapshot_state()["lspDiagnostics"][uri_a]["value"]["diagnostics"][0]["message"],
            "a-v1",
            "earlier snapshot view stays isolated from later per-file updates"
        );
        assert_eq!(view_after.snapshot_state()["lspDiagnostics"][uri_a]["value"]["diagnostics"][0]["message"], "a-v2");

        // Clearing an untracked URI emits both empty-diagnostics and removed frames without allocating a new view.
        let view_before_noop = entry.current_view();
        lsp_feeds.diagnostics(json!({
            "projectPath": project, "relPath": "src/missing.rs", "uri": uri_missing, "server": "rust-analyzer", "diagnostics": []
        }));
        let view_after_noop = entry.current_view();
        assert!(Arc::ptr_eq(&view_before_noop, &view_after_noop), "clearing an absent URI keeps the current snapshot view");

        let clear_frames = tap
            .notifications_until(|seen| {
                seen.iter().any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_missing && f["params"]["removed"] == json!(true))
            })
            .await;
        let empty_frame = clear_frames
            .iter()
            .find(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_missing && f["params"]["value"]["diagnostics"] == json!([]))
            .expect("empty diagnostics frame");
        let removed_frame = clear_frames
            .iter()
            .find(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_missing && f["params"]["removed"] == json!(true))
            .expect("explicit removed frame");
        assert_eq!(removed_frame["feed"]["seq"].as_u64(), empty_frame["feed"]["seq"].as_u64().map(|s| s + 1));
        assert_eq!(removed_frame["params"]["revision"].as_u64(), empty_frame["params"]["revision"].as_u64().map(|r| r + 1));

        // A late subscriber gets the full current snapshot followed by subsequent live deltas in strict seq order.
        let late = mixdog_core_api::mock::FeedTap::attach_as(&feed, 2);
        let snap_frames = late.notifications_until(|seen| seen.iter().any(|f| f["method"] == "feed/snapshot")).await;
        let snapshot = snap_frames.iter().find(|f| f["method"] == "feed/snapshot").expect("late snapshot");
        let snap_seq = snapshot["feed"]["seq"].as_u64().expect("snapshot seq");
        let state = &snapshot["params"]["state"];
        assert_eq!(state["lspDiagnostics"][uri_a]["value"]["diagnostics"][0]["message"], "a-v2");
        assert_eq!(state["lspDiagnostics"][uri_b]["value"]["diagnostics"][0]["message"], "b-v1");
        assert!(state["lspDiagnostics"].get(uri_missing).is_none());
        assert!(state["lspStatus"].get("rust").is_some());

        lsp_feeds.diagnostics(json!({
            "projectPath": project, "relPath": "src/b.rs", "uri": uri_b, "server": "rust-analyzer", "diagnostics": [{"message": "b-v2"}]
        }));
        let after_frames = late
            .notifications_until(|seen| {
                seen.iter().any(|f| {
                    f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_b && f["params"]["value"]["diagnostics"][0]["message"] == "b-v2"
                })
            })
            .await;
        let delta = after_frames.iter().find(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_b).expect("live delta after snapshot");
        assert_eq!(delta["feed"]["seq"].as_u64(), Some(snap_seq + 1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lsp_remove_project_closes_feed_releases_retained_view_and_uses_ordered_feed() {
        use std::sync::atomic::AtomicUsize;

        struct SpyOrderedFeeds {
            inner: MockScopedFeeds,
            plain_creates: AtomicUsize,
            ordered_creates: AtomicUsize,
        }

        impl ScopedFeeds for SpyOrderedFeeds {
            fn create(&self, id: FeedId, view: Arc<dyn FeedView>) -> Arc<dyn mixdog_core_api::feed::ScopedFeed> {
                self.plain_creates.fetch_add(1, Ordering::SeqCst);
                self.inner.create(id, view)
            }

            fn create_watching_detach(
                &self,
                id: FeedId,
                view: Arc<dyn FeedView>,
                on_last_detach: Arc<dyn Fn() + Send + Sync>,
            ) -> Arc<dyn mixdog_core_api::feed::ScopedFeed> {
                self.inner.create_watching_detach(id, view, on_last_detach)
            }

            fn create_ordered(&self, id: FeedId, view: Arc<dyn FeedView>) -> Arc<dyn mixdog_core_api::feed::ScopedFeed> {
                self.ordered_creates.fetch_add(1, Ordering::SeqCst);
                self.inner.create_ordered(id, view)
            }
        }

        let spy = Arc::new(SpyOrderedFeeds {
            inner: MockScopedFeeds::new(MockLimits::default()),
            plain_creates: AtomicUsize::new(0),
            ordered_creates: AtomicUsize::new(0),
        });
        let lsp_feeds = LspFeeds::new(spy.clone());

        for (proj, uri) in [("/ws/proj", "file:///ws/proj/a.rs"), ("/ws/proj/sub", "file:///ws/proj/sub/b.rs"), ("/ws/other", "file:///ws/other/c.rs")] {
            lsp_feeds.diagnostics(json!({
                "projectPath": proj, "relPath": "a.rs", "uri": uri, "server": "rust-analyzer", "diagnostics": [{"message": "err"}]
            }));
        }
        assert_eq!(spy.ordered_creates.load(Ordering::SeqCst), 3);
        assert_eq!(spy.plain_creates.load(Ordering::SeqCst), 0);

        let stale_proj = lsp_feeds.by_project.lock().unwrap().get("/ws/proj").cloned().expect("proj present");
        let proj_source = lsp_feeds.source("/ws/proj");
        let weak_proj_view = Arc::downgrade(&stale_proj.current_view());
        let weak_sub_view = {
            let sub = lsp_feeds.by_project.lock().unwrap().get("/ws/proj/sub").cloned().expect("sub present");
            Arc::downgrade(&sub.current_view())
        };
        assert!(weak_proj_view.upgrade().is_some());
        assert!(weak_sub_view.upgrade().is_some());

        lsp_feeds.remove_project(Path::new("/ws/proj"));

        {
            let projects = lsp_feeds.by_project.lock().unwrap();
            assert!(!projects.contains_key("/ws/proj"));
            assert!(!projects.contains_key("/ws/proj/sub"));
            assert!(projects.contains_key("/ws/other"));
        }
        assert!(weak_proj_view.upgrade().is_none(), "teardown releases the project's retained view even while a source handle exists");
        assert!(weak_sub_view.upgrade().is_none(), "teardown releases nested subproject views too");

        // A stale publish against a closed project handle is ignored and does not re-populate state.
        stale_proj.publish_section(
            LspSectionKind::Diagnostics,
            "file:///ws/proj/late.rs",
            "lsp/diagnostics/updated",
            Bytes::from_static(br#"{"diagnostics":[{"message":"stale"}]}"#),
            false,
        );
        assert_eq!(stale_proj.snapshot_state(), json!({}));

        let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(9), MockLimits::default());
        assert!(matches!(
            mixdog_core_api::feed::subscribe(&proj_source, mixdog_core_api::ids::SubscriptionId::from("late"), Window::Fixed, None, &conn),
            Err(CoreError::ConnectionClosed)
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lsp_preserves_touched_empty_sections_and_insertion_order_across_updates_and_clears() {
        let feeds = Arc::new(MockScopedFeeds::new(MockLimits::default()));
        let lsp_feeds = LspFeeds::with_case_sensitivity(feeds.clone(), false);

        // Clearing an absent URI on an untouched project touches `lspDiagnostics: {}`; clearing the last URI keeps `{}`.
        let empty_proj = "/proj-empty";
        lsp_feeds.diagnostics(json!({
            "projectPath": empty_proj, "relPath": "src/none.rs", "uri": "file:///proj-empty/src/none.rs",
            "server": "rust-analyzer", "diagnostics": []
        }));
        let empty_entry = lsp_feeds.by_project.lock().unwrap().get(empty_proj).cloned().expect("project present");
        assert_eq!(empty_entry.snapshot_state(), json!({ "lspDiagnostics": {} }));

        let view_after_first_clear = empty_entry.current_view();
        lsp_feeds.diagnostics(json!({
            "projectPath": empty_proj, "relPath": "src/other.rs", "uri": "file:///proj-empty/src/other.rs",
            "server": "rust-analyzer", "diagnostics": []
        }));
        assert!(Arc::ptr_eq(&view_after_first_clear, &empty_entry.current_view()), "subsequent absent clear reuses touched empty view");

        let only_uri = "file:///proj-empty/src/only.rs";
        lsp_feeds.diagnostics(json!({
            "projectPath": empty_proj, "relPath": "src/only.rs", "uri": only_uri,
            "server": "rust-analyzer", "diagnostics": [{"message": "one"}]
        }));
        lsp_feeds.diagnostics(json!({
            "projectPath": empty_proj, "relPath": "src/only.rs", "uri": only_uri,
            "server": "rust-analyzer", "diagnostics": []
        }));
        assert_eq!(empty_entry.snapshot_state(), json!({ "lspDiagnostics": {} }));
        let empty_feed = feeds.find(&FeedId::from(format!("lsp:{empty_proj}"))).expect("empty proj feed");
        let empty_late = mixdog_core_api::mock::FeedTap::attach(&empty_feed);
        let empty_snap_frames = empty_late.notifications_until(|seen| seen.iter().any(|f| f["method"] == "feed/snapshot")).await;
        let empty_snap = empty_snap_frames.iter().find(|f| f["method"] == "feed/snapshot").expect("late snapshot");
        assert_eq!(empty_snap["params"]["state"], json!({ "lspDiagnostics": {} }));

        // Closing the sole status + diagnostics document leaves both touched sections as `{}` in touched order.
        let closed_proj = "/proj-all-closed";
        lsp_feeds.status(json!({
            "projectPath": closed_proj, "languageId": "rust", "relPath": "src/sole.rs",
            "status": "ready", "available": true, "server": "rust-analyzer"
        }));
        lsp_feeds.diagnostics(json!({
            "projectPath": closed_proj, "relPath": "src/sole.rs", "uri": "file:///proj-all-closed/src/sole.rs",
            "server": "rust-analyzer", "diagnostics": [{"message": "sole"}]
        }));
        lsp_feeds.clear_document(closed_proj, "rust-analyzer", "rust", "src/sole.rs", "file:///proj-all-closed/src/sole.rs");
        let closed_state = lsp_feeds.by_project.lock().unwrap().get(closed_proj).cloned().unwrap().snapshot_state();
        assert_eq!(closed_state, json!({ "lspStatus": {}, "lspDiagnostics": {} }));
        let closed_sections: Vec<&str> = closed_state.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(closed_sections, vec!["lspStatus", "lspDiagnostics"]);

        // Section order and row insertion order survive update-in-place, removal, and re-addition.
        let ordered_proj = "/proj-order";
        let (u1, u2, u3) = ("file:///proj-order/z.rs", "file:///proj-order/a.rs", "file:///proj-order/m.rs");
        for (rel, uri, msg) in [("z.rs", u1, "z1"), ("a.rs", u2, "a1"), ("m.rs", u3, "m1")] {
            lsp_feeds.diagnostics(json!({
                "projectPath": ordered_proj, "relPath": rel, "uri": uri,
                "server": "rust-analyzer", "diagnostics": [{"message": msg}]
            }));
        }
        lsp_feeds.diagnostics(json!({
            "projectPath": ordered_proj, "relPath": "z.rs", "uri": u1,
            "server": "rust-analyzer", "diagnostics": [{"message": "z2"}]
        }));
        lsp_feeds.diagnostics(json!({
            "projectPath": ordered_proj, "relPath": "a.rs", "uri": u2,
            "server": "rust-analyzer", "diagnostics": []
        }));
        lsp_feeds.diagnostics(json!({
            "projectPath": ordered_proj, "relPath": "a.rs", "uri": u2,
            "server": "rust-analyzer", "diagnostics": [{"message": "a2"}]
        }));
        let readded_diag_state = lsp_feeds.by_project.lock().unwrap().get(ordered_proj).cloned().unwrap().snapshot_state();
        let readded_diag_keys: Vec<&str> = readded_diag_state["lspDiagnostics"].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(readded_diag_keys, vec![u1, u3, u2], "update keeps position, clear shifts remaining keys, and re-add appends at end");

        for rel in ["z.rs", "a.rs", "m.rs"] {
            lsp_feeds.status(json!({
                "projectPath": ordered_proj, "languageId": "rust", "relPath": rel,
                "status": "starting", "available": true, "server": "rust-analyzer"
            }));
        }
        lsp_feeds.status(json!({
            "projectPath": ordered_proj, "languageId": "rust", "relPath": "z.rs",
            "status": "ready", "available": true, "server": "rust-analyzer"
        }));
        lsp_feeds.clear_document(ordered_proj, "rust-analyzer", "rust", "a.rs", u2);
        lsp_feeds.status(json!({
            "projectPath": ordered_proj, "languageId": "rust", "relPath": "a.rs",
            "status": "ready", "available": true, "server": "rust-analyzer"
        }));

        let ordered_feed = feeds.find(&FeedId::from(format!("lsp:{ordered_proj}"))).expect("ordered proj feed");
        let ordered_late = mixdog_core_api::mock::FeedTap::attach(&ordered_feed);
        let ordered_frames = ordered_late.notifications_until(|seen| seen.iter().any(|f| f["method"] == "feed/snapshot")).await;
        let ordered_state = &ordered_frames.iter().find(|f| f["method"] == "feed/snapshot").expect("ordered snapshot")["params"]["state"];
        let section_keys: Vec<&str> = ordered_state.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(section_keys, vec!["lspDiagnostics", "lspStatus"], "section order follows first touch");
        let diag_keys: Vec<&str> = ordered_state["lspDiagnostics"].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(diag_keys, vec![u1, u3], "in-place update keeps position and clear shifts remaining keys");
        let status_keys: Vec<&str> = ordered_state["lspStatus"].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            status_keys,
            vec!["rust\0z.rs", "rust\0m.rs", "rust\0a.rs"],
            "update keeps position, clear shifts remaining keys, and re-add appends at end"
        );
    }
}

#[cfg(test)]
mod lsp_lifetime_tests {
    use std::time::Duration;

    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::mock::FeedTap;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;
    use mixdog_protocol::Origin;

    use super::serverdownload_calls::NoGit;
    use super::*;
    use crate::lsp::tests::ScriptedPm;

    struct LspTestEnv {
        _dir: tempfile::TempDir,
        root: PathBuf,
        project: String,
        service: Arc<WorkspaceService>,
        feeds: Arc<MockScopedFeeds>,
        pm: Arc<ScriptedPm>,
    }

    fn env_with_servers(make_servers: impl FnOnce(&str) -> Value) -> LspTestEnv {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::pathguard::canonical(dir.path()).unwrap();
        let program = base.join("fake-lsp.bin");
        std::fs::write(&program, b"").unwrap();
        let root = base.join("project");
        std::fs::create_dir_all(root.join(".mixdog")).unwrap();
        let cfg = json!({ "servers": make_servers(&program.to_string_lossy()) });
        std::fs::write(root.join(".mixdog").join("lsp.json"), cfg.to_string()).unwrap();

        let tokens = mixdog_rt::testing::tokens();
        let (state, _) = mixdog_store::state::CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &base.join("core.sqlite")).unwrap();
        let feeds = Arc::new(MockScopedFeeds::new(MockLimits::default()));
        let pm = Arc::new(ScriptedPm::default());
        let service = WorkspaceService::new(Deps {
            lanes: Lanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                cpu_bulk: tokens.cpu_bulk,
            },
            feeds: feeds.clone(),
            processes: pm.clone(),
            tracked: Arc::new(NoGit),
            state,
            recovery_dir: base.join("recovery"),
            user_data_dir: base.join("userData"),
            sources: Vec::new(),
            code_graph: None,
            turn_review: None,
            releases: crate::release::FolderReleases::new(),
            upload_chunk_bytes: mixdog_app_protocol::limits::Limits::default().max_blob_put_chunk_bytes,
            secret_folders: Vec::new(),
        })
        .unwrap();
        let project = root.to_string_lossy().into_owned();
        let _ = service.lsp_feeds.source(&project);
        LspTestEnv { _dir: dir, root, project, service, feeds, pm }
    }

    async fn call_as(service: &WorkspaceService, conn: u64, method: &'static str, params: Value) -> Result<Value, CoreError> {
        let ctx = CallContext::connection(ConnectionId(conn), Origin::Local, CancellationToken::new());
        match service.call(CoreRequest { method: Method(method), params, op: None, ctx }).await? {
            Reply::Value(value) => Ok(value),
            Reply::Subscribe(_) => panic!("unexpected subscribe"),
        }
    }

    fn doc_params(project: &str, kind: &str, language_id: &str, rel_path: &str, version: i64, attachment_id: Option<&str>) -> Value {
        let mut doc = json!({ "kind": kind, "languageId": language_id, "relPath": rel_path, "content": "x", "version": version });
        if let Some(id) = attachment_id {
            doc["attachmentId"] = json!(id);
        }
        json!({ "projectPath": project, "root": project, "document": doc })
    }

    fn hover_params(project: &str, language_id: &str, rel_path: &str) -> Value {
        json!({
            "projectPath": project, "root": project,
            "request": { "relPath": rel_path, "languageId": language_id, "method": "textDocument/hover", "params": {} }
        })
    }

    fn diag_notification(uri: &str, message: Option<&str>) -> Value {
        let diagnostics = message.map_or_else(|| json!([]), |m| json!([{ "message": m }]));
        json!({ "jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": { "uri": uri, "diagnostics": diagnostics } })
    }

    #[tokio::test(flavor = "current_thread")]
    async fn connection_closed_releases_lsp_owner_including_inflight_without_closing_live_owner() {
        let env = env_with_servers(|bin| json!({ "scripted": { "command": bin, "languages": ["scriptlang"], "name": "Scripted" } }));
        let feed = env.feeds.find(&FeedId::from(format!("lsp:{}", env.project))).expect("lsp feed");
        let tap = FeedTap::attach(&feed);

        // Two connections share a file (identical attachmentId) and a legacy file (no attachmentId).
        assert_eq!(
            call_as(&env.service, 1, "lsp/document", doc_params(&env.project, "open", "scriptlang", "src/shared.script", 1, Some("att"))).await.unwrap()["status"],
            "ready"
        );
        assert_eq!(
            call_as(&env.service, 2, "lsp/document", doc_params(&env.project, "open", "scriptlang", "src/shared.script", 2, Some("att"))).await.unwrap()["status"],
            "ready"
        );
        assert_eq!(
            call_as(&env.service, 3, "lsp/document", doc_params(&env.project, "open", "scriptlang", "src/legacy.script", 1, None)).await.unwrap()["status"],
            "ready"
        );
        assert_eq!(
            call_as(&env.service, 4, "lsp/document", doc_params(&env.project, "open", "scriptlang", "src/legacy.script", 2, None)).await.unwrap()["status"],
            "ready"
        );
        let handle = env.pm.spawned_handles.lock().unwrap()[0].clone();
        let uri_shared = crate::lspwire::file_uri(&env.root.join("src/shared.script"));
        let uri_legacy = crate::lspwire::file_uri(&env.root.join("src/legacy.script"));
        env.pm.say(
            &handle,
            &json!({
                "jsonrpc": "2.0", "id": 10, "method": "client/registerCapability",
                "params": { "registrations": [{ "id": "def-1", "method": "textDocument/definition", "registerOptions": {} }] }
            }),
        );
        env.pm.say(&handle, &diag_notification(&uri_shared, Some("shared err")));
        env.pm.say(&handle, &diag_notification(&uri_legacy, Some("legacy err")));
        let _ = tap
            .notifications_until(|seen| {
                seen.iter().any(|f| f["method"] == "lsp/status/updated" && f["params"]["key"] == "scriptlang\0src/shared.script")
                    && seen.iter().any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_shared)
                    && seen.iter().any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_legacy)
            })
            .await;

        // Disconnecting conn 1 and conn 3 leaves conn 2 and legacy conn 4 open.
        env.service.connection_closed(&ConnectionId(1));
        env.service.connection_closed(&ConnectionId(3));
        assert_eq!(call_as(&env.service, 2, "lsp/request", hover_params(&env.project, "scriptlang", "src/shared.script")).await.unwrap()["status"], "ready");
        let entry = env.service.lsp_feeds.by_project.lock().unwrap().get(&env.project).cloned().expect("project feed");
        assert_eq!(env.pm.notifications.lock().unwrap().iter().filter(|(m, _)| m == "textDocument/didClose").count(), 0);
        assert!(entry.snapshot_state()["lspDiagnostics"].as_object().unwrap().contains_key(&uri_shared));
        assert!(entry.snapshot_state()["lspDiagnostics"].as_object().unwrap().contains_key(&uri_legacy));

        assert_eq!(
            call_as(&env.service, 4, "lsp/document", doc_params(&env.project, "close", "scriptlang", "src/legacy.script", 2, None)).await.unwrap()["status"],
            "ready"
        );
        assert_eq!(
            call_as(&env.service, 5, "lsp/document", doc_params(&env.project, "open", "scriptlang", "src/shared.script", 2, Some("att"))).await.unwrap()["status"],
            "ready"
        );
        assert_eq!(
            call_as(&env.service, 5, "lsp/document", doc_params(&env.project, "change", "scriptlang", "src/shared.script", 3, Some("att"))).await.unwrap()["status"],
            "ready"
        );
        assert_eq!(
            call_as(&env.service, 5, "lsp/document", doc_params(&env.project, "save", "scriptlang", "src/shared.script", 3, Some("att"))).await.unwrap()["status"],
            "ready"
        );
        assert_eq!(
            call_as(&env.service, 6, "lsp/document", doc_params(&env.project, "change", "scriptlang", "src/shared.script", 4, None)).await.unwrap()["status"],
            "ready"
        );
        env.service.connection_closed(&ConnectionId(2));
        assert_eq!(call_as(&env.service, 5, "lsp/request", hover_params(&env.project, "scriptlang", "src/shared.script")).await.unwrap()["status"], "ready");
        assert_eq!(env.pm.notifications.lock().unwrap().iter().filter(|(m, u)| m == "textDocument/didClose" && u == &uri_shared).count(), 0);
        assert!(entry.snapshot_state()["lspDiagnostics"].as_object().unwrap().contains_key(&uri_shared));

        tokio::time::pause();
        env.service.connection_closed(&ConnectionId(5));

        let snap = entry.snapshot_state();
        assert!(!snap["lspDiagnostics"].as_object().unwrap().contains_key(&uri_shared));
        assert!(!snap["lspStatus"].as_object().unwrap().contains_key("scriptlang\0src/shared.script"));
        let frames = tap.notifications_until(|_| true).await;
        assert!(
            frames
                .iter()
                .any(|f| f["method"] == "lsp/status/updated" && f["params"]["key"] == "scriptlang\0src/shared.script" && f["params"]["removed"] == json!(true))
        );
        assert!(frames.iter().any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_shared && f["params"]["removed"] == json!(true)));
        assert!(!frames.iter().any(|f| f["method"] == "lsp/status/updated" && f["params"]["value"]["status"] == "stopped"));

        let kill_wait = env.pm.kill_arrived.notified();
        tokio::pin!(kill_wait);
        kill_wait.as_mut().enable();
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_secs(31)).await;
        tokio::time::timeout(Duration::from_secs(2), kill_wait).await.expect("disconnecting last owner arms idle stop");
        assert!(env.pm.notifications.lock().unwrap().iter().any(|(m, u)| m == "textDocument/didClose" && u == &uri_shared));
        assert!(env.pm.killed.lock().unwrap().contains(&handle));
        assert!(env.service.lsp.live_roots().is_empty());

        // In-flight open during initialize: disconnect cancels the open and the server still stops on idle.
        tokio::time::resume();
        env.pm.hold_initialize.store(true, Ordering::SeqCst);
        let init_arrived = env.pm.init_arrived.notified();
        tokio::pin!(init_arrived);
        init_arrived.as_mut().enable();
        let open_aborted = tokio::spawn({
            let (service, project) = (env.service.clone(), env.project.clone());
            async move { call_as(&service, 9, "lsp/document", doc_params(&project, "open", "scriptlang", "src/aborted.script", 1, Some("att-9"))).await.unwrap() }
        });
        init_arrived.await;

        tokio::time::pause();
        env.service.connection_closed(&ConnectionId(9));
        let held = std::mem::take(&mut *env.pm.held_inits.lock().unwrap());
        env.pm.hold_initialize.store(false, Ordering::SeqCst);
        let ready_before =
            tap.notifications_until(|_| true).await.iter().filter(|f| f["method"] == "lsp/status/updated" && f["params"]["value"]["status"] == "ready").count();
        env.pm.say(&held[0].0, &json!({ "jsonrpc": "2.0", "id": &held[0].1, "result": { "capabilities": { "hoverProvider": true } } }));

        let reply = open_aborted.await.unwrap();
        assert_eq!((reply["status"].clone(), reply["available"].clone()), (json!("stopped"), json!(false)));
        let _ = tap
            .notifications_until(|seen| {
                seen.iter().filter(|f| f["method"] == "lsp/status/updated" && f["params"]["value"]["status"] == "ready").count() > ready_before
            })
            .await;

        let kill_wait2 = env.pm.kill_arrived.notified();
        tokio::pin!(kill_wait2);
        kill_wait2.as_mut().enable();
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_secs(31)).await;
        tokio::time::timeout(Duration::from_secs(2), kill_wait2).await.expect("server with cancelled sole opener stops on idle");
        assert!(
            !env.pm
                .notifications
                .lock()
                .unwrap()
                .iter()
                .any(|(m, u)| m == "textDocument/didOpen" && u == &crate::lspwire::file_uri(&env.root.join("src/aborted.script")))
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn server_teardown_clears_unopened_and_late_diagnostics_preserving_other_instance() {
        // Two distinct servers share the same human-readable display name to verify instance-id isolation.
        let env = env_with_servers(|bin| {
            json!({
                "server-a": { "command": bin, "languages": ["langa"], "name": "Shared" },
                "server-b": { "command": bin, "languages": ["langb"], "name": "Shared" }
            })
        });
        let feed = env.feeds.find(&FeedId::from(format!("lsp:{}", env.project))).expect("lsp feed");
        let tap = FeedTap::attach(&feed);

        assert_eq!(
            call_as(&env.service, 1, "lsp/document", doc_params(&env.project, "open", "langa", "src/a.langa", 1, Some("att-a"))).await.unwrap()["status"],
            "ready"
        );
        assert_eq!(
            call_as(&env.service, 2, "lsp/document", doc_params(&env.project, "open", "langb", "src/b.langb", 1, Some("att-b"))).await.unwrap()["status"],
            "ready"
        );
        let (handle_a, handle_b) = {
            let handles = env.pm.spawned_handles.lock().unwrap();
            (handles[0].clone(), handles[1].clone())
        };

        let uri_a_open = crate::lspwire::file_uri(&env.root.join("src/a.langa"));
        let uri_a_unopened = crate::lspwire::file_uri(&env.root.join("src/a_unopened.langa"));
        let uri_a_cleared = crate::lspwire::file_uri(&env.root.join("src/a_cleared.langa"));
        let uri_b_keep = crate::lspwire::file_uri(&env.root.join("src/b_keep.langb"));
        let uri_shared_b_wins = crate::lspwire::file_uri(&env.root.join("src/shared_b_wins.txt"));
        let uri_shared_a_wins = crate::lspwire::file_uri(&env.root.join("src/shared_a_wins.txt"));

        env.pm.say(&handle_a, &diag_notification(&uri_a_open, Some("a open")));
        env.pm.say(&handle_a, &diag_notification(&uri_a_unopened, Some("a unopened")));
        env.pm.say(&handle_a, &diag_notification(&uri_a_cleared, Some("transient")));
        env.pm.say(&handle_a, &diag_notification(&uri_a_cleared, None));
        env.pm.say(&handle_a, &diag_notification(&uri_shared_b_wins, Some("a older")));
        let _ = tap
            .notifications_until(|seen| {
                seen.iter().any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_a_cleared && f["params"]["removed"] == json!(true))
                    && seen.iter().any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_shared_b_wins)
            })
            .await;

        env.pm.say(&handle_b, &diag_notification(&uri_b_keep, Some("b keep")));
        env.pm.say(&handle_b, &diag_notification(&uri_shared_b_wins, Some("b live")));
        env.pm.say(&handle_b, &diag_notification(&uri_shared_a_wins, Some("b superseded")));
        let _ = tap
            .notifications_until(|seen| {
                seen.iter().any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_b_keep)
                    && seen.iter().any(|f| {
                        f["method"] == "lsp/diagnostics/updated"
                            && f["params"]["key"] == uri_shared_b_wins
                            && f["params"]["value"]["diagnostics"][0]["message"] == "b live"
                    })
                    && seen.iter().any(|f| {
                        f["method"] == "lsp/diagnostics/updated"
                            && f["params"]["key"] == uri_shared_a_wins
                            && f["params"]["value"]["diagnostics"][0]["message"] == "b superseded"
                    })
            })
            .await;

        // ServerA empty clear on shared_b_wins must not wipe ServerB's live entry; ServerA overwrite on shared_a_wins takes latest ownership.
        env.pm.say(&handle_a, &diag_notification(&uri_shared_b_wins, None));
        env.pm.say(&handle_a, &diag_notification(&uri_shared_a_wins, Some("a latest")));
        let _ = tap
            .notifications_until(|seen| {
                seen.iter().any(|f| {
                    f["method"] == "lsp/diagnostics/updated"
                        && f["params"]["key"] == uri_shared_a_wins
                        && f["params"]["value"]["diagnostics"][0]["message"] == "a latest"
                })
            })
            .await;

        let entry = env.service.lsp_feeds.by_project.lock().unwrap().get(&env.project).cloned().expect("project feed");
        let view_before = entry.current_view();
        let b_keep_row_before = Arc::clone(view_before.diagnostics.get(&uri_b_keep).expect("b_keep row"));
        let b_keep_ptr_before = b_keep_row_before.value_json.as_ptr();
        let shared_b_row_before = Arc::clone(view_before.diagnostics.get(&uri_shared_b_wins).expect("shared_b_wins row"));
        let shared_b_ptr_before = shared_b_row_before.value_json.as_ptr();

        // Close a.langa, publish late diagnostics for it, then let ServerA stop via idle timeout.
        tokio::time::pause();
        assert_eq!(
            call_as(&env.service, 1, "lsp/document", doc_params(&env.project, "close", "langa", "src/a.langa", 1, Some("att-a"))).await.unwrap()["status"],
            "ready"
        );
        let _ = tap
            .notifications_until(|seen| {
                seen.iter().any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_a_open && f["params"]["removed"] == json!(true))
            })
            .await;
        env.pm.say(&handle_a, &diag_notification(&uri_a_open, Some("late a")));
        let before_idle = tap
            .notifications_until(|seen| {
                seen.iter().any(|f| {
                    f["method"] == "lsp/diagnostics/updated"
                        && f["params"]["key"] == uri_a_open
                        && f["params"]["value"]["diagnostics"][0]["message"] == "late a"
                })
            })
            .await
            .len();

        let kill_wait = env.pm.kill_arrived.notified();
        tokio::pin!(kill_wait);
        kill_wait.as_mut().enable();
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_secs(31)).await;
        tokio::time::timeout(Duration::from_secs(2), kill_wait).await.expect("ServerA idle stop");
        let after_a = tap
            .notifications_until(|seen| {
                seen.iter().any(|f| f["method"] == "lsp/status/updated" && f["params"]["key"] == "langa" && f["params"]["value"]["status"] == "stopped")
            })
            .await;
        let teardown_frames = &after_a[before_idle..];

        let snap = entry.snapshot_state();
        let diags = snap["lspDiagnostics"].as_object().unwrap();
        for (gone, rel) in [(&uri_a_open, "src/a.langa"), (&uri_a_unopened, "src/a_unopened.langa"), (&uri_shared_a_wins, "src/shared_a_wins.txt")] {
            assert!(!diags.contains_key(gone), "ServerA teardown must clear {gone}");
            assert!(teardown_frames.iter().any(|f| {
                f["method"] == "lsp/diagnostics/updated"
                    && f["params"]["key"] == gone.as_str()
                    && f["params"]["value"]["relPath"] == rel
                    && f["params"]["value"]["diagnostics"] == json!([])
            }));
            assert!(
                teardown_frames
                    .iter()
                    .any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == gone.as_str() && f["params"]["removed"] == json!(true))
            );
        }
        assert!(
            !teardown_frames.iter().any(|f| f["method"] == "lsp/diagnostics/updated" && f["params"]["key"] == uri_a_cleared),
            "already-cleared file must not be cleared again"
        );

        // ServerB's live entries (including colliding-alias shared_b_wins) stay untouched and pointer-shared.
        assert_eq!(diags[&uri_b_keep]["value"]["diagnostics"][0]["message"], "b keep");
        assert_eq!(diags[&uri_shared_b_wins]["value"]["diagnostics"][0]["message"], "b live");
        assert_eq!(snap["lspStatus"]["langb"]["value"]["status"], "ready");
        for kept in [&uri_b_keep, &uri_shared_b_wins] {
            assert!(!after_a.iter().any(|f| f["method"] == "lsp/diagnostics/updated"
                && f["params"]["key"] == kept.as_str()
                && (f["params"]["removed"] == json!(true) || f["params"]["value"]["diagnostics"] == json!([]))));
        }
        let view_after = entry.current_view();
        assert!(Arc::ptr_eq(&b_keep_row_before, view_after.diagnostics.get(&uri_b_keep).unwrap()));
        assert_eq!(b_keep_ptr_before, view_after.diagnostics.get(&uri_b_keep).unwrap().value_json.as_ptr());
        assert!(Arc::ptr_eq(&shared_b_row_before, view_after.diagnostics.get(&uri_shared_b_wins).unwrap()));
        assert_eq!(shared_b_ptr_before, view_after.diagnostics.get(&uri_shared_b_wins).unwrap().value_json.as_ptr());

        // Late subscriber snapshot matches, and crashing ServerB clears its remaining unopened diagnostics.
        let late_sub = FeedTap::attach_as(&feed, 2);
        let late_snap = late_sub
            .notifications_until(|seen| seen.iter().any(|f| f["method"] == "feed/snapshot"))
            .await
            .into_iter()
            .find(|f| f["method"] == "feed/snapshot")
            .unwrap()["params"]["state"]
            .clone();
        let late_diags = late_snap["lspDiagnostics"].as_object().unwrap();
        assert_eq!(late_diags.len(), 2);
        assert!(late_diags.contains_key(&uri_b_keep) && late_diags.contains_key(&uri_shared_b_wins));

        tokio::time::resume();
        env.pm.emit_exit(&handle_b);
        let _ = tap
            .notifications_until(|seen| {
                seen.iter().any(|f| f["method"] == "lsp/status/updated" && f["params"]["key"] == "langb" && f["params"]["value"]["status"] == "stopped")
            })
            .await;
        assert_eq!(entry.snapshot_state()["lspDiagnostics"], json!({}));

        env.service.lsp.dispose().await;
    }
}

impl WorkspaceService {
    pub fn new(deps: Deps) -> WsResult<Arc<Self>> {
        Self::build(deps, Arc::new(Transfers::default()), crate::editorcfg::now_ms)
    }

    /// [`WorkspaceService::new`] with the editor backups on `backup_clock` (epoch milliseconds).
    pub fn with_backup_clock(deps: Deps, backup_clock: fn() -> i64) -> WsResult<Arc<Self>> {
        Self::build(deps, Arc::new(Transfers::default()), backup_clock)
    }

    fn build(deps: Deps, transfers: Arc<Transfers>, backup_clock: fn() -> i64) -> WsResult<Arc<Self>> {
        let router = Arc::new(Router { fs: Mutex::default() });
        let watcher = Arc::new(FolderWatcher::new(router.clone())?);
        let search = SearchSessions::new(deps.lanes, deps.feeds.clone(), watcher.clone());
        let watches = Arc::new(Mutex::default());
        let lsp_feeds = Arc::new(LspFeeds::new(deps.feeds.clone()));
        let lsp = LspManager::new(deps.processes.clone(), lsp_feeds.clone(), deps.lanes.maintenance);
        deps.releases.add(Arc::new(LspRelease { lsp: lsp.clone(), feeds: lsp_feeds.clone() }));
        deps.releases.add(Arc::new(WatchesRelease {
            lanes: deps.lanes,
            watcher: watcher.clone(),
            router: router.clone(),
            watches: watches.clone(),
            search: search.clone(),
        }));
        let service = Arc::new(Self {
            me: OnceLock::new(),
            feeds: deps.feeds.clone(),
            lanes: deps.lanes,
            catalog: Catalog::new(deps.state.clone(), deps.lanes),
            fs: Arc::new(ProjectFs::new(Arc::new(RecoveryStore::new(deps.recovery_dir)))),
            paths: path_claims(),
            transfers,
            read_windows: crate::readwindow::ReadWindows::default(),
            page_turns: crate::visualize_pane::PageTurns::new(deps.lanes.interactive),
            watcher,
            router,
            next_watch_id: AtomicU64::new(1),
            watches,
            search,
            lsp,
            lsp_feeds,
            sources: deps.sources,
            code_graph: deps.code_graph,
            turn_review: deps.turn_review,
            tracked: deps.tracked,
            backups: Arc::new(crate::editorcfg::Backups::with_clock(&deps.user_data_dir, backup_clock)),
            user_data: deps.user_data_dir,
            state: deps.state,
            host: OnceLock::new(),
            phone_grants: OnceLock::new(),
            project_leases: crate::media_lease::ProjectFileLeases::new(deps.lanes),
            desktop_grants: OnceLock::new(),
            page_server: OnceLock::new(),
            sweepers: std::sync::Once::new(),
            user_markdown_view: OnceLock::new(),
            task_folder: OnceLock::new(),
            managed: OnceLock::new(),
            releases: deps.releases,
            secret_folders: deps.secret_folders,
            upload_chunk_bytes: deps.upload_chunk_bytes,
            server_downloads: ServerDownloads::new(SERVER_DOWNLOAD_MAX_BYTES, deps.lanes),
            remote_files: OnceLock::new(),
        });
        let _ = service.me.set(Arc::downgrade(&service));
        Ok(service)
    }

    /// Starts the idle sweep of abandoned uploads on the daemon's runtime, the work of Node's
    /// per-upload `setTimeout(idleMs)`: it sleeps to the earliest idle deadline and sweeps then, so a
    /// partial file does not wait for the next upload call. Call once after construction.
    pub fn spawn_idle_sweeper(&self) {
        self.sweepers.call_once(|| self.start_sweepers());
    }

    fn start_sweepers(&self) {
        let sweeping = self.transfers.clone();
        // Node's 15 s sweeper of grants and phone transfers: their handles close at its tick although no call comes. It ends with the
        // runtime at shutdown, like the other tasks of the daemon. A core built for the replay of the recording ticks on the replay's clock.
        drop(mixdog_rt::spawn("download-sweep", mixdog_rt::TaskClass::Work, async move {
            #[cfg(feature = "replay-controls")]
            if let Some(clock) = crate::replay_controls::clock() {
                return sweeping.run_download_sweeper(&*clock).await;
            }
            sweeping.run_download_sweeper(&crate::transfer::TokioTimer).await;
        }));
        // The ends of the leases the relay media lane streams under, published at their deadlines (one scheduler per table): a stream
        // parked for room is released when its lease ends, not when the next tick or the next writable notification comes.
        let leases = self.transfers.clone();
        drop(mixdog_rt::spawn("download-lease-ends", mixdog_rt::TaskClass::Work, async move {
            #[cfg(feature = "replay-controls")]
            if let Some(clock) = crate::replay_controls::clock() {
                return leases.run_lease_ends(&*clock).await;
            }
            leases.run_lease_ends(&crate::transfer::TokioTimer).await;
        }));
        let projects = self.project_leases.clone();
        drop(mixdog_rt::spawn("project-lease-expiry", mixdog_rt::TaskClass::Work, async move {
            projects.run_expiry().await;
        }));
        let (transfers, lanes) = (self.transfers.clone(), self.lanes);
        drop(mixdog_rt::spawn("upload-idle-sweep", mixdog_rt::TaskClass::Work, async move {
            let cancel = CancellationToken::new();
            loop {
                transfers.wait_idle_due(&crate::transfer::TokioTimer).await;
                let sweeping = transfers.clone();
                let _ = run_fallible(lanes.durability, &cancel, move || {
                    sweeping.sweep_idle();
                    Ok(())
                })
                .await;
            }
        }));
    }
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Connects the host channel `projectFs/captureSnapshot` goes through; without one it answers
    /// `capabilityUnavailable`. Set once.
    pub fn set_host(&self, host: Arc<dyn HostChannel>) {
        let _ = self.host.set(host);
    }

    /// The folder tasks run in, when the host resolved one other than `<userData>/workspace/unclassified`
    /// (a migrated profile keeps its old one). `project/taskWorkspace` and the move of a session back to
    /// Tasks answer with it. Set once.
    pub fn set_task_folder(&self, folder: PathBuf) {
        let _ = self.task_folder.set(folder);
    }

    /// The task folder, created if missing, as its real path.
    pub async fn task_workspace(&self, cancel: &CancellationToken) -> WsResult<PathBuf> {
        let folder = self.task_folder.get().cloned().unwrap_or_else(|| crate::editorcfg::default_task_workspace(&self.user_data));
        run_fallible(self.lanes.durability, cancel, move || crate::editorcfg::task_workspace(&folder)).await
    }

    /// Connects where the user's Markdown default view is stored (the config key `desktop.editor.markdownDefaultView`;
    /// `projectFs/readEditorSettings` puts it in the user scope, where Node reads `mixdog.markdown.defaultView` from the
    /// user settings file). Without it only the settings file is read. Set once.
    pub fn set_user_markdown_view(&self, read: Arc<dyn Fn() -> Option<String> + Send + Sync>) {
        let _ = self.user_markdown_view.set(read);
    }

    /// Connects the worktree manager's resolution of a managed worktree path to its owner Project. Without it only a
    /// registered Project's own path is accepted. Set once.
    pub fn set_managed_projects(&self, managed: Arc<dyn ManagedProjects>) {
        let _ = self.managed.set(managed);
    }

    /// Connects the links to the servers, the source of the files `transfer/serverDownload/begin` copies. Without it every
    /// begin answers that the server is not connected. Set once.
    pub fn set_remote_files(&self, readers: Arc<dyn RemoteFileReaders>) {
        let _ = self.remote_files.set(readers);
    }

    /// `projectDirectory`: the managed worktree's folder, else the Project's real path. `owner` asks for the Project's real path even for
    /// a worktree (`startProjectTask`'s `canonicalDirectory(knownProject(path))`).
    async fn project_directory(&self, path: &str, owner: bool, cancel: &CancellationToken) -> WsResult<PathBuf> {
        let (project, worktree) = self.scope(path).await?;
        match worktree.filter(|_| !owner) {
            Some(folder) => Ok(folder),
            None => {
                let given = project.to_string_lossy().into_owned();
                run_fallible(self.lanes.interactive, cancel, move || crate::catalog::canonical_directory(&project, &given)).await
            }
        }
    }

    /// Node's `projectScope`: the registered Project a path names, or the owner of the managed worktree it names (with
    /// that worktree's folder). Any other path is the registry's refusal.
    async fn scope(&self, path: &str) -> WsResult<(PathBuf, Option<PathBuf>)> {
        let refusal = match self.catalog.resolve(path).await {
            Ok(project) => return Ok((project, None)),
            Err(refusal) => refusal,
        };
        let owned = match self.managed.get() {
            Some(managed) => managed.owner(path).await,
            None => None,
        };
        owned.map(|(project, folder)| (PathBuf::from(project), Some(PathBuf::from(folder)))).ok_or(refusal)
    }

    /// Connects the paired devices' one-file grants (`transfer/grant/mint` and the `granted` read source): the
    /// store, and the credential a relay connection is paired as. Without it both answer `unsupported`. Set once.
    pub fn set_phone_grants(&self, store: Arc<crate::grants::GrantStore>, credential_of: Arc<dyn Fn(ConnectionId) -> Option<String> + Send + Sync>) {
        // A device that unpairs loses its downloads in the same step as its grants, whether or not any connection of it is attached.
        let transfers = self.transfers.clone();
        let previews = self.project_leases.clone();
        store.on_unpaired(Arc::new(move |credential| {
            transfers.revoke_owner(&Owner::device(credential));
            previews.revoke_device(credential);
        }));
        // A conversation a publication lists again is a member again (Node's replaceable catalog).
        let transfers = self.transfers.clone();
        store.on_listed(Arc::new(move |sessions| transfers.relisted(sessions)));
        let _ = self.phone_grants.set(PhoneGrants { store, credential_of });
    }

    /// Turns on the desktop's file grants (`projectFs/grant/*`) and the page server (`projectFs/localPageUrl`,
    /// `projectFs/localPage/*`). The grants persist at `grants_file`, the page server keeps its port in `page_port_file`.
    /// Without this the four methods answer `unsupported`. Set once.
    pub fn enable_desktop_files(&self, grants_file: PathBuf, page_port_file: PathBuf) {
        let grants = crate::desktop_grants::DesktopGrantStore::new(grants_file, self.lanes);
        let authority = Arc::new(DesktopPageAuthority { grants: grants.clone() });
        let _ = self.desktop_grants.set(grants);
        let _ = self.page_server.set(crate::pageserver::PageServer::new(page_port_file, authority, self.lanes));
    }

    fn desktop_grants(&self) -> WsResult<&Arc<crate::desktop_grants::DesktopGrantStore>> {
        self.desktop_grants.get().ok_or_else(|| WsError::new(Reason::Unsupported, "Desktop file grants are not available."))
    }

    fn page_server(&self) -> WsResult<&Arc<crate::pageserver::PageServer>> {
        self.page_server.get().ok_or_else(|| WsError::new(Reason::Unsupported, "The local page server is not available."))
    }

    /// `projectFs/localPageUrl` through the core's page server. A call of a relay connection first passes the registered-project
    /// check of [`Self::root_of`] (or its own device grant), as every relay file call does; the lease is made from verified
    /// authority: a one-file grant leases that file alone, a root leases the project's pages.
    async fn local_page_url(&self, req: &CoreRequest, server: &Arc<crate::pageserver::PageServer>) -> WsResult<Value> {
        let params = &req.params;
        let (root, rel) = self.file_target(req, params).await?;
        project_entry_path(&root, &rel)?;
        // A paired device's token was redeemed from the phone table above: its lease is the one file, with no desktop grant to ask.
        let scope = match params.get("accessToken").and_then(Value::as_str) {
            Some(_) if req.ctx.origin == mixdog_protocol::Origin::Relay => crate::pageserver::lease::PageScope::File { grant_token: None },
            Some(token) => crate::pageserver::lease::PageScope::File { grant_token: Some(token.to_owned()) },
            None => crate::pageserver::lease::PageScope::Project,
        };
        let owner = params.get("ownerId").and_then(Value::as_str).map(str::to_owned);
        Ok(Value::String(server.lease_url(&root, &rel, scope, owner).await?))
    }

    /// The grant store and the paired device the request comes from.
    fn phone_grants_for(&self, req: &CoreRequest) -> WsResult<(Arc<crate::grants::GrantStore>, String, u64)> {
        let grants = self.phone_grants.get().ok_or_else(|| WsError::new(Reason::Unsupported, "Paired-device file grants are not available."))?;
        let (credential, connection) = match &req.ctx.caller {
            mixdog_core_api::call::Caller::Connection(id) => ((grants.credential_of)(*id), id.0),
            mixdog_core_api::call::Caller::Internal(_) => (None, 0),
        };
        let credential = credential.filter(|id| !id.is_empty()).ok_or_else(|| WsError::denied("This connection is not a paired device."))?;
        Ok((grants.store.clone(), credential, connection))
    }

    /// One `host/*` request to the desktop's file capability, its failure mapped to the coded
    /// domain error every host-forwarded method answers with.
    async fn host_files(&self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        let Some(host) = self.host.get() else {
            return Err(CoreError::CapabilityUnavailable { capability: "desktopHost".into(), detail: "noClaimant".into() });
        };
        match host.request(HostCapability::Files, Method(method), params).await {
            Ok(value) => Ok(value),
            Err(HostError::Core(error)) => Err(error),
            Err(HostError::Rpc { message, .. }) => Err(CoreError::DomainError {
                domain: "workspace".into(),
                code: Some("HOST_COMMAND_FAILED".into()),
                message: Some(message.into()),
                detail: None,
            }),
        }
    }

    /// The media leases of paired devices' project-file previews, for the relay media lane to serve.
    pub fn project_leases(&self) -> Arc<crate::media_lease::ProjectFileLeases> {
        self.project_leases.clone()
    }

    /// The phone's file-download lease `media_id` names for `device`, as the relay media lane reads it (`resolveMedia`).
    pub fn download_file(&self, device: &str, media_id: &str) -> Option<crate::media_lease::DownloadFile> {
        crate::media_lease::download_file(&self.transfers, self.lanes, device, media_id)
    }

    /// A gallery file opened for one request of the relay media lane (`openAuthorizedFile(path, dirname(path))`).
    pub async fn open_gallery_file(&self, path: PathBuf, mime: String) -> Option<crate::media_lease::LeasedFile> {
        let within = path.parent()?.to_path_buf();
        crate::media_lease::open_within(self.lanes, path, within, mime).await
    }

    pub fn watcher(&self) -> Arc<FolderWatcher> {
        self.watcher.clone()
    }

    pub fn open_os_watches(&self) -> usize {
        self.watcher.open_watches()
    }

    /// A connection closed: its watches, searches, transfers and open LSP documents end with it.
    pub fn connection_closed(&self, connection: &ConnectionId) {
        let owner = Owner::connection(connection.0);
        let owner_key = owner.to_string();
        self.transfers.end_owner(&owner_key);
        self.read_windows.release_owner(&owner_key);
        if let Some(grants) = self.phone_grants.get() {
            grants.store.release(connection.0);
        }
        let watches: Vec<(WatchKey, String)> =
            self.watches.lock().expect("watches").iter().filter(|(k, _)| k.owner == owner).map(|(k, w)| (k.clone(), w.watcher_id.clone())).collect();
        for (key, watcher_id) in watches {
            self.unwatch(&key, &watcher_id);
        }
        self.search.stop_owned_by(&owner_key);
        self.lsp.release_owner(&owner_key);
    }

    /// The host's catalog dropped a conversation, and this is told in the step that publishes the change (Node's `retainSessions`): the
    /// downloads on it end at once, a call of them in flight finds it removed, and a conversation no published catalog ever listed ends
    /// nothing (Node's `seenSessions`).
    pub fn session_removed(&self, session: &str) {
        if self.phone_grants.get().is_some_and(|grants| grants.store.has_seen(session)) {
            self.transfers.remove_session(session);
        }
    }

    /// An unpair ends what the device holds: what `connection` (one of the device's attached connections) owns, and the downloads
    /// of the credential it is attached under. A device with no connection attached ends through the grant store
    /// (see [`Self::set_phone_grants`]).
    pub fn revoke_device(&self, connection: &str) {
        let Ok(id) = connection.parse::<u64>() else { return };
        self.transfers.revoke_owner(&Owner::connection(id));
        if let Some(credential) =
            self.phone_grants.get().and_then(|grants| (grants.credential_of)(ConnectionId(id))).filter(|credential| !credential.is_empty())
        {
            self.transfers.revoke_owner(&Owner::device(&credential));
            self.project_leases.revoke_device(&credential);
        }
    }

    /// The relay handle closed (switched off, rotated, the core stopping): every phone download ends in that step, and a call in flight
    /// finds it revoked (Node's `fileDownloads.revokeAll` in the relay's `close`, `remote-relay.ts:653`).
    pub fn revoke_all_downloads(&self) {
        self.transfers.revoke_all();
        self.project_leases.revoke_all();
    }

    /// Who a phone's download calls belong to: its paired credential (only a relay peer admitted under one has it), else (a local
    /// client) the connection (Node's `downloadRequester`).
    fn download_owner(&self, req: &CoreRequest) -> Owner {
        match (&req.ctx.caller, self.phone_grants.get()) {
            (mixdog_core_api::call::Caller::Connection(id), Some(grants)) => {
                (grants.credential_of)(*id).filter(|c| !c.is_empty()).map_or_else(|| Owner::connection(id.0), |credential| Owner::device(&credential))
            }
            _ => Self::owner(req),
        }
    }

    fn unwatch(&self, key: &WatchKey, watcher_id: &str) {
        self.release_watch(key, watcher_id);
        self.watcher.unwatch(watcher_id);
    }

    /// The watch's routing and feed, without the OS watch.
    fn release_watch(&self, key: &WatchKey, watcher_id: &str) {
        self.router.fs.lock().expect("fs watches").remove(watcher_id);
        let removed = {
            let mut watches = self.watches.lock().expect("watches");
            if watches.get(key).is_some_and(|w| w.watcher_id == watcher_id) { watches.remove(key) } else { None }
        };
        if let Some(owned) = removed {
            owned.publisher.close();
        }
    }

    fn map_error(&self, req: &CoreRequest, error: WsError) -> CoreError {
        // The phone's adapter asks for `nodeErrors`: an entry beyond the project is Node's plain `Error` there (a code-less `domainError`);
        // every other caller keeps the permission refusal.
        let error = if req.params.get("nodeErrors") == Some(&Value::Bool(true)) && crate::pathguard::is_beyond_project(&error) {
            WsError::plain(error.message)
        } else {
            error
        };
        match error.reason {
            Reason::InvalidParams => CoreError::InvalidParams { path: "params".into(), expected: error.message.into() },
            Reason::PermissionDenied => CoreError::PermissionDenied { method: req.method.as_str().into(), origin: req.ctx.origin },
            Reason::PreconditionFailed { expected, actual } => CoreError::PreconditionFailed {
                precondition: Precondition::Content { expected: Some(Bytes::from(expected)), actual: Some(Bytes::from(actual)) },
            },
            Reason::Overloaded => CoreError::QueueFull { queue: "workspace".into() },
            Reason::Cancelled => CoreError::Cancelled { by: "caller".into() },
            Reason::Plain => CoreError::DomainError { domain: "workspace".into(), code: None, message: Some(error.message.clone().into()), detail: None },
            ref other => CoreError::DomainError {
                domain: "workspace".into(),
                code: Some(other.code().into()),
                message: Some(error.message.clone().into()),
                detail: None,
            },
        }
    }

    async fn root(&self, origin: mixdog_protocol::Origin, params: &Value) -> WsResult<PathBuf> {
        self.root_of(origin, params, "root").await
    }

    async fn root_of(&self, origin: mixdog_protocol::Origin, params: &Value, key: &str) -> WsResult<PathBuf> {
        match origin {
            mixdog_protocol::Origin::Relay => self.scope(s(params, key)?).await.map(|(project, worktree)| worktree.unwrap_or(project)),
            mixdog_protocol::Origin::Local | mixdog_protocol::Origin::Ssh => crate::pathguard::absolute_local_path(s(params, key)?),
        }
    }

    /// `projectFs/recovery`'s folder (Node's `projectRecoveryDirectory` on the phone's path): a relay connection's registered
    /// Project, else the managed worktree folder [`ManagedProjects::recovery_root`] admits, else the registry's refusal.
    async fn recovery_root(&self, origin: mixdog_protocol::Origin, params: &Value) -> WsResult<PathBuf> {
        // Not `root`: Node's `projectRecoveryDirectory` tries the registered Project, then its own worktree rule (any of
        // three states, the folder spelled from the checkout's real parent), never `projectScope`.
        let refusal = match origin {
            mixdog_protocol::Origin::Relay => match self.catalog.resolve(s(params, "root")?).await {
                Ok(root) => return Ok(root),
                Err(refusal) => refusal,
            },
            mixdog_protocol::Origin::Local | mixdog_protocol::Origin::Ssh => return self.root(origin, params).await,
        };
        let admitted = match (self.managed.get(), params.get("root").and_then(Value::as_str)) {
            (Some(managed), Some(path)) => managed.recovery_root(path).await,
            _ => None,
        };
        admitted.ok_or(refusal)
    }

    /// Files this service itself changed, as absolute paths (Node's cache invalidation of a tool
    /// write: `noteTurnWorktreeChange(paths)`).
    fn note_written<S: AsRef<str>>(&self, root: &Path, rels: &[S]) {
        if let Some(review) = &self.turn_review {
            let paths: Vec<String> = rels.iter().map(|r| crate::pathguard::lexical(&root.join(r.as_ref())).to_string_lossy().into_owned()).collect();
            review.note_change(Some(&paths));
        }
    }

    /// A change that names no file: anything may have changed (`noteTurnWorktreeChange(null)`).
    fn note_anything(&self) {
        if let Some(review) = &self.turn_review {
            review.note_change(None);
        }
    }

    /// Lexical paths and their resolved aliases: a queued operation must not be
    /// redirected by a link changed while it waited.
    fn claim_keys(root: &Path, rels: &[&str]) -> WsResult<Vec<PathBuf>> {
        let mut keys = Vec::new();
        for rel in rels {
            let path = project_entry_path(root, rel)?;
            keys.push(canonical_through_existing(&path)?);
            keys.push(path);
        }
        Ok(keys)
    }

    /// The folder and name an editor call works on. With an `accessToken` (a paired device's one-file grant, which reads the
    /// file and never saves it) `root` and `rel` are Node's `projectPath` and `relPath`, redeemed to the granted file
    /// (`remoteFileTarget`); without one, a root by the connection's origin and `rel`.
    async fn file_target(&self, req: &CoreRequest, params: &Value) -> WsResult<(PathBuf, String)> {
        if let Some(token) = params.get("accessToken") {
            let token = token.as_str().ok_or_else(|| WsError::invalid("accessToken is invalid."))?;
            // A window's own call redeems the desktop's persisted grant; a paired device's token is the phone table's.
            if req.ctx.origin != mixdog_protocol::Origin::Relay
                && let Some(desktop) = self.desktop_grants.get()
            {
                let granted = desktop.redeem(token, s(params, "root")?, s(params, "rel")?).await?;
                return Ok((granted.root, granted.rel));
            }
            let (grants, credential, connection) = self.phone_grants_for(req)?;
            if req.method.as_str() == "projectFs/writeText" {
                return Err(WsError::denied("A paired device's one-file permission does not save the file."));
            }
            let granted = grants.redeem(&credential, connection, token, s(params, "root")?, s(params, "rel")?).await?;
            return Ok((granted.root, granted.rel));
        }
        let (root, rel) = (self.root(req.ctx.origin, params).await?, s(params, "rel")?.to_owned());
        self.hide_from_device(req, vec![root.join(&rel)]).await?;
        Ok((root, rel))
    }

    /// A preview reuses the original permission, not merely the path it resolved to: the paired device's (its credential's), not the
    /// connection's that asked, so the lease streams on after the phone reconnects and ends with the device's grant or pairing. The
    /// answer names that permission (the one-file grant by its key, or the project) with the check that asks it again.
    fn preview_authority(&self, req: &CoreRequest, root: &Path, rel: &str, device: &str) -> (String, crate::media_lease::Authorize) {
        let service = self.me.get().cloned().expect("workspace owns a weak self reference");
        let given = req.params.clone();
        let grant = match given.get("accessToken") {
            Some(token) => format!("grant:{}", crate::grants::key_of(token.as_str().unwrap_or_default())),
            None => "project".to_owned(),
        };
        let expected = (root.to_path_buf(), rel.to_owned());
        let device = device.to_owned();
        let authorize: crate::media_lease::Authorize = Arc::new(move || {
            let (service, given, expected, device) = (service.clone(), given.clone(), expected.clone(), device.clone());
            Box::pin(async move {
                let Some(service) = service.upgrade() else { return false };
                if let Some(token) = given.get("accessToken") {
                    let Some(grants) = service.phone_grants.get() else { return false };
                    let (Some(token), Ok(root), Ok(rel)) = (token.as_str(), s(&given, "root"), s(&given, "rel")) else { return false };
                    return grants.store.redeem_for_device(&device, token, root, rel).await.is_ok_and(|granted| (granted.root, granted.rel) == expected);
                }
                service.root(mixdog_protocol::Origin::Relay, &given).await.is_ok_and(|root| root == expected.0)
            })
        });
        (grant, authorize)
    }

    /// A paired phone's file named by its path: a file this device holds a live one-file grant for, or an entry of a registered
    /// project confined to it. The refusals are `PROJECT_UNAVAILABLE` "Project is not available." for a folder that is no project
    /// and "Path is outside the project." (no code) for an entry beyond it. The answer is the file as admitted, and the caller
    /// acts on it in place of what the phone sent.
    pub async fn relay_file(&self, req: &CoreRequest, root: &str, rel: &str) -> Result<RelayTarget, CoreError> {
        self.relay_target(req, root, rel).await.map_err(|error| self.map_error(req, error))
    }

    /// A paired phone's range read of a visualize pane's file (`visualize_pane::range`): the tab's own panes decide what is
    /// servable, so no project registration or grant is asked.
    pub async fn visualize_pane_range(
        &self,
        req: &CoreRequest,
        scope: crate::visualize_pane::PaneScope,
        rel: String,
        offset: u64,
        length: u64,
    ) -> Result<Value, CoreError> {
        let length =
            if (1..=crate::preview::RANGE_MAX).contains(&length) { length } else { return Err(self.map_error(req, WsError::invalid("length is invalid."))) };
        run_fallible(self.lanes.interactive, &req.ctx.cancel, move || crate::visualize_pane::range(&scope, &rel, offset, length))
            .await
            .map_err(|error| self.map_error(req, error))
    }

    /// A paired phone's read of an HTML pane with its page (`visualize_pane::page`).
    pub async fn visualize_pane_page(
        &self,
        req: &CoreRequest,
        scope: crate::visualize_pane::PaneScope,
        index: usize,
        ask: crate::visualize_pane::PageAsk,
    ) -> Result<Value, CoreError> {
        self.page_turns.run(&req.ctx.cancel, ask, move |ask| crate::visualize_pane::page(&scope, index, ask)).await.map_err(|error| self.map_error(req, error))
    }

    /// A paired phone's read of many of a page's files at once (`visualize_pane::assets`).
    pub async fn visualize_pane_assets(
        &self,
        req: &CoreRequest,
        scope: crate::visualize_pane::PaneScope,
        asks: Vec<crate::visualize_pane::AssetAsk>,
        room: u64,
    ) -> Result<Value, CoreError> {
        run_fallible(self.lanes.interactive, &req.ctx.cancel, move || Ok(crate::visualize_pane::assets(&scope, &asks, room)))
            .await
            .map_err(|error| self.map_error(req, error))
    }

    /// A private copy of an admitted file's bytes, made through its authorized handle (`visualize_pane::private_copy`).
    pub async fn relay_private_copy(&self, req: &CoreRequest, root: String, rel: String) -> Result<crate::visualize_pane::PrivateCopy, CoreError> {
        run_fallible(self.lanes.interactive, &req.ctx.cancel, move || crate::visualize_pane::private_copy(Path::new(&root), &rel))
            .await
            .map_err(|error| self.map_error(req, error))
    }

    /// A paired phone's metadata read of pane `index` (`visualize_pane::file`). An image, audio or video pane also gets a lease the
    /// relay media lane streams by range (Node's `authorizedMediaFile`), as a project file's preview does; a phone without the lane
    /// reads ranges. The lease is that pane's own (`shown.pane`) and opens, reads and delivers only while `shown` holds (that pane
    /// still shows that file): nothing of the file reaches the phone by it once the pane stopped showing it, as a range read is
    /// refused once the tab closed.
    pub async fn visualize_pane_file(
        &self,
        req: &CoreRequest,
        scope: crate::visualize_pane::PaneScope,
        index: usize,
        shown: crate::media_lease::PaneHold,
    ) -> Result<Value, CoreError> {
        let lease = (req.ctx.origin == mixdog_protocol::Origin::Relay)
            .then(|| self.phone_grants_for(req).ok().map(|(_, device, _)| (self.project_leases.clone(), device)))
            .flatten();
        run_fallible(self.lanes.interactive, &req.ctx.cancel, move || {
            let mut answer = crate::visualize_pane::file(&scope, index)?;
            if let Some((leases, device)) = lease
                && matches!(answer["kind"].as_str(), Some("image" | "audio" | "video"))
                && let Some(pane) = scope.panes.get(index)
            {
                let root = crate::pathguard::canonical(&pane.root)?;
                let (rel, mime) = (answer["rel"].as_str().unwrap_or_default().to_owned(), answer["mime"].as_str().unwrap_or_default().to_owned());
                answer["mediaAssetId"] = Value::String(leases.mint_held(&root, &rel, &mime, &device, shown)?);
            }
            Ok(answer)
        })
        .await
        .map_err(|error| self.map_error(req, error))
    }

    async fn relay_target(&self, req: &CoreRequest, root: &str, rel: &str) -> WsResult<RelayTarget> {
        if let (Some(grants), mixdog_core_api::call::Caller::Connection(id)) = (self.phone_grants.get(), &req.ctx.caller)
            && let Some(credential) = (grants.credential_of)(*id).filter(|credential| !credential.is_empty())
            && let Ok(base) = std::path::absolute(root)
        {
            let file = crate::pathguard::lexical(&base.join(rel));
            if grants.store.holds(&credential, id.0, &file).await? {
                // `located(root, rel, true)`: the granted file is re-resolved in its own folder on every call, so a name
                // swapped for a link out of that folder is refused.
                let folder = file.parent().map(Path::to_path_buf).unwrap_or_default();
                let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                let absolute = project_entry_path(&folder, &name).map_err(beyond_plain)?;
                return Ok(RelayTarget { root: folder, rel: name, absolute });
            }
        }
        let project = self.catalog.resolve(root).await?;
        let absolute = project_entry_path(&project, rel).map_err(beyond_plain)?;
        self.hide_from_device(req, vec![absolute.clone()]).await?;
        Ok(RelayTarget { root: project, rel: rel.to_owned(), absolute })
    }

    async fn relay_backup(&self, req: &CoreRequest, source: String) -> WsResult<String> {
        if req.ctx.origin != mixdog_protocol::Origin::Relay {
            return Ok(source);
        }
        let projects: Vec<String> = self.catalog.list().await?.into_iter().map(|row| row.path).collect();
        let file = Path::new(&source);
        let (root, rel) = match crate::grants::owning_project(&projects, file) {
            Some((project, rel)) => (project.to_owned(), rel),
            None => (
                file.parent().map(|parent| parent.to_string_lossy().into_owned()).unwrap_or_default(),
                file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
            ),
        };
        Ok(self.relay_target(req, &root, &rel).await?.absolute.to_string_lossy().into_owned())
    }

    fn owner(req: &CoreRequest) -> Owner {
        match &req.ctx.caller {
            mixdog_core_api::call::Caller::Connection(id) => Owner::connection(id.0),
            mixdog_core_api::call::Caller::Internal(name) => Owner::internal(name),
        }
    }

    async fn dispatch(self: &Arc<Self>, req: &CoreRequest, op: Option<OpRecord>) -> WsResult<Reply> {
        let params = &req.params;
        match req.method.as_str() {
            "project/list" => self.handle_project_list().await,
            "project/read" => self.handle_project_read(req).await,
            "project/create" => self.handle_project_create(req, op).await,
            "project/touch" => self.handle_project_touch(req, op).await,
            "project/update" => self.handle_project_update(req, op).await,
            "project/delete" => self.handle_project_delete(req, op).await,
            "project/ensureDirectory" => self.handle_project_ensure_directory(req).await,
            "project/directory" => self.handle_project_directory(req).await,
            "projectFs/grant/describe" => self.handle_project_fs_grant_describe(req).await,
            "projectFs/grant/redeem" => self.handle_project_fs_grant_redeem(req).await,
            "projectFs/localPage/revokeOwner" => self.handle_project_fs_local_page_revoke_owner(req).await,
            "projectFs/localPage/origin" => self.handle_project_fs_local_page_origin().await,
            "projectFs/localPage/assetType" => self.handle_project_fs_local_page_asset_type(req).await,
            "projectFs/localPage/virtual" => self.handle_project_fs_local_page_virtual(req).await,
            "project/recoveryDirectory" => self.handle_project_recovery_directory(req).await,
            "projectFs/listDir" => self.handle_project_fs_list_dir(req).await,
            "projectFs/readText" => self.handle_project_fs_read_text(req).await,
            "projectFs/stat" => self.handle_project_fs_stat(req).await,
            "projectFs/entryPath" => self.handle_project_fs_entry_path(req).await,
            "projectFs/browseDirs" => self.handle_project_fs_browse_dirs(req).await,
            "projectFs/previewFile" => self.handle_project_fs_preview_file(req).await,
            "projectFs/previewRange" => self.handle_project_fs_preview_range(req).await,
            "projectFs/readLocal" => self.handle_project_fs_read_local(req).await,
            "projectFs/statLocal" => self.handle_project_fs_stat_local(req).await,
            "projectFs/writeText" => self.handle_project_fs_write_text(req).await,
            "projectFs/writeTextBatch" => self.handle_project_fs_write_text_batch(req).await,
            "projectFs/create" => self.handle_project_fs_create(req).await,
            "projectFs/rename" => self.handle_project_fs_rename(req).await,
            "projectFs/move" | "projectFs/copy" => self.handle_project_fs_move_or_copy(req).await,
            "projectFs/trash" => self.handle_project_fs_trash(req).await,
            "projectFs/searchText" => self.handle_project_fs_search_text(req).await,
            "projectFs/replaceText" => self.handle_project_fs_replace_text(req).await,
            "projectFs/recovery" => self.handle_project_fs_recovery(req).await,
            "fs/watch" => self.handle_fs_watch(req).await,
            "fs/unwatch" => self.handle_fs_unwatch(req).await,
            "search/start" => self.handle_search_start(req).await,
            "search/update" => self.handle_search_update(req).await,
            "search/stop" => self.handle_search_stop(req).await,
            "transfer/beginRead" => self.handle_transfer_begin_read(req).await,
            "transfer/beginZip" => self.handle_transfer_begin_zip(req).await,
            "transfer/readRange" => self.handle_transfer_read_range(req).await,
            "transfer/authorizeRead" => self.handle_transfer_authorize_read(req).await,
            "transfer/redeemGrant" => self.handle_transfer_redeem_grant(req).await,
            "transfer/finishRead" => self.handle_transfer_finish_read(req).await,
            "transfer/endRead" => self.handle_transfer_end_read(req).await,
            "transfer/beginWrite" if params.get("scope").is_some() => self.handle_transfer_begin_write_staged(req).await,
            "transfer/beginWrite" => self.handle_transfer_begin_write(req).await,
            "transfer/writeChunk" => self.handle_transfer_write_chunk(req).await,
            "transfer/commit" => self.handle_transfer_commit(req).await,
            "transfer/abort" => self.handle_transfer_abort(req).await,
            "transfer/serverDownload/begin" => self.handle_transfer_server_download_begin(req).await,
            "transfer/serverDownload/step" => self.handle_transfer_server_download_step(req).await,
            "transfer/serverDownload/finish" => self.handle_transfer_server_download_finish(req).await,
            "transfer/serverDownload/abort" => self.handle_transfer_server_download_abort(req).await,
            "transfer/serverDownload/check" => self.handle_transfer_server_download_check(req).await,
            "transfer/trash/info" => self.handle_transfer_trash_info(req).await,
            "transfer/grant/mint" => self.handle_transfer_grant_mint(req).await,
            "transfer/trash/entry" => self.handle_transfer_trash_entry(req).await,
            "projectFs/backup/read" => self.handle_project_fs_backup_read(req).await,
            "projectFs/backup/write" => self.handle_project_fs_backup_write(req).await,
            "projectFs/backup/delete" => self.handle_project_fs_backup_delete(req).await,
            "projectFs/workspaceFile/read" => self.handle_project_fs_workspace_file_read(req).await,
            "projectFs/workspaceFile/write" => self.handle_project_fs_workspace_file_write(req).await,
            "projectFs/readEditorSettings" => self.handle_project_fs_read_editor_settings(req).await,
            "project/taskWorkspace" => self.handle_project_task_workspace(req).await,
            "project/codeGraph" => self.handle_project_code_graph(req).await,
            "lsp/subscribe" => self.handle_lsp_subscribe(req).await,
            "lsp/unsubscribe" => self.handle_lsp_unsubscribe().await,
            "lsp/document" => self.handle_lsp_document(req).await,
            "lsp/request" => self.handle_lsp_request(req).await,
            _ => Err(WsError::new(Reason::Unsupported, "This method is served by the desktop host.")),
        }
    }

    /// The files of a batch save, each marked where its content held a lone surrogate.
    fn batch_files(req: &CoreRequest, params: &Value) -> WsResult<Vec<BatchFile>> {
        params
            .get("files")
            .and_then(Value::as_array)
            .ok_or_else(|| WsError::invalid("files is invalid."))?
            .iter()
            .enumerate()
            .map(|(index, f)| {
                Ok(BatchFile {
                    rel_path: s(f, "relPath").or_else(|_| s(f, "rel"))?.to_owned(),
                    content: s(f, "content")?.to_owned(),
                    expected_content: s(f, "expectedContent")?.to_owned(),
                    content_lone: Self::held_lone(req, &format!("/files/{index}/content")),
                    expected_lone: Self::held_lone(req, &format!("/files/{index}/expectedContent")),
                })
            })
            .collect()
    }

    /// Whether the free-text param at `pointer` held an unpaired surrogate escape on the wire (now U+FFFD); the server refused
    /// every other place (mixdog-app-protocol `free_text`).
    fn held_lone(req: &CoreRequest, pointer: &str) -> bool {
        req.ctx.lone_surrogates.iter().any(|held| matches!(held, mixdog_js::LoneAt::Value(at) if at == pointer))
    }
}
fn replay_recorded(found: OpRow, req: &CoreRequest, digest: &PayloadDigest, audience: &PayloadDigest) -> Result<Reply, CoreError> {
    let id = req.op.clone().expect("op present");
    if found.state == OpRowState::Fenced {
        return Err(CoreError::OpFenced { op_id: id });
    }
    if found.method != req.method.as_str() || found.payload_digest != digest.as_str() {
        return Err(CoreError::OpIdConflict { op_id: id });
    }
    let StoredOpRecord::Settled { audience: Some(owner), state, .. } = op_record(found)? else {
        return Err(CoreError::OpIdConflict { op_id: id });
    };
    if owner != *audience {
        return Err(CoreError::OpIdConflict { op_id: id });
    }
    match state {
        OpState::Applied { result, .. } => Ok(Reply::Value(result.unwrap_or_else(|| json!({})))),
        OpState::Rejected { error } => Err(error),
        OpState::ExternalPending { effect, target } | OpState::ExternalUnknown { effect, target } => {
            Err(CoreError::ExternalOutcomeUnknown { op_id: id, effect, target })
        }
    }
}

impl WorkspaceService {
    async fn with_op(self: &Arc<Self>, req: &CoreRequest, scope: &'static str, op_id: String) -> Result<Reply, CoreError> {
        let method = req.method.as_str();
        let digest = PayloadDigest::of_params(&req.params);
        let audience = replay_audience(&req.ctx);
        let state_error = |_| CoreError::Internal { incident_id: "workspace-op-store".into() };
        if let Some(found) = self.state.op(scope, &op_id).await.map_err(state_error)? {
            return replay_recorded(found, req, &digest, &audience);
        }
        let now = crate::catalog::now_ms();
        let mut record = OpRecord {
            scope: scope.to_owned(),
            op_id: op_id.clone(),
            audience,
            row: OpRow {
                method: method.to_owned(),
                payload_digest: digest.as_str().to_owned(),
                state: OpRowState::InProgress,
                outcome: None,
                created_at: now,
                completed_at: None,
            },
        };
        let own = commits_op_itself(method);
        if !own {
            let pending = OpState::ExternalPending { effect: method.into(), target: "".into() };
            set_op_row_outcome(&mut record.row, Some(&record.audience), &pending, now);
            let begin = record.clone();
            self.state.write(move |tx| tx.put_op(&begin.scope, &begin.op_id, &begin.row)).await.map_err(state_error)?;
        }
        let result = self.dispatch(req, own.then(|| record.clone())).await;
        if !(own && result.is_ok()) {
            let settled = match &result {
                Ok(Reply::Value(value)) => OpState::Applied { seq: None, result: Some(value.clone()) },
                Ok(Reply::Subscribe(_)) => OpState::Applied { seq: None, result: Some(json!({})) },
                Err(error) => OpState::Rejected {
                    error: CoreError::DomainError { domain: "workspace".into(), code: Some(error.reason.code().into()), message: None, detail: None },
                },
            };
            set_op_row_outcome(&mut record.row, Some(&record.audience), &settled, crate::catalog::now_ms());
            self.state.write(move |tx| tx.put_op(&record.scope, &record.op_id, &record.row)).await.map_err(state_error)?;
        }
        result.map_err(|e| self.map_error(req, e))
    }
}
