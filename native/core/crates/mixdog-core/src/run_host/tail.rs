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
use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;
use mixdog_core_base::support::on_lane;
use mixdog_core_config::config::harness::HarnessMeta;
use mixdog_core_config::config::harness::ModelRuleSpec;
use mixdog_core_config::config::harness::apply_block_order;
use mixdog_core_config::config::harness::harness_meta_path;
use mixdog_core_config::config::harness::model_rule_slug;
use mixdog_core_config::config::harness::parse_model_rule;
use mixdog_core_config::config::harness::shipped_model_rules_dir;
use mixdog_core_config::config::harness::user_model_rules_dir;
use mixdog_core_domains::domains::instructions::decode_file;
use mixdog_core_prompt::prompt::source_files::FileReads;
use mixdog_core_prompt::prompt::source_files::PromptFiles;
use mixdog_rt::CancellationToken;
use mixdog_rt::InteractiveIo;
use mixdog_store::schema::record::Header;
use serde_json::Value;

use super::rules::read_harness_meta_files;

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
    let role = if text("owner") == "agent" {
        TailRole::Agent
    } else if text("sessionMode") == "agent" {
        if text("agent") == MIXY_AGENT_ID { TailRole::Mixy } else { TailRole::Bot }
    } else {
        TailRole::Lead
    };
    TailContext { provider: text("provider").to_owned(), language, role }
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
}
