//! What an agent session is taken to see.

use super::*;

/// A picture steered in after the turn fell back to another model is sized for that one.
#[tokio::test]
async fn a_picture_steered_in_after_a_fallback_is_sized_for_the_model_it_goes_to() {
    struct Moving(Mutex<Option<mixdog_store::schema::record::Header>>);
    #[async_trait]
    impl RunParts for Moving {
        async fn assemble(&self, _: AssembleInput<'_>) -> Result<Assembled, TurnError> {
            unreachable!("not called")
        }
        async fn reconcile_turn(
            &self,
            _: &ThreadId,
            header: mixdog_store::schema::record::Header,
            _: bool,
        ) -> Result<mixdog_store::schema::record::Header, TurnError> {
            Ok(header)
        }
        fn live_header(&self, _: &ThreadId) -> Option<mixdog_store::schema::record::Header> {
            lock(&self.0).clone()
        }
        async fn size_pictures(&self, _: &ThreadId, provider: &str, model: &str, content: &mut Value) {
            content[0]["for"] = json!([provider, model]);
        }
    }
    let parts = Arc::new(Moving(Mutex::new(None)));
    let pictures = super::super::RunPictures {
        parts: parts.clone(),
        thread: ThreadId::from("t"),
        provider: "openai".into(),
        model: "gpt-5.6-sol".into(),
        cancel: Default::default(),
    };
    let picture = json!([{ "type": "image" }]);
    assert_eq!(pictures.sized(&picture).await[0]["for"], json!(["openai", "gpt-5.6-sol"]));
    *lock(&parts.0) = json!({ "provider": "anthropic", "model": "claude-opus-5-6" }).as_object().cloned();
    assert_eq!(pictures.sized(&picture).await[0]["for"], json!(["anthropic", "claude-opus-5-6"]));
}

/// Defect caught: `outside.rs` previously drove `read` image-vs-OCR vision from the static catalog `BoundVision`
/// while ACP image delivery checked `promptCapabilities.image`, causing `IMAGE_OMITTED_UNSUPPORTED` on mismatch.
/// `OutsideSessionVision` prefers live `OutsideAgents::supports_images`, then live/persisted `acpSession.images`,
/// and falls back to the catalog `ModelVision` only when neither is present.
#[test]
fn outside_session_vision_prefers_acp_prompt_capabilities_over_catalog_fallback() {
    use mixdog_agent::env::ModelVision;

    struct ConstVision(bool);
    impl ModelVision for ConstVision {
        fn sees_images(&self, _provider: &str, _model: &str) -> bool {
            self.0
        }
    }

    struct VisionAgent(Option<bool>);
    #[async_trait]
    impl OutsideAgents for VisionAgent {
        fn serves(&self, _header: &mixdog_store::schema::record::Header) -> bool {
            true
        }
        fn supports_images(&self, _thread: &ThreadId, _header: &mixdog_store::schema::record::Header) -> Option<bool> {
            self.0
        }
        fn prompts(&self, _input: &Value) -> bool {
            true
        }
        async fn run(&self, _turn: OutsideTurn) -> RunOutcome {
            RunOutcome::Interrupted
        }
        async fn unrun(&self, _thread: &ThreadId, _why: &str) {}
        fn loop_turn(&self, _thread: &ThreadId, _header: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
            None
        }
    }

    struct LiveHeaderParts(Mutex<Option<mixdog_store::schema::record::Header>>);
    #[async_trait]
    impl RunParts for LiveHeaderParts {
        async fn assemble(&self, _: AssembleInput<'_>) -> Result<Assembled, TurnError> {
            unreachable!("not called")
        }
        async fn reconcile_turn(
            &self,
            _: &ThreadId,
            header: mixdog_store::schema::record::Header,
            _: bool,
        ) -> Result<mixdog_store::schema::record::Header, TurnError> {
            Ok(header)
        }
        fn live_header(&self, _: &ThreadId) -> Option<mixdog_store::schema::record::Header> {
            lock(&self.0).clone()
        }
    }

    let thread = ThreadId::from("thr-vision");
    let parts = Arc::new(LiveHeaderParts(Mutex::new(None)));

    // 1. Live `OutsideAgents::supports_images(false)` overrides a catalog fallback that says `true`.
    let v = super::super::outside::OutsideSessionVision {
        agents: Arc::new(VisionAgent(Some(false))),
        parts: parts.clone(),
        thread: thread.clone(),
        header: mixdog_store::schema::record::Header::new(),
        fallback: Arc::new(ConstVision(true)),
    };
    assert!(!v.sees_images("antigravity", "gemini-2.5-pro"));

    // 2. When `supports_images` is `None`, live `header["acpSession"]["images"]` (written when ACP opens)
    //    overrides the catalog fallback dynamically.
    let v_live = super::super::outside::OutsideSessionVision {
        agents: Arc::new(VisionAgent(None)),
        parts: parts.clone(),
        thread: thread.clone(),
        header: mixdog_store::schema::record::Header::new(),
        fallback: Arc::new(ConstVision(true)),
    };
    assert!(v_live.sees_images("antigravity", "gemini-2.5-pro"), "falls back to catalog when no ACP capability yet");
    let mut live_hdr = mixdog_store::schema::record::Header::new();
    live_hdr
        .insert(mixdog_core_session::session::turn_ops::AGENT_SESSION.to_owned(), json!({ "agent": "antigravity-cli", "sessionId": "s1", "images": false }));
    *lock(&parts.0) = Some(live_hdr);
    assert!(!v_live.sees_images("antigravity", "gemini-2.5-pro"), "live acpSession.images=false must override catalog=true");

    // 3. `acpSession.images=true` overrides catalog=false.
    let mut live_hdr_true = mixdog_store::schema::record::Header::new();
    live_hdr_true
        .insert(mixdog_core_session::session::turn_ops::AGENT_SESSION.to_owned(), json!({ "agent": "antigravity-cli", "sessionId": "s1", "images": true }));
    *lock(&parts.0) = Some(live_hdr_true);
    let v_true = super::super::outside::OutsideSessionVision {
        agents: Arc::new(VisionAgent(None)),
        parts: parts.clone(),
        thread,
        header: mixdog_store::schema::record::Header::new(),
        fallback: Arc::new(ConstVision(false)),
    };
    assert!(v_true.sees_images("antigravity", "gpt-oss"), "live acpSession.images=true must override catalog=false");
}
