//! The two Hangul document formats: the names and media types that mean one, wherever a file is taken, sent or opened.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HangulFormat {
    Hwp,
    Hwpx,
}

impl HangulFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Hwp => "hwp",
            Self::Hwpx => "hwpx",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Hwp => "application/x-hwp",
            Self::Hwpx => "application/hwp+zip",
        }
    }

    /// The format a media type names; browsers and mail programs know it under several.
    pub fn of_mime(mime: &str) -> Option<Self> {
        match mime {
            "application/x-hwp" | "application/haansofthwp" | "application/vnd.hancom.hwp" => Some(Self::Hwp),
            "application/hwp+zip" | "application/haansofthwpx" | "application/vnd.hancom.hwpx" => Some(Self::Hwpx),
            _ => None,
        }
    }

    /// The format an extension without its dot names.
    pub fn of_extension(extension: &str) -> Option<Self> {
        [Self::Hwp, Self::Hwpx].into_iter().find(|format| extension.eq_ignore_ascii_case(format.extension()))
    }

    /// The format a file name's extension names.
    pub fn of_name(filename: &str) -> Option<Self> {
        filename.rsplit_once('.').and_then(|(_, extension)| Self::of_extension(extension))
    }
}
