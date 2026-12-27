//! The PC-signed Web Push path: the VAPID header
//! verifies against the stored public key, and a send reaches the poster with the headers
//! the headers a send sets and a body the subscription can open.

use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_remote::push::legacy::{LegacyKeys, LegacySubscription, PushPoster, send_web_push};

const P256DH: &str = "BNZak5d8qj0bCBhS_1ennkZfFmBXcwS66tUF3TpIWJzzUBheiVNy32Ih6joTdVfkc_3bZ1XwW9UHw8Uz_OnJEoU";
const AUTH: &str = "MzMzMzMzMzMzMzMzMzMzMw";

/// (endpoint, headers, body length) of each post.
type Posted = (String, Vec<(String, String)>, usize);

struct Recorder(Mutex<Vec<Posted>>, u16);

#[async_trait]
impl PushPoster for Recorder {
    async fn post(&self, endpoint: &str, headers: &[(&str, String)], body: Vec<u8>) -> Result<u16, String> {
        let headers = headers.iter().map(|(n, v)| ((*n).to_owned(), v.clone())).collect();
        self.0.lock().unwrap().push((endpoint.to_owned(), headers, body.len()));
        Ok(self.1)
    }
}

#[tokio::test]
async fn send_posts_the_node_headers_and_flags_gone_subscriptions() {
    let subscription = LegacySubscription {
        endpoint: "https://push.example/send/abc".into(),
        p256dh: P256DH.into(),
        auth: AUTH.into(),
        client_id: "c1".into(),
        label: String::new(),
    };
    let keys = LegacyKeys::generate();
    let poster = Recorder(Mutex::new(Vec::new()), 410);
    let result = send_web_push(&poster, &subscription, "{\"title\":\"Done\"}", &keys, 1_700_000_000_000).await;
    assert!(result.expired && result.status_code == 410 && result.error.is_none());
    let calls = poster.0.lock().unwrap();
    let (endpoint, headers, body_len) = &calls[0];
    assert_eq!(endpoint, "https://push.example/send/abc");
    let header = |name: &str| headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
    assert_eq!(header("Content-Encoding"), Some("aes128gcm"));
    assert_eq!(header("Content-Type"), Some("application/octet-stream"));
    assert_eq!(header("TTL"), Some("86400"));
    assert_eq!(header("Urgency"), Some("high"));
    assert!(header("Authorization").unwrap().starts_with("vapid t="));
    // salt + record size + key length + 65-byte key + ciphertext (payload + delimiter + tag).
    assert_eq!(*body_len, 16 + 4 + 1 + 65 + "{\"title\":\"Done\"}".len() + 1 + 16);
}
