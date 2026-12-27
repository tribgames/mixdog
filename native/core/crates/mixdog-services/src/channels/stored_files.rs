//! The files of a schedule or webhook, answered by reference to a client that asks for it: the entry keeps its kind, name
//! and type, gains its `size`, and `data` holds `{"$blobRef", "as"}` in place of the bytes. The client reads them with
//! `blob/read`, and sends the reference back in a save, where it is expanded into the same `data`.

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_rt::{DurabilityIo, InLane, InteractiveIo, LaneTokens};
use mixdog_store::blobs::{BlobStore, digest_of};
use serde_json::{Value, json};

use crate::lane::in_lane;

/// Whether the call asks for its files by reference (`options.attachments`).
pub(super) fn asked(params: &Value) -> bool {
    params["options"]["attachments"] == "reference"
}

struct StoredFile {
    /// Where its entry is in the view.
    pointer: String,
    reference: Value,
    size: usize,
    /// The bytes, when the blob store does not hold them yet.
    unstored: Option<Vec<u8>>,
}

pub struct StoredFiles {
    store: BlobStore,
    interactive: InteractiveIo,
    durability: DurabilityIo,
}

impl StoredFiles {
    /// `store` is the data dir's blob store, the one `blob/read` and a save's references read.
    pub fn new(store: BlobStore, tokens: &LaneTokens) -> Self {
        Self { store, interactive: tokens.interactive_io, durability: tokens.durability_io }
    }

    /// `view` (the setup, or one saved row) with each file by reference. A file the store cannot take keeps its bytes: the
    /// answer of a save that succeeded must not become an error.
    pub async fn by_reference(&self, view: Value) -> Value {
        let view = Arc::new(view);
        let files = self.stored(view.clone()).await.unwrap_or_else(|error| {
            tracing::warn!("mixdog channels: files not answered by reference: {error}");
            Vec::new()
        });
        let mut view = Arc::unwrap_or_clone(view);
        for file in files {
            if let Some(entry) = view.pointer_mut(&file.pointer) {
                entry["size"] = file.size.into();
                entry["data"] = file.reference;
            }
        }
        view
    }

    /// The files of `view` the blob store holds, those it did not hold yet written to it.
    async fn stored(&self, view: Arc<Value>) -> std::io::Result<Vec<StoredFile>> {
        let store = self.store.clone();
        let files = in_lane(self.interactive, move |lane| files_of(&store, lane, &view)).await?;
        if files.iter().all(|file| file.unstored.is_none()) {
            return Ok(files);
        }
        let store = self.store.clone();
        in_lane(self.durability, move |lane| {
            let held = |file: &StoredFile| {
                let Some(bytes) = &file.unstored else { return true };
                store.put(lane, bytes).inspect_err(|error| tracing::warn!("mixdog channels: a file was not stored: {error}")).is_ok()
            };
            files.into_iter().filter(held).collect()
        })
        .await
    }
}

fn files_of(store: &BlobStore, lane: &InLane<InteractiveIo>, view: &Value) -> Vec<StoredFile> {
    let mut files = Vec::new();
    for (row, value) in rows(view) {
        for (index, entry) in value["attachments"].as_array().into_iter().flatten().enumerate() {
            let Some(data) = entry["data"].as_str() else { continue };
            let (bytes, encoding) = bytes_of(entry["kind"] == "text", data);
            let digest = digest_of(&bytes);
            let held = matches!(store.len(lane, &digest), Ok(Some(len)) if len == bytes.len() as u64);
            files.push(StoredFile {
                pointer: format!("{row}/attachments/{index}"),
                reference: json!({ "$blobRef": digest.as_str(), "as": encoding }),
                size: bytes.len(),
                unstored: (!held).then_some(bytes),
            });
        }
    }
    files
}

/// The rows of `view` with the pointer to each: the view itself when it is a row, and those a setup lists.
fn rows(view: &Value) -> impl Iterator<Item = (String, &Value)> {
    let listed = ["schedules", "webhooks"]
        .into_iter()
        .flat_map(move |list| view[list].as_array().into_iter().flatten().enumerate().map(move |(index, row)| (format!("/{list}/{index}"), row)));
    std::iter::once((String::new(), view)).chain(listed)
}

/// The file's bytes and the encoding that makes exactly `data` of them again: data that is not canonical base64 goes as the
/// text it is.
fn bytes_of(text: bool, data: &str) -> (Vec<u8>, &'static str) {
    if !text && let Ok(bytes) = STANDARD.decode(data) {
        return (bytes, "base64");
    }
    (data.as_bytes().to_vec(), "text")
}
