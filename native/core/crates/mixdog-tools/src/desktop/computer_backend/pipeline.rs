//! The command pipeline: a `computer` call from its admission through the session, the lane and the person's hold to the reply,
//! and the record it leaves.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use base64::Engine;
use futures::future::FutureExt;
use mixdog_core_api::domain::computer::ComputerAction;
use mixdog_core_api::domain::computer::ComputerBackend;
use mixdog_core_api::domain::computer::ComputerError;
use mixdog_core_api::domain::computer::ComputerRequest;
use mixdog_core_api::domain::computer::ComputerStatus;
use mixdog_core_api::domain::computer::CoordinateSpace;
use mixdog_core_api::domain::computer::DesktopIdentity;
use mixdog_core_api::domain::computer::DisplayId;
use mixdog_core_api::domain::computer::DisplayInfo;
use mixdog_core_api::domain::computer::InputOutcome;
use mixdog_core_api::domain::computer::ScreenInput;
use mixdog_core_api::domain::media::MediaFrameSource;
use mixdog_core_api::domain::tool::ImageData;
use mixdog_core_api::domain::tool::ToolPart;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::HOST_READ_ACTIONS;
use super::ProcessComputerBackend;
use super::computer_lane;
use super::computer_linux;
use super::error_text;
use super::locked;
use super::reply::image_name_of;
use super::reply::unsupported;
use crate::desktop::computer_capture;
use crate::desktop::computer_command::host_command;
use crate::desktop::computer_command::text;
use crate::desktop::computer_command::validate;
use crate::desktop::computer_history::RunReply;
use crate::desktop::computer_history::capture_attempts;
use crate::desktop::computer_history::history_limit;
use crate::desktop::computer_history::log_error;
use crate::desktop::computer_history::run_record;
use crate::desktop::computer_pixels::ComputerBlobs;
use crate::desktop::computer_pixels::DisplayOcr;
use crate::desktop::computer_policy;
use crate::desktop::computer_recovery;
use crate::desktop::computer_reply;
use crate::desktop::computer_settle;
use crate::desktop::computer_targets;
use crate::desktop::computer_verify;
use crate::desktop::computer_zoom;
use crate::state::secrets::ComputerSecretHost;

/// The budget of a recognition of display pixels (`capture-ocr.ts`: `callPowerShell(..., 5_000)`).
const OCR_IMAGE_TIMEOUT: Duration = Duration::from_millis(5_000);

/// The actions whose reply carries the observation that follows them (`autoCapture` of the action table): the window operations,
/// a launch and a menu. The steps of an `act` are observed once, after the last (`computer_act`).
const AUTO_CAPTURE_ACTIONS: [&str; 7] = ["focus_window", "move_window", "window_state", "close_window", "terminate_process", "launch", "invoke_menu"];

impl ProcessComputerBackend {
    /// A single helper action: its result, settled against the windows it started from, shaped as the tool's reply.
    async fn single(
        &self,
        action: &str,
        command: Map<String, Value>,
        space: CoordinateSpace,
        cancel: &CancellationToken,
    ) -> Result<Vec<ToolPart>, ComputerError> {
        let before = computer_settle::before(self, action, &command, cancel).await?;
        let asked = AUTO_CAPTURE_ACTIONS.contains(&action).then(|| command.clone());
        let mut result = self.call(command, cancel).await?;
        computer_settle::after(self, action, before, &mut result, cancel).await?;
        let mut parts = computer_reply::single(action, &result)?;
        if let Some(command) = asked {
            self.capture_after_semantic(action, &command, &result, &mut parts, space, cancel).await?;
        }
        Ok(parts)
    }

    /// A read the Node desktop host makes of the helper (`callPowerShell` with `read_only`): under `session`, or the backend's own.
    pub(in crate::desktop) async fn host_read(
        &self,
        action: &str,
        extra: Vec<(&str, Value)>,
        session: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Map<String, Value>, ComputerError> {
        let mut command = Map::new();
        command.insert("action".into(), json!(action));
        for (key, value) in extra {
            command.insert(key.into(), value);
        }
        if let Some(session) = session {
            command.insert("session_id".into(), json!(session));
        }
        command.insert("read_only".into(), json!(true));
        command.insert("pointer_feedback".into(), json!(false));
        self.call(command, cancel).await
    }
}

#[async_trait]
impl ComputerSecretHost for ProcessComputerBackend {
    async fn execute(&self, command: Map<String, Value>) -> Result<Map<String, Value>, String> {
        // A handoff secret is typed through the host's router, which refuses input while "Observation only" is on (`find` is a read).
        if let Err(ComputerError::Failed { message, .. }) = computer_policy::admit(&command, self.observe_only(), &self.frames) {
            return Err(message);
        }
        let message_of = |error: ComputerError| error_text(&error);
        // A step of a handoff secret or a saved-login fill is a command of the session like a tool call's: it takes a slot of the
        // session's budget, waits out the person's pause outside the lane, takes the desktop's lane and the person's hold, and what
        // interrupts it yields the session (`runCommand`). A command the person's hold answers instead of running is a refusal here.
        let held = |parts: Vec<ToolPart>| {
            parts
                .into_iter()
                .find_map(|part| if let ToolPart::Text(text) = part { Some(text) } else { None })
                .unwrap_or_else(|| "computer command was held".to_owned())
        };
        // Off is reported as off, before the person's hold or the budget can answer in their own words; `send` looks again where it acts.
        self.authority.check().map_err(message_of)?;
        let cancel = CancellationToken::new();
        let _slot = self.shared.budget.acquire(&self.config.session_id).map_err(message_of)?;
        let control = &self.shared.user_control;
        if let Some(parts) = control.park_before_lane(self, &command, &cancel).await.map_err(message_of)? {
            return Err(held(parts));
        }
        let _lane = self.shared.lane.enter(computer_lane::Kind::of(&command), &cancel).await.map_err(message_of)?;
        if let Some(parts) = control.admit(self, &command, &cancel).await.map_err(message_of)? {
            return Err(held(parts));
        }
        let issued = command.clone();
        let outcome = self.call(command, &cancel).await;
        control.settle_step(self, &issued, outcome).await
    }

    fn arm_focus(&self) {
        self.secret_focus.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl ComputerBackend for ProcessComputerBackend {
    async fn run(&self, request: ComputerRequest, cancel: CancellationToken) -> Result<Vec<ToolPart>, ComputerError> {
        self.run_in_space(request, CoordinateSpace::FramePixels, cancel).await
    }

    async fn run_in_space(&self, request: ComputerRequest, space: CoordinateSpace, cancel: CancellationToken) -> Result<Vec<ToolPart>, ComputerError> {
        let outcome = self.run_admitted(request.clone(), space, cancel.clone()).await;
        // A stale target or frame refused an input action on a window: the exact window is captured again (after the command's
        // admission slot and lane are given back) and returned with the refusal, so the next call acts on fresh refs.
        let Err(ComputerError::Failed { message, .. }) = &outcome else { return outcome };
        let window = computer_recovery::recapture_window(request.action.wire_name(), &request.input, message)
            .or_else(|| self.stale_frame_recapture_window(&request, message));
        let Some(window) = window else { return outcome };
        let capture = ComputerRequest { action: ComputerAction::Capture, input: json!({ "window_id": window }) };
        match self.run_admitted(capture, space, cancel).await {
            Ok(parts) => Ok(computer_recovery::refusal_with_capture(message, &window, parts)),
            Err(_) => outcome,
        }
    }

    fn inject(&self, input: ScreenInput) -> Result<InputOutcome, ComputerError> {
        computer_policy::admit_screen_input(self.observe_only())?;
        self.screen.inject(input)
    }

    fn release_input(&self) -> Result<u32, ComputerError> {
        self.screen.release()
    }

    fn input_desktop(&self) -> Option<DesktopIdentity> {
        self.screen.input_desktop()
    }

    fn displays(&self) -> Result<Vec<DisplayInfo>, ComputerError> {
        self.screen.displays()
    }

    fn screen_source(&self, display: DisplayId) -> Result<Box<dyn MediaFrameSource>, ComputerError> {
        self.screen.source(display)
    }

    fn status(&self) -> ComputerStatus {
        ComputerStatus { active: self.has_live_host(), observe_only: self.observe_only(), controller: None }
    }
}

impl ProcessComputerBackend {
    /// Window to recapture when a coordinate action (`act` or `capture mode="zoom"`) is refused as `stale_frame`
    /// without naming `window_id` directly in the request input (e.g. a cross-space action citing only `frame_id`).
    fn stale_frame_recapture_window(&self, request: &ComputerRequest, message: &str) -> Option<String> {
        if computer_recovery::lead_code(message) != "stale_frame" {
            return None;
        }
        let is_zoom = request.action == ComputerAction::Capture && request.input.get("mode").and_then(Value::as_str) == Some("zoom");
        if request.action != ComputerAction::Act && !is_zoom {
            return None;
        }
        if let Some(window) = request.input.get("window_id").and_then(Value::as_str).filter(|w| !w.is_empty()) {
            return Some(window.to_owned());
        }
        let frame_id = request.input.get("frame_id").and_then(Value::as_str).filter(|id| !id.is_empty()).or_else(|| {
            request
                .input
                .get("actions")
                .and_then(Value::as_array)
                .and_then(|actions| actions.iter().find_map(|step| step.get("frame_id").and_then(Value::as_str).filter(|id| !id.is_empty())))
        })?;
        self.frames.lookup(Some(frame_id), Instant::now()).ok().flatten().and_then(|frame| frame.window_id)
    }

    /// One command from its admission to the helper's reply; `run` adds the recapture a stale refusal calls for.
    async fn run_admitted(&self, request: ComputerRequest, space: CoordinateSpace, cancel: CancellationToken) -> Result<Vec<ToolPart>, ComputerError> {
        // Node's client reads the bridge's discovery file before it validates, probes or dispatches anything; the calls that
        // end at the desktop's computer host (a capture of a screen, the Linux diagnose with its displays) are refused first here too.
        let reads_desktop = match request.action {
            ComputerAction::Capture => request.input.get("screen").is_some(),
            ComputerAction::Diagnose => self.linux.is_some(),
            _ => false,
        };
        if reads_desktop {
            self.desktop()?;
        }
        let Some(input) = request.input.as_object() else {
            return Err(ComputerError::InvalidInput { reason: format!("Computer Use action \"{}\" input must be an object", request.action.wire_name()) });
        };
        validate(request.action, input).map_err(|reason| ComputerError::InvalidInput { reason })?;
        let asked_mode = text(input, "mode");
        let mut command = host_command(request.action, input)?;
        // The host admits a command before anything of it is queued (`command-queue.ts` `budget.acquire`); the slot is held until it ends.
        let _slot = self.shared.budget.acquire(&self.config.session_id)?;
        // On Linux a default capture without window control becomes a full-screen capture, and an action whose own capability
        // (input device, window control, AT-SPI, ...) is missing is refused before anything is dispatched (`client.mjs:300,320`).
        let mut note = None;
        if let Some(session) = &self.linux {
            let env = (session.env)();
            let check = || {
                let (manager, env) = (self.manager.clone(), env.clone());
                async move { computer_linux::check_readiness(&env, &computer_linux::SystemProbes::new(manager, env.clone())).await }.boxed()
            };
            // A session given its readiness uses it as it is: the shared probe is neither read nor filled.
            let fallback = match &session.fixed {
                Some(ready) => computer_linux::capture_fallback_on(&command, ready),
                None => computer_linux::capture_fallback(&command, check).await,
            };
            if let Some(fallback) = fallback {
                command = fallback.command;
                note = Some(fallback.note);
            }
            let refusal = match &session.fixed {
                Some(ready) => computer_linux::preflight_on(&command, ready),
                None => computer_linux::preflight(&command, check).await,
            };
            if let Some(refusal) = refusal {
                return Err(ComputerError::Failed { code: refusal.code.into(), message: refusal.message });
            }
        }
        // Every command that reaches the host leaves its line in the run history, and a failed one its bundle (`command-attempt.ts`).
        let logged = command.clone();
        let started = Instant::now();
        *locked(&self.failed_capture_attempts) = None;
        let outcome = self.run_command(command, asked_mode, note, space, &cancel).await;
        self.keep_record_io(&logged, started, &outcome).await;
        outcome
    }

    /// The command from the person's session through the lane to the reply: the part of `run` whose outcome is logged.
    async fn run_command(
        &self,
        mut command: Map<String, Value>,
        asked_mode: &str,
        note: Option<&'static str>,
        space: CoordinateSpace,
        cancel: &CancellationToken,
    ) -> Result<Vec<ToolPart>, ComputerError> {
        // `trackComputerSession` (`client.mjs:366-371`) runs for each command sent.
        self.bound.store(true, Ordering::SeqCst);
        self.shared.lane.claim(&self.config.session_id);
        let observe_only = self.observe_only();
        if !self.executing.swap(true, Ordering::SeqCst)
            && let Some(observer) = &self.observer
        {
            observer.began(observe_only);
        }
        // The host's admission (`command-admission.ts` `assertCommandPreconditions`) checks the live setting first.
        computer_policy::admit(&command, observe_only, &self.frames)?;
        let name = text(&command, "action").to_string();
        // While a typed secret's field may hold focus no capture leaves the host: a read is
        // refused, and the next action (which moves on) lifts the hold.
        if self.secret_focus.load(Ordering::SeqCst) {
            if HOST_READ_ACTIONS.contains(&name.as_str()) {
                return Err(ComputerError::Failed {
                    code: "capture_withheld".into(),
                    message: "capture_withheld: a secret field may be focused; move focus (Tab or a click elsewhere) first".into(),
                });
            }
            self.secret_focus.store(false, Ordering::SeqCst);
        }
        // Every command of the host starts with a look at the windows that opened since the session's last one.
        let arrived = computer_settle::arrived_before(self, &name, cancel).await?;
        computer_targets::resolve(self, &mut command, cancel).await?;
        // The person's pause parks a request outside the lane (`command-queue.ts`), so the other sessions are not queued behind it.
        let control = &self.shared.user_control;
        if let Some(held) = control.park_before_lane_in_space(self, &command, space, cancel).await? {
            return Ok(held);
        }
        let kind = computer_lane::Kind::of(&command);
        let _lane = self.shared.lane.enter(kind, cancel).await?;
        // The person's hold on the desktop: a takeover refuses the command, a yield answers it, before anything is dispatched.
        if let Some(held) = control.admit_in_space(self, &command, space, cancel).await? {
            return Ok(held);
        }
        let issued = command.clone();
        // One physical pointer: another session's blanked cursor ends before this one's command on the lane (`requiresForegroundLane`,
        // `pointerHold.claim`).
        let hold = self.shared.pointer_hold.as_ref().filter(|_| kind != computer_lane::Kind::Background);
        if let Some(hold) = hold {
            hold.other_session(&self.config.session_id).await;
        }
        let result = match name.as_str() {
            "sequence" => self.act(command, space, cancel).await,
            "capture" => self.capture_in_space(command, asked_mode, space, cancel).await,
            "zoom" => self.zoom(command, space, cancel).await,
            "list_history" => Ok(vec![ToolPart::Text(self.history(&issued).await.to_string())]),
            "wait_for_user" => control.wait_for_user(self, &command, cancel).await,
            "fill_saved_login" => Err(unsupported("saved_login needs the desktop host's secret store")),
            "verify" => computer_verify::run(self, command, cancel).await,
            "diagnose" => self.diagnose(&command, cancel).await,
            _ => self.single(&name, command, space, cancel).await,
        };
        // However the command ended, its pointer is held for the grace (`pointerHold.arm`).
        if let Some(hold) = hold {
            hold.command_ended(&self.config.session_id);
        }
        // The person's input that interrupted the command yields its session, a takeover code hands the desktop back.
        let result = control.settle(self, &issued, result).await;
        // The arrivals report reads the window list for app names: it runs after the lane is given back, as TS reported after
        // runForegroundExclusive returned (`command-attempt.ts`).
        drop(_lane);
        // The fallback's note follows a result that is not an error.
        let mut parts = result?;
        computer_settle::report_arrived(self, &name, arrived, &mut parts, cancel).await?;
        computer_settle::watch_after(self, &name);
        if let Some(note) = note {
            parts.push(ToolPart::Text(note.into()));
        }
        Ok(parts)
    }

    /// `list kind="history"`: the session's most recent run records, newest last (`readComputerRunRecords`); a backend with no data
    /// directory keeps none.
    async fn history(&self, command: &Map<String, Value>) -> Value {
        let Some(files) = self.files.clone() else { return json!({ "history": [], "returned": 0 }) };
        let (session, limit) = (self.config.session_id.clone(), history_limit(command.get("limit")));
        super::computer_io::run(self.io, move || files.runs.history(&session, limit)).await.unwrap_or_else(|_| json!({ "history": [], "returned": 0 }))
    }

    /// The line a finished command leaves in the run history and the row it adds to the session's failure bundle
    /// (`appendComputerRunRecord`, `recordDiagnostic` of `command-attempt.ts`). Neither ever decides the command's outcome.
    fn record_parts(
        &self,
        command: &Map<String, Value>,
        started: Instant,
        outcome: &Result<Vec<ToolPart>, ComputerError>,
    ) -> (Map<String, Value>, &'static str) {
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        match outcome {
            Ok(parts) => {
                let reply = parts.iter().find_map(|part| if let ToolPart::Text(text) = part { Some(text.as_str()) } else { None }).unwrap_or_default();
                (run_record(command, elapsed_ms, Some(&RunReply { text: reply, capture_attempts: None })), "completed")
            }
            Err(error) => {
                let mut record = run_record(command, elapsed_ms, None);
                record.insert("ok".into(), json!(false));
                record.insert("error".into(), json!(log_error(&error_text(error))));
                if let Some(attempts) = locked(&self.failed_capture_attempts).take() {
                    let attempts = capture_attempts(Some(&attempts));
                    if !attempts.is_empty() {
                        record.insert("capture_attempts".into(), Value::Array(attempts));
                    }
                }
                (record, "execution")
            }
        }
    }

    #[cfg(test)]
    pub(super) fn keep_record(&self, command: &Map<String, Value>, started: Instant, outcome: &Result<Vec<ToolPart>, ComputerError>) {
        let Some(files) = &self.files else { return };
        let (record, stage) = self.record_parts(command, started, outcome);
        files.keep(&self.config.session_id, record, stage);
    }

    async fn keep_record_io(&self, command: &Map<String, Value>, started: Instant, outcome: &Result<Vec<ToolPart>, ComputerError>) {
        let Some(files) = self.files.clone() else { return };
        let (record, stage) = self.record_parts(command, started, outcome);
        let session = self.config.session_id.clone();
        let _ = super::computer_io::run(self.io, move || files.keep(&session, record, stage)).await;
    }

    /// `zoom`: a region of the latest frame, cut from the display the frame was taken of (read through the desktop) or from the
    /// window's own surface (the helper).
    pub(super) async fn zoom(&self, command: Map<String, Value>, space: CoordinateSpace, cancel: &CancellationToken) -> Result<Vec<ToolPart>, ComputerError> {
        let mut parts = if self.frames.display_of(text(&command, "frame_id")).is_some() {
            let desktop = self.desktop()?;
            let blobs = self.display_blobs()?;
            computer_zoom::zoom_display_in_space(desktop.as_ref(), blobs.as_ref(), &self.frames, Some(self), command.clone(), space, cancel).await?
        } else {
            computer_zoom::zoom(self, command.clone(), space, cancel).await?
        };
        self.keep_image(&command, &mut parts).await;
        Ok(parts)
    }

    /// The blob store the pixels of a display are read from.
    pub(in crate::desktop) fn display_blobs(&self) -> Result<&Arc<dyn ComputerBlobs>, ComputerError> {
        self.shared
            .blobs
            .as_ref()
            .ok_or_else(|| ComputerError::Unavailable { reason: "display pixels need the core's blob store, which is not attached".into() })
    }

    /// `image_output: "file"` (`persistCaptureImage`, `frameReply`): the frame's pixels move to a file the host names beside the
    /// run, and the reply says where. A frame that cannot be written stays in the reply.
    pub(in crate::desktop) async fn keep_image(&self, command: &Map<String, Value>, parts: &mut Vec<ToolPart>) {
        if text(command, "image_output") != "file" {
            return;
        }
        let Some(files) = &self.files else { return };
        let Some(at) = parts.iter().position(|part| matches!(part, ToolPart::Image { data: ImageData::Bytes(_), .. })) else { return };
        let Some(frame_id) = parts.iter().find_map(|part| if let ToolPart::Text(shown) = part { image_name_of(shown) } else { None }) else { return };
        let ToolPart::Image { mime, data: ImageData::Bytes(bytes), .. } = &mut parts[at] else { return };
        let (mime, size) = (mime.clone(), bytes.len());
        let result = {
            let frame = super::computer_io::FrameBytes::new(bytes);
            let pixels = frame.share();
            let (files, session, name, mime) = (files.clone(), self.config.session_id.clone(), frame_id.clone(), mime.clone());
            super::computer_io::run(self.io, move || files.images.write(&session, &name, pixels.as_slice(), &mime)).await
        };
        let Ok(Ok(path)) = result else { return };
        parts.remove(at);
        for part in parts.iter_mut() {
            let ToolPart::Text(shown) = part else { continue };
            if image_name_of(shown).as_deref() != Some(frame_id.as_str()) {
                continue;
            }
            *shown = match serde_json::from_str::<Value>(shown) {
                Ok(Value::Object(mut payload)) => {
                    payload.insert("image_file".into(), json!({ "path": path.to_string_lossy(), "bytes": size, "mime_type": mime }));
                    Value::Object(payload).to_string()
                }
                _ => format!("{shown}; frame written to {} ({size} bytes)", path.display()),
            };
            break;
        }
    }
}

/// The text a display's pixels are recognized with is the helper's (`ocr_image`), as the window captures' own is.
#[async_trait]
impl DisplayOcr for ProcessComputerBackend {
    async fn recognize(&self, image: &[u8], language: Option<&str>, limit: i64, cancel: &CancellationToken) -> Result<Map<String, Value>, ComputerError> {
        let mut command = computer_capture::read_command("ocr_image");
        command.insert("image_base64".into(), json!(base64::engine::general_purpose::STANDARD.encode(image)));
        command.insert("ocr_language".into(), json!(language));
        command.insert("max_ocr_words".into(), json!(limit));
        self.call_with(command, OCR_IMAGE_TIMEOUT, cancel).await
    }
}
