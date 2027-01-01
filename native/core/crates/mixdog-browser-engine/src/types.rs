//! The engine-side types the ports share: what an approval asks and is answered, a takeover guard, and file facts.
//! The wire types of the host lane themselves are `mixdog_app_protocol_host::v2::browser_engine`.

use std::path::PathBuf;
use std::time::SystemTime;

use mixdog_app_protocol_host::v2::browser_engine::BrowserApprovalBox;
use mixdog_app_protocol_host::v2::browser_engine::BrowserApprovalFile;
use mixdog_app_protocol_host::v2::browser_engine::BrowserApprovalFormField;
use mixdog_app_protocol_host::v2::browser_engine::BrowserApprovalRememberKind;
use mixdog_app_protocol_host::v2::browser_engine::BrowserApprovalSnapshot;
use mixdog_app_protocol_host::v2::browser_engine::BrowserChildSession;
use mixdog_protocol::ThreadId;
use mixdog_rt::CancellationToken;
use serde::Deserialize;
use serde::Serialize;

/// Structural risk of a form submit from inspected DOM structure (never labels, titles, or URL words).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubmitRisk {
    #[default]
    Clear,
    /// Submitted form (or control) contains a visible password input or `autocomplete` in
    /// `current-password | new-password | one-time-code`.
    Credential,
    /// Form uses `method="delete"`, submitter `formmethod="delete"`, or a `_method`/`method`
    /// form control whose value is `delete`.
    Delete,
    /// A submit step's target DOM could not be resolved, so structural safety is unknown.
    Uncertain,
}

/// Structured verb of an approval step line (localized by the UI; classifiers never build English sentences).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalStepVerb {
    Fill,
    Select,
    Click,
    Press,
    Upload,
    Hover,
    Scroll,
    Read,
    Navigate,
    #[default]
    Other,
}

/// Generic fallback label when a step target has no human-readable label (localized by the UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalFallbackKind {
    Field,
    Button,
    Link,
    Checkbox,
    Radio,
    Switch,
    Tab,
    MenuItem,
    Option,
    Select,
}

/// One structured step line shown on a browser approval card (localized by the UI in all 11 locales).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalStepSummary {
    pub verb: ApprovalStepVerb,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub action: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<ApprovalFallbackKind>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub masked: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub submit: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub low_risk: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub marked: bool,
}

/// Why a step asks (the classes of `action-approval.ts`; no class is added).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BrowserApprovalKind {
    #[default]
    Submit,
    Post,
    Upload,
    /// Always asks: nothing standing covers it.
    Confirm,
    /// The page holds payment evidence: the step asks once, every time.
    Payment,
}

/// Top-frame viewport dimensions at inspection time, used to map DOM boxes into snapshot image pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ApprovalViewport {
    pub width: u32,
    pub height: u32,
}

/// Raw form field inspected from a form being submitted by clicks.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InspectedFormField {
    pub label: String,
    pub value: String,
    pub sensitive: bool,
    pub non_secret: bool,
    pub masked: bool,
}

/// What the person (or the core gate's standing rules) is shown: one Browser Use step awaiting an answer
/// (`BrowserApprovalRequest` of `action-approval.ts`, plus the thread it runs in).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BrowserApprovalPrompt {
    pub thread_id: Option<ThreadId>,
    pub action: String,
    pub url: String,
    pub session_id: String,
    /// Compact primary target label (or generic fallback token such as `"field"`/`"button"`); never a raw selector or English sentence.
    pub target: String,
    /// Structured step summaries localized by the UI.
    pub steps: Vec<ApprovalStepSummary>,
    /// Masked raw step list (refs/selectors/actions, with secret/unconfirmed values masked and never echoed in locators).
    pub details: String,
    /// Page title for the plate header.
    pub page_title: Option<String>,
    /// Page favicon data URL for the plate header.
    pub favicon: Option<String>,
    /// Ask-time cropped snapshot of the bound page with optional target box.
    pub snapshot: Option<BrowserApprovalSnapshot>,
    /// Click-only submit form field/value rows (secrets masked); with `send_text`, the filled fields beside its editor.
    pub form_fields: Vec<BrowserApprovalFormField>,
    /// Bound page metadata for ask-time snapshot capture (internal; never serialized directly to the card).
    pub page_id: String,
    pub page_background: bool,
    pub document_id: String,
    pub child_sessions: Vec<BrowserChildSession>,
    pub target_rect: Option<BrowserApprovalBox>,
    pub viewport: Option<ApprovalViewport>,
    pub paths: Vec<String>,
    /// Why it asks: which standing allows could cover it (`confirm` always asks).
    pub kinds: Vec<BrowserApprovalRememberKind>,
    /// An upload's real files (name and size read from the path).
    pub files: Vec<BrowserApprovalFile>,
    /// The origin of the site/frame/form that receives the data; empty when unconfirmed or conflicting.
    pub receiver_origin: String,
    /// True when the receiving site could not be confirmed or steps target multiple receiving sites (blocks site grant fallback).
    pub receiver_unconfirmed: bool,
    /// The command belongs to a schedule or webhook run: its saved routine granted submits, posts and uploads.
    pub unattended: bool,
    /// The bot that owns that run; empty when it could not be established.
    pub unattended_agent: String,
    /// Life mark of the asking session; a session allowance is made and honoured only under one.
    pub session_life: String,
    /// True when the step commits payment details (own form/checkout container holds card evidence or a pay-labelled
    /// control beside page card evidence): asks once every time, never rememberable, refused unattended.
    pub payment: bool,
    /// Structural risk of a form submission from DOM inspection (`Clear`, `Credential`, `Delete`, `Uncertain`).
    pub submit_risk: SubmitRisk,
    /// The text the step sends, secrets redacted, line breaks kept; `None` when no editor holding it was found or may be shown.
    pub send_text: Option<String>,
    /// Characters of that text `send_text` leaves out.
    pub send_text_omitted: usize,
    /// The step may send a text the card has none of.
    pub send_text_unread: bool,
    /// Identifies the exact text behind `send_text` in the editor it stands in (never shown); empty when there is none.
    pub send_text_key: String,
    /// The editor's identity when `send_text` is exactly what that one editor holds, so the person may change it; empty otherwise.
    pub send_text_editor: String,
}

/// One file of an upload as it was when the person was asked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BoundFile {
    pub path: String,
    pub size: u64,
    /// The last modification time; `None` when the platform does not report one.
    pub mtime: Option<SystemTime>,
    /// The canonical path: the approved file is this one.
    pub realpath: PathBuf,
}

/// What an approval was given for: a precondition of every dispatch of the approved step (the TOCTOU rebind). The
/// document is the one the person was asked about, the command is the one shown, every inspected target element still matches
/// its bound key, and an upload's files still have the canonical path, size and modification time they had.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Binding {
    pub url: String,
    pub document_id: String,
    pub command_hash: String,
    pub files: Vec<BoundFile>,
    /// The receiving frame document's key; empty when it could not be confirmed.
    pub receiver_key: String,
    /// Bound element keys for every inspected target of the approved command (all approval kinds).
    pub element_keys: Vec<String>,
    /// Whether the step was a payment when approved; dispatch fails if it escalates to payment.
    pub payment: bool,
    /// Whether the command belongs to an unattended run (refuses if pre-dispatch payment check fails on a send step).
    pub unattended: bool,
    /// Whether the command sends (submit, post, or upload).
    pub sends: bool,
    /// The key of the text the step sends, its editor and the fields beside it; empty when none was read.
    pub sent_text_key: String,
}

/// A classified step: its class, what the person is shown, and what an approval of it binds (what
/// `approval::classify::classify` returns; `None` there when the step needs no approval).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BrowserApprovalAsk {
    pub kind: BrowserApprovalKind,
    pub prompt: BrowserApprovalPrompt,
    pub binding: Binding,
}

/// How far an allowing answer reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Remember {
    /// This step only.
    #[default]
    Once,
    /// The asking session's later steps of the same kind.
    Session,
    /// A standing allow, saved.
    Always,
}

/// The person's (or a standing rule's) answer to a [`BrowserApprovalPrompt`].
#[derive(Debug, Clone, PartialEq)]
pub enum ApprovalAnswer {
    Allow {
        remember: Remember,
    },
    /// `reason` is the person's note, empty when none.
    Deny {
        reason: String,
    },
}

/// The person has taken the page over (a phone's or the desktop's takeover): held until dropped. The engine's work for that
/// session ends through [`TakeoverGuard::cancelled`].
pub struct TakeoverGuard {
    cancelled: CancellationToken,
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl TakeoverGuard {
    pub fn new(cancelled: CancellationToken, on_drop: Option<Box<dyn FnOnce() + Send>>) -> Self {
        Self { cancelled, on_drop }
    }

    /// Fires when the takeover ends the running command.
    pub fn cancelled(&self) -> CancellationToken {
        self.cancelled.clone()
    }

    /// What the stopped command fails with once [`Self::cancelled`] fired (`drainOperations` aborts with this text).
    pub const STOPPED: &'static str = "Browser Use stopped: the user took over this session";
}

impl Drop for TakeoverGuard {
    fn drop(&mut self) {
        if let Some(release) = self.on_drop.take() {
            release();
        }
    }
}

impl std::fmt::Debug for TakeoverGuard {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("TakeoverGuard").field("cancelled", &self.cancelled.is_cancelled()).finish()
    }
}

/// What a path is, as the file port reads it (`realpath` then `stat`, as `action-approval.ts` binds an upload's files: the
/// approved file is the canonical one, and it must still have the size and modification time it had when the person was asked).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileFacts {
    pub exists: bool,
    pub is_file: bool,
    pub size: u64,
    /// The path with every link resolved; `None` when it could not be resolved.
    pub canonical: Option<PathBuf>,
    /// The last modification time; `None` when the platform does not report one.
    pub modified: Option<SystemTime>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    #[test]
    fn a_takeover_guard_releases_once_when_dropped() {
        let released = Arc::new(AtomicBool::new(false));
        let flag = released.clone();
        let token = CancellationToken::new();
        let guard = TakeoverGuard::new(token.clone(), Some(Box::new(move || flag.store(true, Ordering::SeqCst))));
        assert!(!guard.cancelled().is_cancelled());
        assert_eq!(TakeoverGuard::STOPPED, "Browser Use stopped: the user took over this session");
        token.cancel();
        assert!(guard.cancelled().is_cancelled());
        assert!(!released.load(Ordering::SeqCst));
        drop(guard);
        assert!(released.load(Ordering::SeqCst));
    }
}
