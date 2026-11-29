//! `explore`: one read-only explorer loop per query, all in parallel, merged into one bounded
//! answer within the same tool call. The loop itself (fixed prompt, read-only tool surface,
//! ≤10 tool rounds) belongs to the agent runtime; this is the fan-out, deadline and merge.

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use futures::future::join_all;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use mixdog_protocol::TurnId;
use serde_json::Value;

use crate::orch::util::JsStr;
use tokio_util::sync::CancellationToken;

use super::util::cancelled;
use super::util::spec_from_def;
use super::util::text;

pub const EXPLORE_MAX_QUERIES: usize = 8;
pub const EXPLORE_TIMEOUT: Duration = Duration::from_secs(120);
pub const EXPLORE_OUTPUT_CAP: usize = 24_000;
const TRUNCATED: &str = "\n[explore: answer truncated]";
const UNAVAILABLE_ADVICE: &str = "explore is unavailable; use grep/read/code_graph";

/// Token, tool-call and duration accounting for one explorer run.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct ExploreUsage {
    pub total_tokens: u64,
    pub tool_uses: u64,
    pub duration_ms: u64,
}

/// What one explorer produced. `late` marks text written before the deadline cut the loop.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ExploreAnswer {
    pub text: String,
    pub late: bool,
    pub usage: ExploreUsage,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ExploreFailure {
    /// The deadline passed with nothing written.
    TimedOut,
    Message(String),
}

pub struct ExploreRun<'a> {
    pub query: &'a str,
    pub thread: &'a ThreadId,
    /// Per-explorer trace turn id (`explore:<call>:<i>`).
    pub turn_id: &'a TurnId,
    pub cwd: &'a AbsPath,
    pub cancel: &'a CancellationToken,
    /// The loop is cut here and returns the text it already wrote.
    pub deadline: Instant,
}

#[async_trait]
pub trait ExploreRunner: Send + Sync {
    /// `Err` with the user-facing reason when Explore has no model or its provider is not
    /// ready (nothing has run yet).
    async fn prepare(&self) -> Result<(), String>;
    async fn explore(&self, run: ExploreRun<'_>) -> Result<ExploreAnswer, ExploreFailure>;
}

fn queries(args: &Value) -> Vec<String> {
    let list: Vec<&Value> = match args.get("query") {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(v) => vec![v],
        None => Vec::new(),
    };
    list.into_iter().filter_map(Value::as_str).map(|q| q.js_trim().to_owned()).filter(|q| !q.is_empty()).collect()
}

fn capped(text: &str, budget: usize) -> String {
    if text.js_len() <= budget {
        return text.to_owned();
    }
    let keep = budget.saturating_sub(TRUNCATED.js_len());
    format!("{}{TRUNCATED}", mixdog_js::slice_utf16(text, keep))
}

/// Headings and error lines are labels, not answers: no truncation marker.
fn shortened(text: &str, max: usize) -> String {
    if text.js_len() <= max { text.to_owned() } else { format!("{}…", mixdog_js::slice_utf16(text, max - 1)) }
}

/// The merged text and whether every explorer failed.
pub fn merge(queries: &[String], results: &[Result<ExploreAnswer, ExploreFailure>], timeout: Duration) -> (String, bool) {
    let budget = EXPLORE_OUTPUT_CAP / queries.len().max(1);
    let secs = timeout.as_secs();
    let bodies: Vec<String> = results
        .iter()
        .map(|r| match r {
            Ok(a) if !a.text.js_trim().is_empty() => {
                let body = if a.late { format!("{}\n[explore: partial, timed out]", a.text.js_trim()) } else { a.text.js_trim().to_owned() };
                capped(&body, budget)
            }
            Ok(_) => "[explore error] explorer returned no answer".to_owned(),
            Err(ExploreFailure::TimedOut) => format!("[explore error] timed out after {secs}s with no answer"),
            Err(ExploreFailure::Message(m)) => format!("[explore error] {}", shortened(m, 500)),
        })
        .collect();
    let all_failed = results.iter().all(|r| !matches!(r, Ok(a) if !a.text.js_trim().is_empty()));
    let all_same = bodies.first().is_some_and(|first| bodies.iter().all(|b| b == first));
    let text = if all_failed && all_same {
        format!("{} — {UNAVAILABLE_ADVICE}", bodies[0])
    } else if queries.len() == 1 {
        bodies[0].clone()
    } else {
        bodies
            .iter()
            .zip(queries)
            .enumerate()
            .map(|(i, (body, q))| {
                let one_line = mixdog_js::js_words(q).collect::<Vec<_>>().join(" ");
                format!("## Q{}: {}\n{body}", i + 1, shortened(&one_line, 100))
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    (text, all_failed)
}

fn explorer_turn_id(call_tag: &str, index: usize) -> TurnId {
    TurnId::from(format!("explore:{call_tag}:{}", index + 1))
}

fn explore_error(message: impl Into<String>) -> ToolError {
    let message = message.into();
    ToolError::new(ToolErrorCode::Unavailable { capability: "explore".to_owned(), reason: message.clone() }, message)
}

pub struct ExploreTool {
    spec: ToolSpec,
    runner: Arc<dyn ExploreRunner>,
}

impl ExploreTool {
    pub fn new(runner: Arc<dyn ExploreRunner>) -> Self {
        Self { spec: spec_from_def(include_str!("defs/explore.json"), true, &[]), runner }
    }
}

#[async_trait]
impl Tool for ExploreTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let queries = queries(&args);
        if queries.is_empty() {
            return Err(explore_error("[explore error] query is required"));
        }
        if queries.len() > EXPLORE_MAX_QUERIES {
            return Err(explore_error(format!("[explore error] at most {EXPLORE_MAX_QUERIES} queries per call")));
        }
        self.runner.prepare().await.map_err(|m| explore_error(format!("[explore error] {m}")))?;
        let started = Instant::now();
        let deadline = ctx.deadline.unwrap_or(started + EXPLORE_TIMEOUT);
        let timeout = deadline.saturating_duration_since(started);
        let call_tag = if ctx.call_id.as_str().is_empty() {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            format!("c{}", SEQ.fetch_add(1, Ordering::Relaxed))
        } else {
            ctx.call_id.as_str().to_owned()
        };
        let turn_ids: Vec<TurnId> = (0..queries.len()).map(|i| explorer_turn_id(&call_tag, i)).collect();
        let runs = queries
            .iter()
            .zip(&turn_ids)
            .map(|(query, turn_id)| self.runner.explore(ExploreRun { query, thread: &ctx.thread_id, turn_id, cwd: &ctx.cwd, cancel: &ctx.cancel, deadline }));
        let results = join_all(runs).await;
        if ctx.cancel.is_cancelled() {
            return Err(cancelled());
        }
        let (merged, all_failed) = merge(&queries, &results, timeout);
        if all_failed {
            return Err(explore_error(merged));
        }
        text(merged)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use mixdog_core_api::domain::mock::MockApprovalGate;
    use mixdog_core_api::domain::mock::MockFileService;
    use mixdog_core_api::domain::mock::MockProcessManager;
    use mixdog_core_api::domain::mock::MockProgress;
    use mixdog_core_api::domain::tool::CallOptions;
    use mixdog_core_api::domain::tool::SurfaceKind;
    use mixdog_core_api::domain::tool::ToolIo;
    use mixdog_core_api::domain::tool::ToolPart;
    use mixdog_protocol::ToolCallId;
    use serde_json::json;

    use super::*;

    fn ok(t: &str, late: bool) -> Result<ExploreAnswer, ExploreFailure> {
        Ok(ExploreAnswer { text: t.to_owned(), late, usage: ExploreUsage::default() })
    }

    #[test]
    fn single_query_returns_the_bare_answer() {
        let (text, failed) = merge(&["q".into()], &[ok("answer", false)], EXPLORE_TIMEOUT);
        assert_eq!((text.as_str(), failed), ("answer", false));
    }

    #[test]
    fn many_queries_get_headings_and_error_lines() {
        let results = vec![ok("a1", true), Err(ExploreFailure::TimedOut), Err(ExploreFailure::Message("boom".into()))];
        let queries: Vec<String> = vec!["first  question".into(), "second".into(), "third".into()];
        let (text, failed) = merge(&queries, &results, EXPLORE_TIMEOUT);
        assert!(!failed);
        assert_eq!(
            text,
            "## Q1: first question\na1\n[explore: partial, timed out]\n\n## Q2: second\n[explore error] timed out after 120s with no answer\n\n## Q3: third\n[explore error] boom"
        );
        assert!(merge(&queries[..1], &[Err(ExploreFailure::TimedOut)], EXPLORE_TIMEOUT).1);
    }

    #[test]
    fn long_answers_are_capped_per_query() {
        let long = "x".repeat(30_000);
        let (text, _) = merge(&["q".into()], &[ok(&long, false)], EXPLORE_TIMEOUT);
        assert_eq!(text.js_len(), EXPLORE_OUTPUT_CAP);
        assert!(text.ends_with(TRUNCATED));
    }

    #[test]
    fn all_failed_with_same_message_dedupes_to_one_line_with_advice() {
        let queries: Vec<String> = vec!["q1".into(), "q2".into(), "q3".into()];
        let err = || Err(ExploreFailure::Message("The plan limit is reached and credit use is off".into()));
        let (text, all_failed) = merge(&queries, &[err(), err(), err()], EXPLORE_TIMEOUT);
        assert!(all_failed);
        assert_eq!(text.lines().count(), 1);
        assert_eq!(text.matches("[explore error]").count(), 1);
        assert!(!text.contains("## Q1"));
        assert!(text.contains(UNAVAILABLE_ADVICE));
    }

    #[tokio::test]
    async fn call_assigns_distinct_turn_ids_without_usage_footer() {
        struct RecordingRunner {
            turns: Mutex<Vec<String>>,
        }

        #[async_trait]
        impl ExploreRunner for RecordingRunner {
            async fn prepare(&self) -> Result<(), String> {
                Ok(())
            }
            async fn explore(&self, run: ExploreRun<'_>) -> Result<ExploreAnswer, ExploreFailure> {
                self.turns.lock().unwrap().push(run.turn_id.as_str().to_owned());
                Ok(ExploreAnswer { text: format!("ans:{}", run.query), late: false, usage: ExploreUsage { total_tokens: 150, tool_uses: 2, duration_ms: 10 } })
            }
        }

        let runner = Arc::new(RecordingRunner { turns: Mutex::new(Vec::new()) });
        let tool = ExploreTool::new(runner.clone());
        let tokens = mixdog_rt::testing::tokens();
        let ctx = ToolContext {
            call_id: ToolCallId::from("call-99"),
            thread_id: ThreadId::from("sess-1"),
            turn_id: TurnId::from("turn-1"),
            tool: "explore".to_owned(),
            cwd: AbsPath::new(std::env::temp_dir()).unwrap(),
            surface: SurfaceKind::Lead,
            cancel: CancellationToken::new(),
            deadline: None,
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(MockFileService::default()),
            processes: Arc::new(MockProcessManager::default()),
            options: CallOptions::default(),
            review: None,
        };
        let out = tool.call(&ctx, json!({ "query": ["first", "second"] })).await.unwrap();
        let turns = runner.turns.lock().unwrap().clone();
        assert_eq!(turns, vec!["explore:call-99:1", "explore:call-99:2"]);
        let Some(ToolPart::Text(rendered)) = out.parts.first() else { panic!("expected text output") };
        assert_eq!(rendered, "## Q1: first\nans:first\n\n## Q2: second\nans:second");
    }
}
