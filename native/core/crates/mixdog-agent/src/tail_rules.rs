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

/// A provider id's family, for rules written against the family.
fn provider_family(provider: &str) -> Option<&'static str> {
    matches!(provider, "anthropic-oauth" | "anthropic").then_some("anthropic")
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

/// `anthropic/claude-opus-5.5`, `claude-opus-5-5-20260101`,
/// `us.anthropic.claude-opus-5-5-v1:0`, `claude-opus-5-5-thinking` →
/// `claude-opus-5-5`.
pub fn model_family_id(model: &str) -> String {
    let folded = crate::text_only::js_trim(model).to_lowercase().replace('.', "-");
    let id = match folded.find("claude-") {
        Some(at) => &folded[at..],
        None => &folded[folded.rfind('/').map_or(0, |i| i + 1)..],
    };
    let folds = &*FOLDS;
    let mut id = id.to_owned();
    for fold in [&folds.at_date, &folds.bedrock, &folds.variant, &folds.version, &folds.date, &folds.thinking] {
        id = fold.replace(&id, "").into_owned();
    }
    id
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

fn matches_tags<S: AsRef<str>>(provider: &[S], model_tags: &[S], language: &[S], role: &[S], context: &TailContext, model: &str) -> bool {
    let family = provider_family(&context.provider);
    if !provider.is_empty() && !provider.iter().any(|p| p.as_ref() == context.provider || family == Some(p.as_ref())) {
        return false;
    }
    if !model_tags.is_empty() {
        let model_family = model_family_id(model);
        if !model_tags.iter().any(|m| {
            let tag = m.as_ref();
            tag == model_family || {
                let tag_family = model_family_id(tag);
                !tag_family.is_empty() && tag_family == model_family
            }
        }) {
            return false;
        }
    }
    if !language.is_empty() && !context.language.as_ref().is_some_and(|l| language.iter().any(|tag| tag.as_ref() == l.id)) {
        return false;
    }
    role.is_empty() || role.iter().any(|tag| context.role.matches_tag(tag.as_ref()))
}

fn rule_matches(rule: &TailRule, context: &TailContext, model: &str) -> bool {
    matches_tags(rule.provider, rule.model, rule.language, rule.role, context, model)
}

/// The joined text of every matching rule wrapped as one system-reminder, or
/// `None` (`matchTailReminder`).
pub fn match_tail_reminder(context: &TailContext, model: &str, rules: &[TailRule]) -> Option<String> {
    let name = context.language.as_ref().map_or("", |l| l.name.as_str());
    let texts: Vec<String> = rules.iter().filter(|rule| rule_matches(rule, context, model)).map(|rule| rule.text.replace("{language}", name)).collect();
    (!texts.is_empty()).then(|| format!("<system-reminder>{}</system-reminder>", texts.join("\n")))
}

/// Every matching owned rule in input order with `{language}` substituted.
pub fn match_owned_tail_reminders(context: &TailContext, model: &str, rules: &[OwnedTailRule]) -> Vec<MatchedTailReminder> {
    let name = context.language.as_ref().map_or("", |l| l.name.as_str());
    rules
        .iter()
        .filter(|rule| !rule.text.is_empty() && matches_tags(&rule.provider, &rule.model, &rule.language, &rule.role, context, model))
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
    fn text(&self, model: &str) -> Option<String> {
        match_tail_reminder(&self.context, model, self.rules)
    }
}

/// Tail reminder source backed by dynamically loaded [`OwnedTailRule`]s.
pub struct DynamicTailReminder {
    pub context: TailContext,
    pub rules: Vec<OwnedTailRule>,
}

impl TailReminder for DynamicTailReminder {
    fn text(&self, model: &str) -> Option<String> {
        match_owned_tail_reminder(&self.context, model, &self.rules)
    }
}
