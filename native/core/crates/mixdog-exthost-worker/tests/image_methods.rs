//! The image and attached-document methods as the real worker serves them, driven through the pool over `ext_worker_dev`: what
//! each call answers for a good image, for bytes no decoder takes, and for a call that is malformed. Images are built here.
#![cfg(feature = "test-support")]

use std::path::Path;
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mixdog_core_api::domain::ext::ExtCall;
use mixdog_core_api::domain::ext::ExtError;
use mixdog_core_api::domain::ext::ExtFrame;
use mixdog_core_api::domain::ext::ExtPool;
use mixdog_exthost::ExtHostConfig;
use mixdog_exthost::ExtHostPool;
use mixdog_exthost::RenderBrowserConfig;
use mixdog_protocol::ThreadId;
use serde_json::Value;
use serde_json::json;

fn pool() -> ExtHostPool {
    ExtHostPool::new(ExtHostConfig {
        program: PathBuf::from(mixdog_testkit::bin_exe!("ext_worker_dev")),
        args: Vec::new(),
        workers: 1,
        pending_cap: 64,
        spawn_io: mixdog_rt::testing::tokens().spawn_io,
        render_browser: RenderBrowserConfig { command: None, profile_root: std::env::temp_dir().join("mixdog-exthost-worker-image-tests"), no_sandbox: false },
    })
    .expect("the pool starts")
}

async fn ask(pool: &ExtHostPool, method: &str, params: Value) -> Result<Value, ExtError> {
    finish(pool, ExtCall { thread: ThreadId::from("image-methods"), method: method.to_owned(), params, paths: Vec::new() }).await
}

fn refused(outcome: Result<Value, ExtError>) -> (String, String) {
    match outcome {
        Err(ExtError::Failed { code, message }) => (code, message),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn b64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

const JUNK: &[u8] = b"not an image at all";

fn flat_png(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffff_u32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { 0xedb8_8320 ^ (crc >> 1) } else { crc >> 1 };
            }
        }
        !crc
    }
    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let body = [&kind[..], data].concat();
        [(data.len() as u32).to_be_bytes().to_vec(), body.clone(), crc32(&body).to_be_bytes().to_vec()].concat()
    }
    let mut row = vec![0u8];
    for _ in 0..width {
        row.extend_from_slice(&rgb);
    }
    let raw: Vec<u8> = (0..height).flat_map(|_| row.clone()).collect();
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, part) in blocks.iter().enumerate() {
        zlib.push(u8::from(i + 1 == blocks.len()));
        zlib.extend_from_slice(&(part.len() as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(part.len() as u16)).to_le_bytes());
        zlib.extend_from_slice(part);
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut ihdr = [width.to_be_bytes(), height.to_be_bytes()].concat();
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    [vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], chunk(b"IHDR", &ihdr), chunk(b"IDAT", &zlib), chunk(b"IEND", &[])].concat()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn image_probe_answers_the_decoded_size_and_calls_bytes_no_decoder_takes_invalid() {
    let pool = pool();
    let png = flat_png(300, 200, [20, 200, 20]);
    assert_eq!(ask(&pool, "image.probe", json!({"data": b64(&png)})).await.unwrap(), json!({"ok": {"width": 300, "height": 200}}));
    assert_eq!(ask(&pool, "image.probe", json!({"data": b64(JUNK)})).await.unwrap(), json!({"error": "invalid"}));
    let (code, message) = refused(ask(&pool, "image.probe", json!({"data": 7})).await);
    assert_eq!((code.as_str(), message.as_str()), ("invalid_params", "data must be a base64 string"));
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn image_validate_accepts_a_decodable_image_and_refuses_other_bytes() {
    let pool = pool();
    let png = flat_png(40, 30, [200, 20, 20]);
    assert_eq!(ask(&pool, "image.validate", json!({"data": b64(&png), "format": "png"})).await.unwrap(), json!({"ok": true}));
    assert_eq!(ask(&pool, "image.validate", json!({"data": b64(JUNK), "format": "png"})).await.unwrap(), json!({"error": "invalid"}));
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn image_thumbnail_scales_a_picture_and_answers_null_for_one_declared_beyond_the_bound() {
    let pool = pool();
    let thumbnail = |bytes: &[u8]| json!({"data": b64(bytes), "side": 320, "quality": 82});
    let scaled = ask(&pool, "image.thumbnail", thumbnail(&flat_png(640, 480, [20, 200, 20]))).await.unwrap();
    assert_eq!((scaled["ok"]["width"].as_u64(), scaled["ok"]["height"].as_u64()), (Some(320), Some(240)));
    // A GIF of 34 bytes whose screen says 16383x16383: nothing of it is decoded.
    let mut bomb = b"GIF89a".to_vec();
    bomb.extend([0xff, 0x3f, 0xff, 0x3f, 0x80, 0, 0, 0, 0, 0, 255, 255, 255, 0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 0x01, 0, 0x3B]);
    assert_eq!(ask(&pool, "image.thumbnail", thumbnail(&bomb)).await.unwrap(), json!({"ok": null}));
    assert_eq!(ask(&pool, "image.thumbnail", thumbnail(JUNK)).await.unwrap(), json!({"error": "invalid"}));
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn media_office_text_is_null_for_bytes_that_are_no_office_document() {
    let pool = pool();
    let garbage = json!({"data": b64(JUNK), "filename": "notes.docx"});
    assert_eq!(ask(&pool, "media.officeText", garbage).await.unwrap(), json!({"text": null}));
    let (code, message) = refused(ask(&pool, "media.officeText", json!({"data": 7, "filename": "a.docx"})).await);
    assert_eq!((code.as_str(), message.as_str()), ("invalid_params", "data must be a base64 string"));
    pool.close().await;
}
/// A one-page PDF whose page draws `text` (nothing when empty), with a correct cross-reference table.
fn one_page_pdf(text: &str) -> Vec<u8> {
    let content = if text.is_empty() { String::new() } else { format!("BT /F1 24 Tf 72 700 Td ({text}) Tj ET") };
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len() + 1),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", number + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pdf_text_reads_the_text_layer_and_counts_the_pages_that_have_one() {
    let pool = pool();
    // A page has a text layer when its text holds at least 16 characters besides white space (`PDF_TEXT_LAYER_MIN_CHARS`,
    // mixdog-pdf/src/inspect.rs): this sentence has 35.
    let sentence = "The quick brown fox jumps over the lazy dog";
    let with_text = one_page_pdf(sentence);
    let text = ask(&pool, "media.pdfText", json!({"data": b64(&with_text)})).await.unwrap();
    assert!(text["text"].as_str().unwrap().contains(sentence), "{text}");
    let counts = ask(&pool, "media.pdfCounts", json!({"data": b64(&with_text)})).await.unwrap();
    assert_eq!((&counts["counts"]["pageCount"], &counts["counts"]["textPages"]), (&json!(1), &json!(1)));
    assert!(counts["counts"]["textChars"].as_u64().unwrap() >= 35);
    // A few stray glyphs (10 besides white space) are not a text layer, though the text call still reads them.
    let stamp = one_page_pdf("Hello World");
    let stamped = ask(&pool, "media.pdfCounts", json!({"data": b64(&stamp)})).await.unwrap();
    assert_eq!((&stamped["counts"]["pageCount"], &stamped["counts"]["textPages"]), (&json!(1), &json!(0)));
    // A page that draws nothing is a page without a text layer: a scan.
    let blank = ask(&pool, "media.pdfCounts", json!({"data": b64(&one_page_pdf(""))})).await.unwrap();
    assert_eq!((&blank["counts"]["pageCount"], &blank["counts"]["textPages"]), (&json!(1), &json!(0)));
    // Bytes the parser rejects: counts say so in the parser's words; the text is a fixed sentence, not an error.
    let rejected = ask(&pool, "media.pdfCounts", json!({"data": b64(JUNK)})).await.unwrap();
    assert!(!rejected["rejected"].as_str().unwrap().is_empty());
    let unreadable = ask(&pool, "media.pdfText", json!({"data": b64(JUNK)})).await.unwrap();
    assert!(!unreadable["text"].as_str().unwrap().is_empty());
    pool.close().await;
}

/// A zip of stored (uncompressed) entries.
fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffff_u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { 0xedb8_8320 ^ (crc >> 1) } else { crc >> 1 };
            }
        }
        !crc
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let (crc, size, name_len) = (crc32(data), data.len() as u32, name.len() as u16);
        let common = |sig: u32, version_made: bool| {
            let mut head = sig.to_le_bytes().to_vec();
            if version_made {
                head.extend_from_slice(&20u16.to_le_bytes());
            }
            head.extend_from_slice(&20u16.to_le_bytes());
            head.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0x21, 0]);
            head.extend_from_slice(&crc.to_le_bytes());
            head.extend_from_slice(&size.to_le_bytes());
            head.extend_from_slice(&size.to_le_bytes());
            head.extend_from_slice(&name_len.to_le_bytes());
            head.extend_from_slice(&0u16.to_le_bytes());
            head
        };
        out.extend_from_slice(&common(0x0403_4b50, false));
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        central.extend_from_slice(&common(0x0201_4b50, true));
        central.extend_from_slice(&[0; 10]);
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let central_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn docx(paragraphs: &[&str]) -> Vec<u8> {
    let body: String = paragraphs.iter().map(|text| format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")).collect();
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
    );
    let types = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    stored_zip(&[("[Content_Types].xml", types.as_bytes()), ("word/document.xml", document.as_bytes())])
}

fn ooxml_text_call(approved: &Path, path: &Path) -> ExtCall {
    ExtCall {
        thread: ThreadId::from("image-methods"),
        method: "ooxml.text".to_owned(),
        params: json!({"path": path.to_string_lossy(), "maxOutputBytes": 100_000}),
        paths: vec![mixdog_core_api::domain::common::AbsPath::new(approved.to_path_buf()).expect("an absolute folder")],
    }
}

async fn finish(pool: &ExtHostPool, call: ExtCall) -> Result<Value, ExtError> {
    let mut stream = pool.call(call).expect("the call is accepted");
    loop {
        if let ExtFrame::Done(outcome) = stream.next().await.expect("the stream ends with Done") {
            return outcome;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_docx_gives_its_paragraph_text_by_bytes() {
    let pool = pool();
    let bytes = docx(&["Hello World", "Second paragraph"]);
    let by_bytes = ask(&pool, "media.officeText", json!({"data": b64(&bytes), "filename": "notes.docx"})).await.unwrap();
    let text = by_bytes["text"].as_str().unwrap_or_else(|| panic!("{by_bytes}"));
    assert!(text.contains("Hello World") && text.contains("Second paragraph"), "{text:?}");
    assert!(text.find("Hello World") < text.find("Second paragraph"), "paragraphs keep their order: {text:?}");
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_docx_gives_its_paragraph_text_by_path() {
    let pool = pool();
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("notes.docx");
    std::fs::write(&path, docx(&["Hello World", "Second paragraph"])).unwrap();
    let by_path = finish(&pool, ooxml_text_call(scratch.path(), &path)).await.unwrap();
    let text = by_path["text"].as_str().unwrap_or_else(|| panic!("{by_path}"));
    assert!(text.contains("Hello World") && text.contains("Second paragraph"), "{text:?}");
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_container_budget_counts_the_package_not_a_trailing_zip_comment() {
    let pool = pool();
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("notes.docx");
    let bytes = docx(&["Hello World", "Second paragraph"]);
    std::fs::write(&path, &bytes).unwrap();
    let call = ooxml_text_call(scratch.path(), &path);
    let by_path = finish(&pool, call.clone()).await.unwrap();

    // A ZIP comment adds raw bytes, not inflated part bytes. Keep the end-of-directory record readable.
    let budget = bytes.len();
    let mut padded = bytes;
    padded[budget - 2..].copy_from_slice(&256u16.to_le_bytes());
    padded.resize(budget + 256, b'x');
    std::fs::write(&path, padded).unwrap();
    let mut bounded_call = call;
    bounded_call.params["maxContainerBytes"] = json!(budget);
    let bounded = finish(&pool, bounded_call).await.unwrap();
    assert_eq!(bounded["text"], by_path["text"]);
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_docx_outside_the_approved_folders_is_refused_and_not_read() {
    let pool = pool();
    let approved = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let outside_path = elsewhere.path().join("secret.docx");
    std::fs::write(&outside_path, docx(&["Hello World"])).unwrap();
    let outside = finish(&pool, ooxml_text_call(approved.path(), &outside_path)).await;
    match outside {
        Err(ExtError::Failed { code, message }) => {
            assert_eq!(code, "path_not_approved");
            assert_eq!(message, format!("path is not approved for this call: {}", outside_path.display()));
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    pool.close().await;
}
