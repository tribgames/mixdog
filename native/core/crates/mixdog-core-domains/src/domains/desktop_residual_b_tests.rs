#![allow(clippy::disallowed_methods, reason = "test setup: scratch files are written and read on the test thread")]

use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use mixdog_core_base::support::testing::request;
use mixdog_core_base::support::testing::value;

use super::*;

struct Host(HashMap<String, Vec<u8>>);

#[async_trait]
impl AttachmentHost for Host {
    async fn session_transcript(&self, _session_id: &str) -> Option<Value> {
        None
    }

    async fn attachment_bytes(&self, id: &str) -> Option<Vec<u8>> {
        self.0.get(id).cloned()
    }
}

/// The codec run in this process: the tests have no image worker.
struct Local;

#[async_trait]
impl ImageCodec for Local {
    async fn probe(&self, bytes: &[u8]) -> Result<mixdog_agent::compact::image::ImageSize, mixdog_agent::compact::image::CodecError> {
        mixdog_imaging::probe(bytes)
            .map(|(width, height)| mixdog_agent::compact::image::ImageSize { width, height })
            .map_err(|_| mixdog_agent::compact::image::CodecError::Invalid)
    }

    async fn jpeg(
        &self,
        bytes: &[u8],
        width: u32,
        height: u32,
        allow_enlargement: bool,
        quality: u8,
    ) -> Result<mixdog_agent::compact::image::Encoded, mixdog_agent::compact::image::CodecError> {
        mixdog_imaging::encode_tool_image_jpeg(bytes, width, height, allow_enlargement, quality)
            .map(|encoded| mixdog_agent::compact::image::Encoded {
                bytes: encoded.data,
                size: mixdog_agent::compact::image::ImageSize { width: encoded.width, height: encoded.height },
            })
            .map_err(|_| mixdog_agent::compact::image::CodecError::Invalid)
    }

    async fn validate(&self, bytes: &[u8], format: &str) -> Result<(), mixdog_agent::compact::image::CodecError> {
        mixdog_imaging::validate(bytes, format).map_err(|_| mixdog_agent::compact::image::CodecError::Invalid)
    }

    async fn thumbnail(
        &self,
        bytes: &[u8],
        side: u32,
        quality: u8,
    ) -> Result<Option<mixdog_agent::compact::image::Encoded>, mixdog_agent::compact::image::CodecError> {
        match mixdog_imaging::encode_attachment_thumbnail(bytes, side, quality) {
            Ok(encoded) => Ok(Some(mixdog_agent::compact::image::Encoded {
                bytes: encoded.data,
                size: mixdog_agent::compact::image::ImageSize { width: encoded.width, height: encoded.height },
            })),
            Err(error) if error.sentence() == mixdog_imaging::error::PIXEL_LIMIT => Ok(None),
            Err(_) => Err(mixdog_agent::compact::image::CodecError::Invalid),
        }
    }
}

fn jpeg(width: u32, height: u32) -> Vec<u8> {
    let rgb: Vec<u8> = (0..width * height).flat_map(|i| [(i % 251) as u8, (i % 127) as u8, 40]).collect();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode(&rgb, width, height, image::ExtendedColorType::Rgb8).unwrap();
    out
}

// local-file-links.test.mjs

#[test]
fn a_link_names_a_plain_local_path_or_is_refused() {
    assert_eq!(local_link_path("src/a%20b.ts?x=1#L3", false).unwrap(), "src/a b.ts");
    #[cfg(unix)]
    {
        assert_eq!(local_link_path("file:///srv/out/a.pdf", false).unwrap(), "/srv/out/a.pdf");
        assert_eq!(local_link_path("file://localhost/srv/a.txt", false).unwrap(), "/srv/a.txt");
    }
    assert_eq!(local_link_path("a\\b\\c.txt", false).unwrap(), "a/b/c.txt");
    for bad in [
        "file://server/share/a.txt",
        "//server/share/a.txt",
        "a|b.txt",
        "a*.txt",
        "a<b>.txt",
        "x:y.txt",
        "bad%zz.txt",
        "bad%ff.txt",
        "a\u{1}b",
        "",
        "C:/x/a.txt",
    ] {
        assert!(local_link_path(bad, false).is_err(), "{bad:?}");
    }
    // A drive path is absolute only on Windows, where device names and trailing dots or spaces are refused too.
    assert_eq!(local_link_path("C:/x/a.txt", true).unwrap(), "C:/x/a.txt");
    for bad in ["x/con.txt", "x/NUL", "x/com1", "x/lpt9.log", "x/name.", "x/name "] {
        assert!(local_link_path(bad, true).is_err(), "{bad:?}");
    }
    assert!(local_link_path("x/com0.txt", true).is_ok());
    assert!(local_link_path("x/../y.txt", true).is_ok());
}

#[test]
fn the_launch_allowlists_follow_the_shared_tables() {
    for confirm in ["a.exe", "a.msi", "a.sh", "a.JS", "a.lnk", "a.appimage", "a.app"] {
        assert!(requires_file_launch_confirmation(confirm), "{confirm}");
    }
    for plain in ["a.txt", "a.zip", "a.pdf", "a"] {
        assert!(!requires_file_launch_confirmation(plain), "{plain}");
    }
    // Native previews and convertible documents stay in the editor; archives, installers, Hangul documents and unlisted media go to the OS.
    for os in ["a.zip", "a.7z", "a.exe", "a.iso", "a.mkv", "a.tif", "a.hwp", "docs/a.HWPX"] {
        assert!(opens_in_os(os), "{os}");
    }
    for editor in ["a.ts", "a.md", "a.html", "a.pdf", "a.png", "a.docx", "a.pptx", "a.mp4", "a.js", "a.unknown", "a"] {
        assert!(!opens_in_os(editor), "{editor}");
    }
}

#[test]
fn a_link_is_decided_inside_the_project_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("a.ts"), "x").unwrap();
    std::fs::write(root.join("pack.zip"), "x").unwrap();
    std::fs::write(root.join("setup.exe"), "x").unwrap();
    std::fs::write(dir.path().join("outside.txt"), "x").unwrap();
    let project = root.to_string_lossy().into_owned();
    let decide = |href: &str, confirmed: Option<&str>| decide_local_link(&project, href, confirmed, cfg!(windows));
    let real = |name: &str| real_path(&root.join(name)).unwrap().to_string_lossy().into_owned();

    assert_eq!(decide("a.ts", None).unwrap(), LocalLinkOutcome::Editor);
    assert_eq!(decide("pack.zip", None).unwrap(), LocalLinkOutcome::Open { kind: "file", path: real("pack.zip") });
    assert_eq!(decide("docs", None).unwrap(), LocalLinkOutcome::Open { kind: "folder", path: real("docs") });
    // An executable asks first, and the answer must name the very path it asked about.
    assert_eq!(decide("setup.exe", None).unwrap(), LocalLinkOutcome::Confirm(real("setup.exe")));
    assert_eq!(decide("setup.exe", Some("elsewhere")).unwrap(), LocalLinkOutcome::Confirm(real("setup.exe")));
    assert_eq!(decide("setup.exe", Some(&real("setup.exe"))).unwrap(), LocalLinkOutcome::Open { kind: "file", path: real("setup.exe") });

    let escape = format!("{:?}", decide("../outside.txt", None).unwrap_err());
    assert!(escape.contains("escapes the project directory"), "{escape}");
    let gone = format!("{:?}", decide("docs/removed.pdf", None).unwrap_err());
    assert!(gone.contains("The file no longer exists: docs/removed.pdf"), "{gone}");
}

// attachment-files.test.mjs

#[test]
fn an_attachment_takes_an_inert_extension_or_is_refused() {
    let url = |mime: &str, body: &str| json!(format!("data:{mime};base64,{body}"));
    // base64 of "hello"
    let hello = "aGVsbG8=";
    let (bytes, base, extension) = required_attachment_file(&url("application/pdf", hello), &json!("My Report (final).PDF")).unwrap();
    assert_eq!((bytes.as_slice(), base.as_str(), extension.as_str()), (&b"hello"[..], "My-Report-final", "pdf"));
    // The named extension wins when it is allowed; else the mime's; a text mime is a `.txt`.
    assert_eq!(required_attachment_file(&url("image/png", hello), &json!("shot.jpeg")).unwrap().2, "jpeg");
    assert_eq!(required_attachment_file(&url("image/png", hello), &json!("shot.exe")).unwrap().2, "png");
    assert_eq!(required_attachment_file(&url("text/x-custom", hello), &Value::Null).unwrap().2, "txt");
    assert_eq!(required_attachment_file(&url("application/ld+json", hello), &json!("a.bat")).unwrap().2, "txt");
    assert_eq!(required_attachment_file(&url("audio/x-wav", hello), &json!("memo")).unwrap().2, "wav");
    assert_eq!(required_attachment_file(&url("video/quicktime", hello), &json!("clip.exe")).unwrap().2, "mov");
    for extension in ["aac", "opus", "oga", "aiff", "avi", "mpeg", "3gp", "m4v", "hwp", "hwpx"] {
        let name = json!(format!("file.{extension}"));
        assert_eq!(required_attachment_file(&url("application/octet-stream", hello), &name).unwrap().2, extension);
    }
    for (mime, name) in [("application/x-msdownload", "a.exe"), ("application/octet-stream", "a.bin"), ("text/html", "a.html")] {
        let result = required_attachment_file(&url(mime, hello), &json!(name));
        // `text/html` is a text kind, so it is written as `.txt`; the rest cannot be opened.
        assert_eq!(result.is_ok(), mime == "text/html", "{mime}");
    }
    assert!(required_attachment_file(&json!("data:text/plain;base64,"), &Value::Null).is_err());
    assert!(required_attachment_file(&json!(7), &Value::Null).is_err());
    assert!(required_attachment_file(&json!("data:text/plain;base64,!!!"), &Value::Null).is_err());
    // Percent-encoded and unpadded payloads.
    assert_eq!(required_attachment_file(&json!("data:text/plain,a%20b"), &Value::Null).unwrap().0, b"a b");
    assert_eq!(required_attachment_file(&url("text/plain", "aGVsbG8"), &Value::Null).unwrap().0, b"hello");
    assert_eq!(attachment_base_name(""), "image");
    assert_eq!(attachment_base_name("--.png"), "image");
    assert_eq!(attachment_base_name(&"a".repeat(80)).len(), 60);
}

#[test]
fn an_attachment_is_written_under_the_temp_folder_by_its_digest() {
    let dir = tempfile::tempdir().unwrap();
    let data = json!("data:application/pdf;base64,aGVsbG8=");
    let path = write_attachment_file(dir.path(), &data, &json!("spec.pdf")).unwrap();
    assert_eq!(path.parent().unwrap(), dir.path().join("mixdog-attachments"));
    assert_eq!(path.file_name().unwrap().to_string_lossy(), format!("spec-{}.pdf", &hex16(b"hello")));
    assert_eq!(std::fs::read(&path).unwrap(), b"hello");
    // A refused type touches nothing.
    let other = tempfile::tempdir().unwrap();
    assert!(write_attachment_file(other.path(), &json!("data:application/x-msdownload;base64,aGVsbG8="), &json!("a.exe")).is_err());
    assert!(!other.path().join("mixdog-attachments").exists());
}

/// A PNG of `width` x `height` gray-ramp RGB pixels.
fn stored_png(width: u32, height: u32) -> Vec<u8> {
    let data = (0..height).flat_map(|y| (0..width).flat_map(move |x| [(x % 256) as u8, (y % 256) as u8, 128])).collect();
    let raster = mixdog_imaging::Raster { width, height, has_alpha: false, data };
    mixdog_imaging::encode::encode_in_format(&raster, mixdog_imaging::Format::Png).unwrap()
}

#[tokio::test]
async fn a_png_picture_is_scaled_like_a_jpeg_one() {
    let url = thumbnail_of(&Local, &stored_png(640, 480), 0).await.unwrap();
    let bytes = base64::engine::general_purpose::STANDARD.decode(url.strip_prefix("data:image/jpeg;base64,").unwrap()).unwrap();
    assert_eq!(image::load_from_memory(&bytes).unwrap().to_rgb8().dimensions(), (320, 240));
    let small = base64::engine::general_purpose::STANDARD
        .decode(thumbnail_of(&Local, &stored_png(40, 30), 0).await.unwrap().strip_prefix("data:image/jpeg;base64,").unwrap())
        .unwrap();
    assert_eq!(image::load_from_memory(&small).unwrap().to_rgb8().dimensions(), (40, 30));
}

// attachment-thumbnail.test.mjs

#[tokio::test]
async fn a_640_by_480_picture_is_scaled_and_bytes_that_do_not_decode_are_handed_over_within_the_byte_bound() {
    let big = thumbnail_of(&Local, &jpeg(640, 480), 1024 * 1024).await.unwrap();
    let encoded = big.strip_prefix("data:image/jpeg;base64,").unwrap();
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
    let (width, height) = image::load_from_memory(&bytes).unwrap().to_rgb8().dimensions();
    assert_eq!((width, height), (320, 240));
    // A small picture keeps its size.
    let small = base64::engine::general_purpose::STANDARD
        .decode(thumbnail_of(&Local, &jpeg(40, 30), 0).await.unwrap().strip_prefix("data:image/jpeg;base64,").unwrap())
        .unwrap();
    assert_eq!(image::load_from_memory(&small).unwrap().to_rgb8().dimensions(), (40, 30));
    // What does not decode is handed over as it is while it fits the bound and its headers pass the checks the worker makes before
    // it decodes, else nothing.
    let cut_png = stored_png(40, 30)[..60].to_vec();
    assert_eq!(thumbnail_of(&Local, &cut_png, 1024).await.unwrap(), data_url_of("image/png", &cut_png));
    assert_eq!(thumbnail_of(&Local, &cut_png, 8).await, None);
    let whole = jpeg(64, 48);
    let scan = whole.windows(2).position(|pair| pair == [0xFF, 0xDA]).unwrap();
    let cut_jpeg = whole[..scan + 20].to_vec();
    assert!(thumbnail_of(&Local, &cut_jpeg, 1024).await.unwrap().starts_with("data:image/jpeg;base64,"));
    let png = [&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a][..], b"not really a png"].concat();
    assert_eq!(thumbnail_of(&Local, &png, 1024).await, None);
    assert_eq!(thumbnail_of(&Local, b"GIF89a....", 100).await, None);
    assert_eq!(thumbnail_of(&Local, b"RIFF\0\0\0\0WEBPxx", 100).await, None);
    assert_eq!(thumbnail_of(&Local, b"plain text", 100).await, None);
    assert_eq!(thumbnail_of(&Local, &[], 100).await, None);
    assert_eq!(thumbnail_of(&Local, &[0xff, 0xd8, 0xff, 0x00, 0x01], 100).await, None);
}

/// The RGBA pixels of a `width`x`height` picture whose colour follows `seed`.
fn rgba(width: u32, height: u32, seed: u8) -> image::RgbaImage {
    image::RgbaImage::from_fn(width, height, |x, y| image::Rgba([(x % 251) as u8 ^ seed, (y % 127) as u8, seed, 255]))
}

/// A WebP chunk of `kind` holding `data`, padded to an even size.
fn webp_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = [&kind[..], &(data.len() as u32).to_le_bytes(), data].concat();
    if data.len() % 2 == 1 {
        chunk.push(0);
    }
    chunk
}

/// An animated WebP of `frames` (each the size of the first), every frame lossless and 100 ms long.
fn animated_webp(frames: &[image::RgbaImage]) -> Vec<u8> {
    let (width, height) = frames[0].dimensions();
    let (w, h) = ((width - 1).to_le_bytes(), (height - 1).to_le_bytes());
    let mut body = [webp_chunk(b"VP8X", &[0x12, 0, 0, 0, w[0], w[1], w[2], h[0], h[1], h[2]]), webp_chunk(b"ANIM", &[0; 6])].concat();
    for frame in frames {
        let mut lossless = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut lossless).encode(frame.as_raw(), width, height, image::ExtendedColorType::Rgba8).unwrap();
        let image = &lossless[lossless.windows(4).position(|kind| kind == b"VP8L").unwrap()..];
        let header = [0, 0, 0, 0, 0, 0, w[0], w[1], w[2], h[0], h[1], h[2], 100, 0, 0, 0];
        body.extend(webp_chunk(b"ANMF", &[&header[..], image].concat()));
    }
    [&b"RIFF"[..], &(body.len() as u32 + 4).to_le_bytes(), b"WEBP", &body].concat()
}

#[tokio::test]
async fn a_640_by_480_animated_gif_or_webp_is_scaled_to_a_still_thumbnail() {
    let mut gif = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
        encoder.encode_frames([image::Frame::new(rgba(640, 480, 10)), image::Frame::new(rgba(640, 480, 200))]).unwrap();
    }
    let webp = animated_webp(&[rgba(640, 480, 90), rgba(640, 480, 160)]);
    use image::AnimationDecoder;
    assert_eq!(image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&webp)).unwrap().into_frames().count(), 2);
    for (name, bytes) in [("gif", gif), ("webp", webp)] {
        // Above the 512 KiB the original may be handed over: only the scaled still can answer.
        let url = thumbnail_of(&Local, &bytes, 0).await.unwrap_or_else(|| panic!("{name}: no thumbnail"));
        let encoded = url.strip_prefix("data:image/jpeg;base64,").unwrap_or_else(|| panic!("{name}: {url:.40}"));
        let jpeg = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
        assert_eq!(image::load_from_memory(&jpeg).unwrap().to_rgb8().dimensions(), (320, 240), "{name}");
    }
}

#[tokio::test]
async fn a_twelve_megapixel_photo_gets_its_thumbnail() {
    // The common phone camera still (4032x3024); the bound keeps every JPEG up to 64 Mi pixels.
    let url = thumbnail_of(&Local, &jpeg(4032, 3024), 0).await.expect("a thumbnail");
    let bytes = base64::engine::general_purpose::STANDARD.decode(url.strip_prefix("data:image/jpeg;base64,").unwrap()).unwrap();
    assert_eq!(image::load_from_memory(&bytes).unwrap().to_rgb8().dimensions(), (320, 240));
}

/// A GIF of a few dozen bytes whose screen says `width` x `height`.
fn gif_declaring(width: u16, height: u16) -> Vec<u8> {
    let mut gif = b"GIF89a".to_vec();
    gif.extend(width.to_le_bytes());
    gif.extend(height.to_le_bytes());
    gif.extend([0x80, 0, 0, 0, 0, 0, 255, 255, 255, 0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 0x01, 0, 0x3B]);
    gif
}

/// A lossless WebP of a few dozen bytes whose header says `width` x `height` (at most 16383 each).
fn webp_declaring(width: u32, height: u32) -> Vec<u8> {
    let bits = (width - 1) | (height - 1) << 14 | 1 << 28;
    [&b"RIFF"[..], &18u32.to_le_bytes(), b"WEBPVP8L", &5u32.to_le_bytes(), &[0x2f], &bits.to_le_bytes(), &[0]].concat()
}

/// A JPEG of 8x8 pixels whose frame header says `width` x `height`.
fn jpeg_declaring(width: u16, height: u16) -> Vec<u8> {
    let mut bytes = jpeg(8, 8);
    let sof = bytes.windows(2).position(|pair| pair[0] == 0xFF && matches!(pair[1], 0xC0 | 0xC2)).expect("a frame header");
    bytes[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
    bytes[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
    bytes
}

/// A PNG of a few dozen bytes whose header says `width` x `height` RGB pixels, every chunk's checksum right and its data a whole
/// zlib stream that holds no rows: all a reader learns of it before the pixels is its canvas.
fn png_declaring(width: u32, height: u32) -> Vec<u8> {
    let chunk = |kind: &[u8; 4], data: &[u8]| {
        let body = [&kind[..], data].concat();
        let mut crc = !0u32;
        for &byte in &body {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        [&(data.len() as u32).to_be_bytes()[..], &body, &(!crc).to_be_bytes()].concat()
    };
    let header = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 2, 0, 0, 0]].concat();
    let empty = [0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01];
    [&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..], &chunk(b"IHDR", &header), &chunk(b"IDAT", &empty), &chunk(b"IEND", &[])].concat()
}

#[tokio::test]
async fn a_small_file_declaring_a_huge_canvas_gets_no_thumbnail_and_is_not_handed_over() {
    for (name, bytes) in [("gif", gif_declaring(16383, 16383)), ("webp", webp_declaring(16383, 16383)), ("jpeg", jpeg_declaring(16383, 16383))] {
        assert!(bytes.len() < 1024, "{name}");
        // Under the 512 KiB an undecodable original would be handed over: this one is refused instead.
        assert_eq!(thumbnail_of(&Local, &bytes, THUMBNAIL_FALLBACK_MAX_BYTES).await, None, "{name}");
    }
}

/// An image worker that cannot answer (its pool overloaded or gone).
struct Unavailable;

#[async_trait]
impl ImageCodec for Unavailable {
    async fn probe(&self, _bytes: &[u8]) -> Result<mixdog_agent::compact::image::ImageSize, mixdog_agent::compact::image::CodecError> {
        Err(mixdog_agent::compact::image::CodecError::Environment(Some("overloaded".into())))
    }

    async fn jpeg(&self, _: &[u8], _: u32, _: u32, _: bool, _: u8) -> Result<mixdog_agent::compact::image::Encoded, mixdog_agent::compact::image::CodecError> {
        Err(mixdog_agent::compact::image::CodecError::Environment(Some("overloaded".into())))
    }

    async fn validate(&self, _bytes: &[u8], _format: &str) -> Result<(), mixdog_agent::compact::image::CodecError> {
        Err(mixdog_agent::compact::image::CodecError::Environment(Some("overloaded".into())))
    }

    async fn thumbnail(&self, _: &[u8], _: u32, _: u8) -> Result<Option<mixdog_agent::compact::image::Encoded>, mixdog_agent::compact::image::CodecError> {
        Err(mixdog_agent::compact::image::CodecError::Environment(Some("overloaded".into())))
    }
}

#[tokio::test]
async fn when_the_image_worker_cannot_answer_only_a_picture_declaring_a_canvas_within_the_bounds_is_handed_over() {
    let bombs = [
        ("gif", gif_declaring(16383, 16383)),
        ("webp", webp_declaring(16383, 16383)),
        ("jpeg", jpeg_declaring(16383, 16383)),
        ("png", png_declaring(16383, 16383)),
    ];
    for (name, bytes) in bombs {
        assert!(bytes.len() < 1024, "{name}");
        assert_eq!(thumbnail_of(&Unavailable, &bytes, THUMBNAIL_FALLBACK_MAX_BYTES).await, None, "{name}");
    }
    // The same few bytes declaring the largest canvas within the bounds are handed over: the refusal above is the canvas's.
    let within = png_declaring(4096, 4096);
    assert_eq!(thumbnail_of(&Unavailable, &within, THUMBNAIL_FALLBACK_MAX_BYTES).await, Some(data_url_of("image/png", &within)));
    for (name, mime, bytes) in [("jpeg", "image/jpeg", jpeg(40, 30)), ("png", "image/png", stored_png(40, 30))] {
        assert_eq!(thumbnail_of(&Unavailable, &bytes, THUMBNAIL_FALLBACK_MAX_BYTES).await, Some(data_url_of(mime, &bytes)), "{name}");
    }
}

#[tokio::test]
async fn when_the_image_worker_cannot_answer_an_animation_is_handed_over_only_when_every_frame_is_admitted() {
    let whole = animated_webp(&[rgba(16, 16, 1), rgba(16, 16, 2)]);
    assert_eq!(thumbnail_of(&Unavailable, &whole, THUMBNAIL_FALLBACK_MAX_BYTES).await, Some(data_url_of("image/webp", &whole)));
    // The second frame's lossless stream says a version no decoder reads; the first frame is untouched.
    let mut broken_later = whole;
    let second = broken_later.windows(4).enumerate().filter(|(_, kind)| *kind == b"VP8L").nth(1).map(|(at, _)| at).unwrap();
    broken_later[second + 12] |= 0x20;
    assert_eq!(thumbnail_of(&Unavailable, &broken_later, THUMBNAIL_FALLBACK_MAX_BYTES).await, None);
}

#[tokio::test]
async fn a_compact_animation_past_the_frame_cap_gets_its_first_frame_thumbnail_but_is_not_handed_over() {
    // 2,001 frames of 320x320, the frame import refuses at, in well under the 512 KiB an original may be handed over within.
    // Each frame a 320x320 lossless picture of one opaque colour: every code a single symbol, so its pixels take no bits.
    let size = (319u32 | 319 << 14).to_le_bytes();
    let picture = webp_chunk(b"VP8L", &[&[0x2f][..], &size, &[0x88, 0x88, 0xfe, 0x07]].concat());
    let side = 319u32.to_le_bytes();
    let header = [0, 0, 0, 0, 0, 0, side[0], side[1], side[2], side[0], side[1], side[2], 100, 0, 0, 0];
    let frame = webp_chunk(b"ANMF", &[&header[..], &picture].concat());
    let canvas = webp_chunk(b"VP8X", &[0x12, 0, 0, 0, side[0], side[1], side[2], side[0], side[1], side[2]]);
    let body = [canvas, webp_chunk(b"ANIM", &[0; 6]), frame.repeat(2001)].concat();
    let bytes = [&b"RIFF"[..], &(body.len() as u32 + 4).to_le_bytes(), b"WEBP", &body].concat();
    assert!(bytes.len() <= THUMBNAIL_FALLBACK_MAX_BYTES, "{} bytes", bytes.len());
    let url = thumbnail_of(&Local, &bytes, THUMBNAIL_FALLBACK_MAX_BYTES).await.expect("a thumbnail");
    let jpeg = base64::engine::general_purpose::STANDARD.decode(url.strip_prefix("data:image/jpeg;base64,").unwrap()).unwrap();
    assert_eq!(image::load_from_memory(&jpeg).unwrap().to_rgb8().dimensions(), (320, 320));
    assert_eq!(thumbnail_of(&Unavailable, &bytes, THUMBNAIL_FALLBACK_MAX_BYTES).await, None);
}

/// A progressive 4:2:0 JPEG of a few dozen bytes whose frame header says `width` x `height`: one DC scan cut short.
fn progressive_jpeg_declaring(width: u16, height: u16) -> Vec<u8> {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xDB, 0, 67, 0];
    jpeg.extend([1; 64]);
    jpeg.extend([0xFF, 0xC2, 0, 17, 8]);
    jpeg.extend(height.to_be_bytes());
    jpeg.extend(width.to_be_bytes());
    jpeg.extend([3, 1, 0x22, 0, 2, 0x11, 0, 3, 0x11, 0]);
    // One code, `0`, for difference category 0 (DC) and for end of block (AC).
    let table = |class: u8| [&[class, 1][..], &[0; 15], &[0]].concat();
    jpeg.extend([0xFF, 0xC4, 0, 38]);
    jpeg.extend(table(0x00));
    jpeg.extend(table(0x10));
    jpeg.extend([0xFF, 0xDA, 0, 12, 3, 1, 0, 2, 0, 3, 0, 0, 0, 0]);
    jpeg.extend([0; 16]);
    jpeg.extend([0xFF, 0xD9]);
    jpeg
}

#[tokio::test]
async fn when_the_image_worker_cannot_answer_a_picture_is_handed_over_exactly_when_the_worker_would_decode_it() {
    // At the edge of the decode budget: 8192x5376 4:2:0 progressive is charged its output and coefficient planes (252 MiB) and the
    // decoder's row buffers (2.2 MiB), within 255 MiB; one MCU row more is beyond it, though its canvas alone is well within the
    // pixel and byte bounds.
    for (height, admitted) in [(5376, true), (5392, false)] {
        let bytes = progressive_jpeg_declaring(8192, height);
        // The worker answers no thumbnail for what it refuses from the headers; what it admits it decodes, which these bytes fail.
        let refused = Local.thumbnail(&bytes, THUMBNAIL_MAX_SIDE, JPEG_QUALITY).await.is_ok_and(|thumbnail| thumbnail.is_none());
        assert_eq!(refused, !admitted, "{height}: the worker");
        let handed = thumbnail_of(&Unavailable, &bytes, THUMBNAIL_FALLBACK_MAX_BYTES).await;
        assert_eq!(handed, admitted.then(|| data_url_of("image/jpeg", &bytes)), "{height}: the fallback");
    }
}

/// A store holding one attachment; `inside` counts the calls from the read of their bytes to the end of their thumbnail.
struct Counted {
    bytes: Vec<u8>,
    inside: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
}

#[async_trait]
impl AttachmentHost for Counted {
    async fn session_transcript(&self, _session_id: &str) -> Option<Value> {
        None
    }

    async fn attachment_bytes(&self, _id: &str) -> Option<Vec<u8>> {
        let inside = self.inside.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(inside, Ordering::SeqCst);
        // Room for another call to read while this one is still reading.
        tokio::time::sleep(Duration::from_millis(5)).await;
        Some(self.bytes.clone())
    }
}

/// A codec whose thumbnails take a while; each call's end leaves `inside`.
struct Slow {
    inside: Arc<AtomicUsize>,
    calls: AtomicUsize,
}

#[async_trait]
impl ImageCodec for Slow {
    async fn probe(&self, _bytes: &[u8]) -> Result<mixdog_agent::compact::image::ImageSize, mixdog_agent::compact::image::CodecError> {
        Err(mixdog_agent::compact::image::CodecError::Invalid)
    }

    async fn jpeg(&self, _: &[u8], _: u32, _: u32, _: bool, _: u8) -> Result<mixdog_agent::compact::image::Encoded, mixdog_agent::compact::image::CodecError> {
        Err(mixdog_agent::compact::image::CodecError::Invalid)
    }

    async fn validate(&self, _bytes: &[u8], _format: &str) -> Result<(), mixdog_agent::compact::image::CodecError> {
        Err(mixdog_agent::compact::image::CodecError::Invalid)
    }

    async fn thumbnail(&self, _: &[u8], _: u32, _: u8) -> Result<Option<mixdog_agent::compact::image::Encoded>, mixdog_agent::compact::image::CodecError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(20)).await;
        self.inside.fetch_sub(1, Ordering::SeqCst);
        Ok(None)
    }
}

#[tokio::test(start_paused = true)]
async fn parallel_thumbnail_calls_hold_their_turn_from_reading_their_bytes_to_the_end_of_their_thumbnail() {
    let dir = tempfile::tempdir().unwrap();
    let (inside, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let codec = Arc::new(Slow { inside: Arc::clone(&inside), calls: AtomicUsize::new(0) });
    let host = Counted { bytes: jpeg(64, 64), inside, most: Arc::clone(&most) };
    let service = DesktopResidualBService::new(Arc::new(host), codec.clone(), &mixdog_rt::testing::tokens(), dir.path().to_path_buf());
    let id = hex_of(&[0xcd; 32]);
    let calls = (0..8).map(|_| value(&service, request("desktop/attachment/thumbnail", json!({ "attachmentRef": id }), None)));
    for answer in futures::future::join_all(calls).await {
        assert_eq!(answer.unwrap(), json!({ "dataUrl": null }));
    }
    assert_eq!(codec.calls.load(Ordering::SeqCst), 8);
    assert_eq!(most.load(Ordering::SeqCst), 1, "calls between their read and their thumbnail's end at once");
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn a_bare_version_is_what_the_first_form_of_the_record_wrote() {
    for good in ["1.1.0", "v1.1.0", "10.20.30-beta.1", "1.2.3+build_5"] {
        assert!(is_bare_version(good), "{good}");
    }
    for bad in ["1.1", "1.1.x", "v", "a.b.c", "1.1.0 ", "1..0"] {
        assert!(!is_bare_version(bad), "{bad}");
    }
}

// model-bootstrap.test.mjs

fn preset(id: &str, model: &str) -> Value {
    json!({ "id": id, "name": id, "type": "agent", "provider": "anthropic-oauth", "model": model })
}

#[test]
fn the_first_snapshot_carries_the_default_preset_route() {
    let config = |agent: Value| json!({ "agent": agent });
    let mut high = preset("mine", "claude-x");
    high["effort"] = json!("high");
    let snapshot = model_bootstrap_from_config(&config(json!({ "presets": [high.clone()], "default": "mine" }))).unwrap();
    assert_eq!(
        snapshot,
        json!({ "items": [], "queued": [], "busy": false, "commandBusy": false, "provider": "anthropic-oauth", "model": "claude-x", "effort": "high" })
    );
    // By name; a model setting overrides the effort and the fast flag; fast models and the preset itself come after.
    let by_name = config(json!({
        "presets": [high.clone()], "default": "mine",
        "modelSettings": { "anthropic-oauth/claude-x": { "effort": "low", "fast": true } },
    }));
    let snapshot = model_bootstrap_from_config(&by_name).unwrap();
    assert_eq!((snapshot["effort"].clone(), snapshot["fast"].clone()), (json!("low"), json!(true)));
    let fast_models = config(json!({ "presets": [high.clone()], "default": "mine", "fastModels": { "anthropic-oauth/claude-x": true } }));
    assert_eq!(model_bootstrap_from_config(&fast_models).unwrap()["fast"], json!(true));
    let setting_off = config(json!({
        "presets": [high], "default": "mine",
        "fastModels": { "anthropic-oauth/claude-x": true },
        "modelSettings": { "anthropic-oauth/claude-x": { "fast": false } },
    }));
    assert_eq!(model_bootstrap_from_config(&setting_off).unwrap()["fast"], json!(false));
    // A nested agent document is read when it holds the providers; a numeric default indexes the effective list.
    let nested = json!({ "agent": { "agent": { "providers": { "p": {} }, "presets": [preset("a", "m1"), preset("b", "m2")], "default": 1 } } });
    assert_eq!(model_bootstrap_from_config(&nested).unwrap()["model"], json!("m2"));
    let digits = json!({ "agent": { "presets": [preset("a", "m1"), preset("b", "m2")], "default": "0" } });
    assert_eq!(model_bootstrap_from_config(&digits).unwrap()["model"], json!("m1"));
    // Nothing usable: no agent, no default, an unknown default, an index past the list.
    for none in [
        json!({}),
        json!({ "agent": null }),
        config(json!({ "presets": [preset("a", "m")] })),
        config(json!({ "default": "" })),
        config(json!({ "default": "ghost" })),
        config(json!({ "default": 4000 })),
    ] {
        assert_eq!(model_bootstrap_from_config(&none), None, "{none}");
    }
}

// linux-input-access.test.mjs

struct FakeMachine {
    platform: &'static str,
    access: AtomicBool,
    device: bool,
    status: PkexecStatus,
    grants_access: bool,
    pkexec_runs: AtomicUsize,
    waits: AtomicUsize,
}

impl FakeMachine {
    fn new(status: PkexecStatus) -> Arc<Self> {
        Arc::new(Self {
            platform: "linux",
            access: AtomicBool::new(false),
            device: true,
            status,
            grants_access: true,
            pkexec_runs: AtomicUsize::new(0),
            waits: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl InputAccessProbe for FakeMachine {
    fn platform(&self) -> &'static str {
        self.platform
    }

    fn can_access(&self) -> bool {
        self.access.load(Ordering::SeqCst)
    }

    fn device_exists(&self) -> bool {
        self.device
    }

    async fn run_pkexec(&self, _script: &str) -> PkexecStatus {
        self.pkexec_runs.fetch_add(1, Ordering::SeqCst);
        tokio::task::yield_now().await;
        if self.status == PkexecStatus::Exit(0) && self.grants_access {
            self.access.store(true, Ordering::SeqCst);
        }
        self.status
    }

    async fn wait(&self, _millis: u64) {
        self.waits.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn the_privileged_script_holds_constants_only() {
    let script = install_script();
    assert!(script.starts_with("set -e\nprintf '%s\\n' '# Mixdog Computer Use: grant"));
    assert!(script.contains("> /etc/udev/rules.d/70-mixdog-uinput.rules\n"));
    assert!(script.contains("'uinput' > /etc/modules-load.d/mixdog-uinput.conf\n"));
    assert!(script.ends_with("udevadm settle --timeout=5"));
}

// conversation-import-progress.test.mjs

struct Jobs {
    jobs: Mutex<Vec<Value>>,
    published: Mutex<Vec<Value>>,
    fail: AtomicBool,
}

#[async_trait]
impl ImportJobSource for Jobs {
    async fn fetch_jobs(&self) -> Result<Vec<Value>, String> {
        if self.fail.load(Ordering::SeqCst) { Err("down".to_owned()) } else { Ok(self.jobs.lock().unwrap().clone()) }
    }

    fn publish(&self, event: &str, job: &Value) {
        assert_eq!(event, "conversation-import-progress");
        self.published.lock().unwrap().push(job.clone());
    }
}

fn job(id: &str, seq: u64, state: &str, processed: u64) -> Value {
    json!({ "jobId": id, "seq": seq, "state": state, "processed": processed })
}

#[test]
fn a_stamp_reads_a_missing_field_as_undefined() {
    assert_eq!(template_text(None), "undefined");
    assert_eq!(template_text(Some(&json!(null))), "null");
    assert_eq!(template_text(Some(&json!(7))), "7");
    assert!(is_job_active(&job("a", 1, "stopping", 0)));
    assert!(!is_job_active(&job("a", 1, "failed", 0)));
}

// network-watch.test.mjs

#[test]
fn the_network_signature_lists_external_addresses_in_order() {
    assert_eq!(network_signature(&[("wifi", "10.0.0.2", false), ("lo", "127.0.0.1", true), ("eth", "192.168.1.5", false)]), "eth:192.168.1.5|wifi:10.0.0.2");
    assert_eq!(network_signature(&[]), "");
}

#[test]
fn the_leg_redials_when_the_network_returns_or_changes_while_online() {
    let snapshot = |online: bool, signature: &str| NetworkSnapshot { online, signature: signature.to_owned() };
    assert!(!network_changed(&snapshot(true, "a"), &snapshot(true, "a")));
    assert!(network_changed(&snapshot(true, "a"), &snapshot(true, "b")));
    assert!(network_changed(&snapshot(false, ""), &snapshot(true, "a")));
    assert!(!network_changed(&snapshot(true, "a"), &snapshot(false, "")));
    assert!(!network_changed(&snapshot(false, "a"), &snapshot(false, "b")));
}

// login-shell-environment.test.mjs

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect()
}

#[test]
fn the_dump_between_the_marks_is_the_environment() {
    let dump = format!("motd chatter\0{LOGIN_ENV_MARK}\0PATH=/usr/bin:/opt/x\0EMPTY=\0WITH=EQ=ual\0=nokey\0junk\0{LOGIN_ENV_MARK}\0more chatter");
    assert_eq!(extract_login_shell_environment(&dump), Some(map(&[("PATH", "/usr/bin:/opt/x"), ("EMPTY", ""), ("WITH", "EQ=ual")])));
    // Until both marks arrived there is no environment.
    assert_eq!(extract_login_shell_environment(&format!("\0{LOGIN_ENV_MARK}\0PATH=/x\0")), None);
    assert_eq!(extract_login_shell_environment("nothing"), None);
}

#[test]
fn the_shell_wins_except_for_the_probe_electron_and_launcher_values() {
    let inherited = map(&[("PATH", "/usr/bin"), ("HOME", "/home/u"), ("MIXDOG_PROFILE", "/isolated"), ("SAME", "1")]);
    let shell = map(&[
        ("PATH", "/opt/bin:/usr/bin"),
        ("HOME", "/home/u"),
        ("MIXDOG_PROFILE", "/shell"),
        ("MIXDOG_NEW", "x"),
        ("ELECTRON_RUN_AS_NODE", "1"),
        ("PWD", "/tmp"),
        ("OLDPWD", "/"),
        ("SHLVL", "2"),
        ("_", "/usr/bin/env"),
        ("DISABLE_AUTO_UPDATE", "true"),
        ("SAME", "1"),
        ("OPENAI_API_KEY", "k"),
    ]);
    assert_eq!(login_shell_overrides(&inherited, &shell), map(&[("PATH", "/opt/bin:/usr/bin"), ("MIXDOG_NEW", "x"), ("OPENAI_API_KEY", "k")]));
}

#[test]
fn homebrew_directories_are_appended_never_prepended() {
    let exists = |dir: &str| dir == "/opt/homebrew/bin" || dir == "/usr/local/bin";
    assert_eq!(
        with_homebrew_path(Some("/usr/bin:/bin"), exists),
        ("/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin".to_owned(), vec!["/opt/homebrew/bin".to_owned(), "/usr/local/bin".to_owned()])
    );
    // A directory already there stays where the user put it; an empty component is kept verbatim.
    assert_eq!(
        with_homebrew_path(Some("/usr/local/bin::/bin"), exists),
        ("/usr/local/bin::/bin:/opt/homebrew/bin".to_owned(), vec!["/opt/homebrew/bin".to_owned()])
    );
    assert_eq!(with_homebrew_path(None, exists).0, "/opt/homebrew/bin:/usr/local/bin");
    assert_eq!(with_homebrew_path(Some("/usr/bin"), |_| false), ("/usr/bin".to_owned(), vec![]));
}

#[test]
fn a_windows_launch_skips_the_read_and_a_spent_budget_records_a_timeout() {
    assert_eq!(read_login_shell_environment("win32", Some(vec!["/bin/zsh".to_owned()]), LOGIN_SHELL_READ_BUDGET), LoginShellRead::default());
    let read = read_login_shell_environment("linux", Some(vec!["/bin/zsh".to_owned(), "/bin/sh".to_owned()]), Duration::ZERO);
    assert_eq!(read.environment, None);
    assert_eq!(read.failures, vec![LoginShellFailure { shell: "/bin/zsh".to_owned(), reason: "timeout".to_owned() }]);
}

#[test]
fn every_method_of_the_service_is_listed_once() {
    let mut names = METHODS.to_vec();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), METHODS.len());
    assert!(METHODS.iter().all(|name| name.starts_with("desktop/")));
}

// the JavaScript edges of the ported rules

#[test]
fn base64_padding_follows_the_regex_and_buffer_from() {
    let decode = |body: &str| required_attachment_file(&json!(format!("data:text/plain;base64,{body}")), &Value::Null).map(|(bytes, _, _)| bytes);
    // White space may sit among the digits and after the padding.
    assert_eq!(decode("aGVs\nbG8=  ").unwrap(), b"hello");
    // Nothing but white space may follow a `=`, and three of them are refused.
    assert!(decode("aGVsbG8= =").is_err());
    assert!(decode("aGVsbG8===").is_err());
    assert!(decode("aGVsbG8=x").is_err());
    // Unpadded and over-padded input decodes as `Buffer.from` does; a lone trailing digit is ignored.
    assert_eq!(decode("aGVsbG8").unwrap(), b"hello");
    assert_eq!(decode("aGk==").unwrap(), b"hi");
    assert_eq!(decode("aGVsbG8hx").unwrap(), b"hello!");
}

#[test]
fn an_empty_providers_array_still_selects_the_nested_agent_document() {
    let preset = json!({ "id": "n", "provider": "p", "model": "nested-model" });
    let outer = json!({ "id": "o", "provider": "p", "model": "outer-model" });
    let config = |providers: Value| json!({ "agent": { "presets": [outer.clone()], "default": "o", "agent": { "providers": providers, "presets": [preset.clone()], "default": "n" } } });
    // `[]` and `{}` are truthy in JavaScript; `0`, `""` and `null` are not.
    for providers in [json!([]), json!({}), json!(["x"])] {
        assert_eq!(model_bootstrap_from_config(&config(providers.clone())).unwrap()["model"], json!("nested-model"), "{providers}");
    }
    for providers in [json!(0), json!(""), json!(null), json!(false)] {
        assert_eq!(model_bootstrap_from_config(&config(providers.clone())).unwrap()["model"], json!("outer-model"), "{providers}");
    }
}

#[test]
fn an_interface_that_joins_without_a_route_change_is_a_network_change() {
    let routes = [("route4", "192.168.1.5")];
    let wired = ("eth0".to_owned(), "192.168.1.5".to_owned(), false);
    let loopback = ("lo".to_owned(), "127.0.0.1".to_owned(), true);
    let before = snapshot_of(&routes, &[wired.clone(), loopback.clone()]);
    assert!(before.online);
    assert!(!network_changed(&before, &snapshot_of(&routes, &[loopback.clone(), wired.clone()])), "the order of the list is not a change");
    let vpn = ("tun0".to_owned(), "10.8.0.2".to_owned(), false);
    assert!(network_changed(&before, &snapshot_of(&routes, &[wired.clone(), loopback.clone(), vpn])), "a new adapter with the route unchanged");
    assert!(
        !network_changed(&before, &snapshot_of(&routes, &[wired, loopback, ("lo0".to_owned(), "::1".to_owned(), true)])),
        "a loopback address is not external"
    );
    assert!(!snapshot_of(&[], &[("eth0".to_owned(), "169.254.1.1".to_owned(), false)]).online, "interfaces alone do not make the machine online");
}

#[test]
fn the_machine_lists_its_interface_addresses() {
    // Whatever the machine has, the list is read without failing and a loopback address is never counted as external.
    let signature = snapshot_of(&[], &interface_addresses()).signature;
    assert!(!signature.contains("127.0.0.1"));
}

struct FakeImport {
    jobs: Mutex<Vec<Value>>,
}

#[async_trait]
impl DomainService for FakeImport {
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        Ok(Reply::Value(match req.method.as_str() {
            "import/startConversationImport" => job("a", 1, "running", 0),
            "import/getConversationImportJobs" => json!({ "jobs": self.jobs.lock().unwrap().clone() }),
            _ => json!({ "sessions": [] }),
        }))
    }

    fn methods(&self) -> &'static [&'static str] {
        &["import/startConversationImport", "import/getConversationImportJobs", "import/listImportableConversations"]
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

#[test]
fn the_launcher_adopts_the_shell_overrides_and_on_a_mac_the_homebrew_directories() {
    let inherited = map(&[("PATH", "/usr/bin"), ("HOME", "/home/u")]);
    let read =
        || LoginShellRead { environment: Some(map(&[("PATH", "/opt/x:/usr/bin"), ("HOME", "/home/u"), ("PWD", "/tmp"), ("TOKEN", "t")])), failures: vec![] };
    let brew = |dir: &str| dir == "/opt/homebrew/bin";
    // Linux: the overrides only. The probe's own PWD and an unchanged HOME are not set.
    let linux = login_shell_adoption("linux", read(), &inherited, brew);
    assert_eq!((linux.set.clone(), linux.adopted, linux.changed_count), (map(&[("PATH", "/opt/x:/usr/bin"), ("TOKEN", "t")]), true, 2));
    assert!(linux.homebrew_path_added.is_empty());
    // macOS: Homebrew is appended to the PATH the shell chose.
    let mac = login_shell_adoption("darwin", read(), &inherited, brew);
    assert_eq!(mac.set["PATH"], "/opt/x:/usr/bin:/opt/homebrew/bin");
    assert_eq!((mac.changed_count, mac.homebrew_path_added), (2, vec!["/opt/homebrew/bin".to_owned()]));
    // No shell answered: nothing is set from it, the failures are reported, and a mac still gets Homebrew on the inherited PATH.
    let failure = LoginShellFailure { shell: "/bin/zsh".to_owned(), reason: "timeout".to_owned() };
    let none = login_shell_adoption("darwin", LoginShellRead { environment: None, failures: vec![failure.clone()] }, &inherited, brew);
    assert_eq!((none.adopted, none.failures, none.set), (false, vec![failure], map(&[("PATH", "/usr/bin:/opt/homebrew/bin")])));
    assert_eq!(login_shell_adoption("win32", read(), &inherited, brew), LoginShellAdoption::default());
}

fn service(dir: &Path, attachments: HashMap<String, Vec<u8>>) -> DesktopResidualBService {
    let mut service = DesktopResidualBService::new(Arc::new(Host(attachments)), Arc::new(Local), &mixdog_rt::testing::tokens(), dir.to_path_buf());
    service.temp = dir.join("temp");
    service
}
#[tokio::test]
async fn the_thumbnail_method_reads_the_store_by_content_hash() {
    let dir = tempfile::tempdir().unwrap();
    let id = hex_of(&[0xab; 32]);
    let service = service(dir.path(), HashMap::from([(id.clone(), jpeg(64, 64))]));
    let ask = |params: Value| value(&service, request("desktop/attachment/thumbnail", params, None));
    assert!(ask(json!({ "attachmentRef": id })).await.unwrap()["dataUrl"].as_str().unwrap().starts_with("data:image/jpeg;base64,"));
    assert_eq!(ask(json!({ "attachmentRef": hex_of(&[2; 32]) })).await.unwrap(), json!({ "dataUrl": null }));
    for bad in [json!("../x"), json!(7), json!(id.to_uppercase())] {
        assert_eq!(ask(json!({ "attachmentRef": bad })).await.unwrap(), json!({ "dataUrl": null }));
    }
}
// launch-version.test.mjs

#[tokio::test]
async fn a_launch_is_recorded_and_an_update_announced_until_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("last-launch-version");
    let service = service(dir.path(), HashMap::new());
    let path = file.to_string_lossy().into_owned();
    let record = |version: &str, argv: &[&str]| {
        let params = json!({ "path": path, "version": version, "argv": argv });
        value(&service, request("desktop/launchVersion/record", params, None))
    };
    let announce = |reply: Value| reply["announce"].as_bool().unwrap();
    let stored = || std::fs::read_to_string(&file).unwrap();

    // No record: a fresh install announces nothing; a relaunch after an update (`--updated`) announces.
    assert!(!announce(record("1.0.0", &[]).await.unwrap()));
    assert_eq!(stored(), "{\"lastLaunched\":\"1.0.0\"}\n");
    assert!(!announce(record("1.0.0", &["--updated"]).await.unwrap()));
    // A strictly newer version announces and keeps announcing until acknowledged.
    assert!(announce(record("1.1.0", &[]).await.unwrap()));
    assert_eq!(stored(), "{\"lastLaunched\":\"1.1.0\",\"pendingAnnouncement\":\"1.1.0\"}\n");
    assert!(announce(record("1.1.0", &[]).await.unwrap()));
    let ack = |version: &str| value(&service, request("desktop/launchVersion/acknowledge", json!({ "path": path, "version": version }), None));
    ack("9.9.9").await.unwrap();
    assert!(stored().contains("pendingAnnouncement"));
    ack("1.1.0").await.unwrap();
    assert_eq!(stored(), "{\"lastLaunched\":\"1.1.0\"}\n");
    assert!(!announce(record("1.1.0", &[]).await.unwrap()));
    // A downgrade announces nothing and is recorded.
    assert!(!announce(record("1.0.5", &[]).await.unwrap()));
    assert_eq!(stored(), "{\"lastLaunched\":\"1.0.5\"}\n");
    // The first form of the record (the bare version) reads as that launch.
    std::fs::write(&file, "v1.0.5\n").unwrap();
    assert!(announce(record("1.2.0", &[]).await.unwrap()));
    // A crash-emptied or junk record is no record: nothing is announced for it.
    for junk in ["\0\0\0", "", "   ", "{\"lastLaunched\":", "banana"] {
        std::fs::write(&file, junk).unwrap();
        assert!(!announce(record("1.2.0", &[]).await.unwrap()), "{junk:?}");
        assert_eq!(stored(), "{\"lastLaunched\":\"1.2.0\"}\n");
    }
    // A record the launch cannot write is reported, not raised. (Windows retries the write over a directory for seconds, over a
    // read-only file not at all.)
    let blocked = dir.path().join("blocked");
    if cfg!(windows) {
        std::fs::write(&blocked, "").unwrap();
        mixdog_testkit::set_readonly(&blocked, true);
    } else {
        std::fs::create_dir(&blocked).unwrap();
    }
    let reply = value(&service, request("desktop/launchVersion/record", json!({ "path": blocked, "version": "1.0.0" }), None)).await.unwrap();
    assert_eq!(reply["announce"], json!(false));
    assert!(reply["writeError"].is_string());
}
#[tokio::test]
async fn the_model_bootstrap_method_reads_the_config_file() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), HashMap::new());
    let ask = || value(&service, request("desktop/modelBootstrap/read", json!({}), None));
    assert_eq!(ask().await.unwrap(), json!({ "snapshot": null }));
    std::fs::write(dir.path().join("mixdog-config.json"), "not json").unwrap();
    assert_eq!(ask().await.unwrap(), json!({ "snapshot": null }));
    std::fs::write(dir.path().join("mixdog-config.json"), json!({ "agent": { "presets": [preset("p", "m")], "default": "p" } }).to_string()).unwrap();
    assert_eq!(ask().await.unwrap()["snapshot"]["model"], json!("m"));
}
// native-runtime-cache-gc.test.mjs and user-file-write.test.mjs

#[tokio::test]
async fn a_superseded_native_cache_is_removed_and_the_others_stay() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["graph-bin", "spawn-bin", "patch-bin"] {
        std::fs::create_dir_all(dir.path().join(name).join("1.0")).unwrap();
        std::fs::write(dir.path().join(name).join("1.0").join("tool"), "x").unwrap();
    }
    let service = service(dir.path(), HashMap::new());
    let reply = value(&service, request("desktop/nativeToolCache/gc", json!({ "bundledKinds": ["graph", "graph", "bogus", "supervisor", "patch"] }), None))
        .await
        .unwrap();
    assert_eq!(reply, json!({ "removed": ["graph", "supervisor", "patch"], "failed": [] }));
    assert!(!dir.path().join("graph-bin").exists() && !dir.path().join("patch-bin").exists());
    assert!(dir.path().join("spawn-bin").join("1.0").join("tool").exists());
}
#[tokio::test]
async fn a_user_file_is_rewritten_in_place_or_created() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path(), HashMap::new());
    let write = |params: Value| value(&service, request("desktop/userFile/write", params, None));
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "a much longer old content").unwrap();
    assert_eq!(write(json!({ "path": file, "text": "short" })).await.unwrap(), json!({ "bytes": 5 }));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "short");
    write(json!({ "path": file, "dataBase64": "AAEC" })).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), [0, 1, 2]);
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    let created = dir.path().join("sub").join("new.txt");
    write(json!({ "path": created, "text": "fresh" })).await.unwrap();
    assert_eq!(std::fs::read_to_string(&created).unwrap(), "fresh");
    assert!(write(json!({ "path": file })).await.is_err());
    assert!(write(json!({ "path": file, "text": "a", "dataBase64": "AA==" })).await.is_err());
    assert!(write(json!({ "path": file, "dataBase64": "***" })).await.is_err());
    // A symlink stays a link: its target is written.
    #[cfg(unix)]
    {
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        write(json!({ "path": link, "text": "via link" })).await.unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "via link");
    }
}
#[tokio::test]
async fn the_uinput_rule_is_installed_once_and_only_when_needed() {
    let ask = |machine: &Arc<FakeMachine>| {
        let machine = Arc::clone(machine);
        async move { InputAccessRequests::default().request(machine, mixdog_rt::testing::tokens().durability_io).await }
    };
    let mut other = FakeMachine::new(PkexecStatus::Exit(0));
    Arc::get_mut(&mut other).unwrap().platform = "darwin";
    assert_eq!(ask(&other).await, json!({ "ok": false, "reason": "failed" }));

    let ready = FakeMachine::new(PkexecStatus::Exit(0));
    ready.access.store(true, Ordering::SeqCst);
    assert_eq!(ask(&ready).await, json!({ "ok": true }));
    assert_eq!(ready.pkexec_runs.load(Ordering::SeqCst), 0);

    assert_eq!(ask(&FakeMachine::new(PkexecStatus::Exit(0))).await, json!({ "ok": true }));
    assert_eq!(ask(&FakeMachine::new(PkexecStatus::Missing)).await["reason"], json!("pkexec_missing"));
    assert_eq!(ask(&FakeMachine::new(PkexecStatus::Exit(126))).await["reason"], json!("cancelled"));
    let failed = ask(&FakeMachine::new(PkexecStatus::Exit(3))).await;
    assert_eq!((failed["reason"].clone(), failed["exitCode"].clone()), (json!("failed"), json!(3)));

    // A clean exit that changed nothing: the access is rechecked a bounded number of times, then the cause is named.
    let mut stuck = FakeMachine::new(PkexecStatus::Exit(0));
    Arc::get_mut(&mut stuck).unwrap().grants_access = false;
    let relogin = ask(&stuck).await;
    assert_eq!((relogin["reason"].clone(), relogin["detail"].clone()), (json!("access_unavailable"), json!("relogin")));
    assert_eq!(stuck.waits.load(Ordering::SeqCst), RECHECK_ATTEMPTS);
    let mut no_module = FakeMachine::new(PkexecStatus::Exit(0));
    {
        let machine = Arc::get_mut(&mut no_module).unwrap();
        machine.grants_access = false;
        machine.device = false;
    }
    assert_eq!(ask(&no_module).await["detail"], json!("no-module"));
}
#[tokio::test]
async fn two_requests_in_flight_share_one_prompt() {
    let machine = FakeMachine::new(PkexecStatus::Exit(0));
    let requests = InputAccessRequests::default();
    let lane = mixdog_rt::testing::tokens().durability_io;
    let (first, second) = futures::join!(requests.request(machine.clone(), lane), requests.request(machine.clone(), lane));
    assert_eq!((first, second), (json!({ "ok": true }), json!({ "ok": true })));
    assert_eq!(machine.pkexec_runs.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn concurrent_requests_share_the_pending_lane_probe_without_holding_the_state_lock() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let full = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::DurabilityIo);
    let machine = FakeMachine::new(PkexecStatus::Exit(0));
    let requests = InputAccessRequests::default();
    let first = requests.request(machine.clone(), lane);
    let second = requests.request(machine.clone(), lane);
    futures::pin_mut!(first, second);
    assert!(futures::poll!(&mut first).is_pending());
    assert!(futures::poll!(&mut second).is_pending());
    assert!(requests.in_flight.try_lock().is_ok(), "no state lock may span the lane wait");
    assert_eq!(machine.pkexec_runs.load(Ordering::SeqCst), 0, "a queued probe is not a permission denial");
    drop(full);
    let (first, second) = futures::join!(first, second);
    assert_eq!((first, second), (json!({ "ok": true }), json!({ "ok": true })));
    assert_eq!(machine.pkexec_runs.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn a_probe_lane_failure_never_starts_an_authorization_prompt() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let _refused = mixdog_rt::testing::refuse_jobs_on_this_thread();
    let machine = FakeMachine::new(PkexecStatus::Exit(0));
    assert_eq!(InputAccessRequests::default().request(machine.clone(), lane).await, json!({ "ok": false, "reason": "failed" }));
    assert_eq!(machine.pkexec_runs.load(Ordering::SeqCst), 0);
}
#[tokio::test(start_paused = true)]
async fn a_changed_job_is_published_once_and_polled_while_it_runs() {
    // The poll runs as a mixdog-rt task: the test backend must be installed.
    mixdog_rt::testing::tokens();
    let source = Arc::new(Jobs { jobs: Mutex::new(vec![]), published: Mutex::new(vec![]), fail: AtomicBool::new(false) });
    let progress = ImportProgress::new(source.clone(), Duration::from_millis(20));
    let published = || source.published.lock().unwrap().len();

    progress.observe("somethingElse", &job("a", 1, "running", 0));
    progress.observe("startConversationImport", &json!({ "noJobId": true }));
    assert_eq!(published(), 0);
    progress.observe("startConversationImport", &job("a", 1, "running", 0));
    progress.observe("cancelConversationImport", &job("a", 1, "running", 0));
    assert_eq!(published(), 1, "an unchanged stamp is not published again");
    progress.observe("getConversationImportJobs", &json!({ "jobs": [job("a", 2, "running", 5), job("b", 1, "done", 9), "junk"] }));
    assert_eq!(published(), 3, "every job of a list is published, the finished one too");

    // The poll picks up the runtime's next state of the running job and stops once nothing runs.
    *source.jobs.lock().unwrap() = vec![job("a", 3, "done", 10), job("b", 1, "done", 9)];
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(published(), 4);
    assert_eq!(source.published.lock().unwrap().last().unwrap()["state"], json!("done"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(published(), 4);

    // After a dispose, nothing more is published.
    progress.dispose();
    progress.observe("startConversationImport", &job("c", 1, "running", 0));
    assert_eq!(published(), 4);
}
#[tokio::test(start_paused = true)]
async fn the_watcher_fires_on_a_change_and_stops() {
    // The poll runs as a mixdog-rt task: the test backend must be installed.
    mixdog_rt::testing::tokens();
    let current = Arc::new(Mutex::new(NetworkSnapshot { online: true, signature: "a".to_owned() }));
    let fired = Arc::new(AtomicUsize::new(0));
    let watcher = NetworkWatcher::start(
        Duration::from_millis(10),
        {
            let current = Arc::clone(&current);
            Arc::new(move || current.lock().unwrap().clone())
        },
        {
            let fired = Arc::clone(&fired);
            Arc::new(move || {
                fired.fetch_add(1, Ordering::SeqCst);
            })
        },
    );
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(fired.load(Ordering::SeqCst), 0);
    current.lock().unwrap().signature = "b".to_owned();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(fired.load(Ordering::SeqCst), 1);
    watcher.stop();
    current.lock().unwrap().signature = "c".to_owned();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(fired.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn a_poll_publishes_every_row_and_a_null_row_fails_the_read() {
    mixdog_rt::testing::tokens();
    let source = Arc::new(Jobs { jobs: Mutex::new(vec![]), published: Mutex::new(vec![]), fail: AtomicBool::new(false) });
    let progress = ImportProgress::new(source.clone(), Duration::from_millis(20));
    // A row that is not a job is published like any other (`jobs.map(emit)` does not test `isJob`); the number after it has the same
    // key (no `jobId`) and the same stamp (`undefined:undefined:undefined`), so it is not published again. The rows after a `null` are not.
    assert_eq!(progress.emit_rows(&[job("a", 1, "done", 1), json!({ "noJobId": true }), json!(7)]), Some(false));
    assert_eq!(source.published.lock().unwrap().len(), 2);
    assert_eq!(progress.emit_rows(&[job("a", 2, "running", 1), Value::Null, job("b", 1, "running", 0)]), None);
    assert_eq!(source.published.lock().unwrap().len(), 3, "the row before the null was published, the one after it was not");
    assert_eq!(progress.emit_rows(&[job("b", 1, "stopping", 0)]), Some(true));
}
#[tokio::test(start_paused = true)]
async fn the_import_service_announces_the_progress_of_its_jobs() {
    mixdog_rt::testing::tokens();
    let inner = Arc::new(FakeImport { jobs: Mutex::new(vec![]) });
    let heard: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&heard);
    let service = ImportProgressService::new(inner.clone(), Arc::new(move |event, job| sink.lock().unwrap().push((event.to_owned(), job.clone()))));
    assert_eq!(service.methods(), inner.methods());

    // The answer is passed on untouched; the running job it carries is announced once and then followed through the service's own list.
    let call = |method: &'static str| {
        service.call(CoreRequest { method: Method(method), params: json!({}), op: None, ctx: mixdog_core_api::CallContext::internal("test") })
    };
    let Reply::Value(answer) = call("import/startConversationImport").await.unwrap() else { panic!("a value") };
    assert_eq!(answer, job("a", 1, "running", 0));
    assert_eq!(heard.lock().unwrap().len(), 1);
    assert_eq!(heard.lock().unwrap()[0].0, "conversation-import-progress");
    // A method that is not a job call announces nothing.
    call("import/listImportableConversations").await.unwrap();
    assert_eq!(heard.lock().unwrap().len(), 1);

    *inner.jobs.lock().unwrap() = vec![job("a", 2, "done", 7)];
    tokio::time::sleep(Duration::from_millis(CONVERSATION_IMPORT_POLL_MS + 400)).await;
    let heard = heard.lock().unwrap();
    assert_eq!(heard.len(), 2, "the poll announced the finished snapshot");
    assert_eq!(heard[1].1["state"], json!("done"));
}
