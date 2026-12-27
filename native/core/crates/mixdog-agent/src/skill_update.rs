//! The skill-update notice (`session/skill-update-notice.mjs`): between compactions, each turn tells the model once
//! that a skill it holds instructions for changed, went away or came back, as a new runtime message after the
//! history and never by rewriting what was sent.

use std::sync::LazyLock;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::Role;
use mixdog_js::JsRegex;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use crate::message::AgentMessage;
use crate::message::Source;

/// `SKILL_UPDATE_SOURCE`.
pub const SKILL_UPDATE_SOURCE: &str = "skill-update-notice";
/// The skill no longer loads at the session's folder.
const UNAVAILABLE: &str = "unavailable";
/// The loaded body is what the Skill tool delivers again.
const CURRENT: &str = "current";

static SKILL_BODY: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^<skill>\n<name>([^<\n]+)<\/name>\n[\s\S]*\n<\/skill>$", ""));
static SKILL_ENTITY: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"&(amp|lt|gt|quot|apos);", "g"));

/// `skillMessageText`: a string as it is, the text of every block joined without a separator.
fn skill_message_text(content: &Content) -> String {
    match content {
        Content::Text(text) => text.to_string(),
        Content::Parts(parts) => parts
            .iter()
            .map(|part| match part {
                ContentPart::Text(text, _) => text.as_str(),
                _ => "",
            })
            .collect(),
    }
}

/// A skill body the transcript holds: the skill's name, the index of the message that carries it and the body as
/// it is compared (`skillMessageText(message.content).trimStart()`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LoadedBody {
    pub name: String,
    pub index: usize,
    pub body: String,
}

/// `latestSkillBodies`: the latest `<skill>` body of every skill in `messages`, in the order of those bodies.
pub fn latest_skill_bodies(messages: &[AgentMessage]) -> Vec<LoadedBody> {
    let mut latest: Vec<LoadedBody> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role() != Role::User {
            continue;
        }
        let text = skill_message_text(&message.message.content);
        let text = mixdog_js::js_trim_start(&text);
        let Some(name) = SKILL_BODY.captures(text).and_then(|caps| caps.get(1).map(str::to_owned)) else { continue };
        let name = SKILL_ENTITY.replace_all_with(&name, |c| {
            match c.get(1) {
                Some("amp") => "&",
                Some("lt") => "<",
                Some("gt") => ">",
                Some("quot") => "\"",
                _ => "'",
            }
            .to_owned()
        });
        // `latest.delete(name); latest.set(name, ..)`: a later body moves the skill to the end.
        latest.retain(|body| body.name != name);
        latest.push(LoadedBody { name, index, body: text.to_owned() });
    }
    latest
}

/// The state of a loaded body against what the Skill tool would deliver now (`delivery`, `None` when the skill no
/// longer loads): `current`, `unavailable`, or the first sixteen hex digits of the changed body's SHA-256.
fn version_of(body: &LoadedBody, delivery: Option<&str>) -> String {
    match delivery {
        None => UNAVAILABLE.to_owned(),
        Some(now) if now == body.body => CURRENT.to_owned(),
        Some(now) => Sha256::digest(now.as_bytes()).iter().take(8).map(|byte| format!("{byte:02x}")).collect(),
    }
}

/// The last state told after the body (`meta.version` of the latest notice naming the skill), `current` when none.
fn told(messages: &[AgentMessage], body: &LoadedBody) -> String {
    messages[body.index + 1..]
        .iter()
        .rev()
        .find_map(|message| {
            if message.source != Some(Source::SkillUpdateNotice) {
                return None;
            }
            let meta = message.stored.as_ref()?.get("meta")?;
            (meta.get("skill").and_then(|skill| skill.as_str()) == Some(body.name.as_str()))
                .then(|| meta.get("version").and_then(|version| version.as_str()).filter(|version| !version.is_empty()).unwrap_or(CURRENT).to_owned())
        })
        .unwrap_or_else(|| CURRENT.to_owned())
}

/// `skillUpdateNotice(name, version)`: the runtime message and its stored meta.
fn notice(name: &str, version: &str) -> AgentMessage {
    let text = match version {
        UNAVAILABLE => format!(
            "[mixdog-runtime] Skill \"{name}\" is no longer available in this session (switched off, removed, or outside this project's scope). Do not rely on its instructions."
        ),
        CURRENT => format!("[mixdog-runtime] Skill \"{name}\" is available again, unchanged; its loaded instructions apply again."),
        _ => format!("[mixdog-runtime] Skill \"{name}\" was updated since it was loaded. Reload it with the Skill tool before relying on it."),
    };
    let row = json!({ "role": "user", "content": text, "meta": { "source": SKILL_UPDATE_SOURCE, "synthetic": true, "skill": name, "version": version } });
    crate::message_row::message_of(&row).expect("a skill-update notice is a user row")
}

/// The notice `body` owes (`appendSkillUpdateNotices`, one skill): its state is announced whenever it differs from
/// the last state told after that body, so each transition notifies once.
pub fn skill_update_notice(messages: &[AgentMessage], body: &LoadedBody, delivery: Option<&str>) -> Option<AgentMessage> {
    let version = version_of(body, delivery);
    (told(messages, body) != version).then(|| notice(&body.name, &version))
}
