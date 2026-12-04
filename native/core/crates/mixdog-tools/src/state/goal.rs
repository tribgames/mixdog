//! `goal`: the model-facing front end of the durable objective. The Goal runtime (state,
//! settlement guards, continuation) lives with the session; this is argument validation, the
//! heartbeat and open-todo guards, and the reply rendering.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use serde::Serialize;
use serde_json::Value;

use super::todo::TodoStore;
use crate::orch::ports::CallerFacts;
use crate::orch::ports::HEARTBEAT_NO_HANDOFF;
use crate::orch::util::PortError;
use crate::orch::util::clean;
use crate::orch::util::compact;
use crate::orch::util::invalid;
use crate::orch::util::refused;
use crate::orch::util::spec_from_def;
use crate::orch::util::text;

pub const MAX_GOAL_TIME_LIMIT_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const MAX_TOOL_MINUTES: f64 = 10_080.0;
const ACTIONS: [&str; 6] = ["status", "create", "revise", "complete", "block", "extend"];
/// Fields of the retired task/revision schema a restored provider may still fill from a frozen
/// tool list; they carry nothing now and are ignored.
const RETIRED_FIELDS: [&str; 4] = ["tasks", "updates", "revision", "time_mode"];

fn action_fields(action: &str) -> &'static [&'static str] {
    match action {
        "create" => &["action", "objective", "time_limit_minutes"],
        "revise" => &["action", "objective"],
        "block" => &["action", "blocker"],
        "extend" => &["action", "extend_minutes"],
        _ => &["action"],
    }
}

/// The Goal as the runtime keeps it. `goal` is the stored record (id, status, timeUsedMs,
/// blocker?, objective, …); `remaining_ms` is the time left under the cap, if one was set.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct GoalSnapshot {
    pub goal: Option<Value>,
    pub remaining_ms: Option<u64>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum GoalSettlement {
    Complete,
    Block { blocker: String },
}

/// The Goal runtime of a session. Each call is atomic against the Goal's own state; a
/// settlement applies to the Goal this turn worked on, and one replaced meanwhile (or whose
/// objective changed since the turn last saw it) is refused with the runtime's wording.
#[async_trait]
pub trait GoalPort: Send + Sync {
    async fn status(&self, thread: &ThreadId) -> Result<GoalSnapshot, PortError>;
    async fn create(&self, thread: &ThreadId, objective: String, time_limit_ms: Option<u64>) -> Result<GoalSnapshot, PortError>;
    async fn revise(&self, thread: &ThreadId, objective: String) -> Result<GoalSnapshot, PortError>;
    async fn settle(&self, thread: &ThreadId, settlement: GoalSettlement) -> Result<GoalSnapshot, PortError>;
    /// Adds `added_ms` to the time cap of an active or paused Goal that has one.
    async fn extend(&self, thread: &ThreadId, added_ms: u64) -> Result<GoalSnapshot, PortError>;
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CompactGoal<'a> {
    id: &'a Value,
    status: &'a Value,
    time_used_ms: &'a Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    blocker: Option<&'a Value>,
}

#[derive(Serialize)]
struct Reply<G: Serialize> {
    goal: G,
    remaining_ms: Option<u64>,
}

/// `{goal, remaining_ms}`: the compact view for settlements, the full record for status and
/// create.
fn reply(snapshot: &GoalSnapshot, full: bool) -> String {
    let remaining_ms = snapshot.remaining_ms;
    let Some(goal) = &snapshot.goal else {
        return compact(&Reply { goal: Value::Null, remaining_ms });
    };
    if full {
        return compact(&Reply { goal, remaining_ms });
    }
    static NULL: Value = Value::Null;
    let view = CompactGoal {
        id: goal.get("id").unwrap_or(&NULL),
        status: goal.get("status").unwrap_or(&NULL),
        time_used_ms: goal.get("timeUsedMs").unwrap_or(&NULL),
        blocker: goal.get("blocker").filter(|b| !b.is_null() && b.as_str() != Some("")),
    };
    compact(&Reply { goal: view, remaining_ms })
}

fn extension_reply(snapshot: &GoalSnapshot) -> String {
    let goal = snapshot.goal.as_ref().map(|goal| {
        serde_json::json!({
            "id": goal.get("id"),
            "status": goal.get("status"),
            "timeLimitMs": goal.get("timeLimitMs"),
        })
    });
    compact(&Reply { goal, remaining_ms: snapshot.remaining_ms })
}

/// The action of a call, or the existing refusal text.
fn validate(args: &Value) -> Result<String, String> {
    let object = args.as_object().ok_or_else(|| "goal arguments must be an object".to_owned())?;
    let action = clean(object.get("action")).to_lowercase();
    if action.is_empty() {
        return Err("goal action is required".to_owned());
    }
    if !ACTIONS.contains(&action.as_str()) {
        return Err(format!("goal action must be one of: {}", ACTIONS.join(", ")));
    }
    let tool_fields = ["action", "objective", "time_limit_minutes", "blocker", "extend_minutes"];
    let extras: Vec<&str> = object.keys().map(String::as_str).filter(|k| !tool_fields.contains(k) && !RETIRED_FIELDS.contains(k)).collect();
    if !extras.is_empty() {
        return Err(format!("goal arguments contain unknown fields: {}. Allowed for {action}: {}", extras.join(", "), action_fields(&action).join(", ")));
    }
    Ok(action)
}

/// `toolMinutesMs` (`goal-tool-exec.mjs`): a minutes field as validated ms. A JSON number from 1 to 10080, nothing
/// coerced; then `parseGoalDuration` of the ms (`Math.round`, at most 7 days by the range).
fn minutes_ms(value: &Value, field: &str) -> Result<u64, String> {
    let minutes = match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        _ => f64::NAN,
    };
    if !minutes.is_finite() || !(1.0..=MAX_TOOL_MINUTES).contains(&minutes) {
        return Err(format!("goal {field} must be a number from 1 to {MAX_TOOL_MINUTES} minutes"));
    }
    Ok((minutes * 60_000.0 + 0.5).floor() as u64)
}

/// `toolTimeLimitMs`: the create budget; `None` when the call carries none (absent or null).
fn time_limit_ms(args: &Value) -> Result<Option<u64>, String> {
    match args.get("time_limit_minutes") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => minutes_ms(value, "time_limit_minutes").map(Some),
    }
}

/// `clean(args.objective)` (`newGoalRecord`): `String(value ?? '').trim()`, so a non-string objective is coerced to its
/// JavaScript text (`[]` is empty, `[1,2]` is `1,2`, an object `[object Object]`), not refused as empty.
fn objective_arg(args: &Value) -> String {
    match args.get("objective") {
        None | Some(Value::Null) => String::new(),
        Some(value) => mixdog_js::js_trim(&mixdog_js::value_to_string(value)).to_owned(),
    }
}

pub struct GoalTool {
    spec: ToolSpec,
    goals: Arc<dyn GoalPort>,
    todos: Arc<dyn TodoStore>,
    facts: Arc<dyn CallerFacts>,
}

impl GoalTool {
    pub fn new(goals: Arc<dyn GoalPort>, todos: Arc<dyn TodoStore>, facts: Arc<dyn CallerFacts>) -> Self {
        Self { spec: spec_from_def(include_str!("defs/goal.json"), false, &[]), goals, todos, facts }
    }
}

#[async_trait]
impl Tool for GoalTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let thread = &ctx.thread_id;
        let action = validate(&args).map_err(|m| invalid("action", m))?;
        // A Goal keeps working in its session across turns: a heartbeat's would run on unseen.
        if action == "create" && self.facts.is_heartbeat(thread).await {
            return Err(refused("heartbeat", format!("goal: {HEARTBEAT_NO_HANDOFF}")));
        }
        let snapshot = match action.as_str() {
            "status" => reply(&self.goals.status(thread).await?, true),
            "create" => {
                let limit = time_limit_ms(&args).map_err(|m| invalid("time_limit_minutes", m))?;
                let objective = objective_arg(&args);
                reply(&self.goals.create(thread, objective, limit).await?, true)
            }
            "revise" => reply(&self.goals.revise(thread, objective_arg(&args)).await?, true),
            // The user's explicit ask for more time (the description restricts it to that).
            "extend" => {
                let added = minutes_ms(args.get("extend_minutes").unwrap_or(&Value::Null), "extend_minutes").map_err(|m| invalid("extend_minutes", m))?;
                extension_reply(&self.goals.extend(thread, added).await?)
            }
            "block" => {
                let blocker = clean(args.get("blocker"));
                reply(&self.goals.settle(thread, GoalSettlement::Block { blocker }).await?, false)
            }
            _ => {
                // A completion claim with steps still open in the session's own list has not
                // finished the work it recorded.
                let list = self.todos.read(thread).await;
                let open = list.open_items();
                if !open.is_empty() {
                    let mut named: Vec<String> = open.iter().take(5).map(|task| format!("\"{}\"", task.content)).collect();
                    if open.len() > named.len() {
                        named.push(format!("{} more", open.len() - named.len()));
                    }
                    return Err(refused(
                        "open-todo",
                        format!("goal: cannot complete with {} open todo item(s) ({}); finish them or drop each with its reason", open.len(), named.join(", ")),
                    ));
                }
                reply(&self.goals.settle(thread, GoalSettlement::Complete).await?, false)
            }
        };
        text(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn extending_reports_the_new_cap_without_repeating_the_objective() {
        let snapshot = GoalSnapshot {
            goal: Some(json!({ "id": "g", "status": "active", "objective": "Original objective", "timeLimitMs": 90_000 })),
            remaining_ms: Some(80_000),
        };
        assert_eq!(
            serde_json::from_str::<Value>(&extension_reply(&snapshot)).unwrap(),
            json!({ "goal": { "id": "g", "status": "active", "timeLimitMs": 90_000 }, "remaining_ms": 80_000 })
        );
    }

    #[test]
    fn settlement_view_is_compact_and_ordered() {
        let snapshot =
            GoalSnapshot { goal: Some(json!({"id":"g1","status":"blocked","timeUsedMs":5,"blocker":"stuck","objective":"x"})), remaining_ms: Some(10) };
        assert_eq!(reply(&snapshot, false), r#"{"goal":{"id":"g1","status":"blocked","timeUsedMs":5,"blocker":"stuck"},"remaining_ms":10}"#);
        assert_eq!(reply(&GoalSnapshot::default(), true), r#"{"goal":null,"remaining_ms":null}"#);
    }

    #[test]
    fn a_non_string_objective_is_coerced_like_nodes_clean() {
        assert_eq!(objective_arg(&json!({"objective": 12345})), "12345");
        assert_eq!(objective_arg(&json!({"objective": "  ship it \n"})), "ship it");
        assert_eq!(objective_arg(&json!({"objective": null})), "");
        assert_eq!(objective_arg(&json!({})), "");
        assert_eq!(objective_arg(&json!({"objective": []})), "");
        assert_eq!(objective_arg(&json!({"objective": [1, 2]})), "1,2");
        assert_eq!(objective_arg(&json!({"objective": [1, null, "a"]})), "1,,a");
        assert_eq!(objective_arg(&json!({"objective": {"a": 1}})), "[object Object]");
        assert_eq!(objective_arg(&json!({"objective": true})), "true");
        assert_eq!(objective_arg(&json!({"objective": 1.0})), "1");
        assert_eq!(objective_arg(&json!({"objective": 1.5})), "1.5");
    }

    #[test]
    fn unknown_fields_are_refused_but_retired_ones_ignored() {
        assert_eq!(validate(&json!({"action":"status","bogus":1})).unwrap_err(), "goal arguments contain unknown fields: bogus. Allowed for status: action");
        assert_eq!(validate(&json!({"action":"Status","tasks":[]})), Ok("status".to_owned()));
        assert_eq!(validate(&json!({})).unwrap_err(), "goal action is required");
        assert_eq!(validate(&json!({"action":"stop"})).unwrap_err(), "goal action must be one of: status, create, revise, complete, block, extend");
        // `extend_minutes` is a tool field (`TOOL_FIELDS`), so it is no unknown field on another action either.
        assert_eq!(validate(&json!({"action":"extend","extend_minutes":5})), Ok("extend".to_owned()));
        assert_eq!(validate(&json!({"action":"create","extend_minutes":5})), Ok("create".to_owned()));
        assert_eq!(validate(&json!({"action":"revise","objective":"new words"})), Ok("revise".to_owned()));
        assert_eq!(
            validate(&json!({"action":"extend","bogus":1})).unwrap_err(),
            "goal arguments contain unknown fields: bogus. Allowed for extend: action, extend_minutes"
        );
    }

    #[test]
    fn minutes_are_a_json_number_from_1_to_10080_and_nothing_is_coerced() {
        for (ok, want) in [(json!(1), 60_000), (json!(2.5), 150_000), (json!(10080), 604_800_000), (json!(1.00001), 60_001)] {
            assert_eq!(time_limit_ms(&json!({"time_limit_minutes": ok})), Ok(Some(want)), "create {ok}");
            assert_eq!(minutes_ms(&ok, "extend_minutes"), Ok(want), "extend {ok}");
        }
        for bad in [json!(0), json!(0.5), json!(-5), json!(10080.4), json!(10081), json!("5"), json!(""), json!(true), json!([2]), json!({})] {
            assert_eq!(
                time_limit_ms(&json!({"time_limit_minutes": bad})).unwrap_err(),
                "goal time_limit_minutes must be a number from 1 to 10080 minutes",
                "create {bad}"
            );
        }
        assert_eq!(minutes_ms(&Value::Null, "extend_minutes").unwrap_err(), "goal extend_minutes must be a number from 1 to 10080 minutes");
        assert_eq!(time_limit_ms(&json!({"time_limit_minutes": null})), Ok(None));
        assert_eq!(time_limit_ms(&json!({})), Ok(None));
    }

    /// The tool definition is Node's own (`goal-tool-defs.mjs`): six actions, `revise` with its objective.
    #[test]
    fn the_definition_has_nodes_six_actions() {
        let def: Value = serde_json::from_str(include_str!("defs/goal.json")).expect("goal.json");
        let description = def["description"].as_str().expect("description");
        assert!(description.contains("extend adds minutes"));
        assert!(description.contains("only when the user explicitly asks in this conversation"));
        assert!(description.contains("never to shrink the objective to fit the work"));
        assert!(description.contains("Pause, resume, stop and time changes are the user’s controls"));
        let props = &def["inputSchema"]["properties"];
        assert_eq!(props["action"]["enum"], json!(ACTIONS));
        assert_eq!(props["objective"]["minLength"], json!(1));
        assert_eq!(props["objective"]["maxLength"], json!(4000));
        assert_eq!(props["extend_minutes"]["maximum"], json!(10080));
    }

    #[test]
    fn a_time_limit_in_minutes_becomes_the_budget_in_milliseconds() {
        for (minutes, ms) in [(json!(1), 60_000), (json!(2.5), 150_000), (json!(10080), 604_800_000)] {
            assert_eq!(time_limit_ms(&json!({"time_limit_minutes": minutes})), Ok(Some(ms)), "{minutes}");
        }
    }

    #[test]
    fn goal_definition_block_rule_matches_continuation_rules() {
        let def: Value = serde_json::from_str(include_str!("defs/goal.json")).expect("goal.json");
        let desc = def["description"].as_str().expect("description");
        let blocker = def["inputSchema"]["properties"]["blocker"]["description"].as_str().expect("blocker");
        assert!(!desc.contains("three consecutive Goal turns"), "{desc}");
        assert!(!blocker.contains("three consecutive Goal turns"), "{blocker}");
        assert!(desc.contains("impasse only the user or external state can clear"), "{desc}");
        assert!(blocker.contains("impasse only the user or external state can clear"), "{blocker}");
    }

    #[tokio::test]
    async fn complete_refusal_names_up_to_five_open_steps() {
        use super::super::todo::{TodoEdit, TodoList, TodoPhase, TodoStatus, TodoTask};

        struct FakeGoals;
        #[async_trait]
        impl GoalPort for FakeGoals {
            async fn status(&self, _: &ThreadId) -> Result<GoalSnapshot, PortError> {
                unreachable!()
            }
            async fn create(&self, _: &ThreadId, _: String, _: Option<u64>) -> Result<GoalSnapshot, PortError> {
                unreachable!()
            }
            async fn revise(&self, _: &ThreadId, _: String) -> Result<GoalSnapshot, PortError> {
                unreachable!()
            }
            async fn settle(&self, _: &ThreadId, _: GoalSettlement) -> Result<GoalSnapshot, PortError> {
                unreachable!()
            }
            async fn extend(&self, _: &ThreadId, _: u64) -> Result<GoalSnapshot, PortError> {
                unreachable!()
            }
        }

        struct FakeTodos(TodoList);
        #[async_trait]
        impl TodoStore for FakeTodos {
            async fn read(&self, _: &ThreadId) -> TodoList {
                self.0.clone()
            }
            async fn update(&self, _: &ThreadId, _: &mut TodoEdit<'_>) -> Result<(), String> {
                unreachable!()
            }
            fn note_user_wait(&self, _: &ThreadId) {}
            fn user_waiting(&self, _: &ThreadId) -> bool {
                false
            }
            fn turn_started(&self, _: &ThreadId) {}
        }

        struct FakeFacts;
        #[async_trait]
        impl CallerFacts for FakeFacts {
            async fn is_heartbeat(&self, _: &ThreadId) -> bool {
                false
            }
            async fn is_unattended(&self, _: &ThreadId) -> bool {
                false
            }
            async fn user_available(&self, _: &ThreadId) -> bool {
                true
            }
        }

        let make_list = |n: usize| TodoList {
            phases: vec![TodoPhase {
                name: "Tasks".to_owned(),
                tasks: (1..=n)
                    .map(|i| TodoTask { content: format!("Step {i}"), status: if i == 1 { TodoStatus::InProgress } else { TodoStatus::Pending }, note: None })
                    .collect(),
            }],
            updated_at_ms: 1,
        };

        let ctx = crate::orch::tests::ctx();
        let tool3 = GoalTool::new(Arc::new(FakeGoals), Arc::new(FakeTodos(make_list(3))), Arc::new(FakeFacts));
        let err3 = tool3.call(&ctx, json!({"action":"complete"})).await.unwrap_err().message_for_model;
        assert!(err3.contains("\"Step 1\", \"Step 2\", \"Step 3\""), "{err3}");
        assert!(!err3.contains("use todo view"), "{err3}");

        let tool7 = GoalTool::new(Arc::new(FakeGoals), Arc::new(FakeTodos(make_list(7))), Arc::new(FakeFacts));
        let err7 = tool7.call(&ctx, json!({"action":"complete"})).await.unwrap_err().message_for_model;
        assert!(err7.contains("\"Step 1\", \"Step 2\", \"Step 3\", \"Step 4\", \"Step 5\", 2 more"), "{err7}");
        assert!(!err7.contains("\"Step 6\""), "{err7}");
    }
}
