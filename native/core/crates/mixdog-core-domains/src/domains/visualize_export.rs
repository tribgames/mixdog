//! The `export` source of `transfer/authorizeRead`: a PNG or PDF of a visualize pane, rendered by
//! the desktop host into a temp file and handed to the asking device as its download.
//!
//! Node: `visualizeExport` (`apps/desktop/src/main/remote-visualize.ts:315-338`) validates the
//! tab command (`requiredVisualizeTabCommand`, format `png`/`pdf` only), asks the host to render
//! it (`hostRequest('visualizeExport')`, main's `exportForDevice`), then `registerExport`
//! (`file-downloads.ts:913-931`) accepts only a file inside a `mixdog-visualize-export-*` folder,
//! names it `sanitizedFileName(basename)` and types it by the format. The download grant owns
//! the rendered file until redemption, then the device's scoped transfer owns it.

#[allow(clippy::disallowed_types, reason = "the open file a transfer source hands over")]
use std::fs::File;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneTokens;
use mixdog_workspace::error::Reason;
use mixdog_workspace::error::WsError;
use mixdog_workspace::error::WsResult;
use mixdog_workspace::transfer::SourceFile;
use mixdog_workspace::transfer::TransferSource;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::blob::lane_failure;
use super::blob::sanitized_file_name;
use mixdog_core_base::support::on_lane;

/// What the host rendered: the export file's path.
pub struct RenderedExport {
    pub path: PathBuf,
}

/// The desktop host's render of a validated export command (main's `exportForDevice`): drawn
/// into a fresh `mixdog-visualize-export-*` temp folder without the save dialog.
#[async_trait]
pub trait ExportRenderer: Send + Sync {
    async fn render(&self, command: &Map<String, Value>, cancel: &CancellationToken) -> WsResult<RenderedExport>;
}

pub struct ExportSource {
    renderer: Arc<dyn ExportRenderer>,
    interactive: InteractiveIo,
}

impl ExportSource {
    pub fn new(renderer: Arc<dyn ExportRenderer>, tokens: &LaneTokens) -> Arc<Self> {
        Arc::new(Self { renderer, interactive: tokens.interactive_io })
    }
}

/// `EXPORT_FOLDER`: `/^mixdog-visualize-export-[A-Za-z0-9]+$/`.
fn export_folder(name: &str) -> bool {
    name.strip_prefix("mixdog-visualize-export-").is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// `missing`: an absent file reads as gone; anything else stays the I/O error it was.
fn missing(error: std::io::Error) -> WsError {
    match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => WsError::new(Reason::NotFound, "The file no longer exists."),
        _ => error.into(),
    }
}

/// `registerExport` and `openRegularFile` on the rendered file: its canonical path, inside an
/// export folder, a regular file, opened.
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "runs on the interactive-io lane job (lane proof argument)")]
fn open_export(_lane: &InLane<InteractiveIo>, path: &Path) -> WsResult<(File, PathBuf)> {
    let canonical = std::fs::canonicalize(path).map_err(missing)?;
    let folder = canonical.parent().and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or_default();
    if !export_folder(folder) {
        return Err(WsError::new(Reason::NotAFile, "Only a visualize export can be offered this way."));
    }
    if !std::fs::metadata(&canonical).map_err(missing)?.is_file() {
        return Err(WsError::new(Reason::NotAFile, "Only files on this PC can be downloaded."));
    }
    let file = File::open(&canonical).map_err(missing)?;
    Ok((file, canonical))
}

#[async_trait]
impl TransferSource for ExportSource {
    fn kind(&self) -> &'static str {
        "export"
    }

    /// `source` is `{kind: "export", input: {sessionId, tabId, format, pane?}}`.
    async fn open(&self, source: &Value, cancel: &CancellationToken) -> WsResult<SourceFile> {
        let mut command = source.get("input").and_then(Value::as_object).cloned().unwrap_or_default();
        command.insert("action".into(), json!("export"));
        let valid = mixdog_exthost::required_tab_command(&Value::Object(command)).map_err(WsError::invalid)?;
        let format = valid.get("format").and_then(Value::as_str).unwrap_or_default();
        if format == "project" {
            return Err(WsError::invalid("export format is invalid."));
        }
        let rendered = self.renderer.render(&valid, cancel).await?;
        if rendered.path.as_os_str().is_empty() {
            return Err(WsError::new(Reason::Io, "The export did not produce a file."));
        }
        let path = rendered.path;
        let (file, canonical) = on_lane(self.interactive, cancel, move |lane| open_export(lane, &path)).await.map_err(lane_failure)??;
        let base = canonical.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mime_type = if format == "png" { "image/png" } else { "application/pdf" };
        // `dropExport`: the export's own temp folder goes when the transfer ends.
        let folder = canonical.parent().map(Path::to_path_buf);
        Ok(SourceFile { file, name: sanitized_file_name(&base), mime_type: mime_type.into(), cleanup: folder })
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup")]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct Renderer {
        folder: PathBuf,
        name: &'static str,
        seen: Mutex<Vec<Map<String, Value>>>,
    }

    #[async_trait]
    impl ExportRenderer for Renderer {
        async fn render(&self, command: &Map<String, Value>, _: &CancellationToken) -> WsResult<RenderedExport> {
            self.seen.lock().unwrap().push(command.clone());
            std::fs::create_dir_all(&self.folder)?;
            let path = self.folder.join(self.name);
            std::fs::write(&path, b"PNG")?;
            Ok(RenderedExport { path })
        }
    }

    fn source(input: Value) -> Value {
        json!({ "kind": "export", "input": input })
    }

    /// `registerExport`: a file outside an export folder is never offered.
    #[tokio::test]
    async fn only_a_file_in_an_export_folder_is_offered() {
        let tmp = tempfile::tempdir().unwrap();
        let renderer = Arc::new(Renderer { folder: tmp.path().join("elsewhere"), name: "x.png", seen: Mutex::default() });
        let export = ExportSource::new(renderer, &mixdog_rt::testing::tokens());
        let refused = export.open(&source(json!({ "sessionId": "sess_1", "tabId": "t1", "format": "png" })), &CancellationToken::new()).await;
        let error = refused.err().expect("refused");
        assert_eq!(error.reason, Reason::NotAFile);
    }
}
