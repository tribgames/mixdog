//! One model an agent lists at several effort tiers (`gemini-4-neon-high` "Gemini 4 Neon (High)", `…-low`, …) is one
//! model whose tiers are its efforts: the list shows it once, and the effort a route carries picks the agent's model id
//! that is run. The tier words are the preset's data; a model whose id ends in none of them is listed as it is.

use crate::preset::Quirks;
use crate::session::AgentModel;
use crate::session::Models;

/// A model as it is listed: under its own id and name, with the agent's model id of each effort it runs at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub name: String,
    /// `(effort, the agent's model id)`, lowest effort first; empty for a model the agent lists once.
    pub efforts: Vec<(String, String)>,
}

/// `model` read as `(tier, the model's own id, the model's own name)`: its id ends in `-<tier>`. The name loses a
/// closing `(<tier>)` that says the same.
fn tiered<'a>(model: &AgentModel, tiers: &'a [String]) -> Option<(&'a str, String, String)> {
    tiers.iter().find_map(|tier| {
        let id = model.id.strip_suffix(tier.as_str())?.strip_suffix('-')?;
        if id.is_empty() {
            return None;
        }
        let name = model.name.trim_end();
        let named = name
            .strip_suffix(')')
            .and_then(|name| name.rsplit_once('('))
            .filter(|(_, said)| said.trim().eq_ignore_ascii_case(tier))
            .map(|(name, _)| name.trim_end());
        Some((tier.as_str(), id.to_owned(), named.filter(|name| !name.is_empty()).unwrap_or(name).to_owned()))
    })
}

/// The agent's models grouped by the id they share, each with every tier the agent lists it at.
fn grouped(models: &Models, tiers: &[String]) -> Vec<Listed> {
    let mut rows: Vec<Listed> = Vec::new();
    for model in &models.available {
        // An id the agent also lists bare is that model's own, not a tier of it.
        let read = tiered(model, tiers).filter(|(_, id, _)| !models.available.iter().any(|other| other.id == *id));
        let Some((tier, id, name)) = read else {
            rows.push(Listed { id: model.id.clone(), name: model.name.clone(), efforts: Vec::new() });
            continue;
        };
        match rows.iter_mut().find(|row| row.id == id && !row.efforts.is_empty()) {
            Some(row) => {
                row.efforts.push((tier.to_owned(), model.id.clone()));
            }
            None => rows.push(Listed { id, name, efforts: vec![(tier.to_owned(), model.id.clone())] }),
        }
    }
    let rank = |tier: &str| tiers.iter().position(|known| known == tier);
    for row in &mut rows {
        row.efforts.sort_by_key(|(tier, _)| rank(tier));
    }
    rows
}

/// A model the agent lists at one tier only has no effort to choose: the tier is the model's own.
fn without_lone_tier(mut row: Listed) -> Listed {
    if row.efforts.len() == 1 {
        row.efforts.clear();
    }
    row
}

/// The agent's models as they are listed, in the order the agent first names each.
pub fn listed(models: &Models, tiers: &[String]) -> Vec<Listed> {
    grouped(models, tiers).into_iter().map(without_lone_tier).collect()
}

/// The listed models a session is offered: those of the preset's scope, but for the agent's own orchestration entries.
pub fn offered(models: &Models, quirks: &Quirks) -> Vec<Listed> {
    let mut rows = listed(models, &quirks.effort_tiers);
    rows.retain(|row| is_offered(&row.id, quirks));
    rows
}

fn is_offered(id: &str, quirks: &Quirks) -> bool {
    quirks.model_scope.admits(id) && !quirks.own_orchestration.iter().any(|prefix| id.starts_with(prefix.as_str()))
}

/// The offered model a route's `model` names: the listed id, or the agent's own id of one of its tiers (as a route
/// saved before the list grouped them holds it).
pub fn find(models: &Models, quirks: &Quirks, model: &str) -> Option<Listed> {
    grouped(models, &quirks.effort_tiers)
        .into_iter()
        .find(|row| is_offered(&row.id, quirks) && (row.id == model || saved_tier(row, model).is_some()))
        .map(without_lone_tier)
}

/// The tier name embedded in `model` when `model` is one of `listed`'s tiered agent ids (e.g. `"low"` for `"gemini-4-neon-low"`).
pub fn saved_tier<'a>(listed: &'a Listed, model: &str) -> Option<&'a str> {
    listed.efforts.iter().find(|(_, id)| id == model).map(|(tier, _)| tier.as_str())
}

/// The agent's model id a route on `model` at `effort` runs: the listed model's tier of that effort. A route that
/// names no effort the model has runs the tier its `model` is, where it was saved under the agent's own id of one,
/// else `provider_effort`, else the core default (`high`, clamped to the nearest tier the model offers). A model the
/// agent lists once, or not at all, is asked for as named.
pub fn agent_model(models: &Models, tiers: &[String], model: &str, effort: Option<&str>) -> String {
    agent_model_for(models, tiers, model, effort, None)
}

/// Like [`agent_model`], also consulting provider-level `providers.<id>.reasoningEffort` when
/// neither an explicit route effort nor an embedded saved tier applies.
pub fn agent_model_for(models: &Models, tiers: &[String], model: &str, effort: Option<&str>, provider_effort: Option<&str>) -> String {
    let rows = grouped(models, tiers);
    let Some(row) = rows.iter().find(|row| row.id == model || saved_tier(row, model).is_some()) else { return model.to_owned() };
    let offered: Vec<&str> = row.efforts.iter().map(|(tier, _)| tier.as_str()).collect();
    let explicit = effort.filter(|level| offered.contains(level));
    let meta = serde_json::json!({ "id": row.id, "reasoningLevels": offered });
    let resolved = mixdog_ai::effort::resolve_route_effort(&mixdog_ai::effort::EffortResolveInput {
        provider: "acp",
        model,
        route_effort: explicit,
        saved_tier: saved_tier(row, model),
        provider_effort,
        model_meta: Some(&meta),
        ..mixdog_ai::effort::EffortResolveInput::default()
    });
    let Some(level) = resolved else { return model.to_owned() };
    row.efforts.iter().find(|(tier, _)| tier == &level).map_or(model, |(_, id)| id.as_str()).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models(current: &str, available: &[(&str, &str)]) -> Models {
        Models {
            available: available.iter().map(|(id, name)| AgentModel { id: (*id).to_owned(), name: (*name).to_owned() }).collect(),
            current: Some(current.to_owned()),
            config_option: None,
        }
    }

    fn tiers() -> Vec<String> {
        ["low", "medium", "high", "xhigh"].map(str::to_owned).to_vec()
    }

    fn quirks(id: &str) -> Quirks {
        crate::preset::test_presets().into_iter().find(|preset| preset.id == id).expect("the preset").quirks
    }

    /// What `agy` 1.5.15 lists, in its order (a part of it).
    fn agy() -> Models {
        models(
            "gemini-4-neon-high",
            &[
                ("gemini-4-neon-high", "Gemini 4 Neon (High)"),
                ("gemini-4-neon-xhigh", "Gemini 4 Neon (XHigh)"),
                ("gemini-4-neon-medium", "Gemini 4 Neon (Medium)"),
                ("gemini-4-neon-low", "Gemini 4 Neon (Low)"),
                ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
                ("gemini-pro-orchestrator", "Orchestrator (Carbon)"),
                ("claude-opus-5-5-low", "Claude Opus 5.5 (Low)"),
                ("claude-opus-5-5-medium", "Claude Opus 5.5 (Medium)"),
                ("claude-opus-5-5-high", "Claude Opus 5.5 (High)"),
                ("gpt-oss-120b-medium", "GPT-OSS 120B (Medium)"),
            ],
        )
    }

    #[test]
    fn a_model_listed_at_several_tiers_is_one_model_whose_tiers_are_its_efforts() {
        let rows = listed(&agy(), &tiers());
        let read: Vec<(&str, &str, Vec<&str>)> =
            rows.iter().map(|row| (row.id.as_str(), row.name.as_str(), row.efforts.iter().map(|(tier, _)| tier.as_str()).collect())).collect();
        assert_eq!(
            read,
            [
                ("gemini-4-neon", "Gemini 4 Neon", vec!["low", "medium", "high", "xhigh"]),
                // No tier in the id: listed as the agent lists them, a parenthesis in the name left alone.
                ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", vec![]),
                ("gemini-pro-orchestrator", "Orchestrator (Carbon)", vec![]),
                ("claude-opus-5-5", "Claude Opus 5.5", vec!["low", "medium", "high"]),
                // One tier only: nothing to choose.
                ("gpt-oss-120b", "GPT-OSS 120B", vec![]),
            ]
        );
    }

    /// Each preset is offered the models of its own scope, and neither the agent's planner-and-executor entries; a route
    /// already saved on one still runs as named.
    #[test]
    fn each_preset_is_offered_its_own_models_and_not_the_agents_orchestration_entries() {
        let (official, cli) = (quirks("antigravity"), quirks("antigravity-cli"));
        let ids = |quirks: &Quirks| offered(&agy(), quirks).into_iter().map(|row| row.id).collect::<Vec<_>>();
        assert_eq!(ids(&official), ["gemini-4-neon"]);
        assert_eq!(ids(&cli), ["claude-opus-5-5", "gpt-oss-120b"]);
        assert_eq!(find(&agy(), &official, "gemini-pro-orchestrator"), None);
        // A route names a model of the other preset: neither finds the other's.
        assert_eq!(find(&agy(), &official, "claude-opus-5-5-high"), None);
        assert_eq!(find(&agy(), &cli, "gemini-4-neon"), None);
        assert_eq!(find(&agy(), &cli, "claude-opus-5-5-high").map(|row| row.id), Some("claude-opus-5-5".to_owned()));
        assert_eq!(agent_model(&agy(), &official.effort_tiers, "gemini-pro-orchestrator-neon", None), "gemini-pro-orchestrator-neon");
    }

    #[test]
    fn a_routes_effort_picks_the_agents_model_id_that_is_run() {
        let (agy, tiers) = (agy(), tiers());
        assert_eq!(agent_model(&agy, &tiers, "gemini-4-neon", Some("xhigh")), "gemini-4-neon-xhigh");
        assert_eq!(agent_model(&agy, &tiers, "claude-opus-5-5", Some("medium")), "claude-opus-5-5-medium");
        // No effort, or one the model has no tier of: the core default (high, clamped).
        assert_eq!(agent_model(&agy, &tiers, "gemini-4-neon", None), "gemini-4-neon-high");
        assert_eq!(agent_model(&agy, &tiers, "claude-opus-5-5", None), "claude-opus-5-5-high");
        assert_eq!(agent_model(&agy, &tiers, "claude-opus-5-5", Some("xhigh")), "claude-opus-5-5-high");
        // A route saved under the agent's own id of one tier is that model at that tier, until it names an effort.
        assert_eq!(agent_model(&agy, &tiers, "claude-opus-5-5-high", None), "claude-opus-5-5-high");
        assert_eq!(agent_model(&agy, &tiers, "claude-opus-5-5-high", Some("low")), "claude-opus-5-5-low");
        assert_eq!(agent_model(&agy, &tiers, "claude-opus-5-5-high", Some("xhigh")), "claude-opus-5-5-high");
        // A model the agent lists once takes no effort.
        assert_eq!(agent_model(&agy, &tiers, "gemini-pro-orchestrator", Some("high")), "gemini-pro-orchestrator");
        // A model the agent does not list is asked for as named; the agent answers for it.
        assert_eq!(agent_model(&agy, &tiers, "gone", Some("high")), "gone");
    }

    #[test]
    fn legacy_tier_pinned_route_keeps_saved_tier_when_no_explicit_effort() {
        let (agy, tiers) = (agy(), tiers());
        let found = find(&agy, &quirks("antigravity"), "gemini-4-neon-low").expect("tiered row");
        assert_eq!(saved_tier(&found, "gemini-4-neon-low"), Some("low"));
        assert_eq!(agent_model(&agy, &tiers, "gemini-4-neon-low", None), "gemini-4-neon-low");
        assert_eq!(agent_model(&agy, &tiers, "gemini-4-neon-low", Some("high")), "gemini-4-neon-high");
    }
}
