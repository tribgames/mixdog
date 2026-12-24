//! The audio and video files Mixdog knows: one table of formats, which of them a file is, and how long it runs.
//!
//! The bytes decide the container; its tracks decide audio or video where the header states them; the file name and then the
//! declared MIME type settle only what the bytes leave open. Nothing here decodes, and a probe reads a bounded part of a file.

mod probe;

pub use probe::MediaFacts;
pub use probe::identify_media;
pub use probe::probe_media;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MediaKind {
    Audio,
    Video,
}

impl MediaKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Video => "video",
        }
    }
}

#[derive(PartialEq, Eq, Debug)]
pub struct MediaFormat {
    /// The canonical MIME type: what a stored part should carry and what a route's support is stated in.
    pub mime: &'static str,
    pub kind: MediaKind,
    /// Other MIME types the same format arrives under.
    pub aliases: &'static [&'static str],
    /// Lower case, without the dot; the first is the one to save under.
    pub extensions: &'static [&'static str],
    /// The short name a message uses.
    pub label: &'static str,
}

const fn audio(mime: &'static str, label: &'static str, extensions: &'static [&'static str], aliases: &'static [&'static str]) -> MediaFormat {
    MediaFormat { mime, kind: MediaKind::Audio, aliases, extensions, label }
}

const fn video(mime: &'static str, label: &'static str, extensions: &'static [&'static str], aliases: &'static [&'static str]) -> MediaFormat {
    MediaFormat { mime, kind: MediaKind::Video, aliases, extensions, label }
}

/// An extension two formats share (`webm`, `3gp`) is the video's: the audio one is told by its bytes or its MIME type.
#[rustfmt::skip]
pub const MEDIA_FORMATS: &[MediaFormat] = &[
    audio("audio/wav", "WAV", &["wav", "wave"], &["audio/x-wav", "audio/wave", "audio/vnd.wave", "audio/x-pn-wav"]),
    audio("audio/mpeg", "MP3", &["mp3"], &["audio/mp3", "audio/x-mp3", "audio/mpeg3", "audio/x-mpeg", "audio/x-mpeg-3", "audio/mpga"]),
    audio("audio/mp4", "M4A", &["m4a", "m4b"], &["audio/m4a", "audio/x-m4a", "audio/x-m4b", "audio/mp4a-latm"]),
    audio("audio/aac", "AAC", &["aac", "adts"], &["audio/x-aac", "audio/aacp", "audio/x-hx-aac-adts"]),
    audio("audio/ogg", "OGG", &["ogg", "oga", "opus", "spx"], &["application/ogg", "audio/opus", "audio/vorbis", "audio/x-ogg", "audio/x-vorbis+ogg", "audio/x-opus+ogg"]),
    audio("audio/flac", "FLAC", &["flac"], &["audio/x-flac"]),
    audio("audio/aiff", "AIFF", &["aiff", "aif", "aifc"], &["audio/x-aiff", "audio/aif"]),
    audio("audio/webm", "WebM audio", &["weba"], &[]),
    audio("audio/3gpp", "3GP audio", &[], &["audio/3gp", "audio/3gpp2"]),
    video("video/mp4", "MP4", &["mp4", "m4v"], &["video/x-m4v", "application/mp4"]),
    video("video/quicktime", "MOV", &["mov", "qt"], &["video/mov", "video/x-quicktime"]),
    video("video/webm", "WebM", &["webm"], &[]),
    video("video/x-matroska", "MKV", &["mkv"], &["video/matroska", "video/mkv", "application/x-matroska"]),
    video("video/x-msvideo", "AVI", &["avi"], &["video/avi", "video/msvideo", "video/vnd.avi"]),
    video("video/mpeg", "MPEG", &["mpeg", "mpg"], &["video/mpg", "video/x-mpeg", "video/mpegps"]),
    video("video/3gpp", "3GP", &["3gp", "3gpp", "3g2"], &["video/3gp", "video/3gpp2"]),
    video("video/x-flv", "FLV", &["flv"], &["video/flv"]),
    video("video/x-ms-wmv", "WMV", &["wmv"], &["video/wmv"]),
    video("video/ogg", "OGG video", &["ogv"], &[]),
];

impl MediaFormat {
    /// The video format of the same container, whose extensions an audio file may carry (`talk.webm`).
    fn container_twin(&self) -> Option<&'static Self> {
        let subtype = self.mime.strip_prefix("audio/")?;
        MEDIA_FORMATS.iter().find(|other| other.mime.strip_prefix("video/") == Some(subtype))
    }

    /// The extension to save under, without the dot.
    pub fn extension(&self) -> &'static str {
        self.extensions.first().or_else(|| self.container_twin()?.extensions.first()).copied().unwrap_or("bin")
    }

    /// The format and its kind, as a message names a file of it: `MP3 audio`.
    pub fn description(&self) -> String {
        let kind = self.kind.name();
        if self.label.ends_with(kind) { self.label.to_owned() } else { format!("{} {kind}", self.label) }
    }

    /// Whether a file of this format may keep `extension` (without the dot, any case).
    pub fn names(&self, extension: &str) -> bool {
        let known = |format: &Self| format.extensions.iter().any(|own| own.eq_ignore_ascii_case(extension));
        known(self) || self.container_twin().is_some_and(known)
    }
}

/// The format of a MIME type, canonical or an alias, in any case and with any parameters (`audio/webm;codecs=opus`).
pub fn media_format(mime: &str) -> Option<&'static MediaFormat> {
    let mime = mime.split(';').next().unwrap_or("").trim();
    MEDIA_FORMATS.iter().find(|format| std::iter::once(&format.mime).chain(format.aliases).any(|known| known.eq_ignore_ascii_case(mime)))
}

/// The format a file name's extension names.
pub fn media_format_of_name(filename: &str) -> Option<&'static MediaFormat> {
    let (_, extension) = filename.trim().rsplit_once('.')?;
    MEDIA_FORMATS.iter().find(|format| format.extensions.iter().any(|known| known.eq_ignore_ascii_case(extension)))
}

#[cfg(test)]
mod tests;
