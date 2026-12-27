//! The route resolver for image input lives in the leaf crate (`mixdog_image_egress::route`), where the transport-facing
//! types of every crate can name it; this module keeps its golden fixtures next to the provider families that report facts.

pub use mixdog_image_egress::route::{RouteFacts, Vision, WireBranch, resolve};

#[cfg(test)]
mod tests {
    use super::*;
    use mixdog_image_egress::Column;

    fn facts(branch: WireBranch, model: &str, vision: Vision) -> RouteFacts {
        RouteFacts { endpoint: "ep".into(), account: "acct".into(), model: model.into(), branch, operation: "send".into(), capability_revision: 1, vision }
    }

    #[test]
    fn golden_branch_to_column() {
        let cases = [
            (WireBranch::GeminiNative, Column::Gemini),
            (WireBranch::VertexGemini, Column::Gemini),
            (WireBranch::VertexClaude, Column::Messages),
            (WireBranch::VertexMaas, Column::Chat),
            (WireBranch::AnthropicMessages, Column::Messages),
            (WireBranch::OpenAiResponses, Column::Responses),
            (WireBranch::CompatChat, Column::Chat),
            (WireBranch::InlineOnly, Column::Inline),
            (WireBranch::MediaInline, Column::Inline),
        ];
        for (branch, column) in cases {
            let plan = resolve(&facts(branch, "m", Vision::Yes));
            assert_eq!(plan.policy().column, column, "{branch:?}");
            assert_eq!(plan.route().wire_branch, branch.name());
        }
    }

    #[test]
    fn unknown_route_local_without_vision_and_no_vision_models_take_nothing() {
        for f in [
            facts(WireBranch::Unknown, "m", Vision::Yes),
            RouteFacts::undeclared("ep", "m"),
            facts(WireBranch::Local, "llama", Vision::No),
            facts(WireBranch::CompatChat, "text-only", Vision::No),
        ] {
            let plan = resolve(&f);
            assert!(!plan.policy().vision, "{f:?}");
            assert_eq!(plan.policy().column, Column::None);
        }
        assert!(resolve(&facts(WireBranch::Local, "llava", Vision::Yes)).policy().vision);
    }
}
