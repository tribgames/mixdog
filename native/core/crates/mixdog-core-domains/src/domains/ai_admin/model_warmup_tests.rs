//! The provider model cache's warm (`model_warmup.rs`) and the one load it shares with the readers, over the fake model endpoint of
//! `model_list_rig`.
//! Every wait is on a gate, a counter or a task that ends; a load held at the endpoint is the test's, not the scheduler's.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;

use super::model_list_rig::{Rig, custom_discovery, rig, seeds};
use super::model_warmup::{ModelWarmup, WarmupConfig, WarmupGates, WarmupMarks};
use mixdog_ai::admission::Admission;

#[derive(Default)]
struct Gates {
    busy: Mutex<Option<&'static str>>,
    closing: AtomicBool,
}

impl WarmupMarks for Gates {
    fn profile(&self, _event: &str, _detail: Option<Value>) {}
}

impl WarmupGates for Gates {
    fn busy(&self) -> Option<&'static str> {
        *self.busy.lock().unwrap()
    }
    fn closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }
    // The model warm never waits on the close; its tests set the flag.
    fn closed(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(std::future::pending())
    }
}

const ON: WarmupConfig = WarmupConfig { enabled: true, delay: Duration::ZERO, before_first_turn: false };

async fn scenario(name: &str) -> Rig {
    assert_eq!(name, "custom-discovery");
    rig(&custom_discovery(), &seeds(), false).await
}
fn warmup(rig: &Rig, config: WarmupConfig, gates: Arc<Gates>) -> Arc<ModelWarmup> {
    let warmup = ModelWarmup::new(config);
    warmup.bind(rig.service.clone(), gates).unwrap();
    warmup
}
fn hits(rig: &Rig) -> usize {
    rig.hits.load(Ordering::SeqCst)
}
/// A full read started while a load is held at the endpoint, and the wait until it has joined that load (the host
/// signals the join), so the release that follows cannot come before the reader is there.
async fn reader_joins(rig: &Rig) -> tokio::task::JoinHandle<Result<Vec<Value>, String>> {
    while let Ok(permit) = rig.host.joined.try_acquire() {
        permit.forget();
    }
    let service = rig.service.clone();
    let reader = tokio::spawn(async move { service.rows(false, false).await });
    rig.host.joined.acquire().await.unwrap().forget();
    reader
}
/// The endpoint requests one undisturbed full read of the profile makes.
async fn one_load() -> usize {
    let rig = scenario("custom-discovery").await;
    rig.service.rows(false, false).await.unwrap();
    assert!(hits(&rig) > 0);
    hits(&rig)
}
// One load, however many ask: a full reader that arrives while the warm's load is held at the endpoint joins it.
#[tokio::test]
async fn a_full_reader_overlapping_the_scheduled_warm_shares_its_one_load() {
    let single = one_load().await;
    let rig = scenario("custom-discovery").await;
    rig.gate.send_replace(false);
    let warm = warmup(&rig, ON, Arc::default());
    warm.start();
    rig.arrived.acquire().await.unwrap().forget();
    let reader = reader_joins(&rig).await;
    assert_eq!(rig.arrived.available_permits(), 0, "the reader started no load of its own");
    rig.gate.send_replace(true);
    let rows = reader.await.unwrap().unwrap();
    warm.settle().await;
    assert!(!rows.is_empty());
    assert!(rig.service.cache_loaded());
    assert_eq!(hits(&rig), single, "one load, counted at the endpoint");
}
// `invalidateProviderCaches` while the boot warm is loading: the load is not adopted. The first settled turn of the
// process schedules the warm again, once.
#[tokio::test]
async fn an_invalidation_during_the_boot_warm_refuses_it_and_the_first_turn_warms_again() {
    let rig = scenario("custom-discovery").await;
    // The load is held at its own listing, not at the startup catalog refresh it joins.
    rig.past_startup_refresh().await;
    rig.gate.send_replace(false);
    let warm = warmup(&rig, ON, Arc::default());
    warm.start();
    rig.arrived.acquire().await.unwrap().forget();
    rig.service.invalidate();
    rig.gate.send_replace(true);
    warm.settle().await;
    assert!(!rig.service.cache_loaded(), "the load that began before the invalidation fills nothing");
    warm.first_turn_settled();
    warm.settle().await;
    assert!(rig.service.cache_loaded(), "the first settled turn reschedules the warm");
    rig.service.invalidate();
    warm.first_turn_settled();
    warm.settle().await;
    assert!(!rig.service.cache_loaded(), "later settled turns do not (`isFirstTurnCompleted`)");
}
// `warmProviderModelCache()` of the account flows passes no `loadSecrets`: its load prepares no secret. A reader's load does.
#[tokio::test]
async fn the_account_change_warm_reads_no_secret() {
    let rig = scenario("custom-discovery").await;
    let base = rig.secret_reads.load(Ordering::SeqCst);
    let warm = warmup(&rig, WarmupConfig { enabled: false, delay: Duration::ZERO, before_first_turn: false }, Arc::default());
    warm.warm_now();
    warm.settle().await;
    assert_eq!(rig.secret_reads.load(Ordering::SeqCst), base, "the account warm reads no secret");
    rig.service.rows(false, false).await.unwrap();
    assert!(rig.secret_reads.load(Ordering::SeqCst) > base, "a load with secrets reads them");
}
