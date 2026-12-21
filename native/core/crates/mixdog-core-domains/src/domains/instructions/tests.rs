//! Replays the scenario of `goldens/instructions.json`, which
//! `tools/gen-instructions-golden.mjs` recorded from the 1.4.5 Node API over the same shipped
//! files (`goldens/instructions-shipped`).

#![allow(clippy::disallowed_methods, reason = "test setup: seeds and inspects the instruction files on the test thread")]

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use serde_json::Value;
use serde_json::json;

use super::*;
use mixdog_core_base::support::testing::request;
use mixdog_core_base::support::testing::scopes;
use mixdog_core_base::support::testing::value;
use mixdog_core_base::support::testing::with_op;

mod setup_actions;

struct Modes(Mutex<String>);

#[async_trait]
impl InstructionFilesMode for Modes {
    async fn set(&self, mode: &str) -> Result<Value, ToolModulesError> {
        if !["all", "agents", "claude", "off"].contains(&mode) {
            return Err(ToolModulesError::InvalidArgument("Instruction files must be one of all, agents, claude, off.".to_owned()));
        }
        *self.0.lock().unwrap() = mode.to_owned();
        Ok(json!({ "instructionFiles": mode }))
    }

    async fn current(&self) -> Value {
        json!({ "instructionFiles": *self.0.lock().unwrap() })
    }
}

#[derive(Default)]
struct Announced(Mutex<usize>);

#[async_trait]
impl InstructionsChanged for Announced {
    async fn changed(&self) {
        *self.0.lock().unwrap() += 1;
    }
}

struct StubPreview;

#[async_trait]
impl HarnessPreview for StubPreview {
    async fn preview(&self, request: HarnessPreviewRequest) -> Result<Value, String> {
        Ok(json!({
            "role": request.role.unwrap_or_else(|| "lead".into()),
            "model": request.model,
            "projectId": request.project_id,
            "text": "preview",
            "sections": [],
            "tailReminders": [],
        }))
    }

    async fn list_tools(&self) -> Result<Value, String> {
        let row = |id: &str| json!({ "id": id, "group": "files", "automatic": false, "disabled": false, "featureBlocked": false });
        Ok(json!([row("read"), row("shell"), row("memory"), row("mcp__srv__x")]))
    }
}

struct Rig {
    service: Arc<InstructionsService>,
    announced: Arc<Announced>,
    modes: Arc<Modes>,
    data: tempfile::TempDir,
    _shipped: Option<tempfile::TempDir>,
    next_op: u64,
}

impl Rig {
    async fn call(&mut self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        let mutating = !method.contains("list") && !method.contains("get") && !method.contains("preview");
        let (params, op) = if mutating {
            self.next_op += 1;
            (with_op(params, self.next_op), Some(self.next_op))
        } else {
            (params, None)
        };
        value(&*self.service, request(method, params, op)).await
    }
}

/// The code and the message of a refusal, as the wire carries them.
fn refusal(error: CoreError) -> (Option<String>, String) {
    match error {
        CoreError::DomainError { code, message: Some(message), detail: None, .. } => (code.map(|c| c.to_string()), message.to_string()),
        other => panic!("unexpected error {other:?}"),
    }
}

/// Node's `rmSync` refuses a directory with `ERR_FS_EISDIR` before any syscall.
#[test]
fn removing_a_directory_is_refused_as_node_refuses_it() {
    let dir = tempfile::tempdir().unwrap();
    let failure = mixdog_core_base::support::remove_file_forced(dir.path()).unwrap_err();
    let (code, message) = refusal(mixdog_core_base::support::io_failure("instructions", &failure));
    assert_eq!(code.as_deref(), Some("ERR_FS_EISDIR"));
    assert_eq!(message, format!("Path is a directory: rm returned EISDIR (is a directory) {}", dir.path().display()));
}

/// [`write_atomic`] as a durability-lane job.
fn write_on_lane(path: &std::path::Path, bytes: &[u8], backup: bool) -> Result<(), mixdog_core_base::support::FsFailure> {
    use mixdog_rt::LaneToken;
    let (path, bytes) = (path.to_owned(), bytes.to_vec());
    tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
        mixdog_rt::testing::tokens()
            .durability_io
            .submit(&tokio_util::sync::CancellationToken::new(), move |lane| write_atomic(lane, &path, &bytes, backup))
            .unwrap()
            .await
            .unwrap()
    })
}
#[test]
fn writers_of_one_file_never_collide_on_a_temp_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orchestration").join("none.md");
    let barrier = Arc::new(std::sync::Barrier::new(16));
    let writers: Vec<_> = (0..16)
        .map(|n| {
            let (path, barrier) = (path.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                (0..25).try_for_each(|i| write_on_lane(&path, format!("writer {n} round {i}\n").as_bytes(), true))
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap().unwrap();
    }
    assert!(std::fs::read_to_string(&path).unwrap().starts_with("writer "));
    let mut names: Vec<String> =
        std::fs::read_dir(path.parent().unwrap()).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["none.md", "none.md.bak"]);
}

#[test]
fn a_failed_write_reads_as_the_node_error_of_the_same_step() {
    use mixdog_core_base::support::FsFailure;
    use mixdog_core_base::support::FsStep;
    use mixdog_core_base::support::io_failure;

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("none.md");
    // Node: `rename '<tmp>' -> '<target>'`, EPERM on Windows (libuv's ACCESS_DENIED) over a read-only file, EISDIR elsewhere
    // over a directory that holds a file. (On Windows the rename over a directory is retried for seconds first.)
    if cfg!(windows) {
        std::fs::write(&target, "x").unwrap();
        mixdog_testkit::set_readonly(&target, true);
    } else {
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("inner"), "x").unwrap();
    }
    let failure = write_on_lane(&target, b"text", false).unwrap_err();
    let (code, description) = if cfg!(windows) { ("EPERM", "operation not permitted") } else { ("EISDIR", "illegal operation on a directory") };
    let (got_code, message) = refusal(io_failure("instructions", &failure));
    assert_eq!(got_code.as_deref(), Some(code));
    let shape = regex::Regex::new(&format!(
        "^{code}: {description}, rename '{}\\.mixdog-tmp-[0-9a-f]{{16}}' -> '{}'$",
        regex::escape(&target.display().to_string()),
        regex::escape(&target.display().to_string()),
    ))
    .unwrap();
    assert!(shape.is_match(&message), "{message}");
    // No temp file is left behind.
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["none.md"]);

    // The other steps, with the syscall each is in Node.
    let denied = |step| FsFailure { error: std::io::ErrorKind::NotFound.into(), step };
    let said = |step| refusal(io_failure("instructions", &denied(step))).1;
    let p = || std::path::PathBuf::from("/d/none.md");
    assert_eq!(said(FsStep::Mkdir(p())), "ENOENT: no such file or directory, mkdir '/d/none.md'");
    assert_eq!(said(FsStep::Open(p())), "ENOENT: no such file or directory, open '/d/none.md'");
    assert_eq!(said(FsStep::Read), "ENOENT: no such file or directory, read");
    assert_eq!(said(FsStep::Write), "ENOENT: no such file or directory, write");
    assert_eq!(said(FsStep::Fsync), "ENOENT: no such file or directory, fsync");
    assert_eq!(said(FsStep::Unlink(p())), "ENOENT: no such file or directory, unlink '/d/none.md'");
    assert_eq!(said(FsStep::Rename(p(), "/d/b".into())), "ENOENT: no such file or directory, rename '/d/none.md' -> '/d/b'");
}

const SAMPLE_SHIPPED_MODEL_RULE: &str = "---\nid: sample-shipped\nlabel: Sample Shipped\nmodel: sample-model\nrole: lead, bot\n---\n\nKeep replies concise.\n";

async fn rig_with_shipped_rules(shipped_rules: std::path::PathBuf, _shipped: Option<tempfile::TempDir>) -> Rig {
    let data = tempfile::tempdir().unwrap();
    let shipped = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
    let announced = Arc::new(Announced::default());
    let modes = Arc::new(Modes(Mutex::new("off".into())));
    let service = InstructionsService::new(
        InstructionPaths {
            shipped_orchestration: shipped.join("orchestration"),
            shipped_output_styles: shipped.join("output-styles"),
            shipped_rules,
            data_dir: data.path().to_owned(),
        },
        modes.clone(),
        announced.clone(),
        Arc::new(StubPreview),
        scopes(data.path(), "instructions").await,
        &mixdog_rt::testing::tokens(),
    );
    Rig { service, announced, modes, data, _shipped, next_op: 1 }
}

async fn rig() -> Rig {
    let shipped = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src/rules");
    rig_with_shipped_rules(shipped, None).await
}

async fn rig_with_shipped_model_rule(id: &str, markdown: &str) -> Rig {
    let shipped = tempfile::tempdir().unwrap();
    let rules = shipped.path().join("rules");
    std::fs::create_dir_all(rules.join("models")).unwrap();
    std::fs::write(rules.join(format!("models/{id}.md")), markdown).unwrap();
    rig_with_shipped_rules(rules, Some(shipped)).await
}
#[tokio::test(flavor = "multi_thread")]
async fn a_mutation_waits_for_the_lock_of_its_file() {
    let rig = rig().await;
    let user = rig.data.path().join("orchestration/none.md");
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        let lock = path_lock(&user);
        let _held = lock.lock().unwrap();
        held_tx.send(()).unwrap();
        release_rx.recv().unwrap();
    });
    held_rx.recv().unwrap();
    let service = rig.service.clone();
    let mut save = tokio::spawn(async move {
        let params = with_op(json!({ "input": { "group": "delegation", "id": "none", "body": "Locked" } }), 3);
        value(&*service, request("instructions/saveInstructionFile", params, Some(3))).await
    });
    // The check and the write of another mutation of the same file are in progress.
    assert!(mixdog_rt::time::timeout(std::time::Duration::from_millis(200), &mut save).await.is_err());
    release_tx.send(()).unwrap();
    holder.join().unwrap();
    assert_eq!(save.await.unwrap().unwrap()["body"], "Locked");
}
#[tokio::test]
async fn a_replayed_result_too_large_to_store_is_read_on_the_lane() {
    let rig = rig().await;
    let params = with_op(json!({ "input": { "group": "delegation", "id": "none", "body": "a".repeat(20_000) } }), 4);
    value(&*rig.service, request("instructions/saveInstructionFile", params.clone(), Some(4))).await.unwrap();
    // The lane drops a job whose caller is gone before it starts; a read made on the runtime
    // worker instead would not notice.
    let duplicate = request("instructions/saveInstructionFile", params, Some(4));
    duplicate.ctx.cancel.cancel();
    let error = value(&*rig.service, duplicate).await.unwrap_err();
    assert!(matches!(error, CoreError::Cancelled { .. }), "{error:?}");
}
#[tokio::test]
async fn a_repeated_op_changes_once_and_answers_the_same() {
    let mut rig = rig().await;
    let params = with_op(json!({ "input": { "group": "delegation", "id": "none", "body": "Once" } }), 9);
    let first = value(&*rig.service, request("instructions/saveInstructionFile", params.clone(), Some(9))).await.unwrap();
    let again = value(&*rig.service, request("instructions/saveInstructionFile", params, Some(9))).await.unwrap();
    assert_eq!(first, again);
    assert_eq!(*rig.announced.0.lock().unwrap(), 1);
    let _ = &mut rig;
}
#[tokio::test]
async fn the_mode_is_validated_and_stored_by_the_tool_modules() {
    let mut rig = rig().await;
    let set = rig.call("instructions/setInstructionFiles", json!({ "mode": "claude" })).await.unwrap();
    assert_eq!(set, json!({ "instructionFiles": "claude" }));
    assert_eq!(*rig.modes.0.lock().unwrap(), "claude");
    let refused = rig.call("instructions/setInstructionFiles", json!({ "mode": "everything" })).await.unwrap_err();
    assert_eq!(refusal(refused).1, "Instruction files must be one of all, agents, claude, off.");
}

#[tokio::test]
async fn new_groups_model_rule_crud_and_category_reset_work() {
    let mut rig = rig().await;
    let all = rig.call("instructions/listInstructionFiles", json!({})).await.unwrap();
    let entries = all.as_array().unwrap();
    assert!(entries.iter().any(|item| item["group"] == "outputStyle" && item["id"] == "common"));
    assert!(entries.iter().any(|item| item["group"] == "shared" && item["id"] == "05-tool-calls"));
    assert!(entries.iter().any(|item| item["group"] == "role" && item["id"] == "lead"));
    assert!(
        !entries
            .iter()
            .any(|item| item["group"] == "role" && ["lead-identity", "mixy", "lead-persona", "explorer"].contains(&item["id"].as_str().unwrap_or_default()))
    );
    let shipped_models: Vec<&str> = entries.iter().filter(|item| item["group"] == "model").filter_map(|item| item["id"].as_str()).collect();
    assert_eq!(shipped_models, ["opus-5-5-language"], "only the shipped opus language rule starts present");

    let roles_only = rig.call("instructions/listInstructionFiles", json!({ "group": "role" })).await.unwrap();
    assert_eq!(roles_only.as_array().unwrap().len(), 2);

    // Output style `common` override round-trips and removes user file when equal to shipped.
    let common_default = rig.call("instructions/getInstructionFile", json!({ "group": "outputStyle", "id": "common" })).await.unwrap();
    let common_saved = rig
        .call(
            "instructions/saveInstructionFile",
            json!({ "input": { "group": "outputStyle", "id": "common", "body": "Custom shared format.", "expectedRevision": common_default["revision"] } }),
        )
        .await
        .unwrap();
    assert_eq!(common_saved["modified"], true);
    assert_eq!(common_saved["userOverride"], true);
    assert!(common_saved.get("problem").is_none());
    let common_reverted = rig
        .call("instructions/saveInstructionFile", json!({ "input": { "group": "outputStyle", "id": "common", "body": common_default["defaultBody"] } }))
        .await
        .unwrap();
    assert_eq!(common_reverted["userOverride"], false);

    // Custom model rule CRUD and shipped refusal (using a temporary shipped-rule fixture).
    let mut shipped_rig = rig_with_shipped_model_rule("sample-shipped", SAMPLE_SHIPPED_MODEL_RULE).await;
    let listed = shipped_rig.call("instructions/listInstructionFiles", json!({ "group": "model" })).await.unwrap();
    let sample = listed.as_array().unwrap().iter().find(|item| item["id"] == "sample-shipped").expect("fixture shipped rule");
    assert_eq!(sample["shipped"], true);
    assert_eq!(sample["model"], json!(["sample-model"]));

    let created = shipped_rig
        .call(
            "instructions/saveModelRule",
            json!({ "input": { "id": "custom-gpt", "label": "Custom GPT", "model": ["gpt-5"], "body": "Keep answers short." } }),
        )
        .await
        .unwrap();
    assert_eq!(created["shipped"], false);
    assert_eq!(created["label"], "Custom GPT");
    assert!(shipped_rig.call("instructions/saveModelRule", json!({ "input": { "id": "../bad", "body": "x" } })).await.is_err());
    assert!(shipped_rig.call("instructions/deleteModelRule", json!({ "id": "sample-shipped" })).await.is_err());

    // Override shipped model rule + harness meta, then reset `model` category preserving custom rule.
    let _ = shipped_rig
        .call(
            "instructions/saveModelRule",
            json!({ "input": { "id": "sample-shipped", "label": "Sample Shipped", "model": ["sample-model"], "body": "Override." } }),
        )
        .await
        .unwrap();
    std::fs::write(shipped_rig.data.path().join("rules/models/sample-shipped.md.bak"), "bak").unwrap();
    let meta = shipped_rig
        .call(
            "instructions/saveHarnessMeta",
            json!({ "input": { "disabledBlocks": ["model/sample-shipped", "model/custom-gpt", "shared/05-tool-calls"], "order": { "model": ["custom-gpt"] }, "disabledTools": ["shell"] } }),
        )
        .await
        .unwrap();
    assert_eq!(meta["disabledTools"], json!(["shell"]));

    let reset_model = shipped_rig.call("instructions/resetHarnessCategory", json!({ "category": "model" })).await.unwrap();
    assert_eq!(reset_model["removed"], json!(["model/sample-shipped"]));
    assert!(!shipped_rig.data.path().join("rules/models/sample-shipped.md").exists());
    assert!(!shipped_rig.data.path().join("rules/models/sample-shipped.md.bak").exists());
    assert!(shipped_rig.data.path().join("rules/models/custom-gpt.md").exists(), "custom model rule preserved");
    assert_eq!(reset_model["meta"]["disabledBlocks"], json!(["model/custom-gpt", "shared/05-tool-calls"]));
    assert!(reset_model["meta"]["order"].as_object().unwrap().is_empty());

    // Idempotent second reset succeeds with empty `removed`.
    let reset_again = shipped_rig.call("instructions/resetHarnessCategory", json!({ "category": "model" })).await.unwrap();
    assert_eq!(reset_again["removed"], json!([]));

    let deleted = shipped_rig.call("instructions/deleteModelRule", json!({ "id": "custom-gpt" })).await.unwrap();
    assert_eq!(deleted, json!({ "id": "custom-gpt", "deleted": true }));
    assert!(!shipped_rig.data.path().join("rules/models/custom-gpt.md").exists());

    let preview = rig.call("instructions/previewHarness", json!({ "options": { "role": "explorer", "model": "claude-opus-5-5" } })).await.unwrap();
    assert_eq!(preview["role"], "explorer");
}

#[tokio::test]
async fn project_instructions_crud_bridge_strip_catalog_and_reset_preservation() {
    let mut rig = rig().await;

    // `listInstructionFiles` lists `common` even before any file exists on disk.
    let initial = rig.call("instructions/listInstructionFiles", json!({ "group": "project" })).await.unwrap();
    let rows = initial.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "common");
    assert_eq!(rows[0]["shipped"], false);
    assert_eq!(rows[0]["custom"], false);
    assert_eq!(rows[0]["body"], "");
    let initial_rev = rows[0]["revision"].as_str().unwrap().to_owned();

    // Save `common`, enforce optimistic-concurrency revision conflict, and save custom project.
    let saved_common = rig
        .call("instructions/saveProjectInstruction", json!({ "input": { "id": "common", "body": "Shared coding rule.", "expectedRevision": initial_rev } }))
        .await
        .unwrap();
    assert_eq!(saved_common["body"], "Shared coding rule.");
    assert_eq!(saved_common["modified"], true);
    assert!(*rig.announced.0.lock().unwrap() >= 1);

    let conflict = rig
        .call("instructions/saveProjectInstruction", json!({ "input": { "id": "common", "body": "Stale.", "expectedRevision": initial_rev } }))
        .await
        .unwrap_err();
    assert_eq!(refusal(conflict).0.as_deref(), Some("INSTRUCTION_FILE_CONFLICT"));

    let alpha_dir = tempfile::tempdir().unwrap();
    let alpha_path = alpha_dir.path().to_str().unwrap().to_owned();
    let saved_alpha = rig
        .call("instructions/saveProjectInstruction", json!({ "input": { "id": "alpha", "label": "Alpha", "projectPath": alpha_path, "body": "Alpha rule." } }))
        .await
        .unwrap();
    assert_eq!(saved_alpha["custom"], true);
    assert_eq!(saved_alpha["path"], alpha_path);
    assert!(rig.call("instructions/saveProjectInstruction", json!({ "input": { "id": "../bad", "body": "x" } })).await.is_err());
    assert!(rig.call("instructions/saveProjectInstruction", json!({ "input": { "id": "alpha", "body": "   " } })).await.is_err());
    assert!(rig.call("instructions/resetInstructionFile", json!({ "group": "project", "id": "alpha" })).await.is_err());

    // `saveHarnessMeta` strips automatic bridge tools; `project/*` disabled blocks survive category resets.
    let meta = rig
        .call("instructions/saveHarnessMeta", json!({ "input": { "disabledBlocks": ["project/alpha"], "disabledTools": ["load_tool", "CALL_TOOL", "grep"] } }))
        .await
        .unwrap();
    assert_eq!(meta["disabledTools"], json!(["grep"]));
    // `classDisabledTools` is accepted as a whole object: unknown classes and bridge tools dropped, a key left out of
    // the patch is gone, other fields kept.
    let meta = rig
        .call("instructions/saveHarnessMeta", json!({ "input": { "classDisabledTools": { "agent": ["shell", "load_tool"], "bot": [], "worker": ["read"] } } }))
        .await
        .unwrap();
    assert_eq!(meta["classDisabledTools"], json!({ "agent": ["shell"], "bot": [] }));
    assert_eq!(meta["disabledTools"], json!(["grep"]));
    // `classToolLoading` round-trips as a whole object holding only overrides: a key the catalog knows takes its exact tool
    // id, one it does not (a server's tool while offline) is kept as given, as `classDisabledTools` keeps names; an unknown
    // class, a bridge tool and an entry equal to the class default are dropped; a value other than `eager`/`deferred` is refused.
    let meta = rig
        .call(
            "instructions/saveHarnessMeta",
            json!({ "input": { "classToolLoading": {
                "lead": { "Memory": "eager", "read": "eager", "load_tool": "deferred", "mcp__srv__x": "eager", "mcp__offline__tool": "eager" },
                "bot": { "react": "deferred" },
                "agent": { " SHELL ": "deferred" },
                "worker": { "read": "deferred" },
            } } }),
        )
        .await
        .unwrap();
    let lead = json!({ "mcp__offline__tool": "eager", "mcp__srv__x": "eager", "memory": "eager" });
    assert_eq!(meta["classToolLoading"], json!({ "agent": { "shell": "deferred" }, "lead": lead }));
    assert_eq!(meta["classDisabledTools"], json!({ "agent": ["shell"], "bot": [] }));
    let read_back = rig.call("instructions/getHarnessMeta", json!({})).await.unwrap();
    assert_eq!(read_back["classToolLoading"], meta["classToolLoading"]);
    // Another class's change saved while that server is still disconnected keeps its override.
    let mut whole = meta["classToolLoading"].clone();
    whole["bot"] = json!({ "shell": "deferred" });
    let meta = rig.call("instructions/saveHarnessMeta", json!({ "input": { "classToolLoading": whole } })).await.unwrap();
    assert_eq!(meta["classToolLoading"]["lead"], lead, "the offline server's override survives");
    assert_eq!(meta["classToolLoading"]["bot"], json!({ "shell": "deferred" }));
    assert!(rig.call("instructions/saveHarnessMeta", json!({ "input": { "classToolLoading": { "lead": { "read": "lazy" } } } })).await.is_err());
    assert!(rig.call("instructions/saveHarnessMeta", json!({ "input": { "classToolLoading": { "lead": ["read"] } } })).await.is_err());

    // Every accepted reset category (including `flow`) leaves user project instructions and `project/*` intact.
    for category in ["system", "model", "tools", "style", "mode", "flow", "roles"] {
        let res = rig.call("instructions/resetHarnessCategory", json!({ "category": category })).await.unwrap();
        if category == "tools" {
            assert!(res["meta"].get("classDisabledTools").is_none(), "the tools reset clears classDisabledTools: {}", res["meta"]);
            assert!(res["meta"].get("classToolLoading").is_none(), "the tools reset clears classToolLoading: {}", res["meta"]);
        }
        assert_eq!(res["category"], category);
        assert!(rig.data.path().join("projects/common.md").is_file(), "category {category} deleted common.md");
        assert!(rig.data.path().join("projects/alpha.md").is_file(), "category {category} deleted alpha.md");
        assert_eq!(res["meta"]["disabledBlocks"], json!(["project/alpha"]), "category {category} touched project/alpha");
    }

    // `listHarnessTools` and `previewHarness` `projectId` route through `HarnessPreview`.
    let tools = rig.call("instructions/listHarnessTools", json!({})).await.unwrap();
    assert_eq!(tools.as_array().unwrap().len(), 4);
    let preview = rig.call("instructions/previewHarness", json!({ "options": { "projectId": "alpha" } })).await.unwrap();
    assert_eq!(preview["projectId"], "alpha");

    // Delete custom project and clear `common`; `common` stays listed.
    let del_alpha = rig.call("instructions/deleteProjectInstruction", json!({ "id": "alpha" })).await.unwrap();
    assert_eq!(del_alpha, json!({ "id": "alpha", "deleted": true, "cleared": false }));
    assert!(rig.call("instructions/deleteProjectInstruction", json!({ "id": "alpha" })).await.is_err());

    let del_common = rig.call("instructions/deleteProjectInstruction", json!({ "id": "common" })).await.unwrap();
    assert_eq!(del_common, json!({ "id": "common", "deleted": true, "cleared": true }));
    let del_common_again = rig.call("instructions/deleteProjectInstruction", json!({ "id": "common" })).await.unwrap();
    assert_eq!(del_common_again, json!({ "id": "common", "deleted": false, "cleared": true }));
    let after = rig.call("instructions/listInstructionFiles", json!({ "group": "project" })).await.unwrap();
    assert_eq!(after.as_array().unwrap().len(), 1);
    assert_eq!(after[0]["body"], "");
}

#[tokio::test]
async fn a_project_instruction_for_a_folder_is_saved_under_the_id_its_turns_read() {
    let mut rig = rig().await;
    let work = tempfile::tempdir().unwrap();
    let save = |id: &str, path: &std::path::Path| json!({ "input": { "id": id, "projectPath": path.to_str().unwrap(), "body": "Only here." } });

    // A folder with an id: the file takes the slug of that id, whatever the caller named it.
    let marked = work.path().join("marked");
    std::fs::create_dir_all(marked.join(".mixdog")).unwrap();
    std::fs::write(marked.join(".mixdog/project.id"), "Beta App\n").unwrap();
    let saved = rig.call("instructions/saveProjectInstruction", save("other", &marked)).await.unwrap();
    assert_eq!(saved["id"], "beta-app");
    assert!(rig.data.path().join("projects/beta-app.md").is_file());
    assert!(!rig.data.path().join("projects/other.md").exists());

    // A folder without one gets the requested id as its marker, which is what its turns then resolve.
    let bare = work.path().join("bare");
    std::fs::create_dir_all(&bare).unwrap();
    let saved = rig.call("instructions/saveProjectInstruction", save("gamma", &bare)).await.unwrap();
    assert_eq!(saved["id"], "gamma");
    let lane = mixdog_rt::testing::tokens().durability_io;
    assert_eq!(mixdog_services::memory::project::resolve_project_id(lane, &bare).await.unwrap().as_deref(), Some("gamma"));

    // A folder that cannot hold an id is refused rather than saved under a key no turn reads.
    assert!(rig.call("instructions/saveProjectInstruction", save("delta", &work.path().join("missing"))).await.is_err());
    assert!(rig.call("instructions/saveProjectInstruction", save("delta", std::path::Path::new("relative"))).await.is_err());
    assert!(!rig.data.path().join("projects/delta.md").exists());

    // A missing folder or a file inside a marked project never borrows that project's id.
    let repo = work.path().join("repo");
    std::fs::create_dir_all(repo.join(".mixdog")).unwrap();
    std::fs::write(repo.join(".mixdog/project.id"), "repo\n").unwrap();
    std::fs::write(repo.join("notes.txt"), "text").unwrap();
    assert!(rig.call("instructions/saveProjectInstruction", save("delta", &repo.join("missing"))).await.is_err());
    assert!(rig.call("instructions/saveProjectInstruction", save("delta", &repo.join("notes.txt"))).await.is_err());
    assert!(!rig.data.path().join("projects/repo.md").exists());

    // An unmarked folder inside a marked one becomes a project of its own, as adding it to the catalog does.
    let subapp = repo.join("subapp");
    std::fs::create_dir_all(&subapp).unwrap();
    let saved = rig.call("instructions/saveProjectInstruction", save("subapp", &subapp)).await.unwrap();
    assert_eq!(saved["id"], "subapp");
    assert_eq!(std::fs::read_to_string(subapp.join(".mixdog/project.id")).unwrap(), "subapp\n");
    assert!(!rig.data.path().join("projects/repo.md").exists());

    // The all-projects instruction takes no folder.
    assert!(rig.call("instructions/saveProjectInstruction", save("common", &marked)).await.is_err());
    assert!(!rig.data.path().join("projects/common.md").exists());
    assert_eq!(rig.call("instructions/getInstructionFile", json!({ "group": "project", "id": "beta-app" })).await.unwrap()["body"], "Only here.");

    // A refused save leaves no marker behind.
    let refused = work.path().join("refused");
    std::fs::create_dir_all(&refused).unwrap();
    let oversized = json!({ "input": { "id": "refused", "projectPath": refused.to_str().unwrap(), "body": "x".repeat(300_000) } });
    assert!(rig.call("instructions/saveProjectInstruction", oversized).await.is_err());
    assert!(!refused.join(".mixdog").exists());
}

#[test]
fn a_drive_root_or_the_home_folder_is_no_project_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().ancestors().last().unwrap();
    assert!(too_broad(root, None));
    assert!(too_broad(dir.path(), Some(dir.path())));
    assert!(!too_broad(&dir.path().join("app"), Some(dir.path())));
}

#[tokio::test]
async fn resetting_the_all_projects_instruction_clears_it() {
    let mut rig = rig().await;
    rig.call("instructions/saveProjectInstruction", json!({ "input": { "id": "common", "body": "Everywhere." } })).await.unwrap();
    let reset = rig.call("instructions/resetInstructionFile", json!({ "group": "project", "id": "common" })).await.unwrap();
    assert_eq!(reset["body"], "");
    assert_eq!(reset["userOverride"], false);
    assert!(!rig.data.path().join("projects/common.md").exists());
    assert!(rig.call("instructions/resetInstructionFile", json!({ "group": "project", "id": "common" })).await.is_err());
}

#[tokio::test]
async fn concurrent_create_only_model_and_project_saves_keep_one_winner() {
    for (method, group) in [("instructions/saveModelRule", "model"), ("instructions/saveProjectInstruction", "project")] {
        let mut rig = rig().await;
        let create = |body: &str, op| {
            let params = with_op(json!({ "input": { "id": "race", "body": body, "expectedRevision": "" } }), op);
            value(&*rig.service, request(method, params, Some(op)))
        };
        let (first, second) = tokio::join!(create("First", 21), create("Second", 22));
        let (winner, conflict) = match (first, second) {
            (Ok(_), Err(error)) => ("First", error),
            (Err(error), Ok(_)) => ("Second", error),
            other => panic!("{method}: expected exactly one create, got {other:?}"),
        };
        assert_eq!(refusal(conflict).0.as_deref(), Some(CONFLICT));
        assert_eq!(*rig.announced.0.lock().unwrap(), 1);
        let saved = rig.call("instructions/getInstructionFile", json!({ "group": group, "id": "race" })).await.unwrap();
        assert_eq!(saved["body"], winner, "{method}");
        let legacy = rig.call(method, json!({ "input": { "id": "race", "body": "Legacy update" } })).await.unwrap();
        assert_eq!(legacy["body"], "Legacy update");
    }
}

#[tokio::test]
async fn create_only_model_save_cannot_override_a_shipped_id() {
    let mut rig = rig_with_shipped_model_rule("sample-shipped", SAMPLE_SHIPPED_MODEL_RULE).await;
    let id = "sample-shipped";
    let method = "instructions/saveModelRule";
    let error = rig.call(method, json!({ "input": { "id": id, "body": "Collision", "expectedRevision": "" } })).await.unwrap_err();
    assert_eq!(refusal(error).0.as_deref(), Some(CONFLICT));
    let shipped = rig.call("instructions/getInstructionFile", json!({ "group": "model", "id": id })).await.unwrap();
    assert_eq!(shipped["userOverride"], false);
    let edited = rig.call(method, json!({ "input": { "id": id, "body": "Override", "expectedRevision": shipped["revision"] } })).await.unwrap();
    assert_eq!(edited["body"], "Override");
}

#[tokio::test]
async fn model_and_project_mutations_reject_stale_explicit_null_and_underscore_slugs() {
    let mut rig = rig().await;

    let bad_model = rig.call("instructions/saveModelRule", json!({ "input": { "id": "bad_slug", "body": "x" } })).await.unwrap_err();
    assert!(!refusal(bad_model).1.contains('_'));
    let bad_proj = rig.call("instructions/saveProjectInstruction", json!({ "input": { "id": "bad_slug", "body": "x" } })).await.unwrap_err();
    assert!(!refusal(bad_proj).1.contains('_'));

    let model = rig.call("instructions/saveModelRule", json!({ "input": { "id": "rev-model", "body": "Initial model." } })).await.unwrap();
    let model_rev = model["revision"].as_str().unwrap().to_owned();
    let stale = "000000000000000000000000";

    for (method, params) in [
        ("instructions/saveModelRule", json!({ "input": { "id": "rev-model", "body": "Stale.", "expectedRevision": stale } })),
        ("instructions/deleteModelRule", json!({ "id": "rev-model", "expectedRevision": stale })),
        ("instructions/saveModelRule", json!({ "input": { "id": "rev-model", "body": "Null.", "expectedRevision": Value::Null } })),
        ("instructions/deleteModelRule", json!({ "id": "rev-model", "expectedRevision": Value::Null })),
    ] {
        let err = rig.call(method, params).await.unwrap_err();
        assert_eq!(refusal(err).0.as_deref(), Some("INSTRUCTION_FILE_CONFLICT"), "{method}");
    }
    assert_eq!(rig.call("instructions/getInstructionFile", json!({ "group": "model", "id": "rev-model" })).await.unwrap()["body"], "Initial model.");
    rig.call("instructions/deleteModelRule", json!({ "id": "rev-model", "expectedRevision": model_rev })).await.unwrap();

    let proj = rig.call("instructions/saveProjectInstruction", json!({ "input": { "id": "rev-proj", "body": "Initial project." } })).await.unwrap();
    let proj_rev = proj["revision"].as_str().unwrap().to_owned();
    for (method, params) in [
        ("instructions/saveProjectInstruction", json!({ "input": { "id": "rev-proj", "body": "Null.", "expectedRevision": Value::Null } })),
        ("instructions/deleteProjectInstruction", json!({ "id": "rev-proj", "expectedRevision": Value::Null })),
        ("instructions/deleteProjectInstruction", json!({ "id": "rev-proj", "expectedRevision": stale })),
    ] {
        let err = rig.call(method, params).await.unwrap_err();
        assert_eq!(refusal(err).0.as_deref(), Some("INSTRUCTION_FILE_CONFLICT"), "{method}");
    }
    assert_eq!(rig.call("instructions/getInstructionFile", json!({ "group": "project", "id": "rev-proj" })).await.unwrap()["body"], "Initial project.");
    rig.call("instructions/deleteProjectInstruction", json!({ "id": "rev-proj", "expectedRevision": proj_rev })).await.unwrap();
}

#[tokio::test]
async fn reset_harness_category_with_malformed_meta_preserves_overrides_and_notifies_on_partial_failure() {
    let mut rig = rig().await;
    rig.call("instructions/saveInstructionFile", json!({ "input": { "group": "shared", "id": "05-tool-calls", "body": "Override 1." } })).await.unwrap();
    let user = rig.data.path().join("rules/shared/05-tool-calls.md");
    let bak = rig.data.path().join("rules/shared/05-tool-calls.md.bak");
    std::fs::write(&bak, "backup").unwrap();
    let meta_path = rig.data.path().join("harness.json");
    std::fs::write(&meta_path, "{malformed").unwrap();

    let announced_before = *rig.announced.0.lock().unwrap();
    assert!(rig.call("instructions/resetHarnessCategory", json!({ "category": "system" })).await.is_err());
    assert!(user.is_file(), "override must stay intact when harness.json is malformed");
    assert!(bak.is_file(), "backup must stay intact when harness.json is malformed");
    assert_eq!(*rig.announced.0.lock().unwrap(), announced_before);

    // Valid metadata is validated first and committed only after all file removals succeed:
    // if the first `.bak` fails, nothing changes, the disabled override stays disabled, and `changed()` does not fire.
    std::fs::write(&meta_path, r#"{"disabledBlocks":["shared/05-tool-calls","shared/10-tool-workflow"]}"#).unwrap();
    std::fs::remove_file(&bak).unwrap();
    std::fs::create_dir_all(&bak).unwrap();
    std::fs::write(bak.join("keep"), "x").unwrap();

    assert!(rig.call("instructions/resetHarnessCategory", json!({ "category": "system" })).await.is_err());
    assert!(user.is_file(), "primary must stay intact when removing .bak fails");
    let meta_after_fail = rig.call("instructions/getHarnessMeta", json!({})).await.unwrap();
    assert_eq!(meta_after_fail["disabledBlocks"], json!(["shared/05-tool-calls", "shared/10-tool-workflow"]));
    assert_eq!(*rig.announced.0.lock().unwrap(), announced_before);

    // Partial failure (first override removed, later `.bak` fails) notifies listeners while keeping metadata intact.
    std::fs::remove_dir_all(&bak).unwrap();
    rig.call("instructions/saveInstructionFile", json!({ "input": { "group": "shared", "id": "10-tool-workflow", "body": "Override 2." } })).await.unwrap();
    let user2 = rig.data.path().join("rules/shared/10-tool-workflow.md");
    let bak2 = rig.data.path().join("rules/shared/10-tool-workflow.md.bak");
    std::fs::create_dir_all(&bak2).unwrap();
    std::fs::write(bak2.join("keep"), "x").unwrap();
    let announced_before_partial = *rig.announced.0.lock().unwrap();

    assert!(rig.call("instructions/resetHarnessCategory", json!({ "category": "system" })).await.is_err());
    assert!(!user.exists(), "first override was removed before later failure");
    assert!(user2.is_file(), "second override stays intact when its .bak fails");
    let meta_after_partial = rig.call("instructions/getHarnessMeta", json!({})).await.unwrap();
    assert_eq!(meta_after_partial["disabledBlocks"], json!(["shared/05-tool-calls", "shared/10-tool-workflow"]));
    assert_eq!(*rig.announced.0.lock().unwrap(), announced_before_partial + 1);

    std::fs::remove_dir_all(&bak2).unwrap();
    let retried = rig.call("instructions/resetHarnessCategory", json!({ "category": "system" })).await.unwrap();
    assert_eq!(retried["removed"], json!(["shared/10-tool-workflow"]));
    assert!(!user2.exists());
    assert!(!meta_path.exists());
}

#[tokio::test]
async fn equal_to_shipped_save_removes_stale_backup() {
    let mut rig = rig().await;

    let orig = rig.call("instructions/getInstructionFile", json!({ "group": "delegation", "id": "none" })).await.unwrap();
    rig.call("instructions/saveInstructionFile", json!({ "input": { "group": "delegation", "id": "none", "body": "Edit 1." } })).await.unwrap();
    rig.call("instructions/saveInstructionFile", json!({ "input": { "group": "delegation", "id": "none", "body": "Edit 2." } })).await.unwrap();
    let none = rig.data.path().join("orchestration/none.md");
    let none_bak = rig.data.path().join("orchestration/none.md.bak");
    assert!(none.is_file() && none_bak.is_file());
    rig.call("instructions/saveInstructionFile", json!({ "input": { "group": "delegation", "id": "none", "body": orig["defaultBody"] } })).await.unwrap();
    assert!(!none.exists());
    assert!(!none_bak.exists(), "stale .bak must be removed on equal-to-shipped save");

    let mut model_rig = rig_with_shipped_model_rule("sample-shipped", SAMPLE_SHIPPED_MODEL_RULE).await;
    let orig_model = model_rig.call("instructions/getInstructionFile", json!({ "group": "model", "id": "sample-shipped" })).await.unwrap();
    model_rig
        .call("instructions/saveModelRule", json!({ "input": { "id": "sample-shipped", "label": orig_model["label"], "body": "Edit 1." } }))
        .await
        .unwrap();
    let sample = model_rig.data.path().join("rules/models/sample-shipped.md");
    let sample_bak = model_rig.data.path().join("rules/models/sample-shipped.md.bak");
    std::fs::write(&sample_bak, "stale").unwrap();
    model_rig
        .call(
            "instructions/saveModelRule",
            json!({
                "input": {
                    "id": "sample-shipped",
                    "label": orig_model["label"],
                    "provider": orig_model["provider"],
                    "model": orig_model["model"],
                    "language": orig_model["language"],
                    "role": orig_model["role"],
                    "body": orig_model["defaultBody"],
                }
            }),
        )
        .await
        .unwrap();
    assert!(!sample.exists());
    assert!(!sample_bak.exists(), "stale model .bak must be removed on equal-to-shipped save");
}

#[tokio::test]
async fn delete_and_reset_remove_backup_before_primary_for_retryability() {
    let mut rig = rig().await;
    let block_bak = |bak: &std::path::Path| {
        let _ = std::fs::remove_file(bak);
        std::fs::create_dir_all(bak).unwrap();
        std::fs::write(bak.join("keep"), "x").unwrap();
    };

    rig.call("instructions/saveModelRule", json!({ "input": { "id": "retry-model", "body": "Keep." } })).await.unwrap();
    let model = rig.data.path().join("rules/models/retry-model.md");
    let model_bak = rig.data.path().join("rules/models/retry-model.md.bak");
    block_bak(&model_bak);
    assert!(rig.call("instructions/deleteModelRule", json!({ "id": "retry-model" })).await.is_err());
    assert!(model.is_file(), "model file must stay intact if .bak removal fails");
    std::fs::remove_dir_all(&model_bak).unwrap();
    rig.call("instructions/deleteModelRule", json!({ "id": "retry-model" })).await.unwrap();
    assert!(!model.exists());

    rig.call("instructions/saveProjectInstruction", json!({ "input": { "id": "retry-proj", "body": "Keep." } })).await.unwrap();
    let proj = rig.data.path().join("projects/retry-proj.md");
    let proj_bak = rig.data.path().join("projects/retry-proj.md.bak");
    block_bak(&proj_bak);
    assert!(rig.call("instructions/deleteProjectInstruction", json!({ "id": "retry-proj" })).await.is_err());
    assert!(proj.is_file(), "project file must stay intact if .bak removal fails");
    std::fs::remove_dir_all(&proj_bak).unwrap();
    rig.call("instructions/deleteProjectInstruction", json!({ "id": "retry-proj" })).await.unwrap();
    assert!(!proj.exists());

    rig.call("instructions/saveInstructionFile", json!({ "input": { "group": "delegation", "id": "none", "body": "Override." } })).await.unwrap();
    let none = rig.data.path().join("orchestration/none.md");
    let none_bak = rig.data.path().join("orchestration/none.md.bak");
    block_bak(&none_bak);
    assert!(rig.call("instructions/resetInstructionFile", json!({ "group": "delegation", "id": "none" })).await.is_err());
    assert!(none.is_file(), "override must stay intact if .bak removal fails during reset");
    std::fs::remove_dir_all(&none_bak).unwrap();
    rig.call("instructions/resetInstructionFile", json!({ "group": "delegation", "id": "none" })).await.unwrap();
    assert!(!none.exists());
}

/// The bot conduct an earlier version kept as the `bot` role file moves once to the bot-mode shared rule; an edited
/// shared rule already there is kept and the old copy is retired.
#[tokio::test]
async fn an_edited_bot_role_file_moves_to_the_bot_mode_rule_once() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().unwrap();
    let old = data.path().join("rules/agent-mode/AGENT_MODE.md");
    let new = data.path().join("rules/shared/90-bot-mode.md");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, "# Bot Mode\n\n- Mine.\n").unwrap();
    let cancel = mixdog_rt::CancellationToken::new();
    let run_move = || {
        let root = data.path().to_path_buf();
        on_lane(tokens.durability_io, &cancel, move |lane| move_shared_rule_files(lane, &root))
    };
    run_move().await.unwrap().unwrap();
    assert!(!old.exists());
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "# Bot Mode\n\n- Mine.\n");
    run_move().await.unwrap().unwrap();
    assert!(new.is_file(), "a second run leaves the moved copy alone");

    std::fs::write(&old, "older").unwrap();
    run_move().await.unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "# Bot Mode\n\n- Mine.\n", "the shared rule's own edit wins");
    assert!(!old.exists(), "the stale copy is retired so a later reset cannot bring it back");
}

/// Mixy's rule edited under the old `agent-mode` folder moves to `bot-mode` once; an edit already there wins.
#[tokio::test]
async fn an_edited_mixy_rule_moves_to_the_bot_mode_folder_once() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().unwrap();
    let old = data.path().join("rules/agent-mode/MIXY.md");
    let new = data.path().join("rules/bot-mode/MIXY.md");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, "- Mine.\n").unwrap();
    let cancel = mixdog_rt::CancellationToken::new();
    let run_move = || {
        let root = data.path().to_path_buf();
        on_lane(tokens.durability_io, &cancel, move |lane| move_shared_rule_files(lane, &root))
    };
    run_move().await.unwrap().unwrap();
    assert!(!old.exists());
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "- Mine.\n");

    std::fs::write(&old, "older").unwrap();
    run_move().await.unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "- Mine.\n", "the bot-mode edit wins");
    assert!(!old.exists());
}

/// A renumbered shared rule keeps the user's edit, its backup, its switch and its place in a dragged order.
#[tokio::test]
async fn a_renumbered_shared_rule_keeps_the_users_edit_switch_and_order() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().unwrap();
    let shared = data.path().join("rules/shared");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("25-plan.md"), "Mine.").unwrap();
    std::fs::write(shared.join("25-plan.md.bak"), "Before.").unwrap();
    std::fs::write(shared.join("72-bot-mode.md"), "Bots.").unwrap();
    std::fs::write(shared.join("90-bot-mode.md.bak"), "Stale orphan.").unwrap();
    std::fs::write(shared.join("40-editing.md"), "Stale.").unwrap();
    std::fs::write(shared.join("25-editing.md"), "Current.").unwrap();
    std::fs::write(shared.join("52-plan.md.bak"), "Orphan.").unwrap();
    let root = data.path().to_path_buf();
    on_lane(tokens.durability_io, &mixdog_rt::CancellationToken::new(), move |lane| move_shared_rule_files(lane, &root)).await.unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(shared.join("52-plan.md")).unwrap(), "Mine.");
    assert_eq!(std::fs::read_to_string(shared.join("52-plan.md.bak")).unwrap(), "Before.");
    assert_eq!(std::fs::read_to_string(shared.join("90-bot-mode.md")).unwrap(), "Bots.");
    assert!(!shared.join("90-bot-mode.md.bak").exists(), "orphaned backup beside absent target is dropped");
    assert_eq!(std::fs::read_to_string(shared.join("25-editing.md")).unwrap(), "Current.", "an edit under the new id wins");
    for gone in ["25-plan.md", "25-plan.md.bak", "72-bot-mode.md", "40-editing.md"] {
        assert!(!shared.join(gone).exists(), "{gone} is retired");
    }

    let mut meta = HarnessMeta {
        disabled_blocks: vec!["shared/80-memory".into(), "shared/05-tool-calls".into(), "model/80-memory".into(), "role/bot".into()],
        order: [("shared".to_owned(), vec!["72-bot-mode".to_owned(), "10-tool-workflow".to_owned(), "15-skills".to_owned()])].into(),
        disabled_tools: Vec::new(),
        class_disabled_tools: Default::default(),
        class_tool_loading: Default::default(),
    };
    rename_shared_ids(&mut meta);
    assert_eq!(meta.disabled_blocks, ["shared/72-memory", "shared/05-tool-calls", "model/80-memory", "shared/90-bot-mode"]);
    assert_eq!(meta.order["shared"], ["90-bot-mode", "10-tool-workflow", "50-skills"]);
}

#[test]
fn a_shared_rule_states_who_it_is_for() {
    let condition = shared_rule_condition("---\ntools: agent, session\nfor: bots\n---\n# Body\n");
    assert_eq!(condition.tools, ["agent", "session"]);
    assert_eq!(condition.roles, ["bots"]);
    assert_eq!(shared_rule_condition("# No frontmatter\n"), SharedRuleCondition::default());
}

#[tokio::test]
async fn shared_override_fences_roles_reset_and_partial_migration_hold() {
    let mut rig = rig().await;
    let saved =
        rig.call("instructions/saveInstructionFile", json!({ "input": { "group": "shared", "id": "05-tool-calls", "body": "---\nfoo\n---" } })).await.unwrap();
    assert_eq!(saved["body"], "---\nfoo\n---");
    assert_eq!(saved["userOverride"], true);
    assert_eq!(saved["modified"], true);
    assert!(saved.get("problem").is_none_or(Value::is_null));

    rig.call(
        "instructions/saveHarnessMeta",
        json!({ "input": { "disabledBlocks": ["role/lead", "role/mixy", "role/bot"], "order": { "role": ["agent", "lead"] }, "disabledTools": [] } }),
    )
    .await
    .unwrap();
    let shared = rig.data.path().join("rules/shared");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("25-plan.md"), "Blocked.").unwrap();
    std::fs::create_dir_all(shared.join("52-plan.md.bak")).unwrap();
    std::fs::write(shared.join("52-plan.md.bak/keep"), "x").unwrap();
    std::fs::write(shared.join("72-bot-mode.md"), "Still moves.").unwrap();
    assert!(migrate_shared_rules(rig.data.path().to_path_buf(), &mixdog_rt::testing::tokens()).await.is_err());
    assert_eq!(std::fs::read_to_string(shared.join("90-bot-mode.md")).unwrap(), "Still moves.", "later moves still run after an error");

    let reset_roles = rig.call("instructions/resetHarnessCategory", json!({ "category": "roles" })).await.unwrap();
    assert_eq!(reset_roles["meta"]["disabledBlocks"], json!(["role/mixy", "shared/90-bot-mode"]));
    assert!(reset_roles["meta"]["order"].as_object().unwrap().get("role").is_none());
}

/// A user's own system rule: created under a `user-` id from its title and placed last in the written-out order, listed
/// among the shared rules with `custom`, edited under its revision, switched and reordered like a shipped rule, never
/// reset (one rule or the category), and deleted with its place and switch; a shipped id is refused throughout.
#[tokio::test]
async fn custom_system_rules_are_created_edited_kept_on_reset_and_deleted() {
    let mut rig = rig().await;
    let shipped = shipped_shared_ids(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src/rules"));
    let shared = rig.data.path().join("rules/shared");
    let meta = |rig: &Rig| load_harness_meta(rig.data.path()).unwrap();

    let created = rig.call("instructions/saveSystemRule", json!({ "input": { "label": " My  Rule! ", "body": "Always cite sources.\r\n" } })).await.unwrap();
    assert_eq!(
        (created["id"].as_str(), created["label"].as_str(), created["body"].as_str()),
        (Some("user-my-rule"), Some("My Rule!"), Some("Always cite sources."))
    );
    assert_eq!((created["group"].as_str(), created["custom"].as_bool()), (Some("shared"), Some(true)));
    assert_eq!(std::fs::read_to_string(shared.join("user-my-rule.md")).unwrap(), "---\nlabel: \"My Rule!\"\n---\n\nAlways cite sources.\n");
    let order = meta(&rig).order["shared"].clone();
    assert_eq!(order[..shipped.len()], shipped[..], "the order the prompt had is written out before the new rule");
    assert_eq!(order[shipped.len()..], ["user-my-rule"]);
    assert_eq!(*rig.announced.0.lock().unwrap(), 1);

    // An order the user already set keeps its place; the second rule of the same title takes the next free id, last.
    let mut moved = order.clone();
    moved.rotate_right(1);
    rig.call("instructions/saveHarnessMeta", json!({ "input": { "order": { "shared": moved } } })).await.unwrap();
    let second = rig.call("instructions/saveSystemRule", json!({ "input": { "label": "My rule", "body": "Second." } })).await.unwrap();
    let second_id = second["id"].as_str().unwrap().to_owned();
    assert!(second_id.starts_with("user-my-rule-") && second_id != "user-my-rule", "{second_id}");
    let order = meta(&rig).order["shared"].clone();
    assert_eq!(order[0], "user-my-rule");
    assert_eq!(order.last(), Some(&second_id));

    let listed = rig.call("instructions/listInstructionFiles", json!({ "group": "shared" })).await.unwrap();
    let rows = listed.as_array().unwrap();
    assert_eq!(rows.len(), shipped.len() + 2);
    assert!(rows[..shipped.len()].iter().all(|row| row.get("custom").is_none()), "shipped rows carry no custom flag");
    assert_eq!(rows[shipped.len()]["label"], "My Rule!");

    // Edit: under its revision, through either method, the title kept by the plain-text save.
    let stale =
        rig.call("instructions/saveSystemRule", json!({ "input": { "id": "user-my-rule", "label": "X", "body": "Y", "expectedRevision": "stale" } })).await;
    assert_eq!(refusal(stale.unwrap_err()).0.as_deref(), Some(CONFLICT));
    let edited = rig
        .call(
            "instructions/saveSystemRule",
            json!({ "input": { "id": "user-my-rule", "label": "Sources", "body": "Cite.", "expectedRevision": created["revision"] } }),
        )
        .await
        .unwrap();
    assert_eq!((edited["label"].as_str(), edited["body"].as_str()), (Some("Sources"), Some("Cite.")));
    let plain =
        rig.call("instructions/saveInstructionFile", json!({ "input": { "group": "shared", "id": "user-my-rule", "body": "Cite always." } })).await.unwrap();
    assert_eq!((plain["label"].as_str(), plain["custom"].as_bool()), (Some("Sources"), Some(true)));
    assert!(rig.call("instructions/saveSystemRule", json!({ "input": { "id": "user-missing", "label": "A", "body": "B" } })).await.is_err());

    // A shipped id is never created, replaced or deleted here; a custom rule is never reset.
    let first_shipped = shipped[0].clone();
    assert!(rig.call("instructions/saveSystemRule", json!({ "input": { "id": first_shipped, "label": "A", "body": "B" } })).await.is_err());
    assert!(rig.call("instructions/deleteSystemRule", json!({ "id": first_shipped })).await.is_err());
    assert!(rig.call("instructions/resetInstructionFile", json!({ "group": "shared", "id": "user-my-rule" })).await.is_err());
    assert!(shared.join("user-my-rule.md").is_file());

    rig.call("instructions/saveHarnessMeta", json!({ "input": { "disabledBlocks": ["shared/user-my-rule", format!("shared/{first_shipped}")] } }))
        .await
        .unwrap();
    let reset = rig.call("instructions/resetHarnessCategory", json!({ "category": "system" })).await.unwrap();
    assert_eq!(reset["meta"]["disabledBlocks"], json!(["shared/user-my-rule"]));
    let order = meta(&rig).order["shared"].clone();
    assert_eq!(order[..shipped.len()], shipped[..]);
    assert_eq!(order[shipped.len()..], ["user-my-rule".to_owned(), second_id.clone()]);
    assert!(shared.join("user-my-rule.md").is_file() && shared.join(format!("{second_id}.md")).is_file());

    let deleted = rig.call("instructions/deleteSystemRule", json!({ "id": "user-my-rule" })).await.unwrap();
    assert_eq!(deleted, json!({ "id": "user-my-rule", "deleted": true }));
    assert!(!shared.join("user-my-rule.md").exists());
    let after = meta(&rig);
    assert!(after.disabled_blocks.is_empty());
    assert!(!after.order["shared"].contains(&"user-my-rule".to_owned()));
    assert!(rig.call("instructions/getInstructionFile", json!({ "group": "shared", "id": "user-my-rule" })).await.is_err());
    assert!(rig.call("instructions/deleteSystemRule", json!({ "id": "user-my-rule" })).await.is_err());
    assert!(rig.call("instructions/saveSystemRule", json!({ "input": { "label": " ", "body": "B" } })).await.is_err());
}

#[test]
fn custom_system_rule_ids_come_from_the_title() {
    let none = |_: &str| false;
    assert_eq!(new_custom_system_rule_id("Cite Sources!", "op-1", none), "user-cite-sources");
    let [base, own] = custom_system_rule_id_candidates("a", "op-1");
    assert_eq!(base, "user-a");
    assert!(own.starts_with("user-a-") && own.len() == "user-a-".len() + 8, "{own}");
    assert_eq!(new_custom_system_rule_id("a", "op-1", |id| id == base), own, "a taken title takes the op's own id");
    assert_ne!(own, custom_system_rule_id_candidates("a", "op-2")[1], "another op, another id");
    assert_eq!(new_custom_system_rule_id("a", "op-1", |id| id == base || id == own), format!("{own}-2"));
    assert!(is_custom_system_rule_id(&new_custom_system_rule_id(&"x".repeat(300), "op-1", none)));
    // Titles with nothing to spell an id from get one of their own creation, never a shared `user-rule`.
    let (first, second) = (new_custom_system_rule_id("한국어 규칙", "op-1", none), new_custom_system_rule_id("다른 규칙", "op-2", none));
    assert!(first.starts_with("user-rule-") && second.starts_with("user-rule-") && first != second, "{first} {second}");
    assert!(is_custom_system_rule_id(&first));
    assert_eq!(first, new_custom_system_rule_id("한국어 규칙", "op-1", none), "one creation, one id");
}

/// A failed `harness.json` leaves no half change: an unreadable one writes no rule file on create and deletes none.
#[tokio::test]
async fn a_custom_rule_is_created_or_deleted_with_its_order_or_not_at_all() {
    let mut rig = rig().await;
    let shared = rig.data.path().join("rules/shared");
    let created = rig.call("instructions/saveSystemRule", json!({ "input": { "label": "Kept", "body": "Kept." } })).await.unwrap();
    std::fs::write(rig.data.path().join("harness.json"), "{ not json").unwrap();
    assert!(rig.call("instructions/saveSystemRule", json!({ "input": { "label": "Lost", "body": "Lost." } })).await.is_err());
    assert!(!shared.join("user-lost.md").exists(), "no rule without its place in the order");
    assert!(rig.call("instructions/deleteSystemRule", json!({ "id": "user-kept" })).await.is_err());
    assert!(shared.join("user-kept.md").is_file(), "no deletion without its order change");
    assert_eq!(created["id"], "user-kept");
}

/// A delete confirmed against an older revision does not take a rule changed or recreated since.
#[tokio::test]
async fn a_stale_delete_of_a_custom_rule_is_refused() {
    let mut rig = rig().await;
    let created = rig.call("instructions/saveSystemRule", json!({ "input": { "label": "Mine", "body": "First." } })).await.unwrap();
    let stale = created["revision"].clone();
    rig.call("instructions/deleteSystemRule", json!({ "id": "user-mine", "expectedRevision": stale })).await.unwrap();
    let again = rig.call("instructions/saveSystemRule", json!({ "input": { "label": "Mine", "body": "Recreated." } })).await.unwrap();
    assert_eq!(again["id"], "user-mine");
    let refused = rig.call("instructions/deleteSystemRule", json!({ "id": "user-mine", "expectedRevision": stale })).await.unwrap_err();
    assert_eq!(refusal(refused).0.as_deref(), Some(CONFLICT));
    assert!(rig.data.path().join("rules/shared/user-mine.md").is_file());
    rig.call("instructions/deleteSystemRule", json!({ "id": "user-mine", "expectedRevision": again["revision"] })).await.unwrap();
}

/// A duplicate of a create whose result was too large to keep answers the rule that op created, not a look-alike.
#[tokio::test]
async fn a_replayed_large_create_answers_its_own_rule() {
    let rig = rig().await;
    let params = |op| with_op(json!({ "input": { "label": "Big", "body": "b".repeat(20_000) } }), op);
    let first = value(&*rig.service, request("instructions/saveSystemRule", params(21), Some(21))).await.unwrap();
    let second = value(&*rig.service, request("instructions/saveSystemRule", params(22), Some(22))).await.unwrap();
    let second_id = second["id"].as_str().unwrap().to_owned();
    assert_eq!(first["id"], "user-big");
    assert!(second_id.starts_with("user-big-"), "{second_id}");
    let replayed = value(&*rig.service, request("instructions/saveSystemRule", params(21), Some(21))).await.unwrap();
    assert_eq!(replayed["id"], "user-big");
    let replayed = value(&*rig.service, request("instructions/saveSystemRule", params(22), Some(22))).await.unwrap();
    assert_eq!(replayed["id"], second_id.as_str());
    assert_eq!(list_custom_system_rule_ids(rig.data.path()), ["user-big".to_owned(), second_id], "the duplicates created nothing");
}

/// Makes `harness.json` read but not write, until dropped; `None` where this user can write regardless (root).
struct ReadOnlyMeta {
    path: std::path::PathBuf,
}

impl ReadOnlyMeta {
    fn deny(data_dir: &std::path::Path) -> Option<Self> {
        let meta = data_dir.join("harness.json");
        let guard = Self { path: if cfg!(windows) { meta.clone() } else { data_dir.to_owned() } };
        guard.set_read_only(true);
        let writable =
            if cfg!(windows) { std::fs::OpenOptions::new().write(true).open(&meta).is_ok() } else { std::fs::write(data_dir.join("probe"), b"").is_ok() };
        (!writable).then_some(guard)
    }

    fn set_read_only(&self, read_only: bool) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(if read_only { 0o555 } else { 0o755 })).unwrap();
        }
        #[cfg(not(unix))]
        {
            let mut permissions = std::fs::metadata(&self.path).unwrap().permissions();
            permissions.set_readonly(read_only);
            std::fs::set_permissions(&self.path, permissions).unwrap();
        }
    }
}

impl Drop for ReadOnlyMeta {
    fn drop(&mut self) {
        self.set_read_only(false);
    }
}

/// A `harness.json` that reads but cannot be written takes no rule away: the file set aside for the delete comes back.
#[tokio::test]
async fn a_delete_whose_order_cannot_be_written_keeps_the_rule() {
    let mut rig = rig().await;
    let created = rig.call("instructions/saveSystemRule", json!({ "input": { "label": "Kept", "body": "Kept." } })).await.unwrap();
    let shared = rig.data.path().join("rules/shared");
    let rule = shared.join("user-kept.md");
    let before = std::fs::read(&rule).unwrap();
    let Some(denied) = ReadOnlyMeta::deny(rig.data.path()) else {
        return;
    };
    assert!(rig.call("instructions/deleteSystemRule", json!({ "id": "user-kept", "expectedRevision": created["revision"] })).await.is_err());
    drop(denied);
    assert_eq!(std::fs::read(&rule).unwrap(), before, "the rule is back in place");
    let left: Vec<String> = std::fs::read_dir(&shared).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(left.iter().all(|name| !name.ends_with(".deleting")), "{left:?}");
    assert!(load_harness_meta(rig.data.path()).unwrap().order["shared"].contains(&"user-kept".to_owned()));
}

/// A title keeps its quotes, colons and inner spacing through the file; only its ends are trimmed and its whitespace
/// runs become one space, as the settings show it.
#[tokio::test]
async fn a_custom_rule_title_round_trips_exactly() {
    let mut rig = rig().await;
    for (given, shown) in [("\"English\" only", "\"English\" only"), ("  'Quoted'  ", "'Quoted'"), ("Rule: one \\ two", "Rule: one \\ two"), ("\"", "\"")] {
        let saved = rig.call("instructions/saveSystemRule", json!({ "input": { "label": given, "body": "Text." } })).await.unwrap();
        assert_eq!(saved["label"], shown, "{given}");
        let id = saved["id"].as_str().unwrap().to_owned();
        let read = rig.call("instructions/getInstructionFile", json!({ "group": "shared", "id": id })).await.unwrap();
        assert_eq!(read["label"], shown, "{given}");
    }
}
