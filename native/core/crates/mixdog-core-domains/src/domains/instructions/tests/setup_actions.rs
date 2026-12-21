//! The setup tool's harness text actions over the service: read with a revision, a save against it, and a save against
//! a moved-on or missing revision that writes nothing.

use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_core_ports::ports::setup_actions::SetupActions;
use mixdog_core_ports::ports::setup_actions::SetupCall;
use mixdog_protocol::ThreadId;
use mixdog_tools::orch::util::PortError;

use super::super::setup_actions::HarnessTextSetup;
use super::super::setup_actions::InstructionCalls;
use super::*;

/// The service as the setup tool reaches it: a save is an operation of its own.
struct Calls {
    service: Arc<InstructionsService>,
    next_op: AtomicU64,
}

#[async_trait]
impl InstructionCalls for Calls {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        if method.contains("save") {
            let n = self.next_op.fetch_add(1, Ordering::SeqCst) + 100;
            return value(&*self.service, request(method, with_op(params, n), Some(n))).await;
        }
        value(&*self.service, request(method, params, None)).await
    }
}

async fn act(setup: &HarnessTextSetup<Calls>, action: &str, text: Value) -> Result<Value, String> {
    let (args, thread) = (json!({ "action": action, "harnessText": text }), ThreadId::from("sess_lead"));
    match setup.run(&SetupCall { action, args: &args, thread: &thread }).await {
        Ok(value) => Ok(value),
        Err(PortError::Failed { message, .. }) => Err(message),
        Err(other) => panic!("{other:?}"),
    }
}

async fn setup_rig() -> (Rig, HarnessTextSetup<Calls>) {
    let rig = rig().await;
    let setup = HarnessTextSetup::new(Calls { service: rig.service.clone(), next_op: AtomicU64::new(0) });
    (rig, setup)
}

#[tokio::test]
async fn a_text_reads_with_its_revision_and_the_list_names_mixys_file() {
    let (_rig, setup) = setup_rig().await;
    let read = act(&setup, "read_harness_text", json!({ "group": "delegation", "id": "none" })).await.unwrap();
    assert!(!read["body"].as_str().unwrap().is_empty());
    assert_eq!(read["revision"].as_str().unwrap().len(), 24);
    let listed = act(&setup, "list_harness_texts", json!({ "group": "role" })).await.unwrap();
    let rows = listed["texts"].as_array().unwrap();
    assert!(rows.iter().any(|row| row["id"] == "lead" && row["revision"].is_string()));
    let mixy = rows.iter().find(|row| row["id"] == "mixy").expect("Mixy's instructions are listed");
    assert!(mixy.get("body").is_none(), "a listed row carries no body");
    let all = act(&setup, "list_harness_texts", json!({})).await.unwrap();
    assert!(all["texts"].as_array().unwrap().iter().any(|row| row["group"] == "outputStyle" && row["id"] == "common"));
}

#[tokio::test]
async fn a_save_against_the_current_revision_writes_and_answers_the_new_revision() {
    let (rig, setup) = setup_rig().await;
    let read = act(&setup, "read_harness_text", json!({ "group": "delegation", "id": "none" })).await.unwrap();
    let text = json!({ "group": "delegation", "id": "none", "body": "Work alone.", "expectedRevision": read["revision"] });
    let saved = act(&setup, "save_harness_text", text).await.unwrap();
    assert_ne!(saved["revision"], read["revision"]);
    assert_eq!(saved["modified"], true);
    let file = std::fs::read_to_string(rig.data.path().join("orchestration/none.md")).unwrap();
    assert_eq!(file.trim(), "Work alone.");
    let again = act(&setup, "read_harness_text", json!({ "group": "delegation", "id": "none" })).await.unwrap();
    assert_eq!(again["body"].as_str().unwrap().trim(), "Work alone.");
    assert_eq!(again["revision"], saved["revision"]);
}

#[tokio::test]
async fn a_stale_or_missing_revision_is_refused_and_nothing_is_written() {
    let (rig, setup) = setup_rig().await;
    let read = act(&setup, "read_harness_text", json!({ "group": "delegation", "id": "none" })).await.unwrap();
    let first = json!({ "group": "delegation", "id": "none", "body": "First.", "expectedRevision": read["revision"] });
    act(&setup, "save_harness_text", first).await.unwrap();
    // A save made against the text as it read before the first one.
    let stale = json!({ "group": "delegation", "id": "none", "body": "Second.", "expectedRevision": read["revision"] });
    let refused = act(&setup, "save_harness_text", stale).await.unwrap_err();
    assert!(refused.starts_with("INSTRUCTION_FILE_CONFLICT"), "{refused}");
    let missing = act(&setup, "save_harness_text", json!({ "group": "delegation", "id": "none", "body": "Third." })).await.unwrap_err();
    assert!(missing.starts_with("harnessText.expectedRevision is required"), "{missing}");
    let file = std::fs::read_to_string(rig.data.path().join("orchestration/none.md")).unwrap();
    assert_eq!(file.trim(), "First.");
    assert_eq!(*rig.announced.0.lock().unwrap(), 1, "only the first save announced a change");
}
