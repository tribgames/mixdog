//! The bytes a send puts on the wire, thread form and cache breakpoints included, against those of the planner that built
//! each form as its own copy of the full body ([`copied`]).

use mixdog_core_api::domain::provider::{CacheTier, ImageSource};

use super::super::codec::beta_names;
use super::super::threads::{MESSAGE_THREADS_BETA, Mode, PlanInput, Threads};
use super::*;

/// The planner of commit 5c8fffa86b, word for word but for its state argument.
mod copied {
    use mixdog_js::truthy;
    use serde_json::{Map, Value, json};

    const MAX_BREAKPOINTS: usize = 4;

    fn count_controls(value: &Value) -> usize {
        match value {
            Value::Array(items) => items.iter().map(count_controls).sum(),
            Value::Object(map) => {
                usize::from(map.get("cache_control").is_some_and(truthy)) + map.get("content").filter(|c| c.is_array()).map_or(0, count_controls)
            }
            _ => 0,
        }
    }

    fn create_body(body: &Value) -> Value {
        let mut wire = body.as_object().cloned().unwrap_or_default();
        wire.insert("thread".into(), json!({ "type": "create" }));
        Value::Object(wire)
    }

    fn thread_free_fields(full: &Map<String, Value>) -> Map<String, Value> {
        full.iter().filter(|(key, _)| !matches!(key.as_str(), "messages" | "system" | "tools")).map(|(key, value)| (key.clone(), value.clone())).collect()
    }

    pub fn replay_body(body: &Value) -> Value {
        let empty = Map::new();
        let full = body.as_object().unwrap_or(&empty);
        let mut wire = thread_free_fields(full);
        wire.insert("messages".into(), full.get("messages").cloned().unwrap_or_else(|| Value::Array(Vec::new())));
        wire.insert("thread".into(), json!({ "type": "create" }));
        for key in ["system", "tools"] {
            if let Some(value) = full.get(key) {
                wire.insert(key.into(), value.clone());
            }
        }
        Value::Object(wire)
    }

    fn continue_body(body: &Value, prefix_count: usize, response_id: &str) -> Value {
        let empty = Map::new();
        let full = body.as_object().unwrap_or(&empty);
        let mut wire = thread_free_fields(full);
        let delta = full.get("messages").and_then(Value::as_array).map_or_else(Vec::new, |all| all[prefix_count + 1..].to_vec());
        wire.insert("messages".into(), Value::Array(delta));
        wire.insert("thread".into(), json!({ "type": "continue", "previous_message_id": response_id }));
        Value::Object(wire)
    }

    fn breakpoint_count(wire: &Value, create: &Value) -> usize {
        usize::from(wire.get("cache_control").is_some_and(truthy))
            + create.get("system").map_or(0, count_controls)
            + create.get("tools").map_or(0, count_controls)
            + wire.get("messages").map_or(0, count_controls)
    }

    /// What goes out for `body` after the stored response `(prefix_count, id)`.
    pub fn planned(body: &Value, stored: Option<(usize, &str)>) -> Value {
        let candidate = stored.map(|(count, id)| continue_body(body, count, id)).filter(|wire| breakpoint_count(wire, body) <= MAX_BREAKPOINTS);
        let wire = candidate.unwrap_or_else(|| create_body(body));
        if wire["thread"]["type"] == "create" && breakpoint_count(&wire, body) > MAX_BREAKPOINTS { body.clone() } else { wire }
    }
}

fn answer(id: &str) -> Vec<String> {
    vec![
        sse("message_start", json!({ "type": "message_start", "message": { "id": id, "model": "claude-sonnet-4-6", "usage": { "input_tokens": 3 } } })),
        sse("content_block_start", json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } })),
        sse("content_block_delta", json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "ok" } })),
        sse("content_block_stop", json!({ "type": "content_block_stop", "index": 0 })),
        sse("message_delta", json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 1 } })),
        sse("message_stop", json!({ "type": "message_stop" })),
    ]
}

/// The answer cut after its first text.
fn cut() -> Scripted {
    Scripted { status: 200, headers: Vec::new(), chunks: vec![answer("cut")[..3].concat().into_bytes()], fault: Some(TransportFault::Reset) }
}

fn image() -> ContentPart {
    ContentPart::Image(ImageSource::Base64 { data: "iVBORw0KGgo=".into(), mime_type: "image/png".into(), width: Some(1280), height: Some(720) })
}

/// The first request of each conversation: plain text, a tool exchange, signed thinking replayed around a tool call, images of
/// a person and of a tool, and a long thread that already carries the four breakpoints a request may have.
fn first_requests() -> Vec<(&'static str, ModelRequest)> {
    let thinking = {
        let mut messages = with_result();
        messages[2].push_replay(ProviderReplay {
            owner: ProviderId::from("anthropic"),
            items: json!([
                { "type": "thinking", "thinking": "hm \u{2028} é", "signature": "sig" },
                { "type": "tool_use", "id": "call_fx1", "name": "lookup", "input": { "key": "answer", "n": 1.5 } }
            ]),
        });
        request(messages, RequestOptions { effort: Some("high".into()), ..RequestOptions::default() })
    };
    let images = {
        let mut messages = with_result();
        messages[1].content = Content::Parts(vec![ContentPart::Text("Look at this.".into(), None), image()]);
        messages[3].content = Content::Parts(vec![ContentPart::Text("frame".into(), None), image()]);
        request(messages, RequestOptions::default())
    };
    let long = {
        let mut messages = vec![text_message(Role::System, "rules"), text_message(Role::System, "session"), text_message(Role::System, "env")];
        messages[1].cache_tier = Some(CacheTier::Tier3);
        messages[2].cache_tier = Some(CacheTier::Env);
        for n in 0..120 {
            messages.push(text_message(Role::User, &format!("question {n}: \"quoted\"\n{}", "text ".repeat(40))));
            messages.push(text_message(Role::Assistant, &format!("answer {n}")));
        }
        messages.push(text_message(Role::User, "last question"));
        request(messages, RequestOptions::default())
    };
    vec![
        ("text", request(base_messages(), RequestOptions::default())),
        ("tools", request(with_result(), RequestOptions::default())),
        ("thinking", thinking),
        ("images", images),
        ("long thread", long),
    ]
}

fn marks(body: &Value) -> usize {
    body.to_string().matches("\"cache_control\"").count()
}

/// A conversation through every form: the create, its continue cut twice and then replayed whole, the continue after that
/// replay, and the unthreaded resend once the API refuses it.
#[tokio::test]
async fn every_form_of_every_request_goes_out_in_the_bytes_the_copying_planner_made() {
    let refusal = r#"{"type":"error","error":{"type":"invalid_request_error","message":"no threads","details":{"error_code":"thread_unsupported_request","unsupported":["conversation"]}}}"#;
    for flavor in [Flavor::ApiKey, Flavor::OAuth] {
        for (name, first) in first_requests() {
            let mut config = config("https://api.anthropic.com");
            config.message_threads = true;
            config.threads = Arc::new(Threads::default());
            let codec = AnthropicCodec::new(flavor, config.clone());
            let http = ScriptedHttp::new([
                Scripted::body(200, &answer("r1").concat()),
                cut(),
                cut(),
                Scripted::body(200, &answer("r2").concat()),
                Scripted::body(400, refusal),
                Scripted::body(200, &answer("r3").concat()),
            ]);
            let store = MemoryStore::signed_in();
            let adapter = match flavor {
                Flavor::ApiKey => AnthropicAdapter::api_key(config, http.clone(), Arc::new(FixedKey), cpu_bulk()),
                Flavor::OAuth => {
                    let session = Arc::new(OAuthSession::new(store.file.clone(), http.clone()));
                    AnthropicAdapter::oauth(config, http.clone(), session, false, cpu_bulk())
                }
            }
            .with_settings(Arc::new(|name| (name == "MIXDOG_ANTHROPIC_REQ_GZIP").then(|| "0".to_owned())));

            let turn = |before: &ModelRequest, text: &str, group: &str| {
                let mut next = before.clone();
                if !text.is_empty() {
                    next.messages.extend([text_message(Role::Assistant, "ok"), text_message(Role::User, text)]);
                }
                next.options.session_id = Some(format!("request-bytes-{flavor:?}-{name}"));
                next.options.send_group = Some(group.to_owned());
                next
            };
            let first = turn(&first, "", "send-1");
            let second = turn(&first, "next", "send-2");
            let third = turn(&second, "again", "send-3");
            for request in [&first, &second, &second, &second, &third] {
                let mut stream = adapter.attempt(Arc::new(request.clone())).await.unwrap_or_else(|err| panic!("{flavor:?} {name}: {err:?}"));
                drain(stream.as_mut()).await;
            }

            let whole = |request: &ModelRequest| {
                let wire = codec.encode_plain(request).expect("the request encodes").wire;
                let body: Value = serde_json::from_slice(&wire.body).expect("json");
                assert_eq!(body.to_string().into_bytes(), wire.body, "{flavor:?} {name}: the reference reads back as it was written");
                (body, beta_names(&wire))
            };
            let (one, two, three) = (whole(&first), whole(&second), whole(&third));
            let count = |body: &Value| body["messages"].as_array().expect("messages").len();
            let continued = copied::planned(&two.0, Some((count(&one.0), "r1")));
            let expected = [
                ("create", copied::planned(&one.0, None), &one.1),
                ("continue", continued.clone(), &two.1),
                ("resent continue", continued, &two.1),
                ("replayed create", copied::replay_body(&two.0), &two.1),
                ("continue of the replay", copied::planned(&three.0, Some((count(&two.0), "r2"))), &three.1),
                ("unthreaded resend", three.0.clone(), &three.1),
            ];
            let sent = http.sent();
            assert_eq!(sent.len(), expected.len(), "{flavor:?} {name}");
            for (sent, (form, body, betas)) in sent.iter().zip(expected) {
                let text = String::from_utf8(sent.body.clone()).expect("utf-8");
                assert_eq!(text, body.to_string(), "{flavor:?} {name}: {form}");
                let mut betas = betas.clone();
                betas.extend(body.get("thread").map(|_| MESSAGE_THREADS_BETA.to_owned()));
                assert_eq!(beta_names(sent), betas, "{flavor:?} {name}: {form}");
            }
            let kinds: Vec<Value> = sent.iter().map(|sent| serde_json::from_slice::<Value>(&sent.body).expect("json")["thread"]["type"].clone()).collect();
            assert_eq!(kinds, [json!("create"), json!("continue"), json!("continue"), json!("create"), json!("continue"), Value::Null], "{flavor:?} {name}");
            if name == "long thread" {
                assert_eq!((marks(&one.0), marks(&two.0)), (4, 4), "{flavor:?}: at the limit");
            }
        }
    }
}

/// Bodies around the request-wide breakpoint limit: the fixed layers' breakpoints count on a continue too, one more than fits
/// leaves the request unthreaded, and a breakpoint inside a tool result counts like any other.
#[test]
fn the_breakpoint_limit_decides_as_the_copying_planner_did() {
    let mark = || json!({ "type": "ephemeral" });
    let block = |text: String, marked: bool| {
        if marked { json!({ "type": "text", "text": text, "cache_control": mark() }) } else { json!({ "type": "text", "text": text }) }
    };
    let body = |rest: Vec<Value>| {
        let mut messages = vec![json!({ "role": "user", "content": [block("q".into(), false)] })];
        messages.extend(rest);
        json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 16384,
            "system": [block("s".into(), true), block("t".into(), true)],
            "messages": messages,
            "tools": [{ "name": "lookup", "input_schema": { "type": "object" }, "cache_control": mark() }],
            "stream": true,
        })
    };
    let mut modes = Vec::new();
    for nested in [false, true] {
        for marked in 0..=3 {
            let threads = Arc::new(Threads::default());
            let plan = |body: &Value| {
                threads.plan(PlanInput {
                    provider: "anthropic",
                    scope: "limit",
                    body,
                    betas: &[],
                    account: "account",
                    cache_ttls: "",
                    now: super::super::oauth::now_ms(),
                    directive: None,
                    send_group: None,
                })
            };
            let first = body(Vec::new());
            let mut created = plan(&first);
            let mut session = created.take_session().expect("a threaded send");
            session.feed(answer("r1").concat().as_bytes());
            session.complete(None);

            let blocks: Vec<Value> = (0..3).map(|n| block(format!("b{n}"), n < marked)).collect();
            let content = if nested { json!([{ "type": "tool_result", "tool_use_id": "t", "content": blocks }]) } else { Value::Array(blocks) };
            let next = body(vec![json!({ "role": "assistant", "content": [block("ok".into(), false)] }), json!({ "role": "user", "content": content })]);
            let planned = plan(&next);
            let mut sent = next.clone();
            planned.shape(&mut sent);
            assert_eq!(sent.to_string(), copied::planned(&next, Some((1, "r1"))).to_string(), "nested {nested}, {marked} marked");
            modes.push(planned.mode);
        }
    }
    let each = [Mode::Continue, Mode::Continue, Mode::None, Mode::None];
    assert_eq!(modes, [each, each].concat());
}
