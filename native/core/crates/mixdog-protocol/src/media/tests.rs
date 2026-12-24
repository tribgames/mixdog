//! The table and the probe over the smallest file of each container, built here byte by byte.

use std::io::Cursor;

use super::*;

fn canonical(mime: &str) -> Option<&'static str> {
    media_format(mime).map(|format| format.mime)
}

fn probe(bytes: &[u8], filename: &str) -> (Option<&'static str>, Option<f64>) {
    let facts = probe_media(Cursor::new(bytes), "", filename);
    (facts.map(|facts| facts.format.mime), facts.and_then(|facts| facts.seconds))
}

#[track_caller]
fn assert_probe(bytes: &[u8], filename: &str, mime: &str, seconds: f64) {
    let (format, length) = probe(bytes, filename);
    assert_eq!(format, Some(mime));
    assert!(length.is_some_and(|length| (length - seconds).abs() < 0.01), "{length:?} is not {seconds}");
}

fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&id[..], &u32::try_from(body.len()).unwrap().to_le_bytes(), body].concat()
}

/// 8 kHz mono 16-bit silence.
fn wav(seconds: u32) -> Vec<u8> {
    let rate = 8000_u32;
    let format = [&[1, 0, 1, 0][..], &rate.to_le_bytes(), &(rate * 2).to_le_bytes(), &[2, 0, 16, 0]].concat();
    let body = [b"WAVE".to_vec(), chunk(b"fmt ", &format), chunk(b"data", &vec![0; (rate * 2 * seconds) as usize])].concat();
    chunk(b"RIFF", &body)
}

fn aiff() -> Vec<u8> {
    // 88,200 frames at 44,100 Hz, the rate as an 80-bit float.
    let common = [&[0, 1][..], &88_200_u32.to_be_bytes(), &[0, 16], &[0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]].concat();
    let body = [&b"AIFFCOMM"[..], &18_u32.to_be_bytes(), &common].concat();
    [&b"FORM"[..], &u32::try_from(body.len()).unwrap().to_be_bytes(), &body].concat()
}

fn flac() -> Vec<u8> {
    // Stream information: 44,100 Hz, 132,300 samples.
    let packed = (44_100_u64 << 44) | (15 << 36) | 132_300;
    [&b"fLaC"[..], &[0x80, 0, 0, 34], &[0; 10], &packed.to_be_bytes(), &[0; 16]].concat()
}

fn ogg_page(flags: u8, granule: u64, serial: u32, body: &[u8]) -> Vec<u8> {
    let lacing = u8::try_from(body.len()).unwrap();
    [&b"OggS"[..], &[0, flags], &granule.to_le_bytes(), &serial.to_le_bytes(), &[0; 8], &[1, lacing], body].concat()
}

fn opus_head() -> Vec<u8> {
    [&b"OpusHead"[..], &[1, 1], &312_u16.to_le_bytes(), &48_000_u32.to_le_bytes(), &[0; 3]].concat()
}

fn element(id: &[u8], body: &[u8]) -> Vec<u8> {
    [id, &[0x40 | u8::try_from(body.len() >> 8).unwrap(), (body.len() & 0xFF) as u8], body].concat()
}

fn matroska(doc_type: &[u8], tracks: &[u8], seconds: Option<f64>) -> Vec<u8> {
    let header = element(&[0x1A, 0x45, 0xDF, 0xA3], &element(&[0x42, 0x82], doc_type));
    let scale = element(&[0x2A, 0xD7, 0xB1], &1_000_000_u32.to_be_bytes());
    let duration = seconds.map(|seconds| element(&[0x44, 0x89], &(seconds * 1000.0).to_be_bytes())).unwrap_or_default();
    let entries: Vec<u8> = tracks.iter().flat_map(|kind| element(&[0xAE], &element(&[0x83], &[*kind]))).collect();
    let segment = [element(&[0x15, 0x49, 0xA9, 0x66], &[scale, duration].concat()), element(&[0x16, 0x54, 0xAE, 0x6B], &entries)].concat();
    [header, element(&[0x18, 0x53, 0x80, 0x67], &segment)].concat()
}

fn iso_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&(u32::try_from(body.len()).unwrap() + 8).to_be_bytes()[..], kind, body].concat()
}

/// `padding` bytes of media stand before the index, as a recorder writes it.
fn mp4(brand: &[u8; 4], tracks: &[&[u8; 4]], padding: usize) -> Vec<u8> {
    let header = [&[0; 12][..], &1000_u32.to_be_bytes(), &2500_u32.to_be_bytes(), &[0; 80]].concat();
    let track = |handler: &&[u8; 4]| {
        let handler = iso_box(b"hdlr", &[&[0; 8][..], &handler[..], &[0; 12]].concat());
        iso_box(b"trak", &iso_box(b"mdia", &handler))
    };
    let movie = std::iter::once(iso_box(b"mvhd", &header)).chain(tracks.iter().map(track)).collect::<Vec<_>>().concat();
    [iso_box(b"ftyp", &[&brand[..], &[0; 4]].concat()), iso_box(b"mdat", &vec![0; padding]), iso_box(b"moov", &movie)].concat()
}

/// 44.1 kHz stereo 128 kbit/s MPEG-1 layer III frames, 417 bytes each.
fn mp3_frames(count: usize) -> Vec<u8> {
    let mut frame = vec![0; 417];
    frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
    frame.repeat(count)
}

/// 44.1 kHz mono AAC frames of 100 bytes, 1,024 samples each.
fn adts(count: usize) -> Vec<u8> {
    let mut frame = vec![0; 100];
    frame[..7].copy_from_slice(&[0xFF, 0xF1, 0x50, 0x40, 0x0C, 0x9F, 0xFC]);
    frame.repeat(count)
}

/// An MPEG-2 pack header whose clock reads `seconds`.
fn pack(seconds: u64) -> Vec<u8> {
    let ticks = seconds * 90_000;
    let clock = (1 << 38) | ((ticks >> 30) & 7) << 35 | 1 << 34 | ((ticks >> 15) & 0x7FFF) << 19 | 1 << 18 | (ticks & 0x7FFF) << 3 | 1 << 2;
    [&[0, 0, 1, 0xBA][..], &clock.to_be_bytes()[3..], &[0; 5]].concat()
}

#[test]
fn an_alias_in_any_case_and_with_parameters_names_its_format() {
    for (mime, want) in [
        ("audio/x-wav", "audio/wav"),
        ("AUDIO/MP3", "audio/mpeg"),
        ("audio/x-m4a", "audio/mp4"),
        ("audio/webm;codecs=opus", "audio/webm"),
        ("audio/opus", "audio/ogg"),
        ("video/mov", "video/quicktime"),
        ("video/avi", "video/x-msvideo"),
    ] {
        assert_eq!(canonical(mime), Some(want), "{mime}");
    }
    for mime in ["", "audio", "image/png", "application/pdf", "audio/midi"] {
        assert_eq!(canonical(mime), None, "{mime}");
    }
}

#[test]
fn every_name_of_the_table_belongs_to_one_format() {
    let mut mimes: Vec<&str> = MEDIA_FORMATS.iter().flat_map(|format| std::iter::once(format.mime).chain(format.aliases.iter().copied())).collect();
    let mut extensions: Vec<&str> = MEDIA_FORMATS.iter().flat_map(|format| format.extensions).copied().collect();
    let count = (mimes.len(), extensions.len());
    mimes.sort_unstable();
    mimes.dedup();
    extensions.sort_unstable();
    extensions.dedup();
    assert_eq!((mimes.len(), extensions.len()), count);
    assert_eq!(media_format_of_name("My.Clip.MKV").map(|format| format.mime), Some("video/x-matroska"));
    assert_eq!(media_format_of_name("notes.txt"), None);
    assert_eq!(media_format_of_name("mp3"), None);
}

#[test]
fn a_format_saves_under_its_own_extension_and_sound_may_keep_its_containers() {
    let format = |mime| media_format(mime).unwrap();
    assert_eq!((format("audio/mpeg").extension(), format("audio/3gpp").extension(), format("video/quicktime").extension()), ("mp3", "3gp", "mov"));
    assert!(format("audio/webm").names("WebM") && format("audio/3gpp").names("3gp") && format("audio/mp4").names("mp4"));
    assert!(!format("video/mp4").names("m4a") && !format("audio/wav").names("mp3") && !format("audio/wav").names(""));
    assert_eq!((format("audio/mpeg").description().as_str(), format("video/ogg").description().as_str()), ("MP3 audio", "OGG video"));
}

#[test]
fn each_container_states_its_format_and_length() {
    assert_probe(&wav(2), "a.wav", "audio/wav", 2.0);
    assert_probe(&aiff(), "a.aiff", "audio/aiff", 2.0);
    assert_probe(&flac(), "a.flac", "audio/flac", 3.0);
    let speech = [ogg_page(2, 0, 7, &opus_head()), ogg_page(4, 48_000 * 4 + 312, 7, &[0; 10])].concat();
    assert_probe(&speech, "a.opus", "audio/ogg", 4.0);
    assert_probe(&mp3_frames(100), "a.mp3", "audio/mpeg", 100.0 * 1152.0 / 44_100.0);
    assert_probe(&adts(50), "a.aac", "audio/aac", 50.0 * 1024.0 / 44_100.0);
    assert_probe(&mp4(b"M4A ", &[b"soun"], 0), "a.m4a", "audio/mp4", 2.5);
    assert_probe(&mp4(b"isom", &[b"soun", b"vide"], 0), "a.mp4", "video/mp4", 2.5);
    assert_probe(&mp4(b"qt  ", &[b"vide"], 0), "a.mov", "video/quicktime", 2.5);
    assert_probe(&mp4(b"3gp4", &[b"vide"], 0), "a.3gp", "video/3gpp", 2.5);
    assert_probe(&matroska(b"webm", &[1, 2], Some(6.5)), "a.webm", "video/webm", 6.5);
    assert_probe(&matroska(b"matroska", &[1], Some(6.5)), "a.mkv", "video/x-matroska", 6.5);
    let mut header = [0; 56];
    header[..4].copy_from_slice(&40_000_u32.to_le_bytes());
    header[16..20].copy_from_slice(&75_u32.to_le_bytes());
    let avi = chunk(b"RIFF", &[&b"AVI "[..], &chunk(b"LIST", &[&b"hdrl"[..], &chunk(b"avih", &header)].concat())].concat());
    assert_probe(&avi, "a.avi", "video/x-msvideo", 3.0);
    assert_probe(&[pack(1), vec![0; 200], pack(9)].concat(), "a.mpg", "video/mpeg", 8.0);
    let flv = [&b"FLV\x01\x05\0\0\0\x09\0\0\0\0onMetaData\0\x08duration\0"[..], &12.5_f64.to_be_bytes()].concat();
    assert_probe(&flv, "a.flv", "video/x-flv", 12.5);
}

#[test]
fn a_wmv_is_told_from_a_wma_by_its_video_stream() {
    let head = [0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C];
    let properties = [0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65];
    let video = [0xC0, 0xEF, 0x19, 0xBC, 0x4D, 0x5B, 0xCF, 0x11, 0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B];
    let sound = [&head[..], &[0; 14], &properties, &[0; 48], &80_000_000_u64.to_le_bytes(), &[0; 8], &3000_u64.to_le_bytes(), &[0; 16]].concat();
    assert_eq!(probe(&sound, "a.wmv"), (None, None));
    assert_probe(&[&sound[..], &video].concat(), "a.wmv", "video/x-ms-wmv", 5.0);
}

#[test]
fn a_shared_container_is_audio_or_video_by_its_tracks_else_by_what_the_file_is_called() {
    assert_eq!(probe(&matroska(b"webm", &[2], None), "voice.webm"), (Some("audio/webm"), None));
    assert_eq!(probe(&mp4(b"isom", &[b"soun"], 0), "talk.mp4").0, Some("audio/mp4"));
    let theora = [ogg_page(2, 0, 1, b"\x80theora"), ogg_page(2, 0, 7, &opus_head())].concat();
    assert_eq!(probe(&theora, "a.ogg").0, Some("video/ogg"));

    // No track in reach: the name, and for an extension both kinds share the declared type first.
    let named = |mime: &str, filename: &str, head: &[u8]| identify_media(mime, filename, head).map(|format| format.mime);
    let webm = matroska(b"webm", &[], None);
    assert_eq!(named("", "a.webm", &webm), Some("video/webm"));
    assert_eq!(named("audio/webm;codecs=opus", "a.webm", &webm), Some("audio/webm"));
    let head = &mp4(b"isom", &[b"soun"], 4000)[..64];
    assert_eq!(named("", "a.m4a", head), Some("audio/mp4"));
    assert_eq!(named("", "a.mp4", head), Some("video/mp4"));
    assert_eq!(named("audio/x-wav", "", &[]), Some("audio/wav"), "with no bytes the name and type decide");
}

#[test]
fn the_bytes_outrank_a_wrong_extension_and_type() {
    assert_probe(&wav(1), "song.mp3", "audio/wav", 1.0);
    let sound = probe_media(Cursor::new(mp3_frames(4)), "video/mp4", "film.mp4").map(|facts| facts.format.mime);
    assert_eq!(sound, Some("audio/mpeg"));
    for other in [&b"%PDF-1.7 and so on"[..], b"plain text", b"\x89PNG\r\n\x1a\n", b"PK\x03\x04", b"RIFF\0\0\0\0WEBPVP8 "] {
        assert_eq!(probe(other, "song.mp3"), (None, None));
    }
    assert_eq!(probe(&mp4(b"heic", &[], 0), "a.mp4").0, None);
}

#[test]
fn an_index_behind_the_media_and_a_large_tag_are_reached_without_reading_the_file() {
    struct Counted {
        file: Cursor<Vec<u8>>,
        read: usize,
    }
    impl std::io::Read for Counted {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let count = self.file.read(buffer)?;
            self.read += count;
            Ok(count)
        }
    }
    impl std::io::Seek for Counted {
        fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
            self.file.seek(to)
        }
    }
    let mut film = Counted { file: Cursor::new(mp4(b"isom", &[b"vide"], 5_000_000)), read: 0 };
    let facts = probe_media(&mut film, "", "a.mp4").unwrap();
    assert_eq!((facts.format.mime, facts.seconds), ("video/mp4", Some(2.5)));
    assert!(film.read < 200_000, "{} bytes read", film.read);

    // A 300,000-byte ID3v2 tag, its length in four 7-bit digits.
    let tag = [&b"ID3\x04\0\0"[..], &[0, 18, 39, 96], &vec![0; 300_000]].concat();
    assert_probe(&[tag, mp3_frames(100)].concat(), "a.mp3", "audio/mpeg", 100.0 * 1152.0 / 44_100.0);
}

#[test]
fn a_length_the_header_does_not_state_is_unknown_and_a_counted_mp3_is_exact() {
    assert_eq!(probe(&matroska(b"webm", &[2], None), "a.webm").1, None);
    assert_eq!(probe(&[0, 0, 1, 0xB3, 0, 0, 0, 0], "a.mpg"), (Some("video/mpeg"), None));
    let mut counted = mp3_frames(2);
    counted[36..40].copy_from_slice(b"Xing");
    counted[40..44].copy_from_slice(&1_u32.to_be_bytes());
    counted[44..48].copy_from_slice(&1000_u32.to_be_bytes());
    assert_probe(&counted, "a.mp3", "audio/mpeg", 1000.0 * 1152.0 / 44_100.0);
    // Every cut of a file ends in an answer, never a panic.
    for whole in [wav(1), aiff(), flac(), mp4(b"isom", &[b"soun"], 9), matroska(b"webm", &[1], Some(1.0)), mp3_frames(3), adts(3), pack(3)] {
        for end in 0..whole.len().min(600) {
            let _ = probe(&whole[..end], "a.mp4");
        }
    }
}
