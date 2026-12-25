//! Tool-call scheduling: eager starts, ordering behind writes, edit groups, decisions and hooks.

use super::*;

struct CountMcp(AtomicU64);

#[async_trait::async_trait]
impl mixdog_agent::env::McpCatalog for CountMcp {
    async fn refresh(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Default)]
struct WarmResults {
    lookups: std::sync::atomic::AtomicUsize,
    pointer: bool,
}

#[async_trait]
impl ResultReuse for WarmResults {
    async fn has_candidate(&self, call: &ToolCall, _cwd: &Path) -> bool {
        matches!(call.name.as_str(), "read" | "list")
    }
    async fn lookup(&self, call: &ToolCall, _cwd: &Path, _touch: bool) -> Option<Reused> {
        let (kind, content) = match call.name.as_str() {
            "read" if self.pointer => (ReuseKind::Read, "[tool output offloaded: read → /art/r.txt (29 KB, 1 lines)]\npreview"),
            "read" => (ReuseKind::Read, "source body"),
            "list" => (ReuseKind::Scoped, "listing body"),
            _ => return None,
        };
        self.lookups.fetch_add(1, Ordering::SeqCst);
        Some(Reused { kind, content: content.into(), first_tool_use_id: format!("prior-{}", call.name), explicit_success: false })
    }
}

#[derive(Default)]
struct ReuseEvents(Mutex<Vec<String>>);

impl ToolFailureLog for ReuseEvents {
    fn failed(&self, call: FailedCall) {
        panic!("unexpected failure: {}", call.tool_name);
    }
    fn stall_abort(&self, _: serde_json::Map<String, JsonValue>) {}
    fn tool(&self, call: TracedCall) {
        assert!(call.tool_args.is_null() && call.result.is_null());
        assert!(call.execution_intervals.is_empty());
        self.0.lock().unwrap().push(format!("{} {}", call.tool_call_id, call.result_kind));
    }
}

struct RewriteWarmRead;

#[async_trait]
impl ToolGate for RewriteWarmRead {
    async fn check_call(&self, _: &str, call: &GateCall) -> GateDecision {
        let mut rewritten = call.clone();
        rewritten.args = json!({"path": "other.txt"});
        GateDecision::Rewrite(rewritten)
    }
}

#[derive(Default)]
struct RefuseRead(Mutex<Vec<String>>);

#[async_trait]
impl ToolHooks for RefuseRead {
    async fn after_tool(&self, _: &str, _: &GateCall, body: &str) -> Option<String> {
        self.0.lock().unwrap().push(body.to_owned());
        Some("Error: permission denied by the post-tool hook".into())
    }
}

struct OrderedWorkspace {
    changed: std::sync::atomic::AtomicBool,
    allow_change: tokio::sync::Notify,
    lookups: Mutex<Vec<bool>>,
}

#[async_trait]
impl ResultReuse for OrderedWorkspace {
    async fn lookup(&self, call: &ToolCall, _cwd: &Path, _touch: bool) -> Option<Reused> {
        if call.name == "list" {
            self.lookups.lock().unwrap().push(self.changed.load(Ordering::Acquire));
        }
        None
    }
}

struct WorkspaceTool(ToolSpec, Arc<OrderedWorkspace>);

#[async_trait]
impl Tool for WorkspaceTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
        let body = if self.0.name == "shell" {
            self.1.allow_change.notified().await;
            self.1.changed.store(true, Ordering::Release);
            "wrote files"
        } else if self.1.changed.load(Ordering::Acquire) {
            "after the write"
        } else {
            "before the write"
        };
        Ok(ToolOutput { parts: vec![ToolPart::Text(body.into())], ..ToolOutput::default() })
    }
}

struct StaleReuse {
    lookups: Mutex<Vec<String>>,
    stale_body: &'static str,
}

#[async_trait]
impl ResultReuse for StaleReuse {
    async fn has_candidate(&self, _call: &ToolCall, _cwd: &Path) -> bool {
        true
    }

    async fn lookup(&self, call: &ToolCall, _cwd: &Path, _touch: bool) -> Option<Reused> {
        // As the host's reuse: only reads have a kept body, so the edit's own lookup finds none.
        if call.name == "edit" {
            return None;
        }
        self.lookups.lock().unwrap().push(call.name.clone());
        Some(Reused { content: self.stale_body.to_owned(), first_tool_use_id: "prior".into(), kind: ReuseKind::Scoped, explicit_success: false })
    }
}

struct WriterThenDisjointReads {
    spec: ToolSpec,
    reads_done: Arc<std::sync::atomic::AtomicUsize>,
    expected_reads: usize,
    release_writer: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl Tool for WriterThenDisjointReads {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
        let body = if self.spec.name == "edit" {
            self.release_writer.notified().await;
            "edit done".to_owned()
        } else {
            let done = self.reads_done.fetch_add(1, Ordering::AcqRel) + 1;
            if done >= self.expected_reads {
                self.release_writer.notify_one();
            }
            format!("fresh {}", self.spec.name)
        };
        Ok(ToolOutput { parts: vec![ToolPart::Text(body)], ..ToolOutput::default() })
    }
}

struct TimedTool {
    spec: ToolSpec,
    clock: Arc<FixedClock>,
    advance_ms: i64,
    hold: Option<Arc<tokio::sync::Notify>>,
}

#[async_trait]
impl Tool for TimedTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
        if let Some(hold) = &self.hold {
            hold.notified().await;
        }
        self.clock.0.fetch_add(self.advance_ms, Ordering::Relaxed);
        Ok(ToolOutput { parts: vec![ToolPart::Text(format!("ran {}", self.spec.name))], ..ToolOutput::default() })
    }
}

/// `edit` of one file kept in memory, answering as the str-replace adapter does: a unique anchor is replaced, one found more than
/// once is refused as ambiguous unless the call says how many remain (`editOccurrence`), when the first is taken. It counts the
/// runs that ended.
struct AnchoredFile {
    spec: ToolSpec,
    text: Mutex<String>,
    runs: Mutex<Vec<(String, Option<u32>)>>,
    ended: tokio::sync::watch::Sender<usize>,
}

impl AnchoredFile {
    fn new(text: &str) -> Arc<Self> {
        let spec = ToolSpec {
            name: "edit".into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: "edit".into(),
            input_schema: json!({"type": "object"}),
            annotations: ToolAnnotations::default(),
            parallel_safe: true,
            exclusive_with: Vec::new(),
        };
        Arc::new(Self { spec, text: Mutex::new(text.into()), runs: Mutex::default(), ended: tokio::sync::watch::Sender::new(0) })
    }
}

#[async_trait]
impl Tool for AnchoredFile {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let (old, new) = (args["old_string"].as_str().unwrap(), args["new_string"].as_str().unwrap());
        let expected = ctx.options.edit_occurrence.map(|o| o.expected);
        self.runs.lock().unwrap().push((ctx.call_id.as_str().to_owned(), expected));
        let outcome = {
            let mut text = self.text.lock().unwrap();
            let found = text.matches(old).count() as u32;
            if found == 1 || (found >= 2 && expected == Some(found)) {
                *text = text.replacen(old, new, 1);
                Ok(ToolOutput { parts: vec![ToolPart::Text("Updated a.txt (1 replacement)".into())], ..ToolOutput::default() })
            } else if found == 0 {
                Err(ToolError::new(ToolErrorCode::NotFound { target: old.into() }, "Error: old_string not found"))
            } else {
                Err(ToolError::new(ToolErrorCode::Conflict { matches: found }, format!("Error: edit failed (old_string found {found} times)")))
            }
        };
        self.ended.send_modify(|n| *n += 1);
        outcome
    }
}

/// A `read` of an [`AnchoredFile`]'s text.
struct ReadsAnchored(ToolSpec, Arc<AnchoredFile>);

#[async_trait]
impl Tool for ReadsAnchored {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        let text = self.1.text.lock().unwrap().clone();
        Ok(ToolOutput { parts: vec![ToolPart::Text(text.into())], ..ToolOutput::default() })
    }
}

struct SkipAwareFile {
    spec: ToolSpec,
    text: Mutex<String>,
}

impl SkipAwareFile {
    fn new(text: &str) -> Arc<Self> {
        let spec = ToolSpec {
            name: "edit".into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: "edit".into(),
            input_schema: json!({"type": "object"}),
            annotations: ToolAnnotations { read_only_hint: Some(false), ..ToolAnnotations::default() },
            parallel_safe: true,
            exclusive_with: Vec::new(),
        };
        Arc::new(Self { spec, text: Mutex::new(text.into()) })
    }
}

#[async_trait]
impl Tool for SkipAwareFile {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let (old, new) = (args["old_string"].as_str().unwrap(), args["new_string"].as_str().unwrap());
        let mut text = self.text.lock().unwrap();
        let positions: Vec<usize> = text.match_indices(old).map(|(i, _)| i).collect();
        let replace_at = if let Some(occ) = ctx.options.edit_occurrence {
            let needed = (occ.skip as usize) + (occ.expected as usize);
            if occ.expected >= 1 && needed >= 2 && positions.len() == needed {
                Some(positions[occ.skip as usize])
            } else if occ.skip > 0 && positions.len() <= occ.skip as usize {
                return Err(ToolError::new(ToolErrorCode::Conflict { matches: 0 }, "Error: edit failed (old_string not found)"));
            } else {
                None
            }
        } else if positions.len() == 1 {
            Some(positions[0])
        } else {
            None
        };
        if let Some(at) = replace_at {
            let before = text.clone();
            let mut next = String::with_capacity(text.len());
            next.push_str(&text[..at]);
            next.push_str(new);
            next.push_str(&text[at + old.len()..]);
            *text = next;
            Ok(ToolOutput { parts: vec![ToolPart::Text("Updated a.txt (1 replacement)".into())], edit_before: Some(Arc::new(before)), ..ToolOutput::default() })
        } else if positions.is_empty() {
            Err(ToolError::new(ToolErrorCode::Conflict { matches: 0 }, "Error: edit failed (old_string not found)\ncurrent file excerpt lines 1-1:\n..."))
        } else {
            Err(ToolError::new(
                ToolErrorCode::Conflict { matches: positions.len() as u32 },
                format!("Error: edit failed (old_string found {} times)", positions.len()),
            ))
        }
    }
}

/// A tool whose first run waits to be released and whose later runs answer at once; it counts the runs started and ended.
struct HeldOnce {
    spec: ToolSpec,
    started: tokio::sync::watch::Sender<usize>,
    ended: tokio::sync::watch::Sender<usize>,
    release: tokio::sync::Notify,
}

impl HeldOnce {
    fn new(spec: ToolSpec) -> Arc<Self> {
        Arc::new(Self { spec, started: tokio::sync::watch::Sender::new(0), ended: tokio::sync::watch::Sender::new(0), release: tokio::sync::Notify::new() })
    }
}

#[async_trait]
impl Tool for HeldOnce {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
        let mut run = 0;
        self.started.send_modify(|n| {
            *n += 1;
            run = *n;
        });
        if run == 1 {
            self.release.notified().await;
        }
        self.ended.send_modify(|n| *n += 1);
        Ok(ToolOutput { parts: vec![ToolPart::Text(format!("peeked {run}"))], ..ToolOutput::default() })
    }
}

/// Releases the held edits, then ends once `id` reached the settle gate.
fn release_until_at_gate(hold: &Arc<mixdog_agent::test_hooks::EditHold>, id: &'static str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    let (hold, mut at) = (Arc::clone(hold), hold.at_gate());
    Box::pin(async move {
        hold.release();
        let _ = at.wait_for(|seen| seen.iter().any(|(seen, _)| seen == id)).await;
    })
}

/// Releases the held edits once the group retry either queued behind a place still held or ran (`ended` runs ended): the
/// retry that a free file lets through first runs before the held edits, the one queued behind them after.
async fn release_after_the_retry(hold: &mixdog_agent::test_hooks::EditHold, file: &AnchoredFile, ended: usize) {
    let (mut waiting, mut runs) = (hold.retries_waiting(), file.ended.subscribe());
    tokio::select! {
        _ = waiting.wait_for(|ids| !ids.is_empty()) => {}
        _ = runs.wait_for(|n| *n >= ended) => {}
    }
    hold.release();
}

/// Runs `run` while `release` frees the held edits; one deadline for both.
async fn finish_with(run: Run, release: impl std::future::Future<Output = ()>) {
    let both = async { tokio::join!(finish(run), release) };
    assert!(tokio::time::timeout(Duration::from_secs(30), both).await.is_ok(), "the run did not end within 30 s");
}

/// `echo` whose result carries the given `meta`, as `apply_patch` carries `uiDiff`.
struct WithMeta(JsonValue);

#[async_trait]
impl Tool for WithMeta {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| Echo::tool().spec().clone())
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        Ok(ToolOutput { parts: vec![ToolPart::Text("body".into())], meta: Some(self.0.clone()), ..ToolOutput::default() })
    }
}

/// `echo` that calls the turn's completion hook it finds in its call options.
struct Notifying;

#[async_trait]
impl Tool for Notifying {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| Echo::tool().spec().clone())
    }
    async fn call(&self, ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        let delivered = ctx.options.notify.as_ref().map(|n| n.deliver("done", &json!({"status": "completed"})));
        Ok(ToolOutput { parts: vec![ToolPart::Text(format!("{delivered:?}"))], ..ToolOutput::default() })
    }
}

/// An `apply_patch` that does not apply; names each call that ran.
struct FailingPatch(ToolSpec, Arc<Mutex<Vec<String>>>);

impl FailingPatch {
    fn tool(runs: &Arc<Mutex<Vec<String>>>) -> Arc<dyn Tool> {
        Arc::new(Self(ToolSpec { name: "apply_patch".into(), ..Boom::tool().spec().clone() }, runs.clone()))
    }
}

#[async_trait]
impl Tool for FailingPatch {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        self.1.lock().unwrap().push(ctx.call_id.as_str().to_owned());
        Err(ToolError::new(ToolErrorCode::Io { os_code: None }, "Error: the patch does not apply"))
    }
}

/// The switch tool of a batch: it lands the Project switch only once told to, then says it has.
struct SwitchTool {
    spec: ToolSpec,
    live: Arc<Mutex<mixdog_core_api::domain::common::AbsPath>>,
    go: Arc<tokio::sync::Notify>,
    landed: tokio::sync::watch::Sender<bool>,
}

#[async_trait]
impl Tool for SwitchTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        self.go.notified().await;
        *self.live.lock().unwrap() = mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir().join("b")).unwrap();
        self.landed.send_replace(true);
        Ok(ToolOutput { parts: vec![ToolPart::Text("switched".into())], ..ToolOutput::default() })
    }
}

/// Names the folder it ran in.
struct WhereTool(ToolSpec, Arc<Mutex<Vec<std::path::PathBuf>>>);

#[async_trait]
impl Tool for WhereTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        self.1.lock().unwrap().push(ctx.cwd.as_path().to_path_buf());
        Ok(ToolOutput { parts: vec![ToolPart::Text("here".into())], ..ToolOutput::default() })
    }
}

/// The membership check of the second call's admission lets the first call's switch land.
struct LandsTheSwitch {
    go: Arc<tokio::sync::Notify>,
    landed: tokio::sync::watch::Receiver<bool>,
    captured: Arc<Mutex<Vec<std::path::PathBuf>>>,
}

#[async_trait]
impl ResultReuse for LandsTheSwitch {
    async fn has_candidate(&self, _call: &ToolCall, _cwd: &Path) -> bool {
        self.go.notify_one();
        let _ = self.landed.clone().wait_for(|landed| *landed).await;
        false
    }
    async fn lookup(&self, _call: &ToolCall, _cwd: &Path, _touch: bool) -> Option<Reused> {
        None
    }
    async fn prepare(&self, call: &ToolCall, cwd: &Path) -> Option<Box<dyn ReuseWrite>> {
        if call.name == "probe" {
            self.captured.lock().unwrap().push(cwd.to_path_buf());
        }
        None
    }
}

#[tokio::test]
async fn cache_admission_keeps_text_but_not_partial_or_structured_results() {
    for (complete, rich, stored) in [(true, false, vec!["body"]), (false, false, vec![]), (true, true, vec![])] {
        let reuse = Arc::new(Stored::default());
        let mut h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        h.reuse = Some(reuse.clone());
        finish(h.run(config(), vec![Arc::new(Marked(complete, rich))], vec![AgentMessage::user("go")])).await;
        assert_eq!(*reuse.0.lock().unwrap(), stored, "complete = {complete}, rich = {rich}");
    }
}

/// A read's body is cached when the calls after it in its batch write no workspace file (a call of a tool that is not
/// read-only), and not when one after it may (a shell).
#[tokio::test]
async fn a_read_followed_only_by_calls_that_write_no_workspace_file_is_cached() {
    for (later, cached) in [("touch", true), ("shell", false)] {
        let reuse = Arc::new(Stored::default());
        let mut h = Harness::new(vec![
            turn(vec![call("c1", "echo", json!({"n": 1})), call("c2", later, json!({"n": 2})), done(StopReason::ToolUse)]),
            turn(vec![text("ok"), done(StopReason::EndTurn)]),
        ]);
        h.reuse = Some(reuse.clone());
        let mut writer = Echo::tool().spec().clone();
        writer.name = later.into();
        writer.annotations = ToolAnnotations::default();
        finish(h.run(config(), vec![Echo::tool(), Arc::new(Echo(writer))], vec![AgentMessage::user("go")])).await;
        let stored = reuse.0.lock().unwrap().clone();
        assert_eq!(stored.contains(&"echo:{\"n\":1}".to_owned()), cached, "after {later}: {stored:?}");
    }
}

#[tokio::test]
async fn the_loop_keeps_recoverable_bodies_and_traces_cross_turn_scoped_hits() {
    let mut h = Harness::new(vec![
        turn(vec![call("r", "read", json!({"path": "a"})), call("l", "list", json!({"path": "."})), done(StopReason::ToolUse)]),
        turn(vec![call("again", "list", json!({"path": "."})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    h.reuse = Some(Arc::new(WarmResults::default()));
    let trace = Arc::new(ReuseEvents::default());
    h.failures = Some(trace.clone());
    let named = |name: &str| -> Arc<dyn Tool> {
        let mut spec = Echo::tool().spec().clone();
        spec.name = name.into();
        Arc::new(Echo(spec))
    };
    let out = finish(h.run(config(), vec![named("read"), named("list")], vec![AgentMessage::user("go")])).await;
    let rows = dump(&out.transcript);
    assert!(rows.iter().any(|row| row == "tool#r(CacheHit):source body"));
    assert!(rows.iter().any(|row| row == "tool#l(CacheHit):listing body"));
    assert!(rows.iter().any(|row| row == "tool#again(CacheHit):listing body"));
    let requests = h.provider.requests();
    let live = |id: &str| requests[1].messages.iter().find(|m| m.tool_call_id.as_deref() == Some(id)).unwrap();
    let result = out.transcript.iter().find(|m| m.tool_call_id() == Some("l")).unwrap();
    let stored = mixdog_agent::message_row::row_of(result);
    let replayed = mixdog_agent::message_row::message_of(&stored).unwrap();
    assert_eq!(stored["content"], "listing body", "recovery keeps the complete hit");
    let source = live("l").scoped_cache_source.as_ref().unwrap();
    assert_eq!(source.call_id, "prior-list");
    assert_eq!(replayed.wire().scoped_cache_source.as_ref(), Some(source));
    assert!(live("r").scoped_cache_source.is_none(), "explicit reads still deliver their body");
    assert_eq!(*trace.0.lock().unwrap(), ["r cache-hit", "l scoped-cache-hit", "again scoped-cache-hit"]);
}

#[tokio::test]
async fn warm_results_cannot_bypass_policy_rewrites_or_denied_approval() {
    let run = |gate: Arc<dyn ToolGate>| {
        let mut h = Harness::new(vec![
            turn(vec![call("read-it", "read", json!({"path": "a.txt"})), done(StopReason::ToolUse)]),
            turn(vec![text("ok"), done(StopReason::EndTurn)]),
        ]);
        let reuse = Arc::new(WarmResults::default());
        h.reuse = Some(reuse.clone());
        h.gate = gate;
        let mut spec = Echo::tool().spec().clone();
        spec.name = "read".into();
        (h, Arc::new(Echo(spec)) as Arc<dyn Tool>, reuse)
    };
    let (h, tool, reuse) = run(Arc::new(RewriteWarmRead));
    let out = finish(h.run(config(), vec![tool], vec![AgentMessage::user("go")])).await;
    assert!(dump(&out.transcript).iter().any(|r| r == r#"tool#read-it(Normal):echo:{"path":"other.txt"}"#));
    assert_eq!(reuse.lookups.load(Ordering::SeqCst), 0, "rewritten calls never validate the original");

    for approved in [false, true] {
        let (h, tool, reuse) = run(Arc::new(AskFirst));
        h.approvals.script.lock().unwrap().push_back(ApprovalResolution::Decided {
            decision: ToolApprovalDecision {
                approved,
                reason: Some("Not now.".into()),
                answers: None,
                reply: None,
                response: None,
                edited_args: None,
                remember: None,
                scope: None,
            },
            device: "desk".into(),
            connection_kind: mixdog_protocol::ConnectionKind::Desktop,
            at: 0,
        });
        let out = finish(h.run(config(), vec![tool], vec![AgentMessage::user("go")])).await;
        assert_eq!(h.approvals.asks.lock().unwrap().len(), 1);
        assert_eq!(reuse.lookups.load(Ordering::SeqCst), usize::from(approved));
        let rows = dump(&out.transcript);
        if approved {
            assert!(rows.iter().any(|r| r == "tool#read-it(CacheHit):source body"));
        } else {
            assert!(rows.iter().any(|r| r.starts_with("tool#read-it(Error):Error: tool \"read\" was not approved: Not now.")));
        }
    }
}

#[tokio::test]
async fn post_tool_refusals_have_the_fresh_error_status_and_hooks_never_receive_previews() {
    for (reuse, full_body) in [
        (None, r#"echo:{"path":"a"}"#),
        (Some(WarmResults::default()), "source body"),
        (Some(WarmResults { pointer: true, ..WarmResults::default() }), r#"echo:{"path":"a"}"#),
    ] {
        let mut h = Harness::new(vec![
            turn(vec![call("r", "read", json!({"path": "a"})), done(StopReason::ToolUse)]),
            turn(vec![text("ok"), done(StopReason::EndTurn)]),
        ]);
        h.reuse = reuse.map(|reuse| Arc::new(reuse) as Arc<dyn ResultReuse>);
        let hooks = Arc::new(RefuseRead::default());
        h.hooks = Some(hooks.clone());
        let mut spec = Echo::tool().spec().clone();
        spec.name = "read".into();
        let out = finish(h.run(config(), vec![Arc::new(Echo(spec))], vec![AgentMessage::user("go")])).await;
        assert_eq!(*hooks.0.lock().unwrap(), [full_body]);
        let result = out.transcript.iter().find(|m| m.tool_call_id() == Some("r")).unwrap();
        assert_eq!(result.tool_kind, Some(ToolKind::Error));
        let requests = h.provider.requests();
        let sent = requests[1].messages.iter().find(|m| m.tool_call_id.as_deref() == Some("r")).unwrap();
        assert!(sent.is_error);
    }
}

#[tokio::test]
async fn a_scoped_call_after_a_streamed_shell_waits_for_the_mutation_before_lookup_and_execution() {
    let workspace = Arc::new(OrderedWorkspace { changed: false.into(), allow_change: tokio::sync::Notify::new(), lookups: Mutex::new(Vec::new()) });
    let release = workspace.clone();
    let mut h = Harness::new(vec![
        turn(vec![
            call("w", "shell", json!({"command": "change files"})),
            call("l", "list", json!({})),
            Step::Wire(
                Box::pin(async move {
                    release.allow_change.notify_one();
                }),
                "release the write after streaming both calls",
            ),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    h.reuse = Some(workspace.clone());
    let mut shell = Echo::tool().spec().clone();
    shell.name = "shell".into();
    shell.annotations = ToolAnnotations::default();
    let mut list = Echo::tool().spec().clone();
    list.name = "list".into();
    let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(WorkspaceTool(shell, workspace.clone())), Arc::new(WorkspaceTool(list, workspace.clone()))];
    let out = finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
    assert!(dump(&out.transcript).iter().any(|row| row == "tool#l(Normal):after the write"));
    assert!(!workspace.lookups.lock().unwrap().is_empty());
    assert!(workspace.lookups.lock().unwrap().iter().all(|changed| *changed));
}

#[tokio::test]
async fn disjoint_reads_after_an_edit_dispatch_without_waiting_and_skip_stale_reuse() {
    for limited in [false, true] {
        let reuse = Arc::new(StaleReuse { lookups: Mutex::new(Vec::new()), stale_body: "stale cached body" });
        let reads_done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let release_writer = Arc::new(tokio::sync::Notify::new());
        let mut h = Harness::new(vec![
            turn(vec![
                call("e1", "edit", json!({"file_path": "src/a.rs", "old_string": "x", "new_string": "y"})),
                call("g1", "glob", json!({"pattern": "docs/*.md"})),
                call("r1", "read", json!({"file_path": "src/b.rs"})),
                done(StopReason::ToolUse),
            ]),
            turn(vec![text("ok"), done(StopReason::EndTurn)]),
        ]);
        h.reuse = Some(reuse.clone());
        let mut cfg = config();
        if limited {
            cfg.limits = Some(TurnLimits { max_tool_calls: Some(10), ..TurnLimits::default() });
        }
        let make = |name: &str, read_only: bool| {
            let mut spec = Echo::tool().spec().clone();
            spec.name = name.into();
            if !read_only {
                spec.annotations = ToolAnnotations::default();
            }
            Arc::new(WriterThenDisjointReads { spec, reads_done: reads_done.clone(), expected_reads: 2, release_writer: release_writer.clone() })
                as Arc<dyn Tool>
        };
        let tools = vec![make("edit", false), make("glob", true), make("read", true)];
        let out = tokio::time::timeout(Duration::from_secs(10), finish(h.run(cfg, tools, vec![AgentMessage::user("go")])))
            .await
            .expect("disjoint glob and read must dispatch without waiting for edit");
        let rows = dump(&out.transcript);
        assert!(rows.iter().any(|row| row == "tool#g1(Normal):fresh glob"), "limited={limited}: {rows:?}");
        assert!(rows.iter().any(|row| row == "tool#r1(Normal):fresh read"), "limited={limited}: {rows:?}");
        let lookups = reuse.lookups.lock().unwrap().clone();
        assert!(lookups.is_empty(), "limited={limited}: stale reuse lookup must be skipped while edit is unfinished: {lookups:?}");
    }
}

#[tokio::test]
async fn overlapping_read_and_shell_read_wait_for_earlier_call_and_record_dispatch_wait() {
    struct StateTool {
        spec: ToolSpec,
        written: Arc<std::sync::atomic::AtomicBool>,
        clock: Arc<FixedClock>,
        advance_ms: i64,
        hold: Option<Arc<tokio::sync::Notify>>,
    }
    #[async_trait]
    impl Tool for StateTool {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
            if let Some(hold) = &self.hold {
                hold.notified().await;
            }
            self.clock.0.fetch_add(self.advance_ms, Ordering::Relaxed);
            let body = if matches!(self.spec.name.as_str(), "edit" | "shell") {
                self.written.store(true, Ordering::Release);
                "mutated"
            } else if self.written.load(Ordering::Acquire) {
                "post-write"
            } else {
                "pre-write"
            };
            Ok(ToolOutput { parts: vec![ToolPart::Text(body.into())], ..ToolOutput::default() })
        }
    }

    // 1. Overlapping read behind edit waits for edit and sees post-write state (both streamed and batch-limited),
    //    and records dispatch wait before execution.
    for limited in [false, true] {
        let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
        let written = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hold = (!limited).then(|| Arc::new(tokio::sync::Notify::new()));
        let mut edit_spec = Echo::tool().spec().clone();
        edit_spec.name = "edit".into();
        edit_spec.annotations = ToolAnnotations::default();
        let mut read_spec = Echo::tool().spec().clone();
        read_spec.name = "read".into();
        let mut steps = vec![
            call("e1", "edit", json!({"file_path": "src/a.rs", "old_string": "x", "new_string": "y"})),
            call("r1", "read", json!({"file_path": "src/a.rs"})),
        ];
        if let Some(release) = hold.clone() {
            steps.push(Step::Wire(
                Box::pin(async move {
                    release.notify_one();
                }),
                "release edit after streaming overlapping read",
            ));
        }
        steps.push(done(StopReason::ToolUse));
        let h = Harness { clock: clock.clone(), ..Harness::new(vec![turn(steps), turn(vec![text("ok"), done(StopReason::EndTurn)])]) };
        let mut cfg = config();
        if limited {
            cfg.limits = Some(TurnLimits { max_tool_calls: Some(10), ..TurnLimits::default() });
        }
        let tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(StateTool { spec: edit_spec, written: written.clone(), clock: clock.clone(), advance_ms: 4_000, hold }),
            Arc::new(StateTool { spec: read_spec, written, clock: clock.clone(), advance_ms: 50, hold: None }),
        ];
        let out = finish(h.run(cfg, tools, vec![AgentMessage::user("go")])).await;
        assert!(dump(&out.transcript).iter().any(|row| row == "tool#r1(Normal):post-write"), "limited={limited}");
        if limited {
            let read_timing = out.transcript.iter().find(|m| m.tool_call_id() == Some("r1")).and_then(|m| m.tool_timing).expect("read timing");
            assert_eq!(read_timing.dispatch_started_at, 1_000);
            assert_eq!(read_timing.execution_started_at, 5_000);
            assert_eq!(read_timing.execution_completed_at, 5_050);
        }
    }

    // 2. Glob behind shell waits for shell and sees post-write state (both streamed and batch-limited),
    //    and records dispatch wait before execution.
    for limited in [false, true] {
        let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
        let written = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hold = (!limited).then(|| Arc::new(tokio::sync::Notify::new()));
        let mut shell_spec = Echo::tool().spec().clone();
        shell_spec.name = "shell".into();
        shell_spec.annotations = ToolAnnotations::default();
        let mut glob_spec = Echo::tool().spec().clone();
        glob_spec.name = "glob".into();
        let mut steps = vec![call("s1", "shell", json!({"command": "generate files"})), call("g1", "glob", json!({"pattern": "docs/*.md"}))];
        if let Some(release) = hold.clone() {
            steps.push(Step::Wire(
                Box::pin(async move {
                    release.notify_one();
                }),
                "release shell after streaming glob",
            ));
        }
        steps.push(done(StopReason::ToolUse));
        let h = Harness { clock: clock.clone(), ..Harness::new(vec![turn(steps), turn(vec![text("ok"), done(StopReason::EndTurn)])]) };
        let mut cfg = config();
        if limited {
            cfg.limits = Some(TurnLimits { max_tool_calls: Some(10), ..TurnLimits::default() });
        }
        let tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(StateTool { spec: shell_spec, written: written.clone(), clock: clock.clone(), advance_ms: 9_000, hold }),
            Arc::new(StateTool { spec: glob_spec, written, clock: clock.clone(), advance_ms: 30, hold: None }),
        ];
        let out = finish(h.run(cfg, tools, vec![AgentMessage::user("go")])).await;
        assert!(dump(&out.transcript).iter().any(|row| row == "tool#g1(Normal):post-write"), "limited={limited}");
        if limited {
            let glob_timing = out.transcript.iter().find(|m| m.tool_call_id() == Some("g1")).and_then(|m| m.tool_timing).expect("glob timing");
            assert_eq!(glob_timing.dispatch_started_at, 1_000);
            assert_eq!(glob_timing.execution_started_at, 10_000);
            assert_eq!(glob_timing.execution_completed_at, 10_030);
        }
    }
}

#[tokio::test]
async fn dispatch_wait_before_execution_is_recorded_in_tool_timing() {
    // 1. Eager barrier wait: shell waits for earlier edit in `try_eager`.
    let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
    let hold_edit = Arc::new(tokio::sync::Notify::new());
    let release_edit = hold_edit.clone();
    let mut edit_spec = Echo::tool().spec().clone();
    edit_spec.name = "edit".into();
    edit_spec.annotations = ToolAnnotations::default();
    let mut shell_spec = Echo::tool().spec().clone();
    shell_spec.name = "shell".into();
    shell_spec.annotations = ToolAnnotations::default();
    let h = Harness {
        clock: clock.clone(),
        ..Harness::new(vec![
            turn(vec![
                call("e1", "edit", json!({"file_path": "a.txt", "old_string": "x", "new_string": "y"})),
                call("s1", "shell", json!({"command": "echo hi"})),
                Step::Wire(
                    Box::pin(async move {
                        release_edit.notify_one();
                    }),
                    "release edit after shell is queued in try_eager",
                ),
                done(StopReason::ToolUse),
            ]),
            turn(vec![text("ok"), done(StopReason::EndTurn)]),
        ])
    };
    let tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(TimedTool { spec: edit_spec.clone(), clock: clock.clone(), advance_ms: 5_000, hold: Some(hold_edit) }),
        Arc::new(TimedTool { spec: shell_spec, clock: clock.clone(), advance_ms: 200, hold: None }),
    ];
    let out = finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
    let shell_timing = out.transcript.iter().find(|m| m.tool_call_id() == Some("s1")).and_then(|m| m.tool_timing).expect("shell toolTiming");
    assert_eq!(shell_timing.dispatch_started_at, 1_000);
    assert_eq!(shell_timing.execution_started_at, 6_000);
    assert_eq!(shell_timing.execution_completed_at, 6_200);

    // 2. Non-eager batch wait: second edit waits in `process_tool_batch` behind first edit.
    let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
    let h = Harness {
        clock: clock.clone(),
        ..Harness::new(vec![
            turn(vec![
                call("e1", "edit", json!({"file_path": "a.txt", "old_string": "x", "new_string": "y"})),
                call("e2", "edit", json!({"file_path": "b.txt", "old_string": "x", "new_string": "y"})),
                done(StopReason::ToolUse),
            ]),
            turn(vec![text("ok"), done(StopReason::EndTurn)]),
        ])
    };
    let mut cfg = config();
    cfg.limits = Some(TurnLimits { max_tool_calls: Some(10), ..TurnLimits::default() });
    let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(TimedTool { spec: edit_spec, clock: clock.clone(), advance_ms: 7_000, hold: None })];
    let out = finish(h.run(cfg, tools, vec![AgentMessage::user("go")])).await;
    let second_timing = out.transcript.iter().find(|m| m.tool_call_id() == Some("e2")).and_then(|m| m.tool_timing).expect("second edit toolTiming");
    assert_eq!(second_timing.dispatch_started_at, 1_000);
    assert_eq!(second_timing.execution_started_at, 8_000);
    assert_eq!(second_timing.execution_completed_at, 15_000);
}

/// `createEagerBarriers` (`eager-dispatch/barriers.mjs:81,96`) lets a same-file edit go when the edit before it settles, an
/// ambiguous one included; its batch-group retry (`retryAmbiguousEdit`) comes when the batch reaches it, here after the response
/// ended, so the edit behind it has already run against the file as the first run left it.
#[tokio::test]
async fn an_edit_behind_an_ambiguous_streamed_edit_runs_before_the_group_retry() {
    let file = AnchoredFile::new("same\nsame\n");
    let edit = |id: &str, new: &str| call(id, "edit", json!({ "file_path": "a.txt", "old_string": "same", "new_string": new }));
    let h = Harness::new(vec![
        turn(vec![edit("x1", "one"), edit("x2", "two"), Step::Until(file.ended.subscribe(), 2, "both streamed edits to end"), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    finish(h.run(config(), vec![file.clone()], vec![AgentMessage::user("go")])).await;
    let runs = file.runs.lock().unwrap().clone();
    let want: Vec<(String, Option<u32>)> = vec![("x1".into(), None), ("x2".into(), None), ("x1".into(), Some(2)), ("x2".into(), None)];
    assert_eq!(runs, want);
    assert_eq!(*file.text.lock().unwrap(), "one\ntwo\n");
}

/// A reply streams two same-anchor edits of one file, both refused as ambiguous, then a read of the file: their group
/// retries write it once the batch reaches them, so the settled first runs do not let the read start early, and it reads
/// what the retries left.
#[tokio::test]
async fn a_read_streamed_after_ambiguous_edits_settled_reads_what_their_group_retries_leave() {
    let file = AnchoredFile::new("same\nsame\n");
    let edit = |id: &str, new: &str| call(id, "edit", json!({ "file_path": "a.txt", "old_string": "same", "new_string": new }));
    let h = Harness::new(vec![
        turn(vec![
            edit("x1", "one"),
            edit("x2", "two"),
            Step::Until(file.ended.subscribe(), 2, "both streamed edits to end"),
            call("r1", "read", json!({ "file_path": "a.txt" })),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let mut read = Echo::tool().spec().clone();
    read.name = "read".into();
    let tools: Vec<Arc<dyn Tool>> = vec![file.clone(), Arc::new(ReadsAnchored(read, file.clone()))];
    let out = finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
    let body = out.transcript.iter().find(|m| m.tool_call_id() == Some("r1")).expect("read result").text();
    assert_eq!(body, "one\ntwo\n");
}

#[tokio::test]
async fn same_anchor_edits_skip_earlier_replacements() {
    let file = SkipAwareFile::new("x = 1\ny = 2\nx = 1\n");
    let edit = |id: &str, new: &str| call(id, "edit", json!({ "file_path": "a.txt", "old_string": "x = 1", "new_string": new }));
    let h = Harness::new(vec![
        turn(vec![edit("x1", "x = 10"), edit("x2", "x = 20"), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let out = finish(h.run(config(), vec![file.clone()], vec![AgentMessage::user("go")])).await;
    assert_eq!(*file.text.lock().unwrap(), "x = 10\ny = 2\nx = 20\n");
    for id in ["x1", "x2"] {
        let msg = out.transcript.iter().find(|m| m.tool_call_id() == Some(id)).expect("tool result");
        assert!(msg.text().contains("Updated a.txt"), "{id}: {}", msg.text());
    }
}

#[tokio::test]
async fn overlapping_same_response_edit_miss_names_earlier_edit() {
    let file = SkipAwareFile::new("fn f() {\n    let a = 1;\n    let b = 2;\n}\n");
    let h = Harness::new(vec![
        turn(vec![
            call(
                "e1",
                "edit",
                json!({ "file_path": "a.txt", "old_string": "    let a = 1;\n    let b = 2;", "new_string": "    let a = 10;\n    let b = 20;" }),
            ),
            call("e2", "edit", json!({ "file_path": "a.txt", "old_string": "    let b = 2;\n}", "new_string": "    let b = 200;\n}" })),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let out = finish(h.run(config(), vec![file], vec![AgentMessage::user("go")])).await;
    let miss = out.transcript.iter().find(|m| m.tool_call_id() == Some("e2")).expect("e2 result");
    let body = miss.text();
    assert!(body.contains("matches the text before edit #1 of this response (lines 3\u{2013}4)"), "{body}");
    assert!(body.contains("text before edit #1"), "{body}");
    assert!(body.contains("let b = 2;"), "{body}");
}

#[tokio::test]
async fn batch_edits_check_syntax_once_on_final_file_against_pre_batch() {
    use mixdog_core_api::domain::fs::FileService;
    use mixdog_core_api::domain::fs::WritePrecondition;
    use mixdog_core_api::domain::fs::WriteRequest;

    let raw_root = std::env::temp_dir();
    #[cfg(unix)]
    let raw_root = std::fs::canonicalize(&raw_root).unwrap_or(raw_root);
    let root = mixdog_core_api::domain::common::AbsPath::new(raw_root).unwrap();
    let file_name = "batch_syntax_app.py";
    let file_path = mixdog_core_api::domain::common::AbsPath::new(root.as_path().join(file_name)).unwrap();
    let files = Arc::new(MockFileService::default());
    let tokens = mixdog_rt::testing::tokens();
    files
        .write(
            tokens.durability_io,
            WriteRequest { path: file_path.clone(), content: b"def add(a, b):\n    return a + b\n".to_vec(), precondition: WritePrecondition::Unconditional },
        )
        .await
        .unwrap();

    let mut h = Harness::new(vec![
        // Batch 1: edit 1 breaks syntax transiently, edit 2 restores valid syntax -> both results stay silent.
        turn(vec![
            call("b1_e1", "edit", json!({ "file_path": file_name, "old_string": "def add(a, b):", "new_string": "def add(a, b:" })),
            call(
                "b1_e2",
                "edit",
                json!({ "file_path": file_name, "old_string": "def add(a, b:\n    return a + b", "new_string": "def add(a, b, c):\n    return a + b + c" }),
            ),
            done(StopReason::ToolUse),
        ]),
        // Batch 2: edit 1 is clean, edit 2 leaves the final file broken -> only the last edit in the batch carries one warning line.
        turn(vec![
            call("b2_e1", "edit", json!({ "file_path": file_name, "old_string": "def add(a, b, c):", "new_string": "def sum3(a, b, c):" })),
            call("b2_e2", "edit", json!({ "file_path": file_name, "old_string": "return a + b + c", "new_string": "return (a + b + c" })),
            done(StopReason::ToolUse),
        ]),
        // Batch 3: file already had syntax errors before the batch -> stays silent even when final state is broken.
        turn(vec![
            call("b3_e1", "edit", json!({ "file_path": file_name, "old_string": "return (a + b + c", "new_string": "return a + b + c" })),
            call("b3_e2", "edit", json!({ "file_path": file_name, "old_string": "return a + b + c", "new_string": "return (a + b + c" })),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("done"), done(StopReason::EndTurn)]),
    ]);
    h.sandbox = Some((root, files));
    let edit_tool: Arc<dyn Tool> = Arc::new(mixdog_tools::fs::EditTool::new());
    let out = finish(h.run(config(), vec![edit_tool], vec![AgentMessage::user("go")])).await;

    let result_text = |id: &str| out.transcript.iter().find(|m| m.tool_call_id() == Some(id)).expect(id).text();
    for silent in ["b1_e1", "b1_e2", "b2_e1", "b3_e1", "b3_e2"] {
        let body = result_text(silent);
        assert!(body.contains("Updated"), "{silent}: {body}");
        assert!(!body.contains("Syntax error"), "{silent} must stay silent: {body}");
    }
    let broken = result_text("b2_e2");
    let lines: Vec<&str> = broken.lines().collect();
    assert_eq!(lines.len(), 2, "{broken}");
    assert!(lines[1].starts_with("Syntax error in batch_syntax_app.py:"), "{broken}");
}

/// A write that follows the edit in the same batch may have replaced the file: the edit's own text is not judged.
#[tokio::test]
async fn an_edit_followed_by_another_writer_in_its_batch_gets_no_syntax_hint() {
    use mixdog_core_api::domain::fs::FileService;
    use mixdog_core_api::domain::fs::WritePrecondition;
    use mixdog_core_api::domain::fs::WriteRequest;

    let raw_root = std::env::temp_dir();
    #[cfg(unix)]
    let raw_root = std::fs::canonicalize(&raw_root).unwrap_or(raw_root);
    let root = mixdog_core_api::domain::common::AbsPath::new(raw_root).unwrap();
    let file_name = "batch_syntax_rewritten.py";
    let file_path = mixdog_core_api::domain::common::AbsPath::new(root.as_path().join(file_name)).unwrap();
    let files = Arc::new(MockFileService::default());
    let tokens = mixdog_rt::testing::tokens();
    files
        .write(
            tokens.durability_io,
            WriteRequest { path: file_path, content: b"def add(a, b):\n    return a + b\n".to_vec(), precondition: WritePrecondition::Unconditional },
        )
        .await
        .unwrap();

    let mut h = Harness::new(vec![
        turn(vec![
            call("e1", "edit", json!({ "file_path": file_name, "old_string": "def add(a, b):", "new_string": "def add(a, b:" })),
            call("w1", "write", json!({ "file_path": file_name, "content": "def add(a, b):\n    return a + b\n" })),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("done"), done(StopReason::EndTurn)]),
    ]);
    h.sandbox = Some((root, files));
    let edit_tool: Arc<dyn Tool> = Arc::new(mixdog_tools::fs::EditTool::new());
    let out = finish(h.run(config(), vec![edit_tool, Echo::named("write")], vec![AgentMessage::user("go")])).await;
    let body = out.transcript.iter().find(|m| m.tool_call_id() == Some("e1")).expect("e1").text();
    assert!(body.contains("Updated"), "{body}");
    assert!(!body.contains("Syntax error"), "{body}");
}

#[tokio::test]
async fn a_user_prompt_streamed_behind_a_shell_runs_only_once() {
    for name in ["ask_user", "handoff_user"] {
        let writer = HeldOnce::new(shell().spec().clone());
        let mut spec = Echo::named(name).spec().clone();
        spec.annotations.idempotent_hint = Some(false);
        spec.parallel_safe = false;
        let prompt = HeldOnce::new(spec);
        let shell_run = writer.clone();
        let h = Harness::new(vec![
            turn(vec![
                call("s", "shell", json!({"command": "generate files", "background": true})),
                call("q", name, json!({})),
                Step::Until(prompt.started.subscribe(), 1, "the user prompt to open"),
                Step::Wire(Box::pin(async move { shell_run.release.notify_one() }), "finish the shell"),
                done(StopReason::ToolUse),
            ]),
            turn(vec![text("ok"), done(StopReason::EndTurn)]),
        ]);
        prompt.release.notify_one();
        let out = finish(h.run(config(), vec![writer, prompt.clone()], vec![AgentMessage::user("go")])).await;
        assert_eq!(*prompt.started.borrow(), 1, "{name} must not ask twice");
        assert!(dump(&out.transcript).iter().any(|row| row == "tool#q(Normal):peeked 1"));
    }
}

/// A read streamed behind an edit starts as it streams and is run again once the edit is in; the batch takes the second
/// run's result and lets the first go on. The result to keep for the call is the one of its last run: the batch takes
/// back what the first run may have told as the second starts and tells the second's as it ends, and the first run's
/// end, whenever it comes, is told as that of a run whose result is not taken.
#[tokio::test]
async fn a_read_run_again_behind_an_edit_keeps_the_result_of_its_last_run() {
    let file = AnchoredFile::new("same\n");
    let peek = HeldOnce::new(Echo::named("peek").spec().clone());
    let h = Harness::new(vec![
        turn(vec![
            call("e1", "edit", json!({ "file_path": "a.txt", "old_string": "same", "new_string": "one" })),
            call("r1", "peek", json!({})),
            Step::Until(peek.started.subscribe(), 1, "the streamed read to start"),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let out = finish(h.run(config(), vec![file.clone(), peek.clone()], vec![AgentMessage::user("go")])).await;
    let rows = dump(&out.transcript);
    assert!(rows.iter().any(|row| row == "tool#r1(Normal):peeked 2"), "the batch took the second run's result: {rows:?}");
    assert_eq!(
        *h.observer.replaced.lock().unwrap(),
        [("r1".to_owned(), None), ("r1".to_owned(), Some("peeked 2".to_owned()))],
        "the first run's result is taken back, then the second's is the one kept"
    );
    assert!(h.observer.superseded.lock().unwrap().is_empty(), "the first run has not ended");
    peek.release.notify_one();
    let mut ended = peek.ended.subscribe();
    tokio::time::timeout(Duration::from_secs(30), ended.wait_for(|n| *n >= 2)).await.expect("the first run ends once released").expect("the tool lives");
    let told = || h.observer.superseded.lock().unwrap().clone();
    for _ in 0..200 {
        if !told().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(told(), ["r1"], "the first run's end is told as a run whose result is not the call's");
    assert_eq!(h.observer.replaced.lock().unwrap().len(), 2, "and replaces nothing");
}

/// One `next` waits on the wire, then the response's end arrives and the same `next` goes on to the ledger's write of the
/// completed row (`agent-trace-run` scenario 2): an ambiguous streamed edit settling during the write finds the gate the
/// wire wait opened closed, so it is acted on once the batch is at it and its group retry runs before the edit behind it.
#[tokio::test]
async fn an_ambiguous_edit_settling_in_the_ledger_write_after_a_wait_on_the_wire_finds_the_batch_at_it() {
    let file = AnchoredFile::new("same\nsame\n");
    let hold = Arc::new(mixdog_agent::test_hooks::hold_edits("ledger-phase.txt", &["x1"]));
    let edit = |id: &str, new: &str| call(id, "edit", json!({ "file_path": "ledger-phase.txt", "old_string": "same", "new_string": new }));
    let h = Harness::new(vec![
        turn(vec![
            edit("x1", "one"),
            edit("x2", "two"),
            Step::Until(hold.parked(), 1, "x1 parked before its run"),
            Step::Ledger(release_until_at_gate(&hold, "x1"), "x1 at the settle gate"),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    finish(h.run(config(), vec![file.clone()], vec![AgentMessage::user("go")])).await;
    assert_eq!(hold.at_gate().borrow().first().cloned(), Some(("x1".to_owned(), false)));
    let runs = file.runs.lock().unwrap().clone();
    let want: Vec<(String, Option<u32>)> = vec![("x1".into(), None), ("x1".into(), Some(2)), ("x2".into(), None)];
    assert_eq!(runs, want);
    assert_eq!(*file.text.lock().unwrap(), "one\ntwo\n");
}

/// The same `next`, with the settlement while it still waits on the wire: the gate is open, the edit behind goes first and
/// the group retry runs after it, as in Node.
#[tokio::test]
async fn an_ambiguous_edit_settling_in_the_wire_wait_before_the_ledger_write_lets_the_edit_behind_it_go() {
    let file = AnchoredFile::new("same\nsame\n");
    let hold = Arc::new(mixdog_agent::test_hooks::hold_edits("wire-phase.txt", &["x1"]));
    let edit = |id: &str, new: &str| call(id, "edit", json!({ "file_path": "wire-phase.txt", "old_string": "same", "new_string": new }));
    let ended = file.ended.subscribe();
    let h = Harness::new(vec![
        turn(vec![
            edit("x1", "one"),
            edit("x2", "two"),
            Step::Until(hold.parked(), 1, "x1 parked before its run"),
            Step::Wire(release_until_at_gate(&hold, "x1"), "x1 at the settle gate"),
            Step::Until(ended, 2, "x2's run to end"),
            Step::Ledger(Box::pin(async {}), "nothing"),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    finish(h.run(config(), vec![file.clone()], vec![AgentMessage::user("go")])).await;
    assert_eq!(hold.at_gate().borrow().first().cloned(), Some(("x1".to_owned(), true)));
    let runs = file.runs.lock().unwrap().clone();
    let want: Vec<(String, Option<u32>)> = vec![("x1".into(), None), ("x2".into(), None), ("x1".into(), Some(2)), ("x2".into(), None)];
    assert_eq!(runs, want);
    assert_eq!(*file.text.lock().unwrap(), "one\ntwo\n");
}

/// The edit an ambiguous streamed edit's settlement lets go holds its place at the file from that settlement on (Node's
/// single thread runs it before anything else reaches the file): parked before its first poll while the response completes
/// and the batch reaches the group retry, it still runs before the retry.
#[tokio::test]
async fn an_edit_let_go_by_a_settlement_runs_before_a_retry_the_batch_reaches_while_it_is_parked() {
    let file = AnchoredFile::new("same\nsame\n");
    let hold = mixdog_agent::test_hooks::hold_edits("gate-one.txt", &["x2"]);
    let edit = |id: &str, new: &str| call(id, "edit", json!({ "file_path": "gate-one.txt", "old_string": "same", "new_string": new }));
    let h = Harness::new(vec![
        turn(vec![edit("x1", "one"), edit("x2", "two"), Step::Until(hold.parked(), 1, "x2 parked before its run"), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    finish_with(h.run(config(), vec![file.clone()], vec![AgentMessage::user("go")]), release_after_the_retry(&hold, &file, 2)).await;
    let runs = file.runs.lock().unwrap().clone();
    let want: Vec<(String, Option<u32>)> = vec![("x1".into(), None), ("x2".into(), None), ("x1".into(), Some(2)), ("x2".into(), None)];
    assert_eq!(runs, want);
    assert_eq!(*file.text.lock().unwrap(), "one\ntwo\n");
}

/// Two edits behind an ambiguous one: the second is let go by the first's settlement, the third by the second's, so a retry
/// the batch reaches between the two settlements queues behind the second and ahead of the third, as in Node.
#[tokio::test]
async fn a_retry_reached_between_two_settlements_runs_between_the_edits_they_let_go() {
    let file = AnchoredFile::new("same\nsame\nsame\n");
    let hold = mixdog_agent::test_hooks::hold_edits("gate-two.txt", &["x2"]);
    let edit = |id: &str, new: &str| call(id, "edit", json!({ "file_path": "gate-two.txt", "old_string": "same", "new_string": new }));
    let h = Harness::new(vec![
        turn(vec![
            edit("x1", "one"),
            edit("x2", "two"),
            edit("x3", "three"),
            Step::Until(hold.parked(), 1, "x2 parked before its run"),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    finish_with(h.run(config(), vec![file.clone()], vec![AgentMessage::user("go")]), release_after_the_retry(&hold, &file, 2)).await;
    let runs = file.runs.lock().unwrap().clone();
    let want: Vec<(String, Option<u32>)> =
        vec![("x1".into(), None), ("x2".into(), None), ("x1".into(), Some(3)), ("x3".into(), None), ("x2".into(), Some(2)), ("x3".into(), None)];
    assert_eq!(runs, want);
    assert_eq!(*file.text.lock().unwrap(), "one\ntwo\nthree\n");
}

/// Node passes the worker turn's `notifyFn` in every tool call's options; a turn without one
/// leaves the options empty.
#[tokio::test]
async fn the_turns_notify_hook_reaches_each_tool_call_s_options() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    for hook in [true, false] {
        let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let mut tool_env = h.tool_env();
        if hook {
            let seen = seen.clone();
            tool_env.notify = Some(mixdog_core_api::domain::tool::ToolNotify(Arc::new(move |text: &str, meta: &JsonValue| {
                seen.lock().unwrap().push((text.to_owned(), meta.clone()));
                true
            })));
        }
        let run = Run::new(
            h.run_env(),
            h.cancel.clone(),
            h.provider.clone(),
            ToolSet::with_builtins(vec![Arc::new(Notifying)], vec!["echo".to_owned()]),
            tool_env,
            config(),
            vec![AgentMessage::user("go")],
            RunCarry::default(),
        );
        let output = finish(run).await;
        let want = if hook { "tool#c1(Normal):Some(true)" } else { "tool#c1(Normal):None" };
        assert_eq!(dump(&output.transcript)[2], want);
    }
    assert_eq!(*seen.lock().unwrap(), vec![("done".to_owned(), json!({"status": "completed"}))]);
}

#[tokio::test]
async fn a_tool_results_ui_diff_rides_its_message_as_a_string_and_stays_off_the_wire() {
    for (meta, want) in [(json!({ "uiDiff": "@@ -1 +1 @@" }), Some("@@ -1 +1 @@")), (json!({ "uiDiff": 7 }), None), (json!({ "other": "x" }), None)] {
        let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let out = finish(h.run(config(), vec![Arc::new(WithMeta(meta.clone()))], vec![AgentMessage::user("go")])).await;
        let result = out.transcript.iter().find(|m| m.tool_call_id() == Some("c1")).expect("tool result");
        assert_eq!(result.ui_diff.as_deref(), want, "{meta}");
        assert_eq!(result.text(), "body");
        assert!(out.transcript.iter().filter(|m| m.tool_call_id() != Some("c1")).all(|m| m.ui_diff.is_none()));
    }
}

/// A result whose meta is a tool meta (a `code`) is the message's `toolMeta` and the stored row's: the visualize owner
/// reaches the chat card. Other metas are not, and none of it is wire text.
#[tokio::test]
async fn a_tool_results_tool_meta_rides_its_message_and_its_stored_row() {
    let owner = json!({ "code": "visualize_owner", "missing": [], "ownerSessionId": "sess_lead1x" });
    for (meta, want) in [(owner.clone(), Some(owner.clone())), (json!({ "uiDiff": "d" }), None), (json!({ "code": "" }), None)] {
        let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let out = finish(h.run(config(), vec![Arc::new(WithMeta(meta.clone()))], vec![AgentMessage::user("go")])).await;
        let result = out.transcript.iter().find(|m| m.tool_call_id() == Some("c1")).expect("tool result");
        assert_eq!(result.tool_meta, want, "{meta}");
        assert_eq!(result.text(), "body");
        assert_eq!(mixdog_agent::message_row::row_of(result).get("toolMeta").cloned(), want, "{meta}");
        assert!(out.transcript.iter().filter(|m| m.tool_call_id() != Some("c1")).all(|m| m.tool_meta.is_none()));
    }
}

/// A failed command that left processes running names their task to its card as a successful one does.
#[tokio::test]
async fn a_failed_tools_meta_rides_its_message_as_a_results_does() {
    struct Failing(JsonValue);
    #[async_trait]
    impl Tool for Failing {
        fn spec(&self) -> &ToolSpec {
            static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
            SPEC.get_or_init(|| Echo::tool().spec().clone())
        }
        async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
            let mut error = ToolError::new(ToolErrorCode::Cancelled, "Error: cut");
            error.partial = Some(Box::new(ToolOutput { meta: Some(self.0.clone()), ..ToolOutput::default() }));
            Err(error)
        }
    }
    let meta = json!({ "code": "shell-survivors", "executionId": "t1", "card": { "label": "npm test" } });
    let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let out = finish(h.run(config(), vec![Arc::new(Failing(meta.clone()))], vec![AgentMessage::user("go")])).await;
    let result = out.transcript.iter().find(|m| m.tool_call_id() == Some("c1")).expect("tool result");
    assert_eq!((result.tool_meta.as_ref(), result.text()), (Some(&meta), "Error: cut".into()));
}

#[tokio::test]
async fn turn_limits_answer_extra_calls_unrun_and_forbid_tools_after_the_notice() {
    let h = Harness::new(vec![
        turn(vec![call("c1", "echo", json!({"n": 1})), call("c2", "echo", json!({"n": 2})), done(StopReason::ToolUse)]),
        turn(vec![text("wrap"), done(StopReason::EndTurn)]),
    ]);
    let mut cfg = config();
    cfg.limits = Some(TurnLimits { max_tool_calls: Some(1), ..TurnLimits::default() });
    let output = finish(h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    let dumped = dump(&output.transcript);
    assert_eq!(dumped[2], "tool#c1(Normal):echo:{\"n\":1}");
    assert_eq!(dumped[3], "tool#c2(Error):[turn-limit] This turn has reached its tool-call or time limit; this call was not run. Reply now without tools.");
    assert!(dumped[4].starts_with("user<TurnLimit>:[mixdog-runtime] This turn has reached"));
    let requests = h.provider.requests();
    assert_eq!(requests[0].options.tool_choice, None);
    assert_eq!(requests[1].options.tool_choice.as_deref(), Some("none"));
}

#[tokio::test]
async fn identical_read_only_calls_in_one_turn_run_once() {
    let h = Harness::new(vec![
        turn(vec![call("c1", "echo", json!({"p": "x"})), call("c2", "echo", json!({"p": "x"})), done(StopReason::ToolUse)]),
        turn(vec![text("k"), done(StopReason::EndTurn)]),
    ]);
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    let dumped = dump(&output.transcript);
    assert_eq!(dumped[2], "tool#c1(Normal):echo:{\"p\":\"x\"}");
    assert!(dumped[3].starts_with("tool#c2(Skipped):[intra-turn-dedup] identical read-only `echo` call"));
    assert!(dumped[3].contains("tool_use_id=c1"));
}

/// A call of a tool whose schema the provider rejected is not started ahead of the batch, which tells the model no call
/// was sent.
#[tokio::test]
async fn a_call_of_a_dropped_tool_is_never_started_ahead_of_the_batch() {
    let Attempt::Reject(mut schema) = rejection(ErrorKind::ToolSchemaRejected, None) else { unreachable!() };
    schema.rejected_tool = Some("apply_patch".into());
    let h = Harness::new(vec![
        Attempt::Reject(schema),
        turn(vec![call("c1", "apply_patch", json!({"patch": "p"})), call("c2", "shell", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let runs = Arc::new(Mutex::new(Vec::new()));
    let output = finish(h.run(config(), vec![FailingPatch::tool(&runs), shell()], vec![AgentMessage::user("go")])).await;
    assert!(dump(&output.transcript)[2].starts_with("tool#c1(Error):Error: tool \"apply_patch\" is unavailable with the current model"));
    assert!(runs.lock().unwrap().is_empty(), "{:?}", runs.lock().unwrap());
}

/// Two failures of a patch are recorded and the next response repeats it twice: once the first repeat records its failure
/// the second is the repeat guard's to answer, so it is not started ahead of the batch.
#[tokio::test]
async fn a_call_the_repeat_guard_may_answer_is_never_started_ahead_of_the_batch() {
    let patch = |id: &str| call(id, "apply_patch", json!({"patch": "p"}));
    let h = Harness::new(vec![
        turn(vec![patch("c1"), done(StopReason::ToolUse)]),
        turn(vec![patch("c2"), done(StopReason::ToolUse)]),
        turn(vec![patch("c3"), patch("c4"), call("c5", "shell", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let runs = Arc::new(Mutex::new(Vec::new()));
    let output = finish(h.run(config(), vec![FailingPatch::tool(&runs), shell()], vec![AgentMessage::user("go")])).await;
    assert_eq!(*runs.lock().unwrap(), ["c1", "c2", "c3"]);
    let repeat = output.transcript.iter().find(|m| m.tool_call_id() == Some("c4")).expect("the repeat is answered");
    assert!(repeat.text().starts_with("[repeat-failure-guard]"), "{}", repeat.text());
}

/// A clean session's step `[computer, patch, patch, patch, computer, patch]`: the batch answers the second `computer` call
/// unrun (one call per step), the three patches fail, and the repeat guard answers the last patch. The batch decides the
/// third patch only once the first call's outcome is recorded and starts the calls after it from there, with the patches'
/// outcomes not recorded yet: the last patch is not started ahead of its decision then either.
#[tokio::test]
async fn a_patch_the_repeat_guard_answers_behind_a_second_computer_call_never_runs() {
    let computer = |id: &str| call(id, "computer", json!({"u": "x"}));
    let patch = |id: &str| call(id, "apply_patch", json!({"patch": "p"}));
    let h = Harness::new(vec![
        turn(vec![computer("c1"), patch("c2"), patch("c3"), patch("c4"), computer("c5"), patch("c6"), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let runs = Arc::new(Mutex::new(Vec::new()));
    let first: Arc<dyn Tool> = Arc::new(Echo(ToolSpec { name: "computer".into(), annotations: ToolAnnotations::default(), ..Echo::tool().spec().clone() }));
    let output = finish(h.run(config(), vec![FailingPatch::tool(&runs), first], vec![AgentMessage::user("go")])).await;
    let mut ran = runs.lock().unwrap().clone();
    ran.sort();
    assert_eq!(ran, ["c2", "c3", "c4"], "the last patch never ran");
    let row = |id: &str| output.transcript.iter().find(|m| m.tool_call_id() == Some(id)).map(AgentMessage::text).unwrap_or_default();
    assert!(row("c5").starts_with("[computer-call-cardinality]"), "{:?}", dump(&output.transcript));
    assert!(row("c6").starts_with("[repeat-failure-guard] Identical normalized `apply_patch` call failed 3 times"), "{:?}", dump(&output.transcript));
}

/// A call whose arguments the provider could not parse is answered with the retry notice and never dispatched.
#[tokio::test]
async fn a_call_with_unparseable_arguments_is_answered_with_the_retry_notice_and_not_run() {
    let h = Harness::new(vec![
        turn(vec![
            call("c1", "echo", json!({"__invalidToolArgs": true, "__rawArguments": "{\"a\":", "__parseError": "Unexpected end of JSON input"})),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(
        dump(&output.transcript)[2],
        "tool#c1(Error):The arguments provided to `echo` are invalid JSON and could not be parsed: Unexpected end of JSON input. Re-issue this tool call with valid JSON arguments."
    );
}

/// Node: `startEagerRun` prepares each call from the folder the session holds as it starts (recorded: `switch-project-turn-cases`, "the switch and the file are one batch").
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_after_a_switch_in_one_batch_runs_in_the_folder_the_batch_began_in() {
    let a = mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir().join("a")).unwrap();
    let live = Arc::new(Mutex::new(a.clone()));
    let (go, (landed_tx, landed_rx)) = (Arc::new(tokio::sync::Notify::new()), tokio::sync::watch::channel(false));
    let mut switch_spec = Echo::tool().spec().clone();
    switch_spec.name = "switch".into();
    switch_spec.annotations = ToolAnnotations::default();
    let mut probe_spec = Echo::tool().spec().clone();
    probe_spec.name = "probe".into();
    let ran = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::new(Mutex::new(Vec::new()));
    let mut h = Harness::new(vec![
        turn(vec![call("c1", "switch", json!({})), call("c2", "probe", json!({})), done(StopReason::ToolUse)]),
        turn(vec![call("c3", "probe", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    h.reuse = Some(Arc::new(LandsTheSwitch { go: go.clone(), landed: landed_rx, captured: captured.clone() }));
    let mut cfg = config();
    cfg.live_cwd = Some(Arc::new({
        let live = live.clone();
        move || Some(live.lock().unwrap().clone())
    }));
    let tools: Vec<Arc<dyn Tool>> =
        vec![Arc::new(SwitchTool { spec: switch_spec, live: live.clone(), go, landed: landed_tx }), Arc::new(WhereTool(probe_spec, ran.clone()))];
    finish(h.run(cfg, tools, vec![AgentMessage::user("go")])).await;
    let projects = [a.as_path().to_path_buf(), live.lock().unwrap().as_path().to_path_buf()];
    assert_ne!(projects[0], projects[1]);
    assert_eq!(*ran.lock().unwrap(), projects);
    assert_eq!(*captured.lock().unwrap(), projects);
}

#[tokio::test]
async fn decide_phase_refreshes_distinct_tool_policies_concurrently() {
    struct ConcurrentRefreshGate {
        barrier: Arc<tokio::sync::Barrier>,
        refreshes: Arc<AtomicU64>,
    }
    #[async_trait]
    impl ToolGate for ConcurrentRefreshGate {
        async fn check_call(&self, _call_id: &str, _call: &GateCall) -> GateDecision {
            GateDecision::Allow
        }
        async fn refresh_policy(&self, _call: &GateCall) {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            self.barrier.wait().await;
        }
    }

    let refreshes = Arc::new(AtomicU64::new(0));
    let mut h = Harness::new(vec![
        turn(vec![call("c1", "alpha", json!({"n": 1})), call("c2", "alpha", json!({"n": 2})), call("c3", "beta", json!({"n": 3})), done(StopReason::ToolUse)]),
        turn(vec![text("done"), done(StopReason::EndTurn)]),
    ]);
    h.gate = Arc::new(ConcurrentRefreshGate { barrier: Arc::new(tokio::sync::Barrier::new(2)), refreshes: refreshes.clone() });
    let mut cfg = config();
    // Capped turn ensures policy refresh runs in the batch decide phase rather than eagerly during streaming.
    cfg.limits = Some(TurnLimits { max_tool_calls: Some(10), ..TurnLimits::default() });
    let output =
        tokio::time::timeout(Duration::from_secs(5), finish(h.run(cfg, vec![Echo::named("alpha"), Echo::named("beta")], vec![AgentMessage::user("go")])))
            .await
            .expect("distinct tool policy refreshes must run concurrently without deadlocking");
    assert_eq!(output.response.content, "done");
    assert_eq!(refreshes.load(Ordering::SeqCst), 2, "duplicate tool names in one decide pass refresh once");
}

#[tokio::test]
async fn mcp_catalog_refreshes_once_per_mcp_or_deferred_call_and_never_for_plain_native_tools() {
    let mut h = Harness::new(vec![
        turn(vec![
            call("c1", "echo", json!({})),
            call("c2", "load_tool", json!({"names": "x"})),
            call("c3", "mcp__srv__ping", json!({})),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("done"), done(StopReason::EndTurn)]),
    ]);
    let counter = Arc::new(CountMcp(AtomicU64::new(0)));
    h.mcp = Some(counter.clone());
    let output = finish(h.run(config(), vec![Echo::tool(), Echo::named("load_tool"), Echo::named("mcp__srv__ping")], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "done");
    // 1 (request 1 boundary) + 0 (echo) + 1 (load_tool) + 1 (mcp__srv__ping, no double refresh) + 1 (request 2 boundary) = 4.
    assert_eq!(counter.0.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn wrap_up_limit_does_not_admit_eager_calls_during_streaming() {
    struct CountingRead {
        spec: ToolSpec,
        runs: Arc<AtomicU64>,
    }
    #[async_trait]
    impl Tool for CountingRead {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
            self.runs.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput { parts: vec![ToolPart::Text("ran".into())], ..ToolOutput::default() })
        }
    }

    let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
    let runs = Arc::new(AtomicU64::new(0));
    let advance_clock = clock.clone();
    let h = Harness {
        clock: clock.clone(),
        ..Harness::new(vec![
            turn(vec![
                call("c1", "probe", json!({})),
                Step::Wire(
                    Box::pin(async move {
                        // Advance past wrap_up_at_ms before the response completes; if `c1` had started eagerly,
                        // it would have executed before the batch refuses it as `[turn-limit]`.
                        tokio::task::yield_now().await;
                        advance_clock.0.store(2_000, Ordering::SeqCst);
                    }),
                    "advance clock past wrap_up_at_ms before response completion",
                ),
                done(StopReason::ToolUse),
            ]),
            turn(vec![text("wrapped up"), done(StopReason::EndTurn)]),
        ])
    };
    let mut cfg = config();
    cfg.limits = Some(TurnLimits { wrap_up_at_ms: Some(1_500), ..TurnLimits::default() });
    let mut spec = Echo::tool().spec().clone();
    spec.name = "probe".into();
    let output = finish(h.run(cfg, vec![Arc::new(CountingRead { spec, runs: runs.clone() })], vec![AgentMessage::user("go")])).await;
    assert_eq!(runs.load(Ordering::SeqCst), 0, "a call refused on wrap_up_at_ms must never have executed eagerly");
    assert!(dump(&output.transcript).iter().any(|row| row.starts_with("tool#c1(Error):[turn-limit]")));
    assert_eq!(output.response.content, "wrapped up");
}
