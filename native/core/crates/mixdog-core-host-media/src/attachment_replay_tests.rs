//! A long session of screen captures as each provider receives it: what a request keeps of the one before it is what the
//! provider's prompt cache still answers.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::compact::estimate::{MediaMeter, PartMeter};
use mixdog_agent::compact::fresh::AttachmentSeam;
use mixdog_agent::compact::triggers::{RequestMediaLimit, ToolMediaMeter, should_compact_for_request_media};
use mixdog_agent::message::{AgentMessage, ToolKind};
use mixdog_ai::providers::anthropic::{AnthropicCodec, AnthropicConfig, Flavor};
use mixdog_ai::providers::google::request::{Dialect, build_request};
use mixdog_ai::providers::google::traits::{ModelTraits, ThinkingControl};
use mixdog_ai::providers::openai::profile::{BuildInputs, ResponsesProfile, build_body};
use mixdog_core_api::domain::provider::{Content, ContentPart, ImageSource, ModelRequest, RequestOptions, ToolCall, WireCodec};
use mixdog_protocol::ProviderId;
use serde_json::{Value, json};

use super::attachment_reference::{AttachmentFiles, InvalidReference, OriginalFile, ReferencedMedia, StoredFile};
use super::media::{AttachmentFacts, StoredFacts};

struct Files;
#[async_trait]
impl AttachmentFiles for Files {
    async fn store_inline(&self, base64: &str, _: &str, _: &str) -> Option<StoredFile> {
        Some(StoredFile { reference: base64[..8].to_owned(), size_bytes: 3 })
    }
    async fn named_file(&self, reference: &str, _: &str, _: &str, _: Option<&OriginalFile>) -> Result<String, ()> {
        Ok(format!("/files/{reference}.png"))
    }
    fn blob_path(&self, reference: &str) -> Result<String, InvalidReference> {
        Ok(format!("/blobs/{reference}"))
    }
}

struct Facts;
#[async_trait]
impl AttachmentFacts for Facts {
    async fn facts(&self, _: &str) -> Option<StoredFacts> {
        None
    }
}

/// A full-screen capture: the most tokens an image costs, and this many base64 bytes.
struct Captures {
    bytes: u64,
}

fn images(content: &Content) -> u64 {
    match content {
        Content::Parts(parts) => parts.iter().filter(|part| matches!(part, ContentPart::Image(_))).count() as u64,
        Content::Text(_) => 0,
    }
}

impl MediaMeter for Captures {
    fn part(&self, part: &ContentPart) -> PartMeter {
        match part {
            ContentPart::Text(text, _) => PartMeter { text: text.clone(), tokens: 0 },
            _ => PartMeter { text: String::new(), tokens: 1_568 },
        }
    }
}

impl ToolMediaMeter for Captures {
    fn bytes(&self, content: &Content, _: bool) -> u64 {
        images(content) * self.bytes
    }
    fn count(&self, content: &Content, _: bool) -> u64 {
        images(content)
    }
}

struct Gemini;
impl ModelTraits for Gemini {
    fn is_gemini_family(&self, _: &str) -> bool {
        true
    }
    fn thinking(&self, _: &str) -> ThinkingControl {
        ThinkingControl::Unspecified
    }
}

/// The conversation of a request body, item by item; a cache breakpoint is not part of what the provider matches.
fn items(provider: &str, request: &ModelRequest) -> Vec<String> {
    let mut body = match provider {
        "anthropic" => {
            let codec = AnthropicCodec::new(Flavor::ApiKey, AnthropicConfig::new(Arc::new(|_: &str| None)));
            let wire = codec.encode(request).expect("the request encodes");
            serde_json::from_slice::<Value>(&wire.body).expect("a JSON body")["messages"].take()
        }
        "openai" => {
            let mut built = build_body(&ResponsesProfile::gateway(ProviderId::from("openai")), &BuildInputs::new(request));
            built.body.remove("input").expect("input")
        }
        _ => {
            let dialect = Dialect {
                owner: ProviderId::from("gemini"),
                system_role: Some("system"),
                function_ids: true,
                family_gated: false,
                default_tool_mode: None,
                omit_ignored_sampling: false,
                media: Default::default(),
            };
            build_request(request, &dialect, &Gemini).expect("the request builds")["contents"].take()
        }
    };
    body.as_array_mut()
        .expect("a conversation")
        .iter_mut()
        .map(|item| {
            forget_breakpoints(item);
            item.to_string()
        })
        .collect()
}

fn forget_breakpoints(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove("cache_control");
            map.values_mut().for_each(forget_breakpoints);
        }
        Value::Array(items) => items.iter_mut().for_each(forget_breakpoints),
        _ => {}
    }
}

#[derive(Debug, Default)]
struct Replayed {
    requests: usize,
    /// Requests that did not begin with everything the one before it held.
    rewrites: usize,
    /// Bytes of the earlier requests, and how many of them the next request kept as its prefix.
    sent: usize,
    kept: usize,
    inline_at_the_end: usize,
    /// Requests whose captures would have armed a compaction, being more than a provider takes.
    over_limit: usize,
}

/// `turns` turns of one prompt, `captures` captures one after another and an answer, each request preflighted as the loop does.
async fn replay(provider: &str, window: u64, turns: usize, captures: usize, capture_bytes: u64) -> Replayed {
    let meter = Arc::new(Captures { bytes: capture_bytes });
    let seam = ReferencedMedia::new(Arc::new(Files), Arc::new(Facts), meter.clone());
    let mut transcript: Vec<AgentMessage> = Vec::new();
    let mut last: Vec<String> = Vec::new();
    let mut out = Replayed::default();
    let mut shot = 0;
    for turn in 0..turns {
        transcript.push(AgentMessage::user(format!("prompt {turn}: {}", "look at the window again. ".repeat(20))));
        for step in 0..=captures {
            if let Some(preflight) = seam.preflight(&transcript, window, true).await {
                transcript = preflight.messages;
            }
            out.over_limit += usize::from(should_compact_for_request_media(&transcript, true, &*meter, &seam, RequestMediaLimit::default()));
            let request = ModelRequest {
                model: "claude-opus-5-6".into(),
                messages: transcript.iter().map(|m| m.message.clone()).collect(),
                tools: Vec::new(),
                options: RequestOptions::default(),
            };
            let now = items(provider, &request);
            let same = last.iter().zip(&now).take_while(|(before, after)| before == after).count();
            out.requests += 1;
            out.rewrites += usize::from(same < last.len());
            out.sent += last.iter().map(String::len).sum::<usize>();
            out.kept += last[..same].iter().map(String::len).sum::<usize>();
            last = now;
            if step == captures {
                transcript.push(AgentMessage::assistant(format!("answer {turn}"), Vec::new()));
                break;
            }
            shot += 1;
            let id = format!("call_{shot}");
            let call = ToolCall { id: id.clone(), name: "computer".into(), arguments: json!({ "action": "capture" }), native_type: None };
            transcript.push(AgentMessage::assistant("", vec![call]));
            let data = format!("{shot:08}{}", "QUJD".repeat(1_000));
            let image = ContentPart::Image(ImageSource::Base64 { data, mime_type: "image/png".into(), width: Some(1_920), height: Some(1_080) });
            transcript.push(AgentMessage::tool_result(id, Content::Parts(vec![ContentPart::Text("captured".into(), None), image]), ToolKind::Normal));
        }
    }
    out.inline_at_the_end = transcript.iter().filter(|m| seam.has_referencable_media(m)).count();
    println!(
        "{provider}: window {window}, {} captures of {capture_bytes} bytes, {} requests: {} rewrites, {} of {} prefix bytes kept ({:.1}%), {} captures inline at the end, {} over a limit",
        turns * captures,
        out.requests,
        out.rewrites,
        out.kept,
        out.sent,
        out.kept as f64 / out.sent as f64 * 100.0,
        out.inline_at_the_end,
        out.over_limit,
    );
    out
}

async fn on_every_provider(window: u64, captures: usize, capture_bytes: u64) -> Vec<Replayed> {
    let mut out = Vec::new();
    for provider in ["anthropic", "openai", "gemini"] {
        out.push(replay(provider, window, 30, captures, capture_bytes).await);
    }
    out
}

/// Captures are most of these conversations: the old ones go when reading them has cost more than what is behind them, a
/// batch at a time, and every request in between begins with all the one before it held.
#[tokio::test]
async fn old_captures_are_taken_out_in_batches_and_nothing_else_changes_what_was_sent() {
    for (window, captures) in [(200_000, 3), (1_000_000, 5)] {
        for got in on_every_provider(window, captures, 400_000).await {
            assert!(got.rewrites > 0 && got.rewrites * 8 < 30 * captures, "{got:?}");
            assert!(got.kept * 10 > got.sent * 9, "{got:?}");
            assert_eq!(got.over_limit, 0, "{got:?}");
        }
    }
}
