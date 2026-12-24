//! Telling a Hangul document (`.hwp`, `.hwpx`) from the Office files it shares its containers with: a `.hwp` is an OLE
//! compound file as a `.doc` is, a `.hwpx` a ZIP package as a `.docx` is, and sites serve each under the other's name.

use crate::Limits;
use crate::legacy::is_legacy_office_buffer;
use crate::zip::Zip;

/// The text a `.hwp` file header starts with. A 3.x file, which has no container, starts with it too.
const SIGNATURE: &[u8] = b"HWP Document File";

/// The streams that make an OLE file a `.doc`, `.xls` or `.ppt`, whatever is embedded in it.
const LEGACY_OFFICE_STREAMS: [&str; 4] = ["WordDocument", "Workbook", "Book", "PowerPoint Document"];

/// The length of the directory entry's name field, and what every sector and mini-sector offset is a multiple of.
const OLE_UNIT: usize = 64;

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

    /// The format a file name's extension names.
    pub fn of_name(filename: &str) -> Option<Self> {
        let lower = filename.to_ascii_lowercase();
        if lower.ends_with(".hwp") {
            Some(Self::Hwp)
        } else if lower.ends_with(".hwpx") {
            Some(Self::Hwpx)
        } else {
            None
        }
    }
}

struct OleSigns {
    hangul: bool,
    office: bool,
}

fn ole_signs(bytes: &[u8]) -> OleSigns {
    let streams = LEGACY_OFFICE_STREAMS.map(|name| name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>());
    let mut signs = OleSigns { hangul: false, office: false };
    // The first 512 bytes are the container's own header.
    for unit in bytes.chunks(OLE_UNIT).skip(512 / OLE_UNIT) {
        signs.hangul |= unit.starts_with(SIGNATURE);
        if streams.iter().any(|name| unit.starts_with(name)) {
            signs.office = true;
            break;
        }
    }
    signs
}

/// The first part of a Hangul package is its type, stored as it is, as it is in an e-book: the head of a file tells it
/// from every other package.
pub(crate) fn is_hwpx_head(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04") && bytes.get(30..).is_some_and(|rest| rest.starts_with(b"mimetypeapplication/hwp+zip"))
}

fn zip_has(bytes: &[u8], names: &[&str]) -> bool {
    bytes.starts_with(b"PK") && Zip::open(bytes, &Limits::default()).is_ok_and(|zip| names.iter().any(|name| zip.has(name)))
}

/// The format the bytes themselves say they are.
pub fn hangul_format(bytes: &[u8]) -> Option<HangulFormat> {
    if is_legacy_office_buffer(bytes) {
        let signs = ole_signs(bytes);
        return (signs.hangul && !signs.office).then_some(HangulFormat::Hwp);
    }
    if bytes.starts_with(SIGNATURE) {
        return Some(HangulFormat::Hwp);
    }
    (is_hwpx_head(bytes) || zip_has(bytes, &["Contents/content.hpf"])).then_some(HangulFormat::Hwpx)
}

/// Whether the Hangul reader answers for these bytes: they are a Hangul document, or they carry its name and are no
/// Office file, so its refusal is the one that helps.
pub fn is_hangul_file(bytes: &[u8], filename: &str) -> bool {
    if hangul_format(bytes).is_some() {
        return true;
    }
    if HangulFormat::of_name(filename).is_none() {
        return false;
    }
    let office = if is_legacy_office_buffer(bytes) {
        ole_signs(bytes).office
    } else {
        zip_has(bytes, &["word/document.xml", "xl/workbook.xml", "ppt/presentation.xml"])
    };
    !office
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy::OLE_COMPOUND_MAGIC;

    fn ole(units: &[&[u8]]) -> Vec<u8> {
        let mut bytes = OLE_COMPOUND_MAGIC.to_vec();
        bytes.resize(512, 0);
        for unit in units {
            let mut padded = unit.to_vec();
            padded.resize(OLE_UNIT, 0);
            bytes.extend(padded);
        }
        bytes
    }

    fn utf16(name: &str) -> Vec<u8> {
        name.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn an_ole_file_with_the_hangul_header_is_one_unless_a_word_document_embeds_it() {
        let header = b"HWP Document File\0\0\0";
        assert_eq!(hangul_format(&ole(&[&utf16("Root Entry"), header])), Some(HangulFormat::Hwp));
        assert_eq!(hangul_format(&ole(&[header, &utf16("WordDocument")])), None);
        assert_eq!(hangul_format(&ole(&[&utf16("Root Entry")])), None);
        assert_eq!(hangul_format(b"HWP Document File V3.00 \x1a\x01"), Some(HangulFormat::Hwp));
        assert_eq!(hangul_format(b"plain text"), None);
    }

    #[test]
    fn the_name_decides_only_when_the_bytes_are_no_office_file() {
        assert!(is_hangul_file(b"<DOCUMENT SAFER", "locked.HWP"));
        assert!(is_hangul_file(b"PK broken", "form.hwpx"));
        assert!(!is_hangul_file(b"PK broken", "form.docx"));
        assert!(!is_hangul_file(&ole(&[&utf16("WordDocument")]), "report.hwp"));
        assert!(is_hangul_file(&ole(&[b"HWP Document File"]), "report.docx"));
    }
}
