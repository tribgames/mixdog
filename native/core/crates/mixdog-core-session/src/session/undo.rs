//! Core-owned "undo to this point": read-only preview with scope/change fingerprinting,
//! crash-safe phase progression (Preview → Stopping → Prepared → Installing → Committed,
//! plus Abandoning and NeedsAttention), and restart recovery from disk evidence.

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use mixdog_app_protocol::v2::thread::PendingUndoPhase;
use mixdog_app_protocol::v2::thread::PendingUndoState;
use mixdog_app_protocol::v2::thread::ThreadUndoAbandonParams;
use mixdog_app_protocol::v2::thread::ThreadUndoParams;
use mixdog_app_protocol::v2::thread::ThreadUndoPreviewParams;
use mixdog_app_protocol::v2::thread::ThreadUndoPreviewResponse;
use mixdog_app_protocol::v2::thread::ThreadUndoResponse;
use mixdog_app_protocol::v2::thread::UndoAbandonReason;
use mixdog_app_protocol::v2::thread::UndoAttentionJob;
use mixdog_app_protocol::v2::thread::UndoAttentionReason;
use mixdog_app_protocol::v2::thread::UndoChoiceAvailability;
use mixdog_app_protocol::v2::thread::UndoChoiceReason;
use mixdog_app_protocol::v2::thread::UndoCutPosition;
use mixdog_app_protocol::v2::thread::UndoDiscardedQueuedMessages;
use mixdog_app_protocol::v2::thread::UndoFileReason;
use mixdog_app_protocol::v2::thread::UndoFileState;
use mixdog_app_protocol::v2::thread::UndoForcedFile;
use mixdog_app_protocol::v2::thread::UndoLimitation;
use mixdog_app_protocol::v2::thread::UndoMode;
use mixdog_app_protocol::v2::thread::UndoNotCoveredReason;
use mixdog_app_protocol::v2::thread::UndoNotCoveredScope;
use mixdog_app_protocol::v2::thread::UndoNotCoveredScopeKind;
use mixdog_app_protocol::v2::thread::UndoOutcome;
use mixdog_app_protocol::v2::thread::UndoPromptOffer;
use mixdog_app_protocol::v2::thread::UndoRefusal;
use mixdog_app_protocol::v2::thread::UndoStoppedWork;
use mixdog_app_protocol::v2::thread::UndoStoppedWorkItem;
use mixdog_app_protocol::v2::thread::UndoTurnFile;
use mixdog_app_protocol::v2::thread::UndoTurnFiles;
use mixdog_app_protocol::v2::thread::UndoWorkKind;
use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::call::Caller;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::ids::SubscriptionId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::ids::TurnId;
use mixdog_core_api::sink::BudgetFull;
use mixdog_core_api::sink::Lane;
use mixdog_core_api::sink::Reservation;
use mixdog_core_api::sink::SlotFill;
use mixdog_core_api::sink::SnapshotSlot;
use mixdog_core_api::turn_review::UndoCheckpointDisposition;
use mixdog_core_api::turn_review::UndoPathClass;
use mixdog_core_api::turn_review::UndoPreviewFileState;
use mixdog_core_api::turn_review::UndoReclaimTarget;
use mixdog_core_api::turn_review::UndoRollbackPathStatus;
use mixdog_core_api::turn_review::UndoToPointCheckpoint;
use mixdog_core_api::turn_review::UndoToPointError;
use mixdog_core_api::turn_review::UndoToPointPrepareRequest;
use mixdog_core_api::turn_review::UndoToPointPreview;
use mixdog_core_api::turn_review::UndoToPointPreviewRequest;
use mixdog_core_api::turn_review::UndoToPointRefusal;
use mixdog_core_api::turn_review::UndoToPointRefusalReason;
use mixdog_core_api::work_provenance::StopOutcome;
use mixdog_core_api::work_provenance::WorkKind;
use mixdog_core_base::support::on_lane_wait;
use mixdog_protocol::DomainErrorDetail;
use mixdog_protocol::UndoErrorCode;
use mixdog_protocol::UndoIneligibleCode;
use mixdog_rt::CancellationToken;
use mixdog_store::schema::record::Header;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::sync::oneshot;

use super::Devices;
use super::SessionDeps;
use super::actor::ClearHold;
use super::actor::HistoryRevision;
use super::actor::Inbox;
use super::actor::RewindPreview;
use super::actor::UndoFlightGuard;
use super::directory::DirInner;
use super::directory::SessionDirectory;
use super::handle::SessionHandle;
use super::window::UndoIneligibleReason;
use super::window::UndoRead;
use super::window::UndoScope;
use super::window::UndoTurnReview;
use super::window::read_undo_scope;

/// Reserved session-header key holding [`DurablePendingUndo`] across restarts.
pub(crate) const PENDING_UNDO_KEY: &str = "pendingUndo";

/// Error code returned when a thread mutation is refused because an undo is pending.
#[cfg(test)]
pub(crate) const UNDO_PENDING_CODE: &str = UndoErrorCode::UndoPending.as_str();

/// Build a structured `session` domain error carrying a closed [`UndoErrorCode`].
pub(crate) fn undo_error(reason: UndoErrorCode, message: &'static str) -> CoreError {
    CoreError::DomainError {
        domain: "session".into(),
        code: Some(reason.as_str().into()),
        message: Some(message.into()),
        detail: Some(Box::new(DomainErrorDetail::UndoError { reason })),
    }
}

/// Monotonic actor turn/history activity stamp captured at preview and verified atomically at claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UndoActivityStamp {
    pub history_rev: u64,
    pub idle_acked_end: Option<u64>,
    pub runs_begun: u64,
    pub start_seq: u64,
    pub turns_closed: u64,
    pub starting: bool,
    pub settling: bool,
    pub running_turn: Option<TurnId>,
    pub queued_qids: Vec<String>,
}

/// Durable undo intent persisted under `header["pendingUndo"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DurablePendingUndo {
    /// Public protocol state published in `ThreadState.pending_undo` and `thread/pendingUndo/updated`.
    pub public: PendingUndoState,
    /// Combined preview fingerprint that authorized this operation.
    pub preview_token: String,
    /// Confirming caller's device name (for `restored_prompt` scoping).
    pub device: String,
    /// History revision captured when execution began.
    pub history_rev: u64,
    /// Target cut ordinal (`Record::Rewind.to_ordinal`).
    pub cut_ordinal: u64,
    /// Target prompt item id and text.
    pub target_iid: String,
    pub target_text: String,
    pub removed_turns: u32,
    pub removed_messages: u32,
    /// Distinct workspace files prepared/reverted by this undo (0 for `ConversationOnly`).
    #[serde(default)]
    pub reverted_files: u32,
    /// Preceding item id before the cut for `HistoryResetReason::Rewind` and `cutPosition`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_iid: Option<String>,
    /// Preceding turn id before the cut for `cutPosition`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_turn_id: Option<String>,
    /// Distinct turn ids removed by this undo (including any running turn stopped at execute).
    #[serde(default)]
    pub affected_turns: Vec<String>,
    /// Turn-review checkpoints to revert, ordered newest → oldest.
    #[serde(default)]
    pub checkpoints: Vec<UndoToPointCheckpoint>,
    /// Distinct workspace paths covered by the preview / prepared manifest (non-noop once prepared),
    /// preserved so post-cut unlock can name every covered file if classification is unavailable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_paths: Vec<String>,
    /// Distinct workspace paths excluded individually from file restore (e.g. over size limit,
    /// binary/omitted, hand-edited since the turn, outside workspace), carried onto the committed
    /// receipt's `unreverted_paths`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_paths: Vec<String>,
    /// Structured per-reason exclusions captured from `prepare_undo_to_point`, carried onto the
    /// committed receipt's `unreverted_refusals`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_refusals: Vec<UndoRefusal>,
    /// Dynamic not-covered scopes (e.g. shared-folder command changes) captured for reverted turns,
    /// carried onto the committed receipt's `not_covered_scopes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_covered_scopes: Vec<UndoNotCoveredScope>,
    /// Workspace root hint from session header (`cwd`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_root: Option<String>,
    /// User opted to force-restore all hand-edited (`force_restorable`) paths in range.
    #[serde(default)]
    pub force_all_modified: bool,
    /// User opted to force-restore specific hand-edited paths in range.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub force_paths: Vec<String>,
    /// Hand-edited files force-restored by this undo, paired with the checkpoints (oldest first)
    /// whose reapply puts those pre-undo edits back, carried onto the committed receipt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forced_files: Vec<UndoForcedFile>,
    /// Unreapplied forced-file recovery pointers carried over from an earlier settled undo so a
    /// subsequent undo (whether it commits or abandons) never drops the way back to those edits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prior_forced_files: Vec<UndoForcedFile>,
    /// Per carried path (exact key): the history ordinal below which a turn already existed when that entry was made.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub prior_forced_cuts: std::collections::BTreeMap<String, u64>,
    /// Per carried path (exact key): this undo's checkpoints of turns older than that entry, oldest first. Reverting
    /// one of them moves the file behind the state the entry's own checkpoints start from, so it must be reapplied first.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub prior_older_checkpoints: std::collections::BTreeMap<String, Vec<String>>,
    /// True once `prepare_undo_to_point` flushed the manifest to `<store>/undo-ops/<op_hash>`.
    #[serde(default)]
    pub files_prepared: bool,
    /// True once `Record::Rewind` has been persisted for this undo.
    #[serde(default)]
    pub conversation_cut: bool,
    /// True when a post-cut `NeedsAttention` undo was unlocked by accepting the workspace as-is,
    /// so crash/restart settled-reclaim must keep the operation directory intact on disk.
    #[serde(default)]
    pub preserve_op_dir: bool,
    /// Pre-hydrated prompt offer captured before cutting so crash recovery still returns it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_prompt: Option<UndoPromptOffer>,
}

impl DurablePendingUndo {
    /// The history ordinal below which a turn already existed when the forced entry of `key` on this receipt was made:
    /// a carried entry keeps its own, lowered to this undo's cut once the undo cut the conversation.
    fn forced_cut(&self, key: &str) -> u64 {
        let cut_here = matches!(self.public.receipt.as_ref().map(|r| &r.outcome), Some(UndoOutcome::Committed));
        match self.prior_forced_cuts.get(key) {
            Some(carried) if cut_here => (*carried).min(self.cut_ordinal),
            Some(carried) => *carried,
            None => self.cut_ordinal,
        }
    }
}

/// Queued entry snapshot captured for undo preview (user follow-ups and queued Goal entries).
#[derive(Debug, Clone)]
pub(crate) struct UndoQueuedEntry {
    pub qid: String,
    pub entry: Value,
    pub text: String,
}

/// Single predicate shared by preview and commit deciding whether a queued entry is discarded by
/// an undo cutting at `cut_ordinal` over `affected_turns`.
pub(crate) fn is_discarded_queued_entry(qid: &str, entry: &Value, affected_turns: &[String], cut_ordinal: u64) -> bool {
    if mixdog_store::completion_receipts::is_queue_id(qid) {
        return false;
    }
    if super::goal_lane::is_goal_entry(entry) {
        return true;
    }
    if entry.get("message").is_none() {
        return false;
    }
    let queued_turn = entry.get("queuedDuringTurn").and_then(Value::as_str);
    let queued_ord = entry.get("queuedAtOrdinal").and_then(Value::as_u64);
    if queued_turn.is_none() && queued_ord.is_none() {
        return true;
    }
    let during_removed = queued_turn.is_some_and(|t| affected_turns.iter().any(|a| a == t));
    let after_cut = queued_ord.is_some_and(|ord| ord >= cut_ordinal);
    during_removed || after_cut
}

/// Read-only actor facts needed by `thread/undo/preview` and `thread/undo`.
#[derive(Debug, Clone)]
pub(crate) struct UndoActorSnapshot {
    pub stamp: UndoActivityStamp,
    pub history_rev: u64,
    pub log_id: String,
    pub acked_end: u64,
    pub running_turn: Option<TurnId>,
    pub pending_undo: Option<DurablePendingUndo>,
    pub undo_in_flight: bool,
    pub cwd: Option<String>,
    pub has_unsaved_history: bool,
    pub queued_entries: Vec<UndoQueuedEntry>,
}

/// Outcome of atomically claiming execution rights on the session actor.
pub(crate) enum UndoBeginOutcome {
    /// Fresh undo persisted at `Stopping` and lock acquired.
    Started { durable: DurablePendingUndo, cancel: CancellationToken, _clear_hold: ClearHold, _flight: UndoFlightGuard },
    /// Retry of an existing `NeedsAttention` undo with matching `op_id`.
    Retry { durable: DurablePendingUndo, cancel: CancellationToken, _clear_hold: ClearHold, _flight: UndoFlightGuard },
    /// Idempotent replay of an already-settled undo with matching `op_id`.
    AlreadySettled(ThreadUndoResponse),
    /// Actor state moved before `Stopping` could be persisted.
    ScopeChanged,
}

/// Outcome of atomically claiming explicit abandon rights on the session actor.
pub(crate) enum UndoAbandonBeginOutcome {
    /// Claimed single-flight ownership to abandon this blocking undo.
    Claimed { durable: DurablePendingUndo, _clear_hold: ClearHold, _flight: UndoFlightGuard },
    /// An in-flight driver for the same `op_id` was cancelled; await its flight end and retry claim.
    WaitFlight(oneshot::Receiver<()>),
    /// Already settled with a non-blocking receipt (idempotent replay).
    AlreadySettled(ThreadUndoResponse),
    /// No matching pending undo is present in the header.
    NotPending,
}

/// Result of asking the actor to stop an active running turn for an undo.
pub(crate) enum UndoRunStop {
    /// No running turn was active and no detached tool calls remain in flight.
    AlreadyIdle,
    /// Abort issued (or detached tool calls from a prior stop remain in flight); await `settled`
    /// until the turn has closed, then await `in_flight_tools` before proceeding to prepare.
    Waiting { turn: TurnId, settled: oneshot::Receiver<()>, in_flight_tools: Vec<(TurnId, mixdog_agent::cancel::InFlightTools)> },
}

pub(crate) fn pending_undo_from_header(header: &Header) -> Option<DurablePendingUndo> {
    let raw = header.get(PENDING_UNDO_KEY)?;
    serde_json::from_value(raw.clone()).ok()
}

pub(crate) fn public_pending_undo(header: &Header) -> Option<PendingUndoState> {
    pending_undo_from_header(header).map(|d| d.public)
}

/// True when a `PendingUndoState` locks the session against new turns, queue drains, wakes, and deletes.
/// A settled non-`NeedsAttention` receipt (`Committed` or `Abandoned`) is non-blocking so the confirming
/// device can still collect its restored prompt after a reconnect without keeping the conversation read-only.
pub(crate) fn is_blocking(pending: &PendingUndoState) -> bool {
    pending.receipt.is_none() || pending.phase == PendingUndoPhase::NeedsAttention
}

// ── Per-device `restoredPrompt` scoping (item 9) ───────────────────────────

/// Keep `restored_prompt` only for the device that executed the undo.
pub(crate) fn scope_response_for_device(mut resp: ThreadUndoResponse, viewer_device: Option<&str>) -> ThreadUndoResponse {
    if let Some(offer) = &resp.restored_prompt
        && !offer.device.is_empty()
        && viewer_device != Some(offer.device.as_str())
    {
        resp.restored_prompt = None;
    }
    resp
}

fn strip_receipt_restored_prompt_if_not_owner(receipt: &mut Value, viewer_device: Option<&str>) -> bool {
    let Some(obj) = receipt.as_object_mut() else {
        return false;
    };
    let should_strip = match obj.get("restoredPrompt") {
        Some(Value::Object(offer)) => {
            let owner = offer.get("device").and_then(Value::as_str).unwrap_or("");
            !owner.is_empty() && viewer_device != Some(owner)
        }
        _ => false,
    };
    if should_strip {
        obj.remove("restoredPrompt");
        true
    } else {
        false
    }
}

/// Strip `state.pendingUndo.receipt.restoredPrompt` from a `thread/read` reply when the reader is not the owning device.
pub(crate) fn strip_read_restored_prompt(read: &mut Value, viewer_device: Option<&str>) {
    if let Some(receipt) = read.pointer_mut("/state/pendingUndo/receipt") {
        strip_receipt_restored_prompt_if_not_owner(receipt, viewer_device);
    }
}

fn filter_frame_restored_prompt(frame: Bytes, viewer_device: Option<&str>) -> Bytes {
    const NEEDLE: &[u8] = b"\"restoredPrompt\"";
    if !frame.windows(NEEDLE.len()).any(|w| w == NEEDLE) {
        return frame;
    }
    let Ok(mut val) = serde_json::from_slice::<Value>(&frame) else {
        return frame;
    };
    let method = val.get("method").and_then(Value::as_str).unwrap_or("");
    let changed = match method {
        "thread/pendingUndo/updated" => {
            val.pointer_mut("/params/value/receipt").is_some_and(|receipt| strip_receipt_restored_prompt_if_not_owner(receipt, viewer_device))
        }
        "thread/snapshot" => {
            val.pointer_mut("/params/state/pendingUndo/receipt").is_some_and(|receipt| strip_receipt_restored_prompt_if_not_owner(receipt, viewer_device))
        }
        _ => false,
    };
    if !changed {
        return frame;
    }
    serde_json::to_vec(&val).map(Bytes::from).unwrap_or(frame)
}

struct UndoScopedSlot {
    inner: SnapshotSlot,
    device: Option<String>,
}

impl SlotFill for UndoScopedSlot {
    fn fill(self: Box<Self>, frame: Bytes) {
        let filtered = filter_frame_restored_prompt(frame, self.device.as_deref());
        self.inner.fill(filtered);
    }
}

/// Per-subscriber [`Lane`] wrapper that strips `restoredPrompt` from `thread/pendingUndo/updated`
/// and `thread/snapshot` frames delivered to connections other than the undo-executing device.
pub(crate) struct UndoScopedLane {
    inner: Arc<dyn Lane>,
    device: Option<String>,
}

impl UndoScopedLane {
    pub(crate) fn wrap(inner: Arc<dyn Lane>, devices: &dyn Devices) -> Arc<dyn Lane> {
        let device = inner.connection().map(|conn| devices.describe(conn).device);
        Arc::new(Self { inner, device })
    }
}

impl Lane for UndoScopedLane {
    fn sub(&self) -> SubscriptionId {
        self.inner.sub()
    }

    fn connection(&self) -> Option<ConnectionId> {
        self.inner.connection()
    }

    fn try_reserve(&self, bytes: usize) -> Result<Reservation, BudgetFull> {
        self.inner.try_reserve(bytes)
    }

    fn try_reserve_snapshot(&self, bytes: usize) -> Result<Reservation, BudgetFull> {
        self.inner.try_reserve_snapshot(bytes)
    }

    fn push(&self, mut reservation: Reservation, frame: Bytes) {
        let filtered = filter_frame_restored_prompt(frame, self.device.as_deref());
        if filtered.len() < reservation.bytes() {
            reservation.shrink_to(filtered.len());
        }
        self.inner.push(reservation, filtered);
    }

    fn push_slot(&self, reservation: Reservation) -> SnapshotSlot {
        SnapshotSlot::new(Box::new(UndoScopedSlot { inner: self.inner.push_slot(reservation), device: self.device.clone() }))
    }

    fn lag(&self) -> usize {
        self.inner.lag()
    }

    fn is_lagged(&self) -> bool {
        self.inner.is_lagged()
    }

    fn close(&self) {
        self.inner.close();
    }
}

// ── Test-only crash injection ──────────────────────────────────────────────

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UndoCrashPoint {
    AfterStoppingPersisted,
    AfterPreparedPersisted,
    AfterInstallingPersistedBeforeFiles,
    AfterFilesInstalledBeforeCut,
    AfterCutBeforeReclaim,
    AfterAbandoningPersisted,
    AfterRollbackBeforeAbandonedReceipt,
    AfterAbandonedReceiptBeforeReclaim,
}

#[cfg(test)]
mod crash_hooks {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::OnceLock;

    use super::UndoCrashPoint;

    static HOOKS: OnceLock<Mutex<HashMap<(String, String), UndoCrashPoint>>> = OnceLock::new();

    fn table() -> &'static Mutex<HashMap<(String, String), UndoCrashPoint>> {
        HOOKS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub(crate) fn arm(thread_id: &str, op_id: &str, point: UndoCrashPoint) {
        table().lock().unwrap_or_else(|e| e.into_inner()).insert((thread_id.to_owned(), op_id.to_owned()), point);
    }

    pub(crate) fn clear(thread_id: &str, op_id: &str) {
        table().lock().unwrap_or_else(|e| e.into_inner()).remove(&(thread_id.to_owned(), op_id.to_owned()));
    }

    pub(crate) fn take_if(thread_id: &str, op_id: &str, point: UndoCrashPoint) -> bool {
        let mut map = table().lock().unwrap_or_else(|e| e.into_inner());
        if map.get(&(thread_id.to_owned(), op_id.to_owned())).copied() == Some(point) {
            map.remove(&(thread_id.to_owned(), op_id.to_owned()));
            return true;
        }
        false
    }
}

#[cfg(test)]
pub(crate) fn arm_undo_crash(thread_id: &str, op_id: &str, point: UndoCrashPoint) {
    crash_hooks::arm(thread_id, op_id, point);
}

#[cfg(test)]
pub(crate) fn clear_undo_crash(thread_id: &str, op_id: &str) {
    crash_hooks::clear(thread_id, op_id);
}

#[cfg(test)]
fn check_crash(thread_id: &str, op_id: &str, point: UndoCrashPoint) -> Result<(), CoreError> {
    if crash_hooks::take_if(thread_id, op_id, point) {
        return Err(mixdog_core_base::support::coded("session", "undoInjectedCrash", format!("injected crash at {point:?}")));
    }
    Ok(())
}

// ── Preview fingerprint & protocol mapping ─────────────────────────────────

fn put_text(h: &mut sha2::Sha256, s: &str) {
    use sha2::Digest;

    h.update((s.len() as u64).to_le_bytes());
    h.update(s.as_bytes());
}

fn put_stamp(h: &mut sha2::Sha256, stamp: &UndoActivityStamp) {
    use sha2::Digest;

    h.update(stamp.history_rev.to_le_bytes());
    match stamp.idle_acked_end {
        Some(end) => {
            h.update([1]);
            h.update(end.to_le_bytes());
        }
        None => h.update([0]),
    }
    h.update(stamp.runs_begun.to_le_bytes());
    h.update(stamp.start_seq.to_le_bytes());
    h.update(stamp.turns_closed.to_le_bytes());
    h.update([u8::from(stamp.starting), u8::from(stamp.settling)]);
    put_text(h, stamp.running_turn.as_ref().map(TurnId::as_str).unwrap_or(""));
    h.update((stamp.queued_qids.len() as u64).to_le_bytes());
    for qid in &stamp.queued_qids {
        put_text(h, qid);
    }
}

fn put_queued(h: &mut sha2::Sha256, queued: &[(String, String)]) {
    use sha2::Digest;

    h.update((queued.len() as u64).to_le_bytes());
    for (qid, text) in queued {
        put_text(h, qid);
        put_text(h, text);
    }
}

fn compute_preview_token(scope_token: &str, change_fingerprint: &str, stamp: &UndoActivityStamp, discarded_queued: &[(String, String)]) -> String {
    use sha2::Digest;

    let mut h = sha2::Sha256::new();
    put_text(&mut h, "undo-preview:v3");
    put_text(&mut h, scope_token);
    put_text(&mut h, change_fingerprint);
    put_stamp(&mut h, stamp);
    put_queued(&mut h, discarded_queued);
    format!("undo-preview:v3:{:x}", h.finalize())
}

/// The thread's undo scope (`ThreadState.undo_scope`): what a preview's token covers on the thread (its activity stamp and
/// queued texts), the end of the saved log (the token hashes every row after the cut, saved during a run too) and whether a
/// confirm would still find history unsaved. A preview taken under another scope is stale.
pub(crate) fn undo_scope_digest(stamp: &UndoActivityStamp, acked_end: u64, unsaved_history: bool, queued: &[(String, String)]) -> String {
    use sha2::Digest;

    let mut h = sha2::Sha256::new();
    put_text(&mut h, "undo-scope:v1");
    put_stamp(&mut h, stamp);
    h.update(acked_end.to_le_bytes());
    h.update([u8::from(unsaved_history)]);
    put_queued(&mut h, queued);
    format!("{:x}", h.finalize())
}

fn is_whole_op_refusal(r: &UndoToPointRefusal) -> bool {
    match r.reason {
        UndoToPointRefusalReason::RecordMissingOrEvicted
        | UndoToPointRefusalReason::ReviewUnsealed
        | UndoToPointRefusalReason::ReviewStateUnknown
        | UndoToPointRefusalReason::InheritedCheckpoint
        | UndoToPointRefusalReason::RootUnavailable
        | UndoToPointRefusalReason::RootMismatch
        | UndoToPointRefusalReason::UnsupportedFilesystem
        | UndoToPointRefusalReason::InvalidOperation => true,
        UndoToPointRefusalReason::UnsafeReplacement => r.path.is_none(),
        UndoToPointRefusalReason::OutsideRoot
        | UndoToPointRefusalReason::ContentOmitted
        | UndoToPointRefusalReason::CaptureFailed
        | UndoToPointRefusalReason::MissingEndFingerprint
        | UndoToPointRefusalReason::FileModifiedSinceTurn
        | UndoToPointRefusalReason::PatchMismatch
        | UndoToPointRefusalReason::RenameDestinationExists => false,
    }
}

fn collect_prepared_excluded_paths(excluded: &[UndoToPointRefusal]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for r in excluded {
        if let Some(p) = r.path.as_deref()
            && !p.is_empty()
            && seen.insert(mixdog_core_api::turn_review::exact_path_key(p))
        {
            out.push(p.to_owned());
        }
    }
    out
}

fn map_refusal_reason(reason: &UndoToPointRefusalReason) -> UndoFileReason {
    match reason {
        UndoToPointRefusalReason::RecordMissingOrEvicted => UndoFileReason::RecordMissing,
        UndoToPointRefusalReason::ReviewUnsealed => UndoFileReason::ReviewUnsealed,
        UndoToPointRefusalReason::ReviewStateUnknown | UndoToPointRefusalReason::CaptureFailed => UndoFileReason::ReviewStateUnknown,
        UndoToPointRefusalReason::OutsideRoot => UndoFileReason::OutsideRoot,
        UndoToPointRefusalReason::ContentOmitted => UndoFileReason::BinaryOrOversized,
        UndoToPointRefusalReason::MissingEndFingerprint => UndoFileReason::MissingFingerprint,
        UndoToPointRefusalReason::FileModifiedSinceTurn => UndoFileReason::ChangedByUser,
        UndoToPointRefusalReason::PatchMismatch => UndoFileReason::PatchMismatch,
        UndoToPointRefusalReason::RenameDestinationExists => UndoFileReason::RenameDestinationExists,
        UndoToPointRefusalReason::InheritedCheckpoint => UndoFileReason::Inherited,
        UndoToPointRefusalReason::RootUnavailable => UndoFileReason::RootUnavailable,
        UndoToPointRefusalReason::RootMismatch => UndoFileReason::RootMismatch,
        UndoToPointRefusalReason::UnsupportedFilesystem => UndoFileReason::UnsupportedFilesystem,
        UndoToPointRefusalReason::UnsafeReplacement => UndoFileReason::UnsafeReplacement,
        UndoToPointRefusalReason::InvalidOperation => UndoFileReason::InvalidOperation,
    }
}

fn map_file_state(state: UndoPreviewFileState) -> UndoFileState {
    match state {
        UndoPreviewFileState::Revertable => UndoFileState::Revertable,
        UndoPreviewFileState::AlreadyReverted => UndoFileState::AlreadyReverted,
        UndoPreviewFileState::NotRevertable => UndoFileState::NotRevertable,
    }
}

fn ineligible_domain_error(reason: UndoIneligibleCode, message: &'static str) -> CoreError {
    CoreError::DomainError {
        domain: "session".into(),
        code: Some(reason.as_str().into()),
        message: Some(message.into()),
        detail: Some(Box::new(DomainErrorDetail::UndoIneligible { reason })),
    }
}

pub(super) fn ineligible_error(thread_id: &ThreadId, position: &str, reason: UndoIneligibleReason) -> CoreError {
    match reason {
        UndoIneligibleReason::NotFound => CoreError::ItemNotFound { thread_id: thread_id.clone(), item_id: ItemId::from(position) },
        UndoIneligibleReason::PendingQueue => ineligible_domain_error(UndoIneligibleCode::PendingQueue, "Cannot undo to a message still waiting in the queue."),
        UndoIneligibleReason::NotUserPrompt => ineligible_domain_error(UndoIneligibleCode::NotUserPrompt, "Undo target must be a user prompt message."),
        UndoIneligibleReason::NoLiveOccurrence => ineligible_domain_error(UndoIneligibleCode::NoLiveOccurrence, "Undo target has no live prompt occurrence."),
        UndoIneligibleReason::NotTurnStart => ineligible_domain_error(UndoIneligibleCode::NotTurnStart, "Undo target must start a turn."),
        UndoIneligibleReason::MidTurnSteer => ineligible_domain_error(UndoIneligibleCode::MidTurnSteer, "Cannot undo to a mid-turn steer message."),
        UndoIneligibleReason::SyntheticGitRequest => {
            ineligible_domain_error(UndoIneligibleCode::SyntheticGitRequest, "Cannot undo to a synthetic Git request.")
        }
        UndoIneligibleReason::RoomRow => ineligible_domain_error(UndoIneligibleCode::RoomRow, "Cannot undo to a group room message."),
        UndoIneligibleReason::Wake => ineligible_domain_error(UndoIneligibleCode::Wake, "Cannot undo to a wake or runtime trigger."),
        UndoIneligibleReason::AgentAuthored => ineligible_domain_error(UndoIneligibleCode::AgentAuthored, "Cannot undo to an agent-authored message."),
        UndoIneligibleReason::Synthetic => ineligible_domain_error(UndoIneligibleCode::Synthetic, "Cannot undo to an internal or synthetic message."),
    }
}

fn format_refusals(refusals: &[UndoToPointRefusal]) -> String {
    if refusals.is_empty() {
        return "file undo was refused".to_owned();
    }
    let mut parts: Vec<String> = Vec::new();
    for r in refusals {
        let entry = match &r.path {
            Some(path) if !path.is_empty() => format!("{path}: {}", r.detail),
            _ => r.detail.clone(),
        };
        if !entry.is_empty() && !parts.contains(&entry) {
            parts.push(entry);
        }
    }
    if parts.is_empty() { "file undo was refused".to_owned() } else { parts.join("; ") }
}

fn build_wire_refusals(refusals: &[UndoToPointRefusal]) -> Vec<UndoRefusal> {
    let mut out: Vec<UndoRefusal> = Vec::new();
    let mut detail_parts: Vec<Vec<String>> = Vec::new();
    for r in refusals {
        let reason = map_refusal_reason(&r.reason);
        let idx = if let Some(existing) = out.iter().position(|e| e.reason == reason) {
            existing
        } else {
            out.push(UndoRefusal { reason, paths: Vec::new(), detail: None });
            detail_parts.push(Vec::new());
            out.len() - 1
        };
        if let Some(p) = r.path.as_ref().filter(|p| !p.is_empty())
            && !out[idx].paths.contains(p)
        {
            out[idx].paths.push(p.clone());
        }
        let d = r.detail.trim();
        if !d.is_empty() && !detail_parts[idx].iter().any(|existing| existing == d) {
            detail_parts[idx].push(d.to_owned());
        }
    }
    for (entry, parts) in out.iter_mut().zip(detail_parts) {
        if !parts.is_empty() {
            entry.detail = Some(parts.join("; "));
        }
    }
    out
}

fn refusal_paths(refusals: &[UndoToPointRefusal]) -> Vec<String> {
    let mut paths = Vec::new();
    for r in refusals {
        if let Some(p) = r.path.as_ref().filter(|p| !p.is_empty())
            && !paths.contains(p)
        {
            paths.push(p.clone());
        }
    }
    paths
}

#[cfg(test)]
pub(super) fn abandon_reason_for_refusals_for_test(refusals: &[UndoToPointRefusal]) -> (UndoAbandonReason, Option<String>, Vec<String>, Vec<UndoRefusal>) {
    abandon_reason_for_refusals(refusals)
}

#[cfg(test)]
pub(super) fn attention_for_error_for_test(err: &UndoToPointError) -> (UndoAttentionReason, Vec<String>, Vec<UndoRefusal>, String) {
    attention_for_error(err)
}

fn abandon_reason_for_refusals(refusals: &[UndoToPointRefusal]) -> (UndoAbandonReason, Option<String>, Vec<String>, Vec<UndoRefusal>) {
    let is_changed =
        refusals.iter().any(|r| matches!(r.reason, UndoToPointRefusalReason::FileModifiedSinceTurn | UndoToPointRefusalReason::RenameDestinationExists));
    let is_unsupported_fs = refusals.iter().any(|r| matches!(r.reason, UndoToPointRefusalReason::UnsupportedFilesystem));
    let is_unsafe = refusals.iter().any(|r| matches!(r.reason, UndoToPointRefusalReason::UnsafeReplacement));
    let reason = if is_changed {
        UndoAbandonReason::FileChanged
    } else if is_unsupported_fs {
        UndoAbandonReason::UnsupportedFilesystem
    } else if is_unsafe {
        UndoAbandonReason::UnsafeReplacement
    } else {
        UndoAbandonReason::FilesNotRevertable
    };
    let detail = Some(format_refusals(refusals));
    let paths = refusal_paths(refusals);
    let wire_refusals = build_wire_refusals(refusals);
    (reason, detail, paths, wire_refusals)
}

fn attention_for_error(err: &UndoToPointError) -> (UndoAttentionReason, Vec<String>, Vec<UndoRefusal>, String) {
    match err {
        UndoToPointError::RootSubstituted { .. } => (UndoAttentionReason::RootChanged, Vec::new(), Vec::new(), err.to_string()),
        UndoToPointError::CorruptManifest { .. } => (UndoAttentionReason::ManifestCorrupt, Vec::new(), Vec::new(), err.to_string()),
        UndoToPointError::NotFound { .. } => (UndoAttentionReason::ManifestMissing, Vec::new(), Vec::new(), err.to_string()),
        UndoToPointError::Conflict { path, detail } => (UndoAttentionReason::FileConflict, vec![path.clone()], Vec::new(), detail.clone()),
        UndoToPointError::Refused { refusals } => {
            let reason = if refusals.iter().any(|r| matches!(r.reason, UndoToPointRefusalReason::UnsupportedFilesystem)) {
                UndoAttentionReason::UnsupportedFilesystem
            } else if refusals.iter().any(|r| matches!(r.reason, UndoToPointRefusalReason::UnsafeReplacement)) {
                UndoAttentionReason::UnsafeReplacement
            } else if refusals.iter().any(|r| matches!(r.reason, UndoToPointRefusalReason::RootUnavailable | UndoToPointRefusalReason::RootMismatch)) {
                UndoAttentionReason::RootChanged
            } else {
                UndoAttentionReason::FilesNotRevertable
            };
            (reason, refusal_paths(refusals), build_wire_refusals(refusals), format_refusals(refusals))
        }
        UndoToPointError::Io { .. } => (UndoAttentionReason::OperationalError, Vec::new(), Vec::new(), err.to_string()),
    }
}

fn map_work_kind(kind: WorkKind) -> UndoWorkKind {
    match kind {
        WorkKind::AgentTask => UndoWorkKind::AgentTask,
        WorkKind::ShellJob => UndoWorkKind::ShellJob,
    }
}

fn fixed_limitations() -> Vec<UndoLimitation> {
    vec![UndoLimitation::ShellSideEffects, UndoLimitation::ExternalSideEffects, UndoLimitation::GitHistory, UndoLimitation::OutOfWorkspaceChanges]
}

fn map_not_covered_scopes(scopes: &[mixdog_core_api::turn_review::NotCoveredScope]) -> Vec<UndoNotCoveredScope> {
    let mut out = Vec::new();
    for scope in scopes {
        let mapped = match scope {
            mixdog_core_api::turn_review::NotCoveredScope::SharedFolderCommandChanges => {
                Some(UndoNotCoveredScope { scope: UndoNotCoveredScopeKind::CommandChanges, reason: UndoNotCoveredReason::SharedFolder })
            }
            _ => None,
        };
        if let Some(item) = mapped
            && !out.contains(&item)
        {
            out.push(item);
        }
    }
    out
}

fn checkpoints_newest_first(scope: &UndoScope) -> Vec<UndoToPointCheckpoint> {
    let mut out = Vec::new();
    for turn in scope.turns.iter().rev() {
        if let UndoTurnReview::Checkpoint { checkpoint_id, owner } = &turn.review {
            out.push(UndoToPointCheckpoint {
                checkpoint_id: checkpoint_id.clone(),
                owner_session_id: (owner != &scope.thread_id).then(|| owner.as_str().to_owned()),
            });
        }
    }
    out
}

fn collect_affected_turns(scope: &UndoScope, running_turn: Option<&TurnId>) -> Vec<String> {
    let mut turns: Vec<String> = scope.turns.iter().map(|t| t.turn_id.as_str().to_owned()).collect();
    if let Some(rt) = running_turn
        && !turns.iter().any(|t| t == rt.as_str())
    {
        turns.push(rt.as_str().to_owned());
    }
    turns
}

fn collect_stopped_work(directory: &SessionDirectory, thread_id: &ThreadId, affected_turns: &[String], running_turn: Option<&TurnId>) -> UndoStoppedWork {
    let mut stopped = UndoStoppedWork {
        running_turn: running_turn.map(|t| UndoStoppedWorkItem { id: t.as_str().to_owned(), label: "Running turn".to_owned() }),
        agent_tasks: Vec::new(),
        shell_jobs: Vec::new(),
    };
    let affected = if let Some(ctrl) = directory.undo_work() {
        ctrl.query_affected(thread_id.as_str(), affected_turns)
    } else if let Some(prov) = directory.provenance() {
        prov.query_affected(thread_id.as_str(), affected_turns)
    } else {
        Vec::new()
    };
    for rec in affected {
        if rec.state.is_terminal() {
            continue;
        }
        let label =
            rec.label.clone().filter(|s| !s.is_empty()).or_else(|| rec.operation.clone().filter(|s| !s.is_empty())).unwrap_or_else(|| rec.task_id.clone());
        let item = UndoStoppedWorkItem { id: rec.task_id, label };
        match rec.kind {
            WorkKind::AgentTask => stopped.agent_tasks.push(item),
            WorkKind::ShellJob => stopped.shell_jobs.push(item),
        }
    }
    stopped
}

fn preview_file_rank(state: UndoFileState) -> u8 {
    match state {
        UndoFileState::AlreadyReverted => 1,
        UndoFileState::Revertable => 2,
        UndoFileState::NotRevertable => 3,
    }
}

fn aggregate_preview_files(turns: &[UndoTurnFiles]) -> Vec<UndoTurnFile> {
    let mut out: Vec<UndoTurnFile> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    for turn in turns {
        for file in &turn.files {
            let key = mixdog_core_api::turn_review::exact_path_key(&file.path);
            if let Some(&idx) = index_by_key.get(&key) {
                let existing = &mut out[idx];
                let existing_rank = preview_file_rank(existing.state);
                let incoming_rank = preview_file_rank(file.state);
                if incoming_rank > existing_rank {
                    let fallback_old = existing.old_path.clone();
                    *existing = file.clone();
                    if existing.old_path.is_none() {
                        existing.old_path = fallback_old;
                    }
                } else if incoming_rank == existing_rank {
                    if existing.reason.is_none() && file.reason.is_some() {
                        existing.reason = file.reason;
                    }
                    if existing.old_path.is_none() && file.old_path.is_some() {
                        existing.old_path = file.old_path.clone();
                    }
                    existing.force_restorable = existing.force_restorable && file.force_restorable;
                }
            } else {
                index_by_key.insert(key, out.len());
                out.push(file.clone());
            }
        }
    }
    out
}

fn collect_discarded_queued_entries(actor: &UndoActorSnapshot, affected_turns: &[String], cut_ordinal: u64) -> Vec<(String, String)> {
    actor
        .queued_entries
        .iter()
        .filter(|q| is_discarded_queued_entry(&q.qid, &q.entry, affected_turns, cut_ordinal))
        .map(|q| (q.qid.clone(), q.text.clone()))
        .collect()
}

fn collect_discarded_queued_messages(actor: &UndoActorSnapshot, affected_turns: &[String], cut_ordinal: u64) -> UndoDiscardedQueuedMessages {
    let texts: Vec<String> = collect_discarded_queued_entries(actor, affected_turns, cut_ordinal).into_iter().map(|(_, text)| text).collect();
    UndoDiscardedQueuedMessages { count: u32::try_from(texts.len()).unwrap_or(u32::MAX), texts }
}

fn build_preview_response(
    scope: &UndoScope,
    actor: &UndoActorSnapshot,
    review: &UndoToPointPreview,
    affected_turns: &[String],
    stopped_work: UndoStoppedWork,
    preview_token: String,
) -> ThreadUndoPreviewResponse {
    let pending_blocking = actor.undo_in_flight || actor.pending_undo.as_ref().is_some_and(|p| is_blocking(&p.public));
    let cp_by_id: HashMap<&str, _> = review.checkpoints.iter().map(|cp| (cp.checkpoint_id.as_str(), cp)).collect();

    let mut turns = Vec::with_capacity(scope.turns.len() + 1);
    for (idx, turn) in scope.turns.iter().enumerate() {
        let ordinal = Some(u32::try_from(idx + 1).unwrap_or(u32::MAX));
        match &turn.review {
            UndoTurnReview::NoReview(_) => {
                turns.push(UndoTurnFiles { turn_id: turn.turn_id.clone(), ordinal, label: None, state: None, reason: None, files: Vec::new() });
            }
            UndoTurnReview::Checkpoint { checkpoint_id, owner } => {
                if let Some(cp) = cp_by_id.get(checkpoint_id.as_str()) {
                    let files: Vec<UndoTurnFile> = cp
                        .files
                        .iter()
                        .map(|f| UndoTurnFile {
                            path: f.path.clone(),
                            old_path: f.old_path.clone(),
                            state: map_file_state(f.state),
                            reason: f.reason.as_ref().map(map_refusal_reason),
                            force_restorable: f.force_restorable,
                        })
                        .collect();
                    let status_reason = match cp.status.as_str() {
                        "missing" => Some(UndoFileReason::RecordMissing),
                        "inherited" => Some(UndoFileReason::Inherited),
                        "pending" => Some(UndoFileReason::ReviewUnsealed),
                        "unknown" => Some(UndoFileReason::ReviewStateUnknown),
                        _ => None,
                    };
                    let (state, reason) = if let Some(ref r) = cp.turn_reason {
                        (Some(UndoFileState::NotRevertable), Some(map_refusal_reason(r)))
                    } else if let Some(r) = status_reason {
                        (Some(UndoFileState::NotRevertable), Some(r))
                    } else if owner != &scope.thread_id {
                        (Some(UndoFileState::NotRevertable), Some(UndoFileReason::Inherited))
                    } else if let Some(bad) = files.iter().find(|f| f.state == UndoFileState::NotRevertable) {
                        (Some(UndoFileState::NotRevertable), bad.reason)
                    } else if files.iter().any(|f| f.state == UndoFileState::Revertable) {
                        (Some(UndoFileState::Revertable), None)
                    } else if !files.is_empty() {
                        (Some(UndoFileState::AlreadyReverted), None)
                    } else {
                        (None, None)
                    };
                    turns.push(UndoTurnFiles { turn_id: turn.turn_id.clone(), ordinal, label: None, state, reason, files });
                } else {
                    let refusal_reason =
                        review.refusals.iter().find(|r| r.checkpoint_id == *checkpoint_id && r.path.is_none()).map(|r| map_refusal_reason(&r.reason));
                    let reason =
                        refusal_reason.unwrap_or_else(|| if owner != &scope.thread_id { UndoFileReason::Inherited } else { UndoFileReason::RecordMissing });
                    turns.push(UndoTurnFiles {
                        turn_id: turn.turn_id.clone(),
                        ordinal,
                        label: None,
                        state: Some(UndoFileState::NotRevertable),
                        reason: Some(reason),
                        files: Vec::new(),
                    });
                }
            }
        }
    }

    let mut removed_turns = scope.turns.len() as u32;
    if let Some(rt) = &actor.running_turn
        && !scope.turns.iter().any(|t| t.turn_id == *rt)
    {
        removed_turns = removed_turns.saturating_add(1);
        let ordinal = Some(removed_turns);
        let has_unsealed = review.refusals.iter().any(|r| r.reason == UndoToPointRefusalReason::ReviewUnsealed);
        let (state, reason) = if has_unsealed { (Some(UndoFileState::NotRevertable), Some(UndoFileReason::ReviewUnsealed)) } else { (None, None) };
        turns.push(UndoTurnFiles { turn_id: rt.clone(), ordinal, label: None, state, reason, files: Vec::new() });
    }

    let conv_choice = if pending_blocking {
        UndoChoiceAvailability { mode: UndoMode::ConversationOnly, available: false, reasons: vec![UndoChoiceReason::PendingUndo] }
    } else {
        UndoChoiceAvailability { mode: UndoMode::ConversationOnly, available: true, reasons: Vec::new() }
    };

    let hard_refusals: Vec<&UndoToPointRefusal> = review
        .refusals
        .iter()
        .filter(|r| is_whole_op_refusal(r) && !(r.reason == UndoToPointRefusalReason::ReviewUnsealed && actor.running_turn.is_some()))
        .collect();
    let has_excluded_refusals = review.refusals.iter().any(|r| !is_whole_op_refusal(r));

    let files_choice = if pending_blocking {
        UndoChoiceAvailability { mode: UndoMode::ConversationAndFiles, available: false, reasons: vec![UndoChoiceReason::PendingUndo] }
    } else if !hard_refusals.is_empty() {
        let mut reasons = Vec::new();
        let mut push_unique = |r: UndoChoiceReason| {
            if !reasons.contains(&r) {
                reasons.push(r);
            }
        };
        for r in &hard_refusals {
            match r.reason {
                UndoToPointRefusalReason::ReviewUnsealed => push_unique(UndoChoiceReason::ReviewUnsealed),
                UndoToPointRefusalReason::UnsupportedFilesystem => push_unique(UndoChoiceReason::UnsupportedFilesystem),
                UndoToPointRefusalReason::ReviewStateUnknown | UndoToPointRefusalReason::RootUnavailable => {
                    push_unique(UndoChoiceReason::StorageIndeterminate);
                }
                _ => push_unique(UndoChoiceReason::SomeFilesNotRevertable),
            }
        }
        UndoChoiceAvailability { mode: UndoMode::ConversationAndFiles, available: false, reasons }
    } else if actor.running_turn.is_none() && !review.has_file_changes {
        UndoChoiceAvailability { mode: UndoMode::ConversationAndFiles, available: false, reasons: vec![UndoChoiceReason::NoFileChanges] }
    } else if actor.running_turn.is_none() && !review.has_revertable_files {
        let reason = if has_excluded_refusals { UndoChoiceReason::SomeFilesNotRevertable } else { UndoChoiceReason::NoRevertableFiles };
        UndoChoiceAvailability { mode: UndoMode::ConversationAndFiles, available: false, reasons: vec![reason] }
    } else {
        UndoChoiceAvailability { mode: UndoMode::ConversationAndFiles, available: true, reasons: Vec::new() }
    };

    let files = aggregate_preview_files(&turns);
    let discarded_queued_messages = collect_discarded_queued_messages(actor, affected_turns, scope.cut_ordinal);

    ThreadUndoPreviewResponse {
        position: scope.occurrence.position.clone(),
        preview_token,
        removed_turns,
        removed_messages: u32::try_from(scope.cut.messages).unwrap_or(u32::MAX),
        discarded_queued_messages,
        files,
        turns,
        stopped_work,
        fixed_limitations: fixed_limitations(),
        not_covered_scopes: map_not_covered_scopes(&review.not_covered_scopes),
        choices: vec![conv_choice, files_choice],
    }
}

struct ComputedPreview {
    actor: UndoActorSnapshot,
    scope: UndoScope,
    review: UndoToPointPreview,
    checkpoints: Vec<UndoToPointCheckpoint>,
    affected_turns: Vec<String>,
    stopped_work: UndoStoppedWork,
    preview_token: String,
}

impl SessionHandle {
    async fn undo_actor_snapshot(&self) -> Result<UndoActorSnapshot, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.inbox.send(Inbox::UndoSnapshot { tx }).await.map_err(|_| self.closing())?;
        rx.await.map_err(|_| self.closing())
    }

    fn viewer_device(&self, ctx: &mixdog_core_api::call::CallContext) -> Option<String> {
        match &ctx.caller {
            Caller::Connection(connection) => Some(self.deps.devices.describe(*connection).device),
            Caller::Internal(_) => None,
        }
    }

    async fn lookup_committed_undo_op(&self, op_id: &OpId, cancel: &CancellationToken) -> Result<Option<ThreadUndoResponse>, CoreError> {
        use mixdog_store::schema::record::OpState;

        let (store, thread, key) = (self.deps.store.clone(), self.id.clone(), op_id.as_str().to_owned());
        let stored = on_lane_wait(self.deps.lanes.io, cancel, move |lane| store.committed_op(lane, &thread, &key)).await??;
        let Some(stored) = stored else {
            return Ok(None);
        };
        if stored.state == OpState::Fenced {
            return Err(CoreError::OpFenced { op_id: op_id.clone() });
        }
        if stored.method != "thread/undo" {
            return Err(CoreError::OpIdConflict { op_id: op_id.clone() });
        }
        let Some(val) = stored.result else {
            return Ok(None);
        };
        let resp: ThreadUndoResponse =
            serde_json::from_value(val).map_err(|err| CoreError::Internal { incident_id: format!("undo-op-replay: {err}").into() })?;
        Ok(Some(resp))
    }

    async fn compute_undo_preview(&self, position: &str, cancel: &CancellationToken) -> Result<ComputedPreview, CoreError> {
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        let directory = SessionDirectory::over(directory);
        let actor = self.undo_actor_snapshot().await?;
        let scope = match read_undo_scope(&self.deps, &self.id, position, cancel).await? {
            UndoRead::Eligible(scope) => scope,
            UndoRead::Ineligible(reason) => return Err(ineligible_error(&self.id, position, reason)),
        };
        let checkpoints = checkpoints_newest_first(&scope);
        let review = self
            .deps
            .turn_review
            .preview_undo_to_point(UndoToPointPreviewRequest {
                session_id: self.id.as_str().to_owned(),
                checkpoints: checkpoints.clone(),
                worktree_root: actor.cwd.clone(),
            })
            .await
            .map_err(|err| CoreError::Internal { incident_id: format!("undo-preview: {err}").into() })?;
        let affected_turns = collect_affected_turns(&scope, actor.running_turn.as_ref());
        let stopped_work = collect_stopped_work(&directory, &self.id, &affected_turns, actor.running_turn.as_ref());
        let discarded_queued = collect_discarded_queued_entries(&actor, &affected_turns, scope.cut_ordinal);
        let preview_token = compute_preview_token(scope.token.as_str(), &review.change_fingerprint, &actor.stamp, &discarded_queued);
        Ok(ComputedPreview { actor, scope, review, checkpoints, affected_turns, stopped_work, preview_token })
    }

    /// `thread/undo/preview`: read-only plan with scope + turn-review change fingerprint.
    pub(crate) async fn undo_preview(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let params: ThreadUndoPreviewParams =
            serde_json::from_value(req.params).map_err(|error| CoreError::InvalidParams { path: "params".into(), expected: error.to_string().into() })?;
        let computed = self.compute_undo_preview(&params.position, &req.ctx.cancel).await?;
        let response =
            build_preview_response(&computed.scope, &computed.actor, &computed.review, &computed.affected_turns, computed.stopped_work, computed.preview_token);
        Ok(Reply::Value(serde_json::to_value(response).expect("ThreadUndoResponse serializes")))
    }

    /// Build the pre-hydrated prompt offer for the targeted prompt occurrence before cutting history.
    async fn build_prompt_offer(
        &self,
        op_id: &OpId,
        device: &str,
        scope: &UndoScope,
        actor: &UndoActorSnapshot,
        cancel: &CancellationToken,
    ) -> Result<UndoPromptOffer, CoreError> {
        let preview = RewindPreview {
            revision: HistoryRevision { log_id: actor.log_id.clone(), end: actor.acked_end, revision: scope.history_rev },
            item: scope.occurrence.iid.clone(),
            text: scope.occurrence.text.clone(),
        };
        let restore =
            mixdog_rt::Scope::new().cancel(cancel).run(self.rewind_restore(&preview, true)).await.done().ok_or_else(super::seams::turn_read_cancelled)??;
        let mut offer = UndoPromptOffer {
            op_id: op_id.clone(),
            device: device.to_owned(),
            text: scope.occurrence.text.clone(),
            pasted_texts: Default::default(),
            pasted_images: Default::default(),
            attachments: Vec::new(),
            notice: None,
        };
        if let Some(restore) = restore {
            if let Some(v) = restore.get("pastedTexts")
                && let Ok(parsed) = serde_json::from_value(v.clone())
            {
                offer.pasted_texts = parsed;
            }
            if let Some(v) = restore.get("pastedImages")
                && let Ok(parsed) = serde_json::from_value(v.clone())
            {
                offer.pasted_images = parsed;
            }
            if let Some(v) = restore.get("content")
                && let Ok(parsed) = serde_json::from_value(v.clone())
            {
                offer.attachments = parsed;
            }
            offer.notice = restore.get("notice").and_then(Value::as_str).map(str::to_owned);
        }
        Ok(offer)
    }

    /// `thread/undo`: core-owned execute (or tokenless `opId`-only retry of a `NeedsAttention` / settled operation).
    pub(crate) async fn undo_execute(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let params: ThreadUndoParams =
            serde_json::from_value(req.params).map_err(|error| CoreError::InvalidParams { path: "params".into(), expected: error.to_string().into() })?;
        let device = self.canceller_of(&req.ctx);
        let viewer_device = self.viewer_device(&req.ctx);

        // 1. Check for idempotent replay or retry of an existing pending undo first.
        let initial_actor = self.undo_actor_snapshot().await?;
        if let Some(existing) = &initial_actor.pending_undo {
            if existing.public.op_id == params.op_id && !is_blocking(&existing.public) {
                if let Some(receipt) = &existing.public.receipt {
                    let scoped = scope_response_for_device(receipt.clone(), viewer_device.as_deref());
                    return Ok(Reply::Value(serde_json::to_value(scoped).expect("ThreadUndoResponse serializes")));
                }
            }
            if existing.public.op_id == params.op_id && existing.public.phase == PendingUndoPhase::NeedsAttention {
                let (tx, rx) = oneshot::channel();
                self.inbox
                    .send(Inbox::UndoBegin { op_id: params.op_id.clone(), expected_stamp: initial_actor.stamp.clone(), fresh: None, tx })
                    .await
                    .map_err(|_| self.closing())?;
                return match rx.await.map_err(|_| self.closing())?? {
                    UndoBeginOutcome::Retry { durable, cancel, _clear_hold, _flight } => {
                        let resp = drive_undo(&self.id, &self.deps, &self.directory, &self.inbox, durable, DriveMode::Retry, cancel).await?;
                        drop((_clear_hold, _flight));
                        let scoped = scope_response_for_device(resp, viewer_device.as_deref());
                        Ok(Reply::Value(serde_json::to_value(scoped).expect("ThreadUndoResponse serializes")))
                    }
                    UndoBeginOutcome::AlreadySettled(resp) => {
                        let scoped = scope_response_for_device(resp, viewer_device.as_deref());
                        Ok(Reply::Value(serde_json::to_value(scoped).expect("ThreadUndoResponse serializes")))
                    }
                    UndoBeginOutcome::ScopeChanged => Ok(Reply::Value(serde_json::to_value(scope_changed_response()).expect("ThreadUndoResponse serializes"))),
                    UndoBeginOutcome::Started { .. } => unreachable!("fresh was None"),
                };
            }
            if is_blocking(&existing.public) {
                return Err(undo_error(UndoErrorCode::UndoPending, "Another undo operation is already pending on this thread."));
            }
        }
        if initial_actor.undo_in_flight {
            return Err(undo_error(UndoErrorCode::UndoPending, "Another undo operation is already in flight on this thread."));
        }

        // 1b. Same-`opId` replay after a settled receipt was cleared from the header by later work.
        if let Some(resp) = self.lookup_committed_undo_op(&params.op_id, &req.ctx.cancel).await? {
            let scoped = scope_response_for_device(resp, viewer_device.as_deref());
            return Ok(Reply::Value(serde_json::to_value(scoped).expect("ThreadUndoResponse serializes")));
        }

        // 2. Fresh undo requires `position`, `previewToken`, and `mode`.
        let position = params
            .position
            .ok_or_else(|| CoreError::InvalidParams { path: "position".into(), expected: "position is required when starting a new undo".into() })?;
        let preview_token = params
            .preview_token
            .ok_or_else(|| CoreError::InvalidParams { path: "previewToken".into(), expected: "previewToken is required when starting a new undo".into() })?;
        let mode = params.mode.ok_or_else(|| CoreError::InvalidParams { path: "mode".into(), expected: "mode is required when starting a new undo".into() })?;

        let computed = self.compute_undo_preview(&position, &req.ctx.cancel).await?;
        if computed.actor.has_unsaved_history || computed.actor.history_rev != computed.scope.history_rev || computed.preview_token != preview_token {
            return Ok(Reply::Value(serde_json::to_value(scope_changed_response()).expect("ThreadUndoResponse serializes")));
        }

        // 3. In `conversationAndFiles` mode, refuse immediately if preview already shows a
        //    whole-operation refusal (e.g. unavailable root, missing record) or no revertable files
        //    (unless the caller opted to force-restore at least one force-restorable hand-edited file).
        let force_keys: std::collections::HashSet<String> = params
            .force_paths
            .iter()
            .map(|p| {
                let norm = p.replace('\\', "/");
                let trimmed = norm.strip_prefix("./").unwrap_or(&norm);
                mixdog_core_api::turn_review::exact_path_key(trimmed)
            })
            .collect();
        let is_selected_forceable = |f: &mixdog_core_api::turn_review::UndoPreviewFile| {
            f.force_restorable && (params.force_all_modified || force_keys.contains(&mixdog_core_api::turn_review::exact_path_key(&f.path)))
        };
        if mode == UndoMode::ConversationAndFiles {
            let hard_refusals: Vec<UndoToPointRefusal> = computed
                .review
                .refusals
                .iter()
                .filter(|r| is_whole_op_refusal(r) && !(r.reason == UndoToPointRefusalReason::ReviewUnsealed && computed.actor.running_turn.is_some()))
                .cloned()
                .collect();
            if !hard_refusals.is_empty() {
                let (reason, detail, paths, refusals) = abandon_reason_for_refusals(&hard_refusals);
                return Ok(Reply::Value(
                    serde_json::to_value(abandoned_response(reason, detail, paths, refusals, Vec::new())).expect("ThreadUndoResponse serializes"),
                ));
            }
            let has_selected_forceable = computed.review.checkpoints.iter().any(|cp| cp.files.iter().any(&is_selected_forceable));
            if computed.actor.running_turn.is_none()
                && (!computed.review.has_file_changes || (!computed.review.has_revertable_files && !has_selected_forceable))
            {
                let excluded: Vec<UndoToPointRefusal> = computed.review.refusals.iter().filter(|r| !is_whole_op_refusal(r)).cloned().collect();
                if !excluded.is_empty() {
                    let (reason, detail, paths, refusals) = abandon_reason_for_refusals(&excluded);
                    return Ok(Reply::Value(
                        serde_json::to_value(abandoned_response(reason, detail, paths, refusals, Vec::new())).expect("ThreadUndoResponse serializes"),
                    ));
                }
                let reason = if !computed.review.has_file_changes { UndoAbandonReason::NoFileChanges } else { UndoAbandonReason::NoRevertableFiles };
                return Ok(Reply::Value(
                    serde_json::to_value(abandoned_response(reason, None, Vec::new(), Vec::new(), Vec::new())).expect("ThreadUndoResponse serializes"),
                ));
            }
        }

        // 4. Pre-hydrate restored prompt and read previous item/turn id before touching anything.
        let restored_prompt = self.build_prompt_offer(&params.op_id, &device, &computed.scope, &computed.actor, &req.ctx.cancel).await?;
        let (previous_iid, previous_turn_id) = match self.stored_rewind(computed.scope.occurrence.iid.as_str(), &req.ctx.cancel).await? {
            Some((stored, prev_iid)) => {
                let prev_turn = stored.previous.as_ref().and_then(|r| r.turn.as_ref()).map(|t| t.as_str().to_owned()).filter(|s| !s.is_empty());
                (prev_iid, prev_turn)
            }
            None => (None, None),
        };

        let mut removed_turns = computed.scope.turns.len() as u32;
        if let Some(rt) = &computed.actor.running_turn
            && !computed.scope.turns.iter().any(|t| t.turn_id == *rt)
        {
            removed_turns = removed_turns.saturating_add(1);
        }

        let affected_paths = if mode == UndoMode::ConversationAndFiles {
            let mut seen = std::collections::HashSet::new();
            let mut paths = Vec::new();
            for cp in &computed.review.checkpoints {
                for f in &cp.files {
                    if (f.state == UndoPreviewFileState::Revertable || is_selected_forceable(f))
                        && !f.path.is_empty()
                        && seen.insert(mixdog_core_api::turn_review::exact_path_key(&f.path))
                    {
                        paths.push(f.path.clone());
                    }
                }
            }
            paths
        } else {
            Vec::new()
        };

        let prior_forced_files = live_prior_forced_files(&self.id, &self.deps, computed.actor.pending_undo.as_ref()).await;
        let mut prior_forced_cuts = std::collections::BTreeMap::new();
        let mut prior_older_checkpoints = std::collections::BTreeMap::new();
        if let Some(existing) = computed.actor.pending_undo.as_ref() {
            for entry in &prior_forced_files {
                let key = mixdog_core_api::turn_review::exact_path_key(&entry.path);
                let cut = existing.forced_cut(&key);
                let older: Vec<String> = computed
                    .scope
                    .turns
                    .iter()
                    .filter(|turn| turn.first_ordinal < cut)
                    .filter_map(|turn| match &turn.review {
                        UndoTurnReview::Checkpoint { checkpoint_id, .. } => Some(checkpoint_id.clone()),
                        UndoTurnReview::NoReview(_) => None,
                    })
                    .collect();
                if !older.is_empty() {
                    prior_older_checkpoints.insert(key.clone(), older);
                }
                prior_forced_cuts.insert(key, cut);
            }
        }

        let durable = DurablePendingUndo {
            public: PendingUndoState {
                op_id: params.op_id.clone(),
                position: computed.scope.occurrence.position.clone(),
                mode,
                phase: PendingUndoPhase::Stopping,
                started_at: Some(self.deps.clock.now_ms()),
                receipt: None,
            },
            preview_token,
            device,
            history_rev: computed.scope.history_rev,
            cut_ordinal: computed.scope.cut_ordinal,
            target_iid: computed.scope.occurrence.iid.as_str().to_owned(),
            target_text: computed.scope.occurrence.text.clone(),
            removed_turns,
            removed_messages: u32::try_from(computed.scope.cut.messages).unwrap_or(u32::MAX),
            reverted_files: 0,
            previous_iid,
            previous_turn_id,
            affected_turns: computed.affected_turns,
            checkpoints: computed.checkpoints,
            affected_paths,
            excluded_paths: Vec::new(),
            excluded_refusals: Vec::new(),
            not_covered_scopes: if mode == UndoMode::ConversationAndFiles { map_not_covered_scopes(&computed.review.not_covered_scopes) } else { Vec::new() },
            worktree_root: computed.actor.cwd,
            force_all_modified: mode == UndoMode::ConversationAndFiles && params.force_all_modified,
            force_paths: if mode == UndoMode::ConversationAndFiles { params.force_paths } else { Vec::new() },
            forced_files: Vec::new(),
            prior_forced_files,
            prior_forced_cuts,
            prior_older_checkpoints,
            files_prepared: false,
            conversation_cut: false,
            preserve_op_dir: false,
            restored_prompt: Some(restored_prompt),
        };

        // 5. Atomically persist Phase `Stopping` and claim single-flight lock + `ClearHold`.
        let (tx, rx) = oneshot::channel();
        self.inbox
            .send(Inbox::UndoBegin { op_id: params.op_id, expected_stamp: computed.actor.stamp, fresh: Some(Box::new(durable)), tx })
            .await
            .map_err(|_| self.closing())?;

        match rx.await.map_err(|_| self.closing())?? {
            UndoBeginOutcome::Started { durable, cancel, _clear_hold, _flight } => {
                let resp = drive_undo(&self.id, &self.deps, &self.directory, &self.inbox, durable, DriveMode::Fresh, cancel).await?;
                drop((_clear_hold, _flight));
                let scoped = scope_response_for_device(resp, viewer_device.as_deref());
                Ok(Reply::Value(serde_json::to_value(scoped).expect("ThreadUndoResponse serializes")))
            }
            UndoBeginOutcome::AlreadySettled(resp) => {
                let scoped = scope_response_for_device(resp, viewer_device.as_deref());
                Ok(Reply::Value(serde_json::to_value(scoped).expect("ThreadUndoResponse serializes")))
            }
            UndoBeginOutcome::ScopeChanged => Ok(Reply::Value(serde_json::to_value(scope_changed_response()).expect("ThreadUndoResponse serializes"))),
            UndoBeginOutcome::Retry { .. } => unreachable!("fresh was Some"),
        }
    }

    /// `thread/undo/abandon`: before the conversation is cut, explicitly abandon a pending undo in
    /// `NeedsAttention` or any blocking pre-cut phase — rolling back only unchanged files this undo
    /// installed, leaving user-modified files untouched and listed in the `abandoned` receipt,
    /// keeping conversation history uncut, and clearing the pending lock. After the conversation is
    /// cut, when in `NeedsAttention`, unlocks the thread by keeping the conversation cut, accepting
    /// the workspace as-is, reporting unreverted/unknown files on the `committed` receipt, and
    /// preserving the operation directory on disk.
    pub(crate) async fn undo_abandon(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let params: ThreadUndoAbandonParams =
            serde_json::from_value(req.params).map_err(|error| CoreError::InvalidParams { path: "params".into(), expected: error.to_string().into() })?;
        let viewer_device = self.viewer_device(&req.ctx);

        loop {
            let (tx, rx) = oneshot::channel();
            self.inbox.send(Inbox::UndoAbandonBegin { op_id: params.op_id.clone(), tx }).await.map_err(|_| self.closing())?;

            match rx.await.map_err(|_| self.closing())?? {
                UndoAbandonBeginOutcome::WaitFlight(wait) => {
                    let _ = wait.await;
                }
                UndoAbandonBeginOutcome::AlreadySettled(resp) => {
                    let scoped = scope_response_for_device(resp, viewer_device.as_deref());
                    return Ok(Reply::Value(serde_json::to_value(scoped).expect("ThreadUndoResponse serializes")));
                }
                UndoAbandonBeginOutcome::NotPending => {
                    if let Some(resp) = self.lookup_committed_undo_op(&params.op_id, &req.ctx.cancel).await? {
                        let scoped = scope_response_for_device(resp, viewer_device.as_deref());
                        return Ok(Reply::Value(serde_json::to_value(scoped).expect("ThreadUndoResponse serializes")));
                    }
                    return Err(undo_error(UndoErrorCode::UndoNotPending, "No pending undo operation matches this opId."));
                }
                UndoAbandonBeginOutcome::Claimed { mut durable, _clear_hold, _flight } => {
                    let resp = abandon_explicit(&self.id, &self.deps, &self.inbox, &mut durable).await?;
                    drop((_clear_hold, _flight));
                    let scoped = scope_response_for_device(resp, viewer_device.as_deref());
                    return Ok(Reply::Value(serde_json::to_value(scoped).expect("ThreadUndoResponse serializes")));
                }
            }
        }
    }
}

// ── State machine driver (Execute, Retry, Abandon, and Crash Recovery) ─────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DriveMode {
    Fresh,
    Retry,
    CrashRecovery,
}

enum DriveFailure {
    /// Cancelled in-process by an explicit `thread/undo/abandon`.
    CancelledByAbandon,
    /// Test-only injected crash simulating abrupt process death at a durable boundary.
    #[cfg(test)]
    InjectedCrash(CoreError),
    /// Any operational error inside the driver; converted into durable `NeedsAttention`.
    Operational(CoreError),
}

impl From<CoreError> for DriveFailure {
    fn from(err: CoreError) -> Self {
        Self::Operational(err)
    }
}

macro_rules! maybe_crash_drive {
    ($thread_id:expr, $op_id:expr, $point:ident) => {{
        #[cfg(test)]
        if let Err(err) = check_crash($thread_id, $op_id, UndoCrashPoint::$point) {
            return Err(DriveFailure::InjectedCrash(err));
        }
        #[cfg(not(test))]
        let _ = ($thread_id, $op_id);
    }};
}

fn scope_changed_response() -> ThreadUndoResponse {
    ThreadUndoResponse {
        outcome: UndoOutcome::ScopeChanged,
        removed_turns: 0,
        removed_messages: 0,
        reverted_files: 0,
        cut_position: None,
        restored_prompt: None,
        unreverted_paths: Vec::new(),
        unreverted_refusals: Vec::new(),
        files_state_unknown: false,
        not_covered_scopes: Vec::new(),
        forced_files: Vec::new(),
    }
}

async fn live_prior_forced_files(thread_id: &ThreadId, deps: &Arc<SessionDeps>, existing: Option<&DurablePendingUndo>) -> Vec<UndoForcedFile> {
    let Some(prior) = existing.and_then(|d| d.public.receipt.as_ref()).map(|r| r.forced_files.as_slice()).filter(|f| !f.is_empty()) else {
        return Vec::new();
    };
    let mut cache: std::collections::HashMap<String, Option<mixdog_core_api::turn_review::Reply>> = std::collections::HashMap::new();
    let mut live = Vec::new();
    for entry in prior {
        if entry.checkpoints.is_empty() {
            continue;
        }
        let key = mixdog_core_api::turn_review::exact_path_key(&entry.path);
        let mut any_reverted = false;
        let mut any_indeterminate = false;
        let mut any_unavailable = false;
        for cp in &entry.checkpoints {
            let reply_opt = if let Some(cached) = cache.get(cp) {
                cached.as_ref()
            } else {
                let fetched = deps
                    .turn_review
                    .turn_changes(thread_id.as_str(), mixdog_core_api::turn_review::ChangesRead { checkpoint_id: cp.clone(), patch: false, file: None })
                    .await
                    .ok();
                cache.insert(cp.clone(), fetched);
                cache.get(cp).and_then(Option::as_ref)
            };
            let Some(reply) = reply_opt else {
                any_indeterminate = true;
                break;
            };
            match reply.get("status").and_then(Value::as_str) {
                Some("missing" | "none") => {
                    any_unavailable = true;
                    break;
                }
                Some("ready") => {
                    let file = reply.get("files").and_then(Value::as_array).and_then(|files| {
                        files.iter().find(|f| f.get("path").and_then(Value::as_str).is_some_and(|p| mixdog_core_api::turn_review::exact_path_key(p) == key))
                    });
                    match file.and_then(|f| f.get("state").and_then(Value::as_str)) {
                        Some("reverted") => any_reverted = true,
                        Some("applied") => {}
                        _ => {
                            any_unavailable = true;
                            break;
                        }
                    }
                }
                _ => {
                    any_indeterminate = true;
                    break;
                }
            }
        }
        if !any_unavailable && (any_reverted || any_indeterminate) {
            live.push(entry.clone());
        }
    }
    live
}

fn abandoned_response(
    reason: UndoAbandonReason,
    detail: Option<String>,
    paths: Vec<String>,
    refusals: Vec<UndoRefusal>,
    forced_files: Vec<UndoForcedFile>,
) -> ThreadUndoResponse {
    ThreadUndoResponse {
        outcome: UndoOutcome::Abandoned { reason, detail, paths, refusals },
        removed_turns: 0,
        removed_messages: 0,
        reverted_files: 0,
        cut_position: None,
        restored_prompt: None,
        unreverted_paths: Vec::new(),
        unreverted_refusals: Vec::new(),
        files_state_unknown: false,
        not_covered_scopes: Vec::new(),
        forced_files,
    }
}

fn needs_attention_response(
    reason: UndoAttentionReason,
    paths: Vec<String>,
    refusals: Vec<UndoRefusal>,
    jobs: Vec<UndoAttentionJob>,
    detail: Option<String>,
) -> ThreadUndoResponse {
    let job_ids = jobs.iter().map(|j| j.id.clone()).collect();
    ThreadUndoResponse {
        outcome: UndoOutcome::NeedsAttention { reason, paths, refusals, job_ids, jobs, detail },
        removed_turns: 0,
        removed_messages: 0,
        reverted_files: 0,
        cut_position: None,
        restored_prompt: None,
        unreverted_paths: Vec::new(),
        unreverted_refusals: Vec::new(),
        files_state_unknown: false,
        not_covered_scopes: Vec::new(),
        forced_files: Vec::new(),
    }
}

fn committed_response(durable: &DurablePendingUndo) -> ThreadUndoResponse {
    committed_response_with_unreverted(durable, durable.excluded_paths.clone(), durable.excluded_refusals.clone(), false)
}

fn committed_response_with_unreverted(
    durable: &DurablePendingUndo,
    unreverted_paths: Vec<String>,
    unreverted_refusals: Vec<UndoRefusal>,
    files_state_unknown: bool,
) -> ThreadUndoResponse {
    let cut_position = Some(UndoCutPosition {
        after_item_id: durable.previous_iid.as_deref().map(ItemId::from),
        after_turn_id: durable.previous_turn_id.as_deref().map(TurnId::from),
    });
    let affected_keys: std::collections::HashSet<String> = durable.affected_paths.iter().map(|p| mixdog_core_api::turn_review::exact_path_key(p)).collect();
    let forced_files = if files_state_unknown {
        durable.prior_forced_files.iter().filter(|f| !affected_keys.contains(&mixdog_core_api::turn_review::exact_path_key(&f.path))).cloned().collect()
    } else {
        let source = if durable.files_prepared { &durable.forced_files } else { &durable.prior_forced_files };
        let unreverted_keys: std::collections::HashSet<String> = unreverted_paths.iter().map(|p| mixdog_core_api::turn_review::exact_path_key(p)).collect();
        source
            .iter()
            .filter(|f| {
                let key = mixdog_core_api::turn_review::exact_path_key(&f.path);
                !(unreverted_keys.contains(&key) && affected_keys.contains(&key))
            })
            .cloned()
            .collect()
    };
    ThreadUndoResponse {
        outcome: UndoOutcome::Committed,
        removed_turns: durable.removed_turns,
        removed_messages: durable.removed_messages,
        reverted_files: durable.reverted_files,
        cut_position,
        restored_prompt: durable.restored_prompt.clone(),
        unreverted_paths,
        unreverted_refusals,
        files_state_unknown,
        not_covered_scopes: durable.not_covered_scopes.clone(),
        forced_files,
    }
}

async fn persist_state(inbox: &mpsc::Sender<Inbox>, durable: Option<DurablePendingUndo>, op_result: Option<(OpId, Value)>) -> Result<(), CoreError> {
    persist_state_with_guard(inbox, durable, op_result, None).await
}

async fn persist_state_with_guard(
    inbox: &mpsc::Sender<Inbox>,
    durable: Option<DurablePendingUndo>,
    op_result: Option<(OpId, Value)>,
    expected_op_id: Option<OpId>,
) -> Result<(), CoreError> {
    let (tx, rx) = oneshot::channel();
    inbox
        .send(Inbox::UndoPersistState { durable: durable.map(Box::new), op_result, expected_op_id, tx })
        .await
        .map_err(|_| CoreError::ThreadClosing { thread_id: ThreadId::from("") })?;
    rx.await.map_err(|_| CoreError::ThreadClosing { thread_id: ThreadId::from("") })?
}

async fn persist_abandoned_receipt(
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
    reason: UndoAbandonReason,
    detail: Option<String>,
    paths: Vec<String>,
    refusals: Vec<UndoRefusal>,
) -> Result<ThreadUndoResponse, CoreError> {
    let resp = abandoned_response(reason, detail, paths, refusals, durable.prior_forced_files.clone());
    durable.public.phase = PendingUndoPhase::Abandoning;
    durable.public.receipt = Some(resp.clone());
    let op_res = serde_json::to_value(&resp).ok().map(|v| (durable.public.op_id.clone(), v));
    persist_state(inbox, Some(durable.clone()), op_res).await?;
    Ok(resp)
}

async fn append_work_stop(inbox: &mpsc::Sender<Inbox>, sid: String, body: Value) -> Result<(), CoreError> {
    let (tx, rx) = oneshot::channel();
    inbox.send(Inbox::UndoAppendWorkStop { sid, body, tx }).await.map_err(|_| CoreError::ThreadClosing { thread_id: ThreadId::from("") })?;
    rx.await.map_err(|_| CoreError::ThreadClosing { thread_id: ThreadId::from("") })?
}

async fn wait_writes_landed(inbox: &mpsc::Sender<Inbox>) -> Result<(), CoreError> {
    let (tx, rx) = oneshot::channel();
    inbox.send(Inbox::WritesLanded { tx }).await.map_err(|_| CoreError::ThreadClosing { thread_id: ThreadId::from("") })?;
    let _ = rx.await;
    Ok(())
}

async fn commit_cut_and_receipt(inbox: &mpsc::Sender<Inbox>, durable: DurablePendingUndo, skip_rewind: bool) -> Result<(), CoreError> {
    let (tx, rx) = oneshot::channel();
    inbox
        .send(Inbox::UndoCommitCut { durable: Box::new(durable), skip_rewind, tx })
        .await
        .map_err(|_| CoreError::ThreadClosing { thread_id: ThreadId::from("") })?;
    rx.await.map_err(|_| CoreError::ThreadClosing { thread_id: ThreadId::from("") })?
}

async fn set_needs_attention(
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
    reason: UndoAttentionReason,
    paths: Vec<String>,
    refusals: Vec<UndoRefusal>,
    jobs: Vec<UndoAttentionJob>,
    detail: Option<String>,
) -> Result<ThreadUndoResponse, CoreError> {
    set_needs_attention_with_guard(inbox, durable, reason, paths, refusals, jobs, detail, None).await
}

#[allow(clippy::too_many_arguments)]
async fn set_needs_attention_with_guard(
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
    reason: UndoAttentionReason,
    paths: Vec<String>,
    refusals: Vec<UndoRefusal>,
    jobs: Vec<UndoAttentionJob>,
    detail: Option<String>,
    expected_op_id: Option<OpId>,
) -> Result<ThreadUndoResponse, CoreError> {
    let resp = needs_attention_response(reason, paths, refusals, jobs, detail);
    durable.public.phase = PendingUndoPhase::NeedsAttention;
    durable.public.receipt = Some(resp.clone());
    persist_state_with_guard(inbox, Some(durable.clone()), None, expected_op_id).await?;
    Ok(resp)
}

fn manifest_was_known(durable: &DurablePendingUndo) -> bool {
    durable.files_prepared
        || matches!(
            durable.public.receipt.as_ref().map(|r| &r.outcome),
            Some(UndoOutcome::NeedsAttention { reason: UndoAttentionReason::ManifestMissing | UndoAttentionReason::ManifestCorrupt, .. })
        )
}

/// Determine whether `Record::Rewind` for `durable` has already committed from durable state
/// (`durable.conversation_cut` or the committed op record written in the same atomic unit), never
/// by guessing from transcript scope shape.
async fn target_already_cut(deps: &Arc<SessionDeps>, thread_id: &ThreadId, durable: &DurablePendingUndo) -> Result<bool, CoreError> {
    if durable.conversation_cut {
        return Ok(true);
    }
    let (store, thread, op_id) = (deps.store.clone(), thread_id.clone(), durable.public.op_id.as_str().to_owned());
    let cancel = CancellationToken::new();
    let stored = on_lane_wait(deps.lanes.io, &cancel, move |lane| store.committed_op(lane, &thread, &op_id)).await??;
    let Some(stored) = stored else {
        return Ok(false);
    };
    if stored.state == mixdog_store::schema::record::OpState::Fenced || stored.method != "thread/undo" {
        return Ok(false);
    }
    let Some(val) = stored.result else {
        return Ok(false);
    };
    let resp: ThreadUndoResponse =
        serde_json::from_value(val).map_err(|err| CoreError::Internal { incident_id: format!("undo-cut-check-decode: {err}").into() })?;
    Ok(resp.outcome == UndoOutcome::Committed)
}

fn attention_receipt_paths(durable: &DurablePendingUndo) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(UndoOutcome::NeedsAttention { paths, refusals, .. }) = durable.public.receipt.as_ref().map(|r| &r.outcome) {
        for p in paths {
            if !p.is_empty() && !out.contains(p) {
                out.push(p.clone());
            }
        }
        for r in refusals {
            for p in &r.paths {
                if !p.is_empty() && !out.contains(p) {
                    out.push(p.clone());
                }
            }
        }
    }
    out
}

/// Post-cut `NeedsAttention` unlock exit: keeps the conversation cut, accepts the workspace as-is
/// without modifying or rolling back any files, records unreverted (or unknown-state) paths on the
/// `Committed` receipt, keeps the operation directory on disk (`preserve_op_dir = true`), and
/// unlocks the thread.
async fn unlock_post_cut_needs_attention(
    thread_id: &ThreadId,
    deps: &Arc<SessionDeps>,
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
) -> Result<ThreadUndoResponse, CoreError> {
    let op_id = durable.public.op_id.as_str().to_owned();
    let mut unreverted_paths = Vec::new();
    let mut files_state_unknown = false;
    let mut reverted_files = 0u32;
    let push_unique = |out: &mut Vec<String>, path: &str| {
        if !path.is_empty() && !out.iter().any(|existing| existing == path) {
            out.push(path.to_owned());
        }
    };
    if durable.public.mode == UndoMode::ConversationAndFiles && (durable.files_prepared || !durable.affected_paths.is_empty()) {
        match deps.turn_review.classify_undo_to_point(thread_id.as_str(), &op_id).await {
            Ok(class) => {
                if !class.root_matches {
                    files_state_unknown = true;
                    for p in &class.paths {
                        push_unique(&mut unreverted_paths, &p.path);
                    }
                    for p in &durable.affected_paths {
                        push_unique(&mut unreverted_paths, p);
                    }
                    for p in attention_receipt_paths(durable) {
                        push_unique(&mut unreverted_paths, &p);
                    }
                } else {
                    let mut settled_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
                    for p in class.paths {
                        match p.class {
                            UndoPathClass::Desired => {
                                reverted_files = reverted_files.saturating_add(1);
                                settled_keys.insert(mixdog_core_api::turn_review::exact_path_key(&p.path));
                            }
                            UndoPathClass::NoOp => {
                                settled_keys.insert(mixdog_core_api::turn_review::exact_path_key(&p.path));
                            }
                            _ => {
                                push_unique(&mut unreverted_paths, &p.path);
                            }
                        }
                    }
                    for p in attention_receipt_paths(durable) {
                        if !settled_keys.contains(&mixdog_core_api::turn_review::exact_path_key(&p)) {
                            push_unique(&mut unreverted_paths, &p);
                        }
                    }
                }
            }
            Err(_) => {
                files_state_unknown = true;
                for p in &durable.affected_paths {
                    push_unique(&mut unreverted_paths, p);
                }
                for p in attention_receipt_paths(durable) {
                    push_unique(&mut unreverted_paths, &p);
                }
            }
        }
    } else {
        for p in attention_receipt_paths(durable) {
            push_unique(&mut unreverted_paths, &p);
        }
    }
    for p in &durable.excluded_paths {
        push_unique(&mut unreverted_paths, p);
    }

    let mut committing = durable.clone();
    committing.reverted_files = reverted_files;
    committing.conversation_cut = true;
    committing.preserve_op_dir = true;
    let resp = committed_response_with_unreverted(&committing, unreverted_paths, durable.excluded_refusals.clone(), files_state_unknown);
    committing.public.phase = PendingUndoPhase::Installing;
    committing.public.receipt = Some(resp.clone());
    let op_res = serde_json::to_value(&resp).ok().map(|v| (committing.public.op_id.clone(), v));
    persist_state(inbox, Some(committing.clone()), op_res).await?;
    *durable = committing;
    Ok(resp)
}

/// Explicit user-requested abandon (`thread/undo/abandon`): before the conversation is cut, rolls
/// back unchanged files this undo installed and settles `Abandoned` (unlocking the thread). After
/// the conversation is cut, when in `NeedsAttention`, unlocks by keeping the conversation cut,
/// accepting workspace bytes as-is, listing unreverted paths, and keeping the op dir on disk.
async fn abandon_explicit(
    thread_id: &ThreadId,
    deps: &Arc<SessionDeps>,
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
) -> Result<ThreadUndoResponse, CoreError> {
    let already_cut = match target_already_cut(deps, thread_id, durable).await {
        Ok(cut) => cut,
        Err(err) => {
            let (paths, refusals, jobs, prior_detail) = match durable.public.receipt.as_ref().map(|r| &r.outcome) {
                Some(UndoOutcome::NeedsAttention { paths, refusals, jobs, detail, .. }) => (paths.clone(), refusals.clone(), jobs.clone(), detail.clone()),
                _ => (Vec::new(), Vec::new(), Vec::new(), None),
            };
            let detail = match prior_detail.filter(|s| !s.is_empty()) {
                Some(prev) => format!("failed to verify whether conversation history was cut: {err} (prior attention: {prev})"),
                None => format!("failed to verify whether conversation history was cut: {err}"),
            };
            return set_needs_attention(inbox, durable, UndoAttentionReason::OperationalError, paths, refusals, jobs, Some(detail)).await;
        }
    };
    if already_cut {
        if durable.public.phase == PendingUndoPhase::NeedsAttention {
            return unlock_post_cut_needs_attention(thread_id, deps, inbox, durable).await;
        }
        return Err(undo_error(UndoErrorCode::UndoAlreadyCut, "Cannot abandon an undo after conversation history has been cut; retry to finish settlement."));
    }
    let op_id = durable.public.op_id.as_str().to_owned();
    let manifest_known = manifest_was_known(durable);
    if durable.public.phase != PendingUndoPhase::Abandoning {
        durable.public.phase = PendingUndoPhase::Abandoning;
        durable.public.receipt = None;
        persist_state(inbox, Some(durable.clone()), None).await?;
    }
    // Seal any stopped turn whose background seal was deferred to undo's stopping phase.
    let _ = deps.turn_review.complete_turn(thread_id.as_str(), None).await;

    if durable.public.mode == UndoMode::ConversationAndFiles {
        match deps.turn_review.rollback_undo_to_point(thread_id.as_str(), &op_id).await {
            Ok(outcome) => {
                let stuck: Vec<String> = outcome
                    .paths
                    .iter()
                    .filter_map(|p| matches!(p.status, UndoRollbackPathStatus::SkippedThirdVersion { .. }).then(|| p.path.clone()))
                    .collect();
                if outcome.clean && stuck.is_empty() {
                    let resp = persist_abandoned_receipt(inbox, durable, UndoAbandonReason::UserAbandoned, None, Vec::new(), Vec::new()).await?;
                    match deps.turn_review.reclaim_undo_to_point(thread_id.as_str(), &op_id, UndoReclaimTarget::Restored).await {
                        Ok(reclaimed) if reclaimed.workspace_verified && reclaimed.preserved_artifacts.is_empty() => {
                            return Ok(resp);
                        }
                        Ok(reclaimed) => {
                            let paths = if !reclaimed.preserved_artifacts.is_empty() {
                                reclaimed.preserved_artifacts
                            } else {
                                collect_classified_paths(thread_id, deps, &op_id).await
                            };
                            let updated = abandoned_response(
                                UndoAbandonReason::UserAbandoned,
                                Some("workspace could not be verified restored; recovery data preserved".to_owned()),
                                paths,
                                Vec::new(),
                                durable.prior_forced_files.clone(),
                            );
                            durable.public.phase = PendingUndoPhase::Abandoning;
                            durable.public.receipt = Some(updated.clone());
                            persist_state(inbox, Some(durable.clone()), None).await?;
                            return Ok(updated);
                        }
                        Err(err) => {
                            let (reason, mut paths, refusals, detail) = attention_for_error(&err);
                            if paths.is_empty() {
                                paths = collect_classified_paths(thread_id, deps, &op_id).await;
                            }
                            return set_needs_attention(inbox, durable, reason, paths, refusals, Vec::new(), Some(detail)).await;
                        }
                    }
                }
                let detail = outcome
                    .paths
                    .iter()
                    .find_map(|p| match &p.status {
                        UndoRollbackPathStatus::SkippedThirdVersion { detail } => Some(detail.clone()),
                        _ => None,
                    })
                    .or_else(|| Some("rollback could not restore every file without overwriting external changes".to_owned()));
                // Skip reclaim so the operation directory stays on disk while the workspace is not verified restored.
                return persist_abandoned_receipt(inbox, durable, UndoAbandonReason::UserAbandoned, detail, stuck, Vec::new()).await;
            }
            Err(UndoToPointError::NotFound { .. }) => {
                if !manifest_known {
                    let resp = persist_abandoned_receipt(inbox, durable, UndoAbandonReason::UserAbandoned, None, Vec::new(), Vec::new()).await?;
                    let _ = deps.turn_review.reclaim_undo_to_point(thread_id.as_str(), &op_id, UndoReclaimTarget::Restored).await;
                    return Ok(resp);
                }
                return set_needs_attention(
                    inbox,
                    durable,
                    UndoAttentionReason::ManifestMissing,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Some("undo manifest is missing; cannot verify workspace is restored".to_owned()),
                )
                .await;
            }
            Err(err) => {
                let (reason, mut paths, refusals, detail) = attention_for_error(&err);
                if paths.is_empty() {
                    paths = collect_classified_paths(thread_id, deps, &op_id).await;
                }
                return set_needs_attention(inbox, durable, reason, paths, refusals, Vec::new(), Some(detail)).await;
            }
        }
    }

    persist_abandoned_receipt(inbox, durable, UndoAbandonReason::UserAbandoned, None, Vec::new(), Vec::new()).await
}

/// Complete automatic rollback of a prepared file undo and persist a settled `Abandoned` receipt on
/// clean rollback, or move to `NeedsAttention` if a touched file was externally modified.
#[allow(clippy::too_many_arguments)]
async fn abandon_with_rollback(
    thread_id: &ThreadId,
    deps: &Arc<SessionDeps>,
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
    reason: UndoAbandonReason,
    detail: Option<String>,
    paths: Vec<String>,
    refusals: Vec<UndoRefusal>,
    already_abandoning: bool,
) -> Result<ThreadUndoResponse, DriveFailure> {
    let op_id = durable.public.op_id.as_str().to_owned();
    let manifest_known = manifest_was_known(durable);
    if !already_abandoning {
        durable.public.phase = PendingUndoPhase::Abandoning;
        durable.public.receipt = None;
        persist_state(inbox, Some(durable.clone()), None).await?;
        maybe_crash_drive!(thread_id.as_str(), &op_id, AfterAbandoningPersisted);
    }

    if durable.public.mode == UndoMode::ConversationAndFiles {
        match deps.turn_review.rollback_undo_to_point(thread_id.as_str(), &op_id).await {
            Ok(outcome) => {
                let stuck: Vec<String> = outcome
                    .paths
                    .iter()
                    .filter_map(|p| matches!(p.status, UndoRollbackPathStatus::SkippedThirdVersion { .. }).then(|| p.path.clone()))
                    .collect();
                if outcome.clean && stuck.is_empty() {
                    maybe_crash_drive!(thread_id.as_str(), &op_id, AfterRollbackBeforeAbandonedReceipt);
                    let resp = persist_abandoned_receipt(inbox, durable, reason, detail, paths, refusals).await?;
                    maybe_crash_drive!(thread_id.as_str(), &op_id, AfterAbandonedReceiptBeforeReclaim);
                    match deps.turn_review.reclaim_undo_to_point(thread_id.as_str(), &op_id, UndoReclaimTarget::Restored).await {
                        Ok(reclaimed) if reclaimed.workspace_verified && reclaimed.preserved_artifacts.is_empty() => {
                            return Ok(resp);
                        }
                        Ok(reclaimed) => {
                            let attn_paths = if !reclaimed.preserved_artifacts.is_empty() {
                                reclaimed.preserved_artifacts
                            } else {
                                collect_classified_paths(thread_id, deps, &op_id).await
                            };
                            return Ok(set_needs_attention(
                                inbox,
                                durable,
                                UndoAttentionReason::RollbackConflict,
                                attn_paths,
                                Vec::new(),
                                Vec::new(),
                                Some("workspace could not be verified restored; recovery data preserved".to_owned()),
                            )
                            .await?);
                        }
                        Err(err) => {
                            let (attn_reason, mut attn_paths, attn_refusals, attn_detail) = attention_for_error(&err);
                            if attn_paths.is_empty() {
                                attn_paths = collect_classified_paths(thread_id, deps, &op_id).await;
                            }
                            return Ok(set_needs_attention(inbox, durable, attn_reason, attn_paths, attn_refusals, Vec::new(), Some(attn_detail)).await?);
                        }
                    }
                }
                let detail = outcome
                    .paths
                    .iter()
                    .find_map(|p| match &p.status {
                        UndoRollbackPathStatus::SkippedThirdVersion { detail } => Some(detail.clone()),
                        _ => None,
                    })
                    .or_else(|| Some("rollback could not restore every file without overwriting external changes".to_owned()));
                return Ok(set_needs_attention(inbox, durable, UndoAttentionReason::RollbackConflict, stuck, Vec::new(), Vec::new(), detail).await?);
            }
            Err(UndoToPointError::NotFound { .. }) => {
                if !manifest_known {
                    let resp = persist_abandoned_receipt(inbox, durable, reason, detail, paths, refusals).await?;
                    let _ = deps.turn_review.reclaim_undo_to_point(thread_id.as_str(), &op_id, UndoReclaimTarget::Restored).await;
                    return Ok(resp);
                }
                return Ok(set_needs_attention(
                    inbox,
                    durable,
                    UndoAttentionReason::ManifestMissing,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Some("undo manifest is missing; cannot verify workspace is restored".to_owned()),
                )
                .await?);
            }
            Err(err) => {
                let (attn_reason, mut attn_paths, attn_refusals, attn_detail) = attention_for_error(&err);
                if attn_paths.is_empty() {
                    attn_paths = collect_classified_paths(thread_id, deps, &op_id).await;
                }
                return Ok(set_needs_attention(inbox, durable, attn_reason, attn_paths, attn_refusals, Vec::new(), Some(attn_detail)).await?);
            }
        }
    }

    Ok(persist_abandoned_receipt(inbox, durable, reason, detail, paths, refusals).await?)
}

async fn collect_classified_paths(thread_id: &ThreadId, deps: &Arc<SessionDeps>, op_id: &str) -> Vec<String> {
    let Ok(class) = deps.turn_review.classify_undo_to_point(thread_id.as_str(), op_id).await else {
        return Vec::new();
    };
    let neither: Vec<String> = class.paths.iter().filter(|p| matches!(p.class, UndoPathClass::Neither { .. })).map(|p| p.path.clone()).collect();
    if !neither.is_empty() {
        return neither;
    }
    class.paths.into_iter().map(|p| p.path).collect()
}

/// Core state machine driving an undo from its current durable phase to terminal settlement.
/// Any operational error inside the driver is converted into a durable `NeedsAttention` state
/// carrying the cause so the thread is never left in a silent blocking phase.
async fn drive_undo(
    thread_id: &ThreadId,
    deps: &Arc<SessionDeps>,
    directory: &std::sync::Weak<DirInner>,
    inbox: &mpsc::Sender<Inbox>,
    mut durable: DurablePendingUndo,
    mode: DriveMode,
    cancel: CancellationToken,
) -> Result<ThreadUndoResponse, CoreError> {
    match drive_undo_inner(thread_id, deps, directory, inbox, &mut durable, mode, &cancel).await {
        Ok(resp) => Ok(resp),
        Err(DriveFailure::CancelledByAbandon) => Err(undo_error(UndoErrorCode::UndoCancelled, "Undo operation was cancelled by abandon.")),
        #[cfg(test)]
        Err(DriveFailure::InjectedCrash(err)) => Err(err),
        Err(DriveFailure::Operational(err)) => {
            if matches!(err, CoreError::ThreadClosing { .. }) {
                return Err(err);
            }
            match set_needs_attention(inbox, &mut durable, UndoAttentionReason::OperationalError, Vec::new(), Vec::new(), Vec::new(), Some(err.to_string()))
                .await
            {
                Ok(resp) => Ok(resp),
                Err(_) => Err(err),
            }
        }
    }
}

async fn drive_undo_inner(
    thread_id: &ThreadId,
    deps: &Arc<SessionDeps>,
    directory: &std::sync::Weak<DirInner>,
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
    mode: DriveMode,
    cancel: &CancellationToken,
) -> Result<ThreadUndoResponse, DriveFailure> {
    let op_id = durable.public.op_id.as_str().to_owned();

    // ── Crash-recovery classification before taking action ──────────────────
    if mode == DriveMode::CrashRecovery {
        return recover_from_phase(thread_id, deps, directory, inbox, durable, cancel).await;
    }

    // ── Retry of NeedsAttention: inspect disk evidence to decide phase ──────
    if mode == DriveMode::Retry {
        if durable.public.mode == UndoMode::ConversationAndFiles && manifest_was_known(durable) {
            return retry_prepared_files(thread_id, deps, directory, inbox, durable, cancel).await;
        }
        // Not yet prepared (or ConversationOnly): restart from Stopping.
        durable.public.phase = PendingUndoPhase::Stopping;
        durable.public.receipt = None;
        persist_state(inbox, Some(durable.clone()), None).await?;
    }

    // ── Phase 1: Stopping ───────────────────────────────────────────────────
    maybe_crash_drive!(thread_id.as_str(), &op_id, AfterStoppingPersisted);
    if let Some(attention) = run_stopping_phase(thread_id, deps, directory, inbox, durable, cancel).await? {
        return Ok(attention);
    }
    if cancel.is_cancelled() {
        return Err(DriveFailure::CancelledByAbandon);
    }

    // ── Phase 2: Prepared ───────────────────────────────────────────────────
    if durable.public.mode == UndoMode::ConversationAndFiles && !durable.files_prepared {
        if durable.checkpoints.is_empty() {
            return abandon_with_rollback(thread_id, deps, inbox, durable, UndoAbandonReason::NoFileChanges, None, Vec::new(), Vec::new(), false).await;
        }
        let req = UndoToPointPrepareRequest {
            operation_id: op_id.clone(),
            session_id: thread_id.as_str().to_owned(),
            checkpoints: durable.checkpoints.clone(),
            worktree_root: durable.worktree_root.clone(),
            force_all_modified: durable.force_all_modified,
            force_paths: durable.force_paths.clone(),
        };
        match deps.turn_review.prepare_undo_to_point(req).await {
            Ok(prepared) => {
                let has_revertable = prepared.checkpoints.iter().any(|cp| cp.disposition == UndoCheckpointDisposition::Revert);
                if !has_revertable {
                    let _ = deps.turn_review.reclaim_undo_to_point(thread_id.as_str(), &op_id, UndoReclaimTarget::Restored).await;
                    if !prepared.excluded.is_empty() {
                        let (reason, detail, paths, wire_refusals) = abandon_reason_for_refusals(&prepared.excluded);
                        return abandon_with_rollback(thread_id, deps, inbox, durable, reason, detail, paths, wire_refusals, false).await;
                    }
                    let reason = if prepared.checkpoints.iter().any(|cp| cp.disposition == UndoCheckpointDisposition::AlreadyReverted) {
                        UndoAbandonReason::NoRevertableFiles
                    } else {
                        UndoAbandonReason::NoFileChanges
                    };
                    return abandon_with_rollback(thread_id, deps, inbox, durable, reason, None, Vec::new(), Vec::new(), false).await;
                }
                let mut forced_files = Vec::new();
                let mut forced_keys = std::collections::HashSet::new();
                for path in &prepared.forced_paths {
                    let key = mixdog_core_api::turn_review::exact_path_key(path);
                    let checkpoints: Vec<String> = prepared
                        .checkpoints
                        .iter()
                        .rev()
                        .filter(|cp| {
                            cp.disposition == UndoCheckpointDisposition::Revert
                                && cp.reverted_paths.iter().any(|rp| mixdog_core_api::turn_review::exact_path_key(rp) == key)
                        })
                        .map(|cp| cp.checkpoint_id.clone())
                        .collect();
                    if !checkpoints.is_empty() && forced_keys.insert(key) {
                        forced_files.push(UndoForcedFile { path: path.clone(), checkpoints });
                    }
                }
                for prior in &durable.prior_forced_files {
                    let key = mixdog_core_api::turn_review::exact_path_key(&prior.path);
                    if !forced_keys.insert(key.clone()) {
                        // Forced again here: the entry is this undo's own now.
                        durable.prior_forced_cuts.remove(&key);
                        continue;
                    }
                    // Turns made after the entry are reverted back onto the state it starts from; only the older
                    // ones this undo reverts stand between the disk and that state.
                    let mut checkpoints: Vec<String> = durable
                        .prior_older_checkpoints
                        .get(&key)
                        .into_iter()
                        .flatten()
                        .filter(|id| {
                            prepared.checkpoints.iter().any(|cp| {
                                cp.checkpoint_id == **id
                                    && cp.disposition == UndoCheckpointDisposition::Revert
                                    && cp.reverted_paths.iter().any(|rp| mixdog_core_api::turn_review::exact_path_key(rp) == key)
                            })
                        })
                        .cloned()
                        .collect();
                    checkpoints.extend(prior.checkpoints.iter().cloned());
                    forced_files.push(UndoForcedFile { path: prior.path.clone(), checkpoints });
                }
                durable.files_prepared = true;
                durable.affected_paths = prepared.affected_paths;
                durable.reverted_files = u32::try_from(durable.affected_paths.len()).unwrap_or(u32::MAX);
                durable.excluded_paths = collect_prepared_excluded_paths(&prepared.excluded);
                durable.excluded_refusals = build_wire_refusals(&prepared.excluded);
                durable.not_covered_scopes = map_not_covered_scopes(&prepared.not_covered_scopes);
                durable.forced_files = forced_files;
            }
            Err(UndoToPointError::Refused { refusals }) => {
                let (reason, detail, paths, wire_refusals) = abandon_reason_for_refusals(&refusals);
                return abandon_with_rollback(thread_id, deps, inbox, durable, reason, detail, paths, wire_refusals, false).await;
            }
            Err(err) => {
                let (reason, paths, refusals, detail) = attention_for_error(&err);
                return Ok(set_needs_attention(inbox, durable, reason, paths, refusals, Vec::new(), Some(detail)).await?);
            }
        }
    }
    if cancel.is_cancelled() {
        return Err(DriveFailure::CancelledByAbandon);
    }
    durable.public.phase = PendingUndoPhase::Prepared;
    durable.public.receipt = None;
    persist_state(inbox, Some(durable.clone()), None).await?;
    maybe_crash_drive!(thread_id.as_str(), &op_id, AfterPreparedPersisted);

    if cancel.is_cancelled() {
        return Err(DriveFailure::CancelledByAbandon);
    }

    // ── Phase 3 & 4: Installing → Committed ────────────────────────────────
    run_install_and_commit(thread_id, deps, inbox, durable, cancel).await
}

async fn run_stopping_phase(
    thread_id: &ThreadId,
    deps: &Arc<SessionDeps>,
    directory: &std::sync::Weak<DirInner>,
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
    cancel: &CancellationToken,
) -> Result<Option<ThreadUndoResponse>, DriveFailure> {
    if cancel.is_cancelled() {
        return Err(DriveFailure::CancelledByAbandon);
    }
    // 1. Stop any running or starting turn on this session and wait for its end event without a timer;
    //    the user's explicit exit is `thread/undo/abandon` which cancels `cancel`.
    let (tx, rx) = oneshot::channel();
    inbox.send(Inbox::UndoStopRunningTurn { tx }).await.map_err(|_| CoreError::ThreadClosing { thread_id: thread_id.clone() })?;
    let run_stop = rx.await.map_err(|_| CoreError::ThreadClosing { thread_id: thread_id.clone() })??;
    if let UndoRunStop::Waiting { turn, settled, in_flight_tools } = run_stop {
        if !turn.as_str().is_empty() && !durable.affected_turns.iter().any(|t| t == turn.as_str()) {
            durable.affected_turns.push(turn.as_str().to_owned());
        }
        tokio::select! {
            _ = settled => {}
            _ = cancel.cancelled() => return Err(DriveFailure::CancelledByAbandon),
        }

        let affected_tools: Vec<(TurnId, mixdog_agent::cancel::InFlightTools)> =
            in_flight_tools.into_iter().filter(|(tid, tools)| durable.affected_turns.iter().any(|t| t == tid.as_str()) && !tools.is_empty()).collect();
        if !affected_tools.is_empty() {
            let barrier_timeout = directory
                .upgrade()
                .and_then(|dir_inner| SessionDirectory::over(dir_inner).undo_work())
                .map(|ctrl| ctrl.barrier_timeout())
                .unwrap_or(super::undo_work::DEFAULT_BARRIER_TIMEOUT);
            let drain_all = async {
                for (_, tools) in &affected_tools {
                    tools.settled().await;
                }
            };
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(DriveFailure::CancelledByAbandon),
                _ = drain_all => {}
                _ = mixdog_rt::time::sleep(barrier_timeout) => {
                    let mut jobs = Vec::new();
                    let mut details = Vec::new();
                    let mut seen = std::collections::HashSet::new();
                    for (_, tools) in &affected_tools {
                        for active in tools.active() {
                            if seen.insert(active.call_id.clone()) {
                                let label = if active.tool_name.is_empty() {
                                    active.call_id.clone()
                                } else {
                                    active.tool_name.clone()
                                };
                                details.push(format!("tool call {} ({}) did not finish within stop barrier", active.call_id, label));
                                jobs.push(UndoAttentionJob { id: active.call_id, label, kind: None });
                            }
                        }
                    }
                    if !jobs.is_empty() {
                        let detail = Some(details.join("; "));
                        let resp = set_needs_attention(
                            inbox,
                            durable,
                            UndoAttentionReason::BackgroundWorkNotStopped,
                            Vec::new(),
                            Vec::new(),
                            jobs,
                            detail,
                        )
                        .await?;
                        return Ok(Some(resp));
                    }
                }
            }
        }
    }

    if cancel.is_cancelled() {
        return Err(DriveFailure::CancelledByAbandon);
    }

    // 2. Stop affected background shell jobs and subagent tasks via UndoWorkController.
    if let Some(dir_inner) = directory.upgrade() {
        let dir = SessionDirectory::over(dir_inner);
        let stop_id = format!("undo-stop-{}", durable.public.op_id.as_str());
        if let Some(ctrl) = dir.undo_work() {
            let report = ctrl.stop_turns(thread_id.as_str(), &durable.affected_turns, &stop_id).await;
            if !report.suppressed_tasks.is_empty() || !report.suppressed_qids.is_empty() {
                let body = ctrl.work_stop_record_body(thread_id.as_str(), &durable.affected_turns, &report);
                append_work_stop(inbox, stop_id, body).await?;
            }
            if !report.all_confirmed() {
                let mut jobs = Vec::new();
                let mut details = Vec::new();
                for entry in &report.entries {
                    let label = entry.label.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| entry.task_id.clone());
                    let kind = Some(map_work_kind(entry.kind));
                    match &entry.outcome {
                        StopOutcome::ConfirmedStopped => {}
                        StopOutcome::Unconfirmed { reason } => {
                            jobs.push(UndoAttentionJob { id: entry.task_id.clone(), label, kind });
                            details.push(format!("{}: {reason}", entry.task_id));
                        }
                        StopOutcome::UnavailableAfterRestart { reason } => {
                            jobs.push(UndoAttentionJob { id: entry.task_id.clone(), label, kind });
                            details.push(format!("{}: {reason}", entry.task_id));
                        }
                        StopOutcome::UnknownLegacyOwnership { reason } => {
                            jobs.push(UndoAttentionJob { id: entry.task_id.clone(), label, kind });
                            details.push(format!("{}: {reason}", entry.task_id));
                        }
                    }
                }
                let detail = (!details.is_empty()).then(|| details.join("; "));
                let resp = set_needs_attention(inbox, durable, UndoAttentionReason::BackgroundWorkNotStopped, Vec::new(), Vec::new(), jobs, detail).await?;
                return Ok(Some(resp));
            }
        } else if let Some(prov) = dir.provenance() {
            let live: Vec<UndoAttentionJob> = prov
                .query_affected(thread_id.as_str(), &durable.affected_turns)
                .into_iter()
                .filter(|r| !r.state.is_terminal())
                .map(|r| {
                    let label = r.label.filter(|s| !s.is_empty()).or_else(|| r.operation.filter(|s| !s.is_empty())).unwrap_or_else(|| r.task_id.clone());
                    UndoAttentionJob { id: r.task_id, label, kind: Some(map_work_kind(r.kind)) }
                })
                .collect();
            if !live.is_empty() {
                let resp = set_needs_attention(
                    inbox,
                    durable,
                    UndoAttentionReason::BackgroundWorkNotStopped,
                    Vec::new(),
                    Vec::new(),
                    live,
                    Some("background work is still running and no work controller is wired to stop it".to_owned()),
                )
                .await?;
                return Ok(Some(resp));
            }
        }
    }

    if cancel.is_cancelled() {
        return Err(DriveFailure::CancelledByAbandon);
    }

    // 3. Flush durability writes from the stopped turn and ensure turn review is sealed.
    wait_writes_landed(inbox).await?;
    let _ = deps.turn_review.complete_turn(thread_id.as_str(), None).await;
    if durable.public.mode == UndoMode::ConversationAndFiles {
        let read_cancel = CancellationToken::new();
        match read_undo_scope(deps, thread_id, &durable.public.position, &read_cancel).await? {
            UndoRead::Eligible(scope) => {
                let refreshed = checkpoints_newest_first(&scope);
                if !refreshed.is_empty() {
                    durable.checkpoints = refreshed;
                }
            }
            UndoRead::Ineligible(reason) => {
                return Err(DriveFailure::Operational(ineligible_error(thread_id, &durable.public.position, reason)));
            }
        }
    }
    Ok(None)
}

async fn run_install_and_commit(
    thread_id: &ThreadId,
    deps: &Arc<SessionDeps>,
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
    cancel: &CancellationToken,
) -> Result<ThreadUndoResponse, DriveFailure> {
    if cancel.is_cancelled() {
        return Err(DriveFailure::CancelledByAbandon);
    }
    let op_id = durable.public.op_id.as_str().to_owned();
    if durable.public.phase != PendingUndoPhase::Installing {
        durable.public.phase = PendingUndoPhase::Installing;
        durable.public.receipt = None;
        persist_state(inbox, Some(durable.clone()), None).await?;
    }
    maybe_crash_drive!(thread_id.as_str(), &op_id, AfterInstallingPersistedBeforeFiles);

    if cancel.is_cancelled() {
        return Err(DriveFailure::CancelledByAbandon);
    }

    let already_cut = target_already_cut(deps, thread_id, durable).await?;
    if durable.public.mode == UndoMode::ConversationAndFiles && durable.files_prepared {
        match deps.turn_review.install_undo_to_point(thread_id.as_str(), &op_id).await {
            Ok(installed) => {
                let mut distinct: std::collections::HashSet<&str> = std::collections::HashSet::new();
                for p in &installed.installed_paths {
                    distinct.insert(p.as_str());
                }
                for p in &installed.already_desired_paths {
                    distinct.insert(p.as_str());
                }
                durable.reverted_files = u32::try_from(distinct.len()).unwrap_or(u32::MAX);
            }
            Err(UndoToPointError::Conflict { path, detail }) if !already_cut => {
                let msg = format!("{path}: {detail}");
                return abandon_with_rollback(thread_id, deps, inbox, durable, UndoAbandonReason::FileChanged, Some(msg), vec![path], Vec::new(), false).await;
            }
            Err(UndoToPointError::Conflict { path, detail }) => {
                return Ok(set_needs_attention(inbox, durable, UndoAttentionReason::FileConflict, vec![path], Vec::new(), Vec::new(), Some(detail)).await?);
            }
            Err(UndoToPointError::Refused { refusals })
                if !already_cut && refusals.iter().any(|r| matches!(r.reason, UndoToPointRefusalReason::RecordMissingOrEvicted)) =>
            {
                let (reason, detail, paths, wire_refusals) = abandon_reason_for_refusals(&refusals);
                return abandon_with_rollback(thread_id, deps, inbox, durable, reason, detail, paths, wire_refusals, false).await;
            }
            Err(err) => {
                let (reason, mut paths, refusals, detail) = attention_for_error(&err);
                if paths.is_empty() {
                    paths = collect_classified_paths(thread_id, deps, &op_id).await;
                }
                return Ok(set_needs_attention(inbox, durable, reason, paths, refusals, Vec::new(), Some(detail)).await?);
            }
        }
    }
    maybe_crash_drive!(thread_id.as_str(), &op_id, AfterFilesInstalledBeforeCut);

    let response = committed_response(durable);
    let mut committing = durable.clone();
    committing.conversation_cut = true;
    committing.public.receipt = Some(response.clone());
    commit_cut_and_receipt(inbox, committing.clone(), already_cut).await?;
    *durable = committing;
    maybe_crash_drive!(thread_id.as_str(), &op_id, AfterCutBeforeReclaim);

    if durable.public.mode == UndoMode::ConversationAndFiles && durable.files_prepared {
        match deps.turn_review.reclaim_undo_to_point(thread_id.as_str(), &op_id, UndoReclaimTarget::Committed).await {
            Ok(reclaimed) if reclaimed.workspace_verified && reclaimed.preserved_artifacts.is_empty() => {}
            Ok(reclaimed) => {
                let paths = if !reclaimed.preserved_artifacts.is_empty() {
                    reclaimed.preserved_artifacts
                } else {
                    collect_classified_paths(thread_id, deps, &op_id).await
                };
                return Ok(set_needs_attention(
                    inbox,
                    durable,
                    UndoAttentionReason::UnexpectedFileState,
                    paths,
                    Vec::new(),
                    Vec::new(),
                    Some("workspace could not be verified settled after commit; recovery data preserved".to_owned()),
                )
                .await?);
            }
            Err(err) => {
                let (reason, mut paths, refusals, detail) = attention_for_error(&err);
                if paths.is_empty() {
                    paths = collect_classified_paths(thread_id, deps, &op_id).await;
                }
                return Ok(set_needs_attention(inbox, durable, reason, paths, refusals, Vec::new(), Some(detail)).await?);
            }
        }
    }
    Ok(response)
}

async fn retry_prepared_files(
    thread_id: &ThreadId,
    deps: &Arc<SessionDeps>,
    _directory: &std::sync::Weak<DirInner>,
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
    cancel: &CancellationToken,
) -> Result<ThreadUndoResponse, DriveFailure> {
    let op_id = durable.public.op_id.as_str().to_owned();
    let already_cut = target_already_cut(deps, thread_id, durable).await?;
    match deps.turn_review.classify_undo_to_point(thread_id.as_str(), &op_id).await {
        Ok(class) => {
            if !class.root_matches {
                let paths = class.paths.into_iter().map(|p| p.path).collect();
                return Ok(set_needs_attention(inbox, durable, UndoAttentionReason::RootChanged, paths, Vec::new(), Vec::new(), class.root_detail).await?);
            }
            if class.paths.iter().any(|p| matches!(p.class, UndoPathClass::InFlightRollbackDisplaced)) {
                return abandon_with_rollback(
                    thread_id,
                    deps,
                    inbox,
                    durable,
                    UndoAbandonReason::InterruptedRolledBack,
                    Some("finishing interrupted rollback".to_owned()),
                    Vec::new(),
                    Vec::new(),
                    false,
                )
                .await;
            }
            let neither: Vec<(String, String)> = class
                .paths
                .iter()
                .filter_map(|p| match &p.class {
                    UndoPathClass::Neither { detail } => Some((p.path.clone(), detail.clone())),
                    _ => None,
                })
                .collect();
            if !neither.is_empty() {
                let paths = neither.iter().map(|(p, _)| p.clone()).collect();
                let detail = neither.first().map(|(_, d)| d.clone());
                return Ok(set_needs_attention(inbox, durable, UndoAttentionReason::UnexpectedFileState, paths, Vec::new(), Vec::new(), detail).await?);
            }
            run_install_and_commit(thread_id, deps, inbox, durable, cancel).await
        }
        Err(UndoToPointError::NotFound { .. }) => {
            if already_cut {
                let response = committed_response(durable);
                let mut committing = durable.clone();
                committing.conversation_cut = true;
                committing.public.phase = PendingUndoPhase::Installing;
                committing.public.receipt = Some(response.clone());
                commit_cut_and_receipt(inbox, committing.clone(), true).await?;
                *durable = committing;
                match deps.turn_review.reclaim_undo_to_point(thread_id.as_str(), &op_id, UndoReclaimTarget::Committed).await {
                    Ok(reclaimed) if reclaimed.workspace_verified && reclaimed.preserved_artifacts.is_empty() => Ok(response),
                    Ok(reclaimed) => {
                        let paths = reclaimed.preserved_artifacts;
                        Ok(set_needs_attention(
                            inbox,
                            durable,
                            UndoAttentionReason::ManifestMissing,
                            paths,
                            Vec::new(),
                            Vec::new(),
                            Some("undo manifest is missing; workspace could not be verified settled after commit".to_owned()),
                        )
                        .await?)
                    }
                    Err(err) => {
                        let (reason, paths, refusals, detail) = attention_for_error(&err);
                        Ok(set_needs_attention(inbox, durable, reason, paths, refusals, Vec::new(), Some(detail)).await?)
                    }
                }
            } else {
                // Missing manifest never downgrades to "never prepared": keep `files_prepared`
                // intact and stay in `NeedsAttention(ManifestMissing)` until workspace is verified.
                durable.files_prepared = true;
                Ok(set_needs_attention(
                    inbox,
                    durable,
                    UndoAttentionReason::ManifestMissing,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Some("undo manifest is missing; cannot verify workspace state before retrying".to_owned()),
                )
                .await?)
            }
        }
        Err(err) => {
            let (reason, paths, refusals, detail) = attention_for_error(&err);
            Ok(set_needs_attention(inbox, durable, reason, paths, refusals, Vec::new(), Some(detail)).await?)
        }
    }
}

async fn recover_from_phase(
    thread_id: &ThreadId,
    deps: &Arc<SessionDeps>,
    _directory: &std::sync::Weak<DirInner>,
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
    cancel: &CancellationToken,
) -> Result<ThreadUndoResponse, DriveFailure> {
    let op_id = durable.public.op_id.as_str().to_owned();
    match durable.public.phase {
        PendingUndoPhase::Stopping => {
            // Check whether a manifest bound to this thread landed before crash; otherwise clean
            // up any partial un-manifested op dir and abandon with receipt.
            if durable.public.mode == UndoMode::ConversationAndFiles {
                match deps.turn_review.classify_undo_to_point(thread_id.as_str(), &op_id).await {
                    Ok(class) => {
                        durable.files_prepared = true;
                        return recover_from_classification(thread_id, deps, inbox, durable, class, false, cancel).await;
                    }
                    Err(UndoToPointError::NotFound { .. }) => {
                        let _ = deps.turn_review.reclaim_undo_to_point(thread_id.as_str(), &op_id, UndoReclaimTarget::Restored).await;
                    }
                    Err(err) => {
                        if matches!(err, UndoToPointError::CorruptManifest { .. }) {
                            durable.files_prepared = true;
                        }
                        let (reason, paths, refusals, detail) = attention_for_error(&err);
                        return Ok(set_needs_attention(inbox, durable, reason, paths, refusals, Vec::new(), Some(detail)).await?);
                    }
                }
            }
            Ok(persist_abandoned_receipt(
                inbox,
                durable,
                UndoAbandonReason::InterruptedBeforeApply,
                Some("undo interrupted before file preparation".to_owned()),
                Vec::new(),
                Vec::new(),
            )
            .await?)
        }
        PendingUndoPhase::Prepared => {
            if durable.public.mode == UndoMode::ConversationAndFiles && durable.files_prepared {
                match deps.turn_review.classify_undo_to_point(thread_id.as_str(), &op_id).await {
                    Ok(class) => recover_from_classification(thread_id, deps, inbox, durable, class, false, cancel).await,
                    Err(UndoToPointError::NotFound { .. }) => Ok(set_needs_attention(
                        inbox,
                        durable,
                        UndoAttentionReason::ManifestMissing,
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Some("undo manifest is missing during Prepared recovery; cannot confirm workspace state".to_owned()),
                    )
                    .await?),
                    Err(err) => {
                        let (reason, paths, refusals, detail) = attention_for_error(&err);
                        Ok(set_needs_attention(inbox, durable, reason, paths, refusals, Vec::new(), Some(detail)).await?)
                    }
                }
            } else {
                // ConversationOnly or no files prepared: conversation was not cut yet, abandon with receipt.
                Ok(persist_abandoned_receipt(
                    inbox,
                    durable,
                    UndoAbandonReason::InterruptedBeforeApply,
                    Some("undo interrupted before installation".to_owned()),
                    Vec::new(),
                    Vec::new(),
                )
                .await?)
            }
        }
        PendingUndoPhase::Installing => {
            let already_cut = target_already_cut(deps, thread_id, durable).await?;
            if durable.public.mode == UndoMode::ConversationOnly || !durable.files_prepared {
                let response = committed_response(durable);
                let mut committing = durable.clone();
                committing.conversation_cut = true;
                committing.public.receipt = Some(response.clone());
                commit_cut_and_receipt(inbox, committing.clone(), already_cut).await?;
                *durable = committing;
                return Ok(response);
            }
            match deps.turn_review.classify_undo_to_point(thread_id.as_str(), &op_id).await {
                Ok(class) => recover_from_classification(thread_id, deps, inbox, durable, class, true, cancel).await,
                Err(UndoToPointError::NotFound { .. }) => {
                    if already_cut {
                        let response = committed_response(durable);
                        let mut committing = durable.clone();
                        committing.conversation_cut = true;
                        committing.public.receipt = Some(response.clone());
                        commit_cut_and_receipt(inbox, committing.clone(), true).await?;
                        *durable = committing;
                        match deps.turn_review.reclaim_undo_to_point(thread_id.as_str(), &op_id, UndoReclaimTarget::Committed).await {
                            Ok(reclaimed) if reclaimed.workspace_verified && reclaimed.preserved_artifacts.is_empty() => Ok(response),
                            Ok(reclaimed) => Ok(set_needs_attention(
                                inbox,
                                durable,
                                UndoAttentionReason::ManifestMissing,
                                reclaimed.preserved_artifacts,
                                Vec::new(),
                                Vec::new(),
                                Some("undo manifest is missing; workspace could not be verified settled after commit".to_owned()),
                            )
                            .await?),
                            Err(err) => {
                                let (reason, paths, refusals, detail) = attention_for_error(&err);
                                Ok(set_needs_attention(inbox, durable, reason, paths, refusals, Vec::new(), Some(detail)).await?)
                            }
                        }
                    } else {
                        Ok(set_needs_attention(
                            inbox,
                            durable,
                            UndoAttentionReason::ManifestMissing,
                            Vec::new(),
                            Vec::new(),
                            Vec::new(),
                            Some("undo manifest is missing during Installing recovery; cannot confirm workspace state".to_owned()),
                        )
                        .await?)
                    }
                }
                Err(err) => {
                    let (reason, paths, refusals, detail) = attention_for_error(&err);
                    Ok(set_needs_attention(inbox, durable, reason, paths, refusals, Vec::new(), Some(detail)).await?)
                }
            }
        }
        PendingUndoPhase::Abandoning => {
            abandon_with_rollback(
                thread_id,
                deps,
                inbox,
                durable,
                UndoAbandonReason::InterruptedRolledBack,
                Some("undo interrupted and rolled back".to_owned()),
                Vec::new(),
                Vec::new(),
                true,
            )
            .await
        }
        PendingUndoPhase::NeedsAttention => Ok(durable
            .public
            .receipt
            .clone()
            .unwrap_or_else(|| needs_attention_response(UndoAttentionReason::OperationalError, Vec::new(), Vec::new(), Vec::new(), None))),
    }
}

async fn recover_from_classification(
    thread_id: &ThreadId,
    deps: &Arc<SessionDeps>,
    inbox: &mpsc::Sender<Inbox>,
    durable: &mut DurablePendingUndo,
    class: mixdog_core_api::turn_review::UndoClassification,
    prefer_resume: bool,
    cancel: &CancellationToken,
) -> Result<ThreadUndoResponse, DriveFailure> {
    let op_id = durable.public.op_id.as_str().to_owned();
    if !class.root_matches {
        let paths = class.paths.into_iter().map(|p| p.path).collect();
        return Ok(set_needs_attention(inbox, durable, UndoAttentionReason::RootChanged, paths, Vec::new(), Vec::new(), class.root_detail).await?);
    }

    if class.paths.iter().any(|p| matches!(p.class, UndoPathClass::InFlightRollbackDisplaced)) {
        return abandon_with_rollback(
            thread_id,
            deps,
            inbox,
            durable,
            UndoAbandonReason::InterruptedRolledBack,
            Some("finishing interrupted rollback".to_owned()),
            Vec::new(),
            Vec::new(),
            false,
        )
        .await;
    }

    let any_installed_or_displaced = class.paths.iter().any(|p| matches!(p.class, UndoPathClass::Desired | UndoPathClass::InFlightInstallDisplaced));

    // When interrupted before Installing (`!prefer_resume`) and no path moved to Desired/displaced,
    // delegate to `abandon_with_rollback` so untouched files whose content the user later edited
    // are recognized via `path_was_touched_by_op` and abandon cleanly instead of failing rollback.
    if !prefer_resume && !any_installed_or_displaced {
        if class.paths.iter().all(|p| matches!(p.class, UndoPathClass::Initial | UndoPathClass::NoOp)) {
            let resp = persist_abandoned_receipt(
                inbox,
                durable,
                UndoAbandonReason::InterruptedBeforeApply,
                Some("undo interrupted before installation".to_owned()),
                Vec::new(),
                Vec::new(),
            )
            .await?;
            maybe_crash_drive!(thread_id.as_str(), &op_id, AfterAbandonedReceiptBeforeReclaim);
            match deps.turn_review.reclaim_undo_to_point(thread_id.as_str(), &op_id, UndoReclaimTarget::Restored).await {
                Ok(reclaimed) if reclaimed.workspace_verified && reclaimed.preserved_artifacts.is_empty() => {
                    return Ok(resp);
                }
                Ok(reclaimed) => {
                    let attn_paths = if !reclaimed.preserved_artifacts.is_empty() {
                        reclaimed.preserved_artifacts
                    } else {
                        collect_classified_paths(thread_id, deps, &op_id).await
                    };
                    return Ok(set_needs_attention(
                        inbox,
                        durable,
                        UndoAttentionReason::RollbackConflict,
                        attn_paths,
                        Vec::new(),
                        Vec::new(),
                        Some("workspace could not be verified restored; recovery data preserved".to_owned()),
                    )
                    .await?);
                }
                Err(err) => {
                    let (reason, mut attn_paths, refusals, detail) = attention_for_error(&err);
                    if attn_paths.is_empty() {
                        attn_paths = collect_classified_paths(thread_id, deps, &op_id).await;
                    }
                    return Ok(set_needs_attention(inbox, durable, reason, attn_paths, refusals, Vec::new(), Some(detail)).await?);
                }
            }
        }
        return abandon_with_rollback(
            thread_id,
            deps,
            inbox,
            durable,
            UndoAbandonReason::InterruptedBeforeApply,
            Some("undo interrupted before installation".to_owned()),
            Vec::new(),
            Vec::new(),
            false,
        )
        .await;
    }

    let neither: Vec<(String, String)> = class
        .paths
        .iter()
        .filter_map(|p| match &p.class {
            UndoPathClass::Neither { detail } => Some((p.path.clone(), detail.clone())),
            _ => None,
        })
        .collect();
    if !neither.is_empty() {
        let paths = neither.iter().map(|(p, _)| p.clone()).collect();
        let detail = neither.first().map(|(_, d)| d.clone());
        return Ok(set_needs_attention(inbox, durable, UndoAttentionReason::UnexpectedFileState, paths, Vec::new(), Vec::new(), detail).await?);
    }

    // Either we already entered `Installing` or at least one file moved past `Initial`: resume forward idempotently.
    run_install_and_commit(thread_id, deps, inbox, durable, cancel).await
}

/// Spawned from `actor/recovery.rs::recovery_ended` when a reopened thread carries a settled
/// undo receipt whose prepared operation storage may still need reclaim verification.
pub(crate) fn spawn_settled_reclaim(
    thread_id: ThreadId,
    deps: Arc<SessionDeps>,
    inbox: mpsc::Sender<Inbox>,
    mut durable: DurablePendingUndo,
    target: UndoReclaimTarget,
) {
    let op_id = durable.public.op_id.as_str().to_owned();
    let expected_op = durable.public.op_id.clone();
    drop(mixdog_rt::spawn("session-undo-reclaim", mixdog_rt::TaskClass::Work, async move {
        match deps.turn_review.reclaim_undo_to_point(thread_id.as_str(), &op_id, target).await {
            Ok(reclaimed) if reclaimed.workspace_verified && reclaimed.preserved_artifacts.is_empty() => {}
            Ok(reclaimed) => {
                let paths = if !reclaimed.preserved_artifacts.is_empty() {
                    reclaimed.preserved_artifacts
                } else {
                    collect_classified_paths(&thread_id, &deps, &op_id).await
                };
                let (reason, detail) = match target {
                    UndoReclaimTarget::Committed => {
                        (UndoAttentionReason::UnexpectedFileState, "workspace could not be verified settled after commit; recovery data preserved")
                    }
                    UndoReclaimTarget::Restored => (UndoAttentionReason::RollbackConflict, "workspace could not be verified restored; recovery data preserved"),
                };
                let _ = set_needs_attention_with_guard(&inbox, &mut durable, reason, paths, Vec::new(), Vec::new(), Some(detail.to_owned()), Some(expected_op))
                    .await;
            }
            Err(err) => {
                let (reason, mut paths, refusals, detail) = attention_for_error(&err);
                if paths.is_empty() {
                    paths = collect_classified_paths(&thread_id, &deps, &op_id).await;
                }
                let _ = set_needs_attention_with_guard(&inbox, &mut durable, reason, paths, refusals, Vec::new(), Some(detail), Some(expected_op)).await;
            }
        }
    }));
}

/// Spawned from `actor/recovery.rs::recovery_ended` when a reopened thread carries a durable pending undo.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_recovery(
    thread_id: ThreadId,
    deps: Arc<SessionDeps>,
    directory: std::sync::Weak<DirInner>,
    inbox: mpsc::Sender<Inbox>,
    durable: DurablePendingUndo,
    clear_hold: ClearHold,
    flight: UndoFlightGuard,
    cancel: CancellationToken,
) {
    drop(mixdog_rt::spawn("session-undo-recover", mixdog_rt::TaskClass::Work, async move {
        let _guards = (clear_hold, flight);
        if let Err(err) = drive_undo(&thread_id, &deps, &directory, &inbox, durable, DriveMode::CrashRecovery, cancel).await {
            tracing::warn!(thread = %thread_id, "pending undo crash recovery ended with error: {err:?}");
        }
    }));
}
