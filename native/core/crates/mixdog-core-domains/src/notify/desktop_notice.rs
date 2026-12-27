//! Desktop notices: the few problems the desktop tells
//! the user as a toast (sign-in expired, secure storage failing, a conversation not saved), raised
//! wherever they are detected. They are the `notice` section (DS §2.4, key = notice key): a raise is
//! the entry's publication, a clear its removal, so a client that attaches later reads the standing
//! ones from its snapshot.
//!
//! A notice is raised once per key until [`DesktopNotices::clear`] re-arms it, so a retry or a poll
//! never repeats it. The value is `{key, code, params}` with string
//! params; the renderer words it by `code`.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

use mixdog_core_api::state::{SectionChange, StatePublisher};
use mixdog_core_base::disk_watch::{DiskNotices, LowDrive};
use mixdog_core_base::state::change_of;
use mixdog_protocol::SectionName;
use serde_json::{Map, Value, json};

/// The key and code of the keychain's notice (`keychain-cjs.cjs` `_noticeSecretStoreFailure`).
const SECRET_STORAGE_KEY: &str = "secret-storage";
const SECRET_STORAGE_CODE: &str = "secret-storage-failed";

fn conversation_save_key(session: &str) -> String {
    format!("conversation-save:{session}")
}

pub struct DesktopNotices {
    publisher: Arc<dyn StatePublisher>,
    /// Held across a publication so the section's revisions follow the order of the raises.
    raised: Mutex<HashSet<String>>,
}

impl DesktopNotices {
    pub fn new(publisher: Arc<dyn StatePublisher>) -> Arc<Self> {
        Arc::new(Self { publisher, raised: Mutex::new(HashSet::new()) })
    }

    /// `raiseDesktopNotice(key, code, params)`: false when `key` or `code` is empty or the key is
    /// already raised.
    pub fn raise(&self, key: &str, code: &str, params: &[(&str, &str)]) -> bool {
        if key.is_empty() || code.is_empty() {
            return false;
        }
        let mut raised = self.raised.lock().unwrap_or_else(PoisonError::into_inner);
        if !raised.insert(key.to_owned()) {
            return false;
        }
        let params: Map<String, Value> = params.iter().map(|(name, value)| ((*name).to_owned(), json!(value))).collect();
        let notice = json!({ "key": key, "code": code, "params": params });
        self.publisher.publish(SectionName::Notice, Some(key.to_owned()), change_of(&notice));
        true
    }

    /// `clearDesktopNotice(key)`: the condition behind `key` is over, the next raise shows again.
    pub fn clear(&self, key: &str) {
        let mut raised = self.raised.lock().unwrap_or_else(PoisonError::into_inner);
        if raised.remove(key) {
            self.publisher.publish(SectionName::Notice, Some(key.to_owned()), SectionChange::Removed);
        }
    }

    /// The keychain holder's notice, for `mixdog_secrets::default_store_with_status`: raised on
    /// every failure the tracker reports, shown once (`secret-storage` stays raised).
    pub fn secret_storage_failed(self: &Arc<Self>) -> Arc<dyn Fn() + Send + Sync> {
        let notices = Arc::clone(self);
        Arc::new(move || {
            notices.raise(SECRET_STORAGE_KEY, SECRET_STORAGE_CODE, &[]);
        })
    }
}

/// `PROVIDER_DISPLAY_NAMES` (`runtime/shared/provider-display-name.mjs`).
const PROVIDER_DISPLAY_NAMES: [(&str, &str); 24] = [
    ("openai-oauth", "OpenAI OAuth"),
    ("anthropic-oauth", "Anthropic OAuth"),
    ("grok-oauth", "Grok OAuth"),
    ("muse-code-oauth", "Muse Code"),
    ("command-code-oauth", "Command Code"),
    ("mimo-oauth", "MiMo"),
    ("cursor-oauth", "Cursor OAuth"),
    ("devin-oauth", "Devin"),
    ("antigravity-oauth", "Antigravity OAuth"),
    ("openai", "OpenAI API"),
    ("openai-api", "OpenAI API"),
    ("anthropic", "Anthropic API"),
    ("anthropic-api", "Anthropic API"),
    ("gemini", "Gemini API"),
    ("gemini-api", "Gemini API"),
    ("xai", "xAI API"),
    ("xai-api", "xAI API"),
    ("deepseek", "DeepSeek API"),
    ("deepseek-api", "DeepSeek API"),
    ("stepfun", "StepFun"),
    ("opencode-go-oauth", "OpenCode Go OAuth"),
    ("openrouter", "OpenRouter"),
    ("mixdog-local", "Local Provider"),
    ("default", "Default"),
];

/// `providerDisplayName(provider)`: an unknown id displays as itself, none as `Provider`.
pub fn provider_display_name(provider: &str) -> String {
    let lower = provider.to_lowercase();
    match PROVIDER_DISPLAY_NAMES.iter().find(|(id, _)| *id == lower) {
        Some((_, name)) => (*name).to_owned(),
        None if provider.is_empty() => "Provider".to_owned(),
        None => provider.to_owned(),
    }
}

impl DesktopNotices {
    /// A turn on `provider` failed (`failTurn`, turn.mjs:561-567): the provider refused the sign-in
    /// (`kind` is `auth`), so the desktop says so once per provider until a turn on it succeeds.
    pub fn turn_failed(&self, provider: &str, kind: Option<&str>) {
        if !provider.is_empty() && kind == Some("auth") {
            self.raise(&format!("provider-sign-in:{provider}"), "provider-sign-in-expired", &[("name", &provider_display_name(provider))]);
        }
    }

    /// A turn on `provider` finished normally (`completeTurn`, turn.mjs:537).
    pub fn turn_completed(&self, provider: &str) {
        if !provider.is_empty() {
            self.clear(&format!("provider-sign-in:{provider}"));
        }
    }

    /// `signInExpired(serverName)` (oauth-request.mjs:7-9).
    pub fn connector_sign_in_expired(&self, server: &str) {
        if !server.is_empty() {
            self.raise(&format!("connector-sign-in:{server}"), "connector-sign-in-expired", &[("name", server)]);
        }
    }

    /// `clearDesktopNotice(signInNoticeKey(serverName))` (oauth-request.mjs:102, :137).
    pub fn connector_sign_in_restored(&self, server: &str) {
        if !server.is_empty() {
            self.clear(&format!("connector-sign-in:{server}"));
        }
    }

    /// The notice for a session holding conversation rows the disk does not have: one standing entry per session, told once
    /// until [`Self::conversation_save_resolved`] withdraws it.
    pub fn conversation_save_failed(&self, session: &str) {
        self.raise(&conversation_save_key(session), "conversation-save-failed", &[("session", session)]);
    }

    /// The session's unsaved rows are acknowledged: its notice leaves the section, so a window that attaches later is not
    /// shown it. Another session's notice stands.
    pub fn conversation_save_resolved(&self, session: &str) {
        self.clear(&conversation_save_key(session));
    }

    /// `offloadCopies`'s notice (`node-fix-prune-after-save.patch`): no tool-result file is pruned while the session
    /// `name` cannot be read; told once per run, naming the first such session.
    pub fn offload_prune_blocked(&self, name: &str) {
        self.raise("offload-prune-blocked", "offload-prune-blocked", &[("name", name)]);
    }

    /// The automatic cleanup is about to remove worktrees for the first time: how many, and the renderer says where to change it.
    pub fn worktrees_first_cleanup(&self, count: usize) {
        self.raise("worktrees-first-cleanup", "worktrees-first-cleanup", &[("count", &count.to_string())]);
    }

    /// The first ones are gone already: the disk had no room to wait.
    pub fn worktrees_removed_for_space(&self, count: usize) {
        self.raise("worktrees-removed-for-space", "worktrees-removed-for-space", &[("count", &count.to_string())]);
    }
}

fn disk_low_key(volume: &str) -> String {
    format!("disk-low:{volume}")
}

/// A drive low on room: one standing entry per volume, with its free bytes.
impl DiskNotices for DesktopNotices {
    fn low(&self, low: &LowDrive) {
        self.raise(&disk_low_key(&low.volume), "disk-low", &[("drive", &low.drive), ("freeBytes", &low.free.to_string())]);
    }

    fn withdrawn(&self, volume: &str) {
        self.clear(&disk_low_key(volume));
    }
}
