//! Tool-result image compaction. An inline image of a tool result rides every later request, so it is validated and
//! re-encoded once, as the result enters the transcript. Decoding, resizing and JPEG encoding are the codec's (Node's is
//! `sharp`): [`ImageCodec`] is that seam, and the bytes a result carries are only as equal to Node's as the codec's encoder.

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_imaging::full::mark_full;
use mixdog_imaging::policy;
use mixdog_imaging::policy::Profile;
use mixdog_imaging::policy::base64_len;
use mixdog_imaging::policy::normalize_fmt;
use mixdog_imaging::policy::outgrows_every_model;
use mixdog_imaging::tool_jpeg::TOOL_IMAGE_SOURCE_FORMATS;
use mixdog_imaging::tool_jpeg::TOOL_IMAGE_TARGET_BASE64_SIZE;
use mixdog_imaging::tool_jpeg::run_tool_jpeg_ladder_async;

use super::pressure::node_base64;
use crate::offload::ImageCompactor;
use crate::offload::ImageIntake;
use crate::offload::ImageOutcome;

/// Why the codec gave no answer for an image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// The decoder rejected these bytes (`InvalidImageDataError` whose cause is not the machine's).
    Invalid,
    /// No decoder, or the machine failed (`isEnvironmentError`): the image is not judged and stays.
    /// The text is the host's error when the extension host itself could not answer; `None` is the
    /// decoder's own absence or machine failure, which Node reports with nothing more.
    Environment(Option<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageSize {
    pub width: u32,
    pub height: u32,
}

pub struct Encoded {
    pub bytes: Vec<u8>,
    pub size: ImageSize,
}

/// `sharp`'s part of the pipeline.
#[async_trait]
pub trait ImageCodec: Send + Sync {
    /// `decodedImageMeta`: the dimensions after one full pixel decode (a zero is "unknown").
    async fn probe(&self, bytes: &[u8]) -> Result<ImageSize, CodecError>;

    /// `sharp(bytes).resize(width, height, { fit: 'inside', withoutEnlargement: !allow_enlargement })
    /// .flatten({ background: '#ffffff' }).jpeg({ quality })`, with the size it came out at.
    async fn jpeg(&self, bytes: &[u8], width: u32, height: u32, allow_enlargement: bool, quality: u8) -> Result<Encoded, CodecError>;

    /// Whether `resizeImageBuffer(bytes, format)` takes the image (`Ok`) or the decoder rejects it.
    async fn validate(&self, bytes: &[u8], format: &str) -> Result<(), CodecError>;

    /// An attachment's thumbnail: a JPEG fit inside `side` pixels at `quality`, decoded only within the bounds of image
    /// import (`mixdog_imaging::encode_attachment_thumbnail`). `Ok(None)` is a picture its headers declare beyond them,
    /// refused before any of it was decoded. A codec that cannot bound its decode has none to give.
    async fn thumbnail(&self, _bytes: &[u8], _side: u32, _quality: u8) -> Result<Option<Encoded>, CodecError> {
        Err(CodecError::Environment(None))
    }
}

/// `targetDimensions(width, height, 'anthropic')`: the box the model sees the image in and whether
/// a sub-patch image may be scaled up to the floor.
pub fn target_dimensions(original_width: u32, original_height: u32) -> (u32, u32, bool) {
    let target = mixdog_imaging::policy::target_dimensions(original_width, original_height, Profile::Anthropic);
    (target.width, target.height, target.allow_enlargement)
}

/// `supersedingImageMetadataText(dims)` for an image whose display size differs from its original.
pub fn superseding_metadata_text(original: ImageSize, display: ImageSize) -> String {
    mixdog_ai::providers::anthropic::images::superseding_metadata_text((original.width, original.height), (display.width, display.height))
}

/// The base64 bytes a capture kept at its model's own size may take: it has up to three times the pixels of the others, and small
/// text needs the higher quality.
const FULL_TARGET_BASE64_SIZE: usize = 4 * TOOL_IMAGE_TARGET_BASE64_SIZE;

pub struct ToolImageCompactor {
    codec: Arc<dyn ImageCodec>,
    intake: Option<Arc<dyn ImageIntake>>,
}

impl ToolImageCompactor {
    pub fn new(codec: Arc<dyn ImageCodec>) -> Self {
        Self { codec, intake: None }
    }

    /// The attachment store the result's images are imported into.
    pub fn with_intake(mut self, intake: Arc<dyn ImageIntake>) -> Self {
        self.intake = Some(intake);
        self
    }

    /// `compactToolResultImage`: `None` when the image is within budget, no re-encodable still,
    /// undecodable, or would not shrink.
    async fn reencode(&self, base64: &str, mime: &str) -> Option<ImageOutcome> {
        if mixdog_js::utf16_len(base64) <= TOOL_IMAGE_TARGET_BASE64_SIZE {
            return None;
        }
        let format = normalize_fmt(mime.split('/').nth(1));
        if !TOOL_IMAGE_SOURCE_FORMATS.contains(&format.as_str()) {
            return None;
        }
        self.shrink(&node_base64(base64), mixdog_js::utf16_len(base64)).await
    }

    /// The picture in the box every model takes, as a JPEG of the first quality that fits the target; `None` when it would not be
    /// shorter than the `len` characters it has.
    async fn shrink(&self, bytes: &[u8], len: usize) -> Option<ImageOutcome> {
        let original = self.codec.probe(bytes).await.ok()?;
        if original.width == 0 || original.height == 0 {
            return None;
        }
        let encoded = self.jpeg(bytes, target_dimensions(original.width, original.height), TOOL_IMAGE_TARGET_BASE64_SIZE).await?;
        let data = STANDARD.encode(&encoded.bytes);
        if data.len() >= len {
            return None;
        }
        let note = (original != encoded.size).then(|| superseding_metadata_text(original, encoded.size));
        Some(ImageOutcome::Compacted { data, mime: "image/jpeg".to_owned(), note })
    }

    async fn jpeg(&self, bytes: &[u8], (width, height, allow_enlargement): (u32, u32, bool), target: usize) -> Option<Encoded> {
        let ladder = run_tool_jpeg_ladder_async(
            |quality| self.codec.jpeg(bytes, width, height, allow_enlargement, quality),
            |next| base64_len(next.bytes.len()) <= target,
        );
        Some(ladder.await.ok()?.0)
    }

    /// The picture as large as `largest` allows, marked so that every send keeps it so. `None` for one every model takes as it
    /// is, or that cannot be read: it is kept as any other.
    async fn full(&self, bytes: &[u8], largest: Profile) -> Option<ImageOutcome> {
        if !largest.is_full() {
            return None;
        }
        let original = self.codec.probe(bytes).await.ok()?;
        if !outgrows_every_model(original.width, original.height) {
            return None;
        }
        let target = policy::target_dimensions(original.width, original.height, largest);
        let fits = (target.width, target.height) == (original.width, original.height) && base64_len(bytes.len()) <= FULL_TARGET_BASE64_SIZE;
        let (marked, size) = match fits.then(|| mark_full(bytes.to_vec())).flatten() {
            Some(marked) => (marked, original),
            None => {
                let encoded = self.jpeg(bytes, (target.width, target.height, false), FULL_TARGET_BASE64_SIZE).await?;
                if base64_len(encoded.bytes.len()) > policy::API_IMAGE_MAX_BASE64_SIZE as usize - 32 {
                    return None;
                }
                (mark_full(encoded.bytes)?, encoded.size)
            }
        };
        let mime = if marked.starts_with(b"\x89PNG") { "image/png" } else { "image/jpeg" };
        let note = (original != size).then(|| superseding_metadata_text(original, size));
        Some(ImageOutcome::Compacted { data: STANDARD.encode(marked), mime: mime.to_owned(), note })
    }

    /// A capture its maker left in the blob store, made what is sent of it; `None` for one that is sent as it is. A JPEG was made
    /// small by the browser already, so only one longer than any other capture may be is made again.
    async fn capture(&self, bytes: &[u8], largest: Profile) -> Option<ImageOutcome> {
        let full = self.full(bytes, largest).await;
        let most = if bytes.starts_with(&[0xff, 0xd8]) { FULL_TARGET_BASE64_SIZE } else { TOOL_IMAGE_TARGET_BASE64_SIZE };
        let len = base64_len(bytes.len());
        if full.is_some() || len <= most { full } else { self.shrink(bytes, len).await }
    }

    /// A re-encoded picture in the attachment store; it stays inline when the store cannot take it.
    async fn stored(&self, data: String, mime: String, note: Option<String>) -> ImageOutcome {
        let reference = match &self.intake {
            Some(intake) => intake.store(&data, "").await,
            None => None,
        };
        match reference {
            Some(reference) => ImageOutcome::Stored { reference, mime, note },
            None => ImageOutcome::Compacted { data, mime, note },
        }
    }
}

#[async_trait]
impl ImageCompactor for ToolImageCompactor {
    async fn import_blob(&self, reference: &str, largest: Option<Profile>) -> ImageOutcome {
        let Some(intake) = &self.intake else { return ImageOutcome::Keep };
        if let Some(largest) = largest
            && let Some(bytes) = intake.read_blob(reference).await
            && let Some(ImageOutcome::Compacted { data, mime, note }) = self.capture(&bytes, largest).await
        {
            return self.stored(data, mime, note).await;
        }
        match intake.store_blob(reference, "").await {
            Some((reference, mime)) => ImageOutcome::Stored { reference, mime, note: None },
            None => ImageOutcome::Keep,
        }
    }

    /// The image, re-encoded when it is large, enters the attachment store; the store's verdict (a refusal included) is
    /// what a send reads. An image is never replaced by text here; with no store, or one that cannot take it now, it stays.
    async fn compact(&self, data: &str, mime: &str, largest: Option<Profile>) -> ImageOutcome {
        let full = match largest {
            Some(largest) => self.full(&node_base64(data), largest).await,
            None => None,
        };
        let outcome = match full {
            Some(full) => Some(full),
            None => self.reencode(data, mime).await,
        };
        if let Some(ImageOutcome::Compacted { data, mime, note }) = outcome {
            return self.stored(data, mime, note).await;
        }
        match self.stored(data.to_owned(), mime.to_owned(), None).await {
            ImageOutcome::Compacted { .. } => ImageOutcome::Keep,
            stored => stored,
        }
    }
}
