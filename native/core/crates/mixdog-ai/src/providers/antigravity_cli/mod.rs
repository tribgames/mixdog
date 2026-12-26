//! Native Antigravity CLI (`acp-antigravity`) provider built over `agy acp` stdio JSON-RPC,
//! zero-`nc` loopback MCP bridge, isolated per-account `--gemini-dir` OAuth staging,
//! stateful session host pool, `/usage` quota reading, and ephemeral `generate_image`/`search_web` sessions.

pub mod acp_wire;
pub mod adapter;
pub mod binary;
pub mod credentials;
pub mod ephemeral;
pub mod host;
pub mod mcp_bridge;
pub mod quota;
pub mod reconcile;
mod session_files;

pub use adapter::AntigravityCliAdapter;
pub use credentials::AntigravityCliLogin;
pub use credentials::PROVIDER_ID;
pub use session_files::KeptConversation;
pub use session_files::KeptRemoval;
pub use session_files::SessionFiles;
pub use session_files::StoredSession;
