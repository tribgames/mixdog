//! The extension host (RL §11; D5, D-L2): a pool of Rust worker processes (`mixdogd ext-worker`) for the office tool,
//! pdf and image methods, behind the [`ExtPool`](mixdog_core_api::domain::ext::ExtPool) contract.
//!
//! - Each worker serves one call at a time over a framed stdio pipe ([`frame`]); a worker's
//!   chunks flow under a per-call byte window the consumer re-grants as it takes them.
//! - The dispatcher keeps a FIFO per thread, serves threads round-robin, caps one thread's calls
//!   in flight at ⌈W/2⌉ and answers `Overloaded` beyond a global pending cap.
//! - A worker that holds state for a thread (office sessions live in the worker's memory) pins
//!   the thread to itself until it exits.
//! - HTML layout shares one headless browser owned by the core ([`RenderBrowserConfig`]).
//! - A cancelled call leaves its worker's slot occupied until the worker answers or exits; an
//!   operator ends a stuck worker with `stop_worker`. Process exit is the only crash signal.

mod browser;
mod browser_input_order;
pub mod browser_validate;
mod containment;
mod document;
mod document_text;
mod domain_browser;
mod domain_visualize;
mod exits;
pub mod frame;
mod host_forward;
mod image_codec;
mod owner;
mod pool;
mod process;
mod schedule;
mod shared;
mod stream;
mod visualize_panes;

pub use browser::RenderBrowser;
pub use browser::RenderBrowserConfig;
pub use containment::Containment;
pub use document::DocumentService;
pub use document::PrivateCopy;
pub use document::RelayFiles;
pub use document_text::ExtDocumentText;
pub use document_text::PDF_INTAKE_TIMEOUT_MS;
pub use document_text::PDF_UNREADABLE_TEXT;
pub use domain_browser::BrowserService;
pub use domain_browser::{InputGateSlot, RelayInputGate};
pub use domain_visualize::VisualizeService;
pub use domain_visualize::required_tab_command;
pub use exits::ExtHostError;
pub use frame::CALL_WINDOW_BYTES;
pub use image_codec::ExtImageCodec;
pub use image_codec::ReadResize;
pub use image_codec::ReadResizeError;
pub use image_codec::RenditionVariant;
pub use image_codec::StillRendition;
pub use pool::CANCEL_GRACE;
pub use pool::DEFAULT_PENDING_CAP;
pub use pool::ExtHostConfig;
pub use pool::ExtHostPool;
pub use pool::GraceWait;
pub use pool::worker_count;
pub use visualize_panes::{AssetAsk, FitAsk, PageAsk, PaneFiles, PanePages, PaneScope, PaneShown, TabPane, VisualizePanes, VisualizePush};
