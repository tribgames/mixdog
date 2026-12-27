//! Mixy's identity through `LeadService`: her persona and way-of-working files, her created flag and her appearance.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::mock::MockStatePublisher;
use mixdog_core_base::support::testing::request;
use mixdog_core_base::support::testing::scopes;
use mixdog_core_base::support::testing::value;
use mixdog_core_base::support::testing::with_op;
use serde_json::Value;
use serde_json::json;

use super::lead::LeadAppearance;
use super::lead_service::LeadService;
use super::*;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::ConfigLanes;

struct Quiet;

#[async_trait]
impl AgentEvidence for Quiet {
    async fn home_greeted(&self, _: &str) -> bool {
        false
    }
    async fn home_chatted(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
    async fn mixy_owns_routines(&self) -> Result<bool, String> {
        Ok(false)
    }
}

#[derive(Default)]
struct Published(AtomicUsize, AtomicUsize);

#[async_trait]
impl AgentEffects for Published {
    async fn agents_changed(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    async fn lead_status_changed(&self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
    async fn reload_routines(&self) -> Result<(), String> {
        Ok(())
    }
    async fn set_agent_route(&self, _: &str, _: &Value) -> Result<(), String> {
        Ok(())
    }
    async fn delete_owned_routines(&self, _: &str) -> Result<OwnedRoutines, String> {
        Ok(OwnedRoutines::default())
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    service: LeadService,
    published: Arc<Published>,
    data: std::path::PathBuf,
    n: std::sync::atomic::AtomicU64,
}

async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let config_path = dir.path().join("mixdog-config.json");
    std::fs::write(&config_path, "{}").unwrap();
    let (config, _) = Config::open(config_path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let (shipped, data, state) = (dir.path().join("shipped"), dir.path().join("data"), dir.path().join("state"));
    for folder in [&shipped, &data, &state] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let published = Arc::new(Published::default());
    let agents = AgentDefinitions::new(
        &shipped,
        &data,
        tokens.interactive_io,
        AgentRoutes::new(config.clone(), &data),
        Arc::new(Quiet),
        Arc::new(|| Value::Null),
        state.join("task"),
    )
    .with_writes(tokens.durability_io, published.clone(), Arc::new(String::new));
    let service = LeadService::new(Arc::new(agents), LeadAppearance::new(config), scopes(&state, "agent").await);
    Rig { _dir: dir, service, published, data, n: 1.into() }
}

impl Rig {
    async fn send(&self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        let n = self.n.fetch_add(1, Ordering::SeqCst);
        value(&self.service, request(method, with_op(params, n), Some(n))).await
    }

    async fn get(&self, method: &'static str) -> Value {
        value(&self.service, request(method, json!({}), None)).await.unwrap()
    }

    fn lead(&self, file: &str) -> Option<Vec<u8>> {
        std::fs::read(self.data.join("agents/lead").join(file)).ok()
    }
}

#[tokio::test]
async fn saving_the_persona_writes_the_text_and_an_empty_one_removes_the_file() {
    let rig = rig().await;
    assert_eq!(rig.send("agent/saveLeadPersona", json!({ "text": "  Warm and brief.  " })).await.unwrap(), json!("Warm and brief."));
    assert_eq!(rig.lead("PERSONA.md").unwrap(), b"Warm and brief.\n");
    assert_eq!(rig.get("agent/getLeadPersona").await, json!("Warm and brief."));
    assert_eq!(rig.published.0.load(Ordering::SeqCst), 1, "her threads take it from their next turn");
    assert_eq!(rig.send("agent/saveLeadPersona", json!({ "text": "" })).await.unwrap(), json!(""));
    assert!(rig.lead("PERSONA.md").is_none());
    assert_eq!(rig.get("agent/getLeadPersona").await, json!(""));
}
