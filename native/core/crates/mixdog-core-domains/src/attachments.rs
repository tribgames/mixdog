//! The host side of stored text attachments in a request (`attachmentTextForPart`,
//! attachments/store.mjs:457): the blob's bytes read from the store on the interactive lane, then
//! the model-facing text from [`attachment_text`].

use async_trait::async_trait;
use mixdog_agent::attachments::AttachmentText;
use mixdog_ai::service::model_proxy_inline::AttachmentReader;
use mixdog_ai::service::model_proxy_inline::ReadError;
use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_base::support::on_lane_wait;
use mixdog_protocol::message_class::user_text::attachment_text;
use tokio_util::sync::CancellationToken;

use crate::domains::ai_admin::model_proxy::StoreAttachments;

#[async_trait]
impl AttachmentText for StoreAttachments {
    async fn media_of(&self, part: &ContentPart, native_pdf: bool) -> Result<Option<ContentPart>, Box<ProviderError>> {
        self.media_part(part, native_pdf).await
    }

    async fn kept_path(&self, path: &str) -> Option<String> {
        let (store, named) = (self.store.clone(), path.to_owned());
        let kept = on_lane_wait(self.interactive, &CancellationToken::new(), move |lane| store.kept_copy(lane, &named)).await;
        kept.unwrap_or_else(|_| Some(path.to_owned()))
    }

    async fn text_of(&self, part: &ContentPart) -> Result<Option<String>, Box<ProviderError>> {
        let ContentPart::File { source: BinarySource::AttachmentRef(reference), mime_type, filename, text: Some(text) } = part else {
            return Ok(None);
        };
        match self.read(reference).await {
            Ok(bytes) => Ok(Some(attachment_text(&String::from_utf8_lossy(&bytes), text.kind.as_deref(), filename.as_deref()))),
            // A blob that is gone or corrupt will never be readable: it lowers to its stand-in
            // (`unavailableAttachmentText`, media-normalization.mjs:438). Anything else may pass.
            Err(ReadError::Permanent) => Ok(Some(unavailable(filename.as_deref(), mime_type))),
            Err(ReadError::Other(message)) => Err(unsent(message)),
        }
    }
}

fn unsent(message: String) -> Box<ProviderError> {
    let mut error = ProviderError::new(ErrorKind::Unknown, DeliveryState::NotSent);
    error.message = message;
    Box::new(error)
}

fn unavailable(filename: Option<&str>, mime_type: &str) -> String {
    unavailable_of(filename, mime_type, "text")
}

fn unavailable_of(filename: Option<&str>, mime_type: &str, kind: &str) -> String {
    let name = filename.and_then(|f| f.rsplit(['/', '\\']).next()).unwrap_or("");
    let label = [name, mime_type, kind].into_iter().find(|v| !v.is_empty()).unwrap_or(kind);
    format!("[attachment unavailable: {label}]")
}

impl StoreAttachments {
    /// `bytes` as base64, made on the lane: a file can be tens of megabytes.
    async fn base64(&self, bytes: Vec<u8>) -> Result<String, Box<ProviderError>> {
        use base64::Engine;
        on_lane_wait(self.interactive, &CancellationToken::new(), move |_| base64::engine::general_purpose::STANDARD.encode(bytes))
            .await
            .map_err(|error| unsent(error.to_string()))
    }

    /// `readAttachmentBase64` and the lowering of a part whose blob it cannot read
    /// (media-normalization.mjs `imageInfo`, `fileInfo`, `unavailableAttachmentText`).
    async fn media_part(&self, part: &ContentPart, native_pdf: bool) -> Result<Option<ContentPart>, Box<ProviderError>> {
        use mixdog_core_api::domain::provider::ImageSource;
        let ContentPart::File { source: BinarySource::AttachmentRef(reference), mime_type, filename, text: None } = part else {
            return Ok(None);
        };
        let label = mime_type.trim().to_lowercase();
        let image = label.starts_with("image/");
        let bytes = match self.read(reference).await {
            Ok(bytes) => bytes,
            Err(ReadError::Permanent) => {
                return Ok(Some(ContentPart::Text(unavailable_of(filename.as_deref(), mime_type, if image { "image" } else { "file" }), None)));
            }
            Err(ReadError::Other(message)) => return Err(unsent(message)),
        };
        if image {
            let data = self.base64(bytes).await?;
            return Ok(Some(ContentPart::Image(ImageSource::Base64 { data, mime_type: label, width: None, height: None })));
        }
        // The bytes decide a PDF before the label does (`bytesDecideMime`); a file without a type is a PDF.
        let pdf = bytes.starts_with(b"%PDF-");
        let mime = if pdf || label.is_empty() { "application/pdf".to_owned() } else { label };
        if mime == "application/pdf" && !native_pdf {
            return Ok(None);
        }
        let data = self.base64(bytes).await?;
        Ok(Some(ContentPart::File { source: BinarySource::Base64(data), mime_type: mime, filename: filename.clone(), text: None }))
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::TextAttachment;

    use super::*;

    async fn stored(text: &str) -> (tempfile::TempDir, StoreAttachments, String) {
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let store = mixdog_store::blobs::BlobStore::new(dir.path());
        let put = text.as_bytes().to_vec();
        let writer = store.clone();
        let digest = mixdog_core_base::support::on_lane(tokens.durability_io, &CancellationToken::new(), move |lane| {
            writer.put(lane, &put).map(|digest| digest.as_str().to_owned())
        })
        .await
        .unwrap()
        .unwrap();
        let hex = digest.strip_prefix("sha256:").unwrap().to_owned();
        (dir, StoreAttachments { store, interactive: tokens.interactive_io }, hex)
    }

    fn part(reference: String, kind: Option<&str>, filename: Option<&str>) -> ContentPart {
        ContentPart::File {
            source: BinarySource::AttachmentRef(reference),
            mime_type: String::new(),
            filename: filename.map(str::to_owned),
            text: Some(TextAttachment { kind: kind.map(str::to_owned) }),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stored_media_reads_as_the_bytes_every_provider_is_sent() {
        use base64::Engine;
        use mixdog_core_api::domain::provider::ImageSource;
        let b64 = |t: &str| base64::engine::general_purpose::STANDARD.encode(t);
        let file = |reference: String, mime: &str, name: &str| ContentPart::File {
            source: BinarySource::AttachmentRef(reference),
            mime_type: mime.to_owned(),
            filename: Some(name.to_owned()),
            text: None,
        };
        let (_dir, store, png) = stored("png-bytes").await;
        let image = store.media_of(&file(png.clone(), "IMAGE/PNG", "a.png"), true).await.unwrap();
        assert_eq!(image, Some(ContentPart::Image(ImageSource::Base64 { data: b64("png-bytes"), mime_type: "image/png".into(), width: None, height: None })));
        let (_dir, store, pdf) = stored("%PDF-1.4 x").await;
        let mislabelled = store.media_of(&file(pdf.clone(), "application/octet-stream", "a.pdf"), true).await.unwrap();
        assert_eq!(
            mislabelled,
            Some(ContentPart::File {
                source: BinarySource::Base64(b64("%PDF-1.4 x")),
                mime_type: "application/pdf".into(),
                filename: Some("a.pdf".into()),
                text: None
            })
        );
        assert_eq!(store.media_of(&file(pdf, "application/pdf", "a.pdf"), false).await.unwrap(), None, "a PDF for a text provider is left to its text step");
        let gone = store.media_of(&file("0".repeat(64), "image/png", "C:\\d\\gone.png"), true).await.unwrap();
        assert_eq!(gone, Some(ContentPart::Text("[attachment unavailable: gone.png]".into(), None)));
        assert!(store.media_of(&file("bad".into(), "image/png", "x"), true).await.is_err(), "a transient failure is an error");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stored_media_is_encoded_on_the_lane() {
        let (_dir, store, clip) = stored("a clip").await;
        let file = ContentPart::File { source: BinarySource::AttachmentRef(clip), mime_type: "video/mp4".into(), filename: None, text: None };
        // Job 0 is the read, job 1 the encoding.
        let _refused = mixdog_rt::testing::refuse_nth_job_on_this_thread(1);
        assert!(store.media_of(&file, true).await.is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_gone_blob_reads_as_its_stand_in_and_other_parts_are_left_alone() {
        let (_dir, store, _) = stored("x").await;
        let gone = store.text_of(&part("0".repeat(64), Some("file"), Some("C:\\docs\\notes.md"))).await.unwrap();
        assert_eq!(gone.as_deref(), Some("[attachment unavailable: notes.md]"));
        let not_text =
            ContentPart::File { source: BinarySource::AttachmentRef("0".repeat(64)), mime_type: "application/pdf".into(), filename: None, text: None };
        assert_eq!(store.text_of(&not_text).await.unwrap(), None);
        assert!(store.text_of(&part("not-a-digest".into(), None, None)).await.is_err());
    }

    /// A file sent by its path is read from the store's copy: one cleaned up since is made again, byte for byte, before the
    /// request names it, one whose bytes are gone too is said to be unavailable, and a copy that is there is left alone.
    #[tokio::test(flavor = "current_thread")]
    async fn a_copy_that_was_removed_is_there_again_before_the_model_is_told_its_path() {
        use mixdog_core_api::domain::provider::{Content, Message, Role};
        let (_dir, store, hex) = stored("a long log").await;
        let copy = |reference: &str| store.store.copies_dir().join(reference).join("server.log");
        let named = |path: &std::path::Path| {
            let meta = serde_json::json!({ "type": "file", "attachmentRef": "x", "filename": "server.log" });
            ContentPart::Text(format!("[kept\nPath: {}\nread it]", path.display()), meta.as_object().cloned())
        };
        let note = |path: &std::path::Path| {
            let meta =
                serde_json::json!({ "kind": "files", "files": [{ "name": "server.log", "path": path }, { "name": "mine.txt", "path": "/home/me/mine.txt" }] });
            ContentPart::Text(format!("[Attached files on this PC:\n- {}\n- /home/me/mine.txt\n]", path.display()), meta.as_object().cloned())
        };
        let sent = async |parts: Vec<ContentPart>| {
            let messages = vec![Message::new(Role::User, Content::Parts(parts))];
            mixdog_agent::attachments::resolve_text_attachments(messages, &store).await.unwrap().remove(0).content
        };
        let (kept, gone) = (copy(&hex), copy(&"0".repeat(64)));
        assert_eq!(sent(vec![named(&kept), note(&kept)]).await, Content::Parts(vec![named(&kept), note(&kept)]), "the same words");
        assert_eq!(std::fs::read(&kept).unwrap(), b"a long log");
        std::fs::write(&kept, b"worked on").unwrap();
        sent(vec![named(&kept)]).await;
        assert_eq!(std::fs::read(&kept).unwrap(), b"worked on");
        let elsewhere = std::path::Path::new("/old/prompt-attachments/files").join(&hex).join("server.log");
        assert_eq!(sent(vec![named(&elsewhere)]).await, sent(vec![named(&kept)]).await, "a moved data folder");
        let store_files = [kept.clone(), store.store.path(&mixdog_store::blobs::digest_of_reference(&hex).unwrap())];
        let beside = kept.parent().unwrap().join("..").join("..").join("origins");
        let (blobs, owned) = (store.store.clone(), [&store_files[..], &[beside, "/etc/passwd".into()]].concat());
        let own = on_lane_wait(store.interactive, &CancellationToken::new(), move |lane| {
            owned.iter().map(|path| blobs.own_file(lane, &path.to_string_lossy()).is_some()).collect::<Vec<_>>()
        })
        .await;
        assert_eq!(own.unwrap(), [true, true, false, false], "only the store's own files are linked for an agent");
        let Content::Parts(parts) = sent(vec![named(&gone), note(&gone)]).await else { panic!("parts") };
        let text = |part: &ContentPart| match part {
            ContentPart::Text(text, _) => text.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(text(&parts[0]), "[attachment unavailable: server.log]");
        assert_eq!(text(&parts[1]), "[Attached files on this PC:\n- [attachment unavailable: server.log]\n- /home/me/mine.txt\n]");
    }
}
