//! Mixy's identity: the Lead has no agent definition to edit, only its `PERSONA.md` (character),
//! its `agent.json` (the `created` flag, name, face) in Mixy's identity folder (`bots/mixy` once
//! the bot store is active, `agents/lead` before), its way of working backed by the `MIXY.md` rule
//! overlay (`rules/bot-mode/MIXY.md` over the shipped file), and the one pixel face every Lead
//! row wears (`leadAvatar` of the config).
//!
//! Sources: `createLeadIdentityApi` of `workflow-agents-api/agent-editor.mjs` and
//! `getLeadAppearance`/`setLeadAppearance` of `settings-builtin-tools-api.mjs`.

use std::path::Path;
use std::path::PathBuf;
use std::sync::PoisonError;

use mixdog_core_api::CoreError;
use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;
use mixdog_core_base::support::coded;
use mixdog_core_base::support::failed;
use mixdog_core_base::support::holds_no_data;
use mixdog_core_base::support::io_failure;
use mixdog_core_base::support::is_js_space;
use mixdog_core_base::support::js_trim;
use mixdog_core_base::support::path_lock;
use mixdog_core_base::support::remove_file_forced;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::ConfigError;
use mixdog_core_config::config::harness::instruction_revision;
use mixdog_core_config::config::harness::normalize_rule_text;
use mixdog_core_config::workflow::ids::clean;
use mixdog_core_config::workflow::ids::one_line;
use mixdog_core_config::workflow::pack::read_text_safe;
use serde_json::Value;
use serde_json::json;

use super::AgentDefinitions;
use super::AgentsError;
use super::LeadStatus;
use super::avatar::AvatarUpdate;
use super::avatar::avatar_update;
use super::avatar::normalize_agent_avatar;
use super::edit;
use super::lifecycle;

pub const PERSONA_FILE: &str = "PERSONA.md";
pub const AGENT_FILE: &str = "AGENT.md";
/// Must match the relative path in `instructions.rs` so both share the same `path_lock` key.
pub(super) const MIXY_RULE_REL: &str = "bot-mode/MIXY.md";
pub(super) const LEAD_FILE_MAX_BYTES: usize = 256 * 1024;
const NAME_MAX_UTF16: usize = 64;

pub(super) fn mixy_rule_paths(shipped: &Path, data: &Path) -> (PathBuf, PathBuf) {
    (shipped.join("rules").join(MIXY_RULE_REL), data.join("rules").join(MIXY_RULE_REL))
}

/// The revision of one of Mixy's texts as it reads, in the `instructions` domain's scheme.
#[must_use]
pub fn lead_text_revision(text: &str) -> String {
    instruction_revision(!text.is_empty(), None, text)
}

/// A save made against a revision the text no longer has is refused.
fn assert_current(file: &str, expected: Option<&str>, current: &str) -> Result<(), CoreError> {
    match expected {
        Some(expected) if expected != lead_text_revision(current) => {
            Err(coded("agent", "INSTRUCTION_FILE_CONFLICT", format!("INSTRUCTION_FILE_CONFLICT: \"{file}\" changed since it was loaded")))
        }
        _ => Ok(()),
    }
}

pub(super) fn decode_rule_bytes(bytes: &[u8]) -> Result<String, &'static str> {
    if bytes.len() > LEAD_FILE_MAX_BYTES {
        return Err("too-large");
    }
    if holds_no_data(bytes) {
        return Err("empty");
    }
    if bytes.contains(&0) {
        return Err("not-text");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "not-text")?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text).to_owned())
}

#[allow(clippy::disallowed_methods, reason = "lane job body: runs on interactive or durability io lane")]
pub(super) fn read_rule_file(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let text = decode_rule_bytes(&bytes).ok()?;
    let trimmed = text.replace("\r\n", "\n").trim_end_matches(is_js_space).to_owned();
    (!js_trim(&trimmed).is_empty()).then_some(trimmed)
}

pub(super) fn effective_mixy_rule(shipped: &Path, data: &Path) -> String {
    let (shipped_path, user_path) = mixy_rule_paths(shipped, data);
    read_rule_file(&user_path).or_else(|| read_rule_file(&shipped_path)).unwrap_or_default()
}

pub(super) fn lock_rule<T>(path: &Path, job: impl FnOnce() -> T) -> T {
    let lock = path_lock(path);
    let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    job()
}

fn remove_with_backup(path: &Path) -> Result<(), CoreError> {
    let mut backup = path.as_os_str().to_owned();
    backup.push(".bak");
    remove_file_forced(Path::new(&backup)).map_err(|failure| io_failure("agent", &failure))?;
    remove_file_forced(path).map_err(|failure| io_failure("agent", &failure))
}

impl LeadStatus {
    /// The answer of `getLeadStatus`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "created": self.created,
            "name": self.name,
            "avatar": self.avatar,
            "homeChatted": self.home_chatted,
            "route": self.route,
        })
    }
}

impl AgentDefinitions {
    /// `getLeadPersona`: the identity-folder file's trimmed text, empty when it is missing.
    pub async fn lead_file(&self, file: &'static str) -> Result<String, AgentsError> {
        self.job(move |folders, lane| read_text_safe(&folders.identity_dir(lane).join(file))).await
    }

    /// `getLeadAgentBody`: Mixy's effective `MIXY.md` text (user override if usable, else shipped).
    pub async fn lead_agent_body(&self) -> Result<String, AgentsError> {
        self.job(|folders, _| effective_mixy_rule(&folders.shipped, &folders.data)).await
    }

    /// `saveLeadPersona`: saved empty, the file goes. The answer is what the file now reads as. With `expected`, the
    /// save is refused unless the file still reads at that revision ([`lead_text_revision`]).
    pub async fn save_lead_file(&self, file: &'static str, text: &Value, expected: Option<String>) -> Result<String, AgentsError> {
        let writes = self.writes()?;
        let value = clean(Some(text));
        if value.len() > LEAD_FILE_MAX_BYTES {
            return Err(AgentsError::Refused(format!("{file} is larger than 256 KB")));
        }
        let dir = self.job(|folders, lane| folders.identity_dir(lane)).await?;
        let turn = lifecycle(&self.folders.data, MIXY_AGENT_ID).await;
        let (done, _turn) = self
            .write_job(&writes, turn, move |_, lane| -> Result<(), CoreError> {
                let target = dir.join(file);
                assert_current(file, expected.as_deref(), &read_text_safe(&target))?;
                if value.is_empty() {
                    // `rmSync(file, { force: true })`: an absent file is fine; a directory there
                    // is `ERR_FS_EISDIR`, and nothing is published.
                    return remove_file_forced(&target).map_err(|failure| io_failure("agent", &failure));
                }
                // The publication makes the folder (`mkdirSync(dir, { recursive: true })`) and
                // words its failure as Node does.
                edit::write_bytes(lane, &target, format!("{value}\n").as_bytes(), &edit::definition_write())
            })
            .await?;
        done.map_err(AgentsError::Lane)?;
        // Mixy's threads take it from their next turn.
        writes.effects.agents_changed().await;
        self.lead_file(file).await
    }

    /// `saveLeadAgentBody`: writes `<data>/rules/bot-mode/MIXY.md`, or removes the override when
    /// saved empty or equal to the shipped default. Answers the effective `MIXY.md` text. With `expected`, the save is
    /// refused unless the effective text still reads at that revision ([`lead_text_revision`]).
    pub async fn save_lead_agent_body(&self, text: &Value, expected: Option<String>) -> Result<String, AgentsError> {
        let writes = self.writes()?;
        let value = js_trim(&clean(Some(text)).replace("\r\n", "\n")).to_owned();
        if value.contains('\0') {
            return Err(AgentsError::Refused("instruction text must be plain text".into()));
        }
        // Account for the trailing newline written to disk so the rule reader does not reject it.
        if !value.is_empty() && value.len() + 1 > LEAD_FILE_MAX_BYTES {
            return Err(AgentsError::Refused(format!("{AGENT_FILE} is larger than 256 KB")));
        }
        let turn = lifecycle(&self.folders.data, MIXY_AGENT_ID).await;
        let (done, _turn) = self
            .write_job(&writes, turn, move |folders, lane| -> Result<(), CoreError> {
                let (shipped, user) = mixy_rule_paths(&folders.shipped, &folders.data);
                lock_rule(&user, || {
                    let default_body = read_rule_file(&shipped).unwrap_or_default();
                    let current = read_rule_file(&user).unwrap_or_else(|| default_body.clone());
                    assert_current("MIXY.md", expected.as_deref(), &current)?;
                    if value.is_empty() || normalize_rule_text(&value) == normalize_rule_text(&default_body) {
                        return remove_with_backup(&user);
                    }
                    edit::write_bytes(lane, &user, format!("{value}\n").as_bytes(), &edit::definition_write())
                })
            })
            .await?;
        done.map_err(AgentsError::Lane)?;
        writes.effects.agents_changed().await;
        self.lead_agent_body().await
    }

    /// `saveLeadIdentity(payload)`: Mixy's name and face. A name `""` and an avatar `null` go
    /// back to the defaults; a key the payload does not have is kept.
    pub async fn save_lead_identity(&self, payload: &Value) -> Result<Value, AgentsError> {
        let writes = self.writes()?;
        let dir = self.job(|folders, lane| folders.identity_dir(lane)).await?;
        let turn = lifecycle(&self.folders.data, MIXY_AGENT_ID).await;
        let payload = payload.clone();
        let named = payload.as_object().is_some_and(|keys| keys.contains_key("name"));
        let (done, _turn) = self
            .write_job(&writes, turn, move |_, lane| -> Result<(), CoreError> {
                let text = |text: String| failed("agent", text);
                let mut manifest = edit::read_manifest_coded(lane, &dir)?;
                let keys = payload.as_object();
                if let Some(name) = keys.and_then(|keys| keys.get("name")).map(|name| one_line(Some(name))) {
                    if mixdog_js::utf16_len(&name) > NAME_MAX_UTF16 {
                        return Err(text("name must be 64 characters or fewer".to_owned()));
                    }
                    if name.is_empty() {
                        manifest.shift_remove("name");
                    } else {
                        manifest.insert("name".into(), Value::String(name));
                    }
                }
                let update = keys.and_then(|keys| keys.get("avatar")).map(|avatar| avatar_update(avatar, &dir)).transpose().map_err(text)?;
                match &update {
                    Some(AvatarUpdate { avatar: Some(avatar), .. }) => {
                        manifest.insert("avatar".into(), avatar.clone());
                    }
                    Some(_) => {
                        manifest.shift_remove("avatar");
                    }
                    None => {}
                }
                edit::write_manifest_coded(lane, &dir.join("agent.json"), &manifest)?;
                let stored = manifest.get("avatar").and_then(normalize_agent_avatar);
                edit::sync_avatar_files_coded(lane, &dir, stored.as_ref(), update.as_ref().map_or(&[], |update| &update.writes))
            })
            .await?;
        done.map_err(AgentsError::Lane)?;
        // The name is in Mixy's prompt (her identity line); the face is not.
        if named {
            writes.effects.agents_changed().await;
        }
        Ok(self.lead_status().await?.to_json())
    }

    /// `setLeadCreated(created, description)`: sets the flag (and Mixy's job when given); every
    /// other key stays. A damaged manifest with no good copy is left alone and the status stays
    /// as read: a rewrite would drop her connector policy.
    pub async fn set_lead_created(&self, created: &Value, description: &Value) -> Result<Value, AgentsError> {
        let Some(created) = created.as_bool() else {
            return Err(AgentsError::Refused("created must be a boolean".into()));
        };
        let writes = self.writes()?;
        let dir = self.job(|folders, lane| folders.identity_dir(lane)).await?;
        let turn = lifecycle(&self.folders.data, MIXY_AGENT_ID).await;
        let job = one_line(Some(description));
        let (done, _turn) = self
            .write_job(&writes, turn, move |_, lane| -> Result<(), CoreError> {
                let Ok(mut manifest) = edit::read_manifest_coded(lane, &dir) else {
                    return Ok(());
                };
                manifest.insert("created".into(), Value::Bool(created));
                if !job.is_empty() {
                    manifest.insert("description".into(), Value::String(job));
                }
                edit::write_manifest_coded(lane, &dir.join("agent.json"), &manifest)
            })
            .await?;
        done.map_err(AgentsError::Lane)?;
        Ok(self.lead_status().await?.to_json())
    }
}

/// The one pixel face every Lead row on the bot page wears, shared by every device that follows
/// this host. Only a mascot look counts; `null` (the default grey pup) is stored as no key.
#[derive(Clone)]
pub struct LeadAppearance {
    config: Config,
}

impl LeadAppearance {
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    /// `getLeadAppearance`.
    #[must_use]
    pub fn get(&self) -> Value {
        let stored = self.config.agent().get("leadAvatar").and_then(normalize_agent_avatar);
        json!({ "avatar": stored.filter(|avatar| avatar["kind"] == "mascot") })
    }

    /// `setLeadAppearance(avatar)`.
    pub async fn set(&self, avatar: &Value) -> Result<Value, AgentsError> {
        let before = self.config.agent();
        let mut after = before.clone();
        if avatar.is_null() {
            after.shift_remove("leadAvatar");
        } else {
            let mascot = normalize_agent_avatar(avatar).filter(|avatar| avatar["kind"] == "mascot");
            let mascot = mascot.ok_or_else(|| AgentsError::Refused("usage: setLeadAppearance(a mascot appearance or null)".into()))?;
            after.insert("leadAvatar".into(), mascot);
        }
        // A failed write throws what `fs` threw (`EPERM: operation not permitted, rename ...`).
        self.config.save_agent_config(&before, &after, false).await.map_err(|error| match error {
            ConfigError::Publish(failure) => AgentsError::Lane(edit::publish_failure(failure)),
            other => AgentsError::Config(other),
        })?;
        Ok(self.get())
    }
}
