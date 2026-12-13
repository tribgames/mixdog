//! Relay end-to-end encryption (shared/remote-e2ee.ts): P-256 ECDH + HKDF-SHA-256 + AES-256-GCM
//! sessions between this PC and one paired phone, the control lanes of the transport sessions,
//! the sealed approval and Web Push key boxes, and the media key.
//!
//! Everything here is synchronous and allocation-bounded; a session is a plain value owned by
//! the one client task that uses it, so no session ever waits on another.

mod channel;
mod control;
mod handshake;
mod kdf;
mod pack;
mod resume;
mod sealed;

pub use channel::{Channel, ControlOpen, Sealed, Wire};
pub use control::ControlLane;
pub use handshake::{
    Challenge, ClientHandshakeOptions, ServerIdentity, accept_client_hello, create_client_handshake, is_hello, offer_withheld, secret_from_jwk,
};
pub use pack::{MAX_PLAINTEXT_BYTES, deflates, pack_plaintext, pack_plaintext_fast, unpack_plaintext};
pub use resume::{
    RESUME_REFUSED_TYPE, RESUME_TYPE, RESUMED_TYPE, ResumeKey, ResumeSide, is_resume, resume_message, resume_refused_message, resumed_message, verify_resumed,
};
pub use sealed::{
    ClaimKeyPair, OpenedApproval, PairingMaterial, SealedBox, WebPushKeys, generate_claim_key_pair, is_claim_public_key, open_sealed_approval,
    open_sealed_pairing, open_web_push_keys, seal_pairing, seal_pairing_for, seal_web_push_keys,
};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub const VERSION: u64 = 1;
pub(crate) const CONTEXT: &str = "mixdog-relay-e2ee-v1";
pub(crate) const BINARY_MAGIC: [u8; 4] = [0x4d, 0x58, 0x45, 0x01];
pub(crate) const CONTROL_MAGIC: [u8; 4] = [0x4d, 0x58, 0x43, 0x01];
pub(crate) const BOX_HEADER_BYTES: usize = 24;
/// Largest application plaintext of one transport record (1 MiB).
pub const TRANSPORT_MAX_PLAINTEXT_BYTES: usize = 1024 * 1024;
pub const TRANSPORT_MAX_BOX_BYTES: usize = BOX_HEADER_BYTES + TRANSPORT_MAX_PLAINTEXT_BYTES + 16;

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum E2eeError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("Relay encryption authentication failed.")]
    Auth,
    #[error("Rejected replayed relay frame.")]
    Replay,
    #[error("Relay encryption handshake is not confirmed.")]
    Unconfirmed,
    #[error("Relay transport stream is broken.")]
    Broken,
    #[error("Relay plaintext exceeds its bound.")]
    TooLarge,
    #[error("Relay encryption handshake transcript mismatch.")]
    TranscriptMismatch,
}

pub(crate) fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn unb64(value: &str) -> Result<Vec<u8>, E2eeError> {
    URL_SAFE_NO_PAD.decode(value).map_err(|_| E2eeError::Invalid("Invalid base64url value."))
}

pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    rand::fill(&mut out[..]);
    out
}

/// `[A-Za-z0-9_-]{len}` exactly.
pub(crate) fn is_b64url_len(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The credential id a phone claims its pairing under: SHA-256 of its device key's raw public point, in lowercase hex (64
/// characters, a relay routing id). An approval of that id is an approval of that key alone. `None` for a value that is no P-256
/// point.
pub fn device_key_id(public_key: &str) -> Option<String> {
    use sha2::Digest;
    kdf::parse_public_key(public_key).ok()?;
    let digest = sha2::Sha256::digest(unb64(public_key).ok()?);
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Whether a credential id has the form of a device key's id ([`device_key_id`]).
pub fn is_device_key_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A new approval secret and its [`approval_digest`]: the secret is sealed to the claimant with its approval and presented
/// (`deviceApproval`) in the first hello signed with the device key whose id was approved; only the phone that opened the approval
/// holds it. The PC keeps the digest.
pub fn approval_secret() -> (String, String) {
    use sha2::Digest;
    let secret = b64(&random::<32>());
    let digest = b64(&sha2::Sha256::digest(secret.as_bytes()));
    (secret, digest)
}

/// What the PC keeps of an approval secret: its SHA-256, base64url. `None` for a value that is no approval secret.
pub fn approval_digest(secret: &str) -> Option<String> {
    use sha2::Digest;
    is_b64url_len(secret, 43).then(|| b64(&sha2::Sha256::digest(secret.as_bytes())))
}
