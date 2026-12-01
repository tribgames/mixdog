//! The published vocabulary of a model: text counted with it is the model's own count of that text, made without a request.

/// The vocabulary OpenAI publishes for the GPT-4o, GPT-4.1, GPT-4.5, GPT-5 and o-series models.
const O200K: &str = "o200k_base";

/// The published vocabulary `model` reads text with on `provider`: OpenAI's own routes alone (a compatible gateway may
/// serve another model under the name), and the model families OpenAI names a vocabulary for. None for any other model:
/// its text stays an estimate.
pub fn vocabulary(provider: &str, model: &str) -> Option<&'static str> {
    if !matches!(provider, "openai" | "openai-oauth") {
        return None;
    }
    let model = model.to_ascii_lowercase();
    // The family's name, then the end or a separator: `o10` is not an `o1`.
    let of = |family: &str| model.strip_prefix(family).is_some_and(|rest| !rest.starts_with(|next: char| next.is_ascii_alphanumeric()));
    ["gpt-4o", "chatgpt-4o", "gpt-4.1", "gpt-4.5", "gpt-5", "o1", "o3", "o4"].into_iter().any(of).then_some(O200K)
}

/// The tokens of `text` in `vocabulary` (one [`vocabulary`] returned). Text alone: no message framing, no rendering of a
/// tool definition, no image.
pub fn count(vocabulary: &str, text: &str) -> u64 {
    tiktoken::get_encoding(vocabulary).map_or(0, |encoding| encoding.count(text) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gpt_model_on_an_openai_route_counts_with_the_published_vocabulary_and_no_other_model_does() {
        for model in ["gpt-5.2-codex", "gpt-5", "GPT-4o-mini", "gpt-4.1", "o3", "o4-mini"] {
            assert_eq!(vocabulary("openai-oauth", model), Some("o200k_base"), "{model}");
            assert_eq!(vocabulary("openai", model), Some("o200k_base"), "{model}");
        }
        // a vocabulary nobody published, another vendor's model, and a GPT name served by another origin
        assert_eq!(vocabulary("openai", "gpt-6"), None);
        assert_eq!(vocabulary("openai", "gpt-50"), None);
        assert_eq!(vocabulary("openai", "o10"), None);
        assert_eq!(vocabulary("anthropic", "claude-haiku-5-5"), None);
        assert_eq!(vocabulary("openrouter", "gpt-5"), None);
        // OpenAI's tokenizer page: "hello world" is two tokens, and the count is not a length
        assert_eq!(count("o200k_base", "hello world"), 2);
        assert_eq!(count("o200k_base", ""), 0);
    }
}
