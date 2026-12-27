//! The Devin sign-in: the token it stores is a credential from then on.

use std::sync::Arc;

use super::login::DevinLogin;
use crate::oauth::http::testing::Scripted;
use crate::oauth::{CredentialFile, CredentialIo, PkceProvider};
use crate::transport::HttpSend;

fn io() -> CredentialIo {
    let tokens = mixdog_rt::testing::tokens();
    CredentialIo { read: tokens.interactive_io, write: tokens.durability_io }
}

fn login(file: CredentialFile, http: Arc<dyn HttpSend>, now: u64) -> DevinLogin {
    DevinLogin::new(file, http).with_clock(Arc::new(move || now))
}

/// The token Devin's sign-in keeps (`token`, a field no OAuth grant names) is a credential from the moment it is kept:
/// a later text that repeats it is redacted (review 1124e).
#[tokio::test]
async fn the_token_a_sign_in_keeps_is_a_credential_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let scripted = Scripted::new(&[(200, r#"{"token":"devin-login-token-7a31c9e0"}"#)]);
    let provider = login(CredentialFile::new(dir.path().join("devin-oauth.json"), io()), scripted, 0);
    provider.exchange("the-code", "the-verifier", "unused").await.expect("signed in");
    assert_eq!(crate::oauth::carried::remembered().redact_str("echo devin-login-token-7a31c9e0 end"), "echo [REDACTED] end");
}
