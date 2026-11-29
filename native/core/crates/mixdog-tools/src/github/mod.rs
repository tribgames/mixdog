//! `github` (T §3.9): repositories, issues, pull requests, Actions runs, releases and
//! notifications — the agent's tool over the one GitHub client the desktop uses too
//! (`executeGithubTool`, `src/runtime/github/tool.mjs`): the request is served by
//! [`GhClient::execute`], and the model reads its reduced, capped text ([`reduce`]), with the
//! whole response kept as a raw file of the session.

mod reduce;
pub use reduce::positive_env_int;

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::approval::ActionKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_scm::error::ScmFailure;
use mixdog_scm::gh::client::GhClient;
use mixdog_scm::gh::contract;

use crate::code_graph::text_output;
use crate::orch::util::spec_from_def;

const SPEC: &str = include_str!("specs/github.json");
const NO_ARCHIVE: &str = "unavailable (no session archive)";

pub struct GithubTool {
    spec: ToolSpec,
    client: Arc<GhClient>,
    /// Where a result's raw file is kept (`<data>/tool-results/<session>/`); `None`: no session archive.
    data_dir: Option<PathBuf>,
}

#[async_trait]
impl Tool for GithubTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    /// `GITHUB_OUTBOUND` (`human-gate/outbound-policy.mjs`): comments, reviews and destructive deletes act outside Mixdog.
    fn outbound_kind(&self, args: &JsonValue) -> Option<ActionKind> {
        match args.get("action").and_then(JsonValue::as_str)? {
            "issue.comment" | "pr.comment" => Some(ActionKind::Comment),
            "pr.review" => Some(ActionKind::Review),
            "cache.delete" => Some(ActionKind::Delete),
            _ => None,
        }
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        match self.text(ctx, &args).await {
            Ok(text) => Ok(text_output(text)),
            Err(failure @ (ScmFailure::Cancelled | ScmFailure::GithubCancelledBeforeDispatch | ScmFailure::GithubWriteCancelledAfterDispatch)) => {
                let mut error = ToolError::new(ToolErrorCode::Cancelled, format!("Error: {failure}"));
                error.outcome_unknown = matches!(failure, ScmFailure::GithubWriteCancelledAfterDispatch);
                Err(error)
            }
            // `executeGithubTool` answers every failure as `Error: <message>`.
            Err(failure) => {
                let text = format!("Error: {failure}");
                Err(ToolError::new(ToolErrorCode::Failed { reason: text.clone() }, text))
            }
        }
    }
}

/// `githubRequestMutates`: whether a `github` request may change something; an unknown action counts as a change.
pub fn github_call_mutates(args: &JsonValue) -> bool {
    args.get("action").and_then(JsonValue::as_str).and_then(contract::definition).is_none_or(|def| def.write)
}
impl GithubTool {
    pub fn new(client: Arc<GhClient>, data_dir: Option<PathBuf>) -> Self {
        Self { spec: spec_from_def(SPEC, false, &[]), client, data_dir }
    }

    /// `executeGithubTool`: the text the model reads for `args`, or the request's failure.
    async fn text(&self, ctx: &ToolContext, args: &JsonValue) -> Result<String, ScmFailure> {
        let result = reduce::parsed(&self.client.execute(args, ctx.cwd.as_path(), &ctx.cancel).await?);
        let action = args.get("action").and_then(JsonValue::as_str).unwrap_or("");
        let mut original = result.get("data").cloned().unwrap_or(JsonValue::Null);
        let (mut data, cut) = if action == "run.logs" {
            if let Some(raw_text) = original.as_str() {
                (JsonValue::String(mixdog_js::json_parsed_text(&reduce::format_run_logs(&reduce::plain_text(raw_text)))), false)
            } else {
                (reduce::reduce(&original, None, None), false)
            }
        } else if let Some(projected) = reduce::project_list(action, &original).or_else(|| reduce::project_view(action, &original)) {
            (projected.data, projected.cut)
        } else {
            (reduce::reduce(&original, None, None), false)
        };
        if action == "issue.view"
            && original.get("comments").and_then(JsonValue::as_u64).unwrap_or(0) > 0
            && let Some(number) = args.get("number").or_else(|| original.get("number")).and_then(JsonValue::as_u64)
        {
            let mut sub = serde_json::Map::new();
            sub.insert("action".to_owned(), JsonValue::String("issue.comments".to_owned()));
            sub.insert("number".to_owned(), JsonValue::from(number));
            sub.insert("page".to_owned(), JsonValue::from(1));
            sub.insert("limit".to_owned(), JsonValue::from(10));
            if let Some(repo) = result.get("repo").and_then(JsonValue::as_str).filter(|r| !r.is_empty()) {
                sub.insert("repo".to_owned(), JsonValue::String(reduce::plain_text(repo)));
            }
            if let Some(host) = result.get("hostname").and_then(JsonValue::as_str).filter(|h| !h.is_empty()) {
                sub.insert("hostname".to_owned(), JsonValue::String(reduce::plain_text(host)));
            }
            match self.client.execute(&JsonValue::Object(sub), ctx.cwd.as_path(), &ctx.cancel).await {
                Ok(comments_res) => {
                    let parsed_comments = reduce::parsed(comments_res.get("data").unwrap_or(&JsonValue::Null));
                    if let Some(projected_comments) = reduce::project_list("issue.comments", &parsed_comments)
                        && projected_comments.data.as_array().is_some_and(|rows| !rows.is_empty())
                    {
                        if let Some(obj) = data.as_object_mut() {
                            obj.insert("comment_list".to_owned(), projected_comments.data);
                        }
                        if let Some(orig_obj) = original.as_object_mut() {
                            orig_obj.insert("comment_list".to_owned(), parsed_comments);
                        }
                    }
                }
                Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                Err(_) => {}
            }
        }
        let mut reduced = result.as_object().cloned().unwrap_or_default();
        reduced.insert("data".to_owned(), data);
        if reduced.get("hostname").and_then(JsonValue::as_str) == Some(contract::DEFAULT_HOSTNAME) {
            reduced.shift_remove("hostname");
        }
        let text = reduce::stringify_value(&JsonValue::Object(reduced.clone()));
        if !cut && reduce::fits(&text) {
            return Ok(text);
        }
        let content = match &original {
            JsonValue::String(text) => reduce::plain_text(text),
            other => mixdog_js::json_stringify_indent_parsed(other, 2),
        };
        let raw = self.archive(ctx, &content).await;
        reduced.insert("raw".to_owned(), JsonValue::String(raw.map_or_else(|| NO_ARCHIVE.to_owned(), |path| mixdog_js::json_parsed_text(&path))));
        let with_raw = reduce::stringify_value(&JsonValue::Object(reduced.clone()));
        if reduce::fits(&with_raw) {
            return Ok(with_raw);
        }
        if action == "run.logs"
            && let Some(raw_text) = original.as_str()
        {
            return Ok(reduce::cap_run_logs(&reduced, &reduce::plain_text(raw_text), args));
        }
        Ok(reduce::cap_result(&reduced, args))
    }

    /// `persistToolResultArtifactSync` on the `github-raw` channel: the shown path of the stored response, `None` without a
    /// session archive (no data directory, session or call) or when it cannot be written.
    async fn archive(&self, ctx: &ToolContext, content: &str) -> Option<String> {
        let data_dir = self.data_dir.as_deref()?;
        if ctx.thread_id.as_str().is_empty() || ctx.call_id.as_str().is_empty() {
            return None;
        }
        crate::exec::archive::persist(ctx.io.durability, &ctx.cancel, data_dir, ctx.thread_id.as_str(), "github-raw", content).await.map(|stored| stored.path)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::sync::Mutex;

    use mixdog_scm::gh::client::GhOutput;
    use mixdog_scm::gh::client::GhRunner;
    use mixdog_scm::gh::commands::GhCommand;
    use mixdog_scm::locks::RepoLocks;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::*;

    struct RecordedRunner {
        handler: Box<dyn Fn(&GhCommand) -> Result<GhOutput, ScmFailure> + Send + Sync>,
    }

    #[async_trait]
    impl GhRunner for RecordedRunner {
        async fn raw(&self, command: &GhCommand, _cwd: &Path, _cancel: &CancellationToken) -> Result<GhOutput, ScmFailure> {
            (self.handler)(command)
        }
    }

    fn tool_with(handler: impl Fn(&GhCommand) -> Result<GhOutput, ScmFailure> + Send + Sync + 'static) -> GithubTool {
        let client = Arc::new(GhClient::new(Arc::new(RecordedRunner { handler: Box::new(handler) }), RepoLocks::new()));
        GithubTool::new(client, None)
    }

    #[tokio::test]
    async fn run_view_includes_failed_job_and_omits_referenced_workflows() {
        let tool = tool_with(|cmd| {
            let endpoint = cmd.args.get(1).map(String::as_str).unwrap_or("");
            if endpoint == "repos/o/n/actions/runs/500" {
                return Ok(GhOutput {
                    code: Some(0),
                    stdout: json!({
                        "id": 500,
                        "name": "CI",
                        "display_title": "Fix bug",
                        "status": "completed",
                        "conclusion": "failure",
                        "event": "push",
                        "head_branch": "main",
                        "head_sha": "a".repeat(40),
                        "run_attempt": 1,
                        "actor": {"login": "octo"},
                        "head_commit": {"message": "Fix bug\n\nLong commit body that should be dropped"},
                        "created_at": "2026-11-29T00:00:00Z",
                        "updated_at": "2026-11-29T00:05:00Z",
                        "html_url": "https://github.com/o/n/actions/runs/500",
                        "referenced_workflows": [{"path": ".github/workflows/deploy.yml", "sha": "b".repeat(40)}]
                    })
                    .to_string(),
                    stderr: String::new(),
                });
            }
            if endpoint.starts_with("repos/o/n/actions/runs/500/jobs?") {
                return Ok(GhOutput {
                    code: Some(0),
                    stdout: json!({
                        "total_count": 2,
                        "jobs": [
                            {"id": 1001, "name": "lint", "status": "completed", "conclusion": "success", "steps": []},
                            {
                                "id": 1002,
                                "name": "test-windows",
                                "status": "completed",
                                "conclusion": "failure",
                                "steps": [{"name": "Run cargo test", "conclusion": "failure"}]
                            }
                        ]
                    })
                    .to_string(),
                    stderr: String::new(),
                });
            }
            panic!("unexpected command: {cmd:?}");
        });
        let ctx = crate::orch::tests::ctx();
        let text = tool.text(&ctx, &json!({"action": "run.view", "repo": "o/n", "id": 500})).await.unwrap();
        let out: JsonValue = serde_json::from_str(&text).unwrap();
        assert!(out["data"].get("referenced_workflows").is_none());
        assert_eq!(out["data"]["head_commit"], "Fix bug");
        assert_eq!(out["data"]["jobs_summary"]["total"], 2);
        assert_eq!(out["data"]["jobs_summary"]["failure"], 1);
        assert_eq!(out["data"]["jobs"].as_array().unwrap().len(), 1);
        assert_eq!(out["data"]["jobs"][0]["id"], 1002);
        assert_eq!(out["data"]["jobs"][0]["name"], "test-windows");
        assert_eq!(out["data"]["jobs"][0]["failed_step"], "Run cargo test");
        assert!(out.get("raw").is_none());
    }

    #[tokio::test]
    async fn issue_view_keeps_1582_char_body_whole_without_raw() {
        let body = "x".repeat(1582);
        let body_clone = body.clone();
        let tool = tool_with(move |_| {
            Ok(GhOutput {
                code: Some(0),
                stdout: json!({
                    "number": 436,
                    "title": "Long enough issue",
                    "state": "open",
                    "user": {"login": "octo"},
                    "comments": 0,
                    "html_url": "https://github.com/o/n/issues/436",
                    "created_at": "2026-11-29T00:00:00Z",
                    "updated_at": "2026-11-29T00:00:00Z",
                    "body": body_clone
                })
                .to_string(),
                stderr: String::new(),
            })
        });
        let ctx = crate::orch::tests::ctx();
        let text = tool.text(&ctx, &json!({"action": "issue.view", "repo": "o/n", "number": 436})).await.unwrap();
        let out: JsonValue = serde_json::from_str(&text).unwrap();
        assert_eq!(out["data"]["body"].as_str().unwrap(), body);
        assert!(out.get("raw").is_none());
    }

    #[tokio::test]
    async fn run_list_with_api_ellipsis_title_omits_raw() {
        let tool = tool_with(|_| {
            Ok(GhOutput {
                code: Some(0),
                stdout: json!({
                    "total_count": 1,
                    "workflow_runs": [{
                        "id": 77,
                        "name": "CI",
                        "display_title": "Merge pull request #123 from branch…",
                        "status": "completed",
                        "conclusion": "success",
                        "head_branch": "main",
                        "event": "push",
                        "actor": {"login": "octo"},
                        "updated_at": "2026-11-29T00:00:00Z"
                    }]
                })
                .to_string(),
                stderr: String::new(),
            })
        });
        let ctx = crate::orch::tests::ctx();
        let text = tool.text(&ctx, &json!({"action": "run.list", "repo": "o/n"})).await.unwrap();
        let out: JsonValue = serde_json::from_str(&text).unwrap();
        assert_eq!(out["data"][0]["name"], "Merge pull request #123 from branch…");
        assert!(out.get("raw").is_none());
    }

    #[tokio::test]
    async fn issue_view_includes_comments_when_nonzero_and_skips_when_zero() {
        let calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let calls_ref = calls.clone();
        let tool = tool_with(move |cmd| {
            let endpoint = cmd.args.get(1).cloned().unwrap_or_default();
            calls_ref.lock().unwrap().push(endpoint.clone());
            if endpoint == "repos/o/n/issues/1" {
                return Ok(GhOutput {
                    code: Some(0),
                    stdout: json!({"number": 1, "title": "Zero", "state": "open", "comments": 0}).to_string(),
                    stderr: String::new(),
                });
            }
            if endpoint == "repos/o/n/issues/2" {
                return Ok(GhOutput {
                    code: Some(0),
                    stdout: json!({"number": 2, "title": "Has comments", "state": "open", "comments": 1}).to_string(),
                    stderr: String::new(),
                });
            }
            if endpoint.starts_with("repos/o/n/issues/2/comments?") {
                return Ok(GhOutput {
                    code: Some(0),
                    stdout: json!([{"id": 9, "user": {"login": "octo"}, "created_at": "2026-11-29T00:00:00Z", "body": "first"}]).to_string(),
                    stderr: String::new(),
                });
            }
            panic!("unexpected endpoint: {endpoint}");
        });
        let ctx = crate::orch::tests::ctx();
        let zero: JsonValue = serde_json::from_str(&tool.text(&ctx, &json!({"action": "issue.view", "repo": "o/n", "number": 1})).await.unwrap()).unwrap();
        assert!(zero["data"].get("comment_list").is_none());
        assert_eq!(calls.lock().unwrap().len(), 1);

        let nonzero: JsonValue = serde_json::from_str(&tool.text(&ctx, &json!({"action": "issue.view", "repo": "o/n", "number": 2})).await.unwrap()).unwrap();
        assert_eq!(nonzero["data"]["comment_list"][0]["body"], "first");
        assert_eq!(calls.lock().unwrap().len(), 3);
    }

    #[test]
    fn cache_delete_asks_for_approval() {
        let tool = tool_with(|_| unreachable!());
        let args = json!({"action": "cache.delete", "repo": "o/n", "id": 9});
        assert_eq!(tool.outbound_kind(&args), Some(ActionKind::Delete));
        assert!(github_call_mutates(&args));
    }

    #[test]
    fn github_spec_matches_contract_actions_and_fields() {
        let spec: JsonValue = serde_json::from_str(SPEC).unwrap();
        let spec_actions: BTreeSet<&str> =
            spec["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap().iter().filter_map(JsonValue::as_str).collect();
        let contract_actions: BTreeSet<&str> = contract::ACTIONS.iter().map(|def| def.name).collect();
        assert_eq!(spec_actions, contract_actions);

        let props = spec["inputSchema"]["properties"].as_object().unwrap();
        for def in contract::ACTIONS {
            for field in def.fields {
                assert!(props.contains_key(*field), "missing schema property `{field}` for `{}`", def.name);
            }
        }
    }
}
