//! The Antigravity CLI's model list is one the account's process states, at the cost of a process and a conversation: one
//! read answers every asker of the same account and the same CLI version for a day.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use mixdog_ai::catalog::Ask;
use mixdog_ai::catalog::Capability;
use mixdog_ai::catalog::CatalogSnapshot;
use mixdog_ai::catalog::ModelSource;
use mixdog_ai::catalog::OauthModelCache;
use mixdog_ai::catalog::ProviderCatalog;
use mixdog_ai::catalog::RETRY_AFTER_MS;
use mixdog_ai::oauth::CredentialIo;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ListedRoster;
use mixdog_core_api::domain::provider::ModelListing;
use mixdog_core_api::domain::provider::ModelRecord;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::ReasoningOption;
use mixdog_core_api::domain::provider::RosterIdentity;
use mixdog_protocol::ProviderId;

const HOUR: i64 = 60 * 60 * 1000;
const START: i64 = 1_800_000_000_000;

fn who(account: &str, version: Option<&str>) -> RosterIdentity {
    RosterIdentity { account: Some(account.to_owned()), client_version: version.map(str::to_owned), ..Default::default() }
}

fn models() -> Vec<ModelRecord> {
    let mut thinking = ModelRecord::new("gemini-4-neon");
    thinking.display_name = Some("Gemini 4 Neon".into());
    thinking.context_window = Some(1_048_576);
    thinking.supports_images = Some(true);
    thinking.supports_reasoning = Some(true);
    thinking.efforts_stated = true;
    thinking.reasoning_levels = vec!["low".into(), "high".into()];
    thinking.default_reasoning_level = Some("high".into());
    thinking.picker.reasoning_options = vec![ReasoningOption { kind: "effort".into(), values: thinking.reasoning_levels.clone() }];
    let mut text_only = ModelRecord::new("gpt-oss-120b");
    text_only.name = Some("gpt-oss-120b".into());
    text_only.supports_images = Some(false);
    text_only.supports_reasoning = Some(false);
    text_only.efforts_stated = true;
    vec![thinking, text_only]
}

/// The CLI of the account signed in: each listing is one process and one conversation.
struct Cli {
    reads: AtomicUsize,
    identity: Mutex<RosterIdentity>,
    failing: Mutex<bool>,
}

#[async_trait]
impl ModelListing for Cli {
    async fn roster_identity(&self) -> RosterIdentity {
        self.identity.lock().unwrap().clone()
    }

    async fn list_models(&self) -> Result<Vec<ModelRecord>, ProviderError> {
        Ok(self.list_roster().await?.rows)
    }

    async fn list_roster(&self) -> Result<ListedRoster, ProviderError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        tokio::task::yield_now().await;
        if *self.failing.lock().unwrap() {
            return Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent));
        }
        Ok(ListedRoster::fetched(models(), self.identity.lock().unwrap().clone()))
    }
}

/// A provider that never answers.
#[derive(Default)]
struct Down(AtomicUsize);

#[async_trait]
impl ModelListing for Down {
    async fn list_models(&self) -> Result<Vec<ModelRecord>, ProviderError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
    }
}

struct Rig {
    dir: tempfile::TempDir,
    now: Arc<AtomicI64>,
    cli: Arc<Cli>,
}

impl Rig {
    fn new() -> Self {
        let cli = Cli { reads: AtomicUsize::new(0), identity: Mutex::new(who("acct-a", Some("1.6.0"))), failing: Mutex::new(false) };
        Self { dir: tempfile::tempdir().unwrap(), now: Arc::new(AtomicI64::new(START)), cli: Arc::new(cli) }
    }

    /// The provider as a newly started app has it: only the data directory is kept.
    fn source(&self) -> ModelSource {
        let (tokens, now) = (mixdog_rt::testing::tokens(), self.now.clone());
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let cache = OauthModelCache::new(self.dir.path().to_path_buf(), io).with_clock(Arc::new(move || now.load(Ordering::SeqCst)));
        ModelSource::new(ProviderId::from("acp-antigravity"), self.cli.clone()).with_oauth_cache(cache)
    }

    fn catalog(&self) -> ProviderCatalog {
        let now = self.now.clone();
        ProviderCatalog::new(CatalogSnapshot::default()).with_clock(Arc::new(move || now.load(Ordering::SeqCst) as u64))
    }

    fn reads(&self) -> usize {
        self.cli.reads.load(Ordering::SeqCst)
    }
}

/// Regression: a provider that stays missing makes the picker read the whole catalog every 30 s, and each of those reads
/// started the CLI again although its list had been read.
#[tokio::test]
async fn one_read_answers_every_asker_while_another_provider_keeps_failing() {
    let rig = Rig::new();
    let (catalog, down) = (rig.catalog(), Arc::new(Down::default()));
    let sources = [rig.source(), ModelSource::new(ProviderId::from("down"), down.clone())];
    futures::future::join_all((0..4).map(|_| catalog.refresh_asking(&sources, Ask::Due))).await;
    assert_eq!(rig.reads(), 1, "askers at once share one read");
    let asked = down.0.load(Ordering::SeqCst);
    for _ in 0..3 {
        rig.now.fetch_add(RETRY_AFTER_MS as i64, Ordering::SeqCst);
        catalog.refresh_asking(&sources, Ask::Due).await;
        catalog.revalidate_on_open(&sources).await;
    }
    assert_eq!(rig.reads(), 1, "its saved list answers the reads the failing provider causes");
    assert_eq!(down.0.load(Ordering::SeqCst), asked + 3, "the failing provider is asked again");
    assert_eq!(catalog.snapshot().models_of(&ProviderId::from("acp-antigravity")).len(), 2);

    rig.now.store(START + 23 * HOUR, Ordering::SeqCst);
    rig.catalog().refresh_asking(&[rig.source()], Ask::Due).await;
    assert_eq!(rig.reads(), 1, "nor does a restart within the day read it again");
}

#[tokio::test]
async fn age_another_version_another_account_and_a_forced_refresh_each_read_the_list_again() {
    let rig = Rig::new();
    let source = rig.source();
    source.list().await.unwrap();
    for (reads, identity) in [
        (2, who("acct-a", Some("1.7.0"))),
        // Not only a newer one: a different binary lists what it lists.
        (3, who("acct-a", Some("1.6.0"))),
        (4, who("acct-a", None)),
        (5, who("acct-b", None)),
    ] {
        *rig.cli.identity.lock().unwrap() = identity;
        source.list().await.unwrap();
        assert_eq!(rig.reads(), reads);
        source.list().await.unwrap();
        assert_eq!(rig.reads(), reads, "and then answers");
    }
    source.clone().bypassing_cache().list().await.unwrap();
    assert_eq!(rig.reads(), 6);
    rig.now.fetch_add(25 * HOUR, Ordering::SeqCst);
    source.list().await.unwrap();
    assert_eq!(rig.reads(), 7);
}

#[tokio::test]
async fn the_saved_list_is_the_one_that_was_read() {
    let rig = Rig::new();
    let read = rig.source().list().await.unwrap();
    let saved = rig.source().list().await.unwrap();
    assert_eq!(rig.reads(), 1);
    assert_eq!(saved, read);
    assert_eq!((saved[1].vision, saved[1].reasoning), (Capability::No, Capability::No), "what a model cannot do is kept");
}

#[tokio::test]
async fn a_failed_read_keeps_the_last_list_and_says_why() {
    let rig = Rig::new();
    rig.source().list().await.unwrap();
    rig.now.fetch_add(25 * HOUR, Ordering::SeqCst);
    *rig.cli.failing.lock().unwrap() = true;
    let shown = rig.source().listing().await.unwrap();
    assert_eq!(shown.rows.len(), 2);
    assert!(!shown.complete && shown.reason.is_some());
}
