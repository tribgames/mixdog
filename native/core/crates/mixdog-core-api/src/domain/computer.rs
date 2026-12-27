//! The one computer-use backend (DS §11, SPEC §4.8): serves the `computer`
//! tool and remote screen control from a paired phone, and is the frame
//! source for screen share. The secure desktop (UAC, lock screen) is part of
//! the same backend.

use async_trait::async_trait;
use mixdog_protocol::JsonValue;
use tokio_util::sync::CancellationToken;

use super::media::MediaFrameSource;
use super::tool::ToolPart;

/// `computer` tool actions (`tool-schemas.json`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ComputerAction {
    List,
    Diagnose,
    Capture,
    Verify,
    WaitForUser,
    Act,
    Window,
    Menu,
    Clipboard,
    Launch,
    SavedLogin,
}

impl ComputerAction {
    pub const ALL: [ComputerAction; 11] = [
        Self::List,
        Self::Diagnose,
        Self::Capture,
        Self::Verify,
        Self::WaitForUser,
        Self::Act,
        Self::Window,
        Self::Menu,
        Self::Clipboard,
        Self::Launch,
        Self::SavedLogin,
    ];

    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Diagnose => "diagnose",
            Self::Capture => "capture",
            Self::Verify => "verify",
            Self::WaitForUser => "wait_for_user",
            Self::Act => "act",
            Self::Window => "window",
            Self::Menu => "menu",
            Self::Clipboard => "clipboard",
            Self::Launch => "launch",
            Self::SavedLogin => "saved_login",
        }
    }

    pub fn from_wire(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.wire_name() == name)
    }
}

/// Coordinate space a model uses for `computer` pointer coordinates (`x`, `y`, `to_x`, `to_y`,
/// `waypoints`) and zoom regions against a captured frame.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum CoordinateSpace {
    /// Pixels of the captured frame image (`0..width-1`, `0..height-1`). Default for every model
    /// that does not declare another convention.
    #[default]
    FramePixels,
    /// Normalized 0..999 grid (Google/Gemini convention: `pixel = coord / 1000 * size`).
    Normalized1000,
}

impl CoordinateSpace {
    /// Coordinate convention decided from the resolved model identity, never from the wire
    /// transport: Google Gemini family ids (`gemini-*` and Devin's `model_google_gemini_*`, with
    /// or without a leading path prefix such as `models/`, `google/`, or
    /// `publishers/google/models/`) use the normalized 0..999 grid. Where the model identity is
    /// opaque (an alias, `"auto"`, `"default"`, or an unresolved router id), the space stays
    /// [`Self::FramePixels`].
    pub fn for_model(model: &str) -> Self {
        let tail = model.trim().rsplit('/').next().unwrap_or_default();
        let bytes = tail.as_bytes();
        let is_gemini = (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"gemini-"))
            || (bytes.len() >= 20 && bytes[..20].eq_ignore_ascii_case(b"model_google_gemini_"));
        if is_gemini { Self::Normalized1000 } else { Self::FramePixels }
    }

    /// Wire label emitted in structured capture replies (`coordinate_space`).
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::FramePixels => "frame",
            Self::Normalized1000 => "normalized_1000",
        }
    }

    /// Coordinate-convention clause appended to capture and zoom frame descriptions.
    pub const fn description_clause(self) -> &'static str {
        match self {
            Self::FramePixels => "coordinates are pixels in this frame",
            Self::Normalized1000 => {
                "coordinates are normalized 0..999 in this frame (0,0 top-left to 999,999 bottom-right; zoom region [x0,y0,x1,y1] has exclusive far edges up to 1000)"
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ComputerRequest {
    pub action: ComputerAction,
    /// The tool's `input` object, schema-validated.
    pub input: JsonValue,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ComputerError {
    /// Backend or permission missing on this OS/session.
    Unavailable {
        reason: String,
    },
    InvalidInput {
        reason: String,
    },
    /// PC access not approved.
    Denied,
    Cancelled,
    Failed {
        code: String,
        message: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

/// Remote-control input in display pixels of the shared screen.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ScreenInput {
    Move { x: i32, y: i32 },
    Button { button: PointerButton, down: bool, at: Option<(i32, i32)> },
    Wheel { x: i32, y: i32, dx: i32, dy: i32 },
    Key { vk: u32, scan: u32, extended: bool, down: bool },
    Text(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputOutcome {
    Applied,
    /// The input desktop changed (secure desktop up, session switch).
    Rejected,
}

/// Where injected input lands now.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DesktopIdentity {
    pub session: u32,
    /// Input desktop object name, lower-cased.
    pub desktop: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DisplayId(pub u32);

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DisplayInfo {
    pub id: DisplayId,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Scale factor in percent (100 = 1.0).
    pub scale_percent: u32,
}

/// Published as section `computer` for the overlay.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ComputerStatus {
    pub active: bool,
    pub observe_only: bool,
    pub controller: Option<String>,
}

#[async_trait]
pub trait ComputerBackend: Send + Sync {
    /// One `computer` tool action; runs on the backend's session thread.
    async fn run(&self, request: ComputerRequest, cancel: CancellationToken) -> Result<Vec<ToolPart>, ComputerError>;
    /// One `computer` tool action using `space` as the calling model's pointer coordinate convention.
    async fn run_in_space(&self, request: ComputerRequest, space: CoordinateSpace, cancel: CancellationToken) -> Result<Vec<ToolPart>, ComputerError> {
        let _ = space;
        self.run(request, cancel).await
    }
    /// Phone remote-control input, injected in-process.
    fn inject(&self, input: ScreenInput) -> Result<InputOutcome, ComputerError>;
    /// Releases every key and button this backend holds down; returns the count.
    fn release_input(&self) -> Result<u32, ComputerError>;
    /// `None` while the input desktop is unreadable.
    fn input_desktop(&self) -> Option<DesktopIdentity>;
    fn displays(&self) -> Result<Vec<DisplayInfo>, ComputerError>;
    fn screen_source(&self, display: DisplayId) -> Result<Box<dyn MediaFrameSource>, ComputerError>;
    fn status(&self) -> ComputerStatus;
}

/// The computer helpers of the process, one per calling session: Node keeps the helper's state
/// (held input, element refs, window claims) per `session_id` of each request
/// (`computer-bridge/client.mjs:311`; the host reads `request.session_id || 'default'`,
/// `worker-pool.ts:70`).
#[async_trait]
pub trait ComputerSessions: Send + Sync {
    /// The backend of `session` for a call, decided from what is true now (where the helper is, the setting): the call consumes its own
    /// decision, never one an earlier listing left. A set with nothing to decide answers [`Self::backend`].
    async fn backend_now(&self, session: &str) -> std::sync::Arc<dyn ComputerBackend> {
        self.backend(session)
    }

    /// The backend of `session`'s state; an empty id is Node's `"default"` session. Two ids never
    /// share state.
    fn backend(&self, session: &str) -> std::sync::Arc<dyn ComputerBackend>;

    /// Whether a call can be served now: Computer Use is switched on and a helper (or the desktop's host) exists. Read live on
    /// every ask; a set that has no such condition serves always.
    fn available(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::ComputerAction;
    use super::CoordinateSpace;

    #[test]
    fn every_action_is_read_back_from_its_wire_name() {
        for action in ComputerAction::ALL {
            assert_eq!(ComputerAction::from_wire(action.wire_name()), Some(action));
        }
    }

    #[test]
    fn coordinate_space_declares_gemini_models_and_leaves_others_as_frame_pixels() {
        for gemini in [
            "gemini-4-neon",
            "gemini-2.5-pro",
            "models/gemini-3.1-pro",
            "google/gemini-3-pro",
            "GEMINI-2.5-FLASH",
            "MODEL_GOOGLE_GEMINI_2_5_PRO",
            "model_google_gemini_2_5_flash",
            "devin/model_google_gemini_3_pro",
        ] {
            assert_eq!(CoordinateSpace::for_model(gemini), CoordinateSpace::Normalized1000, "{gemini}");
        }
        for other in ["", "auto", "default", "my-alias", "claude-sonnet-4-6", "gpt-5.4", "publishers/anthropic/models/claude-opus-4-6", "my-gemini-clone"] {
            assert_eq!(CoordinateSpace::for_model(other), CoordinateSpace::FramePixels, "{other}");
        }
        assert_eq!(CoordinateSpace::FramePixels.wire_name(), "frame");
        assert_eq!(CoordinateSpace::Normalized1000.wire_name(), "normalized_1000");
        assert_eq!(CoordinateSpace::FramePixels.description_clause(), "coordinates are pixels in this frame");
        assert!(CoordinateSpace::Normalized1000.description_clause().contains("normalized 0..999"));
        assert!(CoordinateSpace::Normalized1000.description_clause().contains("exclusive far edges up to 1000"));
    }
}
