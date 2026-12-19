//! The managed voice runtime on disk: whisper.cpp (with its server), the model weight and
//! ffmpeg. Resolution is read-only; installing is the [`super::VoiceInstaller`]'s job.
//!
//! Layout under the data dir: `voice-runtime/active-version` names `whisper-<version>-<variant>`;
//! `voice/models/<filename>`; `ffmpeg-runtime/active-version` names `ffmpeg-<version>`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use mixdog_js::JsRegex;
use serde::Serialize;
use serde_json::Value;

pub const SERVER_NAME: &str = if cfg!(windows) { "whisper-server.exe" } else { "whisper-server" };
pub const INSTALLED_MANIFEST_FILE: &str = "manifest.json";

/// The parts of the bundled `voice-runtime-manifest.json` that resolution needs, for this host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeManifest {
    pub version: String,
    /// `(variant id, executable relative to the version dir)`.
    pub variants: Vec<(String, String)>,
    /// The selected model (`selectVoiceModelId()`, the key of `models`): what the runtime reports as `modelId`.
    pub model_key: String,
    /// The `id` of the manifest's model entry.
    pub model_id: String,
    pub model_filename: String,
    pub model_size: u64,
    pub ffmpeg_executable: Option<String>,
    /// The manifest's `vad` entry: the Silero weight the server cuts non-speech with.
    pub vad: Option<VadPin>,
}

/// The pinned Silero VAD weight: a file under `voice/models` the server may load only when it matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VadPin {
    pub filename: String,
    pub size: u64,
    pub sha256: String,
}

impl VadPin {
    /// A plain file name with its size and digest, or nothing: a pin that cannot be checked is never loaded.
    pub(crate) fn from_json(entry: &Value) -> Option<Self> {
        let filename = entry.get("filename")?.as_str()?;
        let plain = !filename.is_empty() && filename != "." && filename != ".." && !filename.contains(['/', '\\', ':']);
        let sha256 = entry.get("sha256")?.as_str()?;
        let size = entry.get("size")?.as_u64()?;
        (plain && sha256.len() == 64 && size > 0).then(|| Self { filename: filename.to_owned(), size, sha256: sha256.to_ascii_lowercase() })
    }
}

impl RuntimeManifest {
    /// `platform_key` is `<os>-<arch>` in the manifest's vocabulary (`win32-x64`, `linux-x64`).
    pub fn from_json(manifest: &Value, platform_key: &str, model: &str) -> Option<Self> {
        let model_entry = manifest.pointer(&format!("/models/{model}")).or_else(|| manifest.get("model"))?;
        let variants = manifest
            .pointer(&format!("/platforms/{platform_key}/variants"))
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(|v| Some((v.get("id")?.as_str()?.to_owned(), v.get("executable")?.as_str()?.to_owned()))).collect())
            .unwrap_or_default();
        Some(Self {
            version: manifest.get("version")?.as_str()?.to_owned(),
            variants,
            model_key: model.to_owned(),
            model_id: model_entry.get("id")?.as_str()?.to_owned(),
            model_filename: model_entry.get("filename")?.as_str()?.to_owned(),
            model_size: model_entry.get("size").and_then(Value::as_u64).unwrap_or(0),
            ffmpeg_executable: manifest.pointer(&format!("/ffmpeg/platforms/{platform_key}/executable")).and_then(Value::as_str).map(str::to_owned),
            vad: manifest.get("vad").and_then(VadPin::from_json),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceRuntime {
    pub installed: bool,
    /// Installed from an older manifest version: usable now, upgradeable by the install path.
    pub stale: bool,
    pub binary: bool,
    pub model: bool,
    pub ffmpeg: bool,
    pub whisper_cmd: Option<PathBuf>,
    pub server_cmd: Option<PathBuf>,
    /// Backend/variant identifier read from the installed runtime's manifest (e.g. `"vulkan"`, `"metal"`, `"cpu"`).
    pub backend: Option<String>,
    pub model_path: Option<PathBuf>,
    pub model_id: String,
    pub model_name: String,
    pub ffmpeg_path: Option<PathBuf>,
    /// The Silero VAD weight, when installed; optional: without it takes are decoded whole.
    pub vad_model_path: Option<PathBuf>,
}

impl VoiceRuntime {
    /// Nothing installed: what a runtime that could not be read resolves to.
    pub fn absent(manifest: &RuntimeManifest) -> Self {
        Self {
            installed: false,
            stale: false,
            binary: false,
            model: false,
            ffmpeg: false,
            whisper_cmd: None,
            server_cmd: None,
            backend: None,
            model_path: None,
            model_id: manifest.model_key.clone(),
            model_name: String::new(),
            ffmpeg_path: None,
            vad_model_path: None,
        }
    }
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "runs as a durability-lane job")]
pub(super) fn has_data(path: &Path) -> bool {
    use std::io::Read;
    // `fileHasData`: false when the file is absent or its first 4096 bytes hold nothing but NUL
    // and whitespace; a file that exists but cannot be read right now still counts as present.
    let mut head = [0u8; 4096];
    match std::fs::File::open(path).and_then(|mut file| file.read(&mut head)) {
        Ok(read) => !head[..read].iter().all(|byte| matches!(byte, 0 | b' ' | b'\t' | b'\n' | b'\r')),
        Err(error) => !matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory),
    }
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn file_len(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file).map(|m| m.len())
}

/// Whether the file's sha256 is `expected` (lowercase hex); an unreadable file is not.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub(super) fn digest_matches(path: &Path, expected: &str) -> bool {
    use sha2::{Digest, Sha256};
    std::fs::read(path).is_ok_and(|bytes| Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect::<String>() == expected)
}
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn active_name(root: &Path) -> Option<String> {
    let name = std::fs::read_to_string(root.join("active-version")).ok()?;
    let name = mixdog_js::js_trim(&name);
    (!name.is_empty()).then(|| name.to_owned())
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn read_installed_manifest(dir: &Path) -> Option<(Option<String>, Option<String>)> {
    let raw = std::fs::read(dir.join(INSTALLED_MANIFEST_FILE)).ok()?;
    let json: Value = serde_json::from_slice(&raw).ok()?;
    let non_empty = |key: &str| json.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let backend = non_empty("backend").or_else(|| non_empty("variant")).or_else(|| non_empty("id"));
    let executable = non_empty("executable");
    Some((backend, executable))
}

pub fn resolve_voice_runtime(data_dir: &Path, manifest: &RuntimeManifest) -> VoiceRuntime {
    let whisper_root = data_dir.join("voice-runtime");
    let active = active_name(&whisper_root);
    let prefix = format!("whisper-{}-", manifest.version);
    let stale = active.as_deref().is_some_and(|name| !manifest.variants.iter().any(|(id, _)| name.strip_prefix(&prefix) == Some(id.as_str())));
    // The variant is read from the installed runtime's manifest (falling back to matching the
    // bundled manifest's variants for pre-manifest installs): a runtime an app update left behind
    // keeps transcribing until the install path replaces it.
    let resolved_whisper = active.as_deref().and_then(|name| {
        if name.contains(['/', '\\']) || name == "." || name == ".." {
            return None;
        }
        let active_dir = whisper_root.join(name);
        let (manifest_backend, manifest_executable) = read_installed_manifest(&active_dir).unwrap_or((None, None));
        let bundled_match = name.strip_prefix("whisper-").and_then(|installed| {
            // One directory name: a version may carry a hyphen (`1.10.2-mixdog.1`), never a path separator.
            let one_name = |version: &str| !version.is_empty() && !version.contains(['/', '\\']);
            let version_of = |id: &str| installed.strip_suffix(id)?.strip_suffix('-');
            manifest.variants.iter().find(|(id, _)| version_of(id).is_some_and(one_name))
        });
        let executable = manifest_executable.or_else(|| bundled_match.map(|(_, exe)| exe.clone()))?;
        let backend = manifest_backend.or_else(|| bundled_match.map(|(id, _)| id.clone()));
        let path = active_dir.join(executable);
        has_data(&path).then_some((path, backend))
    });
    let (whisper_cmd, backend) = match resolved_whisper {
        Some((path, backend)) => (Some(path), backend),
        None => (None, None),
    };
    let models = data_dir.join("voice").join("models");
    let model_path = Some(models.join(&manifest.model_filename)).filter(|path| has_data(path));
    let vad_model_path =
        manifest.vad.as_ref().map(|pin| (models.join(&pin.filename), pin.size)).filter(|(path, size)| file_len(path) == Some(*size)).map(|(path, _)| path);
    let ffmpeg_root = data_dir.join("ffmpeg-runtime");
    let ffmpeg_path = active_name(&ffmpeg_root).and_then(|name| {
        let path = ffmpeg_root.join(name).join(manifest.ffmpeg_executable.as_deref()?);
        has_data(&path).then_some(path)
    });
    let server_cmd = whisper_cmd.as_ref().and_then(|cmd| cmd.parent().map(|dir| dir.join(SERVER_NAME))).filter(|path| has_data(path));
    VoiceRuntime {
        installed: whisper_cmd.is_some() && server_cmd.is_some() && model_path.is_some() && ffmpeg_path.is_some(),
        stale,
        binary: whisper_cmd.is_some(),
        model: model_path.is_some(),
        ffmpeg: ffmpeg_path.is_some(),
        model_name: model_path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        whisper_cmd,
        server_cmd,
        backend,
        model_path,
        model_id: manifest.model_key.clone(),
        ffmpeg_path,
        vad_model_path,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceRuntimeInfo {
    pub engine: &'static str,
    pub runtime_version: String,
    pub acceleration: String,
    pub model: String,
    pub model_bytes: u64,
    pub ffmpeg_version: String,
}

/// Describes the resolved files, not the latest manifest: an older installed runtime may still
/// be in use after an app update.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub fn voice_runtime_info(runtime: &VoiceRuntime, manifest: &RuntimeManifest) -> VoiceRuntimeInfo {
    static WHISPER: OnceLock<JsRegex> = OnceLock::new();
    static FFMPEG: OnceLock<JsRegex> = OnceLock::new();
    let whisper = WHISPER.get_or_init(|| JsRegex::new_static(r"[\\/]whisper-([^-\\/]+)-([^\\/]+)[\\/]", ""));
    let ffmpeg = FFMPEG.get_or_init(|| JsRegex::new_static(r"[\\/]ffmpeg-runtime[\\/]ffmpeg-([^\\/]+)[\\/]", ""));
    let cmd = runtime.whisper_cmd.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let ffmpeg_path = runtime.ffmpeg_path.as_deref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let model_bytes = match &runtime.model_path {
        Some(path) => std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        None => manifest.model_size,
    };
    VoiceRuntimeInfo {
        engine: "whisper.cpp",
        runtime_version: whisper.captures(&cmd).and_then(|c| c.get(1).map(str::to_owned)).unwrap_or_default(),
        acceleration: runtime.backend.clone().unwrap_or_else(|| whisper.captures(&cmd).and_then(|c| c.get(2).map(str::to_owned)).unwrap_or_default()),
        model: if runtime.model_name.is_empty() { manifest.model_id.clone() } else { runtime.model_name.clone() },
        model_bytes,
        ffmpeg_version: ffmpeg.captures(&ffmpeg_path).and_then(|c| c.get(1).map(str::to_owned)).unwrap_or_default(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn manifest() -> RuntimeManifest {
        RuntimeManifest {
            version: "1.10.1".into(),
            variants: vec![("vulkan".into(), "Release/whisper-cli".into())],
            model_key: "standard".into(),
            model_id: "large-v3-turbo-q8_0".into(),
            model_filename: "ggml.bin".into(),
            model_size: 9,
            ffmpeg_executable: Some("ffmpeg".into()),
            vad: Some(silero_pin("vad.bin")),
        }
    }

    /// What the tests' VAD weight file holds.
    pub(crate) const SILERO: &[u8] = b"silero";

    /// A pin that [`SILERO`] written as `filename` matches.
    pub(crate) fn silero_pin(filename: &str) -> VadPin {
        use sha2::{Digest, Sha256};
        VadPin { filename: filename.into(), size: SILERO.len() as u64, sha256: Sha256::digest(SILERO).iter().map(|b| format!("{b:02x}")).collect() }
    }

    fn put(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// Node reports the selected model (`selectVoiceModelId()`), not the id of the manifest entry
    /// it names; the entry id is only the name shown while no weight file is installed.
    #[test]
    fn the_runtime_reports_the_selected_model_key() {
        let manifest = RuntimeManifest::from_json(
            &serde_json::json!({ "version": "1.10.1", "models": { "standard": { "id": "large-v3-turbo-q8_0", "filename": "ggml.bin", "size": 9 } } }),
            "win32-x64",
            "standard",
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let runtime = resolve_voice_runtime(dir.path(), &manifest);
        assert_eq!(runtime.model_id, "standard");
        assert_eq!(VoiceRuntime::absent(&manifest).model_id, "standard");
        assert_eq!(voice_runtime_info(&runtime, &manifest).model, "large-v3-turbo-q8_0");
    }

    #[test]
    fn empty_data_dir_reports_nothing_installed() {
        let dir = tempfile::tempdir().unwrap();
        let rt = resolve_voice_runtime(dir.path(), &manifest());
        assert!(!rt.installed && !rt.binary && !rt.model && !rt.ffmpeg && !rt.stale);
    }

    #[test]
    fn full_layout_is_installed_and_described() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        put(&d.join("voice-runtime/active-version"), b"whisper-1.10.1-vulkan\n");
        put(&d.join("voice-runtime/whisper-1.10.1-vulkan/Release/whisper-cli"), b"x");
        put(&d.join("voice-runtime/whisper-1.10.1-vulkan/Release").join(SERVER_NAME), b"x");
        put(&d.join("voice/models/ggml.bin"), b"123456");
        put(&d.join("ffmpeg-runtime/active-version"), b"ffmpeg-6.1.1-mixdog.1");
        put(&d.join("ffmpeg-runtime/ffmpeg-6.1.1-mixdog.1/ffmpeg"), b"x");
        let rt = resolve_voice_runtime(d, &manifest());
        assert!(rt.installed && !rt.stale);
        let info = voice_runtime_info(&rt, &manifest());
        assert_eq!(info.runtime_version, "1.10.1");
        assert_eq!(info.acceleration, "vulkan");
        assert_eq!(info.model, "ggml.bin");
        assert_eq!(info.model_bytes, 6);
        assert_eq!(info.ffmpeg_version, "6.1.1-mixdog.1");
    }

    /// Defect caught: the Silero VAD weight was not found under `voice/models`, a runtime without it read as not
    /// installed, a truncated file was offered to the server, or a pin naming a path was accepted.
    #[test]
    fn the_vad_weight_is_optional_and_resolved_beside_the_model_at_its_pinned_size() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        put(&d.join("voice-runtime/active-version"), b"whisper-1.10.1-vulkan\n");
        put(&d.join("voice-runtime/whisper-1.10.1-vulkan/Release/whisper-cli"), b"x");
        put(&d.join("voice-runtime/whisper-1.10.1-vulkan/Release").join(SERVER_NAME), b"x");
        put(&d.join("voice/models/ggml.bin"), b"123456");
        put(&d.join("ffmpeg-runtime/active-version"), b"ffmpeg-6.1.1-mixdog.1");
        put(&d.join("ffmpeg-runtime/ffmpeg-6.1.1-mixdog.1/ffmpeg"), b"x");
        let rt = resolve_voice_runtime(d, &manifest());
        assert!(rt.installed && rt.vad_model_path.is_none());
        put(&d.join("voice/models/vad.bin"), b"sil");
        assert_eq!(resolve_voice_runtime(d, &manifest()).vad_model_path, None, "a truncated weight is not offered");
        put(&d.join("voice/models/vad.bin"), SILERO);
        assert_eq!(resolve_voice_runtime(d, &manifest()).vad_model_path, Some(d.join("voice/models/vad.bin")));
        assert!(digest_matches(&d.join("voice/models/vad.bin"), &silero_pin("vad.bin").sha256));
        assert!(!digest_matches(&d.join("voice/models/ggml.bin"), &silero_pin("vad.bin").sha256));

        let pin = |filename: &str| {
            let manifest = serde_json::json!({"version": "1", "model": {"id": "m", "filename": "m.bin"},
                "vad": {"filename": filename, "size": 6, "sha256": "a".repeat(64)}});
            RuntimeManifest::from_json(&manifest, "win32-x64", "standard").unwrap().vad.map(|pin| pin.filename)
        };
        assert_eq!(pin("ggml-silero-v5.1.2.bin").as_deref(), Some("ggml-silero-v5.1.2.bin"));
        for bad in ["../escape.bin", "sub/vad.bin", "..", "", "C:vad.bin"] {
            assert_eq!(pin(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_runtime_older_than_the_manifest_stays_installed_and_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        put(&d.join("voice-runtime/active-version"), b"whisper-1.9.0-vulkan");
        put(&d.join("voice-runtime/whisper-1.9.0-vulkan/Release/whisper-cli"), b"x");
        put(&d.join("voice-runtime/whisper-1.9.0-vulkan/Release").join(SERVER_NAME), b"x");
        put(&d.join("voice/models/ggml.bin"), b"123456");
        put(&d.join("ffmpeg-runtime/active-version"), b"ffmpeg-6.1.1-mixdog.1");
        put(&d.join("ffmpeg-runtime/ffmpeg-6.1.1-mixdog.1/ffmpeg"), b"x");
        let rt = resolve_voice_runtime(d, &manifest());
        assert!(rt.installed && rt.stale, "{rt:?}");
        assert_eq!(voice_runtime_info(&rt, &manifest()).runtime_version, "1.9.0");
    }

    #[test]
    fn older_version_is_stale_but_a_zero_byte_file_is_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        put(&d.join("voice-runtime/active-version"), b"whisper-1.9.0-vulkan");
        put(&d.join("voice/models/ggml.bin"), b"");
        let rt = resolve_voice_runtime(d, &manifest());
        assert!(rt.stale && !rt.binary && !rt.model);
    }

    /// Defect caught: Vulkan flag was inferred from the directory name `whisper-*-vulkan` instead of the installed runtime's manifest.
    #[test]
    fn resolve_voice_runtime_reads_backend_from_installed_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        // Directory name does not mention vulkan, but its manifest.json declares backend "vulkan".
        put(&d.join("voice-runtime/active-version"), b"whisper-1.10.2-custom");
        put(&d.join("voice-runtime/whisper-1.10.2-custom/manifest.json"), br#"{"version":"1.10.2","backend":"vulkan","executable":"Release/whisper-cli"}"#);
        put(&d.join("voice-runtime/whisper-1.10.2-custom/Release/whisper-cli"), b"x");
        put(&d.join("voice-runtime/whisper-1.10.2-custom/Release").join(SERVER_NAME), b"x");
        put(&d.join("voice/models/ggml.bin"), b"123456");
        put(&d.join("ffmpeg-runtime/active-version"), b"ffmpeg-6.1.1-mixdog.1");
        put(&d.join("ffmpeg-runtime/ffmpeg-6.1.1-mixdog.1/ffmpeg"), b"x");
        let rt = resolve_voice_runtime(d, &manifest());
        assert!(rt.installed);
        assert_eq!(rt.backend.as_deref(), Some("vulkan"));
        assert_eq!(voice_runtime_info(&rt, &manifest()).acceleration, "vulkan");

        // Directory name ends in `-vulkan`, but its manifest.json declares backend "cpu": manifest wins.
        put(&d.join("voice-runtime/active-version"), b"whisper-1.10.1-vulkan");
        put(&d.join("voice-runtime/whisper-1.10.1-vulkan/manifest.json"), br#"{"version":"1.10.1","backend":"cpu","executable":"Release/whisper-cli"}"#);
        put(&d.join("voice-runtime/whisper-1.10.1-vulkan/Release/whisper-cli"), b"x");
        put(&d.join("voice-runtime/whisper-1.10.1-vulkan/Release").join(SERVER_NAME), b"x");
        let rt_cpu = resolve_voice_runtime(d, &manifest());
        assert!(rt_cpu.installed);
        assert_eq!(rt_cpu.backend.as_deref(), Some("cpu"));
        assert_eq!(voice_runtime_info(&rt_cpu, &manifest()).acceleration, "cpu");
    }
}
