//! What can go wrong with a Hangul document, in words a user can act on.

use mixdog_ooxml_text::OFFICE_MAX_BYTES;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HwpError {
    #[error("office file is {bytes} bytes (max {OFFICE_MAX_BYTES}); open it in Hangul and save the part you need as a smaller document")]
    TooLarge { bytes: u64 },
    /// The container inflates past the caps, or describes more objects than a document can hold in memory.
    #[error("this Hangul document is too large when decompressed ({detail})")]
    TooComplex { detail: String },
    #[error("this file is not a Hangul document (.hwp or .hwpx)")]
    NotHangul,
    #[error("this Hangul document is password-protected — open it in Hangul with the password, remove the password, and save a copy")]
    PasswordProtected,
    #[error("this Hangul document is locked for distribution (배포용 문서): its author lets it be read, not edited — ask the author for an ordinary copy")]
    DistributionLocked,
    /// Locked for distribution in a form with no published key, or holding only the notice that a newer program is needed.
    #[error(
        "this Hangul document is locked for distribution (배포용 문서) and its text cannot be read here ({detail}) — open it in Hangul or Hangul's viewer, or ask its author for an ordinary copy"
    )]
    DistributionUnreadable { detail: String },
    #[error("this Hangul document is protected by rights management (DRM) — open it in the program that protects it and save an unprotected copy")]
    RightsManaged,
    #[error("this Hangul document's version ({version}) cannot be opened — open it in Hangul and save a copy as .hwpx or a current .hwp")]
    UnsupportedVersion { version: String },
    #[error("this Hangul document is damaged ({detail})")]
    Damaged { detail: String },
    /// The engine failed on input it should have refused.
    #[error("the Hangul document engine failed on this file ({detail})")]
    Engine { detail: String },
    #[error("no field or table cell has the address \"{address}\"")]
    UnknownAddress { address: String },
    #[error("\"{address}\" cannot be filled as text: {reason}")]
    NotFillable { address: String, reason: &'static str },
    #[error("the text to find is empty")]
    EmptySearch,
    #[error("the document could not be saved ({detail})")]
    Save { detail: String },
    /// The saved bytes, reopened, do not hold the edited document.
    #[error("the saved document does not hold the expected text ({detail})")]
    Verification { detail: String },
}
