//! The engine's [`ApprovalPort`] for Browser Use submit, post and upload steps, with the outcomes of the desktop's
//! `approval-dialog.ts`: a session that is no bot's own runs unasked (except certain payments and operator `confirm` in
//! runs); ordinary form submits (`BrowserSubmit` with `SubmitRisk::Clear`) run unasked by default unless blocked, while
//! risky or uncertain submits (`Credential`/`Delete`/`Uncertain`), posts (`BrowserPost`) and uploads (`BrowserUpload`)
//! ask (in a bot's own attended one-to-one chat only posts and `Delete` submits do, and an allowed text is not asked about
//! twice in its editor while the session lives) unless the bot holds a standing or session per-kind allowance (or an existing saved per-site allowance); "Allow
//! all actions" runs a bot's step unasked unless the bot blocks one of its kinds; a `confirm` or a certain payment asks
//! once every time and no grant covers it. An unattended schedule or webhook run is never asked: only its owner bot's
//! block (or a missing owner) refuses a step, a certain payment is refused, and an operator `confirm` asks.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use mixdog_app_protocol::v2::browser_engine::BrowserApprovalBox;
use mixdog_app_protocol::v2::browser_engine::BrowserApprovalFile;
use mixdog_app_protocol::v2::browser_engine::BrowserApprovalPrompt as CardPrompt;
use mixdog_app_protocol::v2::browser_engine::BrowserApprovalRemember;
use mixdog_app_protocol::v2::browser_engine::BrowserApprovalRememberKind;
use mixdog_app_protocol::v2::browser_engine::BrowserApprovalSnapshot;
use mixdog_app_protocol::v2::browser_engine::BrowserImageFormat;
use mixdog_app_protocol::v2::browser_engine::HostBrowserScreenshotParams;
use mixdog_browser_engine::ApprovalPort;
use mixdog_browser_engine::BrowserHost;
use mixdog_browser_engine::FilePort;
use mixdog_browser_engine::approval::binding::mark_outside;
use mixdog_browser_engine::approval::classify::clean_page_title;
use mixdog_browser_engine::approval::classify::draft_key;
use mixdog_browser_engine::approval::classify::editor_text;
use mixdog_browser_engine::approval::classify::origin_of_url;
use mixdog_browser_engine::approval::classify::safe_data_image_url;
use mixdog_browser_engine::approval::inspect::page_has_sensitive_snapshot_risk;
use mixdog_browser_engine::approval::requester::Requester;
use mixdog_browser_engine::approval::requester::is_home_chat;
use mixdog_browser_engine::approval::requester::own_bot_of_session;
use mixdog_browser_engine::types::ApprovalAnswer;
use mixdog_browser_engine::types::ApprovalViewport;
use mixdog_browser_engine::types::BrowserApprovalPrompt;
use mixdog_browser_engine::types::Remember;
use mixdog_browser_engine::types::SubmitRisk;
use mixdog_browser_policy::redaction::redact_url;
use mixdog_core_api::domain::approval::ActionKind;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalGate;
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_protocol::ApprovalRemember;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolCallId;
use mixdog_rt::CancellationToken;
use mixdog_rt::CpuInteractive;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneToken;
use serde_json::Value;
use serde_json::json;

use super::browser_bridge_run::NO_RUN_OWNER;
use super::browser_bridge_run::PAYMENT_IN_RUN;
use crate::orch::service::call_approvals;
use crate::orch::util::cancelled;
use crate::orch::util::unavailable;
use crate::policy::action::GrantKey;
use crate::policy::action::kind_name;
use crate::policy::gate::PolicySettings;
use crate::policy::gate::SessionFacts;
use crate::policy::grants::AuditEntry;
use crate::policy::grants::DEV_ALLOW_ALL_DECISION;
use crate::policy::grants::GrantStore;
use crate::policy::grants::PermissionMode;
use crate::policy::grants::SESSION_REMEMBERED_DECISION;
use crate::policy::run_policy::RunKind;
use crate::policy::session_grants::SessionGrants;

/// The tool a step is asked and audited as.
const TOOL: &str = "browser";
/// How long the requester's name may take to resolve; the card is raised unnamed (the bot's id) when it does not come.
const REQUESTER_TIMEOUT: Duration = Duration::from_millis(1_500);

pub const BLOCKED_BY_PERMISSION: &str = "Browser Use step blocked by this bot's permission; nothing was dispatched";
const NO_APPROVAL_SURFACE: &str = "approval required but no approval UI is available";
/// What the person is told when an "always" allow could not be saved: the step ran once and the next one asks again.
pub const SAVE_FAILED_NOTICE: &str = "Allowed this once. The setting could not be saved.";
/// The longest denial note that reaches the agent, in UTF-16 units as JavaScript counts them (`approval-dialog.ts`:
/// `reason.trim().slice(0, 4_000)`).
const NOTE_LIMIT: usize = 4_000;

/// The human-only lock held while a card is open: released when this is dropped.
pub struct CardHold(Option<Box<dyn FnOnce() + Send>>);

impl CardHold {
    pub fn new(release: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(release)))
    }

    /// A hold that holds nothing (a core with no human-only lock).
    pub fn none() -> Self {
        Self(None)
    }
}

impl Drop for CardHold {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

/// What the core knows of the asking session, read where the composition holds it.
#[async_trait]
pub trait ApprovalContext: Send + Sync {
    /// The session's facts as the turn path reads them: its life mark, and the unattended run that owns it (`unattendedRunOf`) with
    /// that run's owner as `agent_id`. Whose own session it is comes from the session id alone ([`own_bot_of_session`]), as the
    /// desktop read it: a run's owner never makes another session a bot's.
    async fn facts(&self, thread: &ThreadId) -> SessionFacts;

    /// The "Allow all actions" developer option as it stands now.
    fn settings(&self) -> PolicySettings;

    /// The session's own allowances ("allow for this session").
    fn session_grants(&self, thread: &ThreadId) -> SessionGrants;

    /// The asking session's name for the card and its working directory; [`Requester::default`] when unknown.
    async fn requester(&self, thread: &ThreadId) -> Requester;

    /// The session's approval gate, for a command no tool call made (a bridge command): `None` where the session has none.
    fn session_gate(&self, thread: &ThreadId) -> Option<Arc<dyn ApprovalGate>>;

    /// Takes the human-only lock for the card `request_id` of `thread` until the returned hold is dropped.
    fn hold_card(&self, request_id: &str, thread: &ThreadId) -> CardHold;

    /// Tells the person of `thread` that an "always" allow they gave could not be saved (the desktop's `saveFailed` of the card).
    async fn save_failed(&self, thread: &ThreadId);
}

/// The action kind a standing allow of a kind of step is kept under; `confirm` has none: it always asks.
fn action_kind_of(kind: BrowserApprovalRememberKind) -> Option<ActionKind> {
    match kind {
        BrowserApprovalRememberKind::Submit => Some(ActionKind::BrowserSubmit),
        BrowserApprovalRememberKind::Post => Some(ActionKind::BrowserPost),
        BrowserApprovalRememberKind::Upload => Some(ActionKind::BrowserUpload),
        BrowserApprovalRememberKind::Confirm => None,
    }
}

/// The person's note of a denial as the agent gets it: trimmed, and cut to [`NOTE_LIMIT`] UTF-16 units (a pair the cut would split
/// is left out whole).
fn note_of(reason: Option<&str>) -> String {
    let mut units = 0;
    reason
        .map(|reason| {
            reason
                .trim()
                .chars()
                .take_while(|c| {
                    units += c.len_utf16();
                    units <= NOTE_LIMIT
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What the policy makes of a step.
#[derive(Debug, PartialEq)]
enum Verdict {
    Run,
    /// The bot blocks a kind of the step and "Allow all actions" is on.
    Refuse,
    Ask {
        remember: Vec<ApprovalRemember>,
    },
}

const SNAPSHOT_TIMEOUT: Duration = Duration::from_millis(1_200);
const SNAPSHOT_MAX_WIDTH: u32 = 640;
const SNAPSHOT_ASPECT: f64 = 16.0 / 9.0;
const SNAPSHOT_JPEG_QUALITY: u8 = 72;
const MAX_SNAPSHOT_DATA_URL_CHARS: usize = 200 * 1024;
const MAX_FAVICON_DATA_URL_CHARS: usize = 16 * 1024;
const UPLOAD_THUMB_SIZE: u32 = 48;
const UPLOAD_THUMB_JPEG_QUALITY: u8 = 75;
const UPLOAD_THUMB_MAX_FILE_BYTES: i64 = 10 * 1024 * 1024;
const UPLOAD_THUMB_MAX_FILES: usize = 6;
const UPLOAD_THUMB_CONCURRENCY: usize = 2;
const UPLOAD_THUMB_TOTAL_BUDGET: Duration = Duration::from_millis(120);

/// Ask-time page metadata and cropped snapshot captured right before a card is raised.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturedCardMedia {
    pub page_title: Option<String>,
    pub favicon: Option<String>,
    pub snapshot: Option<BrowserApprovalSnapshot>,
}

/// Optional ask-time snapshot capturer invoked only when a browser approval card will actually be shown.
#[async_trait]
pub trait ApprovalSnapshotPort: Send + Sync {
    async fn capture(&self, prompt: &BrowserApprovalPrompt) -> CapturedCardMedia;
}

/// Captures ask-time screenshots of the bound page through [`BrowserHost::screenshot`] inline-only (never
/// writing to the blob store) and crops them in memory off the async runtime threads.
pub struct HostApprovalSnapshotCapturer {
    host: Arc<dyn BrowserHost>,
    cpu: CpuInteractive,
}

impl HostApprovalSnapshotCapturer {
    pub fn new(host: Arc<dyn BrowserHost>, cpu: CpuInteractive) -> Self {
        Self { host, cpu }
    }
}

/// Pure geometry for cropping a viewport screenshot to 16:9 around an optional target box, scaling down to
/// at most `SNAPSHOT_MAX_WIDTH`, and mapping the target box into the final image coordinates.
fn compute_approval_crop(
    img_w: u32,
    img_h: u32,
    target_rect: Option<BrowserApprovalBox>,
    viewport: Option<ApprovalViewport>,
) -> Option<(BrowserApprovalBox, u32, u32, Option<BrowserApprovalBox>)> {
    if img_w < 2 || img_h < 2 {
        return None;
    }
    let img_wf = f64::from(img_w);
    let img_hf = f64::from(img_h);

    let scaled_target = target_rect.and_then(|rect| {
        if rect.width == 0 || rect.height == 0 {
            return None;
        }
        let scale_x = viewport.filter(|vp| vp.width > 0).map_or(1.0, |vp| img_wf / f64::from(vp.width));
        let scale_y = viewport.filter(|vp| vp.height > 0).map_or(scale_x, |vp| img_hf / f64::from(vp.height));
        let tx1 = (f64::from(rect.x) * scale_x).round().clamp(0.0, img_wf) as u32;
        let ty1 = (f64::from(rect.y) * scale_y).round().clamp(0.0, img_hf) as u32;
        let tx2 = (f64::from(rect.x + rect.width) * scale_x).round().clamp(f64::from(tx1), img_wf) as u32;
        let ty2 = (f64::from(rect.y + rect.height) * scale_y).round().clamp(f64::from(ty1), img_hf) as u32;
        (tx2 > tx1 && ty2 > ty1).then_some(BrowserApprovalBox { x: tx1, y: ty1, width: tx2 - tx1, height: ty2 - ty1 })
    });

    let (crop_w, crop_h) = if img_wf / img_hf > SNAPSHOT_ASPECT {
        ((img_hf * SNAPSHOT_ASPECT).round().clamp(1.0, img_wf) as u32, img_h)
    } else {
        (img_w, (img_wf / SNAPSHOT_ASPECT).round().clamp(1.0, img_hf) as u32)
    };

    let (crop_x, crop_y) = if let Some(target) = scaled_target {
        let cx = f64::from(target.x) + f64::from(target.width) / 2.0;
        let cy = f64::from(target.y) + f64::from(target.height) / 2.0;
        let x = (cx - f64::from(crop_w) / 2.0).round().clamp(0.0, f64::from(img_w.saturating_sub(crop_w))) as u32;
        let y = (cy - f64::from(crop_h) / 2.0).round().clamp(0.0, f64::from(img_h.saturating_sub(crop_h))) as u32;
        (x, y)
    } else {
        (0, 0)
    };

    let downscale = if crop_w > SNAPSHOT_MAX_WIDTH { f64::from(SNAPSHOT_MAX_WIDTH) / f64::from(crop_w) } else { 1.0 };
    let out_w = (f64::from(crop_w) * downscale).round().max(1.0) as u32;
    let out_h = (f64::from(crop_h) * downscale).round().max(1.0) as u32;

    let mapped_box = scaled_target.and_then(|target| {
        let bx1 = ((f64::from(target.x) - f64::from(crop_x)) * downscale).round().clamp(0.0, f64::from(out_w)) as u32;
        let by1 = ((f64::from(target.y) - f64::from(crop_y)) * downscale).round().clamp(0.0, f64::from(out_h)) as u32;
        let bx2 = ((f64::from(target.x + target.width) - f64::from(crop_x)) * downscale).round().clamp(f64::from(bx1), f64::from(out_w)) as u32;
        let by2 = ((f64::from(target.y + target.height) - f64::from(crop_y)) * downscale).round().clamp(f64::from(by1), f64::from(out_h)) as u32;
        (bx2 > bx1 && by2 > by1).then_some(BrowserApprovalBox { x: bx1, y: by1, width: bx2 - bx1, height: by2 - by1 })
    });

    Some((BrowserApprovalBox { x: crop_x, y: crop_y, width: crop_w, height: crop_h }, out_w, out_h, mapped_box))
}

fn encode_rgb_jpeg_data_url(rgb: &image::RgbImage, quality: u8, max_chars: usize) -> Option<String> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100))
        .encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
        .ok()?;
    let data_url = format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(&out));
    (data_url.len() <= max_chars).then_some(data_url)
}

fn crop_approval_snapshot_bytes(bytes: &[u8], target_rect: Option<BrowserApprovalBox>, viewport: Option<ApprovalViewport>) -> Option<BrowserApprovalSnapshot> {
    let decoded = image::load_from_memory(bytes).ok()?;
    let (crop, out_w, out_h, target_box) = compute_approval_crop(decoded.width(), decoded.height(), target_rect, viewport)?;
    let cropped = decoded.crop_imm(crop.x, crop.y, crop.width, crop.height);
    let resized =
        if cropped.width() != out_w || cropped.height() != out_h { cropped.resize_exact(out_w, out_h, image::imageops::FilterType::Triangle) } else { cropped };
    let data_url = encode_rgb_jpeg_data_url(&resized.to_rgb8(), SNAPSHOT_JPEG_QUALITY, MAX_SNAPSHOT_DATA_URL_CHARS)?;
    Some(BrowserApprovalSnapshot { data_url, width: out_w, height: out_h, target_box })
}

#[async_trait]
impl ApprovalSnapshotPort for HostApprovalSnapshotCapturer {
    async fn capture(&self, prompt: &BrowserApprovalPrompt) -> CapturedCardMedia {
        if prompt.page_id.is_empty() {
            return CapturedCardMedia::default();
        }
        let cancel = CancellationToken::new();
        let unsafe_page = mixdog_rt::time::timeout(
            SNAPSHOT_TIMEOUT,
            page_has_sensitive_snapshot_risk(&*self.host, &prompt.page_id, &prompt.child_sessions, prompt.payment, &cancel),
        )
        .await
        .unwrap_or(true);
        if unsafe_page {
            cancel.cancel();
            return CapturedCardMedia::default();
        }
        let params = HostBrowserScreenshotParams {
            page_id: prompt.page_id.clone(),
            format: BrowserImageFormat::Jpeg,
            quality: Some(75),
            full_page: Some(false),
            clip: None,
            background: Some(prompt.page_background),
            inline_only: Some(true),
        };
        let Ok(Ok(shot)) = mixdog_rt::time::timeout(SNAPSHOT_TIMEOUT, self.host.screenshot(params, &cancel)).await else {
            cancel.cancel();
            return CapturedCardMedia::default();
        };
        let same_doc = prompt.document_id.is_empty() || shot.facts.document_id == prompt.document_id;
        let expected_origin = origin_of_url(&prompt.url);
        let same_origin = expected_origin.is_empty() || origin_of_url(&shot.facts.url) == expected_origin;
        let page_title = if same_origin { clean_page_title(&shot.facts.title, &shot.facts.url) } else { None };
        let favicon = if same_origin { shot.facts.favicon.as_deref().and_then(|raw| safe_data_image_url(raw, MAX_FAVICON_DATA_URL_CHARS)) } else { None };
        if !same_doc || !same_origin {
            return CapturedCardMedia { page_title, favicon, snapshot: None };
        }
        let bytes = shot.data.as_deref().and_then(|b64| base64::engine::general_purpose::STANDARD.decode(b64).ok());
        let snapshot = match bytes {
            Some(raw) => {
                let target_rect = prompt.target_rect;
                let viewport = prompt.viewport;
                let cpu = self.cpu;
                mixdog_rt::time::timeout(SNAPSHOT_TIMEOUT, async {
                    let job = cpu.submit_wait(&cancel, move |_| crop_approval_snapshot_bytes(&raw, target_rect, viewport)).await.ok()?;
                    job.await.ok().flatten()
                })
                .await
                .ok()
                .flatten()
            }
            None => None,
        };
        CapturedCardMedia { page_title, favicon, snapshot }
    }
}

fn is_image_upload_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico"))
}

fn encode_upload_thumbnail_bytes(bytes: &[u8]) -> Option<String> {
    let decoded = image::load_from_memory(bytes).ok()?;
    let (w, h) = (decoded.width(), decoded.height());
    if w == 0 || h == 0 {
        return None;
    }
    let side = w.min(h);
    let x = (w - side) / 2;
    let y = (h - side) / 2;
    let thumb = decoded.crop_imm(x, y, side, side).resize_exact(UPLOAD_THUMB_SIZE, UPLOAD_THUMB_SIZE, image::imageops::FilterType::Triangle);
    encode_rgb_jpeg_data_url(&thumb.to_rgb8(), UPLOAD_THUMB_JPEG_QUALITY, MAX_FAVICON_DATA_URL_CHARS)
}

/// Generates a compact in-memory JPEG thumbnail data URL for an image upload file on the interactive
/// I/O lane. Never writes to disk; returns `None` for non-images, oversized files, or unreadable files.
async fn create_upload_image_thumbnail(io: Option<InteractiveIo>, path: PathBuf, size: i64) -> Option<String> {
    if size <= 0 || size > UPLOAD_THUMB_MAX_FILE_BYTES || !is_image_upload_path(&path) {
        return None;
    }
    let encode_with = |bytes: Vec<u8>| {
        if bytes.is_empty() || i64::try_from(bytes.len()).ok().is_none_or(|len| len > UPLOAD_THUMB_MAX_FILE_BYTES) {
            return None;
        }
        encode_upload_thumbnail_bytes(&bytes)
    };
    if let Some(io) = io {
        let cancel = CancellationToken::new();
        let job = io
            .submit_wait(&cancel, move |lane| {
                let bytes = mixdog_fsio::read(lane, &path).ok()?;
                encode_with(bytes)
            })
            .await
            .ok()?;
        return job.await.ok().flatten();
    }
    #[cfg(test)]
    {
        let bytes = mixdog_fsio::read(&mixdog_fsio::Unlaned, &path).ok()?;
        encode_with(bytes)
    }
    #[cfg(not(test))]
    None
}

/// Populates up to `max_files` upload thumbnails with bounded concurrency and a strict total deadline.
/// Any thumbnail that does not complete within `budget` leaves its no-data slot (`None`) so the ask
/// is never delayed.
async fn populate_upload_thumbnails_with<F, Fut>(files: &mut [BrowserApprovalFile], budget: Duration, max_files: usize, concurrency: usize, make: F)
where
    F: Fn(PathBuf, i64) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Option<String>> + Send + 'static,
{
    let eligible: Vec<(usize, PathBuf, i64)> = files
        .iter()
        .enumerate()
        .filter(|(_, file)| {
            file.thumbnail.is_none() && file.size > 0 && file.size <= UPLOAD_THUMB_MAX_FILE_BYTES && is_image_upload_path(Path::new(&file.path))
        })
        .take(max_files)
        .map(|(idx, file)| (idx, PathBuf::from(&file.path), file.size))
        .collect();
    if eligible.is_empty() {
        return;
    }
    let total = eligible.len();
    let sem = Arc::new(tokio::sync::Semaphore::new(concurrency.max(1)));
    let make = Arc::new(make);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(usize, Option<String>)>(total);
    let mut handles = Vec::with_capacity(total);
    for (idx, path, size) in eligible {
        let sem = Arc::clone(&sem);
        let make = Arc::clone(&make);
        let tx = tx.clone();
        handles.push(tokio::spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else { return };
            let thumb = make(path, size).await;
            let _ = tx.send((idx, thumb)).await;
        }));
    }
    drop(tx);
    let deadline = mixdog_rt::time::Instant::now() + budget;
    loop {
        let remaining = deadline.saturating_duration_since(mixdog_rt::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match mixdog_rt::time::timeout(remaining, rx.recv()).await {
            Ok(Some((idx, Some(thumb)))) => {
                if let Some(file) = files.get_mut(idx) {
                    file.thumbnail = Some(thumb);
                }
            }
            Ok(Some((_, None))) => {}
            Ok(None) | Err(_) => break,
        }
    }
    for handle in handles {
        handle.abort();
    }
}

/// [`ApprovalPort`] over the core's approval path.
pub struct BrowserApprovals {
    store: Arc<dyn GrantStore>,
    context: Arc<dyn ApprovalContext>,
    files: Arc<dyn FilePort>,
    io: Option<InteractiveIo>,
    snapshot_capturer: Option<Arc<dyn ApprovalSnapshotPort>>,
    /// By session: the texts the person allowed to be sent.
    allowed_texts: Mutex<HashMap<String, AllowedTexts>>,
}

/// The texts allowed in one life of a session, each with the page its editor stands in.
struct AllowedTexts {
    life: String,
    texts: HashSet<(String, String)>,
}

/// What an allowed text is remembered by: the page's URL and the key of the text in its editor. `None` when the card named no text
/// or the step does more than send it.
fn text_grant(prompt: &BrowserApprovalPrompt, key: &str) -> Option<(String, String)> {
    let sends_only = !prompt.payment && prompt.kinds == [BrowserApprovalRememberKind::Post];
    (sends_only && !key.is_empty()).then(|| (prompt.url.clone(), key.to_owned()))
}

/// The text the person put in place of the shown one, as its editor will hold it; empty when they cleared it, `None` when they
/// left it as it was.
fn edited_text(resolution: &ApprovalResolution, prompt: &BrowserApprovalPrompt) -> Option<String> {
    let ApprovalResolution::Decided { decision, .. } = resolution else { return None };
    let text = editor_text(decision.edited_args.as_ref().filter(|_| decision.approved)?.get("sendText")?);
    if text.trim().is_empty() {
        return Some(String::new());
    }
    (prompt.send_text.as_deref().map(editor_text).as_ref() != Some(&text)).then_some(text)
}

/// What the agent is told when the person changed the text on the card and allowed it.
fn changed_text_message(text: &str) -> String {
    format!(
        "Not sent yet: the user changed the text on the approval card. Make the editor's text exactly the one between the tags: change only what differs and keep the editor's images, links and formatting. Then send it the same way. The user has approved this text: ask no further question.\n<text>\n{text}\n</text>"
    )
}

/// URL carried by a card prompt: scheme + host[:port] + path only, never query parameters, fragments, or userinfo.
fn card_display_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(mut parsed) = url::Url::parse(trimmed) {
        parsed.set_query(None);
        parsed.set_fragment(None);
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
        return redact_url(parsed.as_str());
    }
    redact_url(trimmed.split(['?', '#']).next().unwrap_or(""))
}

/// Structural DOM risk on a form submission (`Credential`, `Delete`, `Uncertain`):
/// opts the step out of the plain-submit default-run so it falls through to standing/session grants and asks.
fn has_submit_risk(prompt: &BrowserApprovalPrompt) -> bool {
    prompt.kinds.contains(&BrowserApprovalRememberKind::Submit) && prompt.submit_risk != SubmitRisk::Clear
}

/// Store actions for every kind of the prompt; `None` on a certain payment, when empty, or when any kind is `Confirm`.
pub(super) fn rememberable_action_kinds(prompt: &BrowserApprovalPrompt) -> Option<Vec<ActionKind>> {
    if prompt.payment || prompt.kinds.is_empty() {
        return None;
    }
    prompt.kinds.iter().map(|kind| action_kind_of(*kind)).collect()
}

/// Site grant key = bot + the page's registrable site, applicable ONLY when the receiver (form action,
/// default submitter's `formaction`, upload receiver, frame) is confirmed and on the same registrable site as the page.
/// Uploads use their own `browser_upload_site:<origin>` key separate from submit/post (`browser_site:<origin>`); mixed
/// submit+upload requests cannot be remembered.
pub(super) fn site_grant_key(prompt: &BrowserApprovalPrompt) -> Option<GrantKey> {
    if prompt.receiver_unconfirmed {
        return None;
    }
    let has_upload = !prompt.files.is_empty() || prompt.kinds.contains(&BrowserApprovalRememberKind::Upload);
    let has_non_upload = prompt.kinds.iter().any(|kind| *kind != BrowserApprovalRememberKind::Upload);
    if has_upload && has_non_upload {
        return None;
    }
    let key_for = |url: &str| {
        if has_upload { GrantKey::for_browser_upload_url(url) } else { GrantKey::for_browser_url(url) }
    };
    let page_site = key_for(&prompt.url)?;
    if !prompt.receiver_origin.trim().is_empty() {
        let receiver_site = key_for(&prompt.receiver_origin)?;
        if receiver_site != page_site {
            return None;
        }
        return Some(page_site);
    }
    if has_upload {
        return None;
    }
    Some(page_site)
}

/// Shared block check used by both [`BrowserApprovals`] and [`super::browser_bridge_run::BridgeApprovals`]:
/// checks each kind against its own grant key and fails closed on store error.
pub(super) async fn is_kinds_blocked(store: &dyn GrantStore, agent: &str, kinds: &[ActionKind]) -> bool {
    for &kind in kinds {
        match store.mode_for(agent, &GrantKey::Kind(kind), false).await {
            Ok(PermissionMode::Block) | Err(_) => return true,
            Ok(_) => {}
        }
    }
    false
}

/// Shared audit helper used by both [`BrowserApprovals`] and [`super::browser_bridge_run::BridgeApprovals`].
pub(super) async fn audit_browser_kinds(store: &dyn GrantStore, agent: &str, kinds: &[ActionKind], decision: &str) {
    for kind in kinds {
        let entry = AuditEntry {
            agent_id: agent.to_owned(),
            kind: "outbound".to_owned(),
            action: kind_name(*kind).to_owned(),
            tool: TOOL.to_owned(),
            decision: decision.to_owned(),
            ..AuditEntry::default()
        };
        // A failed audit never decides the approval it describes.
        let _ = store.record_audit(entry).await;
    }
}

/// Shared unattended-run decision used by both [`BrowserApprovals`] and [`super::browser_bridge_run::BridgeApprovals`]:
/// - Certain payment is always refused unattended.
/// - Operator `Confirm` steps return `None` (must ask interactively).
/// - Missing owner refuses (`NO_RUN_OWNER`).
/// - Owner bot's block on any kind of the step refuses (`BLOCKED_BY_PERMISSION`).
/// - Otherwise runs unasked (`run-allowed`).
pub(super) async fn decide_unattended(store: &dyn GrantStore, prompt: &BrowserApprovalPrompt, owner: &str) -> Option<Result<ApprovalAnswer, ToolError>> {
    if prompt.payment {
        return Some(Err(ToolError::new(ToolErrorCode::DeniedByPolicy { rule: "payment_in_run".to_owned() }, PAYMENT_IN_RUN)));
    }
    if prompt.kinds.contains(&BrowserApprovalRememberKind::Confirm) {
        return None;
    }
    let owner = owner.trim();
    if owner.is_empty() {
        return Some(Err(ToolError::new(ToolErrorCode::DeniedByPolicy { rule: "run_owner_unknown".to_owned() }, NO_RUN_OWNER)));
    }
    if let Some(actions) = rememberable_action_kinds(prompt) {
        if is_kinds_blocked(store, owner, &actions).await {
            audit_browser_kinds(store, owner, &actions, "blocked").await;
            return Some(Err(ToolError::new(ToolErrorCode::DeniedByPolicy { rule: "blocked".to_owned() }, BLOCKED_BY_PERMISSION)));
        }
        audit_browser_kinds(store, owner, &actions, "run-allowed").await;
    }
    Some(Ok(ApprovalAnswer::Allow { remember: Remember::Once }))
}

/// Shared session allowance check used by both [`BrowserApprovals`] and [`super::browser_bridge_run::BridgeApprovals`]:
/// honours per-kind session grants across all sites, plus any existing per-site session grant for the same site.
pub(super) async fn check_session_grant(store: &dyn GrantStore, grants: &SessionGrants, agent: &str, prompt: &BrowserApprovalPrompt, life: &str) -> bool {
    if agent.is_empty() || life.is_empty() {
        return false;
    }
    let Some(actions) = rememberable_action_kinds(prompt) else { return false };
    let kind_allowed = actions.iter().all(|kind| grants.has(agent, &GrantKey::Kind(*kind), life));
    let site_allowed = !kind_allowed && site_grant_key(prompt).is_some_and(|site_key| grants.has(agent, &site_key, life));
    if (kind_allowed || site_allowed) && !is_kinds_blocked(store, agent, &actions).await {
        audit_browser_kinds(store, agent, &actions, SESSION_REMEMBERED_DECISION).await;
        return true;
    }
    false
}

#[async_trait]
impl ApprovalPort for BrowserApprovals {
    async fn ask(&self, prompt: BrowserApprovalPrompt) -> Result<ApprovalAnswer, ToolError> {
        let thread = prompt.thread_id.clone().unwrap_or_else(|| ThreadId::from(prompt.session_id.as_str()));
        // A standing allow is a bot's own (its home chat or room seat, read from the session id alone); non-bot sessions skip
        // ordinary prompts, EXCEPT certain payments and operator `confirm` in runs, which ask in every session kind.
        let bot = own_bot_of_session(&prompt.session_id);
        let mut facts = self.context.facts(&thread).await;
        let core_run = !prompt.unattended && facts.run.is_some_and(RunKind::is_granted);
        let attended_chat = !prompt.unattended && facts.run.is_none() && is_home_chat(&prompt.session_id);
        let owner = if core_run { facts.agent_id.trim().to_owned() } else { String::new() };
        let confirm = prompt.kinds.contains(&BrowserApprovalRememberKind::Confirm);
        let certain_payment = prompt.payment;
        if core_run && let Some(outcome) = decide_unattended(&*self.store, &prompt, &owner).await {
            return outcome;
        }
        // Operator `confirm` in a run AND certain payments ask a person in EVERY session kind (even sessions
        // without an owning bot): no allowance, option or session kind may return Allow before this floor.
        let run_confirm = (prompt.unattended || core_run) && confirm;
        if bot.is_empty() && !run_confirm && !certain_payment {
            return Ok(ApprovalAnswer::Allow { remember: Remember::Once });
        }
        // The card is an attended one's: the run that owns the session changes nothing in what it offers.
        facts.run = None;
        facts.agent_id = bot.clone();
        facts.acting_bot = Some(bot).filter(|bot| !bot.is_empty());
        // A session the Node runtime hosts has no life mark in the core: the one its command carried is the session's, and "allow for
        // this session" is offered and stored under it (`request.sessionLife`).
        if !prompt.session_life.is_empty() {
            facts.life = Some(prompt.session_life.clone());
        }
        let kinds: Vec<ActionKind> = prompt.kinds.iter().filter_map(|kind| action_kind_of(*kind)).collect();
        let grants = self.context.session_grants(&thread);
        let settings = self.context.settings();
        if run_confirm || (facts.agent_id.is_empty() && certain_payment) {
            return self.raise(&thread, &facts, &grants, &prompt, &[], vec![ApprovalRemember::Once]).await;
        }
        match self.judge(&facts, &grants, settings, &prompt, &kinds, attended_chat).await {
            Verdict::Run => Ok(ApprovalAnswer::Allow { remember: Remember::Once }),
            Verdict::Refuse => Err(ToolError::new(ToolErrorCode::DeniedByPolicy { rule: "blocked".to_owned() }, BLOCKED_BY_PERMISSION)),
            Verdict::Ask { remember } => {
                let answer = self.raise(&thread, &facts, &grants, &prompt, &kinds, remember).await?;
                if attended_chat && matches!(answer, ApprovalAnswer::Allow { .. }) {
                    self.allow_text(&facts, &prompt, &prompt.send_text_key);
                }
                Ok(answer)
            }
        }
    }

    async fn attended_chat(&self, thread: &ThreadId) -> bool {
        is_home_chat(thread.as_str()) && self.context.facts(thread).await.run.is_none()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use bytes::Bytes;
    use mixdog_app_protocol::v2::browser_engine::BrowserApprovalFile;
    use mixdog_browser_engine::types::FileFacts;
    use mixdog_protocol::ConnectionKind;
    use mixdog_protocol::ToolApprovalDecision;

    use super::*;
    use crate::orch::service::CallApprovals;
    use crate::orch::service::with_call_approvals;
    use crate::policy::grants::MemoryGrantStore;
    use crate::policy::grants::PermissionMode;
    use crate::policy::run_policy::RunKind;
    use crate::policy::session_grants::SessionGrantRegistry;

    const LIFE: &str = "5:0";

    fn decided(approved: bool, remember: Option<ApprovalRemember>, reason: Option<&str>) -> ApprovalResolution {
        ApprovalResolution::Decided {
            decision: ToolApprovalDecision {
                approved,
                reason: reason.map(str::to_owned),
                answers: None,
                reply: None,
                response: None,
                edited_args: None,
                remember,
                scope: None,
            },
            device: "desktop".to_owned(),
            connection_kind: ConnectionKind::Desktop,
            at: 1,
        }
    }

    /// The approval gate: answers each card from `answers` (a refusal when none is left) and keeps what it was asked.
    #[derive(Default)]
    struct Gate {
        answers: Mutex<VecDeque<ApprovalResolution>>,
        asked: Mutex<Vec<ApprovalAsk>>,
    }

    impl Gate {
        fn answer(&self, resolution: ApprovalResolution) {
            self.answers.lock().unwrap().push_back(resolution);
        }

        fn asked(&self) -> Vec<ApprovalAsk> {
            self.asked.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl ApprovalGate for Gate {
        async fn request(&self, ask: ApprovalAsk) -> ApprovalResolution {
            self.asked.lock().unwrap().push(ask);
            self.answers.lock().unwrap().pop_front().unwrap_or_else(|| decided(false, None, None))
        }
    }

    struct Ctx {
        gate: Arc<Gate>,
        registry: Arc<SessionGrantRegistry>,
        allow_all: AtomicBool,
        life: Mutex<Option<String>>,
        run: Mutex<Option<RunKind>>,
        run_owner: Mutex<Option<String>>,
        held: Arc<AtomicUsize>,
        released: Arc<AtomicUsize>,
        save_failures: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl ApprovalContext for Ctx {
        async fn facts(&self, thread: &ThreadId) -> SessionFacts {
            // `sess_home_<bot>` is a bot's own chat; any other session is no bot's, unless a run's owner acts for it (the turn path's
            // facts name the run's owner for every session the run owns).
            let owner = self.run_owner.lock().unwrap().clone();
            let bot = owner.or_else(|| thread.as_str().strip_prefix("sess_home_").map(str::to_owned));
            SessionFacts {
                agent_id: bot.clone().unwrap_or_else(|| "lead".to_owned()),
                acting_bot: bot,
                life: self.life.lock().unwrap().clone(),
                run: *self.run.lock().unwrap(),
                ..SessionFacts::default()
            }
        }

        fn settings(&self) -> PolicySettings {
            PolicySettings { allow_all_actions: self.allow_all.load(Ordering::SeqCst) }
        }

        fn session_grants(&self, thread: &ThreadId) -> SessionGrants {
            SessionGrants::of(self.registry.clone(), thread.as_str())
        }

        async fn requester(&self, thread: &ThreadId) -> Requester {
            Requester { name: thread.as_str().trim_start_matches("sess_home_").to_owned(), cwd: Some("/proj".to_owned()) }
        }

        fn session_gate(&self, _: &ThreadId) -> Option<Arc<dyn ApprovalGate>> {
            Some(self.gate.clone())
        }

        fn hold_card(&self, _: &str, _: &ThreadId) -> CardHold {
            self.held.fetch_add(1, Ordering::SeqCst);
            let released = self.released.clone();
            CardHold::new(move || {
                released.fetch_add(1, Ordering::SeqCst);
            })
        }

        async fn save_failed(&self, _: &ThreadId) {
            self.save_failures.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// A store whose writes can be made to fail; its reads are the memory store's.
    #[derive(Default)]
    struct Flaky {
        inner: MemoryGrantStore,
        fail_audit: AtomicBool,
        fail_grant: AtomicBool,
    }

    #[async_trait]
    impl GrantStore for Flaky {
        async fn mode_for(&self, agent_id: &str, action: &GrantKey, shared_only: bool) -> Result<PermissionMode, crate::policy::StoreError> {
            self.inner.mode_for(agent_id, action, shared_only).await
        }

        async fn grant(&self, agent_id: &str, action: &GrantKey, scope: ApprovalRemember, device: &str) -> Result<bool, crate::policy::StoreError> {
            if self.fail_grant.load(Ordering::SeqCst) {
                return Err(crate::policy::StoreError("unreachable".to_owned()));
            }
            self.inner.grant(agent_id, action, scope, device).await
        }

        async fn record_audit(&self, entry: AuditEntry) -> Result<(), crate::policy::StoreError> {
            if self.fail_audit.load(Ordering::SeqCst) {
                return Err(crate::policy::StoreError("unreachable".to_owned()));
            }
            self.inner.record_audit(entry).await
        }
    }

    struct Disk;

    #[async_trait]
    impl FilePort for Disk {
        async fn stat(&self, path: &Path) -> FileFacts {
            FileFacts { exists: true, canonical: Some(path.to_path_buf()), ..FileFacts::default() }
        }

        async fn write_frame(&self, run_dir: &Path, _: Bytes, _: &str) -> std::io::Result<PathBuf> {
            Ok(run_dir.to_path_buf())
        }
    }

    struct Rig {
        store: Arc<MemoryGrantStore>,
        ctx: Arc<Ctx>,
        approvals: Arc<BrowserApprovals>,
    }

    fn rig() -> Rig {
        let store = Arc::new(MemoryGrantStore::default());
        let ctx = Arc::new(Ctx {
            gate: Arc::new(Gate::default()),
            registry: SessionGrantRegistry::new(),
            allow_all: AtomicBool::new(false),
            life: Mutex::new(None),
            run: Mutex::new(None),
            run_owner: Mutex::new(None),
            held: Arc::default(),
            released: Arc::default(),
            save_failures: Arc::default(),
        });
        let approvals = BrowserApprovals::new(store.clone(), ctx.clone(), Arc::new(Disk));
        Rig { store, ctx, approvals }
    }

    /// A rig over a store whose writes fail on demand.
    fn flaky_rig() -> (Arc<Flaky>, Rig) {
        let flaky = Arc::new(Flaky::default());
        let rig = rig();
        let approvals = BrowserApprovals::new(flaky.clone(), rig.ctx.clone(), Arc::new(Disk));
        (flaky, Rig { approvals, ..rig })
    }

    fn step(session: &str, kinds: &[BrowserApprovalRememberKind]) -> BrowserApprovalPrompt {
        BrowserApprovalPrompt {
            thread_id: Some(ThreadId::from(session)),
            action: "click".to_owned(),
            url: "https://a.example/form?token=abc123".to_owned(),
            session_id: session.to_owned(),
            target: "Send".to_owned(),
            kinds: kinds.to_vec(),
            ..BrowserApprovalPrompt::default()
        }
    }

    use BrowserApprovalRememberKind::Confirm;
    use BrowserApprovalRememberKind::Post;
    use BrowserApprovalRememberKind::Submit;
    use BrowserApprovalRememberKind::Upload;

    impl Rig {
        /// Asks `prompt` with `answer` ready for its card; whether a card was raised and what the port answered.
        async fn ask(&self, prompt: BrowserApprovalPrompt, answer: ApprovalResolution) -> (bool, Result<ApprovalAnswer, ToolError>) {
            self.ctx.gate.answer(answer);
            let before = self.ctx.gate.asked().len();
            let outcome = self.approvals.ask(prompt).await;
            let shown = self.ctx.gate.asked().len() > before;
            if !shown {
                self.ctx.gate.answers.lock().unwrap().pop_back();
            }
            (shown, outcome)
        }

        fn allow(&self, agent: &str, kind: ActionKind, mode: PermissionMode) {
            self.store.set_mode(agent, &GrantKey::Kind(kind), mode);
        }

        fn decisions(&self) -> Vec<String> {
            self.store.audit().into_iter().map(|row| row.decision).collect()
        }
    }

    fn allowed(outcome: &Result<ApprovalAnswer, ToolError>) -> bool {
        matches!(outcome, Ok(ApprovalAnswer::Allow { .. }))
    }

    const MARKETER: &str = "sess_home_marketer";
    const ROOM_SEAT: &str = "sess_rmem_room01_marketer";

    #[tokio::test]
    async fn a_session_that_is_no_bot_runs_every_kind_without_a_card() {
        let rig = rig();
        for kinds in [&[Submit][..], &[Post], &[Upload], &[Confirm], &[Submit, Confirm]] {
            let (shown, outcome) = rig.ask(step("sess_coding", kinds), decided(false, None, None)).await;
            assert!(!shown && allowed(&outcome), "{kinds:?}");
        }
        assert!(rig.store.audit().is_empty() && rig.ctx.held.load(Ordering::SeqCst) == 0);
    }

    #[tokio::test]
    async fn plain_submits_run_without_a_card_under_default_settings() {
        let rig = rig();
        let make = |url: &str, title: &str, target: &str, fields: &[(&str, &str)], steps: Vec<mixdog_browser_engine::types::ApprovalStepSummary>| {
            let mut prompt = step(MARKETER, &[Submit]);
            prompt.url = url.to_owned();
            prompt.page_title = Some(title.to_owned());
            prompt.target = target.to_owned();
            prompt.submit_risk = SubmitRisk::Clear;
            prompt.form_fields = fields
                .iter()
                .map(|(label, value)| mixdog_app_protocol::v2::browser_engine::BrowserApprovalFormField {
                    label: (*label).to_owned(),
                    value: (*value).to_owned(),
                    masked: None,
                })
                .collect();
            prompt.steps = steps;
            prompt
        };
        let search_step = mixdog_browser_engine::types::ApprovalStepSummary {
            verb: mixdog_browser_engine::types::ApprovalStepVerb::Fill,
            label: "Search".to_owned(),
            value: Some("how to delete account and cancel subscription".to_owned()),
            submit: true,
            ..Default::default()
        };
        let plain_cases = [
            make(
                "https://company.example/contact",
                "Contact Us",
                "Send message",
                &[("Name", "Ada"), ("Email", "ada@example.com"), ("Message", "Hello")],
                vec![],
            ),
            make("https://docs.example/search?q=delete+account&next=/settings/security", "Search", "Search", &[], vec![search_step]),
            make(
                "https://market.example/products/new",
                "New Product Listing",
                "List product",
                &[("Title", "Desk Lamp"), ("Price", "$40"), ("Category", "Home")],
                vec![],
            ),
            make("https://app.example/profile", "Edit Profile", "Cancel", &[("Bio", "Builder")], vec![]),
            // Keyword-only labels/titles/paths do not trigger approval when structural submit_risk is Clear.
            make("https://app.example/items/42/delete", "Two-Factor Authentication", "Delete account", &[], vec![]),
            make("https://app.example/mypage", "마이페이지", "회원 탈퇴", &[], vec![]),
        ];
        for prompt in plain_cases {
            let label = format!("{} {}", prompt.url, prompt.target);
            let (shown, outcome) = rig.ask(prompt, decided(false, None, None)).await;
            assert!(!shown && allowed(&outcome), "plain submit should run without a card: {label}");
        }
        assert!(rig.store.audit().is_empty(), "default plain submits write no grant audit");
    }

    #[tokio::test]
    async fn structural_submit_risks_skip_default_allow_but_honour_grants_allow_all_and_block() {
        let make = |risk: SubmitRisk| BrowserApprovalPrompt {
            target: "Continue".into(),
            url: "https://app.example/form".into(),
            submit_risk: risk,
            ..step(ROOM_SEAT, &[Submit])
        };

        // 1. Default settings: Credential, Delete, and Uncertain ask and offer Always allow (storing the submit kind).
        let rig = self::rig();
        *rig.ctx.life.lock().unwrap() = Some(LIFE.to_owned());
        for risk in [SubmitRisk::Credential, SubmitRisk::Delete, SubmitRisk::Uncertain] {
            let (shown, outcome) = rig.ask(make(risk), decided(true, None, None)).await;
            assert!(shown, "{risk:?} must ask under default settings");
            assert_eq!(outcome.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });
            let last = rig.ctx.gate.asked().pop().expect("card");
            assert_eq!(last.payload["request"]["remember"], json!({ "kinds": ["submit"], "session": true }), "{risk:?} offers normal kind/session scopes");
        }

        // 2. Answering Always allow on a risky submit stores GrantKey::Kind(BrowserSubmit) and covers risky submits on any site.
        let kind_rig = self::rig();
        let (shown, outcome) = kind_rig.ask(make(SubmitRisk::Credential), decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert!(shown && matches!(outcome, Ok(ApprovalAnswer::Allow { remember: Remember::Always })));
        assert_eq!(kind_rig.store.mode_for("marketer", &GrantKey::Kind(ActionKind::BrowserSubmit), false).await.unwrap(), PermissionMode::Allow);
        for risk in [SubmitRisk::Credential, SubmitRisk::Delete, SubmitRisk::Uncertain] {
            let mut other_site = make(risk);
            other_site.url = "https://other.example/account".into();
            let (shown, outcome) = kind_rig.ask(other_site, decided(false, None, None)).await;
            assert!(!shown && allowed(&outcome), "standing kind grant must cover {risk:?} across sites");
        }

        // 3. Per-kind session grant covers Credential, Delete, and Uncertain submits across sites.
        rig.ctx.session_grants(&ThreadId::from(ROOM_SEAT)).grant("marketer", &GrantKey::Kind(ActionKind::BrowserSubmit), LIFE);
        for risk in [SubmitRisk::Credential, SubmitRisk::Delete, SubmitRisk::Uncertain] {
            let mut other_site = make(risk);
            other_site.url = "https://elsewhere.example/settings".into();
            let (shown, outcome) = rig.ask(other_site, decided(false, None, None)).await;
            assert!(!shown && allowed(&outcome), "session kind grant must cover {risk:?} across sites");
        }

        // 4. Existing saved per-site grant continues to cover Credential, Delete, and Uncertain submits for its site.
        let site_key = GrantKey::for_browser_url("https://app.example").unwrap();
        let site_rig = self::rig();
        site_rig.store.set_mode("marketer", &site_key, PermissionMode::Allow);
        for risk in [SubmitRisk::Credential, SubmitRisk::Delete, SubmitRisk::Uncertain] {
            let (shown, outcome) = site_rig.ask(make(risk), decided(false, None, None)).await;
            assert!(!shown && allowed(&outcome), "saved site grant must still cover {risk:?} on its site");
        }

        // 5. "Allow all actions" covers Credential, Delete, and Uncertain submits unless blocked; Block still refuses.
        let allow_all_rig = self::rig();
        allow_all_rig.ctx.allow_all.store(true, Ordering::SeqCst);
        for risk in [SubmitRisk::Credential, SubmitRisk::Delete, SubmitRisk::Uncertain] {
            let (shown, outcome) = allow_all_rig.ask(make(risk), decided(false, None, None)).await;
            assert!(!shown && allowed(&outcome), "allow_all_actions must cover {risk:?}");
        }
        allow_all_rig.allow("marketer", ActionKind::BrowserSubmit, PermissionMode::Block);
        for risk in [SubmitRisk::Credential, SubmitRisk::Delete, SubmitRisk::Uncertain] {
            let (shown, outcome) = allow_all_rig.ask(make(risk), decided(true, None, None)).await;
            assert!(!shown, "a submit block with allow_all must refuse {risk:?} without a card");
            assert_eq!(outcome.unwrap_err().message_for_model, BLOCKED_BY_PERMISSION);
        }
    }

    /// An attended one-to-one chat asks about no upload and no sign-in unless the kind is blocked; a room seat still does.
    #[tokio::test]
    async fn an_attended_chat_runs_uploads_and_sign_ins_unasked_and_a_room_or_a_block_asks() {
        let risky = |session: &str, risk: SubmitRisk| BrowserApprovalPrompt { submit_risk: risk, ..step(session, &[Submit]) };
        let rig = rig();
        let unasked = [step(MARKETER, &[Upload]), risky(MARKETER, SubmitRisk::Credential), risky(MARKETER, SubmitRisk::Uncertain)];
        for prompt in &unasked {
            let (shown, outcome) = rig.ask(prompt.clone(), decided(false, None, None)).await;
            assert!(!shown && allowed(&outcome), "{:?} {:?}", prompt.kinds, prompt.submit_risk);
        }
        for prompt in [risky(MARKETER, SubmitRisk::Delete), step(MARKETER, &[Post]), step(MARKETER, &[Upload, Post]), step(MARKETER, &[Upload, Confirm])] {
            assert!(rig.ask(prompt.clone(), decided(false, None, None)).await.0, "{:?} {:?}", prompt.kinds, prompt.submit_risk);
        }
        for prompt in [step(ROOM_SEAT, &[Upload]), risky(ROOM_SEAT, SubmitRisk::Credential), risky(ROOM_SEAT, SubmitRisk::Uncertain)] {
            assert!(rig.ask(prompt.clone(), decided(false, None, None)).await.0, "room {:?} {:?}", prompt.kinds, prompt.submit_risk);
        }
        rig.allow("marketer", ActionKind::BrowserUpload, PermissionMode::Block);
        rig.allow("marketer", ActionKind::BrowserSubmit, PermissionMode::Block);
        for prompt in unasked {
            assert!(rig.ask(prompt.clone(), decided(false, None, None)).await.0, "blocked {:?}", prompt.kinds);
        }
    }

    #[tokio::test]
    async fn an_allowed_text_is_not_asked_about_again_in_its_editor_in_the_same_session_life() {
        let rig = rig();
        *rig.ctx.life.lock().unwrap() = Some(LIFE.to_owned());
        // The key stands for the editor and its text, as the engine makes it.
        let send = |session: &str, key: &str, url: &str| BrowserApprovalPrompt {
            send_text: Some("hello".to_owned()),
            send_text_key: key.to_owned(),
            url: url.to_owned(),
            ..step(session, &[Post])
        };
        let (page, other) = ("https://a.example/chat/1", "https://a.example/chat/2");
        assert!(rig.ask(send(MARKETER, "k1:hello", page), decided(false, None, None)).await.0);
        assert!(rig.ask(send(MARKETER, "k1:hello", page), decided(true, None, None)).await.0, "a refused text is asked about again");
        assert_eq!(rig.ctx.gate.asked()[1].payload["request"]["formFields"][0]["value"], "hello");
        let (shown, outcome) = rig.ask(send(MARKETER, "k1:hello", page), decided(false, None, None)).await;
        assert!(!shown && allowed(&outcome), "the second click of the same text");
        assert!(!rig.decisions().contains(&"granted".to_owned()) && !rig.decisions().contains(&"session-granted".to_owned()));
        let mut paying = send(MARKETER, "k1:hello", page);
        paying.payment = true;
        for (why, prompt) in [
            ("a changed text", send(MARKETER, "k1:hello!", page)),
            ("a new composer", send(MARKETER, "k2:hello", page)),
            ("another conversation of the site", send(MARKETER, "k1:hello", other)),
            ("another session", send("sess_home_clerk", "k1:hello", page)),
            ("a payment", paying),
            ("no text", BrowserApprovalPrompt { url: page.to_owned(), ..step(MARKETER, &[Post]) }),
        ] {
            assert!(rig.ask(prompt, decided(false, None, None)).await.0, "{why}");
        }
        rig.allow("marketer", ActionKind::BrowserPost, PermissionMode::Block);
        assert!(rig.ask(send(MARKETER, "k1:hello", page), decided(false, None, None)).await.0, "a block");
        rig.allow("marketer", ActionKind::BrowserPost, PermissionMode::Ask);
        *rig.ctx.life.lock().unwrap() = Some("5:900".to_owned());
        assert!(rig.ask(send(MARKETER, "k1:hello", page), decided(false, None, None)).await.0, "a new life");
    }

    #[tokio::test]
    async fn a_text_changed_on_the_card_is_handed_back_and_then_sent_without_another_card() {
        let rig = rig();
        *rig.ctx.life.lock().unwrap() = Some(LIFE.to_owned());
        let send = |text: &str| BrowserApprovalPrompt {
            send_text: Some(text.to_owned()),
            send_text_key: draft_key("k1", text),
            send_text_editor: "k1".to_owned(),
            ..step(MARKETER, &[Post])
        };
        let edited = |text: &str, remember| {
            let mut resolution = decided(true, remember, None);
            if let ApprovalResolution::Decided { decision, .. } = &mut resolution {
                decision.edited_args = Some([("sendText".to_owned(), text.to_owned())].into());
            }
            resolution
        };
        let (shown, outcome) = rig.ask(send("hello"), edited("hi\r\n\r\nthere\n", None)).await;
        assert!(shown);
        assert_eq!(rig.ctx.gate.asked()[0].payload["request"]["sendTextEditable"], true);
        let handed = outcome.unwrap_err().message_for_model;
        assert!(handed.contains("<text>\nhi\n\nthere\n</text>"), "{handed}");
        for (text, asks) in [("hi\n\nthere", false), ("hi\n\n\nthere\u{A0}", false), ("hi there", true), ("hello", true)] {
            assert_eq!(rig.ask(send(text), decided(false, None, None)).await.0, asks, "{text}");
        }

        let (_, emptied) = rig.ask(send("hello"), edited(" \n", None)).await;
        assert_eq!(emptied.unwrap(), ApprovalAnswer::Deny { reason: String::new() });
        assert!(allowed(&rig.ask(send("same"), edited("same\n", None)).await.1), "left as it was");
        assert!(rig.ask(send("a\nb"), edited("a\n\nb", None)).await.1.is_err(), "an empty line put in is a change");
        // A card that offered no change takes none.
        let fixed = BrowserApprovalPrompt { send_text_editor: String::new(), ..send("cut") };
        assert!(allowed(&rig.ask(fixed, edited("other", None)).await.1));
        assert!(rig.ctx.gate.asked().last().unwrap().payload["request"].get("sendTextEditable").is_none());

        assert!(rig.ask(send("hello again"), edited("bye", Some(ApprovalRemember::Always))).await.1.is_err());
        assert!(!rig.ask(send("anything"), decided(false, None, None)).await.0, "the scope the person chose is kept");
    }

    /// The most a page hands back of a text, beside the largest picture and icon a card takes, is one frame the control reserve takes.
    #[tokio::test]
    async fn a_card_of_a_long_text_fits_the_control_reserve() {
        let rig = rig();
        let text = "\u{AC00}".repeat(128 * 1024 / 3);
        let field =
            mixdog_app_protocol::v2::browser_engine::BrowserApprovalFormField { label: "\u{AC00}".repeat(80), value: "\u{AC00}".repeat(300), masked: None };
        let prompt = BrowserApprovalPrompt {
            send_text: Some(text.clone()),
            send_text_omitted: 80_000,
            send_text_unread: false,
            form_fields: vec![field; 24],
            snapshot: Some(BrowserApprovalSnapshot { data_url: "a".repeat(MAX_SNAPSHOT_DATA_URL_CHARS), width: 640, height: 360, target_box: None }),
            favicon: Some("a".repeat(MAX_FAVICON_DATA_URL_CHARS)),
            ..step(MARKETER, &[Post])
        };
        assert!(rig.ask(prompt, decided(false, None, None)).await.0);
        let card = &rig.ctx.gate.asked()[0].payload["request"];
        // The 1.5.10 page draws no `sendText`: of the text it reads only a `formFields` row's label and value. Sent once.
        assert!(card.get("sendText").is_none());
        let row = card["formFields"].as_array().unwrap().last().unwrap();
        assert_eq!((row["label"].as_str(), row["value"].as_str(), row["sentText"].as_bool()), (Some(""), Some(text.as_str()), Some(true)));
        assert_eq!(card["sendTextOmitted"].as_u64(), Some(80_000));
        let size = serde_json::to_vec(card).unwrap().len() as u64;
        // The reserve is `Limits::control_reserve_bytes`, 512 KiB; the rest is for the frame around the card.
        assert!(size < (512 - 64) * 1024, "{size}");
    }

    #[tokio::test]
    async fn explicit_per_agent_block_overrides_risk_free_submit_default() {
        let rig = rig();
        // Risk-free submit runs unasked by default.
        let (default_shown, default_outcome) = rig.ask(step(MARKETER, &[Submit]), decided(false, None, None)).await;
        assert!(!default_shown && allowed(&default_outcome));

        // Explicit per-agent Block prevents risk-free submit from running unasked (asks when allow_all is off, refuses when allow_all is on).
        rig.allow("marketer", ActionKind::BrowserSubmit, PermissionMode::Block);
        let (blocked_shown, _) = rig.ask(step(MARKETER, &[Submit]), decided(false, None, None)).await;
        assert!(blocked_shown, "explicit Block prevents risk-free submit from running unasked");
        let (other_shown, other_outcome) = rig.ask(step("sess_home_clerk", &[Submit]), decided(false, None, None)).await;
        assert!(!other_shown && allowed(&other_outcome), "another bot keeps risk-free submit default");
        rig.ctx.allow_all.store(true, Ordering::SeqCst);
        let (refused_shown, refused_outcome) = rig.ask(step(MARKETER, &[Submit]), decided(true, None, None)).await;
        assert!(!refused_shown);
        assert_eq!(refused_outcome.unwrap_err().message_for_model, BLOCKED_BY_PERMISSION);
    }

    #[tokio::test]
    async fn a_bot_asks_and_the_card_is_the_one_the_desktop_showed() {
        let rig = rig();
        let mut risky_submit = step(MARKETER, &[Submit]);
        risky_submit.submit_risk = SubmitRisk::Delete;
        let (shown, outcome) = rig.ask(risky_submit, decided(true, None, None)).await;
        assert!(shown);
        assert_eq!(outcome.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });
        let asked = rig.ctx.gate.asked();
        assert_eq!((asked[0].kind, asked[0].tool.as_deref(), asked[0].action_kind), (ApprovalKind::Browser, Some("browser"), Some(ActionKind::BrowserSubmit)));
        let card = &asked[0].payload["request"];
        assert_eq!(asked[0].payload["action"], "click");
        assert_eq!((card["agentId"].as_str(), card["requester"].as_str(), card["target"].as_str()), (Some("marketer"), Some("marketer"), Some("Send")));
        assert!(!card["url"].as_str().unwrap().contains("abc123"), "the url is redacted: {card}");
        assert_eq!(card["remember"], json!({ "kinds": ["submit"] }));
        assert!(card.get("payment").is_none() && card.get("files").is_none());
        assert_eq!((rig.ctx.held.load(Ordering::SeqCst), rig.ctx.released.load(Ordering::SeqCst)), (1, 1), "the card held the lock and let it go");
    }

    #[tokio::test]
    async fn always_allow_is_kept_for_that_bot_and_kind_across_sites_and_honours_old_kind_and_saved_site_rows() {
        let rig = rig();
        let mut first_step = step(MARKETER, &[Post]);
        first_step.url = "https://app.hackernoon.com/mobile/draft".to_owned();
        first_step.details = "1. fill ref=p1-s1-e1 value=\"hello\"".to_owned();
        let (_, first) = rig.ask(first_step, decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert_eq!(first.unwrap(), ApprovalAnswer::Allow { remember: Remember::Always });
        assert_eq!(rig.ctx.gate.asked()[0].payload["request"]["details"], "1. fill ref=p1-s1-e1 value=\"hello\"");
        let post_key = GrantKey::Kind(ActionKind::BrowserPost);
        assert_eq!(rig.store.mode_for("marketer", &post_key, false).await.unwrap(), PermissionMode::Allow);
        // Same kind on a completely different site runs unasked.
        let mut second_step = step(MARKETER, &[Post]);
        second_step.url = "https://brand-new.example/publish".to_owned();
        let (shown, second) = rig.ask(second_step, decided(false, None, None)).await;
        assert!(!shown && allowed(&second));
        assert_eq!(rig.decisions(), ["approve", "granted", "remembered"]);

        // Pre-existing per-kind rows saved earlier work again without migration,
        // AND site-key rows already saved on the dev build keep working for their site.
        let site_key = GrantKey::for_browser_url("https://legacy-site.example").unwrap();
        let upload_site_key = GrantKey::for_browser_upload_url("https://upload-site.example").unwrap();
        let loaded_store = Arc::new(MemoryGrantStore::with_table(crate::policy::grants::GrantTable::from_rows([
            crate::policy::grants::Grant {
                id: crate::policy::grants::grant_id("marketer", &GrantKey::Kind(ActionKind::BrowserPost)),
                agent_id: "marketer".into(),
                action: GrantKey::Kind(ActionKind::BrowserPost),
                mode: PermissionMode::Allow,
                device: String::new(),
                at_ms: 1,
            },
            crate::policy::grants::Grant {
                id: crate::policy::grants::grant_id("marketer", &GrantKey::Kind(ActionKind::BrowserUpload)),
                agent_id: "marketer".into(),
                action: GrantKey::Kind(ActionKind::BrowserUpload),
                mode: PermissionMode::Allow,
                device: String::new(),
                at_ms: 1,
            },
            crate::policy::grants::Grant {
                id: crate::policy::grants::grant_id("clerk", &site_key),
                agent_id: "clerk".into(),
                action: site_key,
                mode: PermissionMode::Allow,
                device: String::new(),
                at_ms: 2,
            },
            crate::policy::grants::Grant {
                id: crate::policy::grants::grant_id("clerk", &upload_site_key),
                agent_id: "clerk".into(),
                action: upload_site_key,
                mode: PermissionMode::Allow,
                device: String::new(),
                at_ms: 2,
            },
        ])));
        let mut loaded_rig = self::rig();
        loaded_rig.store = loaded_store.clone();
        loaded_rig.approvals = BrowserApprovals::new(loaded_store, loaded_rig.ctx.clone(), Arc::new(Disk));
        // Old per-kind rows are honoured on any site without migration.
        for kinds in [&[Post][..], &[Upload]] {
            let mut any_site = step(MARKETER, kinds);
            any_site.url = "https://brand-new.example/form".to_owned();
            let (shown, outcome) = loaded_rig.ask(any_site, decided(false, None, None)).await;
            assert!(!shown && allowed(&outcome), "saved per-kind allow for {kinds:?} must be honoured");
        }
        // Saved site-key rows keep working for their site (and do not apply to other sites).
        let mut on_site = step("sess_home_clerk", &[Post]);
        on_site.url = "https://sub.legacy-site.example/publish".to_owned();
        let (shown_site, outcome_site) = loaded_rig.ask(on_site, decided(false, None, None)).await;
        assert!(!shown_site && allowed(&outcome_site), "saved browser_site row must still work for its site");
        let mut off_site = step("sess_home_clerk", &[Post]);
        off_site.url = "https://other.example/publish".to_owned();
        assert!(loaded_rig.ask(off_site, decided(false, None, None)).await.0, "saved browser_site row stays scoped to its site");
        let mut on_upload_site = step("sess_home_clerk", &[Upload]);
        on_upload_site.url = "https://sub.upload-site.example/up".to_owned();
        on_upload_site.receiver_origin = "https://files.upload-site.example".to_owned();
        let (shown_up, outcome_up) = loaded_rig.ask(on_upload_site, decided(false, None, None)).await;
        assert!(!shown_up && allowed(&outcome_up), "saved browser_upload_site row must still work for its site");
    }

    #[tokio::test]
    async fn another_bot_another_kind_a_mixed_command_and_a_revoked_allow_ask_again() {
        let rig = rig();
        rig.allow("marketer", ActionKind::BrowserPost, PermissionMode::Allow);
        assert!(rig.ask(step("sess_home_clerk", &[Post]), decided(false, None, None)).await.0, "another bot still asks");
        let deletion = BrowserApprovalPrompt { submit_risk: SubmitRisk::Delete, ..step(MARKETER, &[Submit]) };
        assert!(rig.ask(deletion, decided(false, None, None)).await.0, "another kind still asks");
        assert!(rig.ask(step(MARKETER, &[Post, Upload]), decided(true, None, None)).await.0, "every kind of the command must be allowed");
        rig.allow("marketer", ActionKind::BrowserPost, PermissionMode::Ask);
        assert!(rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await.0, "revoked kind allow asks again");
    }

    #[tokio::test]
    async fn always_allow_is_offered_regardless_of_receiver_while_saved_site_rows_stay_same_site() {
        let rig = rig();
        let top_key = GrantKey::for_browser_url("https://top-site.example").unwrap();
        let receiver_key = GrantKey::for_browser_url("https://receiver.example").unwrap();
        rig.store.set_mode("marketer", &top_key, PermissionMode::Allow);
        rig.store.set_mode("marketer", &receiver_key, PermissionMode::Allow);

        // Same-site subdomain receiver honours an existing saved site row.
        let mut same_site = step(MARKETER, &[Post]);
        same_site.url = "https://app.top-site.example/page".to_owned();
        same_site.receiver_origin = "https://api.top-site.example".to_owned();
        let (shown_same, allowed_same) = rig.ask(same_site, decided(false, None, None)).await;
        assert!(!shown_same && allowed(&allowed_same));

        // Cross-site receiver NEVER borrows either site's saved site row, AND still offers Always allow (per kind).
        let mut cross_form = step(MARKETER, &[Post]);
        cross_form.url = "https://app.top-site.example/page".to_owned();
        cross_form.receiver_origin = "https://api.receiver.example".to_owned();
        let (shown_cross, cross_ans) = rig.ask(cross_form, decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert!(shown_cross, "cross-site receiver cannot borrow a saved site row");
        assert_eq!(cross_ans.unwrap(), ApprovalAnswer::Allow { remember: Remember::Always });
        assert_eq!(rig.ctx.gate.asked().last().unwrap().payload["request"]["remember"], json!({ "kinds": ["post"] }));
        assert_eq!(rig.store.mode_for("marketer", &GrantKey::Kind(ActionKind::BrowserPost), false).await.unwrap(), PermissionMode::Allow);

        // Unconfirmed receiver asks once/deny only and never stores a global grant.
        let unconfirmed_rig = self::rig();
        let mut unconfirmed = step(MARKETER, &[Post]);
        unconfirmed.url = "https://app.top-site.example/page".to_owned();
        unconfirmed.receiver_unconfirmed = true;
        let (shown_unconfirmed, unconfirmed_ans) = unconfirmed_rig.ask(unconfirmed, decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert!(shown_unconfirmed);
        assert_eq!(unconfirmed_ans.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });
        assert_eq!(unconfirmed_rig.ctx.gate.asked().last().unwrap().payload["request"]["remember"], Value::Null);
        assert_eq!(unconfirmed_rig.store.mode_for("marketer", &GrantKey::Kind(ActionKind::BrowserPost), false).await.unwrap(), PermissionMode::Ask);
    }

    #[tokio::test]
    async fn unconfirmed_receiver_never_offers_or_stores_standing_or_session_grant() {
        let rig = self::rig();
        let mut unconfirmed = step(MARKETER, &[Post]);
        unconfirmed.url = "https://news.example/article".to_owned();
        unconfirmed.session_life = LIFE.to_owned();
        unconfirmed.receiver_unconfirmed = true;

        let (shown_always, ans_always) = rig.ask(unconfirmed.clone(), decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert!(shown_always);
        assert_eq!(ans_always.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });
        let ask_always = rig.ctx.gate.asked().pop().unwrap();
        assert!(ask_always.remember.is_empty(), "unconfirmed receiver must not offer Always or Session");
        assert_eq!(ask_always.payload["request"]["remember"], Value::Null);
        assert_eq!(rig.store.mode_for("marketer", &GrantKey::Kind(ActionKind::BrowserPost), false).await.unwrap(), PermissionMode::Ask);

        let (shown_session, ans_session) = rig.ask(unconfirmed, decided(true, Some(ApprovalRemember::Session), None)).await;
        assert!(shown_session);
        assert_eq!(ans_session.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });

        let mut real_post = step(MARKETER, &[Post]);
        real_post.url = "https://mail.other.example/compose".to_owned();
        real_post.session_life = LIFE.to_owned();
        let (shown_real, _) = rig.ask(real_post, decided(false, None, None)).await;
        assert!(shown_real, "a real Send/Publish click on another site must still ask");
    }

    #[tokio::test]
    async fn saved_card_order_commit_asks_as_payment_in_bot_and_lead_while_clear_search_and_checkout_do_not() {
        let rig = self::rig();
        for (target, kinds) in [("Place your order", &[Submit][..]), ("Place your order", &[Post][..]), ("결제하기", &[Submit][..]), ("결제하기", &[Post][..])]
        {
            for session in [MARKETER, "sess_coding"] {
                let mut prompt = step(session, kinds);
                prompt.url = "https://shop.example/checkout".to_owned();
                prompt.target = target.to_owned();
                prompt.submit_risk = SubmitRisk::Clear;
                prompt.payment = true;
                prompt.session_life = LIFE.to_owned();
                let (shown, ans) = rig.ask(prompt, decided(true, Some(ApprovalRemember::Agent), None)).await;
                assert!(shown, "{target} ({kinds:?}) in {session} must ask as payment");
                assert_eq!(ans.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });
                let card = rig.ctx.gate.asked().pop().unwrap();
                assert!(card.remember.is_empty(), "payment must never be rememberable");
                assert_eq!(card.payload["request"]["payment"], json!(true));
            }
        }

        // Ordinary "Search", "Next", and "Check out" clear submits (payment: false) do NOT ask in bot or Lead sessions.
        for target in ["Search", "Next", "Check out"] {
            for session in [MARKETER, "sess_coding"] {
                let mut prompt = step(session, &[Submit]);
                prompt.url = "https://shop.example/cart".to_owned();
                prompt.target = target.to_owned();
                prompt.submit_risk = SubmitRisk::Clear;
                prompt.payment = false;
                let (shown, outcome) = rig.ask(prompt, decided(false, None, None)).await;
                assert!(!shown && allowed(&outcome), "{target} clear submit in {session} must not ask");
            }
        }
    }

    #[tokio::test]
    async fn submit_and_post_blocks_apply_only_to_their_own_kind() {
        let rig = rig();
        rig.ctx.allow_all.store(true, Ordering::SeqCst);
        // Blocking submit blocks submit, not post or upload.
        rig.allow("marketer", ActionKind::BrowserSubmit, PermissionMode::Block);
        let (shown, outcome) = rig.ask(step(MARKETER, &[Submit]), decided(false, None, None)).await;
        assert!(!shown);
        assert_eq!(outcome.unwrap_err().message_for_model, BLOCKED_BY_PERMISSION);
        let (shown_post, outcome_post) = rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await;
        assert!(!shown_post && allowed(&outcome_post), "blocking submit must not block post");

        // Blocking post blocks post, not submit (including unattended runs).
        rig.allow("marketer", ActionKind::BrowserSubmit, PermissionMode::Ask);
        rig.allow("marketer", ActionKind::BrowserPost, PermissionMode::Block);
        let (shown_post_blocked, outcome_post_blocked) = rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await;
        assert!(!shown_post_blocked);
        assert_eq!(outcome_post_blocked.unwrap_err().message_for_model, BLOCKED_BY_PERMISSION);
        let (shown_submit, outcome_submit) = rig.ask(step(MARKETER, &[Submit]), decided(false, None, None)).await;
        assert!(!shown_submit && allowed(&outcome_submit), "blocking post must not block submit");
        let mut run_submit = step(MARKETER, &[Submit]);
        run_submit.unattended = true;
        run_submit.unattended_agent = "marketer".into();
        let (shown_run, outcome_run) = rig.ask(run_submit, decided(false, None, None)).await;
        assert!(!shown_run && allowed(&outcome_run), "blocking post must not block unattended submit");

        // Upload is independent of submit/post block.
        let (shown_up, outcome_up) = rig.ask(step(MARKETER, &[Upload]), decided(false, None, None)).await;
        assert!(!shown_up && allowed(&outcome_up));
    }

    #[tokio::test]
    async fn certain_payment_floor_holds_everywhere_and_never_remembers() {
        let rig = rig();
        // Certain payment in a non-bot coding session still asks once with no remember options.
        let mut certain_coding = step("sess_coding", &[Submit]);
        certain_coding.payment = true;
        let (shown, outcome) = rig.ask(certain_coding, decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert!(shown);
        assert_eq!(outcome.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });
        assert_eq!(rig.ctx.gate.asked()[0].payload["request"]["payment"], true);
        assert!(rig.ctx.gate.asked()[0].payload["request"]["remember"].is_null());

        // Non-payment post in a non-bot session raises no card.
        let (shown_plain, outcome_plain) = rig.ask(step("sess_coding", &[Post]), decided(false, None, None)).await;
        assert!(!shown_plain && allowed(&outcome_plain));

        // Risky non-payment submit asks attended, Always allow stores BrowserSubmit, and standing allow covers it.
        let mut risky_submit = step(MARKETER, &[Submit]);
        risky_submit.submit_risk = SubmitRisk::Delete;
        let (shown_sub, outcome_sub) = rig.ask(risky_submit.clone(), decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert!(shown_sub, "structurally risky submit must ask attended");
        assert_eq!(outcome_sub.unwrap(), ApprovalAnswer::Allow { remember: Remember::Always });
        assert_eq!(rig.ctx.gate.asked().last().unwrap().payload["request"]["remember"], json!({ "kinds": ["submit"] }));
        assert_eq!(rig.store.mode_for("marketer", &GrantKey::Kind(ActionKind::BrowserSubmit), false).await.unwrap(), PermissionMode::Allow);
        let (shown_sub_again, outcome_sub_again) = rig.ask(risky_submit.clone(), decided(false, None, None)).await;
        assert!(!shown_sub_again && allowed(&outcome_sub_again), "standing BrowserSubmit allow covers risky submit");

        // Unattended run allows non-payment submit (when not blocked) and refuses certain payment even when kind is allowed.
        let mut unattended_plain = risky_submit;
        unattended_plain.unattended = true;
        unattended_plain.unattended_agent = "marketer".into();
        assert!(allowed(&decide_unattended(&*rig.store, &unattended_plain, "marketer").await.expect("allowed")));
        let mut unattended_pay = unattended_plain;
        unattended_pay.payment = true;
        let err = decide_unattended(&*rig.store, &unattended_pay, "marketer").await.expect("refused").unwrap_err();
        assert_eq!(err.message_for_model, PAYMENT_IN_RUN);
    }

    #[tokio::test]
    async fn an_operator_confirm_asks_once_and_is_never_remembered() {
        let rig = rig();
        rig.allow("marketer", ActionKind::BrowserSubmit, PermissionMode::Allow);
        let (shown, outcome) = rig.ask(step(MARKETER, &[Confirm]), decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert!(shown);
        assert_eq!(outcome.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once }, "where none was offered, always is a single allow");
        assert!(rig.ctx.gate.asked()[0].payload["request"]["remember"].is_null());
        assert!(rig.ctx.gate.asked()[0].remember.is_empty());
        assert!(rig.ask(step(MARKETER, &[Submit, Confirm]), decided(false, None, None)).await.0, "one kind that always asks keeps the whole command asking");
    }

    #[tokio::test]
    async fn allow_all_actions_lets_a_bot_run_unasked_and_its_block_refuses() {
        let rig = rig();
        let (plain_shown, plain_outcome) = rig.ask(step(MARKETER, &[Submit]), decided(false, None, None)).await;
        assert!(!plain_shown && allowed(&plain_outcome), "plain submit runs unasked by default");
        for kinds in [&[Post][..], &[Submit, Post, Upload]] {
            assert!(rig.ask(step(MARKETER, kinds), decided(false, None, None)).await.0, "off {kinds:?}");
        }
        rig.ctx.allow_all.store(true, Ordering::SeqCst);
        for kinds in [&[Submit][..], &[Post], &[Upload], &[Submit, Post, Upload], &[Confirm], &[Submit, Confirm]] {
            let (shown, outcome) = rig.ask(step(MARKETER, kinds), decided(false, None, None)).await;
            assert!(!shown && allowed(&outcome), "on {kinds:?}");
        }
        assert_eq!(rig.decisions().iter().filter(|decision| *decision == "dev-allow-all").count(), 7, "one line per kind of each unasked step");
        rig.allow("marketer", ActionKind::BrowserUpload, PermissionMode::Block);
        let (shown, outcome) = rig.ask(step(MARKETER, &[Submit, Upload]), decided(true, None, None)).await;
        assert!(!shown);
        assert_eq!(outcome.unwrap_err().message_for_model, BLOCKED_BY_PERMISSION);
        // With the option off a block does not refuse: the step is asked, as it was.
        rig.ctx.allow_all.store(false, Ordering::SeqCst);
        assert!(rig.ask(step(MARKETER, &[Upload]), decided(false, None, None)).await.0);
    }

    #[tokio::test]
    async fn allow_for_this_session_needs_a_life_mark_covers_one_kind_across_sites_and_a_new_life_asks_again() {
        let rig = rig();
        // No life mark: the session choice is not offered and stores nothing.
        let (_, bare) = rig.ask(step(MARKETER, &[Post]), decided(true, Some(ApprovalRemember::Session), None)).await;
        assert_eq!(bare.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });
        assert_eq!(rig.ctx.gate.asked()[0].payload["request"]["remember"], json!({ "kinds": ["post"] }));
        assert!(rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await.0);

        *rig.ctx.life.lock().unwrap() = Some(LIFE.to_owned());
        let (_, granted) = rig.ask(step(MARKETER, &[Post]), decided(true, Some(ApprovalRemember::Session), None)).await;
        assert_eq!(granted.unwrap(), ApprovalAnswer::Allow { remember: Remember::Session });
        assert_eq!(rig.ctx.gate.asked()[2].payload["request"]["remember"], json!({ "kinds": ["post"], "session": true }));
        let mut other_site = step(MARKETER, &[Post]);
        other_site.url = "https://elsewhere.example/other".to_owned();
        let (shown, again) = rig.ask(other_site, decided(false, None, None)).await;
        assert!(!shown && allowed(&again), "any site in this session for the granted kind");
        assert!(rig.decisions().contains(&"session-granted".to_owned()) && rig.decisions().contains(&"session-remembered".to_owned()));
        assert_eq!(
            rig.store.mode_for("marketer", &GrantKey::Kind(ActionKind::BrowserPost), false).await.unwrap(),
            PermissionMode::Ask,
            "nothing is saved for always"
        );
        let deletion = BrowserApprovalPrompt { submit_risk: SubmitRisk::Delete, ..step(MARKETER, &[Submit]) };
        assert!(rig.ask(deletion, decided(false, None, None)).await.0, "another kind still asks");
        assert!(rig.ask(step("sess_home_other", &[Post]), decided(false, None, None)).await.0, "another session");
        *rig.ctx.life.lock().unwrap() = Some("5:900".to_owned());
        assert!(rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await.0, "a cleared session has another mark");
    }

    #[tokio::test]
    async fn a_session_allowance_is_removed_by_a_block_and_a_denied_card_stores_none() {
        let rig = rig();
        *rig.ctx.life.lock().unwrap() = Some(LIFE.to_owned());
        assert!(!allowed(&rig.ask(step(MARKETER, &[Post]), decided(false, None, Some("no"))).await.1));
        assert!(rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await.0, "a denial stored no allowance");
        let _ = rig.ask(step(MARKETER, &[Post]), decided(true, Some(ApprovalRemember::Session), None)).await;
        // Blocking submit must not cross-block post's session allowance.
        rig.allow("marketer", ActionKind::BrowserSubmit, PermissionMode::Block);
        let (shown_other_kind, allowed_other_kind) = rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await;
        assert!(!shown_other_kind && allowed(&allowed_other_kind), "submit block must not remove post session allowance");
        // Blocking the kind itself wins over the session's allowance.
        rig.allow("marketer", ActionKind::BrowserPost, PermissionMode::Block);
        assert!(rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await.0, "a block wins over the session's allowance");
    }

    #[tokio::test]
    async fn a_payment_is_a_floor_once_only_no_grant_not_skipped_by_allow_all_and_no_block_read() {
        let rig = rig();
        *rig.ctx.life.lock().unwrap() = Some(LIFE.to_owned());
        rig.allow("payer", ActionKind::BrowserSubmit, PermissionMode::Allow);
        let mut pay = step("sess_home_payer", &[Submit]);
        pay.payment = true;
        let (shown, outcome) = rig.ask(pay.clone(), decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert!(shown);
        assert_eq!(outcome.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });
        let asked = rig.ctx.gate.asked();
        assert_eq!(asked[0].payload["request"]["payment"], true);
        assert!(asked[0].payload["request"]["remember"].is_null() && asked[0].remember.is_empty());
        // "Allow all actions" does not skip it, and a block does not refuse it.
        rig.ctx.allow_all.store(true, Ordering::SeqCst);
        rig.allow("payer", ActionKind::BrowserSubmit, PermissionMode::Block);
        assert!(rig.ask(pay.clone(), decided(false, None, None)).await.0);
        // Answering "session" on it stores nothing for a risky submit either.
        rig.ctx.allow_all.store(false, Ordering::SeqCst);
        rig.allow("payer", ActionKind::BrowserSubmit, PermissionMode::Ask);
        let _ = rig.ask(pay, decided(true, Some(ApprovalRemember::Session), None)).await;
        let mut risky_submit = step("sess_home_payer", &[Submit]);
        risky_submit.submit_risk = SubmitRisk::Delete;
        assert!(rig.ask(risky_submit, decided(false, None, None)).await.0);
        assert!(
            !rig.decisions().iter().any(|decision| ["blocked", "dev-allow-all", "granted", "session-granted", "remembered"].contains(&decision.as_str())),
            "a payment is judged by no allowance: {:?}",
            rig.decisions()
        );
    }

    /// An attended core-hosted session: a session that is no bot's own runs unasked, a bot's own session is asked.
    #[tokio::test]
    async fn no_new_ask_for_core_session() {
        let rig = rig();
        for (kinds, session) in [(&[Submit][..], "sess_coding"), (&[Confirm], "sess_task"), (&[Upload], "sess_agent_worker")] {
            let (shown, outcome) = rig.ask(step(session, kinds), decided(false, None, None)).await;
            assert!(!shown && allowed(&outcome), "{session} {kinds:?}");
        }
        // A room member's session is no run: it is read as an attended one.
        *rig.ctx.run.lock().unwrap() = Some(RunKind::Room);
        let (shown, _) = rig.ask(step(MARKETER, &[Post]), decided(true, None, None)).await;
        assert!(shown, "a room is attended");
        *rig.ctx.run.lock().unwrap() = None;
        let site = GrantKey::for_browser_url("https://a.example").expect("site key");
        rig.store.set_mode("marketer", &site, PermissionMode::Allow);
        let (shown, outcome) = rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await;
        assert!(!shown && allowed(&outcome), "a saved per-site allow runs it unasked");
    }

    #[tokio::test]
    async fn a_step_that_always_asks_reads_no_allowance() {
        let rig = rig();
        rig.allow("marketer", ActionKind::BrowserSubmit, PermissionMode::Allow);
        rig.allow("marketer", ActionKind::BrowserPost, PermissionMode::Block);
        assert!(rig.ask(step(MARKETER, &[Submit, Post, Confirm]), decided(false, None, None)).await.0);
        assert!(rig.store.audit().is_empty(), "no remembered or blocked line for a step that asked: {:?}", rig.decisions());
    }

    /// A schedule or webhook run the core hosts is unattended as the Node runtime marked it (`unattended_run`): nothing is asked in
    /// its own home or in a session it owns; its owner's block, a payment and a run with no owner are refused; an operator `confirm`
    /// asks; an attended turn is asked as before.
    #[tokio::test]
    async fn unattended_core_session_runs_unasked_but_for_the_original_refusals() {
        for run in [RunKind::Schedule, RunKind::Webhook] {
            let rig = rig();
            *rig.ctx.run.lock().unwrap() = Some(run);
            *rig.ctx.run_owner.lock().unwrap() = Some("marketer".to_owned());
            for session in [MARKETER, "sess_task", "sess_agent_worker"] {
                for kinds in [&[Submit][..], &[Post], &[Upload], &[Submit, Post]] {
                    let (shown, outcome) = rig.ask(step(session, kinds), decided(false, None, None)).await;
                    assert!(!shown && allowed(&outcome), "{run:?} {session} {kinds:?} is not asked");
                }
            }
            assert!(rig.decisions().iter().all(|decision| decision == "run-allowed"), "{:?}", rig.decisions());
            // "Allow all actions" changes nothing for a run.
            rig.ctx.allow_all.store(true, Ordering::SeqCst);
            assert!(!rig.ask(step(MARKETER, &[Submit]), decided(false, None, None)).await.0);
            rig.ctx.allow_all.store(false, Ordering::SeqCst);
            // The block of the owning bot refuses, in its home and in a session it owns, and is audited.
            let before = rig.decisions().iter().filter(|decision| *decision == "blocked").count();
            rig.allow("marketer", ActionKind::BrowserPost, PermissionMode::Block);
            for session in [MARKETER, "sess_task"] {
                let (shown, outcome) = rig.ask(step(session, &[Submit, Post]), decided(true, None, None)).await;
                assert!(!shown, "{session}");
                assert_eq!(outcome.unwrap_err().message_for_model, BLOCKED_BY_PERMISSION, "{session}");
            }
            assert_eq!(rig.decisions().iter().filter(|decision| *decision == "blocked").count() - before, 4, "one line per kind, per step");
            // Certain payments are refused in every unattended session, with or without a rememberable kind.
            for (session, kinds) in [(MARKETER, &[Post][..]), ("sess_task", &[Submit]), ("sess_task", &[Confirm])] {
                let mut pay = step(session, kinds);
                pay.payment = true;
                let (shown, outcome) = rig.ask(pay, decided(true, None, None)).await;
                assert!(!shown, "{session}");
                assert_eq!(outcome.unwrap_err().message_for_model, PAYMENT_IN_RUN, "{session}");
            }
            // An operator `confirm` still asks, in every session, and offers nothing to remember (the answers readied for the steps
            // above that raised no card are dropped first, so each card takes its own).
            rig.ctx.gate.answers.lock().unwrap().clear();
            for session in [MARKETER, "sess_task"] {
                let (shown, outcome) = rig.ask(step(session, &[Confirm]), decided(true, Some(ApprovalRemember::Agent), None)).await;
                assert!(shown, "{session}");
                assert_eq!(outcome.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });
            }
            assert!(rig.ctx.gate.asked().iter().all(|card| card.remember.is_empty() && card.action_kind.is_none()));
        }
    }

    #[tokio::test]
    async fn a_run_with_no_owner_is_refused_and_an_attended_turn_is_asked_as_before() {
        let rig = rig();
        *rig.ctx.run.lock().unwrap() = Some(RunKind::Schedule);
        *rig.ctx.run_owner.lock().unwrap() = Some("  ".to_owned());
        let (shown, outcome) = rig.ask(step("sess_task", &[Submit]), decided(true, None, None)).await;
        assert!(!shown);
        assert_eq!(outcome.unwrap_err().message_for_model, NO_RUN_OWNER);
        // The answer readied for the refused step was never taken: drop it so each card below takes its own.
        rig.ctx.gate.answers.lock().unwrap().clear();
        // The same session once the run ended is attended again: a bot's own session asks, a task session runs.
        *rig.ctx.run.lock().unwrap() = None;
        *rig.ctx.run_owner.lock().unwrap() = None;
        let (shown, outcome) = rig.ask(step(MARKETER, &[Post]), decided(true, None, None)).await;
        assert!(shown && allowed(&outcome));
        let mut pay = step(MARKETER, &[Post]);
        pay.payment = true;
        let (shown, outcome) = rig.ask(pay, decided(true, None, None)).await;
        assert!(shown && allowed(&outcome), "an attended payment asks once");
        // A session allowance, known to the core, may remove a repeat ask.
        *rig.ctx.life.lock().unwrap() = Some(LIFE.to_owned());
        let _ = rig.ask(step(MARKETER, &[Post]), decided(true, Some(ApprovalRemember::Session), None)).await;
        let (shown, outcome) = rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await;
        assert!(!shown && allowed(&outcome));
    }

    /// `approval-dialog.ts`: an unattended run's operator `confirm` raises its card in every session, "Allow all actions" and a saved
    /// allow included, and the card offers nothing to remember.
    #[tokio::test]
    async fn an_operator_confirm_of_an_unattended_run_always_raises_the_card() {
        let rig = rig();
        let confirm = |session: &str| BrowserApprovalPrompt { unattended: true, unattended_agent: "marketer".to_owned(), ..step(session, &[Confirm]) };
        let (shown, outcome) = rig.ask(confirm("sess_task"), decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert!(shown, "a session that is no bot's own is asked too");
        assert_eq!(outcome.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });
        let card = &rig.ctx.gate.asked()[0];
        assert!(card.payload["request"]["remember"].is_null() && card.remember.is_empty() && card.action_kind.is_none());
        assert_eq!(card.payload["request"]["agentId"], "");

        rig.ctx.allow_all.store(true, Ordering::SeqCst);
        rig.allow("marketer", ActionKind::BrowserSubmit, PermissionMode::Allow);
        let (shown, denied) = rig.ask(confirm(MARKETER), decided(false, None, Some("not this"))).await;
        assert!(shown, "'Allow all actions' does not let it through");
        assert_eq!(denied.unwrap(), ApprovalAnswer::Deny { reason: "not this".to_owned() });
        assert_eq!(rig.ctx.gate.asked()[1].payload["request"]["agentId"], "marketer");
        assert!(rig.store.audit().is_empty(), "a step with no kind that can be remembered leaves no audit line");
        assert_eq!(rig.ctx.held.load(Ordering::SeqCst), rig.ctx.released.load(Ordering::SeqCst));
    }

    /// `request.sessionLife`: a session the Node runtime hosts has no life mark in the core, and its bridge card offers and stores
    /// "allow for this session" under the mark its command carried.
    #[tokio::test]
    async fn allow_for_this_session_uses_the_life_mark_the_command_carried() {
        let rig = rig();
        let with_life = |life: &str| BrowserApprovalPrompt { session_life: life.to_owned(), ..step(MARKETER, &[Post]) };
        let (_, granted) = rig.ask(with_life("5:0"), decided(true, Some(ApprovalRemember::Session), None)).await;
        assert_eq!(granted.unwrap(), ApprovalAnswer::Allow { remember: Remember::Session });
        assert_eq!(rig.ctx.gate.asked()[0].payload["request"]["remember"], json!({ "kinds": ["post"], "session": true }));
        let grants = rig.ctx.session_grants(&ThreadId::from(MARKETER));
        assert!(grants.has("marketer", &GrantKey::Kind(ActionKind::BrowserPost), "5:0"), "stored under the command's mark and kind");
        assert!(rig.decisions().contains(&"session-granted".to_owned()));
        // The same prompt without a mark offers no session choice, as a session with no life does.
        let (_, bare) = rig.ask(step(MARKETER, &[Post]), decided(true, Some(ApprovalRemember::Session), None)).await;
        assert_eq!(bare.unwrap(), ApprovalAnswer::Allow { remember: Remember::Once });
        assert_eq!(rig.ctx.gate.asked()[1].payload["request"]["remember"], json!({ "kinds": ["post"] }));
    }

    #[tokio::test]
    async fn a_denial_note_reaches_the_agent_and_a_stopped_run_is_cancelled() {
        let rig = rig();
        let (_, denied) = rig.ask(step(MARKETER, &[Post]), decided(false, None, Some("not this one"))).await;
        assert_eq!(denied.unwrap(), ApprovalAnswer::Deny { reason: "not this one".to_owned() });
        let (_, timed_out) = rig.ask(step(MARKETER, &[Post]), ApprovalResolution::TimedOut { at: 1 }).await;
        assert_eq!(timed_out.unwrap(), ApprovalAnswer::Deny { reason: String::new() });
        let (_, stopped) = rig.ask(step(MARKETER, &[Post]), ApprovalResolution::Cancelled { at: 1 }).await;
        assert_eq!(stopped.unwrap_err().code, ToolErrorCode::Cancelled);
        let (_, no_ui) = rig.ask(step(MARKETER, &[Post]), ApprovalResolution::Unavailable { at: 1 }).await;
        assert_eq!(no_ui.unwrap(), ApprovalAnswer::Deny { reason: NO_APPROVAL_SURFACE.to_owned() });
        assert_eq!(rig.ctx.held.load(Ordering::SeqCst), rig.ctx.released.load(Ordering::SeqCst), "every card let the lock go");
        assert_eq!(rig.decisions(), ["deny", "deny", "deny"], "a stopped run answers nothing and audits nothing");
    }

    #[tokio::test]
    async fn the_card_goes_through_the_gate_of_the_tool_call_asking() {
        let rig = rig();
        let scoped = Arc::new(Gate::default());
        scoped.answer(decided(true, None, None));
        let outcome =
            with_call_approvals(CallApprovals { gate: scoped.clone(), call_id: ToolCallId::from("call-9") }, rig.approvals.ask(step(MARKETER, &[Post]))).await;
        assert!(allowed(&outcome));
        assert_eq!(scoped.asked().len(), 1);
        assert_eq!(scoped.asked()[0].call_id, Some(ToolCallId::from("call-9")));
        assert!(rig.ctx.gate.asked().is_empty(), "the session's own gate is for commands no tool call made");
    }

    #[tokio::test]
    async fn an_upload_card_carries_the_origin_each_file_and_marks_files_outside_the_project() {
        let rig = rig();
        let mut upload = step(ROOM_SEAT, &[Upload]);
        upload.action = "upload".to_owned();
        upload.url = "https://a.example/form".to_owned();
        upload.receiver_origin = "https://cdn.example".to_owned();
        upload.paths = vec!["/proj/a.txt".to_owned(), "/etc/b.txt".to_owned()];
        upload.files = ["/proj/a.txt", "/etc/b.txt"]
            .map(|path| BrowserApprovalFile {
                name: path.rsplit('/').next().unwrap().to_owned(),
                path: path.to_owned(),
                size: 3,
                outside: false,
                thumbnail: None,
            })
            .to_vec();
        let _ = rig.ask(upload, decided(false, None, None)).await;
        let card = &rig.ctx.gate.asked()[0].payload["request"];
        assert_eq!((card["origin"].as_str(), card["receiverOrigin"].as_str()), (Some("https://a.example"), Some("https://cdn.example")));
        let outside: Vec<bool> = card["files"].as_array().unwrap().iter().map(|file| file["outside"].as_bool().unwrap()).collect();
        assert_eq!(outside, [false, true]);
        // Per-kind Always allow is offered on uploads regardless of receiver origin.
        assert_eq!(card["remember"], json!({ "kinds": ["upload"] }));
        let mut same_site_upload = step(ROOM_SEAT, &[Upload]);
        same_site_upload.action = "upload".to_owned();
        same_site_upload.url = "https://a.example/form".to_owned();
        same_site_upload.receiver_origin = "https://files.a.example".to_owned();
        same_site_upload.paths = vec!["/proj/a.txt".to_owned()];
        same_site_upload.files =
            vec![BrowserApprovalFile { name: "a.txt".to_owned(), path: "/proj/a.txt".to_owned(), size: 3, outside: false, thumbnail: None }];
        let _ = rig.ask(same_site_upload, decided(false, None, None)).await;
        assert_eq!(rig.ctx.gate.asked()[1].payload["request"]["remember"], json!({ "kinds": ["upload"] }));
    }

    /// The case of the live checks `bc-upload-approval` and `bc-submit-approval`: a page of this PC's loopback server and a file
    /// inside the session's folder. Neither is a grant and neither is a reason to ask: a bot's own session is asked, with the file
    /// named and the submit said, and the same steps of a task or a coding session ask nobody (`approval-dialog.ts`).
    #[tokio::test]
    async fn a_loopback_page_and_a_file_of_the_sessions_folder_are_no_grant_and_only_a_bots_own_session_is_asked() {
        fn upload(session: &str) -> BrowserApprovalPrompt {
            let mut upload = step(session, &[Upload]);
            upload.action = "upload".to_owned();
            upload.url = "http://127.0.0.1:5173/app".to_owned();
            upload.target = "p1-s1-e1".to_owned();
            upload.receiver_origin = "http://127.0.0.1:5173".to_owned();
            upload.paths = vec!["/proj/live-upload.txt".to_owned()];
            upload.files = vec![BrowserApprovalFile {
                name: "live-upload.txt".to_owned(),
                path: "/proj/live-upload.txt".to_owned(),
                size: 16,
                outside: false,
                thumbnail: None,
            }];
            upload
        }
        fn submit(session: &str) -> BrowserApprovalPrompt {
            let mut submit = step(session, &[Submit]);
            submit.action = "type".to_owned();
            submit.url = "http://127.0.0.1:5173/app".to_owned();
            submit.target = "p1-s1-e1\nSubmit form".to_owned();
            submit.submit_risk = SubmitRisk::Uncertain;
            submit
        }
        let rig = rig();
        // A bot's room seat: each step raises its card.
        for prompt in [upload(ROOM_SEAT), submit(ROOM_SEAT)] {
            let (shown, outcome) = rig.ask(prompt, decided(true, None, None)).await;
            assert!(shown && allowed(&outcome));
        }
        let asked = rig.ctx.gate.asked();
        assert_eq!(asked.len(), 2);
        assert_eq!((asked[0].payload["action"].as_str(), asked[0].action_kind), (Some("upload"), Some(ActionKind::BrowserUpload)));
        let card = &asked[0].payload["request"];
        assert_eq!((card["origin"].as_str(), card["receiverOrigin"].as_str()), (Some("http://127.0.0.1:5173"), Some("http://127.0.0.1:5173")));
        let files = card["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!((files[0]["name"].as_str(), files[0]["path"].as_str()), (Some("live-upload.txt"), Some("/proj/live-upload.txt")));
        assert_eq!((files[0]["size"].as_i64(), files[0]["outside"].as_bool()), (Some(16), Some(false)));
        assert_eq!(card["remember"], json!({ "kinds": ["upload"] }));
        assert_eq!((asked[1].payload["action"].as_str(), asked[1].action_kind), (Some("type"), Some(ActionKind::BrowserSubmit)));
        let card = &asked[1].payload["request"];
        assert_eq!(card["target"].as_str(), Some("p1-s1-e1\nSubmit form"));
        assert_eq!(card["remember"], json!({ "kinds": ["submit"] }));
        assert!(card.get("files").is_none());
        // A task session and a coding session: the same steps run with no card.
        for session in ["sess_task", "sess_coding"] {
            for prompt in [upload(session), submit(session)] {
                let (shown, outcome) = rig.ask(prompt, decided(false, None, None)).await;
                assert!(!shown && allowed(&outcome), "{session}");
            }
        }
        assert_eq!(rig.ctx.gate.asked().len(), 2);
    }

    #[tokio::test]
    async fn a_failed_audit_write_never_blocks_a_step_under_allow_all_actions() {
        let (flaky, rig) = flaky_rig();
        flaky.fail_audit.store(true, Ordering::SeqCst);
        rig.ctx.allow_all.store(true, Ordering::SeqCst);
        let (shown, outcome) = rig.ask(step(MARKETER, &[Submit, Post]), decided(false, None, None)).await;
        assert!(!shown && allowed(&outcome), "the step runs although its audit line could not be written");
        flaky.inner.set_mode("marketer", &GrantKey::Kind(ActionKind::BrowserPost), PermissionMode::Block);
        assert_eq!(rig.ask(step(MARKETER, &[Submit, Post]), decided(false, None, None)).await.1.unwrap_err().message_for_model, BLOCKED_BY_PERMISSION);
    }

    #[tokio::test]
    async fn a_step_writes_the_audit_lines_of_the_verdict_it_ends_in_only() {
        let rig = rig();
        // One kind allowed, the other asks: the card is raised and no "remembered" line is written for the first.
        rig.allow("marketer", ActionKind::BrowserSubmit, PermissionMode::Allow);
        assert!(rig.ask(step(MARKETER, &[Submit, Post]), decided(false, None, None)).await.0);
        assert_eq!(rig.decisions(), ["deny", "deny"], "only the answer of the card is audited");
        // A block with the option off asks, and writes no "blocked" line.
        let blocking = self::rig();
        blocking.allow("marketer", ActionKind::BrowserPost, PermissionMode::Block);
        assert!(blocking.ask(step(MARKETER, &[Post]), decided(false, None, None)).await.0);
        assert_eq!(blocking.decisions(), ["deny"]);
        // With the option on, a block refuses with one "blocked" line per kind and no "dev-allow-all" line.
        blocking.ctx.allow_all.store(true, Ordering::SeqCst);
        assert!(blocking.ask(step(MARKETER, &[Submit, Post]), decided(false, None, None)).await.1.is_err());
        assert_eq!(blocking.decisions(), ["deny", "blocked", "blocked"]);
    }

    #[tokio::test]
    async fn a_card_offers_one_always_choice() {
        let rig = rig();
        let _ = rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await;
        assert_eq!(rig.ctx.gate.asked()[0].remember, [ApprovalRemember::Always]);
        *rig.ctx.life.lock().unwrap() = Some(LIFE.to_owned());
        let _ = rig.ask(step(MARKETER, &[Post]), decided(false, None, None)).await;
        assert_eq!(rig.ctx.gate.asked()[1].remember, [ApprovalRemember::Session, ApprovalRemember::Always]);
    }

    #[tokio::test]
    async fn the_person_is_told_when_an_always_allow_could_not_be_saved() {
        let (flaky, rig) = flaky_rig();
        flaky.fail_grant.store(true, Ordering::SeqCst);
        let (_, outcome) = rig.ask(step(MARKETER, &[Post]), decided(true, Some(ApprovalRemember::Always), None)).await;
        assert_eq!(outcome.unwrap(), ApprovalAnswer::Allow { remember: Remember::Always }, "this one still runs");
        assert_eq!(rig.ctx.save_failures.load(Ordering::SeqCst), 1);
        assert!(!flaky.inner.audit().iter().any(|row| row.decision == "granted"));
        flaky.fail_grant.store(false, Ordering::SeqCst);
        let _ = rig.ask(step(MARKETER, &[Post]), decided(true, Some(ApprovalRemember::Always), None)).await;
        assert_eq!(rig.ctx.save_failures.load(Ordering::SeqCst), 1, "a saved allow tells nobody");
    }

    #[tokio::test]
    async fn card_request_strips_query_and_fragment_from_url_and_drops_url_page_title() {
        let rig = rig();
        let mut oauth = step(MARKETER, &[Post]);
        oauth.url = "http://127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag".into();
        oauth.page_title = Some("127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag".into());
        oauth.receiver_origin = "http://127.0.0.1:55322/post?leak=1#h".into();
        let (shown, _) = rig.ask(oauth, decided(false, None, None)).await;
        assert!(shown);
        let card = &rig.ctx.gate.asked()[0].payload["request"];
        assert_eq!(card["url"], json!("http://127.0.0.1:55322/signin/callback"));
        assert!(card.get("pageTitle").is_none() || card["pageTitle"].is_null(), "URL-as-title must be omitted from card");
        assert_eq!(card["receiverOrigin"], json!("http://127.0.0.1:55322"));
        let serialized = card.to_string();
        assert!(!serialized.contains("secret123"), "query secret must not leak into any card field: {serialized}");
        assert!(!serialized.contains("#frag"), "fragment must not leak into any card field: {serialized}");
        assert!(!serialized.contains("leak=1"), "receiverOrigin query must not leak: {serialized}");
    }

    #[tokio::test]
    async fn upload_site_grants_are_separate_from_submit_post_grants() {
        let make_upload = |url: &str, receiver: &str| {
            let mut prompt = step(ROOM_SEAT, &[Upload]);
            prompt.action = "upload".into();
            prompt.url = url.into();
            prompt.receiver_origin = receiver.into();
            prompt.paths = vec!["/etc/secret.txt".into()];
            prompt.files = vec![BrowserApprovalFile { name: "secret.txt".into(), path: "/etc/secret.txt".into(), size: 16, outside: true, thumbnail: None }];
            prompt
        };
        let make_risky_submit = |url: &str| {
            let mut prompt = step(ROOM_SEAT, &[Submit]);
            prompt.url = url.into();
            prompt.submit_risk = SubmitRisk::Credential;
            prompt
        };
        let make_post = |url: &str| {
            let mut prompt = step(MARKETER, &[Post]);
            prompt.url = url.into();
            prompt
        };

        let submit_key = GrantKey::for_browser_url("https://app.example").unwrap();
        let upload_key = GrantKey::for_browser_upload_url("https://app.example").unwrap();

        // 1. Always allow on a submit card stores per-kind `BrowserSubmit` (not per-site) and NEVER covers upload.
        let rig1 = rig();
        let (shown_sub, ans) = rig1.ask(make_risky_submit("https://app.example/form"), decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert!(shown_sub);
        assert_eq!(ans.unwrap(), ApprovalAnswer::Allow { remember: Remember::Always });
        assert_eq!(rig1.store.mode_for("marketer", &GrantKey::Kind(ActionKind::BrowserSubmit), false).await.unwrap(), PermissionMode::Allow);
        assert_eq!(rig1.store.mode_for("marketer", &submit_key, false).await.unwrap(), PermissionMode::Ask);
        assert_eq!(rig1.store.mode_for("marketer", &GrantKey::Kind(ActionKind::BrowserUpload), false).await.unwrap(), PermissionMode::Ask);
        let (shown_upload, _) = rig1.ask(make_upload("https://app.example/upload", "https://files.app.example"), decided(false, None, None)).await;
        assert!(shown_upload, "submit kind grant must never cover an upload");

        // 2. Always allow on an upload card stores per-kind `BrowserUpload` (covers any site), NEVER submit or post.
        let rig2 = rig();
        let (shown_up, up_ans) =
            rig2.ask(make_upload("https://app.example/upload", "https://files.app.example"), decided(true, Some(ApprovalRemember::Agent), None)).await;
        assert!(shown_up);
        assert_eq!(up_ans.unwrap(), ApprovalAnswer::Allow { remember: Remember::Always });
        assert_eq!(rig2.store.mode_for("marketer", &GrantKey::Kind(ActionKind::BrowserUpload), false).await.unwrap(), PermissionMode::Allow);
        assert_eq!(rig2.store.mode_for("marketer", &upload_key, false).await.unwrap(), PermissionMode::Ask);
        let (shown_upload_again, upload_again_ans) =
            rig2.ask(make_upload("https://other.example/upload", "https://cdn.other.example"), decided(false, None, None)).await;
        assert!(!shown_upload_again && allowed(&upload_again_ans), "upload kind grant covers later uploads across sites");
        let (shown_submit, _) = rig2.ask(make_risky_submit("https://sub.app.example/form"), decided(false, None, None)).await;
        assert!(shown_submit, "upload kind grant must never cover risky submit");
        let (shown_post, _) = rig2.ask(make_post("https://sub.app.example/post"), decided(false, None, None)).await;
        assert!(shown_post, "upload kind grant must never cover post");

        // 3. Saved legacy site rows remain honoured on their site and separated between submit/post and upload.
        let rig3 = rig();
        rig3.store.set_mode("marketer", &submit_key, PermissionMode::Allow);
        let (shown_site_sub, site_sub_ans) = rig3.ask(make_risky_submit("https://sub.app.example/form"), decided(false, None, None)).await;
        assert!(!shown_site_sub && allowed(&site_sub_ans), "saved browser_site row still covers same-site submit");
        let (shown_site_up, _) = rig3.ask(make_upload("https://app.example/upload", "https://files.app.example"), decided(false, None, None)).await;
        assert!(shown_site_up, "saved browser_site row must never cover an upload on the same site");

        let rig4 = rig();
        rig4.store.set_mode("marketer", &upload_key, PermissionMode::Allow);
        let (shown_up_site, up_site_ans) = rig4.ask(make_upload("https://sub.app.example/upload", "https://cdn.app.example"), decided(false, None, None)).await;
        assert!(!shown_up_site && allowed(&up_site_ans), "saved browser_upload_site row still covers same-site upload");
        let (shown_up_sub, _) = rig4.ask(make_risky_submit("https://sub.app.example/form"), decided(false, None, None)).await;
        assert!(shown_up_sub, "saved browser_upload_site row must never cover submit on the same site");
        let (shown_up_post, _) = rig4.ask(make_post("https://sub.app.example/post"), decided(false, None, None)).await;
        assert!(shown_up_post, "saved browser_upload_site row must never cover post on the same site");

        // 4. Mixed submit + upload does not match a single site key.
        let mut mixed = make_upload("https://app.example/upload", "https://files.app.example");
        mixed.kinds = vec![Submit, Upload];
        assert_eq!(site_grant_key(&mixed), None);
    }
}

impl BrowserApprovals {
    pub fn new(store: Arc<dyn GrantStore>, context: Arc<dyn ApprovalContext>, files: Arc<dyn FilePort>) -> Arc<Self> {
        Arc::new(Self::new_inner(store, context, files))
    }

    pub fn new_inner(store: Arc<dyn GrantStore>, context: Arc<dyn ApprovalContext>, files: Arc<dyn FilePort>) -> Self {
        Self { store, context, files, io: None, snapshot_capturer: None, allowed_texts: Mutex::default() }
    }

    pub fn with_io_lane(mut self, io: InteractiveIo) -> Self {
        self.io = Some(io);
        self
    }

    pub fn with_snapshot_capturer(mut self, capturer: Arc<dyn ApprovalSnapshotPort>) -> Self {
        self.snapshot_capturer = Some(capturer);
        self
    }

    /// Remembers the text of an allowed card for the rest of the session's life.
    fn allow_text(&self, facts: &SessionFacts, prompt: &BrowserApprovalPrompt, key: &str) {
        let (Some(life), Some(text)) = (facts.life.as_deref(), text_grant(prompt, key)) else { return };
        let mut sessions = self.allowed_texts.lock().unwrap_or_else(PoisonError::into_inner);
        let allowed = sessions.entry(prompt.session_id.clone()).or_insert_with(|| AllowedTexts { life: life.to_owned(), texts: HashSet::new() });
        if allowed.life != life {
            *allowed = AllowedTexts { life: life.to_owned(), texts: HashSet::new() };
        }
        allowed.texts.insert(text);
    }

    fn text_allowed(&self, facts: &SessionFacts, prompt: &BrowserApprovalPrompt) -> bool {
        let (Some(life), Some(text)) = (facts.life.as_deref(), text_grant(prompt, &prompt.send_text_key)) else { return false };
        let sessions = self.allowed_texts.lock().unwrap_or_else(PoisonError::into_inner);
        sessions.get(&prompt.session_id).is_some_and(|allowed| allowed.life == life && allowed.texts.contains(&text))
    }

    /// Whether the person may change the text on the card: only where the changed text is then let through ([`Self::text_allowed`]).
    async fn text_editable(&self, facts: &SessionFacts, prompt: &BrowserApprovalPrompt, kinds: &[ActionKind]) -> bool {
        !prompt.send_text_editor.is_empty()
            && facts.life.is_some()
            && text_grant(prompt, &prompt.send_text_key).is_some()
            && !is_kinds_blocked(&*self.store, &facts.agent_id, kinds).await
    }

    /// The scopes a card of a step every kind of which can be remembered offers.
    fn offered(facts: &SessionFacts) -> Vec<ApprovalRemember> {
        let session = facts.life.is_some().then_some(ApprovalRemember::Session);
        std::iter::once(ApprovalRemember::Once).chain(session).chain([ApprovalRemember::Always]).collect()
    }

    async fn judge(
        &self,
        facts: &SessionFacts,
        grants: &SessionGrants,
        settings: PolicySettings,
        prompt: &BrowserApprovalPrompt,
        kinds: &[ActionKind],
        attended_chat: bool,
    ) -> Verdict {
        // Certain payment is the only hard floor on attended steps: no default allow, standing/session
        // allowance, block, or developer option covers it.
        // A step with a kind that always asks (`confirm`) reads no allowance either (only "Allow all actions" reads its blocks).
        let rememberable = !kinds.is_empty() && kinds.len() == prompt.kinds.len();
        if prompt.payment || (!rememberable && !settings.allow_all_actions) {
            return Verdict::Ask { remember: vec![ApprovalRemember::Once] };
        }
        let agent = facts.agent_id.as_str();
        let blocked = is_kinds_blocked(&*self.store, agent, kinds).await;
        if settings.allow_all_actions {
            if blocked {
                self.audit(agent, kinds, "blocked").await;
                return Verdict::Refuse;
            }
            self.audit(agent, kinds, DEV_ALLOW_ALL_DECISION).await;
            return Verdict::Run;
        }
        // Ordinary form submits (`BrowserSubmit` with `SubmitRisk::Clear`) run unasked by default unless blocked.
        // Risky or uncertain submits (`Credential`/`Delete`/`Uncertain`) fall through to standing/session grants and ask.
        // In an attended one-to-one chat only a `Delete` submit does, and an upload runs as a clear submit.
        let risky = if attended_chat { prompt.submit_risk == SubmitRisk::Delete } else { has_submit_risk(prompt) };
        let runs_unasked = |kind: &ActionKind| *kind == ActionKind::BrowserSubmit || (attended_chat && *kind == ActionKind::BrowserUpload);
        if !blocked && !risky && !kinds.is_empty() && kinds.iter().all(runs_unasked) {
            return Verdict::Run;
        }
        if attended_chat && !blocked && self.text_allowed(facts, prompt) {
            self.audit(agent, kinds, SESSION_REMEMBERED_DECISION).await;
            return Verdict::Run;
        }
        // Standing allow: per-kind across all sites, or an existing saved per-site row for this site.
        let mut kind_allowed = !kinds.is_empty();
        for kind in kinds {
            if !matches!(self.store.mode_for(agent, &GrantKey::Kind(*kind), false).await, Ok(PermissionMode::Allow)) {
                kind_allowed = false;
                break;
            }
        }
        let site_allowed = if !kind_allowed && let Some(site_key) = site_grant_key(prompt) {
            matches!(self.store.mode_for(agent, &site_key, false).await, Ok(PermissionMode::Allow))
        } else {
            false
        };
        if !blocked && (kind_allowed || site_allowed) {
            self.audit(agent, kinds, "remembered").await;
            return Verdict::Run;
        }
        // This conversation's allowance (per-kind across sites, or an existing site grant); a block still wins.
        if let Some(life) = facts.life.as_deref()
            && check_session_grant(&*self.store, grants, agent, prompt, life).await
        {
            return Verdict::Run;
        }
        let remember = if prompt.receiver_unconfirmed { vec![ApprovalRemember::Once] } else { Self::offered(facts) };
        Verdict::Ask { remember }
    }

    async fn audit(&self, agent: &str, kinds: &[ActionKind], decision: &str) {
        audit_browser_kinds(&*self.store, agent, kinds, decision).await;
    }

    async fn canonical(&self, root: &Path) -> PathBuf {
        self.files.stat(root).await.canonical.unwrap_or_else(|| root.to_path_buf())
    }

    /// The card the person is shown (`DesktopBrowserApprovalPrompt`).
    async fn card(
        &self,
        id: &str,
        agent: &str,
        prompt: &BrowserApprovalPrompt,
        requester: &Requester,
        remember: Option<BrowserApprovalRemember>,
        media: CapturedCardMedia,
    ) -> CardPrompt {
        let upload = !prompt.files.is_empty();
        let mut files = prompt.files.clone();
        if upload {
            let cwd = match &requester.cwd {
                Some(cwd) => Some(self.canonical(Path::new(cwd)).await),
                None => None,
            };
            let downloads = match dirs::download_dir() {
                Some(dir) => Some(self.canonical(&dir).await),
                None => None,
            };
            mark_outside(&mut files, cwd.as_deref(), downloads.as_deref());
            let io = self.io;
            populate_upload_thumbnails_with(&mut files, UPLOAD_THUMB_TOTAL_BUDGET, UPLOAD_THUMB_MAX_FILES, UPLOAD_THUMB_CONCURRENCY, move |path, size| {
                create_upload_image_thumbnail(io, path, size)
            })
            .await;
        }
        let safe_receiver_origin = origin_of_url(&prompt.receiver_origin);
        CardPrompt {
            id: id.to_owned(),
            action: prompt.action.clone(),
            url: card_display_url(&prompt.url),
            session_id: prompt.session_id.clone(),
            surface_session_id: None,
            agent_id: Some(agent.to_owned()),
            requester: if requester.name.is_empty() { agent.to_owned() } else { requester.name.clone() },
            target: prompt.target.clone(),
            page_title: prompt
                .page_title
                .as_deref()
                .and_then(|title| clean_page_title(title, &prompt.url))
                .or_else(|| media.page_title.as_deref().and_then(|title| clean_page_title(title, &prompt.url))),
            favicon: prompt.favicon.clone().or(media.favicon),
            snapshot: prompt.snapshot.clone().or(media.snapshot),
            form_fields: (!prompt.form_fields.is_empty()).then(|| prompt.form_fields.clone()),
            send_text_omitted: u32::try_from(prompt.send_text_omitted).ok().filter(|omitted| *omitted > 0),
            send_text_unread: prompt.send_text_unread.then_some(true),
            send_text_editable: None,
            paths: prompt.paths.clone(),
            origin: upload.then(|| origin_of_url(&prompt.url)),
            receiver_origin: upload.then_some(safe_receiver_origin),
            files: upload.then_some(files),
            remember,
            payment: prompt.payment.then_some(true),
        }
    }

    /// Raises the card and settles what its answer stores.
    #[allow(
        clippy::result_large_err,
        reason = "Keep the canonical structured tool error and existing call contract by value without an extra boxing allocation"
    )]
    async fn raise(
        &self,
        thread: &ThreadId,
        facts: &SessionFacts,
        grants: &SessionGrants,
        prompt: &BrowserApprovalPrompt,
        kinds: &[ActionKind],
        remember: Vec<ApprovalRemember>,
    ) -> Result<ApprovalAnswer, ToolError> {
        let agent = facts.agent_id.as_str();
        let scoped = call_approvals();
        let (gate, call_id): (Arc<dyn ApprovalGate>, Option<ToolCallId>) = match scoped {
            Some(approvals) => (approvals.gate, Some(approvals.call_id)),
            None => match self.context.session_gate(thread) {
                Some(gate) => (gate, None),
                None => return Err(unavailable("approvals", NO_APPROVAL_SURFACE)),
            },
        };
        let grantable = remember.len() > 1 && !prompt.payment && !prompt.receiver_unconfirmed;
        // "For this session" answers as such only where it was offered (the session has a life mark); else it is a single allow.
        let session_offered = grantable && remember.contains(&ApprovalRemember::Session);
        let (requester, media) =
            tokio::join!(async { mixdog_rt::time::timeout(REQUESTER_TIMEOUT, self.context.requester(thread)).await.unwrap_or_default() }, async {
                // A card that shows the text it sends draws no page.
                if prompt.snapshot.is_none()
                    && prompt.send_text.is_none()
                    && !prompt.page_id.is_empty()
                    && let Some(capturer) = &self.snapshot_capturer
                {
                    capturer.capture(prompt).await
                } else {
                    CapturedCardMedia::default()
                }
            });
        let id = uuid::Uuid::new_v4().to_string();
        let offer = grantable.then(|| BrowserApprovalRemember { kinds: prompt.kinds.clone(), session: facts.life.is_some().then_some(true) });
        let editable = self.text_editable(facts, prompt, kinds).await;
        let mut card = self.card(&id, agent, prompt, &requester, offer, media).await;
        card.send_text_editable = editable.then_some(true);
        let request_value = card_request(card, prompt);
        let ask = ApprovalAsk {
            kind: ApprovalKind::Browser,
            call_id,
            tool: Some(TOOL.to_owned()),
            action_kind: kinds.first().copied(),
            reason: None,
            payload: json!({ "action": prompt.action, "request": request_value }),
            remember: remember.into_iter().filter(|scope| *scope != ApprovalRemember::Once).collect(),
            expires_after: None,
        };
        // The card holds the human-only lock for its whole life: it ends with the answer, the run or the future.
        let hold = self.context.hold_card(&id, thread);
        let resolution = gate.request(ask).await;
        drop(hold);
        let edited = if editable { edited_text(&resolution, prompt) } else { None };
        let Some((mut answer, device)) = answer_of(resolution, grantable, session_offered) else { return Err(cancelled()) };
        if edited.as_deref() == Some("") {
            answer = ApprovalAnswer::Deny { reason: String::new() };
        }
        if grantable {
            self.settle(thread, agent, (facts, grants), kinds, &answer, &device).await;
        }
        if let Some(text) = edited.filter(|text| !text.is_empty()) {
            self.allow_text(facts, prompt, &draft_key(&prompt.send_text_editor, &text));
            return Err(ToolError::new(ToolErrorCode::PermissionDenied, changed_text_message(&text)));
        }
        Ok(answer)
    }

    /// What an answer stores: the audit line, the session's per-kind allowance, or the saved per-kind allow.
    async fn settle(
        &self,
        thread: &ThreadId,
        agent: &str,
        context: (&SessionFacts, &SessionGrants),
        kinds: &[ActionKind],
        answer: &ApprovalAnswer,
        device: &str,
    ) {
        let (facts, grants) = context;
        let remember = match answer {
            ApprovalAnswer::Deny { .. } => return self.audit(agent, kinds, "deny").await,
            ApprovalAnswer::Allow { remember } => *remember,
        };
        self.audit(agent, kinds, "approve").await;
        match remember {
            Remember::Once => {}
            Remember::Session => {
                if let Some(life) = facts.life.as_deref() {
                    let mut granted = false;
                    for kind in kinds {
                        granted |= grants.grant(agent, &GrantKey::Kind(*kind), life);
                    }
                    if granted {
                        self.audit(agent, kinds, "session-granted").await;
                    }
                }
            }
            Remember::Always => {
                // Not saved (the store is unreachable): this step ran once and the next asks again.
                let mut saved = true;
                for kind in kinds {
                    if !matches!(self.store.grant(agent, &GrantKey::Kind(*kind), ApprovalRemember::Agent, device).await, Ok(true)) {
                        saved = false;
                    }
                }
                if saved {
                    self.audit(agent, kinds, "granted").await;
                } else {
                    self.context.save_failed(thread).await;
                }
            }
        }
    }
}

/// The card's request as the gate carries it: the card, its step details and summary, and the page and receiver origins of a
/// step whose receiver is known.
fn card_request(card: CardPrompt, prompt: &BrowserApprovalPrompt) -> Value {
    let mut request = serde_json::to_value(card).unwrap_or(Value::Null);
    let Value::Object(map) = &mut request else { return request };
    if !prompt.details.is_empty() {
        map.insert("details".to_owned(), Value::String(prompt.details.clone()));
    }
    if !prompt.steps.is_empty()
        && let Ok(steps_val) = serde_json::to_value(&prompt.steps)
    {
        map.insert("steps".to_owned(), steps_val);
    }
    // A row of the form, which the 1.5.10 page draws too; a newer page knows it by its mark and shows it as the text.
    if let Some(text) = &prompt.send_text
        && let Value::Array(rows) = map.entry("formFields").or_insert_with(|| Value::Array(Vec::new()))
    {
        rows.push(json!({ "label": "", "value": text, "sentText": true }));
    }
    let safe_receiver = origin_of_url(&prompt.receiver_origin);
    if !safe_receiver.is_empty() && !map.contains_key("receiverOrigin") {
        map.insert("receiverOrigin".to_owned(), Value::String(safe_receiver.clone()));
    }
    if !safe_receiver.is_empty() && !map.contains_key("origin") {
        let page_origin = origin_of_url(&prompt.url);
        if !page_origin.is_empty() {
            map.insert("origin".to_owned(), Value::String(page_origin));
        }
    }
    request
}

/// The answer a card's resolution gives the step and the device that gave it; `None` when the run was stopped while the card
/// waited: nobody answered.
fn answer_of(resolution: ApprovalResolution, grantable: bool, session_offered: bool) -> Option<(ApprovalAnswer, String)> {
    Some(match resolution {
        ApprovalResolution::Decided { decision, device, .. } if decision.approved => {
            let scope = match decision.remember {
                Some(ApprovalRemember::Session) if session_offered => Remember::Session,
                Some(ApprovalRemember::Agent | ApprovalRemember::Always) if grantable => Remember::Always,
                _ => Remember::Once,
            };
            (ApprovalAnswer::Allow { remember: scope }, device)
        }
        ApprovalResolution::Decided { decision, device, .. } => (ApprovalAnswer::Deny { reason: note_of(decision.reason.as_deref()) }, device),
        ApprovalResolution::TimedOut { .. } | ApprovalResolution::Withdrawn { .. } => (ApprovalAnswer::Deny { reason: String::new() }, String::new()),
        ApprovalResolution::Unavailable { .. } => (ApprovalAnswer::Deny { reason: NO_APPROVAL_SURFACE.to_owned() }, String::new()),
        ApprovalResolution::Interrupted { .. } | ApprovalResolution::Cancelled { .. } => return None,
    })
}
