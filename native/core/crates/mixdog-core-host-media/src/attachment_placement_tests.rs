//! What each attached file is to the model: its content while small, else the path of its stored copy, for every kind and
//! wherever it came from.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_ai::service::model_proxy_inline::{AttachmentReader, ReadError};
use mixdog_core_api::domain::ext::{DocumentText, ExtError, LegacyPackage, PdfCounts, PdfIntake};
use mixdog_protocol::ThreadId;
use mixdog_store::blobs::{BlobStore, digest_of, hex};
use serde_json::{Value, json};

use super::attachment_placement::{AttachmentPlacement, ReadAccess};
use super::attachment_store::{StoreFacts, StoreFiles, stored_bytes};

/// A PDF states its pages after its signature; an Office file's text is its bytes, a legacy one's also once converted.
struct Docs;

#[async_trait]
impl DocumentText for Docs {
    async fn office_text(&self, _: &ThreadId, _: &str, data: &str) -> Result<Option<String>, ExtError> {
        let text = String::from_utf8(STANDARD.decode(data).expect("base64")).expect("text");
        Ok((text != "PK drawing").then_some(text))
    }
    async fn legacy_office(&self, _: &ThreadId, filename: &str, kind: &str, data: &str) -> Result<LegacyPackage, ExtError> {
        if data == STANDARD.encode("damaged") {
            return Err(ExtError::Failed { code: "conversion_failed".into(), message: "damaged".into() });
        }
        let stem = filename.split('.').next().expect("a stem");
        Ok(LegacyPackage { data_base64: data.to_owned(), filename: format!("{stem}.{kind}") })
    }
    async fn pdf_text(&self, _: &ThreadId, _: &str) -> Result<String, ExtError> {
        unreachable!("no PDF is lowered here")
    }
    async fn pdf_counts(&self, _: &ThreadId, data: &str) -> Result<PdfIntake, ExtError> {
        let text = String::from_utf8(STANDARD.decode(data).expect("base64")).expect("text");
        let page_count = text.trim_start_matches("%PDF-").parse().expect("pages");
        Ok(PdfIntake::Counts(PdfCounts { page_count, text_pages: page_count, text_chars: 9 }))
    }
}

struct Stored(BlobStore, mixdog_rt::InteractiveIo);

#[async_trait]
impl AttachmentReader for Stored {
    async fn read(&self, reference: &str) -> Result<Vec<u8>, ReadError> {
        stored_bytes(&self.0, self.1, reference).await.ok_or(ReadError::Permanent)
    }
}

/// Whether the session's `read` opens the store's files.
struct Reads(bool);

#[async_trait]
impl ReadAccess for Reads {
    async fn may_read(&self, _: &ThreadId, _: &str) -> Option<bool> {
        Some(self.0)
    }
}

struct World {
    dir: tempfile::TempDir,
    placement: AttachmentPlacement,
}

fn world() -> World {
    world_where(true)
}

fn world_where(reads: bool) -> World {
    let dir = tempfile::tempdir().expect("data dir");
    let (blobs, tokens) = (BlobStore::new(dir.path()), mixdog_rt::testing::tokens());
    let placement = AttachmentPlacement {
        files: Arc::new(StoreFiles::new(blobs.clone(), dir.path(), &tokens)),
        facts: Arc::new(StoreFacts::new(blobs.clone(), &tokens).with_documents(Arc::new(Docs))),
        docs: Arc::new(Docs),
        reader: Arc::new(Stored(blobs, tokens.interactive_io)),
        access: Arc::new(Reads(reads)),
        interactive: tokens.interactive_io,
        data_dir: dir.path().to_owned(),
    };
    World { dir, placement }
}

impl World {
    /// A stored part of `bytes`, as the intake names it.
    async fn part(&self, kind: &str, name: &str, mime: &str, bytes: &[u8]) -> Value {
        let stored = self.placement.files.store_inline(&STANDARD.encode(bytes), "", "").await.expect("stored");
        let mut part = json!({ "type": kind, "attachmentRef": stored.reference, "mimeType": mime, "filename": name, "sizeBytes": bytes.len() });
        if kind == "text" {
            part["textKind"] = json!("file");
        }
        part
    }

    /// A stored part of `bytes` picked at a file of its name on this PC.
    async fn picked(&self, kind: &str, name: &str, mime: &str, bytes: &[u8]) -> (Value, String) {
        self.picked_at(self.part(kind, name, mime, bytes).await, bytes)
    }

    /// `part` said to be picked at a file of its name on this PC, which holds `on_disk`.
    fn picked_at(&self, mut part: Value, on_disk: &[u8]) -> (Value, String) {
        let path = self.dir.path().join("picked").join(part["filename"].as_str().expect("a name"));
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("made");
        std::fs::write(&path, on_disk).expect("written");
        let path = path.to_string_lossy().into_owned();
        part["sourcePath"] = json!(path);
        (part, path)
    }

    async fn placed(&self, parts: Vec<Value>) -> Vec<Value> {
        match self.placement.place(&ThreadId::from("t"), Value::Array(parts)).await {
            Value::Array(parts) => parts,
            other => panic!("{other}"),
        }
    }
}

fn large_text() -> String {
    "a line of a long log\n".repeat(6_000)
}

/// The path a kept file's text names, which must be there to be read.
fn kept_path(part: &Value) -> String {
    let reference = part["reference"].as_str().unwrap_or_else(|| panic!("by its path: {part}"));
    let path = reference.lines().find_map(|line| line.strip_prefix("Path: ")).expect("a path").to_owned();
    assert!(Path::new(&path).is_file(), "{path}");
    path
}

fn note_of(paths: &[&str]) -> String {
    let lines: String = paths.iter().map(|path| format!("- {path}\n")).collect();
    format!("[Attached files on this PC:\n{lines}]")
}

const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

#[tokio::test]
async fn a_large_file_of_every_kind_goes_by_its_stored_copy_and_names_where_it_was_picked() {
    let w = world();
    let large = large_text();
    for (kind, name, mime, bytes, says) in [
        ("file", "book.pdf", "application/pdf", b"%PDF-11".as_slice(), "11 pages"),
        ("text", "server.log", "text/plain", large.as_bytes(), "6001 lines"),
        ("file", "data.csv", "text/csv", large.as_bytes(), "offset and limit"),
        ("file", "plan.docx", DOCX, large.as_bytes(), "office tool"),
        ("file", "form.hwp", "application/x-hwp", large.as_bytes(), "office tool"),
        ("file", "backup.zip", "application/zip", b"PK\x03\x04".as_slice(), "application/zip"),
    ] {
        let (part, origin) = w.picked(kind, name, mime, bytes).await;
        let placed = w.placed(vec![part.clone()]).await;
        let copy = kept_path(&placed[0]);
        assert!(copy != origin && copy.ends_with(name), "{copy}");
        assert_eq!(std::fs::read(&copy).expect("a copy"), bytes, "{name}: what was attached");
        let reference = placed[0]["reference"].as_str().expect("a reference");
        assert!(reference.contains(says) && reference.contains(&origin), "{reference}");
        assert_eq!(placed.len(), 1, "one place tells the paths: {placed:?}");
        let mut sent = placed[0].clone();
        sent.as_object_mut().unwrap().shift_remove("reference");
        assert_eq!(sent, part, "the file itself is still the message's");
    }
}

#[tokio::test]
async fn a_small_file_stays_inline_and_the_model_is_told_where_it_is() {
    let w = world();
    for (kind, name, mime, bytes) in [
        ("file", "short.pdf", "application/pdf", b"%PDF-10".as_slice()),
        ("text", "notes.md", "text/markdown", b"notes"),
        ("file", "plan.docx", DOCX, b"PK short"),
        ("file", "old.doc", "application/msword", b"legacy"),
        ("image", "shot.png", "image/png", b"png"),
        ("file", "talk.mp3", "audio/mpeg", b"ID3"),
    ] {
        let (part, path) = w.picked(kind, name, mime, bytes).await;
        let placed = w.placed(vec![part.clone()]).await;
        assert_eq!(placed[0], part, "{name} is inline as before");
        assert_eq!(placed[1]["text"], json!(note_of(&[&path])));
        assert_eq!(placed[1]["attachmentReference"]["kind"], "files", "the transcript does not show the note");
        assert_eq!(w.placed(placed.clone()).await, placed, "a prompt placed again is the same prompt");
        let unpicked = w.part(kind, name, mime, bytes).await;
        assert_eq!(w.placed(vec![unpicked.clone()]).await, [unpicked], "{name} with no path to tell is sent as before");
    }
}

/// A phone's file and a pasted text are read from the stored copy, on this PC.
#[tokio::test]
async fn a_large_file_from_elsewhere_is_read_from_its_stored_copy() {
    let w = world();
    let large = large_text();
    let from_phone = w.part("file", "server.log", "text/plain", large.as_bytes()).await;
    let copy = kept_path(&w.placed(vec![from_phone]).await[0]);
    assert!(copy.ends_with("server.log"), "{copy}");
    assert_eq!(std::fs::read(&copy).expect("a copy"), large.as_bytes());
    let mut pasted = w.part("text", "", "text/plain", large.as_bytes()).await;
    pasted["textKind"] = json!("paste");
    let placed = w.placed(vec![pasted]).await;
    assert!(placed[0]["reference"].as_str().unwrap().contains("Text the user pasted here"), "{}", placed[0]);
    kept_path(&placed[0]);
    let drawing = w.part("file", "art.pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation", b"PK drawing").await;
    let placed = w.placed(vec![drawing]).await;
    assert!(placed[1]["text"].as_str().unwrap().contains("art.pptx"), "a file with no text says where it is: {placed:?}");
}

/// A path is the file's only when what is there is what was attached.
#[tokio::test]
async fn a_path_that_holds_something_else_is_never_told() {
    let w = world();
    let large = large_text();
    for bytes in [large.as_bytes(), b"notes"] {
        let part = w.part("text", "server.log", "text/plain", bytes).await;
        let unpicked = w.placed(vec![part.clone()]).await;
        let (unrelated, path) = w.picked_at(part.clone(), b"another file of this PC");
        assert_eq!(w.placed(vec![unrelated]).await, unpicked, "{path}");
        for elsewhere in ["/storage/emulated/0/server.log", "server.log", "//host/share/server.log"] {
            let mut part = part.clone();
            part["sourcePath"] = json!(elsewhere);
            assert_eq!(w.placed(vec![part]).await, unpicked, "{elsewhere}");
        }
    }
}

/// The user goes on working on the file, or removes it, between the send and a resend.
#[tokio::test]
async fn a_file_changed_after_it_was_sent_is_still_what_was_attached() {
    let w = world();
    let large = large_text();
    for (bytes, what) in [(large.as_bytes(), "a large text"), (b"notes".as_slice(), "a small one")] {
        let (part, path) = w.picked("text", "server.log", "text/plain", bytes).await;
        let placed = w.placed(vec![part]).await;
        std::fs::write(&path, b"other words").expect("changed");
        assert_eq!(w.placed(placed.clone()).await, placed, "{what}");
        std::fs::remove_file(&path).expect("removed");
        assert_eq!(w.placed(placed.clone()).await, placed, "{what}");
        if placed[0].get("reference").is_some() {
            assert_eq!(std::fs::read(kept_path(&placed[0])).expect("a copy"), bytes);
        }
    }
}

/// The composer sends a UTF-16 text decoded, and a large picture made smaller beside the digest of the one it read.
#[tokio::test]
async fn a_file_the_composer_did_not_send_byte_for_byte_still_names_its_place() {
    let w = world();
    let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain("notes \u{ac00}".encode_utf16().flat_map(u16::to_le_bytes)).collect();
    let (text, path) = w.picked_at(w.part("text", "notes.txt", "text/plain", "notes \u{ac00}".as_bytes()).await, &utf16);
    let placed = w.placed(vec![text]).await;
    assert_eq!(placed[1]["text"], json!(note_of(&[&path])));
    let (mut picture, path) = w.picked_at(w.part("image", "shot.png", "image/png", b"smaller").await, b"as picked");
    picture["originalRef"] = json!(hex(&digest_of(b"as picked")));
    let placed = w.placed(vec![picture]).await;
    assert_eq!((placed[0].get("originalRef"), &placed[1]["text"]), (None, &json!(note_of(&[&path]))));
}

/// A session whose `read` does not open the stored copy is sent the content.
#[tokio::test]
async fn a_large_file_a_session_may_not_read_stays_inline() {
    let w = world_where(false);
    let large = large_text();
    for (kind, name, mime, bytes) in [
        ("file", "book.pdf", "application/pdf", b"%PDF-11".as_slice()),
        ("text", "server.log", "text/plain", large.as_bytes()),
        ("file", "plan.docx", DOCX, large.as_bytes()),
        ("file", "old.doc", "application/msword", large.as_bytes()),
    ] {
        let part = w.part(kind, name, mime, bytes).await;
        assert_eq!(w.placed(vec![part.clone()]).await, [part], "{name}");
        let (part, path) = w.picked(kind, name, mime, bytes).await;
        let placed = w.placed(vec![part.clone()]).await;
        assert_eq!((&placed[0], &placed[1]["text"]), (&part, &json!(note_of(&[&path]))), "{name}");
    }
}

/// A file whose content cannot go in its place either is said not to be readable, and no path is given to read it at.
#[tokio::test]
async fn a_file_that_can_only_be_read_from_disk_is_said_to_be_unreadable_where_nothing_reads_it() {
    let w = world_where(false);
    for (name, mime) in [("backup.zip", "application/zip"), ("data.bin", "application/octet-stream")] {
        let part = w.part("file", name, mime, b"PK\x03\x04").await;
        let placed = w.placed(vec![part.clone()]).await;
        let said = placed[0]["reference"].as_str().unwrap_or_else(|| panic!("left to be read from disk: {placed:?}"));
        assert!(said.contains(name) && said.contains("not readable here") && said.contains("tell the user"), "{said}");
        assert!(!said.contains("Path: ") && placed.len() == 1, "{placed:?}");
        assert_eq!(w.placed(placed.clone()).await, placed, "the same words on a resend");
    }
}

/// `read` does not open a legacy Office file, so a large one is read from the package it converts to.
#[tokio::test]
async fn a_large_legacy_office_file_is_read_from_its_converted_copy() {
    let w = world();
    let large = large_text();
    for (name, mime, copy) in [
        ("old.doc", "application/msword", "old.docx"),
        ("old.xls", "application/vnd.ms-excel", "old.xlsx"),
        ("old.ppt", "application/vnd.ms-powerpoint", "old.pptx"),
    ] {
        let (part, origin) = w.picked("file", name, mime, large.as_bytes()).await;
        let placed = w.placed(vec![part]).await;
        assert!(kept_path(&placed[0]).ends_with(copy), "{}", placed[0]);
        let reference = placed[0]["reference"].as_str().expect("a reference");
        assert!(reference.contains(&format!("converted from \"{name}\"")) && reference.contains(&origin), "{reference}");
    }
    let damaged = w.part("file", "bad.doc", "application/msword", b"damaged").await;
    let placed = w.placed(vec![damaged]).await;
    assert!(placed[0].get("reference").is_none() && placed[1]["text"].as_str().expect("a note").contains("bad.doc"), "{placed:?}");
}
