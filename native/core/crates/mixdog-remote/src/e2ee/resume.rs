//! A kept transport session taken up again on a new relay leg (docs/remote-transport.md §5 "Resume"). Both ends prove they hold
//! the session's resume key, a secret of its own derived from the handshake's ECDH secret, over the new leg's fresh challenge: a
//! captured proof answers no other challenge, and the session's id alone proves nothing. No record key is used or restarted here.

use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use zeroize::Zeroize;

use super::{CONTEXT, VERSION, b64, is_b64url_len, unb64};

pub const RESUME_TYPE: &str = "e2ee-resume";
pub const RESUMED_TYPE: &str = "e2ee-resumed";
pub const RESUME_REFUSED_TYPE: &str = "e2ee-resume-refused";

/// Which end made a proof: the two never answer for each other.
#[derive(Clone, Copy)]
pub enum ResumeSide {
    Client,
    Server,
}

/// The session's resume key (HKDF purpose `resume`), present only on a transport session both ends declared resumable.
#[derive(Clone)]
pub struct ResumeKey([u8; 32]);

impl Drop for ResumeKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl ResumeKey {
    pub(crate) const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    fn mac(&self, side: ResumeSide, session: &str, challenge: &str) -> Hmac<Sha256> {
        let side = match side {
            ResumeSide::Client => "client",
            ResumeSide::Server => "server",
        };
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.0).expect("HMAC takes any key length");
        mac.update(format!("{CONTEXT}\0resume\0{side}\0{session}\0{challenge}").as_bytes());
        mac
    }

    /// The proof `side` makes of holding this key, for the kept session `session` on the leg challenged with `challenge`.
    pub fn proof(&self, side: ResumeSide, session: &str, challenge: &str) -> String {
        b64(&self.mac(side, session, challenge).finalize().into_bytes())
    }

    /// Whether `proof` is that proof (compared in constant time).
    pub fn verify(&self, side: ResumeSide, session: &str, challenge: &str, proof: &str) -> bool {
        unb64(proof).is_ok_and(|bytes| self.mac(side, session, challenge).verify_slice(&bytes).is_ok())
    }
}

/// A well-formed `e2ee-resume`: the new leg's challenge, the kept session's id and the phone's proof.
pub fn is_resume(value: &Value) -> bool {
    value["type"] == RESUME_TYPE
        && value["version"] == VERSION
        && value["challenge"].as_str().is_some_and(|c| is_b64url_len(c, 43))
        && value["session"].as_str().is_some_and(|c| is_b64url_len(c, 43))
        && value["proof"].as_str().is_some_and(|c| is_b64url_len(c, 43))
}

/// The phone's `e2ee-resume` for the kept session `session`, answering the new leg's `challenge`.
pub fn resume_message(key: &ResumeKey, session: &str, challenge: &str) -> Value {
    json!({ "type": RESUME_TYPE, "version": VERSION, "challenge": challenge, "session": session, "proof": key.proof(ResumeSide::Client, session, challenge) })
}

/// The PC's answer that the session goes on, with its own proof over the same leg.
pub fn resumed_message(key: &ResumeKey, session: &str, challenge: &str) -> Value {
    json!({ "type": RESUMED_TYPE, "version": VERSION, "proof": key.proof(ResumeSide::Server, session, challenge) })
}

/// The PC's answer that nothing is kept to resume: the leg's challenge still takes a full hello.
pub fn resume_refused_message() -> Value {
    json!({ "type": RESUME_REFUSED_TYPE, "version": VERSION })
}

/// Whether `answer` is the PC's `e2ee-resumed` for `session` on the leg challenged with `challenge`.
pub fn verify_resumed(key: &ResumeKey, session: &str, challenge: &str, answer: &Value) -> bool {
    answer["type"] == RESUMED_TYPE
        && answer["version"] == VERSION
        && answer["proof"].as_str().is_some_and(|proof| key.verify(ResumeSide::Server, session, challenge, proof))
}
