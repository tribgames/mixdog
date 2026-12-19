//! The session's tail reminder source.

use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use mixdog_agent::env::TailReminder;
use mixdog_agent::tail_rules::DynamicTailReminder;
use mixdog_agent::tail_rules::OwnedTailRule;
use mixdog_agent::tail_rules::RuleTailReminder;
use mixdog_agent::tail_rules::TAIL_REMINDER_RULES;
use mixdog_agent::tail_rules::TailContext;
use mixdog_agent::tail_rules::TailLanguage;
use mixdog_agent::tail_rules::TailRole;
use mixdog_agent::tail_rules::model_tag_matches;
use mixdog_agent::tail_rules::provider_tag_matches;
use mixdog_agent::tail_rules::route_matches;
use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;
use mixdog_core_base::support::on_lane;
use mixdog_core_config::config::agent_disabled;
use mixdog_core_config::config::agent_routes::route_of;
use mixdog_core_config::config::bot_migration;
use mixdog_core_config::config::harness::HarnessMeta;
use mixdog_core_config::config::harness::ModelRuleSpec;
use mixdog_core_config::config::harness::apply_block_order;
use mixdog_core_config::config::harness::harness_meta_path;
use mixdog_core_config::config::harness::model_rule_slug;
use mixdog_core_config::config::harness::parse_model_rule;
use mixdog_core_config::config::harness::shipped_model_rules_dir;
use mixdog_core_config::config::harness::user_model_rules_dir;
use mixdog_core_config::config::mixy_display_name;
use mixdog_core_config::config::patch::lead_route;
use mixdog_core_domains::domains::instructions::decode_file;
use mixdog_core_prompt::prompt::source_files::FileReads;
use mixdog_core_prompt::prompt::source_files::LiveFiles;
use mixdog_core_prompt::prompt::source_files::PromptFiles;
use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_store::schema::record::Header;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::rules::read_harness_meta_files;
use super::rules_lead::LeadPaths;
use super::rules_lead::build_lead_language;
use super::turn_inputs::read_object;

/// The built-in rules against the session's provider, language and role.
pub fn session_tail_reminder(context: TailContext) -> Arc<dyn TailReminder> {
    Arc::new(RuleTailReminder { context, rules: TAIL_REMINDER_RULES })
}

fn spec_to_owned(id: String, spec: ModelRuleSpec) -> OwnedTailRule {
    OwnedTailRule { id, label: spec.label, provider: spec.provider, model: spec.model, language: spec.language, role: spec.role, text: spec.body }
}

/// Applies built-in fallback seeding, `model/<id>` disable filtering, and `order["model"]` ordering.
pub fn resolve_tail_rules(mut rules: Vec<OwnedTailRule>, meta: &HarnessMeta) -> Vec<OwnedTailRule> {
    let mut seeded = false;
    for builtin in TAIL_REMINDER_RULES {
        if !rules.iter().any(|rule| rule.id == builtin.id) {
            rules.push(OwnedTailRule::from(builtin));
            seeded = true;
        }
    }
    if seeded {
        rules.sort_by(|a, b| a.id.encode_utf16().cmp(b.id.encode_utf16()));
    }
    rules.retain(|rule| !rule.text.is_empty() && !meta.is_block_disabled("model", &rule.id));
    apply_block_order(rules, meta.order.get("model").map(Vec::as_slice), |rule| rule.id.as_str())
}

fn model_rule_slugs(files: &dyn PromptFiles, dir: &Path) -> Vec<String> {
    let Some(entries) = files.entries(dir) else {
        return Vec::new();
    };
    let mut stems = Vec::new();
    for entry in entries {
        if !entry.kind.is_some_and(|kind| kind.file) {
            continue;
        }
        let Ok(name) = entry.name.into_string() else {
            continue;
        };
        if let Some(stem) = name.strip_suffix(".md")
            && model_rule_slug(stem).as_deref() == Some(stem)
        {
            stems.push(stem.to_owned());
        }
    }
    stems
}

fn union_model_rule_slugs(files: &dyn PromptFiles, shipped_rules: &Path, data_dir: &Path) -> Vec<String> {
    let mut ids: BTreeSet<String> = model_rule_slugs(files, &shipped_model_rules_dir(shipped_rules)).into_iter().collect();
    ids.extend(model_rule_slugs(files, &user_model_rules_dir(data_dir)));
    let mut out: Vec<String> = ids.into_iter().collect();
    out.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    out
}

/// Prewarms `harness.json` and shipped/user `rules/models/*.md` into `files` so snapshot assembly has no gap.
pub fn read_model_rule_files(files: &dyn PromptFiles, plugin_root: &Path, data_dir: &Path) {
    files.read(&harness_meta_path(data_dir));
    let shipped_rules = plugin_root.join("rules");
    let shipped_dir = shipped_model_rules_dir(&shipped_rules);
    let user_dir = user_model_rules_dir(data_dir);
    for slug in union_model_rule_slugs(files, &shipped_rules, data_dir) {
        let name = format!("{slug}.md");
        files.read(&user_dir.join(&name));
        files.read(&shipped_dir.join(&name));
    }
}

/// Loads shipped, overridden, and custom model rules through `files` with `harness.json` filtering and order.
pub fn load_tail_rules_files(files: &dyn PromptFiles, shipped_rules: &Path, data_dir: &Path) -> Vec<OwnedTailRule> {
    let meta = read_harness_meta_files(files, data_dir);
    let shipped_dir = shipped_model_rules_dir(shipped_rules);
    let user_dir = user_model_rules_dir(data_dir);
    let mut rules = Vec::new();
    for slug in union_model_rule_slugs(files, shipped_rules, data_dir) {
        let name = format!("{slug}.md");
        let usable = |path: &Path| {
            let raw = decode_file(&files.read(path)?).ok()?;
            let spec = parse_model_rule(&raw, &slug);
            (!spec.body.is_empty()).then_some(spec)
        };
        let user_spec = usable(&user_dir.join(&name));
        let shipped_spec = usable(&shipped_dir.join(&name));
        if let Some(spec) = user_spec.or(shipped_spec) {
            rules.push(spec_to_owned(slug, spec));
        }
    }
    resolve_tail_rules(rules, &meta)
}

/// Builds a [`TailReminder`] from already-resolved rules with zero filesystem I/O.
pub fn tail_reminder_from_rules(context: TailContext, rules: Vec<OwnedTailRule>) -> Arc<dyn TailReminder> {
    Arc::new(DynamicTailReminder { context, rules })
}

/// Loads shipped, overridden, and custom model rules on `lane` through a [`FileReads`] snapshot
/// so no synchronous filesystem I/O runs on the async runtime worker.
pub async fn load_tail_rules_async(lane: InteractiveIo, plugin_root: PathBuf, data_dir: PathBuf) -> Result<Vec<OwnedTailRule>, String> {
    on_lane(lane, &CancellationToken::new(), move |in_lane| {
        let reads = FileReads::new(in_lane);
        read_model_rule_files(&reads, &plugin_root, &data_dir);
        let snapshot = reads.snapshot();
        load_tail_rules_files(&snapshot, &plugin_root.join("rules"), &data_dir)
    })
    .await
    .map_err(|error| format!("could not load model tail rules: {error:?}"))
}

/// Dynamically loads tail rules on `lane` and returns an in-memory [`TailReminder`], falling back
/// to the compiled built-in rules if the lane job cannot run.
pub async fn dynamic_session_tail_reminder_async(lane: InteractiveIo, context: TailContext, plugin_root: PathBuf, data_dir: PathBuf) -> Arc<dyn TailReminder> {
    let rules = match load_tail_rules_async(lane, plugin_root, data_dir).await {
        Ok(rules) => rules,
        Err(error) => {
            tracing::warn!(%error, "could not load model tail rules; using compiled defaults");
            resolve_tail_rules(Vec::new(), &HarnessMeta::default())
        }
    };
    tail_reminder_from_rules(context, rules)
}

/// The role is `agent` for an agent-owned session, `mixy` for Mixy's agent-mode session, `bot` for any other agent-mode
/// session, else `lead`. A header with no `responseLanguage` record reads `config_language`, called only then; a recorded
/// `null` is a recorded "no language".
pub fn tail_context(header: &Header, config_language: impl FnOnce() -> Option<(String, String)>) -> TailContext {
    let text = |key: &str| header.get(key).and_then(Value::as_str).unwrap_or_default();
    let language = match header.get("responseLanguage") {
        Some(Value::Object(language)) => {
            let part = |key: &str| language.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            Some(TailLanguage { id: part("id"), name: part("name") })
        }
        Some(_) => None,
        None => config_language().map(|(id, name)| TailLanguage { id, name }),
    };
    let role = if mixdog_store::agent_mode::is_agent_owner(header) {
        TailRole::Agent
    } else if text("sessionMode") == "agent" {
        if text("agent") == MIXY_AGENT_ID { TailRole::Mixy } else { TailRole::Bot }
    } else {
        TailRole::Lead
    };
    TailContext { provider: text("provider").to_owned(), language, role }
}

/// Effective response language of a configured route when previewing language-filtered rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RouteLanguage {
    /// Resolved profile response language id (e.g. `"ko"`, `"en"`).
    Known(String),
    /// The route records `responseLanguage: null` at runtime (delegated `agent` sessions), so language-filtered rules do not fire.
    None,
    /// The route's response language could not be resolved (e.g. `"system"` on an unrecognized locale): no language-filtered rule fires.
    #[default]
    Unknown,
}

/// A configured route a model rule can reach (`instructions/previewModelRuleMatches`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleRoute {
    pub role: TailRole,
    pub agent_id: Option<String>,
    pub name: Option<String>,
    pub fallback: bool,
    pub provider: String,
    pub model: String,
    pub language: RouteLanguage,
}

/// Resolves the profile response language id (`build_lead_language`), or `None` when unresolved.
pub fn profile_response_language(plugin_root: &Path, data_dir: &Path, config: &Value, system_locale: &str) -> Option<String> {
    let paths = LeadPaths { plugin_root, data_dir, config: Some(config), files: &LiveFiles };
    build_lead_language(&paths, system_locale).map(|(id, _)| id)
}

/// The route itself, then each entry of its fallback chain, all serving `role`.
fn push_route(routes: &mut Vec<RuleRoute>, role: TailRole, agent_id: Option<&str>, name: Option<&str>, language: &RouteLanguage, route: &Value) {
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(|s| mixdog_js::js_trim(s).to_owned()).filter(|s| !s.is_empty());
    let mut push = |fallback: bool, value: &Value| {
        if let (Some(provider), Some(model)) = (text(value, "provider"), text(value, "model")) {
            routes.push(RuleRoute {
                role,
                agent_id: agent_id.map(str::to_owned),
                name: name.map(str::to_owned),
                fallback,
                provider,
                model,
                language: language.clone(),
            });
        }
    };
    push(false, route);
    for fallback in route.get("fallbacks").and_then(Value::as_array).into_iter().flatten() {
        push(true, fallback);
    }
}

/// The routes the sessions of this install run on: the Lead's default route, each enabled agent's, Mixy's and each
/// enabled bot's (from the bot store once the split ran, else from the config), each followed by its fallback chain.
#[allow(clippy::disallowed_methods, reason = "body of an interactive-io lane job")]
pub fn configured_rule_routes(lane: &InLane<InteractiveIo>, agent: &Map<String, Value>, data_dir: &Path, profile_language: Option<&str>) -> Vec<RuleRoute> {
    let lead_language = profile_language.map(|id| RouteLanguage::Known(id.to_owned())).unwrap_or(RouteLanguage::Unknown);
    let mut routes = Vec::new();
    if let Some(lead) = lead_route(agent) {
        push_route(&mut routes, TailRole::Lead, None, None, &lead_language, &lead);
    }
    let store = bot_migration(lane, data_dir).is_some();
    let bots_dir = data_dir.join("bots");
    for (id, candidate) in agent.get("agents").and_then(Value::as_object).into_iter().flatten() {
        if agent_disabled(agent, id) || (store && (id == MIXY_AGENT_ID || bots_dir.join(id).is_dir())) {
            continue;
        }
        let Some(route) = route_of(agent, candidate) else { continue };
        if id == MIXY_AGENT_ID {
            let name = mixy_display_name(lane, data_dir);
            push_route(&mut routes, TailRole::Mixy, Some("mixy"), (!name.is_empty()).then_some(name.as_str()), &lead_language, &route);
        } else {
            push_route(&mut routes, TailRole::Agent, Some(id), None, &RouteLanguage::None, &route);
        }
    }
    if !store {
        return routes;
    }
    let mut bots: Vec<String> = std::fs::read_dir(&bots_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|id| !id.starts_with('.'))
        .collect();
    bots.sort();
    for id in bots {
        let Some(manifest) = read_object(&bots_dir.join(&id).join("agent.json")) else { continue };
        let Some(route) = manifest.get("route") else { continue };
        if id == "mixy" {
            let name = mixy_display_name(lane, data_dir);
            push_route(&mut routes, TailRole::Mixy, Some("mixy"), (!name.is_empty()).then_some(name.as_str()), &lead_language, route);
        } else if !agent_disabled(agent, &id) {
            let name = manifest.get("name").and_then(Value::as_str).map(mixdog_js::js_trim).filter(|name| !name.is_empty());
            push_route(&mut routes, TailRole::Bot, Some(&id), name, &lead_language, route);
        }
    }
    routes
}

/// The tags of a model rule being edited; an empty list matches anything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelRuleQuery {
    pub provider: Vec<String>,
    pub model: Vec<String>,
    pub role: Vec<String>,
    pub language: Vec<String>,
}

/// The providers and models known to the picker for stale-tag checks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownCatalog {
    pub providers: Vec<String>,
    pub models: Vec<(String, String)>,
    /// Providers with an authoritative listing (`ProviderStatus::Ok`).
    pub listed_providers: Vec<String>,
    /// Active providers whose listing is missing, stale, or not yet fetched.
    pub unlisted_providers: Vec<String>,
}

/// `{ routes, count, staleProviders, staleModels }`: the `routes` the query's tags reach, matched as a request's tail
/// reminder is. A provider tag matching no known provider is stale. A model tag (exact, `*` prefix, or `:` raw id) is
/// judged with [`model_tag_matches`] and flagged stale only when every active in-scope provider has an authoritative
/// listing (or no known provider is in scope) and no known model matches it.
pub fn model_rule_matches(query: &ModelRuleQuery, routes: &[RuleRoute], catalog: &KnownCatalog) -> Value {
    // As at runtime, a language-filtered rule reaches only a route whose response language is known and listed.
    let language_state = |route: &RuleRoute| -> Option<bool> {
        if query.language.is_empty() {
            return Some(route.language == RouteLanguage::Unknown);
        }
        match &route.language {
            RouteLanguage::Known(id) => query.language.iter().any(|tag| tag == id).then_some(false),
            RouteLanguage::None | RouteLanguage::Unknown => None,
        }
    };
    let reached: Vec<Value> = routes
        .iter()
        .filter_map(|route| {
            if !route_matches(&query.provider, &query.model, &query.role, route.role, &route.provider, &route.model) {
                return None;
            }
            let language_unknown = language_state(route)?;
            let mut row = Map::new();
            row.insert("role".into(), Value::String(route.role.tag().to_owned()));
            if let Some(agent_id) = &route.agent_id {
                row.insert("agentId".into(), Value::String(agent_id.clone()));
            }
            if let Some(name) = &route.name {
                row.insert("name".into(), Value::String(name.clone()));
            }
            row.insert("fallback".into(), Value::Bool(route.fallback));
            row.insert("provider".into(), Value::String(route.provider.clone()));
            row.insert("model".into(), Value::String(route.model.clone()));
            row.insert("languageUnknown".into(), Value::Bool(language_unknown));
            Some(Value::Object(row))
        })
        .collect();
    let known_providers: Vec<&str> = catalog.providers.iter().map(String::as_str).chain(routes.iter().map(|route| route.provider.as_str())).collect();
    let stale_providers: Vec<&String> =
        query.provider.iter().filter(|tag| !known_providers.iter().any(|provider| provider_tag_matches(tag, provider))).collect();
    let in_scope = |provider: &str| query.provider.is_empty() || query.provider.iter().any(|tag| provider_tag_matches(tag, provider));
    let is_listed = |provider: &str| catalog.listed_providers.iter().any(|listed| listed.eq_ignore_ascii_case(provider));
    let has_in_scope_known = known_providers.iter().any(|provider| in_scope(provider));
    let has_in_scope_listed = catalog.listed_providers.iter().any(|provider| in_scope(provider));
    let has_in_scope_unlisted = catalog.unlisted_providers.iter().any(|provider| in_scope(provider))
        || routes.iter().any(|route| in_scope(&route.provider) && !is_listed(&route.provider));
    let can_flag_stale_model = !has_in_scope_known || (has_in_scope_listed && !has_in_scope_unlisted);
    let known_models: Vec<(&str, &str)> = catalog
        .models
        .iter()
        .map(|(provider, model)| (provider.as_str(), model.as_str()))
        .chain(routes.iter().map(|route| (route.provider.as_str(), route.model.as_str())))
        .collect();
    let stale_models: Vec<&String> = if can_flag_stale_model {
        query.model.iter().filter(|tag| !known_models.iter().any(|(provider, model)| in_scope(provider) && model_tag_matches(tag, model))).collect()
    } else {
        Vec::new()
    };
    let count = u32::try_from(reached.len()).unwrap_or(u32::MAX);
    json!({ "routes": reached, "count": count, "staleProviders": stale_providers, "staleModels": stale_models })
}

#[cfg(test)]
mod tests {
    use mixdog_agent::tail_rules::TailRole;

    use super::*;

    fn header(value: serde_json::Value) -> Header {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn the_context_follows_the_headers_role_and_recorded_language() {
        let lead = tail_context(&header(serde_json::json!({ "provider": "openai", "responseLanguage": { "id": "ko", "name": "Korean" } })), || {
            panic!("a recorded language is not re-read")
        });
        assert_eq!((lead.provider.as_str(), lead.role, lead.language.map(|l| l.name)), ("openai", TailRole::Lead, Some("Korean".to_owned())));
        let bot = tail_context(&header(serde_json::json!({ "sessionMode": "agent", "responseLanguage": null })), || panic!("null is a recorded no language"));
        assert!(bot.role == TailRole::Bot && bot.language.is_none());
        let mixy = tail_context(&header(serde_json::json!({ "sessionMode": "agent", "agent": MIXY_AGENT_ID, "responseLanguage": null })), || None);
        assert!(mixy.role == TailRole::Mixy);
        let agent = tail_context(&header(serde_json::json!({ "owner": "agent", "sessionMode": "agent" })), || Some(("ja".into(), "Japanese".into())));
        assert!(agent.role == TailRole::Agent);
        assert_eq!(agent.language.map(|l| l.id).as_deref(), Some("ja"));
    }

    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::disallowed_methods, reason = "test setup writes temporary fixture files")]
    async fn dynamic_tail_rules_support_override_custom_disable_order_and_snapshot_parity() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("plugin");
        let shipped_rules = plugin.join("rules");
        let data = dir.path().join("data");
        std::fs::create_dir_all(shipped_rules.join("models")).unwrap();
        std::fs::create_dir_all(data.join("rules/models")).unwrap();
        std::fs::write(shipped_rules.join("models/shipped-nudge.md"), "---\nid: shipped-nudge\nmodel: claude-opus-5-5\n---\n\nAnswer in {language}.\n")
            .unwrap();

        let lane = mixdog_rt::testing::tokens().interactive_io;
        let ctx = TailContext { provider: "anthropic".into(), language: Some(TailLanguage { id: "ko".into(), name: "Korean".into() }), role: TailRole::Lead };

        // Default shipped rule matches with `{language}` substitution.
        let default_text = dynamic_session_tail_reminder_async(lane, ctx.clone(), plugin.clone(), data.clone()).await.text("claude-opus-5-5").unwrap();
        assert!(default_text.contains("Korean"), "{default_text}");

        // Frontmatter-only (empty-body) user override falls back to shipped rule instead of suppressing it.
        std::fs::write(data.join("rules/models/shipped-nudge.md"), "---\nid: shipped-nudge\nmodel: claude-opus-5-5\n---\n").unwrap();
        assert_eq!(dynamic_session_tail_reminder_async(lane, ctx.clone(), plugin.clone(), data.clone()).await.text("claude-opus-5-5").unwrap(), default_text);

        // User override + custom rules + custom ordering + disabling one rule.
        std::fs::write(
            data.join("rules/models/shipped-nudge.md"),
            "---\nid: shipped-nudge\nlabel: Override\nmodel: claude-opus-5-5\nlanguage: ko\nrole: lead\n---\n\nReply in {language} only.\n",
        )
        .unwrap();
        std::fs::write(data.join("rules/models/z-first.md"), "---\nid: z-first\nlabel: First\nmodel: claude-opus-5-5\nrole: lead\n---\n\nFirst nudge.\n")
            .unwrap();
        std::fs::write(data.join("rules/models/a-off.md"), "---\nid: a-off\nlabel: Off\nmodel: claude-opus-5-5\nrole: lead\n---\n\nHidden nudge.\n").unwrap();
        std::fs::write(data.join("harness.json"), r#"{"disabledBlocks":["model/a-off"],"order":{"model":["z-first","shipped-nudge"]}}"#).unwrap();

        let async_rules = load_tail_rules_async(lane, plugin.clone(), data.clone()).await.unwrap();
        let (snap_rules, gap) = mixdog_rt::LaneToken::submit(lane, &CancellationToken::new(), {
            let (plugin, shipped_rules, data) = (plugin.clone(), shipped_rules.clone(), data.clone());
            move |in_lane| {
                let reads = FileReads::new(in_lane);
                read_model_rule_files(&reads, &plugin, &data);
                let snap = reads.snapshot();
                let loaded = load_tail_rules_files(&snap, &shipped_rules, &data);
                (loaded, snap.gap().map(str::to_owned))
            }
        })
        .unwrap()
        .await
        .unwrap();
        assert_eq!(gap, None);
        assert_eq!(snap_rules, async_rules);

        let reminder = dynamic_session_tail_reminder_async(lane, ctx.clone(), plugin.clone(), data.clone()).await;
        // Loading runs strictly on the I/O lane (never synchronously on the caller thread).
        {
            let _refused = mixdog_rt::testing::refuse_jobs_on_this_thread();
            assert!(load_tail_rules_async(lane, plugin.clone(), data.clone()).await.is_err());
        }
        // Evaluating the returned `TailReminder` is purely in-memory even if files change on disk.
        std::fs::remove_dir_all(data.join("rules")).unwrap();
        let rendered = reminder.text("claude-opus-5-5-20260101").unwrap();
        assert_eq!(rendered, "<system-reminder>First nudge.\nReply in Korean only.</system-reminder>");
        assert!(!rendered.contains("Hidden nudge."));

        // No shipped directory and no compiled built-in rule: nothing is added.
        let empty = tempfile::tempdir().unwrap();
        assert!(dynamic_session_tail_reminder_async(lane, ctx, empty.path().to_path_buf(), empty.path().join("data")).await.text("claude-opus-5-5").is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_shipped_opus_language_rule_reaches_a_korean_lead_and_not_an_english_one() {
        let plugin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let data = tempfile::tempdir().unwrap();
        let lane = mixdog_rt::testing::tokens().interactive_io;
        let session = |id: &str, name: &str, role| TailContext {
            provider: "anthropic-oauth".into(),
            language: Some(TailLanguage { id: id.into(), name: name.into() }),
            role,
        };
        let korean = dynamic_session_tail_reminder_async(lane, session("ko", "한국어", TailRole::Lead), plugin.clone(), data.path().to_path_buf()).await;
        assert_eq!(
            korean.text("claude-opus-5-5").as_deref(),
            Some("<system-reminder>Write all user-facing text in 한국어; this sets the language only, not how often to write.</system-reminder>")
        );
        assert!(korean.text("claude-opus-5-5-20260101").is_some(), "a dated snapshot is the same family");
        assert!(korean.text("claude-sonnet-5").is_none());
        let english = dynamic_session_tail_reminder_async(lane, session("en", "English", TailRole::Lead), plugin.clone(), data.path().to_path_buf()).await;
        assert!(english.text("claude-opus-5-5").is_none());
        let agent = dynamic_session_tail_reminder_async(lane, session("ko", "Korean", TailRole::Agent), plugin, data.path().to_path_buf()).await;
        assert!(agent.text("claude-opus-5-5").is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::disallowed_methods, reason = "test setup writes temporary fixture files")]
    async fn a_rule_preview_lists_the_configured_routes_its_tags_reach_and_the_stale_tags() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_path_buf();
        for (path, body) in [
            ("bots/migration.json", serde_json::json!({ "version": 1 })),
            ("bots/mixy/agent.json", serde_json::json!({ "name": "Mixy", "route": { "provider": "openai-oauth", "model": "gpt-6.3-mini" } })),
            ("bots/discord/agent.json", serde_json::json!({ "name": "디스코드 봇", "route": { "provider": "google-api", "model": "gemini-3.5-flash" } })),
        ] {
            std::fs::create_dir_all(data.join(path).parent().unwrap()).unwrap();
            std::fs::write(data.join(path), body.to_string()).unwrap();
        }
        let agent = serde_json::json!({
            "default": "main",
            "presets": [{ "id": "main", "name": "main", "provider": "openai-oauth", "model": "gpt-6.3-astra",
                "fallbacks": [{ "provider": "openrouter", "model": "gpt-6.3-astra" }] }],
            "enabledAgents": ["worker", "reviewer"],
            "agents": {
                "worker": { "provider": "anthropic-oauth", "model": "claude-opus-5-5" },
                "reviewer": { "provider": "anthropic-oauth", "model": "claude-sonnet-5" },
                "writer": { "provider": "openai-oauth", "model": "gpt-6.3-mini" },
            },
        });
        let agent = agent.as_object().unwrap().clone();
        let lane = mixdog_rt::testing::tokens().interactive_io;
        let routes = mixdog_rt::LaneToken::submit(lane, &CancellationToken::new(), move |in_lane| configured_rule_routes(in_lane, &agent, &data, Some("ko")))
            .unwrap()
            .await
            .unwrap();
        let rows: Vec<(TailRole, Option<&str>, Option<&str>, bool, &str, RouteLanguage)> =
            routes.iter().map(|r| (r.role, r.agent_id.as_deref(), r.name.as_deref(), r.fallback, r.model.as_str(), r.language.clone())).collect();
        assert_eq!(
            rows,
            [
                (TailRole::Lead, None, None, false, "gpt-6.3-astra", RouteLanguage::Known("ko".into())),
                (TailRole::Lead, None, None, true, "gpt-6.3-astra", RouteLanguage::Known("ko".into())),
                (TailRole::Agent, Some("worker"), None, false, "claude-opus-5-5", RouteLanguage::None),
                (TailRole::Agent, Some("reviewer"), None, false, "claude-sonnet-5", RouteLanguage::None),
                (TailRole::Bot, Some("discord"), Some("디스코드 봇"), false, "gemini-3.5-flash", RouteLanguage::Known("ko".into())),
                (TailRole::Mixy, Some("mixy"), Some("Mixy"), false, "gpt-6.3-mini", RouteLanguage::Known("ko".into())),
            ],
            "the switched-off writer is left out and no locale-specific display labels are synthesized"
        );

        let query = |provider: &[&str], model: &[&str], role: &[&str], language: &[&str]| ModelRuleQuery {
            provider: provider.iter().map(|s| (*s).to_owned()).collect(),
            model: model.iter().map(|s| (*s).to_owned()).collect(),
            role: role.iter().map(|s| (*s).to_owned()).collect(),
            language: language.iter().map(|s| (*s).to_owned()).collect(),
        };
        let catalog = KnownCatalog {
            providers: vec!["openai-oauth".into(), "anthropic-oauth".into(), "google-api".into(), "openrouter".into()],
            models: vec![("openai-oauth".into(), "gpt-6.3-nano".into())],
            listed_providers: vec!["openai-oauth".into(), "anthropic-oauth".into(), "google-api".into(), "openrouter".into()],
            unlisted_providers: Vec::new(),
        };
        let reached = model_rule_matches(&query(&[], &["gpt-6.3*"], &["lead", "mixy"], &[]), &routes, &catalog);
        assert_eq!(
            reached,
            serde_json::json!({
                "routes": [
                    { "role": "lead", "fallback": false, "provider": "openai-oauth", "model": "gpt-6.3-astra", "languageUnknown": false },
                    { "role": "lead", "fallback": true, "provider": "openrouter", "model": "gpt-6.3-astra", "languageUnknown": false },
                    { "role": "mixy", "agentId": "mixy", "name": "Mixy", "fallback": false, "provider": "openai-oauth", "model": "gpt-6.3-mini", "languageUnknown": false },
                ],
                "count": 3,
                "staleProviders": [],
                "staleModels": [],
            })
        );
        let family = model_rule_matches(&query(&["Anthropic-OAuth"], &["claude-opus*"], &[], &[]), &routes, &catalog);
        assert_eq!(family["count"], 1, "{family}");
        assert_eq!(family["routes"][0]["role"], "agent");
        assert_eq!(family["routes"][0]["agentId"], "worker");
        assert!(family["routes"][0].get("name").is_none());
        let stale = model_rule_matches(&query(&["openai-oauth", "ghost"], &["gpt-6.3-nano", "gpt-9", "gemini-3.5-flash"], &[], &[]), &routes, &catalog);
        assert_eq!(stale["staleProviders"], serde_json::json!(["ghost"]));
        assert_eq!(stale["staleModels"], serde_json::json!(["gpt-9", "gemini-3.5-flash"]), "a model of another provider is stale under a provider scope");
    }

    #[test]
    fn a_rule_preview_skips_stale_models_for_unlisted_providers_and_judges_patterns() {
        let query = |provider: &[&str], model: &[&str]| ModelRuleQuery {
            provider: provider.iter().map(|s| (*s).to_owned()).collect(),
            model: model.iter().map(|s| (*s).to_owned()).collect(),
            role: Vec::new(),
            language: Vec::new(),
        };
        let listed = KnownCatalog {
            providers: vec!["anthropic-oauth".into(), "ollama".into(), "groq".into()],
            models: vec![("anthropic-oauth".into(), "claude-opus-5-5".into()), ("ollama".into(), "qwen3:32b".into())],
            listed_providers: vec!["anthropic-oauth".into(), "ollama".into()],
            unlisted_providers: Vec::new(),
        };
        let matched = model_rule_matches(&query(&[], &["claude-opus*", "qwen3:32b", "qwen3:8b", "claude-haiku*"]), &[], &listed);
        assert_eq!(matched["staleModels"], serde_json::json!(["qwen3:8b", "claude-haiku*"]), "unconfigured groq does not suppress stale checks");

        let unlisted = KnownCatalog {
            providers: vec!["anthropic-oauth".into(), "openrouter".into()],
            models: vec![("anthropic-oauth".into(), "claude-opus-5-5".into())],
            listed_providers: vec!["anthropic-oauth".into()],
            unlisted_providers: vec!["openrouter".into()],
        };
        let scoped_openrouter = model_rule_matches(&query(&["openrouter"], &["anthropic/claude-opus-5-5", "claude-opus*"]), &[], &unlisted);
        assert_eq!(scoped_openrouter["staleModels"], serde_json::json!([]), "no false stale flag when openrouter has no authoritative listing");
        let any_provider = model_rule_matches(&query(&[], &["claude-haiku*"]), &[], &unlisted);
        assert_eq!(any_provider["staleModels"], serde_json::json!([]), "an active unlisted provider prevents false positives on unscoped rules");
        let scoped_listed = model_rule_matches(&query(&["anthropic-oauth"], &["claude-opus*", "claude-haiku*"]), &[], &unlisted);
        assert_eq!(scoped_listed["staleModels"], serde_json::json!(["claude-haiku*"]));
    }

    #[test]
    fn a_rule_preview_narrows_by_effective_language_and_marks_unknown_routes() {
        let route = |role, agent_id: Option<&str>, language| RuleRoute {
            role,
            agent_id: agent_id.map(str::to_owned),
            name: None,
            fallback: false,
            provider: "anthropic-oauth".into(),
            model: "claude-opus-5-5".into(),
            language,
        };
        let known_routes = vec![
            route(TailRole::Lead, None, RouteLanguage::Known("ko".into())),
            route(TailRole::Bot, Some("discord"), RouteLanguage::Known("ko".into())),
            route(TailRole::Agent, Some("worker"), RouteLanguage::None),
        ];
        let query = |language: &[&str]| ModelRuleQuery { language: language.iter().map(|s| (*s).to_owned()).collect(), ..Default::default() };
        let ko = model_rule_matches(&query(&["ko", "ja"]), &known_routes, &KnownCatalog::default());
        assert_eq!(ko["count"], 2, "{ko}");
        assert!(ko["routes"].as_array().unwrap().iter().all(|r| r["languageUnknown"] == false));
        let en = model_rule_matches(&query(&["en"]), &known_routes, &KnownCatalog::default());
        assert_eq!(en["count"], 0, "{en}");

        let unknown_routes = vec![route(TailRole::Lead, None, RouteLanguage::Unknown), route(TailRole::Agent, Some("worker"), RouteLanguage::None)];
        let unknown = model_rule_matches(&query(&["ko"]), &unknown_routes, &KnownCatalog::default());
        assert_eq!(unknown["count"], 0, "a language-filtered rule never fires on an unknown language at runtime: {unknown}");

        let unfiltered = model_rule_matches(&query(&[]), &unknown_routes, &KnownCatalog::default());
        assert_eq!(unfiltered["count"], 2);
        assert_eq!(unfiltered["routes"][0]["languageUnknown"], true);
        assert_eq!(unfiltered["routes"][1]["languageUnknown"], false);
    }
}
