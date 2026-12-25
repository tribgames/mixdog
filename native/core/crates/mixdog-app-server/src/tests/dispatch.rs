//! Dispatch from the generated method table: routing, keys, origin rules, the shape checks
//! and the lifecycle gate.

use std::sync::Arc;
use std::sync::Mutex;

use mixdog_app_protocol::CLIENT_METHODS;
use mixdog_app_protocol::free_text::FREE_TEXT;
use mixdog_app_protocol::free_text::Kind;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreState;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::ops::OpScope;
use mixdog_core_api::ops::OpStatus;
use mixdog_protocol::DrainReason;
use mixdog_protocol::Origin;
use serde_json::Value;
use serde_json::json;

use super::Rig;
use super::reason;
use super::samples::Samples;
use super::settle;

const HANDLED_HERE: [&str; 10] = [
    "initialize",
    "app/subscribe",
    "feed/subscribe",
    "feed/unsubscribe",
    "feed/heads",
    "thread/unsubscribe",
    "op/status",
    "turn/interrupt",
    "turn/steer",
    "host/claim",
];

#[tokio::test(start_paused = true)]
async fn every_method_of_the_table_dispatches_to_the_mock_core() {
    let rig = Rig::new();
    rig.core.mock.directory().insert(ThreadId::from("x"));
    let client = rig.ready(1, json!({}));
    let samples = Samples::new();
    let mut failures = Vec::new();
    let mut dispatched = 0;
    for (index, spec) in CLIENT_METHODS.iter().enumerate() {
        if HANDLED_HERE.contains(&spec.method) {
            continue;
        }
        let id = index as i64 + 1;
        let params = samples.params(spec.method);
        client.request(id, spec.method, params.clone());
        let response = client.response(id).await;
        if !spec.allows(Origin::Local) {
            if reason(&response) != "permissionDenied" {
                failures.push(format!("{}: expected permissionDenied: {response}", spec.method));
            }
        } else if response["result"]["method"] != json!(spec.method) || response["result"]["params"] != params {
            failures.push(format!("{}: {response}", spec.method));
        } else {
            dispatched += 1;
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
    assert!(dispatched > 400, "only {dispatched} methods reached the core");
}

#[tokio::test(start_paused = true)]
async fn a_request_naming_a_thread_goes_to_that_thread_and_others_to_the_directory() {
    let rig = Rig::new();
    let thread = rig.core.mock.directory().insert(ThreadId::from("t1"));
    thread.set_handler(Arc::new(|_| Ok(Reply::Value(json!({ "via": "thread" })))));
    rig.core.mock.directory().set_handler(Arc::new(|_| Ok(Reply::Value(json!({ "via": "directory" })))));
    let client = rig.ready(1, json!({}));
    client.request(1, "thread/read", json!({ "threadId": "t1" }));
    assert_eq!(client.response(1).await["result"], json!({ "via": "thread" }));
    client.request(2, "thread/list", json!({}));
    assert_eq!(client.response(2).await["result"], json!({ "via": "directory" }));
    client.request(3, "thread/read", json!({ "threadId": "missing" }));
    let missing = client.response(3).await;
    assert_eq!(reason(&missing), "threadNotFound");
    assert_eq!(missing["error"]["data"]["threadId"], json!("missing"));
}

#[tokio::test(start_paused = true)]
async fn a_delete_of_a_thread_that_is_not_there_is_the_directorys_answer() {
    let rig = Rig::new();
    rig.core.mock.directory().set_handler(Arc::new(|_| Ok(Reply::Value(json!({ "via": "directory" })))));
    let client = rig.ready(1, json!({}));
    client.request(1, "thread/delete", json!({ "threadId": "missing", "opId": "op-1" }));
    assert_eq!(client.response(1).await["result"], json!({ "via": "directory" }));
}

/// A request holding a lone surrogate anywhere but a free-text field (an identifier, a key, the id) is refused as
/// `invalidParams` naming the place, before any service runs; one holding it only in free text reaches the service with
/// U+FFFD; the connection answers on.
#[tokio::test(start_paused = true)]
async fn a_lone_surrogate_outside_free_text_refuses_the_request_before_the_core() {
    let rig = Rig::new();
    let reached = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = reached.clone();
    rig.core.mock.directory().set_handler(Arc::new(move |_| {
        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Reply::Value(json!({ "via": "directory" })))
    }));
    let client = rig.ready(1, json!({}));
    for (id, frame, path) in [
        (1, r#"{"id":1,"method":"thread/read","params":{"threadId":"a\ud800"}}"#, "thread/read.params/threadId"),
        (2, r#"{"id":2,"method":"thread/list","params":{"\ud800":1}}"#, "thread/list.params/\u{fffd}"),
        // A selector is no free text: refused whole, not read entry by entry.
        (
            3,
            r#"{"id":3,"method":"projectFs/replaceText","params":{"root":"/p","options":{"query":"hi","exclude":"a\ufffd.txt,b\ud800.txt"},"replacement":"yo","opId":"op-3"}}"#,
            "projectFs/replaceText.params/options/exclude",
        ),
    ] {
        client.send_text(frame);
        let refused = client.response(id).await;
        assert_eq!(reason(&refused), "invalidParams", "{refused}");
        assert_eq!(refused["error"]["data"]["path"], json!(path), "{refused}");
    }
    assert_eq!(reached.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing reached the core");
    client.send_text(r#"{"id":4,"method":"thread/list","params":{}}"#);
    assert_eq!(client.response(4).await["result"], json!({ "via": "directory" }));
}

/// Every free-text field of a request ([`FREE_TEXT`]): a lone surrogate in it is no refusal; the request reaches the core
/// with exactly the params of the same request holding a real U+FFFD there (the mock core echoes them, compared whole).
#[tokio::test(start_paused = true)]
async fn every_free_text_field_of_a_request_reaches_the_core_as_u_fffd() {
    const MARK: &str = "lone-surrogate-mark";
    let rig = Rig::new();
    rig.core.mock.directory().insert(ThreadId::from("x"));
    let samples = Samples::new();
    let origins = [Origin::Local, Origin::Ssh, Origin::Relay];
    let clients: Vec<super::Client> = origins
        .iter()
        .enumerate()
        .map(|(n, origin)| {
            let client = rig.connect(n as u64 + 1, *origin);
            client.initialize(super::VERSION, json!({}));
            client.drain();
            client
        })
        .collect();
    let mut failures = Vec::new();
    let mut id = 0;
    for (kind, method, patterns) in FREE_TEXT {
        if *kind != Kind::Request {
            continue;
        }
        let spec = CLIENT_METHODS.iter().find(|spec| spec.method == *method).expect("a listed method is in the table");
        let client = &clients[origins.iter().position(|origin| spec.allows(*origin)).expect("an origin may call it")];
        for pattern in *patterns {
            id += 1;
            let frame = json!({ "id": id, "method": method, "params": samples.with_text(method, pattern, MARK) })
                .to_string()
                .replace(&format!("\"{MARK}\""), r#""a\ud800""#);
            client.send_text(&frame);
            let answer = client.response(id).await;
            let expected = json!({ "method": method, "params": samples.with_text(method, pattern, "a\u{fffd}") });
            if answer.get("result") != Some(&expected) {
                failures.push(format!("{method} {pattern}: {answer}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
    assert!(id > 100, "only {id} fields");
}

/// The preflight names its own thread, but the directory answers it (it measures a source the directory looks up); a
/// session actor has no such method.
#[tokio::test(start_paused = true)]
async fn an_inheritance_preflight_naming_a_thread_is_the_directorys_answer() {
    let rig = Rig::new();
    let thread = rig.core.mock.directory().insert(ThreadId::from("t1"));
    thread.set_handler(Arc::new(|_| Ok(Reply::Value(json!({ "via": "thread" })))));
    rig.core.mock.directory().set_handler(Arc::new(|_| Ok(Reply::Value(json!({ "via": "directory" })))));
    let client = rig.ready(1, json!({}));
    client.request(1, "thread/inheritancePreflight", json!({ "threadId": "t1", "sourceThreadId": "missing", "selection": {} }));
    assert_eq!(client.response(1).await["result"], json!({ "via": "directory" }));
}

#[tokio::test(start_paused = true)]
async fn mutations_carry_their_op_id_to_the_core() {
    let rig = Rig::new();
    type Seen = Arc<Mutex<Vec<(String, Option<OpId>)>>>;
    let seen: Seen = Arc::default();
    let record = seen.clone();
    rig.core.mock.directory().set_handler(Arc::new(move |req| {
        record.lock().unwrap().push((req.method.to_string(), req.op.clone()));
        Ok(Reply::Value(json!({})))
    }));
    let client = rig.ready(1, json!({}));
    let params = Samples::new().params("thread/start");
    assert_eq!(params["opId"], json!("x"));
    client.request(1, "thread/start", params);
    client.response(1).await;
    client.request(2, "thread/list", json!({}));
    client.response(2).await;
    assert_eq!(*seen.lock().unwrap(), vec![("thread/start".to_owned(), Some(OpId::from("x"))), ("thread/list".to_owned(), None)]);
}

#[tokio::test(start_paused = true)]
async fn shape_rules_hold_for_every_method() {
    let rig = Rig::new();
    rig.core.mock.directory().insert(ThreadId::from("t1"));
    let client = rig.ready(1, json!({}));

    // A mutation without an op id.
    client.request(1, "thread/name/set", json!({ "threadId": "t1", "name": "n" }));
    let missing = client.response(1).await;
    assert_eq!(reason(&missing), "opIdRequired");
    assert_eq!(missing["error"]["code"], json!(-32602));

    // A caller-supplied host field.
    client.request(2, "thread/list", json!({ "device": "my pc" }));
    let device = client.response(2).await;
    assert_eq!(reason(&device), "invalidParams");
    assert_eq!(device["error"]["data"]["path"], json!("device"));
}

#[tokio::test(start_paused = true)]
async fn subscribing_to_a_feed_nobody_holds_is_refused() {
    let rig = Rig::new();
    let client = rig.ready(1, json!({}));
    client.request(1, "feed/subscribe", json!({ "feedId": "login:gone" }));
    let refused = client.response(1).await;
    assert_eq!(reason(&refused), "invalidParams");
    assert_eq!(refused["error"]["data"]["path"], json!("feedId"));
}

#[tokio::test(start_paused = true)]
async fn origin_rules_come_from_the_table() {
    let rig = Rig::new();
    let phone = rig.connect(1, Origin::Relay);
    phone.initialize(super::VERSION, json!({}));
    phone.response(0).await;
    // `config/read` is offered to local and ssh connections only.
    phone.request(1, "config/read", json!({}));
    let denied = phone.response(1).await;
    assert_eq!(reason(&denied), "permissionDenied");
    assert_eq!(denied["error"]["data"], json!({ "reason": "permissionDenied", "method": "config/read", "origin": "relay" }));
    phone.request(2, "thread/list", json!({}));
    assert!(phone.response(2).await.get("result").is_some());
}

/// A phone or another PC names a path of its own, or guesses one of this PC's: only a window of this PC says where a file
/// was picked.
#[tokio::test(start_paused = true)]
async fn only_a_window_of_this_pc_says_where_a_file_was_picked() {
    let rig = Rig::new();
    rig.core.mock.directory().insert(ThreadId::from("x"));
    let samples = Samples::new();
    let file = |path: bool| {
        let mut file = json!({ "type": "file", "data": "QUJD", "mimeType": "application/pdf", "filename": "a.pdf" });
        let mut text = json!({ "id": 1, "text": "a", "source": "file" });
        for named in [&mut file, &mut text] {
            if path {
                named["sourcePath"] = json!("C:/Users/me/.ssh/config");
            }
        }
        json!({ "prompt": [{ "type": "text", "text": "see" }, file], "options": { "pastedTexts": { "1": text } } })
    };
    for (id, origin) in [(1, Origin::Local), (2, Origin::Ssh), (3, Origin::Relay)] {
        let client = rig.connect(id, origin);
        client.initialize(super::VERSION, json!({}));
        client.response(0).await;
        for (n, (method, input)) in [("turn/start", "input"), ("thread/start", "initialInput"), ("room/send", "input")].into_iter().enumerate() {
            let mut params = samples.params(method);
            params["opId"] = json!(format!("op-{id}-{n}"));
            let mut expected = params.clone();
            params[input] = file(true);
            expected[input] = file(origin == Origin::Local);
            client.request(n as i64 + 1, method, params);
            assert_eq!(client.response(n as i64 + 1).await["result"]["params"], expected, "{method} from {origin:?}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn handoff_secrets_accept_local_and_ssh_desktops_but_refuse_relay() {
    let rig = Rig::new();
    let method = "approval/provideSecret";
    let params = |op_id| json!({ "opId": op_id, "requestId": "secret_0123456789ab", "secret": "fixture-only" });
    let phone = rig.connect(1, Origin::Relay);
    phone.initialize(super::VERSION, json!({}));
    let initialized = phone.response(0).await;
    assert_eq!(initialized["result"]["capabilities"]["remote"]["secretInput"], false);
    phone.request(1, method, params("secret-test-relay"));
    let denied = phone.response(1).await;
    assert_eq!(denied["error"]["data"], json!({ "reason": "permissionDenied", "method": method, "origin": "relay" }));

    for (id, origin, op_id) in [(2, Origin::Local, "secret-test-local"), (3, Origin::Ssh, "secret-test-ssh")] {
        let desktop = rig.connect(id, origin);
        desktop.initialize(super::VERSION, json!({}));
        desktop.response(0).await;
        desktop.request(1, method, params(op_id));
        let response = desktop.response(1).await;
        assert_eq!(response["result"]["method"], method, "{origin:?}: {response}");
    }
}

/// The capabilities no remote client may call (`REMOTE_BLOCKED_CAPABILITY_NAMES`, apps/desktop/src/shared/remote-blocked-capabilities.ts:
/// the media resolver and conversation import) are refused by the core to a relay connection itself, whatever the page sends: the
/// method table gives them no `Relay` origin, so the phone's page is not the boundary.
#[tokio::test(start_paused = true)]
async fn the_capabilities_withheld_from_remote_clients_are_refused_to_a_relay_connection() {
    let rig = Rig::new();
    let phone = rig.connect(1, Origin::Relay);
    phone.initialize(super::VERSION, json!({}));
    phone.response(0).await;
    for (n, method) in [
        "media/resolveMediaFile",
        "import/listImportableConversations",
        "import/getConversationImportJobs",
        "import/registerConversationImportFile",
        "import/startConversationImport",
        "import/cancelConversationImport",
    ]
    .into_iter()
    .enumerate()
    {
        let id = n as i64 + 1;
        phone.request(id, method, json!({}));
        let denied = phone.response(id).await;
        assert_eq!(reason(&denied), "permissionDenied", "{method}");
        assert_eq!(denied["error"]["data"]["origin"], "relay", "{method}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_call_from_a_connection_without_a_known_origin_is_refused() {
    let rig = Rig::new();
    // Never registered with the transport: not even `initialize` is served.
    let stranger = rig.connect(1, Origin::Local);
    rig.forget(1);
    stranger.initialize(super::VERSION, json!({}));
    let refused = stranger.response(0).await;
    assert_eq!(reason(&refused), "internal");

    // Registered, then lost: the next call is refused, and the core never sees it.
    let client = rig.ready(2, json!({}));
    client.request(1, "thread/list", json!({}));
    assert!(client.response(1).await.get("result").is_some());
    let before = rig.core.opens();
    rig.forget(2);
    client.request(2, "thread/list", json!({}));
    let refused = client.response(2).await;
    assert_eq!(reason(&refused), "internal");
    assert!(refused.get("result").is_none());
    assert_eq!(rig.core.opens(), before);
}

#[tokio::test(start_paused = true)]
async fn the_lifecycle_gates_new_work_but_not_controls() {
    let rig = Rig::new();
    let client = rig.ready(1, json!({}));
    let mock = &rig.core.mock;

    mock.set_state(CoreState::Migrating(mixdog_core_api::handle::MigrationProgress { kind: "sessions".into(), done: 2, total: 5 }));
    client.request(1, "thread/list", json!({}));
    let migrating = client.response(1).await;
    assert_eq!(migrating["error"]["data"], json!({ "reason": "coreMigrating", "kind": "sessions", "done": 2, "total": 5 }));
    client.request(2, "op/status", json!({ "scope": "config", "opIds": [], "fence": false }));
    assert!(client.response(2).await.get("result").is_some());

    mock.set_state(CoreState::Draining { reason: DrainReason::Update });
    let touch = Samples::new().params("project/touch");
    client.request(3, "project/touch", touch);
    let draining = client.response(3).await;
    assert_eq!(draining["error"]["data"], json!({ "reason": "serverShuttingDown", "drainReason": "update" }));
    client.request(4, "project/list", json!({}));
    assert!(client.response(4).await.get("result").is_some(), "reads continue");
}

#[tokio::test(start_paused = true)]
async fn an_answer_racing_the_connection_close_is_not_sent() {
    let rig = Rig::new();
    rig.core.mock.directory().set_handler(Arc::new(|_| Err(CoreError::ConnectionClosed)));
    let client = rig.ready(1, json!({}));
    client.request(1, "thread/list", json!({}));
    settle().await;
    assert!(client.drain().is_empty());
}

#[tokio::test(start_paused = true)]
async fn op_status_answers_from_the_op_index_per_scope() {
    let rig = Rig::new();
    let index = rig.core.mock.op_index();
    index.set(OpScope::Thread(ThreadId::from("t1")), OpId::from("a"), OpStatus::Applied { seq: Some(7), result: Some(json!({ "ok": true })) });
    index.set(OpScope::Domain("config".into()), OpId::from("b"), OpStatus::Rejected { error: CoreError::OpIdConflict { op_id: OpId::from("b") } });
    let client = rig.ready(1, json!({}));
    client.request(1, "op/status", json!({ "scope": "thread:t1", "opIds": ["a", "zz"], "fence": true }));
    let response = client.response(1).await;
    assert_eq!(
        response["result"],
        json!({ "ops": [
            { "opId": "a", "state": "applied", "seq": 7, "result": { "ok": true } },
            { "opId": "zz", "state": "notApplied" },
        ]})
    );
    client.request(2, "op/status", json!({ "scope": "config", "opIds": ["b"], "fence": false }));
    let rejected = client.response(2).await;
    let state = &rejected["result"]["ops"][0];
    assert_eq!(state["state"], json!("rejected"));
    assert_eq!(state["error"]["code"], json!(-32602));
    assert_eq!(state["error"]["data"]["reason"], json!("opIdConflict"));
}

// ---- serialization through the server

fn touch(samples: &Samples, op: &str) -> Value {
    let mut params = samples.params("project/touch");
    params["opId"] = json!(op);
    params
}

#[tokio::test(start_paused = true)]
async fn requests_of_one_key_run_one_at_a_time_and_other_keys_run_beside_them() {
    let rig = Rig::gated(&["terminal"]);
    let client = rig.ready(1, json!({}));
    let gate = rig.gate("terminal");
    let focus = |id: i64, tab: &str| client.request(id, "terminal/focus", json!({ "tabId": tab, "focused": true }));
    focus(1, "a");
    focus(2, "a");
    focus(3, "b");
    settle().await;
    // `a` #2 waits for `a` #1; `b` runs beside `a`.
    let mut started = gate.log();
    started.sort();
    assert_eq!(started, ["start terminal/focus:a", "start terminal/focus:b"]);
    gate.permits.add_permits(3);
    client.frames(3).await;
    let log = gate.log();
    let a_ends = log.iter().enumerate().filter(|(_, l)| *l == "end terminal/focus:a").map(|(i, _)| i).collect::<Vec<_>>();
    let a_starts = log.iter().enumerate().filter(|(_, l)| *l == "start terminal/focus:a").map(|(i, _)| i).collect::<Vec<_>>();
    assert_eq!((a_starts.len(), a_ends.len()), (2, 2));
    assert!(a_ends[0] < a_starts[1], "second `a` started before the first ended: {log:?}");
}

/// A phone sends its input to a page without waiting for answers: each control is applied after the one before it has been, another
/// page's and every other browser action beside them.
#[tokio::test(start_paused = true)]
async fn input_of_one_page_is_applied_in_the_order_it_arrived() {
    let rig = Rig::gated(&["browser"]);
    let client = rig.ready(1, json!({}));
    let gate = rig.gate("browser");
    let input = |id: i64, page: &str| client.request(id, "browser/command", json!({ "action": "input", "input": { "type": "reload", "session_id": page } }));
    for id in 1..=4 {
        input(id, "a");
    }
    input(5, "b");
    client.request(6, "browser/command", json!({ "action": "history", "input": { "query": "q" } }));
    client.request(7, "browser/command", json!({ "action": "history", "input": { "query": "r" } }));
    settle().await;
    assert_eq!(gate.log().iter().filter(|line| line.starts_with("start")).count(), 4, "one of page a, one of b, both others: {:?}", gate.log());
    gate.permits.add_permits(7);
    let answers = client.frames(7).await;
    let page_a: Vec<i64> = answers.iter().filter_map(|frame| frame.body["id"].as_i64()).filter(|id| *id <= 4).collect();
    assert_eq!(page_a, [1, 2, 3, 4]);
}

#[tokio::test(start_paused = true)]
async fn reads_share_a_domain_and_queue_behind_its_writes() {
    let rig = Rig::gated(&["project"]);
    let client = rig.ready(1, json!({}));
    let gate = rig.gate("project");
    let samples = Samples::new();
    client.request(1, "project/touch", touch(&samples, "w1"));
    client.request(2, "project/list", json!({}));
    client.request(3, "project/list", json!({}));
    settle().await;
    assert_eq!(gate.log(), ["start project/touch:w1"], "reads wait for the write");
    gate.permits.add_permits(1);
    settle().await;
    // The write ended; both reads started together.
    assert_eq!(gate.log()[1..], ["end project/touch:w1", "start project/list:", "start project/list:"]);
    gate.permits.add_permits(2);
    client.frames(3).await;
}

/// `thread/continueInModel` and `thread/quotaResume/*` act on the route and the daemon-wide quota
/// store: the domain service that claims them answers, not the thread's actor.
#[tokio::test(start_paused = true)]
async fn a_thread_method_a_domain_claims_goes_to_the_domain_not_the_thread() {
    const CLAIMED: &[&str] = &["thread/continueInModel", "thread/quotaResume/schedule", "thread/quotaResume/cancel"];
    let rig = Rig::routed(super::domain_methods(), vec![("route", CLAIMED)]);
    let thread = rig.core.mock.directory().insert(ThreadId::from("t1"));
    thread.set_handler(Arc::new(|_| Ok(Reply::Value(json!({ "via": "thread" })))));
    let gate = rig.gate("route");
    gate.permits.add_permits(CLAIMED.len() + 1);
    let client = rig.ready(1, json!({}));
    let samples = Samples::new();
    for (index, method) in CLAIMED.iter().enumerate() {
        let id = index as i64 + 1;
        let mut params = samples.params(method);
        params["threadId"] = json!("t1");
        client.request(id, method, params.clone());
        let response = client.response(id).await;
        let op = params["opId"].as_str().unwrap();
        assert_eq!(response["result"], json!({ "done": format!("{method}:{op}") }), "{method}: {response}");
    }
    // A thread method nobody claims still goes to its thread.
    client.request(10, "thread/read", json!({ "threadId": "t1" }));
    assert_eq!(client.response(10).await["result"], json!({ "via": "thread" }));
}

#[tokio::test(start_paused = true)]
async fn queued_requests_of_a_closed_connection_never_run() {
    let rig = Rig::gated(&["project"]);
    let samples = Samples::new();
    let gate = rig.gate("project");
    {
        let client = rig.ready(1, json!({}));
        client.request(1, "project/touch", touch(&samples, "w1"));
        client.request(2, "project/touch", touch(&samples, "w2"));
        settle().await;
        assert_eq!(gate.log(), ["start project/touch:w1"]);
    }
    // The connection is gone: the running request finishes, the queued one is discarded.
    gate.permits.add_permits(2);
    settle().await;
    assert_eq!(gate.log(), ["start project/touch:w1", "end project/touch:w1"]);
    let other = rig.ready(2, json!({}));
    other.request(1, "project/touch", touch(&samples, "w3"));
    settle().await;
    assert_eq!(gate.log()[2], "start project/touch:w3");
}

/// 1.4.5 (`call-route.mjs` over `fair-call-scheduler.mjs`) passed no abort signal for a `POST /call`, so every queued call started, keyed or not.
#[tokio::test(start_paused = true)]
async fn a_call_queued_in_a_lane_for_a_client_that_leaves_still_starts_and_its_answer_is_dropped() {
    let rig = Rig::gated(&["project"]);
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let thread = rig.core.mock.directory().insert(ThreadId::from("t1"));
    thread.set_handler({
        let reads = Arc::clone(&reads);
        Arc::new(move |_| {
            reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Reply::Value(json!({ "via": "thread" })))
        })
    });
    {
        let client = rig.ready(1, json!({}));
        client.request(1, "thread/read", json!({ "threadId": "t1" }));
        // Queued in its lane, waiting for the next check phase; the client closes before that.
    }
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0, "the call had not started when its client left");
    settle().await;
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1, "the lane started it for nobody");
    let other = rig.ready(2, json!({}));
    other.request(1, "thread/read", json!({ "threadId": "t1" }));
    assert_eq!(other.response(1).await["result"], json!({ "via": "thread" }), "the lane and the thread serve the next client as before");
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// What a call holds for its reply (`CallContext::after_answer`, e.g. the rows of a room call's background catalog listing) is
/// let go only once the server has queued the reply: as the response is queued, the call's hold stands; after, it has ended.
/// The call's hold ends only after its response is queued on the connection.
#[tokio::test]
async fn a_calls_hold_on_its_reply_ends_only_after_the_reply_is_queued() {
    const DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);
    let rig = Rig::gated(&["terminal"]);
    let gate = Arc::clone(rig.gate("terminal"));
    let watched = Arc::clone(&gate);
    // At each queued frame: whether any call's hold had ended by then.
    let (client, mut arrivals) = rig.connect_watched(1, move || watched.held.lock().unwrap().iter().any(|hold| hold.is_cancelled()));
    client.initialize(super::VERSION, json!({}));
    let (initialized, _) = arrivals.next(DEADLINE, "the initialize response").await;
    assert_eq!(initialized["id"], json!(0), "{initialized}");
    client.request(1, "terminal/focus", json!({ "tabId": "a", "focused": true }));
    gate.permits.add_permits(1);
    let (response, ended) = arrivals.next(DEADLINE, "the response to the call").await;
    assert_eq!(response["id"], json!(1), "{response}");
    assert_eq!(response["result"], json!({ "done": "terminal/focus:a" }), "{response}");
    assert!(!ended, "the call's hold had ended when its response was queued");
    let hold = {
        let holds = gate.held.lock().unwrap();
        assert_eq!(holds.len(), 1, "one call");
        holds[0].clone()
    };
    mixdog_rt::time::timeout(DEADLINE, hold.cancelled()).await.expect("the call's hold never ended after its response was queued");
}
