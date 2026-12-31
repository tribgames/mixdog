//! The conversation transcript the memory watcher tails: `<home>/projects/<slug>/<id>.jsonl`, one
//! JSON line per user prompt and assistant text (Node's `createTranscriptWriter`,
//! `runtime/shared/transcript-writer.mjs`, created per session and cwd by
//! `session-runtime/session-transcript.mjs`, appended by `session-runtime/turn/turn-run/transcript.mjs`).
//!
//! The memory service's transcript watcher (`mixdog_services::memory::transcript`) ingests these
//! lines with a read position it persists per file, so a turn written here reaches memory once,
//! also across a restart between the write and the ingest.
//!
//! A session's sensitive values are redacted in every line (`node-fix-memory-sensitive.patch`:
//! 1.4.5 wrote them in plain text). The appends of one session run in call order on one task,
//! each file operation a durability-lane job; a failure is logged and never fails the turn.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_core_api::ids::ItemId;
use mixdog_protocol::message_class::user_text::Blobs;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use mixdog_rt::LaneToken;
use mixdog_services::memory::ingest_shape::ITEM_ID;
use mixdog_services::memory::ingest_shape::all_text_content;
use mixdog_services::memory::ingest_shape::conversation_row;
use mixdog_services::memory::ingest_shape::row_time_ms;
use mixdog_services::memory::ingest_shape::without_runtime_context;
use mixdog_services::memory::sensitive::SensitiveStore;
use mixdog_store::blobs::BlobStore;
use mixdog_store::blobs::LaneBlobs;
use mixdog_store::schema::record::Header;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::sync::watch;

use super::Clock;

/// `TRANSCRIPT_ROTATE_BYTES`: past this size the file becomes `<path>.1`.
const ROTATE_BYTES: u64 = 10 * 1024 * 1024;
/// `ROTATE_CHECK_BYTE_STRIDE`: appended bytes between two size checks.
const ROTATE_STRIDE: u64 = 64 * 1024;
/// `MAX_TRACKED_SESSIONS`: the writers kept, oldest dropped first.
const MAX_WRITERS: usize = 4096;

/// A stored pasted text past this size is not read into a line.
const PASTED_MAX_BYTES: u64 = 1024 * 1024;

/// What the writers and the purge and redaction entry points share.
struct Shared {
    projects: PathBuf,
    lane: DurabilityIo,
    sensitive: Arc<SensitiveStore>,
    /// The memory watcher's ingest, when memory runs: a rewrite goes through it so the watcher's
    /// read position stays on the same line.
    ingest: std::sync::OnceLock<Arc<dyn super::purge::ConversationMemory>>,
    /// The attachment store: a message that is one pasted text holds its words there.
    blobs: std::sync::OnceLock<BlobStore>,
    /// Deleted sessions (`purgedSessions`): their writers write nothing more, ids are never reused.
    purged: Mutex<Vec<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Shared {
    fn is_purged(&self, session: &str) -> bool {
        lock(&self.purged).iter().any(|id| id == session)
    }

    /// Every transcript of `session` rewritten with its sensitive values replaced, line for line.
    async fn redact_files(&self, session: &str, files: &[PathBuf]) {
        for path in rotations(files) {
            let (sensitive, id) = (self.sensitive.clone(), session.to_owned());
            let rewrite: mixdog_services::memory::transcript::LineRewrite = Box::new(move |text| redact_lines(&sensitive, &id, &text));
            let rewritten = match self.ingest.get() {
                Some(ingest) => ingest.rewrite_transcript(&path, rewrite).await,
                None => mixdog_services::memory::transcript::rewrite_lines_file(self.lane, &path, rewrite).await.map(|done| done.is_some()),
            };
            if let Err(error) = rewritten {
                tracing::warn!(?error, path = %path.display(), "transcript-writer: a marked value could not be redacted in the transcript");
            }
        }
    }
}

/// Each transcript with its rotated `.1`.
fn rotations(files: &[PathBuf]) -> Vec<PathBuf> {
    files.iter().flat_map(|path| [path.clone(), rotated(path)]).collect()
}

/// `<path>.1`, where a transcript at the size limit goes.
fn rotated(path: &Path) -> PathBuf {
    let mut rotated = path.as_os_str().to_owned();
    rotated.push(".1");
    PathBuf::from(rotated)
}

/// `more` added to `paths`, each path once.
fn add_new(paths: &mut Vec<PathBuf>, more: impl IntoIterator<Item = PathBuf>) {
    for path in more {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
}

/// The header field naming every folder (cwd) a session's transcripts were written under: the delete and a redaction find the files from it.
pub const TRANSCRIPT_CWDS: &str = "transcriptCwds";

fn recorded_cwds(header: &Header) -> Vec<String> {
    header.get(TRANSCRIPT_CWDS).and_then(Value::as_array).map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

/// The lines of a transcript with the session's sensitive values replaced in each line's
/// `message` (what the writer would write for it now); every other line, and every byte between
/// lines, as it was.
fn redact_lines(sensitive: &SensitiveStore, session: &str, text: &str) -> String {
    text.split('\n')
        .map(|line| {
            let Ok(Value::Object(mut entry)) = serde_json::from_str::<Value>(line) else { return line.to_owned() };
            let Some(message) = entry.get("message") else { return line.to_owned() };
            let redacted = sensitive.redact_message(session, message);
            if &redacted == message {
                return line.to_owned();
            }
            entry.insert("message".into(), redacted);
            mixdog_js::json_stringify(&Value::Object(entry))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Rows of a conversation a queued backfill holds, counted while they live (a test's measure of what the queue holds).
struct Rows {
    rows: Vec<Value>,
    /// The rows' items, as far as they are known.
    ids: Vec<ItemId>,
    #[cfg(test)]
    held: Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
impl Drop for Rows {
    fn drop(&mut self) {
        self.held.fetch_sub(self.rows.len(), Ordering::SeqCst);
    }
}

/// The conversation a backfill seeds from, as stretches of rows: a turn prepared while the backfill of an earlier turn is still
/// queued shares the stretches the two conversations have in common, so the queue holds one copy of them.
struct History {
    stretches: Vec<Arc<Rows>>,
    len: usize,
}

impl History {
    fn rows(&self) -> impl Iterator<Item = &Value> {
        self.stretches.iter().flat_map(|stretch| stretch.rows.iter())
    }

    fn named_rows(&self) -> impl Iterator<Item = (&Value, Option<&str>)> {
        self.stretches.iter().flat_map(|stretch| stretch.rows.iter().enumerate().map(|(at, row)| (row, stretch.ids.get(at).map(ItemId::as_str))))
    }
}

/// What a session's writer task does next, in order.
enum Op {
    /// `ensureSessionTranscriptWriter`'s backfill and empty-file creation over the conversation so far.
    Ensure(Arc<History>),
    /// The line of a stored user or assistant row.
    Row(Value),
    /// The rows of them the transcript has no line of are appended.
    Resume(Vec<Value>),
    /// A value was marked: the session's transcripts are rewritten redacted, after every line
    /// queued before (each later line is redacted as it is written).
    Redact(Option<oneshot::Sender<()>>),
    Flushed(oneshot::Sender<()>),
}

/// The writer of one session and cwd (`createTranscriptWriter`).
struct Writer {
    path: PathBuf,
    /// Every transcript of the session the record names, this writer's own included.
    files: Vec<PathBuf>,
    session: String,
    cwd: String,
    memory_eligible: bool,
    clock: Arc<dyn Clock>,
    sensitive: Arc<SensitiveStore>,
    shared: Arc<Shared>,
    /// `createRotationTracker`'s state.
    size_checked: bool,
    last_known: u64,
    since_check: u64,
}

/// A turn's appends to its session's transcript.
#[derive(Clone)]
pub struct TurnTranscript(mpsc::UnboundedSender<Op>);

impl TurnTranscript {
    /// The line of a stored row that names its item.
    pub fn row(&self, row: Value) {
        let _ = self.0.send(Op::Row(row));
    }

    /// Resolves once every append sent before it is on disk (or failed).
    pub async fn flushed(&self) {
        let (tx, rx) = oneshot::channel();
        if self.0.send(Op::Flushed(tx)).is_ok() {
            let _ = rx.await;
        }
    }
}

struct Draining {
    id: u64,
    files: Vec<PathBuf>,
    tx: mpsc::WeakUnboundedSender<Op>,
    done: watch::Receiver<bool>,
}

struct WriterDone {
    id: u64,
    session: String,
    draining: Arc<Mutex<HashMap<String, Vec<Draining>>>>,
    done: watch::Sender<bool>,
}

impl Drop for WriterDone {
    fn drop(&mut self) {
        let mut map = lock(&self.draining);
        let _ = self.done.send(true);
        if let Some(entries) = map.get_mut(&self.session) {
            entries.retain(|entry| entry.id != self.id);
            if entries.is_empty() {
                map.remove(&self.session);
            }
        }
    }
}

impl Writer {
    fn spawn(
        self,
        lane: DurabilityIo,
        id: u64,
        draining: Arc<Mutex<HashMap<String, Vec<Draining>>>>,
        prev: Vec<watch::Receiver<bool>>,
    ) -> (mpsc::UnboundedSender<Op>, watch::Receiver<bool>) {
        let (tx, mut rx) = mpsc::unbounded_channel::<Op>();
        let (done_tx, done_rx) = watch::channel(false);
        let (session, shared, files) = (self.session.clone(), self.shared.clone(), self.files.clone());
        drop(mixdog_rt::spawn("session-transcript", mixdog_rt::TaskClass::Work, async move {
            let _done = WriterDone { id, session: session.clone(), draining, done: done_tx };
            for mut prior in prev {
                let _ = prior.wait_for(|finished| *finished).await;
            }
            let mut writer = Some(self);
            while let Some(op) = rx.recv().await {
                let op = match op {
                    Op::Flushed(done) => {
                        let _ = done.send(());
                        continue;
                    }
                    Op::Redact(done) => {
                        if !shared.is_purged(&session) {
                            shared.redact_files(&session, &files).await;
                        }
                        if let Some(done) = done {
                            let _ = done.send(());
                        }
                        continue;
                    }
                    // A deleted session's queued lines are discarded (`discardBuffered`), and it
                    // writes nothing more (`isSessionTranscriptPurged`).
                    _ if shared.is_purged(&session) => continue,
                    op => op,
                };
                let Some(mut current) = writer.take() else { break };
                let job = lane.submit(&mixdog_rt::CancellationToken::new(), move |lane| {
                    current.apply(lane, op);
                    current
                });
                match job {
                    Ok(handle) => match handle.await {
                        Ok(back) => writer = Some(back),
                        Err(error) => {
                            tracing::warn!(?error, "transcript-writer: a write did not run");
                            break;
                        }
                    },
                    Err(error) => {
                        tracing::warn!(?error, "transcript-writer: a write was refused");
                        break;
                    }
                }
            }
        }));
        (tx, done_rx)
    }

    fn apply(&mut self, lane: &InLane<DurabilityIo>, op: Op) {
        match op {
            Op::Ensure(history) => {
                self.backfill(lane, &history);
                self.ensure_file(lane);
            }
            Op::Row(row) => {
                if let Some(entry) = self.row_entry(lane, &row, Some(self.clock.now_ms())) {
                    self.append_entry(lane, entry);
                }
            }
            Op::Resume(rows) => self.resume(lane, &rows),
            Op::Redact(_) | Op::Flushed(_) => {}
        }
    }

    fn redact(&self, text: &str) -> String {
        match self.sensitive.redact_content(&self.session, &Value::String(text.to_owned())) {
            Value::String(text) => text,
            _ => text.to_owned(),
        }
    }

    fn ensure_dir(&self, lane: &InLane<DurabilityIo>) {
        if let Some(dir) = self.path.parent()
            && let Err(error) = mixdog_statefile::create_dir_all(lane, dir)
        {
            tracing::warn!(?error, "transcript-writer: the project folder could not be made");
        }
    }

    /// `ensureTranscriptFile`: an empty file the watchers can attach to, never truncating one.
    fn ensure_file(&self, lane: &InLane<DurabilityIo>) {
        self.ensure_dir(lane);
        match mixdog_statefile::create_new(lane, &self.path, mixdog_statefile::Access::Inherit, 0o600) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => tracing::warn!(?error, "transcript-writer: the transcript could not be made"),
        }
    }

    /// `ensureConversationBackfill`: an empty or missing file is seeded once with the
    /// conversation's user and assistant texts; a file with content is never rewritten.
    fn backfill(&mut self, lane: &InLane<DurabilityIo>, history: &History) {
        self.ensure_dir(lane);
        if mixdog_statefile::metadata(lane, &self.path).is_ok_and(|meta| meta.len() > 0) {
            return;
        }
        let lines: Vec<String> = history
            .named_rows()
            .filter(|(message, _)| mixdog_protocol::message_class::meta_source(message) != Some("hook"))
            .filter_map(|(message, id)| {
                let mut entry = self.row_entry(lane, message, None)?;
                if let Some(id) = id {
                    entry.insert(ITEM_ID.into(), json!(id));
                }
                Some(mixdog_js::json_stringify(&Value::Object(entry)))
            })
            .collect();
        if lines.is_empty() {
            return;
        }
        let payload = format!("{}\n", lines.join("\n"));
        let opts = mixdog_statefile::Opts::default();
        match mixdog_statefile::write_file(lane, &self.path, payload.as_bytes(), &opts) {
            Ok(_) => {
                self.size_checked = true;
                self.last_known = payload.len() as u64;
                self.since_check = 0;
            }
            Err(error) => tracing::warn!(?error, "transcript-writer: the backfill could not be written"),
        }
    }

    /// A line: the redacted text, stamped `at`.
    fn entry(&self, kind: &str, text: &str, at: Option<i64>) -> Option<Map<String, Value>> {
        let value = self.redact(text);
        if mixdog_js::js_trim(&value).is_empty() {
            return None;
        }
        let mut entry = Map::new();
        entry.insert("type".into(), json!(kind));
        entry.insert("sessionId".into(), json!(self.session));
        entry.insert("message".into(), json!({ "content": [{ "type": "text", "text": value }] }));
        entry.insert("cwd".into(), json!(self.cwd));
        if let Some(at) = at {
            entry.insert("timestamp".into(), json!(mixdog_agent::agent_tool::stamp::iso_from_ms(at)));
        }
        if !self.memory_eligible {
            entry.insert("memoryEligible".into(), json!(false));
        }
        Some(entry)
    }

    /// A stored row's line, shaped as the session's own ingest shapes the row ([`conversation_row`]) and marked with who
    /// wrote it; `fallback` stamps a row that records no time.
    fn row_entry(&self, lane: &InLane<DurabilityIo>, row: &Value, fallback: Option<i64>) -> Option<Map<String, Value>> {
        // The reminders go first: around a paste they are the only text, which would hide it.
        let shaped = conversation_row(&self.with_pasted_text(lane, &without_runtime_context(row)))?;
        let mut entry = self.entry(shaped["role"].as_str()?, shaped["content"].as_str()?, row_time_ms(&shaped).or(fallback))?;
        if shaped.pointer("/meta/transcript/typed") == Some(&Value::Bool(true)) {
            entry.insert("typed".into(), json!(true));
        }
        for (key, at) in [("source", "/meta/source"), ("messageId", "/meta/transcript/messageId"), (ITEM_ID, "/itemId")] {
            if let Some(value) = shaped.pointer(at) {
                entry.insert(key.into(), value.clone());
            }
        }
        Some(entry)
    }

    /// `row` with the pasted text that is all it says read from the store: its parts name the text and hold none.
    fn with_pasted_text<'a>(&self, lane: &InLane<DurabilityIo>, row: &'a Value) -> Cow<'a, Value> {
        let Some(blobs) = self.shared.blobs.get() else { return Cow::Borrowed(row) };
        let Some(parts) = row.get("content").and_then(Value::as_array) else { return Cow::Borrowed(row) };
        if !mixdog_js::js_trim(&all_text_content(row.get("content"))).is_empty() {
            return Cow::Borrowed(row);
        }
        let stored = LaneBlobs { blobs, lane };
        let pasted: Vec<String> = parts
            .iter()
            .filter(|part| part["type"] == "text" && part["textKind"] != "file")
            .filter_map(|part| stored.text_within(part["attachmentRef"].as_str()?, PASTED_MAX_BYTES).ok().flatten())
            .collect();
        if pasted.is_empty() {
            return Cow::Borrowed(row);
        }
        let mut row = row.clone();
        row["content"] = Value::String(pasted.join("\n"));
        Cow::Owned(row)
    }

    /// A crash between a stored row and its line leaves the row without one: each row of `rows` that no line names is
    /// appended. A reply, and a message without an id of its own, is also matched by its text among the lines that name none
    /// (1.5.10 names a message only).
    fn resume(&mut self, lane: &InLane<DurabilityIo>, rows: &[Value]) {
        let mut named = Vec::new();
        let mut unnamed = Vec::new();
        for path in rotations(std::slice::from_ref(&self.path)) {
            let Ok(size) = mixdog_statefile::metadata(lane, &path).map(|meta| meta.len()) else { continue };
            let Ok(bytes) = mixdog_statefile::read_range(lane, &path, 0, size as usize) else {
                tracing::warn!(path = %path.display(), "transcript-writer: the transcript could not be read, nothing is added to it");
                return;
            };
            for line in String::from_utf8_lossy(&bytes).lines() {
                let Ok(mut line) = serde_json::from_str::<Value>(line) else { continue };
                let ids: Vec<String> = ["messageId", ITEM_ID].iter().filter_map(|key| line.get(*key)?.as_str()).map(str::to_owned).collect();
                if ids.is_empty() {
                    unnamed.push((line["type"].take(), line["message"]["content"][0]["text"].take()));
                }
                named.extend(ids);
            }
        }
        for row in rows {
            let Some(entry) = self.row_entry(lane, row, Some(self.clock.now_ms())) else { continue };
            let id = |key: &str| entry.get(key).and_then(Value::as_str);
            let by_text = entry["type"] == "assistant" || id("messageId").is_none();
            let held = ["messageId", ITEM_ID].iter().filter_map(|key| id(key)).any(|id| named.iter().any(|named| named == id))
                || by_text && unnamed.iter().any(|(kind, text)| *kind == entry["type"] && *text == entry["message"]["content"][0]["text"]);
            if !held {
                self.append_entry(lane, entry);
            }
        }
    }

    fn append_entry(&mut self, lane: &InLane<DurabilityIo>, entry: Map<String, Value>) {
        self.ensure_dir(lane);
        self.rotate_if_needed(lane);
        let line = format!("{}\n", mixdog_js::json_stringify(&Value::Object(entry)));
        match mixdog_statefile::append_file(lane, &self.path, line.as_bytes()) {
            Ok(()) => self.since_check += line.len() as u64,
            Err(error) => tracing::warn!(?error, "transcript-writer: a line could not be appended"),
        }
    }

    /// `rotateIfNeeded`: the size is checked when unknown, after a stride of appends, or when the
    /// known size could have reached the limit; a file at the limit becomes `<path>.1`.
    fn rotate_if_needed(&mut self, lane: &InLane<DurabilityIo>) {
        if self.size_checked && self.since_check < ROTATE_STRIDE && self.last_known + self.since_check < ROTATE_BYTES {
            return;
        }
        let size = mixdog_statefile::metadata(lane, &self.path).map(|meta| meta.len()).unwrap_or(0);
        self.size_checked = true;
        self.last_known = size;
        self.since_check = 0;
        if size < ROTATE_BYTES {
            return;
        }
        match mixdog_statefile::rename_with_retry(lane, &self.path, &rotated(&self.path)) {
            Ok(()) => self.last_known = 0,
            Err(error) => tracing::warn!(?error, "transcript-writer: the transcript could not be rotated"),
        }
    }
}

/// The transcripts of the process's sessions.
pub struct TranscriptFiles {
    lane: DurabilityIo,
    clock: Arc<dyn Clock>,
    shared: Arc<Shared>,
    next_id: AtomicU64,
    /// Each session's writer, the session+cwd it was made for and its mark subscription, oldest first.
    writers: Mutex<Vec<WriterEntry>>,
    /// Retired or superseded writers still draining queued ops; each task removes its own entry on exit.
    draining: Arc<Mutex<HashMap<String, Vec<Draining>>>>,
    /// The conversation rows the queued backfills hold.
    #[cfg(test)]
    history_held: Arc<std::sync::atomic::AtomicUsize>,
}
struct WriterEntry {
    id: u64,
    session: String,
    made_for: String,
    files: Vec<PathBuf>,
    tx: mpsc::UnboundedSender<Op>,
    done: watch::Receiver<bool>,
    _marks: mixdog_services::memory::sensitive::Subscription,
    /// The conversation of the last backfill queued, while the writer has not applied it yet.
    queued: Arc<Mutex<std::sync::Weak<History>>>,
}
impl TranscriptFiles {
    /// The transcripts under `mixdog_home`'s `projects`.
    pub fn new(mixdog_home: &Path, lane: DurabilityIo, clock: Arc<dyn Clock>, sensitive: Arc<SensitiveStore>) -> Arc<Self> {
        let shared = Arc::new(Shared {
            projects: mixdog_home.join("projects"),
            lane,
            sensitive,
            ingest: std::sync::OnceLock::new(),
            blobs: std::sync::OnceLock::new(),
            purged: Mutex::default(),
        });
        Arc::new(Self {
            lane,
            clock,
            shared,
            next_id: AtomicU64::new(1),
            writers: Mutex::default(),
            draining: Arc::default(),
            #[cfg(test)]
            history_held: Arc::default(),
        })
    }

    fn rows(&self, rows: Vec<Value>, ids: Vec<ItemId>) -> Rows {
        #[cfg(test)]
        self.history_held.fetch_add(rows.len(), Ordering::SeqCst);
        Rows {
            rows,
            ids,
            #[cfg(test)]
            held: self.history_held.clone(),
        }
    }

    /// `prior` as a backfill's conversation, sharing the stretches it begins with when `queued`, a backfill still queued, holds them.
    fn history(&self, prior: &[Value], ids: &[ItemId], queued: Option<Arc<History>>) -> History {
        let shared = queued.filter(|queued| queued.len <= prior.len() && queued.rows().eq(&prior[..queued.len]));
        let (mut stretches, from) = shared.map_or((Vec::new(), 0), |shared| (shared.stretches.clone(), shared.len));
        if prior.len() > from {
            stretches.push(Arc::new(self.rows(prior[from..].to_vec(), ids.get(from..).unwrap_or_default().to_vec())));
        }
        History { stretches, len: prior.len() }
    }

    fn track_draining_locked(draining: &mut HashMap<String, Vec<Draining>>, entry: &WriterEntry) {
        if !*entry.done.borrow() {
            draining.entry(entry.session.clone()).or_default().push(Draining {
                id: entry.id,
                files: entry.files.clone(),
                tx: entry.tx.downgrade(),
                done: entry.done.clone(),
            });
        }
    }

    /// The memory watcher's ingest, through which a redaction rewrites a transcript.
    pub fn attach_ingest(&self, ingest: Arc<dyn super::purge::ConversationMemory>) {
        let _ = self.shared.ingest.set(ingest);
    }

    /// The store a pasted text's words are read from.
    pub fn attach_attachments(&self, blobs: BlobStore) {
        let _ = self.shared.blobs.set(blobs);
    }

    /// Every transcript of `thread` rewritten with the session's sensitive values replaced by the
    /// marker later lines get, each line kept in place. Ordered after every line already queued
    /// for the session's writer; a line queued later is redacted as it is written, so no append
    /// brings a marked value back. With the memory service attached the rewrite holds the file's
    /// ingest gate and moves the watcher's read position to the same line of the new file.
    /// Resolves once the files are rewritten. A marked value calls this by itself; a caller that
    /// must not acknowledge the mark before the files are clean awaits it.
    pub async fn redact_session(&self, thread: &str, cwds: &[String]) {
        let live = lock(&self.writers).iter().find(|entry| entry.session == thread && !entry.tx.is_closed()).map(|entry| entry.tx.clone());
        if let Some(tx) = live {
            let (done, rx) = oneshot::channel();
            if tx.send(Op::Redact(Some(done))).is_ok() && rx.await.is_ok() {
                return;
            }
        }
        let (mut wait, draining_files) = {
            let draining = lock(&self.draining);
            match draining.get(thread) {
                Some(entries) => {
                    let wait: Vec<watch::Receiver<bool>> = entries.iter().map(|d| d.done.clone()).collect();
                    let files: Vec<PathBuf> = entries.iter().flat_map(|d| d.files.iter().cloned()).collect();
                    (wait, files)
                }
                None => (Vec::new(), Vec::new()),
            }
        };
        for done in &mut wait {
            let _ = done.wait_for(|finished| *finished).await;
        }
        let mut files: Vec<PathBuf> =
            cwds.iter().filter(|cwd| !cwd.is_empty()).map(|cwd| self.transcript_path(thread, &super::user_cwd::node_resolve(cwd))).collect();
        add_new(&mut files, draining_files);
        self.shared.redact_files(thread, &files).await;
    }

    fn transcript_path(&self, thread: &str, cwd: &str) -> PathBuf {
        self.shared.projects.join(super::purge::project_slug(cwd)).join(format!("{thread}.jsonl"))
    }

    /// The `transcriptCwds` the session's record must hold before its writer opens: `None` when it names the cwd
    /// already, or the session writes no transcript.
    pub fn cwds_to_record(&self, header: &Header) -> Option<Vec<String>> {
        if super::session_options::memory_off(header) {
            return None;
        }
        let cwd = super::user_cwd::node_resolve(header.get("cwd").and_then(Value::as_str).filter(|cwd| !cwd.is_empty())?);
        let mut held = recorded_cwds(header);
        if held.contains(&cwd) {
            return None;
        }
        held.push(cwd);
        Some(held)
    }

    /// Retires an unloaded session's writer entry and awaits its draining task so its channel,
    /// file list and mark subscription leave memory once queued writes
    /// finish. Unlike [`Self::purge`], the session is not marked purged, so a later reload opens
    /// a fresh writer serialized after any still-draining writer.
    pub async fn retire(&self, thread: &str) {
        let (stopped, mut wait) = {
            let mut writers = lock(&self.writers);
            let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *writers).into_iter().partition(|entry| entry.session == thread);
            *writers = kept;
            let mut draining = lock(&self.draining);
            for entry in &gone {
                Self::track_draining_locked(&mut draining, entry);
            }
            let wait: Vec<watch::Receiver<bool>> = draining.get(thread).map(|entries| entries.iter().map(|d| d.done.clone()).collect()).unwrap_or_default();
            (gone, wait)
        };
        drop(stopped);
        for done in &mut wait {
            let _ = done.wait_for(|finished| *finished).await;
        }
    }

    /// `purgeSessionTranscripts`' writer half: `thread` is deleted, so its writers write nothing
    /// more (their queued lines are discarded, a later append is refused) and no writer is made
    /// for it again. Resolves once a write already running has ended; returns the paths the
    /// writers used, for the caller to remove.
    pub async fn purge(&self, thread: &str) -> Vec<PathBuf> {
        {
            let mut purged = lock(&self.shared.purged);
            purged.retain(|id| id != thread);
            purged.push(thread.to_owned());
            if purged.len() > MAX_WRITERS {
                purged.remove(0);
            }
        }
        let (stopped, draining_entries) = {
            let mut writers = lock(&self.writers);
            let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *writers).into_iter().partition(|entry| entry.session == thread);
            *writers = kept;
            let draining = lock(&self.draining);
            let draining_entries: Vec<(Vec<PathBuf>, mpsc::WeakUnboundedSender<Op>, watch::Receiver<bool>)> =
                draining.get(thread).map(|entries| entries.iter().map(|d| (d.files.clone(), d.tx.clone(), d.done.clone())).collect()).unwrap_or_default();
            (gone, draining_entries)
        };
        for entry in &stopped {
            let (done, rx) = oneshot::channel();
            if entry.tx.send(Op::Flushed(done)).is_ok() {
                let _ = rx.await;
            }
        }
        let mut paths: Vec<PathBuf> = Vec::new();
        for entry in stopped {
            add_new(&mut paths, entry.files);
        }
        for (files, weak_tx, mut done) in draining_entries {
            if let Some(tx) = weak_tx.upgrade() {
                let (flushed_tx, flushed_rx) = oneshot::channel();
                if tx.send(Op::Flushed(flushed_tx)).is_ok() {
                    tokio::select! {
                        _ = flushed_rx => {}
                        _ = done.wait_for(|finished| *finished) => {}
                    }
                } else {
                    let _ = done.wait_for(|finished| *finished).await;
                }
            } else {
                let _ = done.wait_for(|finished| *finished).await;
            }
            add_new(&mut paths, files);
        }
        paths
    }

    /// `ensureSessionTranscriptWriter` at a turn's preparation: the writer of the session `header`
    /// describes in its current cwd (a new one when the cwd moved), seeded once from `prior`, the
    /// conversation before the turn (its items `ids`). `None` for a session whose memory is off: its conversation
    /// never reaches memory (Node runs it in a pristine home that is removed afterwards).
    pub fn turn(&self, thread: &str, header: &Header, prior: &[Value], ids: &[ItemId]) -> Option<TurnTranscript> {
        if super::session_options::memory_off(header) || thread.is_empty() || self.shared.is_purged(thread) {
            return None;
        }
        let cwd = header.get("cwd").and_then(Value::as_str).filter(|cwd| !cwd.is_empty())?;
        let cwd = super::user_cwd::node_resolve(cwd);
        let key = format!("{thread}\u{0}{cwd}");
        let (tx, queued, dropped_old) = {
            let mut writers = lock(&self.writers);
            let found = writers.iter().position(|entry| entry.session == thread && entry.made_for == key && !entry.tx.is_closed());
            match found {
                Some(at) => (writers[at].tx.clone(), writers[at].queued.clone(), Vec::new()),
                None => {
                    let (old, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *writers).into_iter().partition(|entry| entry.session == thread);
                    *writers = kept;
                    let mut draining = lock(&self.draining);
                    for entry in &old {
                        Self::track_draining_locked(&mut draining, entry);
                    }
                    let prev: Vec<watch::Receiver<bool>> =
                        draining.get(thread).map(|entries| entries.iter().map(|d| d.done.clone()).collect()).unwrap_or_default();
                    let entry = self.start_writer(thread, header, cwd, key, prev);
                    let (tx, queued) = (entry.tx.clone(), entry.queued.clone());
                    writers.push(entry);
                    let mut dropped = old;
                    if writers.len() > MAX_WRITERS {
                        let evicted = writers.remove(0);
                        Self::track_draining_locked(&mut draining, &evicted);
                        dropped.push(evicted);
                    }
                    (tx, queued, dropped)
                }
            }
        };
        drop(dropped_old);
        let mut last = lock(&queued);
        let history = Arc::new(self.history(prior, ids, last.upgrade()));
        *last = Arc::downgrade(&history);
        let _ = tx.send(Op::Ensure(history));
        drop(last);
        Some(TurnTranscript(tx))
    }

    /// A row stored in a turn under way: the running turn's writer takes it, whichever folder it writes
    /// in, so it stands in its place among that turn's lines. False when the session has no writer yet
    /// ([`Self::resume`]).
    pub fn append(&self, thread: &str, header: &Header, row: &Value) -> bool {
        if super::session_options::memory_off(header) || self.shared.is_purged(thread) {
            return true;
        }
        let live = lock(&self.writers).iter().find(|entry| entry.session == thread && !entry.tx.is_closed()).map(|entry| entry.tx.clone());
        live.is_some_and(|tx| tx.send(Op::Row(row.clone())).is_ok())
    }

    /// The session's writer seeded from `prior`, as a turn's preparation makes it, then given every row of `rows` it has
    /// no line of.
    pub fn resume(&self, thread: &str, header: &Header, prior: &[Value], ids: &[ItemId], rows: Vec<Value>) {
        if let Some(turn) = self.turn(thread, header, prior, ids) {
            let _ = turn.0.send(Op::Resume(rows));
        }
    }

    /// A new writer of `thread`'s transcript in `cwd` (made for `key`), started behind the draining writers `prev`, with its
    /// mark subscription: it holds every transcript the session's record names, its own included.
    fn start_writer(&self, thread: &str, header: &Header, cwd: String, key: String, prev: Vec<watch::Receiver<bool>>) -> WriterEntry {
        let path = self.transcript_path(thread, &cwd);
        let mut files: Vec<PathBuf> = recorded_cwds(header).iter().map(|recorded| self.transcript_path(thread, recorded)).collect();
        add_new(&mut files, [path.clone()]);
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let writer = Writer {
            path,
            files: files.clone(),
            session: thread.to_owned(),
            cwd,
            memory_eligible: !super::thread_switches::agent_owner(header) && !super::session_options::memory_ingest_off(header),
            clock: self.clock.clone(),
            sensitive: self.shared.sensitive.clone(),
            shared: self.shared.clone(),
            size_checked: false,
            last_known: 0,
            since_check: 0,
        };
        let (tx, done) = writer.spawn(self.lane, id, self.draining.clone(), prev);
        let marked = tx.clone();
        let marks = self.shared.sensitive.on_marked(thread, move |_| {
            let _ = marked.send(Op::Redact(None));
        });
        WriterEntry { id, session: thread.to_owned(), made_for: key, files, tx, done, _marks: marks, queued: Arc::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Now;
    impl Clock for Now {
        fn now_ms(&self) -> i64 {
            1_772_600_767_890
        }
    }

    /// A memory ingest whose rewrites wait for `release`: the writer is held inside a redaction
    /// while lines and marks queue behind it.
    struct HeldIngest(tokio::sync::Semaphore);

    const SESSION: &str = "sess_marks";

    fn mark(sensitive: &SensitiveStore, value: &str) {
        assert!(sensitive.remember(SESSION, &[json!({ "name": "browser", "arguments": { "action": "fill", "input": { "text": value, "sensitive": true } } })]));
    }

    fn said(role: &str, words: impl Into<Value>) -> Value {
        json!({ "role": role, "content": words.into() })
    }

    /// The texts of the file's lines, in order.
    fn texts(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["message"]["content"][0]["text"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The read position a rewrite carries over ends the same line in the new text.
    #[test]
    fn the_read_position_moves_to_the_same_line() {
        use mixdog_services::memory::transcript::same_line_offset;
        let old = b"{\"a\":\"4711\"}\n{\"b\":1}\n{\"c\":2}\n";
        let new = b"{\"a\":\"[redacted]\"}\n{\"b\":1}\n{\"c\":2}\n";
        assert_eq!(same_line_offset(old, new, 0.0), 0.0);
        assert_eq!(same_line_offset(old, new, 13.0), 19.0);
        assert_eq!(same_line_offset(old, new, 21.0), 27.0);
        assert_eq!(same_line_offset(old, new, old.len() as f64), new.len() as f64);
    }

    #[async_trait::async_trait]
    impl super::super::purge::ConversationMemory for HeldIngest {
        async fn forget_deleted_conversations(&self) {}

        async fn rewrite_transcript(&self, path: &Path, rewrite: mixdog_services::memory::transcript::LineRewrite) -> std::io::Result<bool> {
            drop(self.0.acquire().await);
            let done = mixdog_services::memory::transcript::rewrite_lines_file(mixdog_rt::testing::tokens().maintenance_io, path, rewrite).await?;
            Ok(done.is_some())
        }
    }

    struct Rig {
        _home: tempfile::TempDir,
        files: Arc<TranscriptFiles>,
        sensitive: Arc<SensitiveStore>,
        header: Header,
        path: PathBuf,
    }
    fn rig() -> Rig {
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd = cwd.to_string_lossy().into_owned();
        let sensitive = Arc::new(SensitiveStore::default());
        let files = TranscriptFiles::new(home.path(), mixdog_rt::testing::tokens().durability_io, Arc::new(Now), sensitive.clone());
        let mut header = Header::new();
        header.insert("cwd".into(), json!(cwd));
        let path = home.path().join("projects").join(super::super::purge::project_slug(&cwd)).join(format!("{SESSION}.jsonl"));
        Rig { _home: home, files, sensitive, header, path }
    }
    /// A value marked in the turn that wrote it: the line already on disk is rewritten, the
    /// line written after the mark is redacted as it is written.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_value_marked_in_the_same_turn_leaves_no_plain_copy() {
        let r = rig();
        let turn = r.files.turn(SESSION, &r.header, &[], &[]).unwrap();
        turn.row(said("user", "the code is 471189"));
        turn.flushed().await;
        assert_eq!(texts(&r.path), ["the code is 471189"]);
        mark(&r.sensitive, "471189");
        turn.row(said("assistant", "typed 471189"));
        turn.flushed().await;
        assert_eq!(texts(&r.path), ["the code is [redacted]", "typed [redacted]"]);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_seeded_transcript_leaves_out_what_a_hook_said() {
        let r = rig();
        let prior = [
            json!({ "role": "user", "content": "go" }),
            json!({ "role": "user", "content": "<system-reminder>\n2 todo steps are open.\n</system-reminder>", "meta": "hook" }),
            json!({ "role": "assistant", "content": "done" }),
        ];
        r.files.turn(SESSION, &r.header, &prior, &[]).unwrap().flushed().await;
        assert_eq!(texts(&r.path), ["go", "done"]);
    }
    /// The rows memory takes from the lines of `path`.
    fn watched(path: &Path) -> Vec<(String, i64)> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter_map(|line| mixdog_services::memory::transcript::rows::transcript_row_from_line(&serde_json::from_str(line).unwrap(), 0.0))
            .map(|row| (row.content, row.ts_ms as i64))
            .collect()
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_seeded_row_reads_as_the_session_ingest_reads_it() {
        use mixdog_services::memory::ingest_shape::project_session_messages_for_ingest;
        use mixdog_services::memory::ingest_shape::row_time_ms;
        let r = rig();
        let suffix = "\n\n<system-reminder>\n# Current Time\n</system-reminder>";
        let prior = [json!({ "role": "user", "content": format!("run it{suffix}"),
            "meta": { "runtimeUserContext": { "prefix": "", "suffix": suffix }, "transcript": { "typed": true, "at": 1_772_000_000_000_i64 } } })];
        r.files.turn(SESSION, &r.header, &prior, &[]).unwrap().flushed().await;
        let ingested: Vec<(String, i64)> = project_session_messages_for_ingest(&json!(prior))
            .iter()
            .map(|row| (row["content"].as_str().unwrap().to_owned(), row_time_ms(row).unwrap()))
            .collect();
        assert_eq!(watched(&r.path), ingested);
        assert_eq!(ingested, [("run it".to_owned(), 1_772_000_000_000)]);
    }
    /// A person's words stay whole whatever they quote; the runtime's own rows stay out by their source.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn memory_reads_what_a_person_typed_and_not_what_the_runtime_wrote() {
        let r = rig();
        let turn = r.files.turn(SESSION, &r.header, &[], &[]).unwrap();
        let typed = [
            "<skill>\n<name>x</name>\n</skill> why is this here",
            "[mixdog-runtime] what is this line",
            "<task-notification> appeared, why",
            "Async shell task finished. is what it said",
            "# Task\nrename the flag",
        ];
        for text in typed {
            turn.row(json!({ "role": "user", "content": text, "meta": { "transcript": { "typed": true } } }));
        }
        turn.row(json!({ "role": "user", "content": "keep going", "meta": { "source": "steering", "transcript": { "goalEntry": "goal-continuation" } } }));
        turn.flushed().await;
        assert_eq!(watched(&r.path).into_iter().map(|(text, _)| text).collect::<Vec<_>>(), typed);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_prompt_that_is_only_a_pasted_text_has_that_text() {
        use sha2::Digest;
        let r = rig();
        let data = tempfile::tempdir().unwrap();
        let reference = format!("{:x}", sha2::Sha256::digest(b"pasted body"));
        let dir = data.path().join(mixdog_store::schema::blob::BLOB_DIR).join(&reference[..2]);
        std::fs::create_dir_all(&dir).unwrap();
        #[allow(clippy::disallowed_methods, reason = "test setup: the blob is written directly")]
        std::fs::write(dir.join(&reference), b"pasted body").unwrap();
        r.files.attach_attachments(BlobStore::new(data.path()));
        let turn = r.files.turn(SESSION, &r.header, &[], &[]).unwrap();
        let suffix = "\n\n<system-reminder>\n# Current Time\n</system-reminder>";
        turn.row(json!({ "role": "user", "content": [{ "type": "text", "textKind": "paste", "attachmentRef": reference, "sizeBytes": 11 },
            { "type": "text", "text": suffix }],
            "meta": { "runtimeUserContext": { "prefix": "", "suffix": suffix }, "transcript": { "typed": true } } }));
        turn.flushed().await;
        assert_eq!(texts(&r.path), ["pasted body"]);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_recovered_message_is_not_taken_for_an_earlier_one_of_the_same_words() {
        let r = rig();
        let turn = r.files.turn(SESSION, &r.header, &[], &[]).unwrap();
        turn.row(said("user", "ok"));
        let row = json!({ "role": "user", "content": "ok", "meta": { "transcript": { "typed": true, "messageId": "m2" } } });
        r.files.resume(SESSION, &r.header, &[], &[], vec![row.clone()]);
        r.files.resume(SESSION, &r.header, &[], &[], vec![row]);
        r.files.turn(SESSION, &r.header, &[], &[]).unwrap().flushed().await;
        assert_eq!(texts(&r.path), ["ok", "ok"]);
    }
    /// The rows a transcript begins with name their items, so the ones a crash left without a line are told from those that have one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_seeded_transcript_names_its_items_and_a_recovery_adds_only_what_it_lacks() {
        use mixdog_services::memory::ingest_shape::with_item_id;
        let r = rig();
        let prior = [said("user", "go"), said("assistant", "ok")];
        let ids = [ItemId::from("itm_1"), ItemId::from("itm_2")];
        let owed = vec![with_item_id(said("assistant", "ok"), "itm_2"), with_item_id(said("assistant", "ok"), "itm_3")];
        r.files.resume(SESSION, &r.header, &prior, &ids, owed.clone());
        r.files.resume(SESSION, &r.header, &prior, &ids, owed);
        r.files.turn(SESSION, &r.header, &[], &[]).unwrap().flushed().await;
        let lines = std::fs::read_to_string(&r.path).unwrap();
        let named: Vec<Value> = lines.lines().map(|line| serde_json::from_str::<Value>(line).unwrap()[ITEM_ID].clone()).collect();
        assert_eq!(named, ["itm_1", "itm_2", "itm_3"]);
    }
    /// A value marked while an append is queued or running (the patched Node's "marked while an append is in flight" test): the
    /// append's line is redacted, the line after the mark is written redacted, and none is lost.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_value_marked_while_an_append_is_in_flight_is_redacted_in_that_line_and_none_is_lost() {
        let r = rig();
        let turn = r.files.turn(SESSION, &r.header, &[], &[]).unwrap();
        turn.row(said("user", "first line"));
        turn.row(said("user", format!("the pin is 471189 {}", "x".repeat(40_000))));
        mark(&r.sensitive, "471189");
        turn.row(said("user", "and again 471189"));
        turn.flushed().await;
        let lines = texts(&r.path);
        assert_eq!(
            lines.iter().map(|text| text.chars().take(20).collect::<String>()).collect::<Vec<_>>(),
            ["first line", "the pin is [redacted", "and again [redacted]"]
        );
        assert!(lines.iter().all(|text| !text.contains("471189")));
    }
    /// A value marked two turns after the one that wrote it: every earlier line of every turn is
    /// rewritten in place, the rest as they were.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_value_marked_two_turns_later_is_redacted_in_the_earlier_lines() {
        let r = rig();
        for (prompt, answer) in [("my pin is 471189", "noted 471189"), ("what now", "wait"), ("fill it", "filling")] {
            let turn = r.files.turn(SESSION, &r.header, &[], &[]).unwrap();
            turn.row(said("user", prompt));
            turn.row(said("assistant", answer));
            turn.flushed().await;
        }
        mark(&r.sensitive, "471189");
        r.files.redact_session(SESSION, &[]).await;
        assert_eq!(texts(&r.path), ["my pin is [redacted]", "noted [redacted]", "what now", "wait", "fill it", "filling"]);
    }
    /// A mark while lines are queued behind a held write: the queued line is redacted when it is
    /// written, so no append brings the value back after the rewrite.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mark_while_a_write_is_queued_reaches_the_queued_line() {
        let r = rig();
        let held = Arc::new(HeldIngest(tokio::sync::Semaphore::new(0)));
        r.files.attach_ingest(held.clone());
        let turn = r.files.turn(SESSION, &r.header, &[], &[]).unwrap();
        turn.row(said("user", "first a1b2c3"));
        turn.flushed().await;
        // The writer enters the rewrite of the first mark and waits there.
        mark(&r.sensitive, "a1b2c3");
        turn.row(said("assistant", "then z9y8x7"));
        mark(&r.sensitive, "z9y8x7");
        held.0.add_permits(16);
        turn.flushed().await;
        assert_eq!(texts(&r.path), ["first [redacted]", "then [redacted]"]);
    }
    /// A deleted session's writer, held mid-write with lines queued: the delete waits for the
    /// running write, discards the queued lines and refuses every later one, so the removed file
    /// never comes back.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_deleted_sessions_writer_never_recreates_its_transcript() {
        let r = rig();
        let held = Arc::new(HeldIngest(tokio::sync::Semaphore::new(0)));
        r.files.attach_ingest(held.clone());
        let turn = r.files.turn(SESSION, &r.header, &[], &[]).unwrap();
        turn.row(said("user", "one 4711"));
        turn.flushed().await;
        mark(&r.sensitive, "4711");
        turn.row(said("assistant", "queued behind the held write"));
        let purge = tokio::spawn({
            let files = r.files.clone();
            async move { files.purge(SESSION).await }
        });
        tokio::task::yield_now().await;
        assert!(!purge.is_finished(), "the delete waits for the running write");
        held.0.add_permits(16);
        let paths = purge.await.unwrap();
        assert_eq!(paths, [r.path.clone()]);
        std::fs::remove_file(&r.path).unwrap();
        turn.row(said("user", "an append after the delete"));
        turn.flushed().await;
        assert!(r.files.turn(SESSION, &r.header, &[], &[]).is_none(), "no writer is made for a deleted session");
        assert!(!r.path.exists(), "nothing recreated the transcript");
    }
    /// The delete finds the transcript of every folder the session wrote in from the folders its record names: no list of the
    /// paths its writers used is kept per session, and no folder is searched.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_delete_finds_the_transcripts_of_every_folder_the_record_names() {
        let r = rig();
        let other = r._home.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        let other = other.to_string_lossy().into_owned();
        let second = r._home.path().join("projects").join(super::super::purge::project_slug(&other)).join(format!("{SESSION}.jsonl"));
        let stray = r._home.path().join("projects").join("stray").join(format!("{SESSION}.jsonl"));
        std::fs::create_dir_all(stray.parent().unwrap()).unwrap();
        std::fs::write(&stray, "").unwrap();
        let mut header = r.header.clone();
        let first_cwd = header["cwd"].clone();
        for cwd in [first_cwd, json!(other)] {
            header.insert("cwd".into(), cwd);
            if let Some(recorded) = r.files.cwds_to_record(&header) {
                header.insert(TRANSCRIPT_CWDS.into(), json!(recorded));
            }
            let turn = r.files.turn(SESSION, &header, &[], &[]).unwrap();
            turn.row(said("user", "a line"));
            turn.flushed().await;
        }
        assert_eq!(header[TRANSCRIPT_CWDS].as_array().map(Vec::len), Some(2), "each folder is recorded once");
        assert!(r.files.cwds_to_record(&header).is_none());
        let mut paths = r.files.purge(SESSION).await;
        paths.sort();
        let mut written = vec![r.path.clone(), second];
        written.sort();
        assert_eq!(paths, written, "the recorded folders, and nothing found by looking");
    }
}
