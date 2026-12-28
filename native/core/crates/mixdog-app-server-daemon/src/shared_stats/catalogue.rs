//! The words a report may hold: the names of the app's own agents, models, plans, extensions and connectors. An [`Id`] can only
//! be one of them, so what the person or a provider named never gets into a report.

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::LazyLock;
use std::sync::PoisonError;
use std::sync::RwLock;

use mixdog_agent::effort::model_key;
use mixdog_ai::catalog::priced_variant;
use mixdog_core_config::config::hidden_agents::hidden_agent;
use mixdog_core_config::config::hidden_agents::hidden_agents;
use serde::Deserialize;
use serde::Serialize;

/// A name of the built-in catalogues.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct Id(&'static str);

#[cfg(test)]
impl Id {
    pub fn as_str(self) -> &'static str {
        self.0
    }
}

const AGENTS: [&str; 11] =
    ["lead", "web-search", "explore", "maintainer", "worker", "heavy-worker", "reviewer", "advisor", "security", "front-worker", "writer"];
const EXTENSIONS: [&str; 11] = ["git", "memory", "browser", "computer", "office", "media", "tidy", "localProvider", "autoEffort", "visualize", "voice"];
/// The subscriptions, by the provider ids they are signed in under. The statistics are of these five alone: OpenCode Go,
/// Command Code, MiMo, Cursor and Devin are left out.
const SUBSCRIPTIONS: [(&str, &str); 7] = [
    ("anthropic-oauth", "anthropic"),
    ("openai-oauth", "openai"),
    ("acp-antigravity", "antigravity"),
    ("acp-antigravity-cli", "antigravity"),
    ("antigravity-oauth", "antigravity"),
    ("grok-oauth", "xai"),
    ("muse-code-oauth", "meta"),
];
pub const API: Id = Id("api");
pub const LOCAL: Id = Id("local");
/// The plan of an account whose plan is not known. The server counts the account, and no plan.
pub const NO_TIER: Id = Id("");
pub const FREE: Id = Id("free");

#[derive(Deserialize)]
struct Plan {
    provider: &'static str,
    told: &'static str,
    tier: Option<&'static str>,
}

/// The plans by the words the app reads for them (the server's `catalogue/tiers.json`); none for a word that names no one plan.
static TIERS: LazyLock<HashMap<(&'static str, String), Option<&'static str>>> = LazyLock::new(|| {
    let plans: Vec<Plan> = serde_json::from_str(include_str!("tiers.json")).expect("the list of plans");
    plans.into_iter().map(|plan| ((plan.provider, word(plan.told)), plan.tier)).collect()
});

fn word(told: &str) -> String {
    told.trim().to_lowercase()
}

/// The public models the server knows (its `catalogue/models.json`, by `scripts/update-models.mjs` there).
static MODELS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| serde_json::from_str(include_str!("models.json")).expect("the list of public models"));
/// Those the server came to know since ([`learn`]).
static NEW_MODELS: RwLock<BTreeSet<&'static str>> = RwLock::new(BTreeSet::new());

#[derive(Deserialize)]
struct Language {
    id: &'static str,
    extensions: Vec<&'static str>,
}

/// The languages by file extension (the server's `catalogue/languages.json`).
static LANGUAGES: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    let languages: Vec<Language> = serde_json::from_str(include_str!("languages.json")).expect("the list of languages");
    languages.into_iter().flat_map(|language| language.extensions.into_iter().map(move |extension| (extension, language.id))).collect()
});
pub const OTHER: Id = Id("other");

fn find(list: &[&'static str], name: &str) -> Option<Id> {
    list.iter().find(|id| **id == name).map(|id| Id(id))
}

pub const MAINTAINER: Id = Id("maintainer");
/// The app's hidden agents that do the Maintainer's work: they run under ids of their own.
static MAINTAINS: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let maintains = |name: &String| hidden_agent(name).is_some_and(|agent| agent["maintKey"] == "memory");
    hidden_agents().into_iter().filter(maintains).collect()
});

pub fn agent(name: &str) -> Option<Id> {
    find(&AGENTS, name).or_else(|| MAINTAINS.contains(name).then_some(MAINTAINER))
}

/// A request that carried no effort ran without one.
pub fn effort(name: &str) -> Option<Id> {
    find(&mixdog_ai::effort::ALL_EFFORT_LEVELS, if name.is_empty() { "none" } else { name })
}

pub fn extension(name: &str) -> Option<Id> {
    find(&EXTENSIONS, name)
}

pub fn connector(name: &str) -> Option<Id> {
    mixdog_mcp::connectors::connector(name).map(|connector| Id(connector.id))
}

/// The subscription of a provider id; every API key, every endpoint of the person's own and every sign-in left out of
/// [`SUBSCRIPTIONS`] is `api`.
pub fn provider(name: &str) -> Id {
    match SUBSCRIPTIONS.iter().find(|(own, _)| *own == name) {
        Some((_, id)) => Id(id),
        None if name == mixdog_core_config::tool_modules::value::LOCAL_PROVIDER_ID => LOCAL,
        None => API,
    }
}

pub fn subscriptions() -> BTreeSet<Id> {
    SUBSCRIPTIONS.iter().map(|(_, id)| Id(id)).collect()
}

/// The provider ids a subscription is signed in under.
pub fn signed_in_as(subscription: Id) -> impl Iterator<Item = &'static str> {
    SUBSCRIPTIONS.iter().filter(move |(_, id)| *id == subscription.0).map(|(own, _)| *own)
}

/// The public model a served one is: by its own name, else without the route, window and date a provider adds to it, else the
/// one it is a [`priced_variant`] of.
pub fn model(provider: &str, name: &str) -> Option<Id> {
    let new = NEW_MODELS.read().unwrap_or_else(PoisonError::into_inner);
    let known = |name: &str| {
        let name = name.to_lowercase();
        MODELS.get(name.as_str()).or_else(|| new.get(name.as_str())).map(|id| Id(id))
    };
    known(name).or_else(|| known(&mixdog_ai::registry::accounting::normalize_served_model_id(name))).or_else(|| known(&priced_variant(provider, name)?.base))
}

/// Whether what served a request of the model with the [`model_key`] `asked` is that model, or a [`priced_variant`] of it.
pub fn is_model(provider: &str, served: &str, asked: &str) -> bool {
    model_key(served) == asked || priced_variant(provider, served).is_some_and(|variant| model_key(&variant.base) == asked)
}

/// Takes the public models a published file names as new, and no others, from here on. The file's signature was checked.
pub fn learn<'a>(models: impl Iterator<Item = &'a str>) {
    let plain = |name: &&str| (1..=100).contains(&name.len()) && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte));
    let mut new = NEW_MODELS.write().unwrap_or_else(PoisonError::into_inner);
    // An `Id` is for good, so a name is kept for good, once; the list is that of 60 days.
    let kept = |name: &str| new.get(name).copied().unwrap_or_else(|| Box::leak(name.to_owned().into_boxed_str()));
    let learned = models.filter(plain).map(|name| kept(&name.to_lowercase())).collect();
    *new = learned;
}

/// The language of the file at `path`, by its extension.
pub fn language(path: &str) -> Id {
    let extension = std::path::Path::new(path).extension().and_then(|extension| extension.to_str()).unwrap_or_default().to_lowercase();
    LANGUAGES.get(extension.as_str()).map_or(OTHER, |id| Id(id))
}

/// A subscription and its plan by their own names, or [`NO_TIER`].
pub fn plan(subscription: &str, tier: &str) -> Option<(Id, Id)> {
    if tier.is_empty() {
        return subscriptions().into_iter().find(|id| id.0 == subscription).map(|id| (id, NO_TIER));
    }
    TIERS.iter().find_map(|((of, _), id)| id.filter(|id| *of == subscription && *id == tier).map(|id| (Id(of), Id(id))))
}

/// The plan a provider told in its own words.
pub fn tier(subscription: Id, told: &str) -> Option<Id> {
    TIERS.get(&(subscription.0, word(told))).copied().flatten().map(Id)
}

/// Says in the PC's log that the provider told a plan by a word that is in no list. Whether it was said now.
pub fn log_unlisted(subscription: Id, told: &str) -> bool {
    let word = word(told);
    !word.is_empty() && !TIERS.contains_key(&(subscription.0, word.clone())) && mixdog_ai::service::oauth_usage::log_unlisted_plan(subscription.0, &word)
}
