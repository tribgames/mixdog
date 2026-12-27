//! The media lanes: what each provider's catalog projects to, what a lane's view and a resolved request say, whose credentials
//! a run uses, whether a lane is signed in, and how its catalog is fetched and kept.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_services::media::accounts::{AccountProbe, AccountScope, ScopedLaneSources, SelectedAccounts, StudioAccounts};
use mixdog_services::media::catalog::CatalogFailure;
use mixdog_services::media::catalog_fetch::{Auth, CatalogHttp, FetchError, HttpFailure, HttpReply, fetch_media_model_rows};
use mixdog_services::media::lanes::{CatalogRows, LaneSources};
use mixdog_services::media::probe::{AccountedProbe, AgentKeys, AgentSettings, FileAccountProbe, ProbeParts, ProviderAuth};
use mixdog_services::media::tool::PinnedAccounts;
use serde_json::{Value, json};
use sha2::Digest;

fn rows(list: Value) -> Result<CatalogRows, CatalogFailure> {
    Ok(CatalogRows { rows: list.as_array().unwrap().clone(), warning: None })
}

// ---- whose credentials a run uses ----

struct Selected(HashMap<String, String>);

#[async_trait]
impl SelectedAccounts for Selected {
    async fn selected(&self, provider: &str) -> Option<String> {
        self.0.get(provider).cloned()
    }
}

const ACCOUNT_A: &str = "aaaaaaaa-0000-0000-0000-000000000001";
const ACCOUNT_B: &str = "bbbbbbbb-0000-0000-0000-000000000002";

#[tokio::test]
async fn a_bound_account_outranks_the_selected_one_and_a_nested_binding_replaces_the_outer() {
    let data = Path::new("/data");
    let selected = Selected(HashMap::from([("grok-oauth".to_owned(), ACCOUNT_A.to_owned())]));
    let open = AccountScope::default();
    assert_eq!(open.account_id("grok-oauth", &selected).await, ACCOUNT_A, "the selected account when nothing is bound");
    assert_eq!(open.account_id("openai-oauth", &selected).await, "default");
    assert_eq!(open.account_id("xai", &selected).await, "default", "a provider that pools no accounts");
    let bound = open.with(data, "grok-oauth", ACCOUNT_B).unwrap();
    assert_eq!(bound.account_id("grok-oauth", &selected).await, ACCOUNT_B);
    assert_eq!(bound.auth_path(data, "grok-oauth", &selected).await, Some(data.join("provider-accounts").join("grok-oauth").join(format!("{ACCOUNT_B}.json"))));
    let nested = bound.with(data, "grok-oauth", "default").unwrap();
    assert_eq!(nested.account_id("grok-oauth", &selected).await, "default");
    assert_eq!(nested.auth_path(data, "grok-oauth", &selected).await, None, "the default account's file is where the provider keeps it");
    assert_eq!(open.auth_path(data, "grok-oauth", &selected).await, Some(data.join("provider-accounts").join("grok-oauth").join(format!("{ACCOUNT_A}.json"))));
    assert!(open.with(data, "xai", ACCOUNT_A).is_err() && open.with(data, "grok-oauth", "nope").is_err());
}

#[tokio::test]
async fn a_credential_file_the_host_bound_outranks_the_pool_and_is_what_the_default_account_falls_back_to() {
    let data = Path::new("/data");
    let selected = Selected(HashMap::from([("grok-oauth".to_owned(), ACCOUNT_A.to_owned())]));
    let host = AccountScope::under_host(vec![("grok-oauth".to_owned(), PathBuf::from("/host/grok.json"))]);
    assert_eq!(host.account_id("grok-oauth", &selected).await, "default");
    assert_eq!(host.auth_path(data, "grok-oauth", &selected).await, Some(PathBuf::from("/host/grok.json")));
    let in_scope = host.with(data, "grok-oauth", "default").unwrap();
    assert_eq!(in_scope.auth_path(data, "grok-oauth", &selected).await, Some(PathBuf::from("/host/grok.json")));
    let chosen = host.with(data, "grok-oauth", ACCOUNT_B).unwrap();
    assert_eq!(
        chosen.auth_path(data, "grok-oauth", &selected).await,
        Some(data.join("provider-accounts").join("grok-oauth").join(format!("{ACCOUNT_B}.json")))
    );
}

#[derive(Default)]
struct Probing {
    seen: Mutex<Vec<(String, Option<PathBuf>)>>,
}

#[async_trait]
impl AccountProbe for Probing {
    async fn authenticated(&self, lane: &str, account: Option<&Path>) -> bool {
        self.seen.lock().unwrap().push((lane.to_owned(), account.map(Path::to_owned)));
        lane == "grok-oauth"
    }
    async fn models(&self, lane: &str, account: Option<&Path>) -> Result<CatalogRows, CatalogFailure> {
        self.seen.lock().unwrap().push((format!("models:{lane}"), account.map(Path::to_owned)));
        Ok(CatalogRows { rows: vec![json!({"id": "grok-imagine-image"})], warning: None })
    }
}

#[tokio::test]
async fn the_lanes_of_a_pinned_account_read_that_accounts_credentials() {
    let data = tempfile::tempdir().unwrap();
    let probe = Arc::new(Probing::default());
    let accounts = StudioAccounts { data_dir: data.path().to_owned(), host: Vec::new(), selected: Arc::new(Selected(HashMap::new())), probe: probe.clone() };
    assert_eq!(accounts.provider_of("grok-oauth"), "grok-oauth");
    assert_eq!(accounts.provider_of("xai"), "");
    let lanes = accounts.lanes_as("grok-oauth", ACCOUNT_B).await.unwrap();
    let grok = lanes.iter().find(|l| l["id"] == "grok-oauth").unwrap();
    assert_eq!((grok["authenticated"].clone(), grok["image"]["defaultModel"].clone()), (json!(true), json!("grok-imagine-image")));
    let account_file = data.path().join("provider-accounts").join("grok-oauth").join(format!("{ACCOUNT_B}.json"));
    let seen = probe.seen.lock().unwrap().clone();
    assert!(seen.contains(&("grok-oauth".to_owned(), Some(account_file.clone()))) && seen.contains(&("models:grok-oauth".to_owned(), Some(account_file))));
    assert!(seen.contains(&("xai".to_owned(), None)), "a lane without accounts is probed with no file");
    assert!(accounts.lanes_as("grok-oauth", "bad").await.is_err());
    assert!(accounts.lanes_as("xai", ACCOUNT_A).await.is_err());
    let scoped = ScopedLaneSources {
        data_dir: data.path().to_owned(),
        scope: AccountScope::default(),
        selected: Arc::new(Selected(HashMap::new())),
        probe: probe.clone(),
    };
    assert!(scoped.authenticated("grok-oauth").await && !scoped.authenticated("xai").await);
}

// ---- whether a lane is signed in, and where its catalog comes from ----

struct Keys(HashMap<String, String>);

#[async_trait]
impl AgentKeys for Keys {
    async fn has(&self, provider: &str) -> bool {
        self.0.contains_key(provider)
    }
    async fn get(&self, provider: &str) -> Option<String> {
        self.0.get(provider).cloned()
    }
}

struct Settings {
    providers: Value,
    developer: bool,
}

impl AgentSettings for Settings {
    fn providers(&self) -> Value {
        self.providers.clone()
    }
    fn developer_enabled(&self, _: &str) -> bool {
        self.developer
    }
}

struct Oauth;

#[async_trait]
impl ProviderAuth for Oauth {
    async fn oauth(&self, _: &str, account: Option<&Path>) -> Result<Auth, FetchError> {
        Ok(Auth {
            token: "bearer".into(),
            base_url: "https://oauth.example".into(),
            project_id: Some(format!("project-of-{}", account.map_or("default".to_owned(), |a| a.display().to_string()))),
            account_id: None,
        })
    }
    async fn provider_rows(&self, _: &str, _: &Auth) -> Result<Value, FetchError> {
        Ok(json!([{"id": "gpt-5.1"}]))
    }
}

#[derive(Default)]
struct Net {
    replies: Mutex<Vec<Result<HttpReply, HttpFailure>>>,
    asked: Mutex<Vec<(String, Vec<(String, String)>, Duration)>>,
}

impl Net {
    fn with(replies: Vec<Result<HttpReply, HttpFailure>>) -> Arc<Self> {
        Arc::new(Self { replies: Mutex::new(replies), asked: Mutex::default() })
    }
}

#[async_trait]
impl CatalogHttp for Net {
    async fn get(&self, url: &str, headers: &[(String, String)], timeout: Duration) -> Result<HttpReply, HttpFailure> {
        self.asked.lock().unwrap().push((url.to_owned(), headers.to_vec(), timeout));
        let mut replies = self.replies.lock().unwrap();
        assert!(!replies.is_empty(), "an unexpected request: {url}");
        replies.remove(0)
    }
}

fn ok(body: Value) -> Result<HttpReply, HttpFailure> {
    Ok(HttpReply { status: 200, body: body.to_string() })
}

struct Rig {
    probe: AccountedProbe,
    data: tempfile::TempDir,
}

fn rig(keys: &[(&str, &str)], env: &[(&str, &str)], providers: Value, developer: bool, net: Arc<Net>) -> Rig {
    let data = tempfile::tempdir().unwrap();
    let env: HashMap<String, String> = env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let parts = ProbeParts {
        data_dir: data.path().to_owned(),
        lane: mixdog_rt::testing::tokens().durability_io,
        now: Arc::new(|| 1_800_000_000_000),
        env: Arc::new(move |name| env.get(name).cloned()),
        keys: Arc::new(Keys(keys.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())),
        settings: Arc::new(Settings { providers, developer }),
        provider_auth: Arc::new(Oauth),
        http: net.clone(),
        revision: Arc::new(|| "r1".to_owned()),
        acp_image: None,
        dreamina: None,
    };
    Rig { probe: AccountedProbe(Arc::new(FileAccountProbe::new(parts))), data }
}

#[tokio::test]
async fn an_api_key_lane_is_signed_in_when_its_key_is_known_and_never_on_a_remote_client() {
    let net = Net::with(vec![]);
    let with_keys = rig(&[("xai", "k"), ("gemini", "g"), ("openrouter", "o")], &[], json!({}), false, net.clone());
    for lane in ["xai", "gemini", "openrouter"] {
        assert!(with_keys.probe.authenticated(lane, None).await, "{lane}");
    }
    assert!(!with_keys.probe.authenticated("nano-gpt", None).await && !with_keys.probe.authenticated("nope", None).await);
    let remote = rig(&[("xai", "k")], &[("MIXDOG_MODEL_PROXY", "client")], json!({}), false, net);
    assert!(!remote.probe.authenticated("xai", None).await, "a server that proxies models holds none");
}

#[tokio::test]
async fn nano_gpt_is_signed_in_through_an_enabled_custom_endpoint_on_its_own_host_with_a_key() {
    let net = Net::with(vec![]);
    let provider = |extra: Value| {
        let mut base = json!({"type": "custom", "baseURL": "https://api.nano-gpt.com/api/v1", "apiKey": "k"});
        base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json!({"custom-nano": base})
    };
    assert!(rig(&[], &[], provider(json!({})), false, net.clone()).probe.authenticated("nano-gpt", None).await);
    for (extra, why) in [
        (json!({"enabled": false}), "disabled"),
        (json!({"auth": "none"}), "no auth"),
        (json!({"baseURL": "https://evil.example/v1"}), "another host"),
        (json!({"apiKey": ""}), "no key"),
    ] {
        assert!(!rig(&[], &[], provider(extra), false, net.clone()).probe.authenticated("nano-gpt", None).await, "{why}");
    }
    let by_env = rig(&[], &[("NANO_KEY", "x")], provider(json!({"apiKey": "", "apiKeyEnv": "NANO_KEY"})), false, net.clone());
    assert!(by_env.probe.authenticated("nano-gpt", None).await, "the key may come from a variable");
    let by_keychain = rig(&[("custom-nano", "x")], &[], provider(json!({"apiKey": ""})), false, net);
    assert!(by_keychain.probe.authenticated("nano-gpt", None).await, "or from the keychain");
}

#[tokio::test]
async fn two_accounts_of_one_provider_keep_their_catalogs_apart() {
    let r = rig(&[], &[], json!({}), false, Net::with(vec![]));
    let a = r.probe.models("antigravity-oauth", Some(Path::new("/a.json"))).await;
    let b = r.probe.models("antigravity-oauth", Some(Path::new("/b.json"))).await;
    assert!(a.is_ok() && b.is_ok());
    let cached: Vec<String> = std::fs::read_dir(r.data.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("studio-models-antigravity-oauth-"))
        .collect();
    assert_eq!(cached.len(), 2, "{cached:?}");
}

#[tokio::test]
async fn gemini_models_are_read_page_by_page_with_the_key_in_a_header() {
    let net = Net::with(vec![ok(json!({"models": [{"name": "models/a"}], "nextPageToken": "t k/1"})), ok(json!({"models": [{"name": "models/b"}]}))]);
    let rows = fetch_media_model_rows(net.as_ref(), "gemini", &Auth { token: "gk".into(), ..Auth::default() }).await.unwrap();
    assert_eq!(rows, json!([{"name": "models/a"}, {"name": "models/b"}]));
    let asked = net.asked.lock().unwrap().clone();
    assert_eq!(asked[0].0, "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000");
    assert_eq!(asked[1].0, "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000&pageToken=t+k%2F1");
    assert_eq!(asked[0].1, vec![("x-goog-api-key".to_owned(), "gk".to_owned())]);
    let bad = Net::with(vec![ok(json!({"nope": 1}))]);
    assert_eq!(fetch_media_model_rows(bad.as_ref(), "gemini", &Auth::default()).await.unwrap_err().message, "Invalid Gemini media catalog response");
}
