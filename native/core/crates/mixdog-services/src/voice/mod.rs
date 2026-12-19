//! Voice: managed whisper.cpp + ffmpeg runtime, transcription pipeline, `voice/` service.

#![cfg_attr(test, allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup"))]

pub mod cleanup;
#[cfg(test)]
mod hint_tests;
pub mod installer;
pub mod language;
pub mod pipeline;
pub mod prompt;
pub mod runtime;
pub mod service;
pub mod setup;
pub mod setup_action;
pub mod single_flight;
pub mod wav;
#[cfg(test)]
mod whisper_children_tests;
pub mod whisper_owner;
pub mod whisper_server;
#[cfg(test)]
mod whisper_test_support;
#[cfg(test)]
#[path = r"C:\Users\tempe\.mixdog\data\scratch\s.723fffd6931bbe8d\voice-measure\rs\measure.rs"]
mod zz_measure_tmp;

pub use cleanup::clean_transcript;
pub use installer::{InstallerParts, ManagedVoiceInstaller, VariantEnv, detect_variant_env, release_held_locks};
pub use pipeline::{AudioTools, ServerContract, VoiceError, VoiceErrorCode, VoicePipeline, VoiceSettings, VoiceSettingsSource, WhisperEngine};
pub use prompt::{PromptContext, VocabularyFit, build_prompt_hint, fit_vocabulary};
pub use runtime::{RuntimeManifest, VoiceRuntime, resolve_voice_runtime, voice_runtime_info};
pub use service::{ProgressHints, SessionPromptSource, VoiceService};
pub use setup::{Missing, ProgressHint, ToggleResult, VoiceEnabledStore, VoiceInstaller, VoiceSetup, VoiceVocabularyStore};
pub use setup_action::voice_feature_status;
pub use whisper_server::{ProcessAudioTools, WhisperServer};
