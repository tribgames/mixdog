//! The live client versions against Node's own modules (`record-client-versions.mjs`): the same
//! fetches at the same times, and the version each dialect then presents.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use serde_json::Value;

use super::*;
use crate::transport::http::HttpResponse;
use crate::transport::testing::Once;

pub(crate) struct TestEnv(pub HashMap<String, String>);

impl Environment for TestEnv {
    fn var(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

/// The scripted network: each request is logged, and answered from the queue (an empty queue or a
/// `fail` entry is a connection that never opens).
#[derive(Default)]
pub(crate) struct Net {
    pub log: Mutex<Vec<(String, BTreeMap<String, String>)>>,
    pub queue: Mutex<VecDeque<Value>>,
}

#[async_trait]
impl HttpSend for Net {
    async fn send(&self, request: WireRequest, _exchange: crate::transport::Exchange) -> Result<HttpResponse, ProviderError> {
        assert_eq!(request.method, "GET");
        let headers = request.headers.iter().map(|(k, v)| (k.to_lowercase(), v.clone())).collect();
        self.log.lock().unwrap().push((request.url, headers));
        let next = self.queue.lock().unwrap().pop_front();
        match next {
            Some(answer) if answer["fail"] != true => Ok(HttpResponse {
                status: answer["status"].as_u64().unwrap() as u16,
                headers: Vec::new(),
                body: Box::new(Once(Some(Bytes::from(answer["body"].as_str().unwrap().to_owned())))),
            }),
            _ => Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent)),
        }
    }
}

/// A manifest answering a version below the pinned floor is not believed; the floor itself and anything newer is.
#[test]
fn an_update_manifest_below_the_pinned_floor_is_rejected() {
    use crate::providers::google::auth::antigravity::VERSION_FALLBACK;
    assert!(!antigravity_version_acceptable("2.19.1"));
    assert!(!antigravity_version_acceptable("2.31.9"));
    assert!(antigravity_version_acceptable(VERSION_FALLBACK));
    assert!(antigravity_version_acceptable("2.33.0"));
    assert!(antigravity_version_acceptable("10.0.0"));
}

pub(crate) fn versions_in(dir: &std::path::Path, net: &Arc<Net>, env: HashMap<String, String>, clock: &Arc<AtomicU64>) -> Arc<ClientVersions> {
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let now = Arc::clone(clock);
    ClientVersions::with_clock(net.clone(), dir.to_owned(), io, Arc::new(TestEnv(env)), Arc::new(move || now.load(Ordering::SeqCst)))
}
/// `readLastKnownVersion` accepts only its own schema and a plain token; `rememberLastKnownVersion`
/// keeps the other clients' entries.
#[tokio::test]
async fn the_remembered_file_keeps_each_clients_entry_and_refuses_foreign_content() {
    let dir = tempfile::tempdir().unwrap();
    let net = Arc::new(Net::default());
    let clock = Arc::new(AtomicU64::new(7));
    let store = versions_in(dir.path(), &net, HashMap::new(), &clock);
    let known = LastKnown::new(
        dir.path().to_owned(),
        {
            let tokens = mixdog_rt::testing::tokens();
            CredentialIo { read: tokens.interactive_io, write: tokens.durability_io }
        },
        Arc::new(TestEnv(HashMap::new())),
        Arc::new(|| 7),
    );
    drop(store);
    known.remember("codex-cli", Some("0.170.0")).await;
    known.remember("grok-cli", Some("1.0.80")).await;
    known.remember("bad", Some("has space")).await;
    assert_eq!(known.read("codex-cli").await.as_deref(), Some("0.170.0"));
    assert_eq!(known.read("grok-cli").await.as_deref(), Some("1.0.80"));
    assert_eq!(known.read("bad").await, None);
    let file: Value = serde_json::from_slice(&mixdog_statefile::read_content(&dir.path().join(LAST_KNOWN_FILE)).unwrap().unwrap()).unwrap();
    assert_eq!(file["version"], 1);
    assert_eq!(file["entries"]["codex-cli"], serde_json::json!({ "value": "0.170.0", "fetchedAt": 7 }));
    known.remember("codex-cli", None).await;
    assert_eq!(known.read("codex-cli").await, None);
    assert_eq!(known.read("grok-cli").await.as_deref(), Some("1.0.80"));
    // Another build's schema is nobody's data.
    use mixdog_rt::LaneToken as _;
    let other = dir.path().join(LAST_KNOWN_FILE);
    mixdog_rt::testing::tokens()
        .durability_io
        .submit(&tokio_util::sync::CancellationToken::new(), move |lane| {
            mixdog_statefile::write_file(lane, &other, br#"{"version":2,"entries":{"grok-cli":{"value":"1.0.80"}}}"#, &mixdog_statefile::Opts::default())
        })
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(known.read("grok-cli").await, None);
}

/// The lookups that outlive their timers end at their windows: the npm read at 4 s and the update manifest at 5 s.
#[tokio::test(start_paused = true)]
async fn a_lookup_that_outlives_its_timer_ends_at_its_window() {
    use crate::transport::site_probe::TimingOut;

    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    for (dialect, seconds) in [(Dialect::Codex, 4), (Dialect::Antigravity, 5)] {
        let dir = tempfile::tempdir().unwrap();
        let transport = TimingOut::new();
        let versions =
            ClientVersions::with_clock(transport.clone(), dir.path().to_owned(), io.clone(), Arc::new(TestEnv(HashMap::new())), Arc::new(|| 1_000_000_000_000));
        versions.warm(dialect).await;
        let seen = transport.seen();
        assert_eq!((seen[0].after, seen[0].text.as_str()), (std::time::Duration::from_secs(seconds), "The operation was aborted due to timeout"));
    }
}

fn npm_ok(version: &str) -> Value {
    serde_json::json!({ "status": 200, "body": format!(r#"{{"version":"{version}"}}"#) })
}

fn cursor_ok(build: &str) -> Value {
    serde_json::json!({ "status": 200, "body": format!("https://downloads.cursor.com/lab/{build}/linux/x64/agent-cli.tar.gz") })
}

fn net_fail() -> Value {
    serde_json::json!({ "fail": true })
}

/// Codex model listings query the live version within the 24 h success TTL and immediately after a failed lookup,
/// without shortening the 24 h TTL that sends reuse; Grok and Cursor keep their normal `warm` TTL during listings.
#[tokio::test]
async fn a_listing_lookup_asks_again_within_the_day_ttl_and_immediately_after_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let net = Arc::new(Net::default());
    let clock = Arc::new(AtomicU64::new(1_800_000_000_000));
    let versions = versions_in(dir.path(), &net, HashMap::new(), &clock);

    net.queue.lock().unwrap().extend([npm_ok("0.171.0"), npm_ok("0.172.0"), net_fail(), npm_ok("0.173.0"), npm_ok("1.0.80"), cursor_ok("2026.11.01-aaaaaa")]);

    // Codex: initial send warm caches 0.171.0 for 24 h; a second send within the day does not re-query.
    versions.warm(Dialect::Codex).await;
    assert_eq!(versions.codex(), "0.171.0");
    assert_eq!(net.log.lock().unwrap().len(), 1);

    clock.fetch_add(60 * 60 * 1000, Ordering::SeqCst);
    versions.warm(Dialect::Codex).await;
    assert_eq!(net.log.lock().unwrap().len(), 1, "a send reuses the 24 h version cache");

    // A listing within the 24 h window queries npm and learns 0.172.0 immediately.
    for_listing(versions.warm(Dialect::Codex)).await;
    assert_eq!(net.log.lock().unwrap().len(), 2);
    assert_eq!(versions.codex_live().resolve_web(), ResolvedVersion { value: Some("0.172.0".into()), source: VersionSource::Live });

    // A failed listing lookup keeps the remembered web version as unconfirmed, does not shorten the 24 h window
    // established by the earlier success (so sends past 10 min still do not re-query), and lets the next listing ask again.
    for_listing(versions.warm(Dialect::Codex)).await;
    assert_eq!(net.log.lock().unwrap().len(), 3);
    assert_eq!(versions.codex_live().resolve_web(), ResolvedVersion { value: Some("0.172.0".into()), source: VersionSource::Remembered });
    assert_eq!(versions.codex_live().resolve_web().confirmed(), None);

    clock.fetch_add(15 * 60 * 1000, Ordering::SeqCst);
    versions.warm(Dialect::Codex).await;
    assert_eq!(net.log.lock().unwrap().len(), 3, "a failed listing lookup must not shorten the 24 h TTL for sends");

    for_listing(versions.warm(Dialect::Codex)).await;
    assert_eq!(net.log.lock().unwrap().len(), 4, "the next listing asks again immediately after a failure");
    assert_eq!(versions.codex_live().resolve_web(), ResolvedVersion { value: Some("0.173.0".into()), source: VersionSource::Live });

    // Grok and Cursor keep their normal warm TTL during listings and do not hit the registry again within 24 h.
    versions.warm(Dialect::Grok).await;
    assert_eq!(versions.grok(), "1.0.80");
    assert_eq!(net.log.lock().unwrap().len(), 5);
    for_listing(versions.warm(Dialect::Grok)).await;
    assert_eq!(versions.grok(), "1.0.80");
    assert_eq!(net.log.lock().unwrap().len(), 5, "Grok listings reuse the warm TTL");

    versions.warm(Dialect::Cursor).await;
    assert_eq!(versions.cursor(), "cli-2026.11.01-aaaaaa");
    assert_eq!(net.log.lock().unwrap().len(), 6);
    for_listing(versions.warm(Dialect::Cursor)).await;
    assert_eq!(versions.cursor(), "cli-2026.11.01-aaaaaa");
    assert_eq!(net.log.lock().unwrap().len(), 6, "Cursor listings reuse the warm TTL");
}

/// Codex listing resolution never substitutes the compiled floor, distinguishes live vs remembered web versions,
/// and honors explicit overrides.
#[tokio::test]
async fn codex_web_resolution_distinguishes_live_remembered_floor_and_explicit_override() {
    let dir = tempfile::tempdir().unwrap();
    let net = Arc::new(Net::default());
    let clock = Arc::new(AtomicU64::new(1_800_000_000_000));
    let versions = versions_in(dir.path(), &net, HashMap::new(), &clock);
    let live = versions.codex_live();

    // Before any lookup on a new install: sends still see the floor, listing sees no web version.
    assert_eq!(versions.codex(), CODEX_CLIENT_VERSION_FLOOR);
    assert_eq!(live.resolve_web(), ResolvedVersion { value: None, source: VersionSource::Floor });
    assert_eq!(live.resolve_web().confirmed(), None);

    // A live lookup below the compiled floor is still reported verbatim to the listing (never clamped to the floor).
    net.queue.lock().unwrap().push_back(npm_ok("0.165.0"));
    for_listing(versions.warm(Dialect::Codex)).await;
    assert_eq!(live.resolve_web(), ResolvedVersion { value: Some("0.165.0".into()), source: VersionSource::Live });
    assert_eq!(live.resolve_web().confirmed().as_deref(), Some("0.165.0"));

    // New process with only client-versions.json on disk and a failing network: remembered fallback, never confirmed.
    let failing = Arc::new(Net::default());
    failing.queue.lock().unwrap().push_back(net_fail());
    let restarted = versions_in(dir.path(), &failing, HashMap::new(), &clock);
    for_listing(restarted.warm(Dialect::Codex)).await;
    assert_eq!(restarted.codex_live().resolve_web(), ResolvedVersion { value: Some("0.165.0".into()), source: VersionSource::Remembered });
    assert_eq!(restarted.codex_live().resolve_web().confirmed(), None);

    // Disabled live lookups report VersionSource::Disabled when no web version is held.
    let disabled = versions_in(dir.path(), &failing, HashMap::from([("MIXDOG_DISABLE_LIVE_CLI_VERSIONS".to_owned(), "1".to_owned())]), &clock);
    assert_eq!(disabled.codex_live().resolve_web(), ResolvedVersion { value: None, source: VersionSource::Disabled });
    assert_eq!(disabled.codex_live().resolve_web().confirmed(), None);

    // Explicit override (like MIXDOG_CODEX_VERSION in builder_env) and literal Live values are treated as confirmed.
    let explicit: Live = "0.172.0".into();
    assert_eq!(explicit.resolve_web(), ResolvedVersion { value: Some("0.172.0".into()), source: VersionSource::Live });
    let empty: Live = "".into();
    assert_eq!(empty.resolve_web(), ResolvedVersion { value: None, source: VersionSource::Floor });
}
