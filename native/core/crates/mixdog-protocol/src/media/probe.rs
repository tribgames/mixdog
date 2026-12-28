//! Which format a file is and how many seconds it runs, from its headers.

use std::io::Cursor;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;

use super::MediaFormat;
use super::MediaKind;
use super::media_format;
use super::media_format_of_name;

/// What one read takes from the start, and from the end, of a file.
const WINDOW: usize = 64 * 1024;
/// The boxes or chunks one level of a container is walked through before the walk gives up.
const MAX_CHUNKS: usize = 1024;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct MediaFacts {
    pub format: &'static MediaFormat,
    /// `None` when the headers do not state it. An estimate for a constant-rate MP3 without a frame count and for AAC.
    pub seconds: Option<f64>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Iso {
    Mp4,
    M4a,
    QuickTime,
    ThreeGp,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Container {
    Wav,
    Aiff,
    Avi,
    Flac,
    Ogg,
    Ebml,
    Iso(Iso),
    /// An ID3v2 tag: MP3 unless what follows the tag is something else.
    Id3,
    Mp3,
    Adts,
    MpegProgram,
    MpegVideo,
    Flv,
    Asf,
}

const ASF_HEADER: [u8; 16] = [0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C];
const ASF_FILE_PROPERTIES: [u8; 16] = [0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65];
const ASF_VIDEO_STREAM: [u8; 16] = [0xC0, 0xEF, 0x19, 0xBC, 0x4D, 0x5B, 0xCF, 0x11, 0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B];

fn be(bytes: &[u8], at: usize, len: usize) -> Option<u64> {
    Some(bytes.get(at..at.checked_add(len)?)?.iter().fold(0, |value, byte| (value << 8) | u64::from(*byte)))
}

fn le(bytes: &[u8], at: usize, len: usize) -> Option<u64> {
    Some(bytes.get(at..at.checked_add(len)?)?.iter().rev().fold(0, |value, byte| (value << 8) | u64::from(*byte)))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn container_of(head: &[u8]) -> Option<Container> {
    let tag = |at: usize| head.get(at..at + 4);
    if matches!(tag(0), Some(b"RIFF" | b"RF64" | b"BW64")) {
        return match tag(8) {
            Some(b"WAVE") => Some(Container::Wav),
            Some(b"AVI ") => Some(Container::Avi),
            _ => None,
        };
    }
    if tag(0) == Some(b"FORM") {
        return matches!(tag(8), Some(b"AIFF" | b"AIFC")).then_some(Container::Aiff);
    }
    match tag(0)? {
        b"fLaC" => return Some(Container::Flac),
        b"OggS" => return Some(Container::Ogg),
        [0x1A, 0x45, 0xDF, 0xA3] => return Some(Container::Ebml),
        [0, 0, 1, 0xBA] => return Some(Container::MpegProgram),
        [0, 0, 1, 0xB3] => return Some(Container::MpegVideo),
        [b'F', b'L', b'V', 1] => return Some(Container::Flv),
        [b'I', b'D', b'3', _] => return Some(Container::Id3),
        _ => {}
    }
    if head.starts_with(&ASF_HEADER) {
        return Some(Container::Asf);
    }
    match tag(4) {
        Some(b"ftyp") => {
            let brand = tag(8).unwrap_or_default();
            return Some(Container::Iso(match brand {
                b"M4A " | b"M4B " => Iso::M4a,
                b"qt  " => Iso::QuickTime,
                _ if brand.starts_with(b"3g") => Iso::ThreeGp,
                // Still images in the same box layout.
                b"avif" | b"avis" | b"heic" | b"heix" | b"mif1" | b"msf1" | b"crx " => return None,
                _ => Iso::Mp4,
            }));
        }
        // A QuickTime file from before `ftyp`.
        Some(b"moov" | b"mdat" | b"wide") => return Some(Container::Iso(Iso::QuickTime)),
        _ => {}
    }
    if Mp3Frame::followed(head).is_some() {
        return Some(Container::Mp3);
    }
    let first = adts_frame(head)?;
    let next = head.get(first.length..);
    next.is_none_or(|next| next.len() < 7 || adts_frame(next).is_some()).then_some(Container::Adts)
}

/// The kind the caller's name for the file claims: its extension, then its declared type.
struct Claim<'a> {
    mime: &'a str,
    filename: &'a str,
}

impl Claim<'_> {
    fn formats(&self) -> impl Iterator<Item = &'static MediaFormat> {
        // `.webm` and `.3gp` are written for sound alone too, so a declared audio type is heard before them.
        let declared = media_format(self.mime);
        let by_name = media_format_of_name(self.filename);
        let shared = by_name.is_some_and(|format| matches!(format.mime, "video/webm" | "video/3gpp"));
        let order = if shared && declared.is_some_and(|format| format.kind == MediaKind::Audio) { [declared, by_name] } else { [by_name, declared] };
        order.into_iter().flatten()
    }

    fn kind(&self) -> Option<MediaKind> {
        self.formats().next().map(|format| format.kind)
    }

    fn says(&self, mime: &str) -> bool {
        self.formats().any(|format| format.mime == mime)
    }
}

fn iso_format(iso: Iso, tracks: Option<MediaKind>, claim: &Claim<'_>) -> Option<&'static MediaFormat> {
    let kind = match (tracks, iso) {
        (Some(kind), _) => kind,
        (None, Iso::M4a) => MediaKind::Audio,
        (None, _) => claim.kind().unwrap_or(MediaKind::Video),
    };
    media_format(match (kind, iso) {
        // A phone's `.m4a` recording may carry a 3GP brand.
        (MediaKind::Audio, Iso::ThreeGp) if !claim.says("audio/mp4") => "audio/3gpp",
        (MediaKind::Audio, _) => "audio/mp4",
        (MediaKind::Video, Iso::QuickTime) => "video/quicktime",
        (MediaKind::Video, Iso::ThreeGp) => "video/3gpp",
        (MediaKind::Video, _) => "video/mp4",
    })
}

struct File<R> {
    reader: R,
    len: u64,
    /// The first [`WINDOW`] bytes.
    head: Vec<u8>,
}

impl<R: Read + Seek> File<R> {
    fn open(mut reader: R) -> Option<Self> {
        let len = reader.seek(SeekFrom::End(0)).ok()?;
        let mut file = Self { reader, len, head: Vec::new() };
        file.head = file.window(0, WINDOW)?;
        Some(file)
    }

    /// Up to `len` bytes at `at`; empty past the end.
    fn window(&mut self, at: u64, len: usize) -> Option<Vec<u8>> {
        self.reader.seek(SeekFrom::Start(at)).ok()?;
        let mut bytes = Vec::with_capacity(len.min(usize::try_from(self.len.saturating_sub(at)).unwrap_or(len)));
        self.reader.by_ref().take(len as u64).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    }

    fn tail(&mut self) -> Option<Vec<u8>> {
        self.window(self.len.saturating_sub(WINDOW as u64), WINDOW)
    }
}

/// The format of a file from its name, its declared type and its first bytes; `None` when it is no audio or video file here.
/// With no bytes at hand (`head` empty) the name and the type are all there is to go by.
///
/// Give `head` a few KB at least: an MP4 whose index is not in it is told audio from video by its brand and name.
pub fn identify_media(mime: &str, filename: &str, head: &[u8]) -> Option<&'static MediaFormat> {
    if head.is_empty() {
        return Claim { mime, filename }.formats().next();
    }
    probe_media(Cursor::new(head), mime, filename).map(|facts| facts.format)
}

/// The format and length of the whole file behind `reader`. Reads headers only: at most a few 64 KB windows, seeking over the
/// rest.
pub fn probe_media<R: Read + Seek>(reader: R, mime: &str, filename: &str) -> Option<MediaFacts> {
    let claim = Claim { mime, filename };
    let mut file = File::open(reader)?;
    let (format, seconds) = match container_of(&file.head)? {
        Container::Wav => (media_format("audio/wav")?, wav_seconds(&mut file)),
        Container::Aiff => (media_format("audio/aiff")?, aiff_seconds(&mut file)),
        Container::Avi => (media_format("video/x-msvideo")?, avi_seconds(&file.head)),
        Container::Flac => (media_format("audio/flac")?, flac_seconds(&file.head)),
        Container::Ogg => ogg(&mut file)?,
        Container::Ebml => matroska(&file.head, &claim)?,
        Container::Iso(iso) => {
            let movie = Movie::read(&mut file);
            (iso_format(iso, movie.kind, &claim)?, movie.seconds)
        }
        Container::Id3 => tagged(&mut file)?,
        Container::Mp3 => (media_format("audio/mpeg")?, mp3_seconds(&mut file, 0)),
        Container::Adts => (media_format("audio/aac")?, adts_seconds(&file.head, file.len)),
        Container::MpegProgram => (media_format("video/mpeg")?, program_seconds(&mut file)),
        Container::MpegVideo => (media_format("video/mpeg")?, None),
        Container::Flv => (media_format("video/x-flv")?, flv_seconds(&file.head)),
        Container::Asf => {
            // A `.wma` is the same container with no video stream in it.
            find(&file.head, &ASF_VIDEO_STREAM)?;
            (media_format("video/x-ms-wmv")?, asf_seconds(&file.head))
        }
    };
    Some(MediaFacts { format, seconds: seconds.filter(|seconds| seconds.is_finite() && *seconds > 0.0) })
}

/// `count / rate`, `None` for a zero rate.
fn ratio(count: u64, rate: u64) -> Option<f64> {
    (rate > 0).then_some(count as f64 / rate as f64)
}

/// The IFF chunks after the 12-byte form header: `(id, offset of the body, declared size)`, until `visit` returns `false`.
fn chunks<R: Read + Seek>(file: &mut File<R>, big_endian: bool, mut visit: impl FnMut(&mut File<R>, [u8; 4], u64, u64) -> bool) {
    let mut at = 12;
    for _ in 0..MAX_CHUNKS {
        let Some(header) = file.window(at, 8).filter(|header| header.len() == 8) else { return };
        let size = if big_endian { be(&header, 4, 4) } else { le(&header, 4, 4) }.unwrap_or(0);
        if !visit(file, [header[0], header[1], header[2], header[3]], at + 8, size) {
            return;
        }
        at += 8 + size + size % 2;
    }
}

fn wav_seconds<R: Read + Seek>(file: &mut File<R>) -> Option<f64> {
    let (mut byte_rate, mut large, mut data) = (0, None, None);
    chunks(file, false, |file, id, body, size| match &id {
        b"ds64" => {
            large = file.window(body, 24).and_then(|chunk| le(&chunk, 8, 8));
            true
        }
        b"fmt " => {
            byte_rate = file.window(body, 16).and_then(|chunk| le(&chunk, 8, 4)).unwrap_or(0);
            true
        }
        b"data" => {
            // A stream written before its length was known states 0 or the maximum: the data runs to the end of the file.
            let rest = file.len.saturating_sub(body);
            let stated = if size == u64::from(u32::MAX) { large.unwrap_or(rest) } else { size };
            data = Some(if stated == 0 { rest } else { stated.min(rest) });
            false
        }
        _ => true,
    });
    ratio(data?, byte_rate)
}

fn aiff_seconds<R: Read + Seek>(file: &mut File<R>) -> Option<f64> {
    let mut seconds = None;
    chunks(file, true, |file, id, body, _| {
        if &id != b"COMM" {
            return true;
        }
        seconds = file.window(body, 18).and_then(|chunk| {
            // The sample rate is an 80-bit extended float.
            let exponent = i32::try_from(be(&chunk, 8, 2)? & 0x7FFF).ok()? - 16383 - 63;
            let rate = be(&chunk, 10, 8)? as f64 * f64::from(exponent).exp2();
            Some(be(&chunk, 2, 4)? as f64 / rate)
        });
        false
    });
    seconds
}

fn avi_seconds(head: &[u8]) -> Option<f64> {
    let header = find(head, b"avih")? + 8;
    Some(le(head, header, 4)? as f64 * le(head, header + 16, 4)? as f64 / 1e6)
}

/// `flac` starts at the `fLaC` marker; the stream information is always the first block.
fn flac_seconds(flac: &[u8]) -> Option<f64> {
    let packed = be(flac, 8 + 10, 8)?;
    ratio(packed & 0xF_FFFF_FFFF, packed >> 44)
}

struct OggPage<'a> {
    first: bool,
    serial: u64,
    body: &'a [u8],
    length: usize,
}

fn ogg_page(bytes: &[u8]) -> Option<OggPage<'_>> {
    if !bytes.starts_with(b"OggS") {
        return None;
    }
    let segments = usize::from(*bytes.get(26)?);
    let start = 27 + segments;
    let size: usize = bytes.get(27..start)?.iter().map(|lacing| usize::from(*lacing)).sum();
    Some(OggPage {
        first: bytes[5] & 2 != 0,
        serial: le(bytes, 14, 4)?,
        body: bytes.get(start..).map(|rest| &rest[..size.min(rest.len())])?,
        length: start + size,
    })
}

fn ogg<R: Read + Seek>(file: &mut File<R>) -> Option<(&'static MediaFormat, Option<f64>)> {
    let head = std::mem::take(&mut file.head);
    // Every stream of the file opens with one page of its own before any other page: `(serial, rate, samples skipped)`.
    let (mut at, mut video, mut sound) = (0, false, None);
    while let Some(page) = head.get(at..).and_then(ogg_page).filter(|page| page.first) {
        let body = page.body;
        if body.starts_with(b"\x80theora") || body.starts_with(b"\x01video") {
            video = true;
        } else if body.starts_with(b"\x01vorbis") {
            sound = sound.or(le(body, 12, 4).map(|rate| (page.serial, rate, 0)));
        } else if body.starts_with(b"OpusHead") {
            sound = sound.or(le(body, 10, 2).map(|skipped| (page.serial, 48_000, skipped)));
        } else if body.starts_with(b"Speex   ") {
            sound = sound.or(le(body, 36, 4).map(|rate| (page.serial, rate, 0)));
        } else if body.starts_with(b"\x7fFLAC") {
            sound = sound.or(be(body, 9 + 18, 8).map(|packed| (page.serial, packed >> 44, 0)));
        }
        at += page.length;
    }
    let format = media_format(if video { "video/ogg" } else { "audio/ogg" })?;
    let seconds = sound.and_then(|(serial, rate, skipped)| {
        let tail = file.tail()?;
        let last = (0..tail.len().saturating_sub(26))
            .rev()
            .filter(|at| tail[*at..].starts_with(b"OggS"))
            .find(|at| le(&tail, at + 14, 4) == Some(serial) && le(&tail, at + 6, 8) != Some(u64::MAX))?;
        ratio(le(&tail, last + 6, 8)?.saturating_sub(skipped), rate)
    });
    Some((format, seconds))
}

/// One EBML element at `at`: `(id, start of the body, end of the body)`; an unknown or overlong size ends with the bytes.
fn ebml_element(bytes: &[u8], at: usize) -> Option<(u64, usize, usize)> {
    let vint = |at: usize| {
        let first = *bytes.get(at)?;
        let length = first.leading_zeros() as usize + 1;
        (length <= 8).then_some(())?;
        Some((be(bytes, at, length)?, length))
    };
    let (id, id_length) = vint(at)?;
    let (raw, size_length) = vint(at + id_length)?;
    let size = raw & !(1 << (7 * size_length));
    let unknown = size == (1 << (7 * size_length)) - 1;
    let start = at + id_length + size_length;
    let end = if unknown { bytes.len() } else { usize::try_from(size).ok().and_then(|size| start.checked_add(size)).unwrap_or(bytes.len()) };
    Some((id, start, end.min(bytes.len())))
}

fn ebml_children(bytes: &[u8], mut at: usize, end: usize) -> impl Iterator<Item = (u64, usize, usize)> {
    std::iter::from_fn(move || {
        let element = ebml_element(bytes, at).filter(|_| at < end)?;
        at = element.2;
        Some(element)
    })
}

fn matroska(head: &[u8], claim: &Claim<'_>) -> Option<(&'static MediaFormat, Option<f64>)> {
    const DOC_TYPE: u64 = 0x4282;
    const SEGMENT: u64 = 0x1853_8067;
    const INFO: u64 = 0x1549_A966;
    const TIMESTAMP_SCALE: u64 = 0x2A_D7B1;
    const DURATION: u64 = 0x4489;
    const TRACKS: u64 = 0x1654_AE6B;
    const TRACK_ENTRY: u64 = 0xAE;
    const TRACK_TYPE: u64 = 0x83;

    let (_, start, end) = ebml_element(head, 0)?;
    let webm = ebml_children(head, start, end).any(|(id, from, to)| id == DOC_TYPE && head[from..to].starts_with(b"webm"));
    let (mut video, mut audio, mut seconds) = (false, false, None);
    let segment = ebml_children(head, end, head.len()).find(|(id, ..)| *id == SEGMENT);
    for (id, start, end) in segment.into_iter().flat_map(|(_, start, end)| ebml_children(head, start, end)) {
        if id == INFO {
            let (mut scale, mut duration) = (1_000_000, None);
            for (id, from, to) in ebml_children(head, start, end) {
                match (id, to - from) {
                    (TIMESTAMP_SCALE, length @ 1..=8) => scale = be(head, from, length)?,
                    (DURATION, 4) => duration = be(head, from, 4).and_then(|bits| u32::try_from(bits).ok()).map(|bits| f64::from(f32::from_bits(bits))),
                    (DURATION, 8) => duration = be(head, from, 8).map(f64::from_bits),
                    _ => {}
                }
            }
            seconds = duration.map(|ticks| ticks * scale as f64 / 1e9);
        } else if id == TRACKS {
            for (_, from, to) in ebml_children(head, start, end).filter(|(id, ..)| *id == TRACK_ENTRY) {
                for (_, at, _) in ebml_children(head, from, to).filter(|(id, ..)| *id == TRACK_TYPE) {
                    video |= head.get(at) == Some(&1);
                    audio |= head.get(at) == Some(&2);
                }
            }
        }
    }
    let kind = match (video, audio) {
        (true, _) => MediaKind::Video,
        (false, true) => MediaKind::Audio,
        (false, false) => claim.kind().unwrap_or(MediaKind::Video),
    };
    let mime = match (webm, kind) {
        (true, MediaKind::Audio) => "audio/webm",
        (true, MediaKind::Video) => "video/webm",
        (false, MediaKind::Video) => "video/x-matroska",
        // A Matroska file of sound alone: no format here.
        (false, MediaKind::Audio) => return None,
    };
    Some((media_format(mime)?, seconds))
}

#[derive(Default)]
struct Movie {
    kind: Option<MediaKind>,
    seconds: Option<f64>,
}

/// The boxes of `[at, end)`: `(type, start of the body, end of the box)`.
fn boxes<R: Read + Seek>(file: &mut File<R>, mut at: u64, end: u64) -> Vec<([u8; 4], u64, u64)> {
    let mut found = Vec::new();
    while at < end && found.len() < MAX_CHUNKS {
        let Some(header) = file.window(at, 16).filter(|header| header.len() >= 8) else { break };
        let (size, body) = match be(&header, 0, 4) {
            Some(0) => (end - at, at + 8),
            Some(1) => (be(&header, 8, 8).unwrap_or(0), at + 16),
            size => (size.unwrap_or(0), at + 8),
        };
        let Some(next) = at.checked_add(size).filter(|next| *next >= body) else { break };
        found.push(([header[4], header[5], header[6], header[7]], body, next.min(end)));
        at = next;
    }
    found
}

impl Movie {
    fn read<R: Read + Seek>(file: &mut File<R>) -> Self {
        let mut movie = Self::default();
        let Some((_, start, end)) = boxes(file, 0, file.len).into_iter().find(|(kind, ..)| kind == b"moov") else { return movie };
        let (mut timescale, mut duration, mut fragments) = (0, None, None);
        for (kind, start, end) in boxes(file, start, end) {
            match &kind {
                b"mvhd" => {
                    let Some(header) = file.window(start, 32) else { continue };
                    let wide = header.first() == Some(&1);
                    let (scale_at, length) = if wide { (20, 8) } else { (12, 4) };
                    timescale = be(&header, scale_at, 4).unwrap_or(0);
                    // All ones means the length is not known.
                    duration = be(&header, scale_at + 4, length).filter(|ticks| *ticks != 0 && *ticks != u64::MAX >> (64 - 8 * length));
                }
                b"mvex" => {
                    let Some((_, at, _)) = boxes(file, start, end).into_iter().find(|(kind, ..)| kind == b"mehd") else { continue };
                    let Some(header) = file.window(at, 12) else { continue };
                    fragments = be(&header, 4, if header.first() == Some(&1) { 8 } else { 4 });
                }
                b"trak" => match track_kind(file, start, end) {
                    Some(MediaKind::Video) => movie.kind = Some(MediaKind::Video),
                    Some(MediaKind::Audio) => movie.kind = movie.kind.or(Some(MediaKind::Audio)),
                    None => {}
                },
                _ => {}
            }
        }
        movie.seconds = duration.or(fragments).and_then(|ticks| ratio(ticks, timescale));
        movie
    }
}

fn track_kind<R: Read + Seek>(file: &mut File<R>, start: u64, end: u64) -> Option<MediaKind> {
    let (_, start, end) = boxes(file, start, end).into_iter().find(|(kind, ..)| kind == b"mdia")?;
    let (_, at, _) = boxes(file, start, end).into_iter().find(|(kind, ..)| kind == b"hdlr")?;
    match file.window(at + 8, 4)?.as_slice() {
        b"vide" => Some(MediaKind::Video),
        b"soun" => Some(MediaKind::Audio),
        _ => None,
    }
}

/// A file that opens with an ID3v2 tag, which may hold a picture larger than any window.
fn tagged<R: Read + Seek>(file: &mut File<R>) -> Option<(&'static MediaFormat, Option<f64>)> {
    let size = file.head.get(6..10)?.iter().fold(0, |size, byte| (size << 7) | u64::from(byte & 0x7F));
    let start = 10 + size;
    let after = file.window(start, WINDOW)?;
    Some(match container_of(&after) {
        Some(Container::Flac) => (media_format("audio/flac")?, flac_seconds(&after)),
        Some(Container::Adts) => (media_format("audio/aac")?, adts_seconds(&after, file.len.saturating_sub(start))),
        _ => (media_format("audio/mpeg")?, mp3_seconds(file, start)),
    })
}

struct Mp3Frame {
    bits_per_second: u64,
    sample_rate: u64,
    samples: u64,
    length: usize,
    /// Where a Xing or Info tag starts.
    side_info: usize,
}

impl Mp3Frame {
    fn parse(bytes: &[u8]) -> Option<Self> {
        const MPEG1: [u64; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
        const MPEG2: [u64; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
        let header = be(bytes, 0, 4)?;
        let (version, layer) = ((header >> 19) & 3, (header >> 17) & 3);
        if header >> 21 != 0x7FF || version == 1 || layer != 1 {
            return None;
        }
        let first = version == 3;
        let kilobits = *(if first { &MPEG1 } else { &MPEG2 }).get(((header >> 12) & 15) as usize).filter(|rate| **rate > 0)?;
        let base = *[44_100, 48_000, 32_000].get(((header >> 10) & 3) as usize)?;
        let sample_rate = match version {
            3 => base,
            2 => base / 2,
            _ => base / 4,
        };
        let samples = if first { 1152 } else { 576 };
        let bits_per_second = kilobits * 1000;
        let mono = (header >> 6) & 3 == 3;
        let side_info = 4 + match (first, mono) {
            (true, false) => 32,
            (true, true) | (false, false) => 17,
            (false, true) => 9,
        };
        let length = samples / 8 * bits_per_second / sample_rate + ((header >> 9) & 1);
        Some(Self { bits_per_second, sample_rate, samples, length: length as usize, side_info })
    }

    /// The frame `bytes` start with. Two bytes of sync are easily met by chance: a second frame must follow where the first
    /// ends, when it is in reach.
    fn followed(bytes: &[u8]) -> Option<Self> {
        let frame = Self::parse(bytes)?;
        let next = bytes.get(frame.length..);
        next.is_none_or(|next| next.len() < 4 || Self::parse(next).is_some()).then_some(frame)
    }
}

fn mp3_seconds<R: Read + Seek>(file: &mut File<R>, start: u64) -> Option<f64> {
    let head = file.window(start, WINDOW)?;
    // Padding may stand between the tag and the first frame.
    let (at, frame) = (0..head.len()).find_map(|at| Some((at, Mp3Frame::followed(&head[at..])?)))?;
    let first = &head[at..];
    let xing = first.get(frame.side_info..).filter(|tag| tag.starts_with(b"Xing") || tag.starts_with(b"Info"));
    let counted = xing
        .filter(|tag| be(tag, 4, 4).is_some_and(|flags| flags & 1 != 0))
        .and_then(|tag| be(tag, 8, 4))
        .or_else(|| first.get(36..).filter(|tag| tag.starts_with(b"VBRI")).and_then(|tag| be(tag, 14, 4)));
    if let Some(frames) = counted.filter(|frames| *frames > 0) {
        return ratio(frames * frame.samples, frame.sample_rate);
    }
    let tag = file.window(file.len.saturating_sub(128), 3).is_some_and(|tail| tail == b"TAG");
    let sound = file.len.saturating_sub(start + at as u64 + if tag { 128 } else { 0 });
    ratio(sound * 8, frame.bits_per_second)
}

struct AdtsFrame {
    length: usize,
    sample_rate: u64,
    blocks: u64,
}

fn adts_frame(bytes: &[u8]) -> Option<AdtsFrame> {
    const RATES: [u64; 13] = [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350];
    let header = be(bytes, 0, 7)?;
    if header >> 44 != 0xFFF || (header >> 41) & 3 != 0 {
        return None;
    }
    let sample_rate = *RATES.get(((header >> 34) & 15) as usize)?;
    let length = ((header >> 13) & 0x1FFF) as usize;
    (length >= 7).then_some(AdtsFrame { length, sample_rate, blocks: (header & 3) + 1 })
}

/// ADTS states no length: the frames of the first window tell how much time its bytes take, and `len` is all of them.
fn adts_seconds(head: &[u8], len: u64) -> Option<f64> {
    let (mut at, mut samples, mut rate) = (0, 0, 0);
    while let Some(frame) = head.get(at..).and_then(adts_frame) {
        at += frame.length;
        samples += 1024 * frame.blocks;
        rate = frame.sample_rate;
    }
    Some(ratio(samples, rate)? * len as f64 / at as f64)
}

/// The system clock of the pack header at `at`, in 90 kHz ticks.
fn pack_clock(bytes: &[u8], at: usize) -> Option<u64> {
    let clock = be(bytes, at + 4, 5)?;
    let mpeg2 = clock >> 38 == 1;
    Some(if mpeg2 {
        ((clock >> 35) & 7) << 30 | ((clock >> 19) & 0x7FFF) << 15 | (clock >> 3) & 0x7FFF
    } else {
        ((clock >> 33) & 7) << 30 | ((clock >> 17) & 0x7FFF) << 15 | (clock >> 1) & 0x7FFF
    })
}

fn program_seconds<R: Read + Seek>(file: &mut File<R>) -> Option<f64> {
    const PACK: [u8; 4] = [0, 0, 1, 0xBA];
    let first = pack_clock(&file.head, 0)?;
    let tail = file.tail()?;
    let last = tail.windows(4).rposition(|window| window == PACK).and_then(|at| pack_clock(&tail, at))?;
    ratio(last.checked_sub(first)?, 90_000)
}

fn flv_seconds(head: &[u8]) -> Option<f64> {
    const KEY: &[u8] = b"\0\x08duration\0";
    be(head, find(head, KEY)? + KEY.len(), 8).map(f64::from_bits)
}

fn asf_seconds(head: &[u8]) -> Option<f64> {
    let object = find(head, &ASF_FILE_PROPERTIES)?;
    let (play, preroll) = (le(head, object + 64, 8)?, le(head, object + 80, 8)?);
    Some(play as f64 / 1e7 - preroll as f64 / 1e3)
}
