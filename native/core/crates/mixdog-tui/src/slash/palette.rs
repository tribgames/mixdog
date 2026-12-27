//! Which palette the prompt draft opens: the slash commands, or `$name` skill completion
//! (`src/tui/app/slash-palette.mjs`, `skill-mention-palette.mjs`, and the derivation of `use-slash-palette.mjs`).

use mixdog_js::{is_js_space, js_to_lowercase, locale_compare_en, utf16_len};
use mixdog_view_model::display::skill_mentions::{is_in_markdown_code, is_reserved_mention_name};
use serde_json::{Value, json};

use super::commands::{SLASH_COMMANDS, SlashCommand, compare_slash_commands, slash_command_matches, slash_query};
use super::host::SlashHost;

/// A mention being typed just before the caret: `$` plus a partial name. `start` is the `$`, `end` the caret, both UTF-16
/// offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillMentionQuery {
    pub query: String,
    pub start: usize,
    pub end: usize,
}

fn is_mention_boundary(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(|c| is_js_space(c) || matches!(c, '(' | '[' | '{' | '"' | '\'' | '`'))
}

fn is_name_unit(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39 | 0x61..=0x7a | 0x2d)
}

/// `skillMentionQuery(value, caret)`: the mention being typed before `caret` (default: the end of `value`), or `None`.
/// `$` at the start of the draft or after white space, an opening bracket or a quote opens one; `$` inside Markdown code
/// never does.
pub fn skill_mention_query(value: &str, caret: Option<i64>) -> Option<SkillMentionQuery> {
    let units: Vec<u16> = value.encode_utf16().collect();
    let end = match caret {
        Some(caret) => caret.clamp(0, units.len() as i64) as usize,
        None => units.len(),
    };
    let head = &units[..end];
    // Only the last `$` can start the match: a name holds no `$`.
    let start = head.iter().rposition(|unit| *unit == 0x24)?;
    let name = &head[start + 1..];
    if name.len() > 64 || !name.iter().all(|unit| is_name_unit(*unit)) || name.first() == Some(&0x2d) {
        return None;
    }
    if start > 0 && !is_mention_boundary(head[start - 1]) {
        return None;
    }
    if is_in_markdown_code(value, start as i64) {
        return None;
    }
    Some(SkillMentionQuery { query: String::from_utf16_lossy(name), start, end })
}

/// One palette row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteItem {
    Command(&'static SlashCommand),
    /// A `$name` skill row.
    Skill {
        name: String,
        label: String,
        description: String,
    },
}

impl PaletteItem {
    /// The `name` of the row.
    pub fn name(&self) -> &str {
        match self {
            PaletteItem::Command(command) => command.name,
            PaletteItem::Skill { name, .. } => name,
        }
    }
}

fn skill_str<'a>(skill: &'a Value, key: &str) -> Option<&'a str> {
    skill.get(key).and_then(Value::as_str)
}

/// `skillMentionItems(skills, query)`: the skills that can run in this session (the scoped status row's `state` is `inUse`:
/// of a name only the source's skill in use here) and not built-in, whose name starts with the query, then those that merely
/// contain it, each alphabetical.
pub fn skill_mention_items(skills: &[Value], query: &str) -> Vec<PaletteItem> {
    let needle = js_to_lowercase(query);
    let usable: Vec<&Value> = skills
        .iter()
        .filter(|skill| {
            skill_str(skill, "name").is_some_and(|name| {
                !name.is_empty()
                    && skill_str(skill, "state") == Some("inUse")
                    && skill_str(skill, "source") != Some("builtin")
                    && !is_reserved_mention_name(name)
            })
        })
        .collect();
    let name_of = |skill: &Value| skill_str(skill, "name").unwrap_or_default().to_owned();
    let by_name = |a: &&Value, b: &&Value| locale_compare_en(&name_of(a), &name_of(b));
    let mut prefix: Vec<&Value> = usable.iter().copied().filter(|skill| name_of(skill).starts_with(&needle)).collect();
    prefix.sort_by(by_name);
    let mut contains: Vec<&Value> = if needle.is_empty() {
        Vec::new()
    } else {
        usable
            .iter()
            .copied()
            .filter(|skill| {
                let name = name_of(skill);
                !name.starts_with(&needle) && name.contains(&needle)
            })
            .collect()
    };
    contains.sort_by(by_name);
    prefix
        .into_iter()
        .chain(contains)
        .map(|skill| {
            let name = name_of(skill);
            PaletteItem::Skill { label: format!("${name}"), description: skill_str(skill, "description").unwrap_or_default().to_owned(), name }
        })
        .collect()
}

/// The draft after a mention completion: the new value and the caret (UTF-16).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionCompletion {
    pub value: String,
    pub cursor: usize,
}

/// `completeSkillMention(value, name, caret)`: the draft with the `$fragment` before `caret` replaced by `$name `; the text
/// after the caret is kept and the caret lands after the insertion.
pub fn complete_skill_mention(value: &str, name: &str, caret: Option<i64>) -> Option<MentionCompletion> {
    let mention = skill_mention_query(value, caret)?;
    if name.is_empty() {
        return None;
    }
    let units: Vec<u16> = value.encode_utf16().collect();
    let head = format!("{}${name} ", String::from_utf16_lossy(&units[..mention.start]));
    let tail = String::from_utf16_lossy(&units[mention.end..]);
    let cursor = utf16_len(&head);
    Some(MentionCompletion { value: format!("{head}{tail}"), cursor })
}

/// The surfaces that suppress the palette and the draft it reads (`deriveSlashPalette`'s argument).
#[derive(Clone, Copy, Debug, Default)]
pub struct PaletteInputs<'a> {
    pub provider_prompt: bool,
    pub settings_prompt: bool,
    pub tool_approval: bool,
    pub context_panel: bool,
    pub usage_panel: bool,
    pub picker: bool,
    pub exiting: bool,
    pub command_busy: bool,
    pub prompt_draft: &'a str,
    pub slash_dismissed_for: &'a str,
    pub skills: &'a [Value],
    pub prompt_caret: Option<i64>,
}

/// Which list the palette shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteKind {
    Commands,
    Skills,
}

/// The palette of one render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashPalette {
    pub active_slash_query: Option<String>,
    pub slash_commands: Vec<PaletteItem>,
    pub slash_palette_open: bool,
    pub palette_kind: PaletteKind,
}

/// Whether a `$name` mention is being typed (the skill list is fetched each time one starts).
pub fn mention_active(prompt_draft: &str, prompt_caret: Option<i64>) -> bool {
    skill_mention_query(prompt_draft, prompt_caret).is_some()
}

/// `useSkillMentionSkills(store, active)`: the skill list for the `$name` palette, fetched each time a mention starts, as the
/// session asking about itself (`scoped`), so a skill its project scope keeps out of this session's folder is not in use.
/// `None` keeps the list the caller already holds (no mention is being typed, or the fetch failed).
pub fn fetch_mention_skills(host: &mut dyn SlashHost, active: bool) -> Option<Vec<Value>> {
    if !active {
        return None;
    }
    let status = host.store_call("skillsStatus", json!([{"scoped": true}])).ok()?;
    Some(status.get("skills").and_then(Value::as_array).cloned().unwrap_or_default())
}

/// `deriveSlashPalette(...)`: which palette, if any, the prompt draft opens.
pub fn derive_slash_palette(inputs: &PaletteInputs<'_>) -> SlashPalette {
    let active_slash_query = if inputs.provider_prompt || inputs.settings_prompt || inputs.tool_approval || inputs.context_panel || inputs.usage_panel {
        None
    } else {
        slash_query(inputs.prompt_draft)
    };
    let surface_free = !inputs.picker && !inputs.tool_approval && !inputs.context_panel && !inputs.usage_panel && !inputs.exiting && !inputs.command_busy;
    // The palette stays open for the whole slash session, 0-match frames included, so its layout never remounts per key.
    let slash_mode_live = active_slash_query.is_some() && surface_free;
    if !slash_mode_live {
        // `$name` completion shares the palette but opens only while a skill matches: `$HOME` or `$300` in prose raises none.
        let mention = if surface_free && !inputs.provider_prompt && !inputs.settings_prompt {
            skill_mention_query(inputs.prompt_draft, inputs.prompt_caret)
        } else {
            None
        };
        let slash_commands = mention.as_ref().map_or_else(Vec::new, |mention| skill_mention_items(inputs.skills, &mention.query));
        return SlashPalette {
            active_slash_query: mention.as_ref().map(|mention| mention.query.clone()),
            slash_palette_open: !slash_commands.is_empty() && inputs.slash_dismissed_for != inputs.prompt_draft,
            palette_kind: if mention.is_some() { PaletteKind::Skills } else { PaletteKind::Commands },
            slash_commands,
        };
    }
    let query = active_slash_query.unwrap_or_default();
    let mut matches: Vec<&'static SlashCommand> = SLASH_COMMANDS.iter().filter(|command| slash_command_matches(command, &query)).collect();
    matches.sort_by(|a, b| compare_slash_commands(a, b));
    SlashPalette {
        slash_palette_open: inputs.slash_dismissed_for != inputs.prompt_draft,
        slash_commands: matches.into_iter().map(PaletteItem::Command).collect(),
        active_slash_query: Some(query),
        palette_kind: PaletteKind::Commands,
    }
}

/// The selection index after a draft or list change: kept inside the list (`use-slash-palette.mjs`'s clamp).
pub fn clamp_slash_index(index: usize, count: usize) -> usize {
    index.min(count.saturating_sub(1))
}
