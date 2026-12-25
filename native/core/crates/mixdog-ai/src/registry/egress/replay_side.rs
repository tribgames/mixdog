//! Whose recorded reasoning a request carries: only what its own side can read. A side is the provider the turn was served by (a
//! provider id is one account kind: `openai` is the API key, `openai-oauth` the ChatGPT sign-in, each gateway its own) and the
//! model family that wrote it. Signed thinking, encrypted reasoning and thought signatures are readable to that side alone, and
//! any other one may refuse the whole request for them. A turn of another side goes as its visible text and tool calls.
//!
//! Which models of one family read each other is the server's to say: it drops what it cannot use and keeps the rest.

use std::sync::Arc;

use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderReplay;
use mixdog_core_api::domain::provider::Role;

/// The leading word of a model's own name: `claude` of `anthropic/claude-opus-5-5`, `gpt` of `gpt-5.6-sol`.
fn family(model: &str) -> String {
    let name = model.rsplit('/').next().unwrap_or(model);
    name.chars().take_while(char::is_ascii_alphabetic).collect::<String>().to_ascii_lowercase()
}

/// Whether a request to `provider` for `model` carries the encrypted reasoning `message` recorded.
pub fn carries_encrypted(message: &Message, provider: &str, model: &str) -> bool {
    matches!(reads(message, provider, &family(model)), Reads::All)
}

enum Reads {
    All,
    /// The provider's plain reasoning text, not what one family signed or encrypted.
    Plain,
    Nothing,
}

fn reads(message: &Message, provider: &str, asked: &str) -> Reads {
    if let Some(served) = &message.served_by {
        return match served.provider == provider {
            true if family(&served.model) == asked => Reads::All,
            true => Reads::Plain,
            false => Reads::Nothing,
        };
    }
    // A turn stored before turns said who served them: only a pooled account's names its provider.
    match &message.account_routing {
        Some(routing) if routing.provider != provider => Reads::Nothing,
        _ => Reads::All,
    }
}

fn holds_recorded_form(message: &Message) -> bool {
    !message.provider_replay().is_empty() || message.assistant_blocks.is_some() || message.thinking_blocks.is_some() || message.gemini_metadata.is_some()
}

fn plain_reasoning(replay: &ProviderReplay) -> Option<ProviderReplay> {
    replay.items.get("reasoningContent")?.as_str()?;
    let mut items = replay.items.clone();
    items.as_object_mut()?.shift_remove("reasoningDetails");
    Some(ProviderReplay { owner: replay.owner.clone(), items })
}

/// `request` without the recorded reasoning `provider` and the asked model cannot read; the same request when there is none.
pub(super) fn settle(provider: &str, mut request: Arc<ModelRequest>) -> Arc<ModelRequest> {
    let asked = family(&request.model);
    let foreign: Vec<(usize, bool)> = request
        .messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.role == Role::Assistant && holds_recorded_form(message))
        .filter_map(|(index, message)| match reads(message, provider, &asked) {
            Reads::All => None,
            Reads::Plain => Some((index, true)),
            Reads::Nothing => Some((index, false)),
        })
        .collect();
    if foreign.is_empty() {
        return request;
    }
    let sent = Arc::make_mut(&mut request);
    for (index, plain) in foreign {
        let message = &mut sent.messages[index];
        let kept: Vec<ProviderReplay> =
            if plain { message.provider_replay().iter().filter_map(|replay| plain_reasoning(replay)).collect() } else { Vec::new() };
        message.clear_recorded_form();
        for replay in kept {
            message.push_replay(replay);
        }
    }
    request
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::AccountRouting;
    use mixdog_core_api::domain::provider::Content;
    use mixdog_core_api::domain::provider::RequestOptions;
    use mixdog_core_api::domain::provider::ServedBy;
    use serde_json::Value;
    use serde_json::json;

    use super::*;

    fn turn(owner: &str, items: Value, served: Option<(&str, &str)>) -> Message {
        let mut message = Message::new(Role::Assistant, Content::Text("answer".to_owned().into()));
        message.push_replay(ProviderReplay { owner: owner.into(), items });
        message.thinking_blocks = Some(json!([{ "type": "thinking", "thinking": "t", "signature": "s" }]));
        message.served_by = served.map(|(provider, model)| ServedBy { provider: provider.into(), model: model.into() });
        message
    }

    fn settled(provider: &str, model: &str, message: Message) -> Message {
        let request = ModelRequest { model: model.into(), messages: vec![message], tools: Vec::new(), options: RequestOptions::default() };
        settle(provider, Arc::new(request)).messages[0].clone()
    }

    fn signed() -> Value {
        json!([{ "type": "thinking", "thinking": "t", "signature": "s" }])
    }

    #[test]
    fn signed_reasoning_goes_back_to_its_own_side_only() {
        let served = Some(("gateway-a", "claude-opus-5-5"));
        let own = turn("anthropic", signed(), served);
        assert_eq!(settled("gateway-a", "anthropic/claude-sonnet-5-5", own.clone()), own, "another model of the family is the server's to judge");
        for (provider, model) in [("gateway-b", "claude-opus-5-5"), ("gateway-a", "minimax-m3")] {
            let sent = settled(provider, model, own.clone());
            assert!(!holds_recorded_form(&sent), "{provider}/{model}");
            assert_eq!(sent.content, own.content);
        }
    }

    #[test]
    fn the_api_key_and_the_sign_in_are_two_sides() {
        let items = json!([{ "type": "reasoning", "encrypted_content": "e" }]);
        let signed_in = turn("openai", items, Some(("openai-oauth", "gpt-5.6-sol")));
        assert!(settled("openai", "gpt-5.6-sol", signed_in.clone()).provider_replay().is_empty());
        assert_eq!(settled("openai-oauth", "gpt-5.5", signed_in.clone()), signed_in);
    }

    #[test]
    fn plain_reasoning_text_outlives_a_change_of_family_on_one_provider() {
        let items = json!({ "reasoningContent": "text", "reasoningDetails": [{ "type": "reasoning.encrypted", "data": "x" }] });
        let recorded = turn("openrouter", items, Some(("openrouter", "deepseek/deepseek-v4")));
        let sent = settled("openrouter", "moonshotai/kimi-k3", recorded);
        assert_eq!(sent.provider_replay()[0].items, json!({ "reasoningContent": "text" }));
        assert_eq!(sent.thinking_blocks, None);
    }

    #[test]
    fn a_turn_that_does_not_say_who_served_it_is_left_as_it_is_unless_its_account_does() {
        let mut stored = turn("anthropic", signed(), None);
        assert_eq!(settled("gateway-b", "claude-opus-5-5", stored.clone()), stored);
        stored.account_routing = Some(AccountRouting { provider: "gateway-a".into(), account_id: "a".into(), session_account_id: None });
        assert!(!holds_recorded_form(&settled("gateway-b", "claude-opus-5-5", stored.clone())));
        assert_eq!(settled("gateway-a", "claude-opus-5-5", stored.clone()), stored);
    }
}
