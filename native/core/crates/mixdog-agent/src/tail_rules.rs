//! Tail reminder rules: short per-model,
//! per-language nudges appended to the very end of an outgoing request, fresh
//! on every request and never stored as a message of their own. The assistant
//! turn a request produces keeps its reminder text (`AgentMessage::turn_reminder`);
//! how a provider places the reminder on the wire (`splitTailReminder`, the
//! `clear_at` system message) is its codec's.

use std::sync::LazyLock;

use regex::Regex;

use crate::env::TailReminder;

/// The session's role in a rule's `role` tag.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TailRole {
    Lead,
    Mixy,
    /// Agent mode (non-Mixy bot).
    Bot,
    /// Agent-owned session (sub-agent / worker).
    Agent,
}

impl TailRole {
    /// Whether a rule's `role` tag matches this session role; legacy `"worker"` maps to `Agent`.
    pub fn matches_tag(self, tag: &str) -> bool {
        match self {
            Self::Lead => tag == "lead",
            Self::Mixy => tag == "mixy",
            Self::Bot => tag == "bot",
            Self::Agent => matches!(tag, "agent" | "worker"),
        }
    }

    /// The tag a rule stores for this role.
    pub fn tag(self) -> &'static str {
        match self {
            Self::Lead => "lead",
            Self::Mixy => "mixy",
            Self::Bot => "bot",
            Self::Agent => "agent",
        }
    }
}

/// The response language block of the session.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TailLanguage {
    pub id: String,
    pub name: String,
}

/// A rule: all given tags must hold, an omitted tag matches anything.
pub struct TailRule {
    pub id: &'static str,
    pub provider: &'static [&'static str],
    pub model: &'static [&'static str],
    pub language: &'static [&'static str],
    pub role: &'static [&'static str],
    /// May use `{language}`.
    pub text: &'static str,
}

/// The built-in rules every session's requests are matched against.
pub const TAIL_REMINDER_RULES: &[TailRule] = &[];

/// Whether a rule's provider tag names `provider`, case-insensitively; `anthropic` also names `anthropic-oauth`.
pub fn provider_tag_matches(tag: &str, provider: &str) -> bool {
    let tag = crate::text_only::js_trim(tag).to_lowercase();
    let provider = crate::text_only::js_trim(provider).to_lowercase();
    tag == provider || (tag == "anthropic" && provider == "anthropic-oauth")
}

struct Folds {
    at_date: Regex,
    bedrock: Regex,
    variant: Regex,
    version: Regex,
    date: Regex,
    thinking: Regex,
}

static FOLDS: LazyLock<Folds> = LazyLock::new(|| {
    let re = |pattern: &str| Regex::new(pattern).expect("fixed pattern");
    Folds {
        at_date: re("@[^\\n\\r\u{2028}\u{2029}]*$"),
        bedrock: re("-v[0-9]+:[0-9]+$"),
        variant: re(":[^/]*$"),
        version: re("-v[0-9]+$"),
        date: re("-[0-9]{8}$"),
        thinking: re("-thinking$"),
    }
});

/// Lower-cased, `.` as `-`, the routing prefix dropped: `anthropic/claude-opus-5.5` → `claude-opus-5-5`.
fn fold_head(model: &str) -> String {
    let folded = crate::text_only::js_trim(model).to_lowercase().replace('.', "-");
    match folded.find("claude-") {
        Some(at) => folded[at..].to_owned(),
        None => folded[folded.rfind('/').map_or(0, |i| i + 1)..].to_owned(),
    }
}

/// `anthropic/claude-opus-5.5`, `claude-opus-5-5-20260101`,
/// `us.anthropic.claude-opus-5-5-v1:0`, `claude-opus-5-5-thinking` →
/// `claude-opus-5-5`.
pub fn model_family_id(model: &str) -> String {
    let folds = &*FOLDS;
    let mut id = fold_head(model);
    for fold in [&folds.at_date, &folds.bedrock, &folds.variant, &folds.version, &folds.date, &folds.thinking] {
        id = fold.replace(&id, "").into_owned();
    }
    id
}

/// Whether a rule's model tag names `model`. A tag with `:` names the raw id (`qwen3:32b`); a trailing `*` makes the
/// tag a prefix (`gpt-6.3*`, `claude-opus*` for a whole family), of the raw id with a `:`, else of the folded id; any
/// other tag names the model family ([`model_family_id`]). Case never matters.
pub fn model_tag_matches(tag: &str, model: &str) -> bool {
    let tag = crate::text_only::js_trim(tag).to_lowercase();
    if tag.contains(':') {
        let raw = crate::text_only::js_trim(model).to_lowercase();
        return match tag.strip_suffix('*') {
            Some(prefix) => raw.starts_with(prefix),
            None => raw == tag,
        };
    }
    let model_family = model_family_id(model);
    if let Some(prefix) = tag.strip_suffix('*') {
        return model_family.starts_with(&fold_head(prefix));
    }
    tag == model_family || {
        let tag_family = model_family_id(&tag);
        !tag_family.is_empty() && tag_family == model_family
    }
}

/// What a rule is matched against.
#[derive(Clone, Debug)]
pub struct TailContext {
    pub provider: String,
    pub language: Option<TailLanguage>,
    pub role: TailRole,
}

/// Owned variant of [`TailRule`] for rules loaded dynamically from `rules/models/*.md`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnedTailRule {
    pub id: String,
    pub label: String,
    pub provider: Vec<String>,
    pub model: Vec<String>,
    pub language: Vec<String>,
    pub role: Vec<String>,
    /// May use `{language}`.
    pub text: String,
}

impl From<&TailRule> for OwnedTailRule {
    fn from(rule: &TailRule) -> Self {
        Self {
            id: rule.id.to_owned(),
            label: rule.id.to_owned(),
            provider: rule.provider.iter().map(|s| (*s).to_owned()).collect(),
            model: rule.model.iter().map(|s| (*s).to_owned()).collect(),
            language: rule.language.iter().map(|s| (*s).to_owned()).collect(),
            role: rule.role.iter().map(|s| (*s).to_owned()).collect(),
            text: rule.text.to_owned(),
        }
    }
}

/// A matched tail rule with `{language}` substituted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchedTailReminder {
    pub id: String,
    pub label: String,
    pub text: String,
}

/// Whether a rule's provider, model and role tags reach a route serving `role` on `provider`'s `model`.
pub fn route_matches<S: AsRef<str>>(provider_tags: &[S], model_tags: &[S], role_tags: &[S], role: TailRole, provider: &str, model: &str) -> bool {
    (provider_tags.is_empty() || provider_tags.iter().any(|tag| provider_tag_matches(tag.as_ref(), provider)))
        && (model_tags.is_empty() || model_tags.iter().any(|tag| model_tag_matches(tag.as_ref(), model)))
        && (role_tags.is_empty() || role_tags.iter().any(|tag| role.matches_tag(tag.as_ref())))
}

fn matches_tags<S: AsRef<str>>(provider: &[S], model_tags: &[S], language: &[S], role: &[S], context: &TailContext, live_provider: &str, model: &str) -> bool {
    route_matches(provider, model_tags, role, context.role, live_provider, model)
        && (language.is_empty() || context.language.as_ref().is_some_and(|l| language.iter().any(|tag| tag.as_ref() == l.id)))
}

fn rule_texts(context: &TailContext, provider: &str, model: &str, rules: &[TailRule]) -> Option<String> {
    let name = context.language.as_ref().map_or("", |l| l.name.as_str());
    let texts: Vec<String> = rules
        .iter()
        .filter(|rule| matches_tags(rule.provider, rule.model, rule.language, rule.role, context, provider, model))
        .map(|rule| rule.text.replace("{language}", name))
        .collect();
    (!texts.is_empty()).then(|| format!("<system-reminder>{}</system-reminder>", texts.join("\n")))
}

/// The joined text of every matching rule wrapped as one system-reminder, or
/// `None` (`matchTailReminder`).
pub fn match_tail_reminder(context: &TailContext, model: &str, rules: &[TailRule]) -> Option<String> {
    rule_texts(context, &context.provider, model, rules)
}

/// Every matching owned rule in input order with `{language}` substituted.
pub fn match_owned_tail_reminders(context: &TailContext, model: &str, rules: &[OwnedTailRule]) -> Vec<MatchedTailReminder> {
    owned_matches(context, &context.provider, model, rules)
}

fn owned_matches(context: &TailContext, provider: &str, model: &str, rules: &[OwnedTailRule]) -> Vec<MatchedTailReminder> {
    let name = context.language.as_ref().map_or("", |l| l.name.as_str());
    rules
        .iter()
        .filter(|rule| !rule.text.is_empty() && matches_tags(&rule.provider, &rule.model, &rule.language, &rule.role, context, provider, model))
        .map(|rule| MatchedTailReminder {
            id: rule.id.clone(),
            label: if rule.label.is_empty() { rule.id.clone() } else { rule.label.clone() },
            text: rule.text.replace("{language}", name),
        })
        .collect()
}

/// Wraps matched reminders in one `<system-reminder>` block, or `None` when empty.
pub fn format_tail_reminders(matched: &[MatchedTailReminder]) -> Option<String> {
    if matched.is_empty() {
        return None;
    }
    let texts: Vec<&str> = matched.iter().map(|item| item.text.as_str()).collect();
    Some(format!("<system-reminder>{}</system-reminder>", texts.join("\n")))
}

/// The joined text of every matching owned rule wrapped as one system-reminder, or `None`.
pub fn match_owned_tail_reminder(context: &TailContext, model: &str, rules: &[OwnedTailRule]) -> Option<String> {
    format_tail_reminders(&match_owned_tail_reminders(context, model, rules))
}

/// The session's tail reminder source: `rules` ([`TAIL_REMINDER_RULES`] for a
/// session) against the session's provider, language and role.
pub struct RuleTailReminder {
    pub context: TailContext,
    pub rules: &'static [TailRule],
}

impl TailReminder for RuleTailReminder {
    fn route_text(&self, provider: Option<&str>, model: &str) -> Option<String> {
        rule_texts(&self.context, provider.unwrap_or(&self.context.provider), model, self.rules)
    }
}

/// Tail reminder source backed by dynamically loaded [`OwnedTailRule`]s.
pub struct DynamicTailReminder {
    pub context: TailContext,
    pub rules: Vec<OwnedTailRule>,
}

impl TailReminder for DynamicTailReminder {
    fn route_text(&self, provider: Option<&str>, model: &str) -> Option<String> {
        format_tail_reminders(&owned_matches(&self.context, provider.unwrap_or(&self.context.provider), model, &self.rules))
    }
}
