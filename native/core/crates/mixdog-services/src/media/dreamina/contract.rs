//! The reworks Dreamina runs on a finished image or video, and what the installed CLI says each takes, read from
//! its own `schema`: the options a rework accepts and the flags they become.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Map, Value, json};

use super::{CliReply, Dreamina, catalog_unavailable, held, value_text};
use crate::media::catalog::CatalogFailure;
use crate::media::jobs::MediaFailure;

/// Reworks of a finished image or video, run as models of the Dreamina lane with it as their one source:
/// a smart upscale, a cutout from the background, smoother motion, a depth video, or the final render of
/// a draft.
pub const EDIT_UPSCALE: &str = "edit:upscale";
pub const EDIT_CUTOUT: &str = "edit:cutout";
pub const EDIT_INTERPOLATE: &str = "edit:interpolate";
pub const EDIT_DEPTH: &str = "edit:depth";
pub const EDIT_PROMOTE: &str = "edit:promote";
/// A video edited by a prompt, with pictures it may name.
pub const EDIT_VIDEO_EDIT: &str = "edit:video-edit";
/// A video dubbed into other languages, one result per language.
pub const EDIT_TRANSLATE: &str = "edit:translate";

/// One rework: the model naming it, the kind it reworks and makes, the CLI step and the words after `node` that run
/// it, and the Studio options it takes with the CLI flag each sets, the first being the one it cannot run without.
/// What each option accepts is the installed CLI's to say ([`Contract`]).
pub(super) struct Edit {
    pub(super) model: &'static str,
    pub(super) kind: &'static str,
    pub(super) step: &'static str,
    command: &'static [&'static str],
    settings: &'static [(&'static str, &'static str)],
}

pub(super) const EDITS: [Edit; 7] = [
    Edit {
        model: EDIT_UPSCALE,
        kind: "image",
        step: "upscale",
        command: &["upscale", "image"],
        settings: &[("resolution", "--resolution"), ("mode", "--mode"), ("detail", "--detail"), ("upscaleModel", "--model")],
    },
    Edit { model: EDIT_CUTOUT, kind: "image", step: "cutout", command: &["cutout", "image"], settings: &[] },
    Edit {
        model: EDIT_UPSCALE,
        kind: "video",
        step: "upscale",
        command: &["upscale", "video"],
        settings: &[("resolution", "--resolution"), ("upscaleModel", "--model")],
    },
    Edit { model: EDIT_INTERPOLATE, kind: "video", step: "interpolate", command: &["interpolate", "video"], settings: &[("fps", "--fps")] },
    Edit { model: EDIT_DEPTH, kind: "video", step: "depth-capture", command: &["depth-capture", "video"], settings: &[("resolution", "--resolution")] },
    Edit { model: EDIT_VIDEO_EDIT, kind: "video", step: "video-edit", command: &["video-edit"], settings: &[] },
    Edit { model: EDIT_TRANSLATE, kind: "video", step: "translate", command: &["translate", "video"], settings: &[] },
];

impl Edit {
    /// The command as the CLI's `schema` names it.
    fn path(&self) -> Vec<&'static str> {
        std::iter::once("node").chain(self.command.iter().copied()).collect()
    }

    pub(super) fn args(&self) -> Vec<String> {
        self.path().into_iter().map(str::to_owned).collect()
    }
}

/// The upscale that takes no size: the service's plain upscale, as against its smart (`pro`) one.
const NORMAL_UPSCALE: &str = "normal";
const PRO_UPSCALE: &str = "pro";

pub fn is_edit(model: &str) -> bool {
    model == EDIT_PROMOTE || EDITS.iter().any(|edit| edit.model == model)
}

/// The kind a rework of `model` makes from a source of `kind`, when it reworks that kind at all.
pub fn edit_kind(model: &str, kind: &str) -> Option<&'static str> {
    if model == EDIT_PROMOTE {
        return (kind == "video").then_some("video");
    }
    EDITS.iter().find(|edit| edit.model == model && edit.kind == kind).map(|edit| edit.kind)
}

/// The reworks a Dreamina model of `kind` lists in its `controls`, as the media tool lists them: each model
/// with what its options accept on the installed CLI, and a draft's promotion for a video.
pub fn edit_offers(kind: &str, controls: &Value) -> Vec<Value> {
    let reworks = controls["reworks"].as_array().into_iter().flatten().cloned();
    let promote = (kind == "video").then(|| json!({ "model": EDIT_PROMOTE }));
    reworks.chain(promote).collect()
}

/// The image upscale a Dreamina image model's `controls` offer as a Studio edit: `{ resolutions, modes?, detail?,
/// models? }`, the sizes its smart upscale reaches, the plain upscale beside it, its detail strength and the
/// upscale models it can name instead.
pub fn upscale_edit(controls: &Value) -> Option<Value> {
    let offer = controls["reworks"].as_array()?.iter().find(|offer| offer["model"] == EDIT_UPSCALE)?;
    let mut edit = Map::new();
    edit.insert("resolutions".into(), offer.get("resolution").filter(|values| values.is_array()).cloned().unwrap_or_else(|| json!([])));
    for (option, key) in [("mode", "modes"), ("detail", "detail"), ("upscaleModel", "models")] {
        if let Some(accepted) = offer.get(option) {
            edit.insert(key.into(), accepted.clone());
        }
    }
    Some(Value::Object(edit))
}

/// What the installed CLI says it takes, read from its own `schema`: the word its model and voice lists answer
/// to (`ls` from CLI 1.5, `list` before) and, per rework in [`EDITS`] order, what each option accepts.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Contract {
    pub(super) models: &'static str,
    pub(super) voices: &'static str,
    /// `{ model, <option>: [values] | { min, max, default? }, … }`; null for a rework the CLI lacks.
    reworks: Vec<Value>,
}

/// The command at `path` in a `schema` tree.
fn schema_command<'a>(tree: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(tree, |node, name| node["subcommands"].as_array()?.iter().find(|sub| sub["name"] == *name))
}

/// What a schema flag accepts, as its constraints open: a list (`2K|4K|8K; …`) or a range (`1..100; …`) with
/// the flag's default; `None` for one whose values the schema leaves to another query.
fn schema_values(flag: &Value) -> Option<Value> {
    let head = flag["constraints"].as_str()?.split(';').next()?.trim();
    if let Some((min, max)) = head.split_once("..") {
        let mut range = json!({ "min": min.trim().parse::<i64>().ok()?, "max": max.trim().parse::<i64>().ok()? });
        if let Some(default) = flag["default"].as_str().and_then(|value| value.trim().parse::<i64>().ok()) {
            range["default"] = json!(default);
        }
        return Some(range);
    }
    let values: Vec<&str> = head.split('|').map(str::trim).collect();
    values.iter().all(|value| !value.is_empty() && !value.contains(char::is_whitespace)).then(|| json!(values))
}

/// How many values a repeatable schema flag takes at once, as its constraints open (`1..20 unique …`).
fn schema_count(flag: &Value) -> Option<(i64, i64)> {
    let (min, rest) = flag["constraints"].as_str()?.trim_start().split_once("..")?;
    let max: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((min.trim().parse().ok()?, max.parse().ok()?))
}

impl Contract {
    /// The contract a `schema` tree states; `models` comes from the post-edit specification of each rework
    /// whose `--model` the schema leaves open (`model <step> --kind post_edit`), by rework index.
    fn from_schema(tree: &Value, models: &HashMap<usize, Vec<String>>) -> Result<Self, String> {
        let listing = |group: &str| ["ls", "list"].into_iter().find(|verb: &&str| schema_command(tree, &[group, *verb]).is_some());
        let unknown = |group: &str| format!("The installed Dreamina CLI has no `{group} ls` or `{group} list` that Mixdog can read; update Mixdog.");
        let models_verb = listing("model").ok_or_else(|| unknown("model"))?;
        let voices_verb = listing("voice").ok_or_else(|| unknown("voice"))?;
        let reworks = EDITS
            .iter()
            .enumerate()
            .map(|(index, edit)| {
                let Some(command) = schema_command(tree, &edit.path()) else { return Value::Null };
                let flag_named = |name: &str| command["flags"].as_array().into_iter().flatten().find(|flag| flag["name"] == name);
                let mut offer = Map::new();
                offer.insert("model".into(), json!(edit.model));
                // A rework of several sources at once runs them as one batch under one ceiling.
                if let Some((_, most)) = flag_named("node-id").and_then(schema_count).filter(|(_, most)| *most > 1) {
                    offer.insert("sources".into(), json!(most));
                }
                if let Some((least, most)) = flag_named("target-language").and_then(schema_count) {
                    offer.insert("languages".into(), json!({ "min": least, "max": most }));
                }
                for (option, name) in edit.settings {
                    let Some(declared) = flag_named(name.trim_start_matches('-')) else {
                        continue;
                    };
                    let named = || if *name == "--model" { models.get(&index).map(|names| json!(names)) } else { None };
                    let accepted = schema_values(declared).or_else(named);
                    if let Some(accepted) = accepted {
                        offer.insert((*option).into(), accepted);
                    }
                }
                Value::Object(offer)
            })
            .collect();
        Ok(Self { models: models_verb, voices: voices_verb, reworks })
    }

    /// The reworks of `kind` the CLI runs, as a model's controls list them.
    pub(super) fn offers(&self, kind: &str) -> Vec<Value> {
        EDITS.iter().zip(&self.reworks).filter(|(edit, offer)| edit.kind == kind && !offer.is_null()).map(|(_, offer)| offer.clone()).collect()
    }

    pub(super) fn offer(&self, edit: &Edit) -> Option<&Value> {
        EDITS
            .iter()
            .position(|known| known.model == edit.model && known.kind == edit.kind)
            .and_then(|index| self.reworks.get(index))
            .filter(|offer| !offer.is_null())
    }
}

/// Whether `accepted` (a list or a range) holds `value`.
fn accepts_value(accepted: &Value, value: &str) -> bool {
    match accepted {
        Value::Array(values) => values.iter().any(|listed| value_text(listed) == value),
        Value::Object(range) => value.parse::<i64>().is_ok_and(|number| {
            range.get("min").and_then(Value::as_i64).is_none_or(|min| number >= min) && range.get("max").and_then(Value::as_i64).is_none_or(|max| number <= max)
        }),
        _ => false,
    }
}

/// `accepted` in words: `2K, 4K` or `1 to 100`.
fn accepted_words(accepted: &Value) -> String {
    match accepted {
        Value::Object(range) => format!("{} to {}", range.get("min").map(value_text).unwrap_or_default(), range.get("max").map(value_text).unwrap_or_default()),
        _ => accepted.as_array().into_iter().flatten().map(value_text).collect::<Vec<_>>().join(", "),
    }
}

/// The flags a rework's options become on the installed CLI, refused as it would refuse them: each value one it
/// accepts, the first option given except for a plain upscale, which takes no size, detail or upscale model, and
/// a named upscale model instead of a detail strength. A smart upscale is asked for by name when the CLI has both.
pub(super) fn rework_flags(edit: &Edit, offer: &Value, options: &Value) -> Result<Vec<String>, String> {
    let chosen = |option: &str| options.get(option).map(value_text).unwrap_or_default();
    // A setting of another rework is refused here: sent on, it would be ignored and the run charged all the same.
    let elsewhere = EDITS.iter().flat_map(|other| other.settings.iter().map(|(option, _)| *option));
    for option in elsewhere {
        if !chosen(option).is_empty() && !edit.settings.iter().any(|(own, _)| *own == option) {
            return Err(format!("A {} {} takes no {option}.", edit.kind, edit.step));
        }
    }
    let plain = chosen("mode") == NORMAL_UPSCALE;
    if !chosen("detail").is_empty() && !chosen("upscaleModel").is_empty() {
        return Err("An upscale takes a detail strength or an upscale model, not both.".to_owned());
    }
    let mut flags = Vec::new();
    for (index, (option, name)) in edit.settings.iter().enumerate() {
        let value = chosen(option);
        let accepted = offer.get(*option);
        if value.is_empty() {
            if *option == "mode" && accepted.is_some_and(|modes| accepts_value(modes, PRO_UPSCALE)) {
                flags.push(format!("{name}={PRO_UPSCALE}"));
            } else if index == 0 && !plain {
                let words = accepted.map(accepted_words).unwrap_or_default();
                return Err(format!("This rework takes {option} {words}."));
            }
            continue;
        }
        let Some(accepted) = accepted else {
            return Err(format!("The installed Dreamina CLI takes no {option} for this rework."));
        };
        if plain && *option != "mode" {
            return Err(format!("A {NORMAL_UPSCALE} upscale takes no {option}; it keeps its own size."));
        }
        if !accepts_value(accepted, &value) {
            return Err(format!("This rework takes {option} {}.", accepted_words(accepted)));
        }
        flags.push(format!("{name}={value}"));
    }
    Ok(flags)
}

/// The languages a translation is asked for, refused as the installed CLI would refuse them: distinct codes, no
/// more than it takes at once. None asked is left for [`offered_languages`] to answer with what Dreamina offers.
pub(super) fn asked_languages(offer: &Value, options: &Value) -> Result<Vec<String>, String> {
    let malformed = || "targetLanguages is a list of language codes such as en or ja.".to_owned();
    let asked: Vec<String> = match options.get("targetLanguages") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(codes)) => codes
            .iter()
            .map(|code| code.as_str().map(str::trim).filter(|code| !code.is_empty()).map(str::to_owned).ok_or_else(malformed))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(malformed()),
    };
    if let Some(twice) =
        asked.iter().enumerate().find_map(|(index, code)| asked[..index].iter().any(|earlier| earlier.eq_ignore_ascii_case(code)).then_some(code))
    {
        return Err(format!("{twice} is asked for twice."));
    }
    if let Some(most) = offer["languages"]["max"].as_u64()
        && asked.len() as u64 > most
    {
        return Err(format!("A translation takes at most {most} languages at once."));
    }
    Ok(asked)
}

/// The asked languages as Dreamina spells them, each one it translates this video into, within as many as it takes
/// at once; else what it offers, to choose from.
pub(super) fn offered_languages(facts: &Value, asked: &[String]) -> Result<Vec<String>, String> {
    let offered: Vec<&str> = facts["languages"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let most = facts["maxLanguages"].as_u64().map_or(offered.len(), |most| most as usize);
    let choices = || format!("This video translates into {} (up to {most} at once); name them in targetLanguages.", offered.join(", "));
    if asked.is_empty() || asked.len() > most {
        return Err(choices());
    }
    asked
        .iter()
        .map(|code| {
            offered
                .iter()
                .find(|listed| listed.eq_ignore_ascii_case(code))
                .map(|listed| (*listed).to_owned())
                .ok_or_else(|| format!("{code} is not offered. {}", choices()))
        })
        .collect()
}

/// The models a post-edit specification (`model <step> --kind post_edit`) lets a rework name (`model_name`).
fn post_edit_models(reply: &CliReply) -> Option<Vec<String>> {
    if !reply.ok() {
        return None;
    }
    let names: Vec<String> = reply.data()["matches"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| entry["postEdit"]["params"].as_array().into_iter().flatten())
        .filter(|param| param["name"] == "model_name")
        .flat_map(|param| param["rule"]["stringValues"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned))
        .collect();
    (!names.is_empty()).then_some(names)
}

impl Dreamina {
    /// The installed CLI's contract: the one the last catalog read found, else read now.
    pub(super) async fn contract(&self) -> Result<Arc<Contract>, MediaFailure> {
        if let Some(known) = held(&self.contract).clone() {
            return Ok(known);
        }
        self.read_contract().await.map(|(contract, _)| contract).map_err(|failure| catalog_unavailable(failure, "The Dreamina CLI did not say what it takes."))
    }

    /// Reads what the installed CLI takes from its own `schema`, with the upscale models a rework's post-edit
    /// specification names where the schema leaves its `--model` open, and keeps it for the reworks that follow
    /// unless a specification failed (`true`): that one is asked again by the next read.
    pub(super) async fn read_contract(&self) -> Result<(Arc<Contract>, bool), CatalogFailure> {
        let generation = self.models_gen.load(Ordering::Acquire);
        let schema = self.call(&["schema"]).await;
        if !schema.ok() {
            return Err(CatalogFailure { code: None, timed_out: schema.timed_out, message: Some(schema.error_text()) });
        }
        let tree = schema.data();
        let open: Vec<usize> = EDITS
            .iter()
            .enumerate()
            .filter(|(_, edit)| {
                schema_command(tree, &edit.path()).is_some_and(|command| {
                    command["flags"].as_array().into_iter().flatten().any(|flag| flag["name"] == "model" && schema_values(flag).is_none())
                })
            })
            .map(|(index, _)| index)
            .collect();
        let specs = futures::future::join_all(open.iter().map(|index| {
            let edit = &EDITS[*index];
            async move { self.call(&["model", edit.step, "--kind", "post_edit", "--type", edit.kind]).await }
        }))
        .await;
        let failed = specs.iter().any(|reply| !reply.ok());
        let models: HashMap<usize, Vec<String>> = open.into_iter().zip(specs).filter_map(|(index, reply)| Some((index, post_edit_models(&reply)?))).collect();
        let contract = Contract::from_schema(tree, &models).map_err(|message| CatalogFailure { code: None, timed_out: false, message: Some(message) })?;
        let contract = Arc::new(contract);
        let mut known = held(&self.contract);
        // A CLI updated while this read ran answered part of it as the old one.
        if !failed && self.models_gen.load(Ordering::Acquire) == generation {
            *known = Some(contract.clone());
        }
        drop(known);
        Ok((contract, failed))
    }
}
