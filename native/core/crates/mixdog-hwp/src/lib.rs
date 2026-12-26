//! Hangul word processor documents (`.hwp`, `.hwpx`): their text for the read tool and attached files, and the filling of
//! their forms. The only crate that knows the document engine; its types stay behind this one's.
//!
//! [`read`] gives the text with everything it leaves out counted, [`HwpEditor`] fills fields and cells, replaces text and
//! saves a verified copy. [`extract_hwp_text_from_buffer`] and [`try_extract_hwp_text_from_buffer`] answer as the OOXML text
//! extraction does, so a caller treats a `.hwp` as it treats a `.docx`.
//!
//! A distribution document (배포용 문서) is read and never edited. That form was built from Hancom's published specification:
//! 본 제품은 한글과컴퓨터의 한글 문서 파일(.hwp) 공개 문서를 참고하여 개발하였습니다.
//!
//! The input is hostile until proven otherwise and a release build aborts on a panic: call this from an extension host.

mod census;
mod edit;
mod engine;
mod equation;
mod error;
mod flow;
mod heading;
mod read;

use mixdog_ooxml_text::ExtractOptions;
pub use mixdog_ooxml_text::Limits;
pub use mixdog_ooxml_text::hangul::HangulFormat;

pub use crate::edit::CellInfo;
pub use crate::edit::FieldInfo;
pub use crate::edit::FieldKind;
pub use crate::edit::FormInfo;
pub use crate::edit::FormKind;
pub use crate::edit::HwpEditor;
pub use crate::edit::Replaced;
pub use crate::edit::Saved;
pub use crate::error::HwpError;
pub use crate::read::Counts;
pub use crate::read::Reading;
pub use crate::read::Unread;
pub use crate::read::UnreadKind;
pub use crate::read::read;

/// The text of a Hangul document, or the `Error: ...` line the read tool shows.
pub fn extract_hwp_text_from_buffer(bytes: &[u8], options: &ExtractOptions) -> String {
    match read(bytes, &Limits::default()) {
        Ok(reading) => reading.capped(options.max_output_bytes),
        Err(error) => format!("Error: {error}"),
    }
}

/// The same text within `limits`, or `None` when the file has none to give.
pub fn try_extract_hwp_text_from_buffer(bytes: &[u8], limits: &Limits) -> Option<String> {
    read(bytes, limits).ok().map(|reading| reading.capped(limits.max_output_bytes))
}
