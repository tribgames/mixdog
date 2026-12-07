//! Local provider: the serialized inference queue with idle unload, per-model context settings,
//! shared model installations and the `localProvider/` service.

#![cfg_attr(test, allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup"))]

pub mod assets;
pub mod catalog;
pub mod change;
pub mod context;
#[cfg(test)]
mod extract_tests;
pub mod gguf;
pub mod hardware;
pub mod hugging_face;
pub mod installations;
pub mod installed_models;
pub mod model_state;
pub mod provider;
pub mod registered_models;
pub mod request_queue;
#[cfg(test)]
mod runtime_update_tests;
pub mod server_process;
pub mod service;
pub mod setup_actions;

pub use assets::{RuntimeAssetSpec, RuntimeReleaseCandidate, RuntimeUpdateError, RuntimeUpdateErrorCode};
pub use installations::Installations;
pub use provider::{LocalProvider, Parts, ProviderError};
pub use request_queue::{IdleSwitchGuard, RequestQueue, Unload};
pub use service::{LocalProviderService, LocalProviderSettings};
pub use setup_actions::LocalModelSetupActions;
