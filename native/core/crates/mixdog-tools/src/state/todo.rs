//! `todo`: the per-owner step list. One list lives on each session record (the Lead session and
//! each agent session); the session actor owns it and persists it with the session. This module
//! is the pure list logic plus the tool front end; the store seam serializes updates of one list.

use std::collections::HashSet;

use async_trait::async_trait;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use crate::orch::util::action_failed;
use crate::orch::util::invalid;
use crate::orch::util::one_line;
use crate::orch::util::spec_from_def;
use crate::orch::util::text;

pub const TODO_OPS: [&str; 9] = ["set", "init", "advance", "done", "start", "drop", "append", "rm", "view"];

pub fn todo_call_mutates(args: &Value) -> bool {
    arg_line(args, "op").to_lowercase() != "view"
}
/// A plan of more steps than this is a backlog, not the steps of one request. A list stored with more keeps them.
pub const MAX_TODO_ITEMS: usize = 12;
/// An outside agent's own plan is not written for Mixdog's `todo` tool: its mirror takes this many steps.
pub const MAX_MIRRORED_ITEMS: usize = 50;
pub const MAX_TODO_TEXT_LENGTH: usize = 200;
pub const MAX_TODO_NOTE_LENGTH: usize = 200;
const DEFAULT_TODO_PHASE: &str = "Tasks";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
    Abandoned,
}

impl TodoStatus {
    fn mark(self) -> char {
        match self {
            Self::Completed => 'x',
            Self::InProgress => '>',
            Self::Pending => ' ',
            Self::Abandoned => '-',
        }
    }

    fn open(self) -> bool {
        matches!(self, Self::Pending | Self::InProgress)
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct TodoTask {
    pub content: String,
    pub status: TodoStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl TodoTask {
    fn pending(content: String) -> Self {
        Self { content, status: TodoStatus::Pending, note: None }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct TodoPhase {
    pub name: String,
    pub tasks: Vec<TodoTask>,
}

/// The session's list. An empty `phases` is "no list".
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct TodoList {
    pub phases: Vec<TodoPhase>,
    pub updated_at_ms: i64,
}

impl TodoList {
    fn tasks(&self) -> impl Iterator<Item = &TodoTask> {
        self.phases.iter().flat_map(|phase| phase.tasks.iter())
    }

    fn tasks_mut(&mut self) -> impl Iterator<Item = &mut TodoTask> {
        self.phases.iter_mut().flat_map(|phase| phase.tasks.iter_mut())
    }

    /// Pending and in-progress items: the work the completion check asks about.
    pub fn open_items(&self) -> Vec<&TodoTask> {
        self.tasks().filter(|task| task.status.open()).collect()
    }

    /// Every item not completed or dropped: what an agent leaves undone when it ends.
    pub fn unfinished_items(&self) -> Vec<&TodoTask> {
        self.tasks().filter(|task| !matches!(task.status, TodoStatus::Completed | TodoStatus::Abandoned)).collect()
    }

    /// A list with items, every one completed or dropped.
    pub fn all_closed(&self) -> bool {
        self.tasks().next().is_some() && self.unfinished_items().is_empty()
    }

    /// Agent status rows: completed over total (dropped items leave the total) and the current
    /// item.
    pub fn progress(&self) -> Option<TodoProgress> {
        let (completed, abandoned, total) = self.counts();
        if total == 0 {
            return None;
        }
        Some(TodoProgress {
            completed,
            total: total - abandoned,
            current: self.tasks().find(|task| task.status == TodoStatus::InProgress).map(|task| task.content.clone()),
        })
    }

    /// Lines naming what an agent leaves undone, empty when nothing is.
    pub fn not_done_report(&self) -> String {
        let unfinished = self.unfinished_items();
        if unfinished.is_empty() {
            return String::new();
        }
        let mut lines = vec!["Not done:".to_owned()];
        lines.extend(unfinished.iter().map(|task| format!("- {}", task.content)));
        lines.join("\n")
    }

    /// The open list as a hidden reminder (after compaction, or appended to a Goal
    /// continuation); empty when nothing is open.
    pub fn context_block(&self, lead: &str, whole: bool) -> String {
        if self.phases.is_empty() {
            return String::new();
        }
        if !whole && self.unfinished_items().is_empty() {
            return String::new();
        }
        let body = if whole { self.render() } else { self.render_open() };
        ["<todo_state>", lead, &body, "</todo_state>"].join("\n")
    }

    fn counts(&self) -> (usize, usize, usize) {
        let completed = self.tasks().filter(|t| t.status == TodoStatus::Completed).count();
        let abandoned = self.tasks().filter(|t| t.status == TodoStatus::Abandoned).count();
        (completed, abandoned, self.tasks().count())
    }

    fn progress_label(&self) -> String {
        let (completed, abandoned, total) = self.counts();
        format!("{completed}/{}", total - abandoned)
    }

    /// Only open steps with their 1-based list numbers, plus a count of omitted closed steps.
    pub fn render_open(&self) -> String {
        if self.phases.is_empty() {
            return "todo: empty".to_owned();
        }
        let (completed, abandoned, _) = self.counts();
        let closed = completed + abandoned;
        let header = if closed > 0 { format!("{} ({closed} closed omitted)", self.progress_label()) } else { self.progress_label() };
        let mut lines = vec![header];
        let mut num = 0usize;
        for phase in &self.phases {
            let mut open_rows = Vec::new();
            for task in &phase.tasks {
                num += 1;
                if task.status.open() {
                    let detail = task.note.as_deref().map(|n| format!(" — {n}")).unwrap_or_default();
                    open_rows.push(format!("  {num}. [{}] {}{detail}", task.status.mark(), task.content));
                }
            }
            if !open_rows.is_empty() {
                lines.push(phase.name.clone());
                lines.extend(open_rows);
            }
        }
        lines.join("\n")
    }

    /// The whole list as text: set/view replies and context re-injection.
    pub fn render(&self) -> String {
        if self.phases.is_empty() {
            return "todo: empty".to_owned();
        }
        let mut lines = vec![self.progress_label()];
        let mut num = 0usize;
        for phase in &self.phases {
            lines.push(phase.name.clone());
            for task in &phase.tasks {
                num += 1;
                let detail = task.note.as_deref().map(|n| format!(" — {n}")).unwrap_or_default();
                lines.push(format!("  {num}. [{}] {}{detail}", task.status.mark(), task.content));
            }
        }
        lines.join("\n")
    }

    /// Exactly one in_progress while actionable work exists: several keep the earliest, none
    /// starts the earliest pending.
    fn normalize(&mut self) {
        let mut seen_active = false;
        for task in self.tasks_mut() {
            if task.status == TodoStatus::InProgress {
                if seen_active {
                    task.status = TodoStatus::Pending;
                }
                seen_active = true;
            }
        }
        if !seen_active && let Some(next) = self.tasks_mut().find(|t| t.status == TodoStatus::Pending) {
            next.status = TodoStatus::InProgress;
        }
        self.phases.retain(|phase| !phase.tasks.is_empty());
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TodoProgress {
    pub completed: usize,
    pub total: usize,
    pub current: Option<String>,
}

/// What a `todo` call does to the list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TodoRun {
    View(String),
    Commit { list: TodoList, reply: String },
}

fn item_text(value: &Value, what: &str) -> Result<String, String> {
    let raw = match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let text = one_line(&raw);
    if text.is_empty() {
        return Err(format!("todo: {what} wording is required"));
    }
    if text.chars().count() > MAX_TODO_TEXT_LENGTH {
        return Err(format!("todo: {what} exceeds {MAX_TODO_TEXT_LENGTH} characters"));
    }
    Ok(text)
}

fn arg_line(args: &Value, key: &str) -> String {
    match args.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => one_line(s),
        Some(other) => one_line(&other.to_string()),
    }
}

fn cap_note(note: String) -> String {
    if note.chars().count() <= MAX_TODO_NOTE_LENGTH {
        return note;
    }
    let mut out: String = note.chars().take(MAX_TODO_NOTE_LENGTH - 1).collect();
    out.push('…');
    out
}

fn received_keys(map: &serde_json::Map<String, Value>, skip: &[&str]) -> String {
    let keys: Vec<&str> = map.keys().map(String::as_str).filter(|k| !skip.contains(k)).collect();
    if keys.is_empty() { "{}".to_owned() } else { format!("keys [{}]", keys.join(", ")) }
}

/// A step of a plan as sent: its wording, or an object of `content` and the `status` it already has.
fn plan_step(raw: &Value) -> Result<(String, Option<TodoStatus>), String> {
    let Value::Object(step) = raw else {
        return Ok((item_text(raw, "step")?, None));
    };
    if step.get("content").is_none_or(Value::is_null) {
        let got = received_keys(step, &[]);
        return Err(format!(
            "todo: step object missing \"content\" (got {got}); send a string or {{\"content\": \"...\", \"status\"?: \"pending\"|\"in_progress\"|\"completed\"|\"abandoned\"}}"
        ));
    }
    let content = item_text(step.get("content").unwrap_or(&Value::Null), "step")?;
    let status = match step.get("status") {
        None | Some(Value::Null) => None,
        Some(said) => Some(match one_line(&said.as_str().map_or_else(|| said.to_string(), str::to_owned)).to_lowercase().as_str() {
            "pending" => TodoStatus::Pending,
            "in_progress" => TodoStatus::InProgress,
            "completed" => TodoStatus::Completed,
            "abandoned" => TodoStatus::Abandoned,
            other => return Err(format!("todo: step \"{content}\" has status \"{other}\"; use pending, in_progress, completed or abandoned")),
        }),
    };
    Ok((content, status))
}

fn plan_source(args: &Value) -> Result<Vec<(String, &Vec<Value>)>, String> {
    Ok(match (args.get("phases"), args.get("items")) {
        (Some(Value::Array(phases)), _) if !phases.is_empty() => {
            let mut out = Vec::with_capacity(phases.len());
            let mut names = HashSet::new();
            for entry in phases {
                let Some(obj) = entry.as_object() else {
                    return Err("todo: each phase must be an object {\"name\": \"...\", \"items\": [...]}".to_owned());
                };
                if obj.get("name").is_none_or(Value::is_null) {
                    let got = received_keys(obj, &[]);
                    return Err(format!("todo: phase missing \"name\" (got {got}); expected {{\"name\": \"...\", \"items\": [...]}}"));
                }
                let name = item_text(obj.get("name").unwrap_or(&Value::Null), "phase")?;
                if !names.insert(name.clone()) {
                    return Err(format!("todo: duplicate phase \"{name}\""));
                }
                match obj.get("items") {
                    Some(Value::Array(items)) if !items.is_empty() => out.push((name, items)),
                    _ => {
                        let got = received_keys(obj, &[]);
                        return Err(format!("todo: phase \"{name}\" has no items (got {got}); expected {{\"name\": \"...\", \"items\": [...]}}"));
                    }
                }
            }
            out
        }
        (_, Some(Value::Array(items))) if !items.is_empty() => {
            let phase = arg_line(args, "phase");
            vec![(if phase.is_empty() { DEFAULT_TODO_PHASE.to_owned() } else { phase }, items)]
        }
        _ => {
            let extra: Vec<&str> = args.as_object().map(|map| map.keys().map(String::as_str).filter(|k| *k != "op").collect()).unwrap_or_default();
            if extra.is_empty() {
                return Err("todo: set requires items or phases".to_owned());
            }
            return Err(format!(
                "todo: set requires items or phases (got keys [{}]); send items: [\"step\", ...] or phases: [{{\"name\": \"...\", \"items\": [...]}}]",
                extra.join(", ")
            ));
        }
    })
}

fn refuse_over_limit(total: usize, limit: usize) -> Result<(), String> {
    if total > limit {
        return Err(format!("todo: at most {limit} steps (got {total}); keep only this request's steps and join small ones"));
    }
    Ok(())
}

/// `set` (and its `init` spelling): the whole plan in order, replacing the list there was. The steps come as `items`
/// (under `phase`, default `Tasks`) or as named `phases` of `items`; an item is a wording or an object of `content` and
/// `status`. `done` says how many of its leading steps are already finished (a step's own status wins), for a plan
/// set again part-way through.
fn set_list(args: &Value, now_ms: i64, limit: usize) -> Result<TodoList, String> {
    let source = plan_source(args)?;
    let total: usize = source.iter().map(|(_, items)| items.len()).sum();
    refuse_over_limit(total, limit)?;
    let finished = match args.get("done") {
        None | Some(Value::Null) => 0,
        Some(count) => count
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n <= total)
            .ok_or_else(|| "todo: done is how many of the leading steps are already finished".to_owned())?,
    };
    let mut seen = HashSet::new();
    let mut phases = Vec::with_capacity(source.len());
    let mut at = 0;
    for (name, items) in source {
        let mut tasks = Vec::with_capacity(items.len());
        for raw in items {
            let (content, said) = plan_step(raw)?;
            if !seen.insert(content.clone()) {
                return Err(format!("todo: duplicate step \"{content}\""));
            }
            let mut task = TodoTask::pending(content);
            task.status = said.unwrap_or(if at < finished { TodoStatus::Completed } else { TodoStatus::Pending });
            at += 1;
            tasks.push(task);
        }
        phases.push(TodoPhase { name, tasks });
    }
    let mut list = TodoList { phases, updated_at_ms: now_ms };
    list.normalize();
    Ok(list)
}

/// `append`: new steps at the end of the phase `phase` names (default the last one; a new name adds a phase).
fn append_steps(list: &mut TodoList, args: &Value, limit: usize) -> Result<String, String> {
    let items: Vec<Value> = match (args.get("items"), args.get("item")) {
        (Some(Value::Array(items)), _) if !items.is_empty() => items.clone(),
        (None | Some(Value::Null), Some(Value::Array(items))) if !items.is_empty() => items.clone(),
        (None | Some(Value::Null), Some(value)) if !value.is_null() => vec![value.clone()],
        _ => {
            let extra: Vec<&str> =
                args.as_object().map(|map| map.keys().map(String::as_str).filter(|k| *k != "op" && *k != "phase").collect()).unwrap_or_default();
            if extra.is_empty() {
                return Err("todo: append requires items".to_owned());
            }
            return Err(format!("todo: append requires items (got keys [{}]); send items: [\"step\", ...]", extra.join(", ")));
        }
    };
    refuse_over_limit(list.tasks().count() + items.len(), limit)?;
    let mut existing: HashSet<String> = list.tasks().map(|task| task.content.clone()).collect();
    let mut added = Vec::with_capacity(items.len());
    let mut tasks = Vec::with_capacity(items.len());
    for raw in &items {
        let (content, said) = plan_step(raw)?;
        if !existing.insert(content.clone()) {
            return Err(format!("todo: step \"{content}\" already exists"));
        }
        added.push(content.clone());
        let mut task = TodoTask::pending(content);
        if let Some(status) = said {
            task.status = status;
        }
        tasks.push(task);
    }
    let named = arg_line(args, "phase");
    let name = if !named.is_empty() { named } else { list.phases.last().map_or_else(|| DEFAULT_TODO_PHASE.to_owned(), |phase| phase.name.clone()) };
    let text = added.join(", ");
    match list.phases.iter_mut().find(|phase| phase.name == name) {
        Some(phase) => phase.tasks.extend(tasks),
        None => list.phases.push(TodoPhase { name, tasks }),
    }
    Ok(text)
}

fn position_by_wording(list: &TodoList, wording: &str) -> Result<usize, String> {
    list.tasks().position(|task| task.content == wording).ok_or_else(|| format!("todo: no step \"{wording}\"; view the list for exact wordings"))
}

fn position_by_number(list: &TodoList, number: &Value) -> Result<usize, String> {
    let total = list.tasks().count();
    number
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| (1..=total).contains(n))
        .map(|n| n - 1)
        .ok_or_else(|| format!("todo: index is a step number from 1 to {total}"))
}

/// The positions of the steps `item` (exact wordings) or `index` (1-based numbers) name, counted over the whole list
/// in order; each key takes one value or a list of them, and wordings win over numbers. Repeats count once.
fn step_indexes(list: &TodoList, args: &Value) -> Result<Vec<usize>, String> {
    let listed = |key: &str| match args.get(key) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(values)) => values.clone(),
        Some(value) => vec![value.clone()],
    };
    let wordings: Vec<String> = listed("item")
        .iter()
        .map(|value| match value {
            Value::String(s) => one_line(s),
            other => one_line(&other.to_string()),
        })
        .filter(|wording| !wording.is_empty())
        .collect();
    let mut at = Vec::new();
    if wordings.is_empty() {
        for number in listed("index") {
            at.push(position_by_number(list, &number)?);
        }
    } else {
        for wording in &wordings {
            at.push(position_by_wording(list, wording)?);
        }
    }
    if at.is_empty() {
        return Err(position_by_number(list, &Value::Null).unwrap_err());
    }
    let mut seen = HashSet::new();
    at.retain(|n| seen.insert(*n));
    Ok(at)
}

/// The one step `item` or `index` names, for the operations that take a single step.
fn step_index(list: &TodoList, args: &Value) -> Result<usize, String> {
    match step_indexes(list, args)?.as_slice() {
        [at] => Ok(*at),
        _ => Err("todo: this operation takes one step; send one index or item".to_owned()),
    }
}

/// The position `start` names: a step number, or the step's exact wording.
fn start_position(list: &TodoList, start: &Value) -> Result<usize, String> {
    match start {
        Value::String(wording) => position_by_wording(list, &one_line(wording)),
        number => position_by_number(list, number),
    }
}

fn refuse_completed(list: &TodoList, at: usize) -> Result<(), String> {
    if list.tasks().nth(at).is_some_and(|task| task.status == TodoStatus::Completed) {
        return Err(format!("todo: step {} is completed and stays closed", at + 1));
    }
    Ok(())
}

/// Makes the step at `at` the one in progress, any other going back to pending.
fn begin_step(list: &mut TodoList, at: usize) -> Result<String, String> {
    refuse_completed(list, at)?;
    for task in list.tasks_mut() {
        if task.status == TodoStatus::InProgress {
            task.status = TodoStatus::Pending;
        }
    }
    let task = list.tasks_mut().nth(at).ok_or("todo: no such step")?;
    task.status = TodoStatus::InProgress;
    Ok(task.content.clone())
}

const ALL_CLOSED: &str = "todo: every step is closed; set a new list for new work";

/// Closes `task`, with `note` when one is given, and returns its wording.
fn close(task: &mut TodoTask, note: &str) -> String {
    task.status = TodoStatus::Completed;
    if !note.is_empty() {
        task.note = Some(note.to_owned());
    }
    task.content.clone()
}

/// `done`: every step `index` or `item` names closes in this one call, so steps that finished out of order are not left
/// open; naming none closes the step in progress. The last one closed takes `note`; `start` then names the step to begin.
fn done_steps(list: &mut TodoList, args: &Value, note: &str) -> Result<String, String> {
    let named = |key: &str| args.get(key).is_some_and(|v| !v.is_null());
    let indexes = if named("index") || named("item") {
        step_indexes(list, args)?
    } else {
        vec![list.tasks().position(|task| task.status == TodoStatus::InProgress).ok_or_else(|| ALL_CLOSED.to_owned())?]
    };
    let last = indexes.len().saturating_sub(1);
    let mut closed = Vec::with_capacity(indexes.len());
    for (i, at) in indexes.into_iter().enumerate() {
        let task = list.tasks_mut().nth(at).ok_or("todo: no such step")?;
        closed.push(close(task, if i == last { note } else { "" }));
    }
    if let Some(start) = args.get("start").filter(|start| !start.is_null()) {
        let at = start_position(list, start)?;
        begin_step(list, at)?;
    }
    Ok(closed.join(", "))
}

/// `drop`: gives up every step named, none of them when one is completed; the last one takes `note`.
fn drop_steps(list: &mut TodoList, args: &Value, note: &str) -> Result<String, String> {
    let indexes = step_indexes(list, args)?;
    for &at in &indexes {
        refuse_completed(list, at)?;
    }
    let last = indexes.len().saturating_sub(1);
    let mut dropped = Vec::with_capacity(indexes.len());
    for (i, at) in indexes.into_iter().enumerate() {
        let task = list.tasks_mut().nth(at).ok_or("todo: no such step")?;
        task.status = TodoStatus::Abandoned;
        if i == last && !note.is_empty() {
            task.note = Some(note.to_owned());
        }
        dropped.push(task.content.clone());
    }
    Ok(dropped.join(", "))
}

fn summary_line(list: &TodoList, op: &str, content: &str) -> String {
    let mut parts = vec![list.progress_label(), format!("{op}: {content}")];
    match list.tasks().enumerate().find(|(_, t)| t.status == TodoStatus::InProgress) {
        Some((idx, current)) => parts.push(format!("next: {}. {}", idx + 1, current.content)),
        None => parts.push("all closed".to_owned()),
    }
    parts.join(" · ")
}

/// The first five wordings of `tasks`, quoted, and how many more there are.
pub(super) fn quoted_wordings(tasks: &[&TodoTask]) -> String {
    let mut named: Vec<String> = tasks.iter().take(5).map(|task| format!("\"{}\"", task.content)).collect();
    if tasks.len() > named.len() {
        named.push(format!("{} more", tasks.len() - named.len()));
    }
    named.join(", ")
}

/// `init` starts a list; over unfinished work it would erase it silently (a follow-up ask initing mid-request).
/// `set` is the explicit replacement of the whole plan.
fn refuse_erasing_init(current: &TodoList) -> Result<(), String> {
    let unfinished = current.unfinished_items();
    if unfinished.is_empty() {
        return Ok(());
    }
    Err(format!("todo: init would erase unfinished items ({}); set the whole new list, with those still going on", quoted_wordings(&unfinished)))
}

/// Removes the step at flat position `at` and returns its wording.
fn remove_step(list: &mut TodoList, at: usize) -> Result<String, String> {
    let task = list.tasks().nth(at).map(|task| task.content.clone()).ok_or("todo: no such step")?;
    let mut left = at;
    for phase in &mut list.phases {
        if left < phase.tasks.len() {
            phase.tasks.remove(left);
            break;
        }
        left -= phase.tasks.len();
    }
    Ok(task)
}

/// Runs one `todo` call against the owner's list. Pure: the caller commits the result.
pub fn run(current: &TodoList, args: &Value, now_ms: i64) -> Result<TodoRun, String> {
    run_within(current, args, now_ms, MAX_TODO_ITEMS)
}

fn run_within(current: &TodoList, args: &Value, now_ms: i64, limit: usize) -> Result<TodoRun, String> {
    let op = arg_line(args, "op").to_lowercase();
    if !TODO_OPS.contains(&op.as_str()) {
        return Err(format!("todo: op must be one of {}", TODO_OPS.join(", ")));
    }
    if op == "view" {
        return Ok(TodoRun::View(current.render()));
    }
    if op == "init" {
        refuse_erasing_init(current)?;
    }
    if op == "set" || op == "init" {
        let list = set_list(args, now_ms, limit)?;
        let reply = list.render();
        return Ok(TodoRun::Commit { list, reply });
    }
    if args.get("done").is_some_and(|v| !v.is_null()) {
        return Err("todo: the done field is only for set (leading finished count); use index or item to name steps".to_owned());
    }
    let mut list = current.clone();
    if list.phases.is_empty() {
        return Err("todo: the list is empty; set it first".to_owned());
    }
    let note = cap_note(arg_line(args, "note"));
    let content = match op.as_str() {
        "advance" => match list.tasks_mut().find(|task| task.status == TodoStatus::InProgress) {
            Some(task) => close(task, &note),
            None => return Err(ALL_CLOSED.to_owned()),
        },
        "done" => done_steps(&mut list, args, &note)?,
        "append" => append_steps(&mut list, args, limit)?,
        "rm" => {
            let at = step_index(&list, args)?;
            remove_step(&mut list, at)?
        }
        "drop" => drop_steps(&mut list, args, &note)?,
        _ => {
            let at = step_index(&list, args)?;
            begin_step(&mut list, at)?
        }
    };
    list.normalize();
    list.updated_at_ms = now_ms;
    let reply = summary_line(&list, &op, &content);
    Ok(TodoRun::Commit { list, reply })
}

/// `adoptLegacyGoalTasks(session, legacyTasks)` (`runtime-core/todo-list.mjs`): the tasks a Goal record written before the
/// todo list still carries, folded into the stored list. An item already listed keeps its state; the adopted ones go
/// under `Goal` beside an existing list, or are the list (`Tasks`) when there was none. The wording stays whole (old
/// tasks allowed longer text). `None` when nothing was adopted. This is the stored list's own fold, not a `todo` call.
pub fn adopt_legacy_goal_tasks(current: &TodoList, legacy: &[Value], now_ms: i64) -> Option<TodoList> {
    let line = |value: Option<&Value>| match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => one_line(text),
        Some(other) => one_line(&mixdog_js::value_to_string(other)),
    };
    let mut existing: Vec<String> = current.tasks().map(|task| task.content.clone()).collect();
    let mut adopted = Vec::new();
    for raw in legacy {
        // `raw?.text ?? raw?.content`.
        let content = line(raw.get("text").filter(|text| !text.is_null()).or_else(|| raw.get("content")));
        if content.is_empty() || existing.contains(&content) {
            continue;
        }
        existing.push(content.clone());
        // `LEGACY_GOAL_TASK_STATUS`; an unknown status (and `awaiting_approval`) is pending.
        let status = match line(raw.get("status")).to_lowercase().as_str() {
            "in_progress" => TodoStatus::InProgress,
            "completed" => TodoStatus::Completed,
            "dropped" => TodoStatus::Abandoned,
            _ => TodoStatus::Pending,
        };
        adopted.push(TodoTask { content, status, note: None });
    }
    if adopted.is_empty() {
        return None;
    }
    let mut list = TodoList { phases: current.phases.clone(), updated_at_ms: now_ms };
    let name = if list.phases.is_empty() { DEFAULT_TODO_PHASE } else { "Goal" };
    match list.phases.iter_mut().find(|phase| phase.name == name) {
        Some(phase) => phase.tasks.extend(adopted),
        None => list.phases.push(TodoPhase { name: name.to_owned(), tasks: adopted }),
    }
    list.normalize();
    Some(list)
}

/// A list edit: takes the current list for any borrow. (Written as an elided `&TodoList` in the
/// method, `async_trait` lifts it into a lifetime parameter of the method, and an implementor
/// could then hand the edit only a `'static` list.)
pub type TodoEdit<'f> = dyn for<'a> FnMut(&'a TodoList) -> Result<TodoList, String> + Send + 'f;

/// The session actor's list store. `update` runs `f` against the current list under the
/// owner's own serialization (two `todo` calls of one turn never lose each other's write) and
/// commits what it returns; `f`'s error leaves the list untouched.
#[async_trait]
pub trait TodoStore: Send + Sync {
    async fn read(&self, thread: &ThreadId) -> TodoList;

    async fn update(&self, thread: &ThreadId, f: &mut TodoEdit<'_>) -> Result<(), String>;

    /// An `ask_user` question left unanswered: the turn may end waiting on the user.
    fn note_user_wait(&self, thread: &ThreadId);

    /// Whether the thread's current turn waits on the user (`userWaits.has`).
    fn user_waiting(&self, thread: &ThreadId) -> bool;

    /// A genuine user prompt ends the thread's wait.
    fn turn_started(&self, thread: &ThreadId);
}

pub struct TodoTool {
    spec: ToolSpec,
    store: std::sync::Arc<dyn TodoStore>,
}

impl TodoTool {
    pub fn new(store: std::sync::Arc<dyn TodoStore>) -> Self {
        Self { spec: spec_from_def(include_str!("defs/todo.json"), false, &[]), store }
    }
}

use mixdog_rt::time::now_ms;

#[async_trait]
impl Tool for TodoTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let op = arg_line(&args, "op").to_lowercase();
        if !TODO_OPS.contains(&op.as_str()) {
            return Err(invalid("op", format!("todo: op must be one of {}", TODO_OPS.join(", "))));
        }
        if op == "view" {
            return text(self.store.read(&ctx.thread_id).await.render());
        }
        let at = now_ms();
        let limit = if ctx.options.mirrored_plan { MAX_MIRRORED_ITEMS } else { MAX_TODO_ITEMS };
        let mut reply = String::new();
        let mut run_error = None;
        let result = self
            .store
            .update(&ctx.thread_id, &mut |list| match run_within(list, &args, at, limit) {
                Ok(TodoRun::Commit { list, reply: r }) => {
                    reply = r;
                    Ok(list)
                }
                Ok(TodoRun::View(_)) => unreachable!("view never reaches the writer"),
                Err(message) => {
                    run_error = Some(message.clone());
                    Err(message)
                }
            })
            .await;
        match (result, run_error) {
            (Ok(()), _) => text(reply),
            (Err(_), Some(message)) => Err(invalid("op", message)),
            (Err(message), None) => Err(action_failed("todo", message)),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Node's own `adoptLegacyGoalTasks` over these sessions and legacy tasks (run on `runtime-core/todo-list.mjs`; `phases` is
    /// `session.todo.phases` afterwards, `null` when it answered false).
    const NODE_ADOPTIONS: &str = r#"[{"name":"empty list","todo":null,"legacy":[{"text":"Write  the\nplan","status":"completed"},{"text":"Ship it","status":"in_progress"},{"text":"Tell the user","status":"awaiting_approval"},{"text":"Old idea","status":"dropped"}],"adopted":true,"phases":[{"name":"Tasks","tasks":[{"content":"Write the plan","status":"completed"},{"content":"Ship it","status":"in_progress"},{"content":"Tell the user","status":"pending"},{"content":"Old idea","status":"abandoned"}]}]},{"name":"existing list","todo":{"phases":[{"name":"Tasks","tasks":[{"content":"Ship it","status":"in_progress"},{"content":"Review","status":"pending"}]}],"updatedAt":5},"legacy":[{"text":"Ship it","status":"completed"},{"text":"Deploy","status":"IN_PROGRESS"},{"text":"Deploy","status":"pending"},{"content":"Measure","status":" Pending "},{"text":"","status":"pending"},null,{"text":"Odd","status":"blocked"}],"adopted":true,"phases":[{"name":"Tasks","tasks":[{"content":"Ship it","status":"in_progress"},{"content":"Review","status":"pending"}]},{"name":"Goal","tasks":[{"content":"Deploy","status":"pending"},{"content":"Measure","status":"pending"},{"content":"Odd","status":"pending"}]}]},{"name":"existing Goal phase","todo":{"phases":[{"name":"Goal","tasks":[{"content":"A","status":"completed"}]}],"updatedAt":5},"legacy":[{"text":"B","status":"pending"},{"text":"C","status":"pending"}],"adopted":true,"phases":[{"name":"Goal","tasks":[{"content":"A","status":"completed"},{"content":"B","status":"in_progress"},{"content":"C","status":"pending"}]}]},{"name":"all listed","todo":{"phases":[{"name":"Tasks","tasks":[{"content":"A","status":"completed"}]}],"updatedAt":5},"legacy":[{"text":"A","status":"pending"}],"adopted":false,"phases":null},{"name":"none","todo":null,"legacy":[],"adopted":false,"phases":null},{"name":"all closed","todo":null,"legacy":[{"text":"Done one","status":"completed"},{"text":"Dropped one","status":"dropped"}],"adopted":true,"phases":[{"name":"Tasks","tasks":[{"content":"Done one","status":"completed"},{"content":"Dropped one","status":"abandoned"}]}]}]"#;

    #[test]
    fn a_legacy_goals_tasks_fold_into_the_stored_list_as_node_folds_them() {
        let cases: Vec<Value> = serde_json::from_str(NODE_ADOPTIONS).expect("cases");
        assert_eq!(cases.len(), 6);
        for case in &cases {
            let phases: Vec<TodoPhase> = serde_json::from_value(case["todo"].get("phases").cloned().unwrap_or_else(|| json!([]))).expect("phases");
            let current = TodoList { phases, updated_at_ms: 5 };
            let got = adopt_legacy_goal_tasks(&current, case["legacy"].as_array().expect("legacy"), 9);
            assert_eq!(json!(got.is_some()), case["adopted"], "{}", case["name"]);
            assert_eq!(got.as_ref().map_or(Value::Null, |list| json!(list.phases)), case["phases"], "{}", case["name"]);
            assert!(got.is_none_or(|list| list.updated_at_ms == 9), "{}", case["name"]);
        }
    }

    fn commit(list: &TodoList, args: Value) -> (TodoList, String) {
        match run(list, &args, 7).expect("ok") {
            TodoRun::Commit { list, reply } => (list, reply),
            TodoRun::View(_) => panic!("view"),
        }
    }

    #[test]
    fn the_step_length_limit_counts_code_points_not_utf16_units() {
        let astral = "😀".repeat(MAX_TODO_TEXT_LENGTH);
        commit(&TodoList::default(), json!({"op":"set","items":[astral]}));
        let over = "😀".repeat(MAX_TODO_TEXT_LENGTH + 1);
        assert!(run(&TodoList::default(), &json!({"op":"set","items":[over]}), 7).is_err());
    }

    #[test]
    fn set_renders_the_plan_and_starts_its_first_step() {
        let (list, reply) = commit(&TodoList::default(), json!({"op":"set","items":["Read spec","Write code"]}));
        assert_eq!(reply, "0/2\nTasks\n  1. [>] Read spec\n  2. [ ] Write code");
        assert_eq!(list.phases.len(), 1);
    }

    #[test]
    fn advance_closes_the_step_in_progress_and_starts_the_next() {
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","items":["A","B"]}));
        let (list, reply) = commit(&list, json!({"op":"advance","note":"ok"}));
        assert_eq!(reply, "1/2 · advance: A · next: 2. B");
        assert_eq!(list.render(), "1/2\nTasks\n  1. [x] A — ok\n  2. [>] B");
        let (list, reply) = commit(&list, json!({"op":"advance"}));
        assert_eq!(reply, "2/2 · advance: B · all closed");
        assert_eq!(run(&list, &json!({"op":"advance"}), 1).unwrap_err(), "todo: every step is closed; set a new list for new work");
    }

    /// A plan that changed is set again, whatever was open: the steps already finished are counted, not repeated.
    #[test]
    fn set_replaces_a_list_with_open_steps() {
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","items":["A","B","C"]}));
        let (list, _) = commit(&list, json!({"op":"advance"}));
        let (list, reply) = commit(&list, json!({"op":"set","items":["A","B2","D"],"done":1}));
        assert_eq!(reply, "1/3\nTasks\n  1. [x] A\n  2. [>] B2\n  3. [ ] D");
        assert_eq!(list.open_items().len(), 2);
    }

    #[test]
    fn done_and_start_take_a_step_number() {
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","items":["A","B","C"]}));
        let (list, reply) = commit(&list, json!({"op":"done","index":2}));
        assert_eq!(reply, "1/3 · done: B · next: 1. A");
        let (list, reply) = commit(&list, json!({"op":"start","index":3}));
        assert_eq!(reply, "1/3 · start: C · next: 3. C");
        assert_eq!(list.render(), "1/3\nTasks\n  1. [ ] A\n  2. [x] B\n  3. [>] C");
        assert_eq!(run(&list, &json!({"op":"start","index":2}), 1).unwrap_err(), "todo: step 2 is completed and stays closed");
        // A step given up leaves the count; the pointer goes back to the earliest open one.
        let (list, reply) = commit(&list, json!({"op":"drop","index":3,"note":"out of scope"}));
        assert_eq!(reply, "1/2 · drop: C · next: 1. A");
        assert_eq!(
            list.render(),
            "1/2
Tasks
  1. [>] A
  2. [x] B
  3. [-] C — out of scope"
        );
    }

    #[test]
    fn refusals_say_what_to_send() {
        assert_eq!(run(&TodoList::default(), &json!({"op":"advance"}), 1).unwrap_err(), "todo: the list is empty; set it first");
        assert_eq!(run(&TodoList::default(), &json!({"op":"set"}), 1).unwrap_err(), "todo: set requires items or phases");
        assert_eq!(run(&TodoList::default(), &json!({"op":"set","items":["A","A"]}), 1).unwrap_err(), "todo: duplicate step \"A\"");
        let many: Vec<String> = (0..=MAX_TODO_ITEMS).map(|n| format!("step {n}")).collect();
        assert_eq!(
            run(&TodoList::default(), &json!({"op":"set","items":many}), 1).unwrap_err(),
            "todo: at most 12 steps (got 13); keep only this request's steps and join small ones"
        );
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","items":["A"]}));
        assert_eq!(run(&list, &json!({"op":"done","index":2}), 1).unwrap_err(), "todo: index is a step number from 1 to 1");
        assert_eq!(run(&list, &json!({"op":"rm"}), 1).unwrap_err(), "todo: index is a step number from 1 to 1");
        assert_eq!(
            run(&list, &json!({"op":"swap","items":["B"]}), 1).unwrap_err(),
            "todo: op must be one of set, init, advance, done, start, drop, append, rm, view"
        );
        assert_eq!(run(&TodoList::default(), &json!({"op":"view"}), 1), Ok(TodoRun::View("todo: empty".to_owned())));
    }

    /// A list stored by an earlier version (named phases) is still numbered through, in order.
    #[test]
    fn a_list_of_several_phases_is_numbered_through() {
        let stored = TodoList {
            phases: vec![
                TodoPhase { name: "P1".to_owned(), tasks: vec![TodoTask { content: "a".to_owned(), status: TodoStatus::Completed, note: None }] },
                TodoPhase { name: "P2".to_owned(), tasks: vec![TodoTask::pending("b".to_owned()), TodoTask::pending("c".to_owned())] },
            ],
            updated_at_ms: 1,
        };
        let (_, reply) = commit(&stored, json!({"op":"done","index":3}));
        assert_eq!(reply, "2/3 · done: c · next: 2. b");
    }

    /// Node's `init`, `append`, `rm` and item wordings.
    #[test]
    fn init_append_and_rm_work_as_node_does() {
        let (list, reply) = commit(&TodoList::default(), json!({"op":"init","phases":[{"name":"Build","items":["A","B"]},{"name":"Ship","items":["C"]}]}));
        assert_eq!(
            reply,
            "0/3
Build
  1. [>] A
  2. [ ] B
Ship
  3. [ ] C"
        );
        let (list, reply) = commit(&list, json!({"op":"append","items":["D","E"],"phase":"Ship"}));
        assert_eq!(reply, "0/5 · append: D, E · next: 1. A");
        let (list, _) = commit(&list, json!({"op":"done","item":"A","note":"ok"}));
        let (list, reply) = commit(&list, json!({"op":"rm","item":"D"}));
        assert_eq!(reply, "1/4 · rm: D · next: 2. B");
        assert_eq!(
            list.render(),
            "1/4
Build
  1. [x] A — ok
  2. [>] B
Ship
  3. [ ] C
  4. [ ] E"
        );
        assert_eq!(run(&list, &json!({"op":"append","items":["C"]}), 1).unwrap_err(), "todo: step \"C\" already exists");
        assert_eq!(run(&list, &json!({"op":"start","item":"Z"}), 1).unwrap_err(), "todo: no step \"Z\"; view the list for exact wordings");
        let (list, _) = commit(&TodoList::default(), json!({"op":"init","items":["X"],"phase":"One"}));
        assert_eq!(list.phases[0].name, "One");
    }

    fn steps(from: usize, count: usize) -> Vec<String> {
        (from..from + count).map(|n| format!("s{n}")).collect()
    }

    #[test]
    fn the_step_limit_counts_every_phase_and_what_an_append_adds_to() {
        let refusal = |total: usize| format!("todo: at most 12 steps (got {total}); keep only this request's steps and join small ones");
        let phased = |second: usize| json!([{"name":"One","items":steps(0, 7)},{"name":"Two","items":steps(7, second)}]);
        for op in ["set", "init"] {
            assert!(run(&TodoList::default(), &json!({"op":op,"items":steps(0, 12)}), 1).is_ok(), "{op}");
            assert!(run(&TodoList::default(), &json!({"op":op,"phases":phased(5)}), 1).is_ok(), "{op}");
            assert_eq!(run(&TodoList::default(), &json!({"op":op,"phases":phased(6)}), 1).unwrap_err(), refusal(13), "{op}");
        }
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","phases":phased(4)}));
        assert_eq!(run(&list, &json!({"op":"append","phase":"Three","items":steps(11, 2)}), 1).unwrap_err(), refusal(13));
        let (list, _) = commit(&list, json!({"op":"append","phase":"Three","items":steps(11, 1)}));
        let (closed, _) = commit(&list, json!({"op":"done","index":[1,2]}));
        assert_eq!(run(&closed, &json!({"op":"append","item":"one more"}), 1).unwrap_err(), refusal(13), "closed steps count");
    }

    #[test]
    fn a_stored_list_over_the_limit_is_kept_whole_and_worked_off() {
        let stored = json!({ "phases": [
            { "name": "One", "tasks": steps(0, 20).iter().map(|s| json!({ "content": s, "status": "pending" })).collect::<Vec<_>>() },
            { "name": "Two", "tasks": steps(20, 10).iter().map(|s| json!({ "content": s, "status": "pending" })).collect::<Vec<_>>() },
        ], "updated_at_ms": 1 });
        let list: TodoList = serde_json::from_value(stored).expect("a stored list");
        let Ok(TodoRun::View(shown)) = run(&list, &json!({"op":"view"}), 1) else { panic!("view") };
        assert!(shown.starts_with("0/30\n") && shown.ends_with("\n  30. [ ] s29"), "{shown}");
        for (args, count, reply) in [
            (json!({"op":"start","index":30}), 30, "0/30 · start: s29 · next: 30. s29"),
            (json!({"op":"done","index":[1,2]}), 30, "2/30 · done: s0, s1 · next: 3. s2"),
            (json!({"op":"drop","index":25}), 30, "0/29 · drop: s24 · next: 1. s0"),
            (json!({"op":"rm","item":"s29"}), 29, "0/29 · rm: s29 · next: 1. s0"),
        ] {
            let (next, got) = commit(&list, args);
            assert_eq!((next.tasks().count(), got.as_str()), (count, reply));
        }
        let (begun, _) = commit(&list, json!({"op":"start","index":1}));
        let (next, reply) = commit(&begun, json!({"op":"advance"}));
        assert_eq!((next.tasks().count(), reply.as_str()), (30, "1/30 · advance: s0 · next: 2. s1"));
        assert!(run(&list, &json!({"op":"append","item":"more"}), 1).unwrap_err().contains("at most 12 steps (got 31)"));
    }

    /// A session begun when the tool still had `waitForUser` may go on sending it.
    #[test]
    fn a_call_that_still_sends_wait_for_user_runs_as_without_it() {
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","items":["A","B"],"waitForUser":true}));
        let (list, reply) = commit(&list, json!({"op":"advance","waitForUser":true}));
        assert_eq!(reply, "1/2 · advance: A · next: 2. B");
        let view = json!({"op":"view","waitForUser":true});
        assert_eq!(run(&list, &view, 1), Ok(TodoRun::View(list.render())));
        assert!(!todo_call_mutates(&view));
    }

    /// `init` over unfinished work is refused (Node's `executeTodoTool`); `set` replaces the plan, and a closed list
    /// may be inited again.
    #[test]
    fn init_refuses_to_erase_unfinished_steps() {
        let (list, _) = commit(&TodoList::default(), json!({"op":"init","items":["A","B"]}));
        assert_eq!(
            run(&list, &json!({"op":"init","items":["C"]}), 1).unwrap_err(),
            "todo: init would erase unfinished items (\"A\", \"B\"); set the whole new list, with those still going on"
        );
        let (replaced, _) = commit(&list, json!({"op":"set","items":["C"]}));
        assert_eq!(replaced.render(), "0/1\nTasks\n  1. [>] C");
        let (closed, _) = commit(&list, json!({"op":"done","item":["A","B"]}));
        assert!(run(&closed, &json!({"op":"init","items":["C"]}), 1).is_ok());
    }

    /// Steps that finished out of order close in one call, which may also begin another; a bad number leaves the
    /// list alone.
    #[test]
    fn done_closes_several_steps_and_may_start_another() {
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","items":["A","B","C","D"]}));
        let (after, reply) = commit(&list, json!({"op":"done","index":[2,3],"start":4}));
        assert_eq!(reply, "2/4 · done: B, C · next: 4. D");
        assert_eq!(after.render(), "2/4\nTasks\n  1. [ ] A\n  2. [x] B\n  3. [x] C\n  4. [>] D");
        let (after, reply) = commit(&list, json!({"op":"done","item":["C","A"],"note":"ok"}));
        assert_eq!(reply, "2/4 · done: C, A · next: 2. B");
        assert_eq!(after.render(), "2/4\nTasks\n  1. [x] A — ok\n  2. [>] B\n  3. [x] C\n  4. [ ] D");
        assert_eq!(run(&list, &json!({"op":"done","index":[1,9]}), 1).unwrap_err(), "todo: index is a step number from 1 to 4");
        assert_eq!(run(&list, &json!({"op":"done","index":[1],"start":1}), 1).unwrap_err(), "todo: step 1 is completed and stays closed");
        assert_eq!(run(&list, &json!({"op":"start","index":[1,2]}), 1).unwrap_err(), "todo: this operation takes one step; send one index or item");
    }

    /// A plan sent again states each step's status; plain wordings and the leading count still work.
    #[test]
    fn set_takes_a_status_for_each_step() {
        let items = json!([
            {"content":"A","status":"completed"},
            {"content":"B","status":"completed"},
            "C",
            {"content":"D","status":"in_progress"},
            {"content":"E"}
        ]);
        let (list, reply) = commit(&TodoList::default(), json!({"op":"set","items":items}));
        assert_eq!(reply, "2/5\nTasks\n  1. [x] A\n  2. [x] B\n  3. [ ] C\n  4. [>] D\n  5. [ ] E");
        assert_eq!(list.phases[0].tasks[0].status, TodoStatus::Completed);
        let (_, reply) = commit(&TodoList::default(), json!({"op":"set","done":1,"phases":[{"name":"P","items":["A",{"content":"B","status":"pending"}]}]}));
        assert_eq!(reply, "1/2\nP\n  1. [x] A\n  2. [>] B");
        assert_eq!(
            run(&TodoList::default(), &json!({"op":"set","items":[{"content":"A","status":"stuck"}]}), 1).unwrap_err(),
            "todo: step \"A\" has status \"stuck\"; use pending, in_progress, completed or abandoned"
        );
    }

    #[test]
    fn rendered_step_numbers_match_what_done_accepts() {
        let (list, reply) =
            commit(&TodoList::default(), json!({"op":"set","phases":[{"name":"One","items":["Alpha","Beta"]},{"name":"Two","items":["Gamma"]}]}));
        let numbered: Vec<(usize, String)> = reply
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim_start();
                let (num, rest) = trimmed.split_once(". [")?;
                let (_, content) = rest.split_once("] ")?;
                Some((num.parse().ok()?, content.to_owned()))
            })
            .collect();
        assert_eq!(numbered, vec![(1, "Alpha".to_owned()), (2, "Beta".to_owned()), (3, "Gamma".to_owned())]);
        let (_, reply) = commit(&list, json!({"op":"done","index":numbered[2].0}));
        assert_eq!(reply, "1/3 · done: Gamma · next: 1. Alpha");
    }

    #[test]
    fn done_without_index_closes_active_step_and_done_field_is_set_only() {
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","items":["A","B"]}));
        let (list, reply) = commit(&list, json!({"op":"done","note":"verified"}));
        assert_eq!(reply, "1/2 · done: A · next: 2. B");
        assert_eq!(list.phases[0].tasks[0].status, TodoStatus::Completed);
        assert_eq!(list.phases[0].tasks[0].note.as_deref(), Some("verified"));

        let err = run(&list, &json!({"op":"done","done":[2]}), 1).unwrap_err();
        assert!(err.contains("done field is only for set"), "{err}");
        let err = run(&list, &json!({"op":"done","done":1}), 1).unwrap_err();
        assert!(err.contains("done field is only for set"), "{err}");

        let (closed, reply) = commit(&list, json!({"op":"done"}));
        assert_eq!(reply, "2/2 · done: B · all closed");
        assert_eq!(run(&closed, &json!({"op":"done"}), 1).unwrap_err(), "todo: every step is closed; set a new list for new work");
    }

    #[test]
    fn append_parses_step_objects_and_accepts_item() {
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","items":["A"]}));
        let (list, reply) = commit(&list, json!({"op":"append","items":[{"content":"X"},{"content":"Y","status":"completed"}]}));
        assert_eq!(reply, "1/3 · append: X, Y · next: 1. A");
        assert_eq!(list.phases[0].tasks[1].content, "X");
        assert_eq!(list.phases[0].tasks[1].status, TodoStatus::Pending);
        assert_eq!(list.phases[0].tasks[2].content, "Y");
        assert_eq!(list.phases[0].tasks[2].status, TodoStatus::Completed);

        let (list, reply) = commit(&list, json!({"op":"append","item":"Z"}));
        assert_eq!(reply, "1/4 · append: Z · next: 1. A");
        assert_eq!(list.phases[0].tasks[3].content, "Z");
    }

    #[test]
    fn wrong_step_and_plan_shapes_list_received_keys() {
        let err = run(&TodoList::default(), &json!({"op":"set","items":[{"title":"X"}]}), 1).unwrap_err();
        assert!(err.contains("title") && err.contains("\"content\""), "{err}");
        let err = run(&TodoList::default(), &json!({"op":"set","tasks":["A"]}), 1).unwrap_err();
        assert!(err.contains("tasks") && err.contains("items"), "{err}");
        let err = run(&TodoList::default(), &json!({"op":"set","phases":[{"title":"P1","tasks":["A"]}]}), 1).unwrap_err();
        assert!(err.contains("title") && err.contains("\"name\""), "{err}");
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","items":["A"]}));
        let err = run(&list, &json!({"op":"append","steps":["B"]}), 1).unwrap_err();
        assert!(err.contains("steps") && err.contains("items"), "{err}");
    }

    #[test]
    fn drop_takes_a_list_of_steps() {
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","items":["A","B","C","D"]}));
        let (after, reply) = commit(&list, json!({"op":"drop","index":[2,3],"note":"out of scope"}));
        assert_eq!(reply, "0/2 · drop: B, C · next: 1. A");
        assert_eq!(after.phases[0].tasks[1].status, TodoStatus::Abandoned);
        assert_eq!(after.phases[0].tasks[1].note, None);
        assert_eq!(after.phases[0].tasks[2].status, TodoStatus::Abandoned);
        assert_eq!(after.phases[0].tasks[2].note.as_deref(), Some("out of scope"));

        // Refuses atomically if any step in the list is already completed.
        let (with_done, _) = commit(&list, json!({"op":"done","index":2}));
        assert_eq!(run(&with_done, &json!({"op":"drop","index":[3,2]}), 1).unwrap_err(), "todo: step 2 is completed and stays closed");
    }

    #[test]
    fn done_attaches_note_to_last_closed_step_and_caps_length() {
        let (list, _) = commit(&TodoList::default(), json!({"op":"set","items":["A","B","C","D"]}));
        let (after, _) = commit(&list, json!({"op":"done","index":[2,3],"note":"evidence"}));
        assert_eq!(after.phases[0].tasks[1].note, None, "earlier closed step does not duplicate the note");
        assert_eq!(after.phases[0].tasks[2].note.as_deref(), Some("evidence"));

        let long_note = "n".repeat(MAX_TODO_NOTE_LENGTH + 50);
        let (capped, _) = commit(&list, json!({"op":"advance","note":long_note}));
        let saved_note = capped.phases[0].tasks[0].note.as_deref().expect("note");
        assert_eq!(saved_note.chars().count(), MAX_TODO_NOTE_LENGTH);
        assert!(saved_note.ends_with('…'));
    }

    #[test]
    fn todo_definition_describes_session_list_and_batching() {
        let def: Value = serde_json::from_str(include_str!("defs/todo.json")).expect("todo.json");
        let props = &def["inputSchema"]["properties"];
        assert_eq!(props["op"]["enum"], json!(["set", "init", "advance", "done", "start", "drop", "append", "rm", "view"]));
        assert_eq!(def["inputSchema"]["required"], json!(["op"]));
        assert_eq!(def["inputSchema"]["additionalProperties"], json!(false));
        assert!(props["index"]["anyOf"].as_array().is_some_and(|a| a.iter().any(|b| b["type"] == "array")));
    }
}
