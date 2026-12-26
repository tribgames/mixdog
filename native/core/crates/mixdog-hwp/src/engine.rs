//! The calls into the document engine: each on a thread with a stack deep nesting cannot overrun, its panics caught.
//!
//! A release build aborts on a panic, so there the process that must survive is the caller's concern: the extension host
//! runs this crate, never the daemon.

use rhwp::model::document::Document;
use rhwp::parser::FileFormat;
use rhwp::parser::ParseError;

use crate::error::HwpError;
use crate::heading;
use mixdog_ooxml_text::hangul::HangulFormat;
use mixdog_ooxml_text::hangul::hangul_format;

/// The engine walks nested tables, groups and equations recursively, with frames of several kilobytes in a debug build.
const STACK_BYTES: usize = 64 * 1024 * 1024;

pub fn guarded<T: Send>(work: impl FnOnce() -> Result<T, HwpError> + Send) -> Result<T, HwpError> {
    std::thread::scope(|scope| {
        let spawned = std::thread::Builder::new().name("hwp".into()).stack_size(STACK_BYTES).spawn_scoped(scope, work);
        let thread = spawned.map_err(|error| HwpError::Engine { detail: error.to_string() })?;
        thread.join().unwrap_or_else(|panic| {
            let detail = panic
                .downcast_ref::<&str>()
                .map(|text| (*text).to_owned())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "it stopped unexpectedly".to_owned());
            Err(HwpError::Engine { detail })
        })
    })
}

pub fn open(bytes: &[u8]) -> Result<Document, HwpError> {
    let mut document = rhwp::parser::parse_document(bytes).map_err(open_error)?;
    if hangul_format(bytes) == Some(HangulFormat::Hwpx) {
        heading::restore(bytes, &mut document);
    }
    Ok(document)
}

fn open_error(error: ParseError) -> HwpError {
    match error {
        ParseError::EncryptedDocument => HwpError::PasswordProtected,
        ParseError::UnsupportedFormat { code, hint, .. } if code == rhwp::parser::HWPX_DISTRIBUTION_CODE => {
            HwpError::DistributionUnreadable { detail: hint.to_owned() }
        }
        ParseError::CryptoError(error) => HwpError::DistributionUnreadable { detail: error.to_string() },
        ParseError::UnsupportedFormat { format, .. } => HwpError::UnsupportedVersion { version: format.to_owned() },
        ParseError::HeaderError(rhwp::parser::header::HeaderError::UnsupportedVersion(version)) => {
            HwpError::UnsupportedVersion { version: version.to_string() }
        }
        other => HwpError::Damaged { detail: other.to_string() },
    }
}

/// The document as the bytes of `target`, and the parts the engine could not write into them. `source` is the format the
/// document was opened from.
pub fn save(document: &Document, source: HangulFormat, target: HangulFormat) -> Result<(Vec<u8>, Vec<String>), HwpError> {
    let saved = match target {
        HangulFormat::Hwpx => rhwp::serializer::serialize_hwpx_with_report(document),
        HangulFormat::Hwp if source == HangulFormat::Hwp => rhwp::serializer::serialize_document_with_report(document),
        HangulFormat::Hwp => {
            let mut converted = document.clone();
            rhwp::document_core::converters::hwpx_to_hwp::convert_if_hwpx_source(&mut converted, FileFormat::Hwpx);
            rhwp::serializer::serialize_document_with_report(&converted)
        }
    };
    let (bytes, loss) = saved.map_err(|error| HwpError::Save { detail: error.to_string() })?.into_parts();
    Ok((bytes, loss.losses().iter().map(|loss| loss.path.clone()).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_is_an_error() {
        let failed: Result<(), HwpError> = guarded(|| panic!("index out of bounds"));
        assert_eq!(failed, Err(HwpError::Engine { detail: "index out of bounds".into() }));
        assert_eq!(guarded(|| Ok(1)), Ok(1));
    }
}
