//! The memo of a compaction that cannot reduce a transcript: a fingerprint of the transcript a compactor was asked about,
//! and the dry run that skips asking again while neither changed.

use std::collections::hash_map::DefaultHasher;
use std::hash::Hash;
use std::hash::Hasher;

use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DocumentSource;
use mixdog_core_api::domain::provider::ImageSource;

use crate::env::CompactRequest;
use crate::env::CompactTrigger;
use crate::env::Compactor;
use crate::message::AgentMessage;

fn hash_json_ordered(value: &serde_json::Value, h: &mut impl Hasher) {
    match value {
        serde_json::Value::Null => 0u8.hash(h),
        serde_json::Value::Bool(b) => {
            1u8.hash(h);
            b.hash(h);
        }
        serde_json::Value::Number(n) => {
            2u8.hash(h);
            n.hash(h);
        }
        serde_json::Value::String(s) => {
            3u8.hash(h);
            s.hash(h);
        }
        serde_json::Value::Array(items) => {
            4u8.hash(h);
            items.len().hash(h);
            for item in items {
                hash_json_ordered(item, h);
            }
        }
        serde_json::Value::Object(map) => {
            5u8.hash(h);
            hash_json_map_ordered(map, h);
        }
    }
}

fn hash_json_map_ordered(map: &serde_json::Map<String, serde_json::Value>, h: &mut impl Hasher) {
    map.len().hash(h);
    for (k, v) in map {
        k.hash(h);
        hash_json_ordered(v, h);
    }
}

fn hash_content(content: &Content, h: &mut impl Hasher) {
    match content {
        Content::Text(text) => {
            0u8.hash(h);
            text.as_str().hash(h);
        }
        Content::Parts(parts) => {
            1u8.hash(h);
            parts.len().hash(h);
            for part in parts {
                hash_content_part(part, h);
            }
        }
    }
}

fn hash_content_part(part: &ContentPart, h: &mut impl Hasher) {
    std::mem::discriminant(part).hash(h);
    match part {
        ContentPart::Text(s, meta) => {
            s.hash(h);
            match meta {
                None => 0u8.hash(h),
                Some(map) => {
                    1u8.hash(h);
                    hash_json_map_ordered(map, h);
                }
            }
        }
        ContentPart::Image(src) => {
            std::mem::discriminant(src).hash(h);
            match src {
                ImageSource::Base64 { data, mime_type, width, height } => {
                    mime_type.hash(h);
                    width.hash(h);
                    height.hash(h);
                    data.hash(h);
                }
                ImageSource::Url(u) => u.hash(h),
                ImageSource::FileId(id) => id.hash(h),
            }
        }
        ContentPart::File { source, mime_type, filename, text } => {
            std::mem::discriminant(source).hash(h);
            match source {
                BinarySource::Base64(data) => data.hash(h),
                BinarySource::AttachmentRef(reference) => reference.hash(h),
            }
            mime_type.hash(h);
            filename.hash(h);
            text.as_ref().map(|t| t.kind.as_deref()).hash(h);
        }
        ContentPart::Document { source, title } => {
            std::mem::discriminant(source).hash(h);
            match source {
                DocumentSource::Base64 { media_type, data } => {
                    media_type.hash(h);
                    data.hash(h);
                }
                DocumentSource::Text { media_type, data } => {
                    media_type.hash(h);
                    data.hash(h);
                }
                DocumentSource::Content(v) => hash_json_ordered(v, h),
            }
            title.hash(h);
        }
    }
}

/// Fingerprint of a `(Compactor, transcript)` pair used to avoid redundant
/// `Compactor::prepare` calls on unchanged messages within a request.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct PreparedTranscriptKey {
    compactor_ptr: usize,
    len: usize,
    digest: u64,
}

impl PreparedTranscriptKey {
    pub(crate) fn of(compactor: &dyn Compactor, messages: &[AgentMessage]) -> Self {
        let mut h = DefaultHasher::new();
        messages.len().hash(&mut h);
        for m in messages {
            std::mem::discriminant(&m.role()).hash(&mut h);
            m.source.as_ref().map(std::mem::discriminant).hash(&mut h);
            m.tool_kind.as_ref().map(std::mem::discriminant).hash(&mut h);
            m.message_id.as_deref().hash(&mut h);
            m.tool_call_id().hash(&mut h);
            m.message.is_error.hash(&mut h);
            m.message.stored_parts.hash(&mut h);
            m.tool_calls().len().hash(&mut h);
            for call in m.tool_calls() {
                call.id.hash(&mut h);
                call.name.hash(&mut h);
                call.native_type.as_deref().hash(&mut h);
                hash_json_ordered(&call.arguments, &mut h);
            }
            for opt in [&m.message.thinking_blocks, &m.message.assistant_blocks, &m.message.native_tool_search, &m.message.gemini_metadata] {
                match opt {
                    None => 0u8.hash(&mut h),
                    Some(v) => {
                        1u8.hash(&mut h);
                        hash_json_ordered(v, &mut h);
                    }
                }
            }
            let replays = m.message.provider_replay();
            replays.len().hash(&mut h);
            for replay in replays {
                replay.owner.as_str().hash(&mut h);
                hash_json_ordered(&replay.items, &mut h);
            }
            hash_content(&m.message.content, &mut h);
        }
        Self { compactor_ptr: (compactor as *const dyn Compactor as *const ()).addr(), len: messages.len(), digest: h.finish() }
    }
}

/// Memo key for a negative (`false`) `Compactor::reduces` dry-run on the current transcript.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct IrreducibleCompactKey {
    transcript: PreparedTranscriptKey,
    budget_tokens: u64,
    trigger: CompactTrigger,
    tail_reminder: Option<String>,
}

impl IrreducibleCompactKey {
    pub(super) fn of(compactor: &dyn Compactor, messages: &[AgentMessage], budget_tokens: u64, trigger: CompactTrigger, tail_reminder: Option<&str>) -> Self {
        Self { transcript: PreparedTranscriptKey::of(compactor, messages), budget_tokens, trigger, tail_reminder: tail_reminder.map(str::to_owned) }
    }
}

pub(super) async fn eval_reduces_memo(
    memo: &mut Option<IrreducibleCompactKey>,
    prepared: &mut Option<PreparedTranscriptKey>,
    compactor: &dyn Compactor,
    messages: &[AgentMessage],
    budget_tokens: u64,
    trigger: CompactTrigger,
    tail_reminder: Option<&str>,
) -> bool {
    let key = compactor.can_memoize_irreducible().then(|| IrreducibleCompactKey::of(compactor, messages, budget_tokens, trigger.clone(), tail_reminder));
    if let Some(key) = &key
        && memo.as_ref() == Some(key)
    {
        return false;
    }
    let request = CompactRequest {
        messages,
        budget_tokens,
        trigger,
        require_reduction: true,
        reference_latest_attachments: false,
        active_turn: true,
        latest_user_prefix: "",
        tail_reminder,
        spent: None,
    };
    match compactor.reduces_checked(&request).await {
        Ok(true) => {
            *memo = None;
            true
        }
        Ok(false) => {
            *memo = key;
            false
        }
        Err(()) => {
            *memo = None;
            *prepared = None;
            false
        }
    }
}

#[cfg(test)]
mod memo_tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use async_trait::async_trait;
    use mixdog_core_api::domain::provider::ToolCall;
    use serde_json::Map;
    use serde_json::Value;
    use serde_json::json;

    use super::*;
    use crate::env::CompactError;
    use crate::env::CompactOutput;

    struct DummyCompactor {
        memoizable: bool,
        calls: AtomicUsize,
        outcomes: Mutex<VecDeque<Result<bool, ()>>>,
    }

    impl DummyCompactor {
        fn new(memoizable: bool, outcomes: Vec<Result<bool, ()>>) -> Self {
            Self { memoizable, calls: AtomicUsize::new(0), outcomes: Mutex::new(outcomes.into()) }
        }
    }

    #[async_trait]
    impl Compactor for DummyCompactor {
        fn estimate_tokens(&self, _messages: &[AgentMessage]) -> u64 {
            100
        }

        fn can_memoize_irreducible(&self) -> bool {
            self.memoizable
        }

        async fn reduces(&self, request: &CompactRequest<'_>) -> bool {
            self.reduces_checked(request).await.unwrap_or(false)
        }

        async fn reduces_checked(&self, _request: &CompactRequest<'_>) -> Result<bool, ()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.outcomes.lock().unwrap().pop_front().unwrap_or(Ok(false))
        }

        async fn compact(&self, _request: CompactRequest<'_>) -> Result<CompactOutput, CompactError> {
            Err(CompactError::Failed("unused".into()))
        }
    }

    #[test]
    fn prepared_transcript_key_detects_tool_arg_and_media_identity_changes() {
        let compactor = DummyCompactor::new(true, Vec::new());

        let mut ab = Map::new();
        ab.insert("a".into(), json!(1));
        ab.insert("b".into(), json!(2));
        let mut ba = Map::new();
        ba.insert("b".into(), json!(2));
        ba.insert("a".into(), json!(1));

        let m_ab =
            vec![AgentMessage::assistant("run", vec![ToolCall { id: "c1".into(), name: "read".into(), arguments: Value::Object(ab), native_type: None }])];
        let m_ba =
            vec![AgentMessage::assistant("run", vec![ToolCall { id: "c1".into(), name: "read".into(), arguments: Value::Object(ba), native_type: None }])];
        let m_arg2 = vec![AgentMessage::assistant(
            "run",
            vec![ToolCall { id: "c1".into(), name: "read".into(), arguments: json!({"a": 1, "b": 3}), native_type: None }],
        )];
        assert_ne!(PreparedTranscriptKey::of(&compactor, &m_ab), PreparedTranscriptKey::of(&compactor, &m_ba));
        assert_ne!(PreparedTranscriptKey::of(&compactor, &m_ab), PreparedTranscriptKey::of(&compactor, &m_arg2));

        let img1 = vec![AgentMessage::user_content(Content::Parts(vec![ContentPart::Image(ImageSource::Url("https://a.test/1.png".into()))]))];
        let img2 = vec![AgentMessage::user_content(Content::Parts(vec![ContentPart::Image(ImageSource::Url("https://a.test/2.png".into()))]))];
        assert_ne!(PreparedTranscriptKey::of(&compactor, &img1), PreparedTranscriptKey::of(&compactor, &img2));

        let file1 = vec![AgentMessage::user_content(Content::Parts(vec![ContentPart::File {
            source: BinarySource::AttachmentRef("att-1".into()),
            mime_type: "application/pdf".into(),
            filename: Some("doc.pdf".into()),
            text: None,
        }]))];
        let file2 = vec![AgentMessage::user_content(Content::Parts(vec![ContentPart::File {
            source: BinarySource::AttachmentRef("att-2".into()),
            mime_type: "application/pdf".into(),
            filename: Some("doc.pdf".into()),
            text: None,
        }]))];
        assert_ne!(PreparedTranscriptKey::of(&compactor, &file1), PreparedTranscriptKey::of(&compactor, &file2));
    }

    #[tokio::test]
    async fn eval_reduces_memo_respects_opt_in_and_never_caches_transient_errors() {
        let msgs = vec![AgentMessage::user("hello")];

        // Non-memoizable compactor (e.g. wrapper with external goal state) is never cached.
        let unmemoizable = DummyCompactor::new(false, vec![Ok(false), Ok(true)]);
        let (mut memo, mut prepared) = (None, None);
        assert!(!eval_reduces_memo(&mut memo, &mut prepared, &unmemoizable, &msgs, 1_000, CompactTrigger::Auto, None).await);
        assert!(memo.is_none());
        assert!(eval_reduces_memo(&mut memo, &mut prepared, &unmemoizable, &msgs, 1_000, CompactTrigger::Auto, None).await);
        assert_eq!(unmemoizable.calls.load(Ordering::SeqCst), 2);

        // Memoizable compactor: transient Err(()) is NOT cached and clears prepared_transcript;
        // subsequent Ok(false) IS cached until messages change.
        let memoizable = DummyCompactor::new(true, vec![Err(()), Ok(false), Ok(true)]);
        let (mut memo, mut prepared) = (None, Some(PreparedTranscriptKey::of(&memoizable, &msgs)));
        assert!(!eval_reduces_memo(&mut memo, &mut prepared, &memoizable, &msgs, 1_000, CompactTrigger::Auto, None).await);
        assert!(memo.is_none(), "transient reduces error must not be cached");
        assert!(prepared.is_none(), "transient reduces error clears prepared key");
        assert_eq!(memoizable.calls.load(Ordering::SeqCst), 1);

        assert!(!eval_reduces_memo(&mut memo, &mut prepared, &memoizable, &msgs, 1_000, CompactTrigger::Auto, None).await);
        assert!(memo.is_some(), "clean Ok(false) is memoized");
        assert_eq!(memoizable.calls.load(Ordering::SeqCst), 2);

        // Repeat on unchanged transcript hits memo without calling reduces_checked again.
        assert!(!eval_reduces_memo(&mut memo, &mut prepared, &memoizable, &msgs, 1_000, CompactTrigger::Auto, None).await);
        assert_eq!(memoizable.calls.load(Ordering::SeqCst), 2);

        // Changing the transcript invalidates the memo.
        let mut msgs2 = msgs.clone();
        msgs2.push(AgentMessage::user("more"));
        assert!(eval_reduces_memo(&mut memo, &mut prepared, &memoizable, &msgs2, 1_000, CompactTrigger::Auto, None).await);
        assert_eq!(memoizable.calls.load(Ordering::SeqCst), 3);
    }
}
