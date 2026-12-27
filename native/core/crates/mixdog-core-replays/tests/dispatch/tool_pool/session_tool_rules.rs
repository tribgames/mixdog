//! The `session` tool's rules over the real tool and the real session port: what `list`, `read`, `compact` and `send` answer for a
//! catalog and transcripts written here, and what they refuse.
//!
//! The rules come from the code: `session_control::read` (items oldest first, an item's
//! `offset` is its distance from the newest, `nextOffset = offset + items` while older rows exist), `session_control::Target`'s argument
//! checks (limit 1..=100 defaulting to 25, `offset >= 0`, `text_offset` only with `offset`, `limit:1` and `item_id`) and
//! `session_output::session_list_output` (ISO time, one-line preview, the untrusted-data note when a preview is shown).

use mixdog_app_protocol::v2::thread::ThreadItemsListResponse;
use mixdog_core::run_host::tool_pool::session_bots::LateBotSources;
use mixdog_core::run_host::tool_pool::session_control::ListedRow;
use mixdog_core::run_host::tool_pool::session_control::ListingPage;
use mixdog_core::run_host::tool_pool::session_control::LiveSources;
use mixdog_core::run_host::tool_pool::session_control::SessionListing;
use mixdog_store::sqlite::lead::activity_of;
use mixdog_store::sqlite::lead::decode_catalog_cursor;
use mixdog_store::sqlite::lead::encode_catalog_cursor;
use mixdog_tools::orch::session::SessionTool;

use super::*;

/// The catalog in the order the store lists it (newest activity first); `archived` ids are flagged as archived.
struct Catalog(Vec<ListedRow>);

#[async_trait]
impl SessionListing for Catalog {
    async fn page(&self, limit: usize, cursor: Option<&str>) -> Result<ListingPage, String> {
        let after = decode_catalog_cursor(cursor).map_err(|error| error.to_string())?;
        let rest: Vec<&ListedRow> = self
            .0
            .iter()
            .filter(|listed| {
                after.as_ref().is_none_or(|after| {
                    let activity = activity_of(&listed.row);
                    let id = listed.row["id"].as_str().expect("id");
                    activity < after.activity || (activity == after.activity && id > after.id.as_str())
                })
            })
            .collect();
        let rows: Vec<ListedRow> = rest.iter().take(limit).map(|listed| (*listed).clone()).collect();
        let next_cursor = (rest.len() > rows.len()).then(|| rows.last().map(|last| encode_catalog_cursor(&last.row))).flatten();
        Ok(ListingPage { rows, next_cursor })
    }

    async fn row(&self, id: &str) -> Result<Option<ListedRow>, String> {
        Ok(self.0.iter().find(|listed| listed.row["id"] == id).cloned())
    }

    async fn live_sources(&self) -> Result<LiveSources, String> {
        Ok(LiveSources::default())
    }
}

/// Transcripts as the session directory pages them (newest first); the compactions scheduled through it are kept.
struct Transcripts(Map<String, Value>, Mutex<Vec<String>>);

#[async_trait]
impl ThreadRequests for Transcripts {
    async fn request(&self, thread: &ThreadId, method: &'static str, params: Value) -> Result<Value, CoreError> {
        if method == "thread/compact/schedule" {
            self.1.lock().expect("scheduled").push(thread.as_str().to_owned());
            return Ok(json!({}));
        }
        assert_eq!(method, "thread/items/list");
        let items: Vec<mixdog_protocol::ThreadItem> = self.0[thread.as_str()]
            .as_array()
            .expect("transcript")
            .iter()
            .map(|row| mixdog_core_session::session::live_end(row.as_object().expect("row").clone(), "turn_1"))
            .collect();
        let end = match params.get("cursor").and_then(Value::as_str) {
            Some(cursor) => items.iter().position(|item| item.id().as_str() == cursor).expect("cursor row"),
            None => items.len(),
        };
        let start = end.saturating_sub(params["limit"].as_u64().expect("limit") as usize);
        let data = items[start..end].to_vec();
        let has_older = start > 0;
        let next_cursor = has_older.then(|| data[0].id().as_str().to_owned());
        Ok(serde_json::to_value(ThreadItemsListResponse { data, has_older, has_newer: end < items.len(), next_cursor, backwards_cursor: None }).expect("page"))
    }

    fn compact_after_turn(&self, _: &ThreadId) -> Result<(), CoreError> {
        unreachable!("the session tool schedules a compaction through `thread/compact/schedule`")
    }

    async fn transcript(&self, _: &ThreadId) -> Result<Vec<mixdog_protocol::ThreadItem>, CoreError> {
        unreachable!("the session tool reads transcripts through `thread/items/list`")
    }

    async fn submit(&self, _: &ThreadId, _: &Value, _: &str, _: u32, _: &[String], _: Option<&str>) -> Result<bool, CoreError> {
        unreachable!("these calls never reach the send world")
    }

    async fn start(&self, _: Value) -> Result<Value, CoreError> {
        unreachable!("these calls never create a session")
    }

    fn turn_state(&self, _: &ThreadId) -> (u32, Vec<String>) {
        unreachable!("these calls never read a turn's chain")
    }

    async fn set_caller_cwd(&self, _: &ThreadId, _: &str) -> Result<String, CoreError> {
        unreachable!("these calls never set a project")
    }

    fn interrupt(&self, _: &ThreadId) -> Result<bool, CoreError> {
        unreachable!("these calls never interrupt")
    }
}

const LEAD: &str = "sess_lead1";

struct World {
    tool: SessionTool,
    requests: Arc<Transcripts>,
}

fn world(catalog: Vec<ListedRow>, transcripts: Value) -> World {
    let transcripts = transcripts.as_object().cloned().expect("transcripts");
    let known: Vec<String> = transcripts.keys().cloned().collect();
    let requests = Arc::new(Transcripts(transcripts, Mutex::default()));
    let threads = Arc::new(Threads::default());
    let lead = json!({ "id": LEAD, "sourceType": "lead" }).as_object().cloned().expect("caller");
    threads.0.lock().expect("threads").insert(LEAD.to_owned(), lead);
    for id in known {
        threads.0.lock().expect("threads").entry(id.clone()).or_insert_with(|| Map::from_iter([("id".to_owned(), json!(id))]));
    }
    let callers = || Arc::new(ThreadCallers::new(threads.clone(), HeartbeatSessions::new(), UnattendedRunRegistry::new(Arc::new(NoStamps))));
    let port = DirectorySessionPort::new(SessionPortParts {
        callers: callers(),
        threads: threads.clone(),
        requests: requests.clone(),
        titles: Arc::new(mixdog_core_session::session::session_title::StoredTitles::new(threads.clone(), Arc::new(Messages), Arc::new(Now))),
        ai_titles: Arc::new(Titles(true)),
        projects: Arc::new(NoProjects),
        bots: Arc::new(Bots(Vec::new())),
        suggestions: Arc::new(Suggested::default()),
        catalog: Arc::new(NoCatalog),
        world: Arc::new(NoBotWorld),
        quota: mixdog_core_session::session::testing::Rig::new().quota.clone(),
        clock: Arc::new(Now),
        listing: Arc::new(Catalog(catalog)),
        send: Arc::default(),
        bot_sources: Arc::new(LateBotSources::default()),
        io: mixdog_rt::testing::tokens().interactive_io,
    });
    World { tool: SessionTool::new(Arc::new(port), callers()), requests }
}

async fn call_as(world: &World, caller: &str, surface: SurfaceKind, args: Value) -> (bool, String) {
    let ctx = ToolContext { thread_id: ThreadId::from(caller), tool: "session".into(), surface, ..ctx() };
    match world.tool.call(&ctx, args).await {
        Ok(out) => match &out.parts[..] {
            [ToolPart::Text(text)] => (true, text.clone()),
            other => panic!("{other:?}"),
        },
        Err(error) => (false, error.message_for_model),
    }
}

async fn call(world: &World, args: Value) -> (bool, String) {
    call_as(world, LEAD, SurfaceKind::Lead, args).await
}

async fn answer(world: &World, args: Value) -> Value {
    let (ok, text) = call(world, args).await;
    assert!(ok, "{text}");
    serde_json::from_str(&text).expect("a JSON answer")
}

#[tokio::test]
async fn a_listing_refuses_what_it_cannot_page_or_filter_by() {
    let world = world(Vec::new(), json!({}));
    let limit = "session: limit must be an integer from 1 to 100";
    for (args, want) in [
        (json!({ "action": "list", "limit": 0 }), limit),
        (json!({ "action": "list", "limit": 101 }), limit),
        (json!({ "action": "list", "limit": 1.5 }), limit),
        (json!({ "action": "list", "include_agents": "yes" }), "session: include_agents must be a boolean"),
        (json!({ "action": "list", "include_archived": 1 }), "session: include_archived must be a boolean"),
        (json!({ "action": "list", "cursor": "not-a-cursor" }), "invalid session catalog cursor"),
    ] {
        assert_eq!(call(&world, args.clone()).await, (false, want.to_owned()), "{args}");
    }
}

fn transcript(count: usize) -> Value {
    Value::Array((0..count).map(|n| json!({ "kind": "assistant", "id": format!("a{n}"), "text": format!("answer {n}") })).collect())
}

#[tokio::test]
async fn a_read_continues_an_item_whose_escaped_text_exceeds_the_page_budget() {
    let text = "\u{0001}".repeat(2_001);
    let world = world(
        Vec::new(),
        json!({ "sess_x": [
        {"kind":"assistant","id":"older","text":text},
        {"kind":"assistant","id":"newer","text":"newer"}
    ] }),
    );
    let mut args = json!({"action":"read","session_id":"sess_x","offset":1,"limit":1});
    let first = answer(&world, args.clone()).await;
    let item = &first["items"][0];
    assert_eq!(item["id"], "older");
    assert_eq!(first["nextOffset"], Value::Null);
    args["item_id"] = item["id"].clone();
    args["text_offset"] = item["nextTextOffset"].clone();
    assert!(args["text_offset"].is_number());
    let second = answer(&world, args).await;
    let tail = &second["items"][0];
    assert_eq!(tail["id"], "older");
    assert_eq!(format!("{}{}", item["text"].as_str().unwrap(), tail["text"].as_str().unwrap()), text);
    assert!(tail.get("nextTextOffset").is_none());
}

#[tokio::test]
async fn a_read_names_the_session_it_cannot_find_and_refuses_a_limit_out_of_range() {
    let world = world(Vec::new(), json!({ "sess_x": transcript(1) }));
    assert_eq!(call(&world, json!({ "action": "read", "session_id": "sess_nope" })).await, (false, "session sess_nope is not available".to_owned()));
    assert_eq!(
        call(&world, json!({ "action": "read", "session_id": "sess_x", "limit": 101 })).await,
        (false, "session: limit must be an integer from 1 to 100".to_owned())
    );
}

#[tokio::test]
async fn compact_schedules_the_callers_own_session_and_refuses_any_other_caller_or_target() {
    let world = world(Vec::new(), json!({ "sess_b": transcript(1) }));
    let (ok, text) = call(&world, json!({ "action": "compact" })).await;
    assert!(ok, "{text}");
    let scheduled: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!((&scheduled["action"], &scheduled["sessionId"], &scheduled["scheduled"]), (&json!("compact"), &json!(LEAD), &json!(true)));
    assert_eq!(*world.requests.1.lock().unwrap(), [LEAD]);

    assert_eq!(
        call(&world, json!({ "action": "compact", "session_id": "sess_b" })).await,
        (false, "session: action=compact only applies to the current session".to_owned())
    );
    assert_eq!(
        call_as(&world, "sess_worker1", SurfaceKind::Agent, json!({ "action": "compact" })).await,
        (false, "session: compact belongs to the Lead session".to_owned())
    );
    assert_eq!(*world.requests.1.lock().unwrap(), [LEAD], "a refused call schedules nothing");
}

#[tokio::test]
async fn a_send_needs_a_target_and_a_session_other_than_the_senders() {
    // The target checks are the tool's (`session_control` target parsing); the prompt is checked by the send service, which this
    // world does not bind (see `send_rules`).
    let world = world(Vec::new(), json!({ "sess_b": transcript(1) }));
    for (args, want) in [
        (json!({ "action": "send", "prompt": "hello" }), "session: session_id is required for action=send"),
        (json!({ "action": "send", "session_id": LEAD, "prompt": "hello" }), "session: send must target another session"),
    ] {
        assert_eq!(call(&world, args.clone()).await, (false, want.to_owned()), "{args}");
    }
}

#[tokio::test]
async fn bot_status_refuses_a_limit_that_is_not_an_integer_from_one_to_a_hundred() {
    let world = world(Vec::new(), json!({}));
    for limit in [json!(1.5), json!(101), json!("5")] {
        assert_eq!(
            call(&world, json!({ "action": "bots", "limit": limit.clone() })).await,
            (false, "session: limit must be an integer from 1 to 100".to_owned()),
            "{limit}"
        );
    }
}
