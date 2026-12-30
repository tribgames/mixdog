//! The provider account pool (`provider-accounts.mjs`): the roster of
//! accounts per OAuth provider in `<D>/provider-accounts.json` (+ `.bak`) and
//! each non-default account's credential in
//! `<D>/provider-accounts/<provider>/<uuid>.json`. Reads are lane jobs; writes
//! are atomic, under the file's lock, and keep the replaced version as `.bak`.
//!
//! [`AccountStore`] is the read/update API (`getProviderAccounts` /
//! `updateProviderAccounts` of the protocol, Command Code's `isFirstSignIn`);
//! [`policy`] holds the pure rotation decisions.

mod binding;
mod file;
mod model;
pub mod policy;
pub mod rotation;
pub mod validity;

use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) use binding::carry;
pub use binding::has_explicit_provider_auth_binding;
pub use binding::replace_provider_auth_bindings;
pub use binding::with_provider_account;
use mixdog_core_api::domain::provider::QuotaLimitScope;
use mixdog_js::js_trim;
use mixdog_js::slice_utf16;
use mixdog_js::utf16_len;
pub use model::Account;
pub use model::Block;
pub use model::PeakUse;
pub use model::Policy;
pub use model::Pool;
pub use model::REMAINING;
pub use model::Usage;
pub use model::Window;
pub use model::usage_cap;
use serde_json::Value;

use crate::oauth::CredentialFile;
use crate::oauth::CredentialIo;
use crate::oauth::Probe;
use crate::oauth::pace::Pace;
use crate::oauth::pace::SystemPace;

pub const ACCOUNT_PROVIDERS: [&str; 11] = [
    "openai-oauth",
    "anthropic-oauth",
    "grok-oauth",
    "muse-code-oauth",
    "command-code-oauth",
    "mimo-oauth",
    "cursor-oauth",
    "devin-oauth",
    "antigravity-oauth",
    "acp-antigravity",
    "opencode-go-oauth",
];
/// Node's tri-state credential probe (oauthCredentialProbeState): a deliberate logout is Absent,
/// a file that exists and cannot be read now is Unreadable and never a logout.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CredentialState {
    Present,
    Absent,
    Unreadable,
}

pub const MAX_ACCOUNTS: usize = 20;
/// A refusal block is an avoidance hint for the roster, not the retry
/// schedule: capped so a header asking for days cannot idle an account.
pub const MAX_BLOCK_MS: i64 = 6 * 60 * 60_000;
/// How far a meter's reset may sit past a refusal's named reset and still be the same cycle: the refusal states its
/// reset as a countdown read at the refusal, the meter as a time read at the measurement.
const RESET_MATCH_MS: i64 = 60_000;
const MAX_LABEL: usize = 80;

#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    /// A malformed argument (Node's `TypeError`).
    #[error("{0}")]
    Invalid(String),
    /// A well-formed request the roster refuses (Node's `Error`).
    #[error("{0}")]
    Rejected(String),
    /// The roster is a newer build's: it is left untouched.
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    Io(#[from] io::Error),
}

impl AccountError {
    /// The roster call never ran (its lane refused or dropped the job): an unread roster is not
    /// an empty one.
    pub fn unrun(&self) -> bool {
        matches!(self, AccountError::Io(error) if crate::oauth::is_lane_unrun(error))
    }
}

fn invalid<T>(message: &str) -> Result<T, AccountError> {
    Err(AccountError::Invalid(message.into()))
}

fn not_connected<T>() -> Result<T, AccountError> {
    Err(AccountError::Rejected("Account is no longer connected.".into()))
}

/// Unix ms on `clock`.
fn clock_ms(clock: &dyn Pace) -> i64 {
    i64::try_from(clock.now_ms()).unwrap_or(i64::MAX)
}

/// A quota refusal the account's usable credits now cover: credit use lifts it, unless the refusal came while credits
/// were already in use.
fn lifted_by_credits(usage: &Option<Usage>, block: &Block) -> bool {
    block.blocked_quota == Some(true) && block.blocked_with_credits != Some(true) && policy::block_covered_by_credits(usage, block)
}

/// Whether a meter's `reset` is the one `block` was refused until.
fn resets_with(block: &Block, reset: i64) -> bool {
    (reset - block.blocked_until).abs() <= RESET_MATCH_MS
}

/// The most `usage` reads as used on the windows of the cycle `block` was refused in, or with none of them in the reading,
/// on those that state no reset, an unused one only where nothing at all is used. `None`: it tells nothing of the refused
/// cycle.
fn refused_use(usage: &Option<Usage>, block: &Block) -> Option<f64> {
    let measured: Vec<(Option<i64>, f64)> =
        policy::block_evidence_windows(usage, block).iter().filter_map(|w| Some((w.reset_at.filter(|r| *r != 0), w.used_pct?))).collect();
    let refused = measured.iter().filter(|(reset, _)| reset.is_some_and(|r| resets_with(block, r))).map(|(_, used)| *used).reduce(f64::max);
    let unstated = measured.iter().filter(|(reset, _)| reset.is_none()).map(|(_, used)| *used).reduce(f64::max);
    refused.or(unstated.filter(|used| *used > 0.0 || measured.iter().all(|(_, used)| *used <= 0.0)))
}

/// A custom provider (`custom-<id>`) pools its API keys in the same roster.
pub fn is_custom_key_provider(provider: &str) -> bool {
    provider.strip_prefix("custom-").is_some_and(|rest| !rest.is_empty())
}

/// Whether `provider` keeps an account roster; any other provider sends on its one credential.
pub fn is_account_provider(provider: &str) -> bool {
    ACCOUNT_PROVIDERS.contains(&provider) || is_custom_key_provider(provider)
}

pub(crate) fn valid_account_id(id: &str) -> bool {
    id == "default" || (id.len() == 36 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-'))
}

fn require_provider(provider: &str) -> Result<(), AccountError> {
    if is_account_provider(provider) { Ok(()) } else { invalid("Unknown OAuth provider.") }
}

fn require_id(id: &str) -> Result<(), AccountError> {
    if valid_account_id(id) { Ok(()) } else { invalid("Invalid provider account id.") }
}

/// A new account id (a v4 UUID).
pub fn new_account_id() -> String {
    crate::registry::accounting::random_uuid()
}

/// Labels an earlier build assigned automatically map to the fixed
/// `Account 1`, not to the row's position, which would change on a reorder.
const LEGACY_AUTO_LABELS: [&str; 3] = ["default account", "existing account", "기존 계정"];

fn normalize(provider: &str, mut pool: Pool) -> Pool {
    for (index, row) in pool.accounts.iter_mut().enumerate() {
        let label = js_trim(row.label.as_deref().unwrap_or("")).to_owned();
        if LEGACY_AUTO_LABELS.contains(&label.to_lowercase().as_str()) {
            row.label = Some("Account 1".into());
        } else if label.is_empty() {
            row.label = Some(format!("Account {}", index + 1));
        }
        // A reading stored before per-model gating steers nothing until the
        // account is measured again.
        if row.usage.as_ref().is_some_and(|u| policy::stale_quota_windows(provider, &u.windows)) {
            row.usage = None;
        }
    }
    if pool.implicit_usage.as_ref().is_some_and(|u| policy::stale_quota_windows(provider, &u.windows)) {
        pool.implicit_usage = None;
    }
    let policy = pool.policy();
    pool.set_policy(policy);
    pool
}

/// Whether every window of `usage` was measured under the sign-in `stamp` names.
fn measured_by(usage: &Usage, stamp: Option<&str>) -> bool {
    stamp.is_some() && usage.windows.iter().all(|w| w.extra.get(model::CREDENTIAL).and_then(Value::as_str) == stamp)
}

fn pool_of(roster: &Value, provider: &str) -> Pool {
    roster["providers"].get(provider).and_then(|raw| serde_json::from_value(raw.clone()).ok()).unwrap_or_default()
}

/// A change to a roster, as `updateProviderAccounts` sends it. Every field is
/// optional; they apply in this order.
#[derive(Clone, Debug, Default)]
pub struct AccountChange {
    /// `(account id, new label)`.
    pub rename: Option<(String, String)>,
    pub selected_id: Option<String>,
    /// Every connected account id exactly once.
    pub order: Option<Vec<String>>,
    pub auto: Option<bool>,
    pub policy: Option<Policy>,
    pub use_credits: Option<bool>,
    /// `(account id, cap)`: the account's usage cap, `None` for none.
    pub usage_cap: Option<(String, Option<u8>)>,
}

/// A usage reading to record: one meter per window.
#[derive(Clone, Debug, Default)]
pub struct QuotaWindowInput {
    pub label: String,
    pub used_pct: Option<f64>,
    pub reset_at: Option<i64>,
    pub models: Option<Vec<String>>,
    pub except: Option<Vec<String>>,
    pub limit: Option<String>,
    /// See `Window::binding`.
    pub binding: Option<bool>,
    /// What the provider states is left of the window (credits or dollars), apart from its rounded percent. A full
    /// percent with something left is not exhaustion evidence (`policy::window_full`).
    pub remaining: Option<f64>,
    /// The stamp of the sign-in that measured the window (`model::CREDENTIAL`); none when unproven.
    pub credential: Option<String>,
}

/// How a block was scheduled and what it is evidence of.
#[derive(Clone, Debug, Default)]
pub struct BlockOptions {
    /// `true` when the server scheduled the window (`retry-after`).
    pub server_scheduled: bool,
    /// Quota evidence (a typed refusal or an exhausted window).
    pub quota: bool,
    /// `true` when a live reading taken at the refusal confirmed the account's credit balance.
    pub credit_measured: bool,
    /// The server's id of the limit the refusal named.
    pub limit: String,
    /// `until` is the quota reset the server named: kept as given.
    pub reset: bool,
    /// The models the refused allowance serves, where it is known apart from the meters.
    pub scope: Option<QuotaLimitScope>,
}

fn model_tokens(tokens: Option<Vec<String>>) -> Option<Vec<String>> {
    tokens.map(|t| t.into_iter().take(12).map(|x| slice_utf16(&js_trim(&x).to_lowercase(), 80)).filter(|x| !x.is_empty()).collect())
}

/// A reading's window as the roster stores it, its fields bounded.
fn stored_window(w: QuotaWindowInput) -> Window {
    let mut extra = serde_json::Map::new();
    if let Some(n) = w.remaining.and_then(serde_json::Number::from_f64) {
        extra.insert(model::REMAINING.to_owned(), Value::Number(n));
    }
    if let Some(stamp) = w.credential.filter(|s| !s.is_empty()) {
        extra.insert(model::CREDENTIAL.to_owned(), Value::String(stamp));
    }
    Window {
        label: slice_utf16(&w.label, 40),
        used_pct: w.used_pct.filter(|p| p.is_finite()),
        reset_at: w.reset_at,
        models: model_tokens(w.models),
        // `except` carves a separately metered subset out of `models`, so it is kept beside them.
        except: model_tokens(w.except).filter(|e| !e.is_empty()),
        limit: w.limit.map(|l| slice_utf16(js_trim(&l), 80)).filter(|l| !l.is_empty()),
        binding: w.binding,
        extra,
    }
}

type SelectionHook = Arc<dyn Fn() + Send + Sync>;

/// `(provider, file in the data folder, variable that names another file)` of each OAuth provider's own credential
/// (`*_CREDENTIALS_PATH` of the provider modules' `loadTokens()`).
const OWN_FILES: [(&str, &str, &str); 11] = [
    ("openai-oauth", "openai-oauth.json", "OPENAI_OAUTH_CREDENTIALS_PATH"),
    ("anthropic-oauth", "anthropic-oauth-credentials.json", "ANTHROPIC_OAUTH_CREDENTIALS_PATH"),
    ("grok-oauth", "grok-oauth.json", "GROK_OAUTH_CREDENTIALS_PATH"),
    ("muse-code-oauth", "muse-code-oauth.json", "MUSE_CODE_OAUTH_CREDENTIALS_PATH"),
    ("command-code-oauth", "command-code-oauth.json", "COMMAND_CODE_OAUTH_CREDENTIALS_PATH"),
    ("opencode-go-oauth", "opencode-go-oauth.json", "OPENCODE_GO_OAUTH_CREDENTIALS_PATH"),
    ("mimo-oauth", "mimo-oauth.json", "MIMO_OAUTH_CREDENTIALS_PATH"),
    ("cursor-oauth", "cursor-oauth.json", "CURSOR_OAUTH_CREDENTIALS_PATH"),
    ("devin-oauth", "devin-oauth.json", "DEVIN_OAUTH_CREDENTIALS_PATH"),
    ("antigravity-oauth", "antigravity-oauth.json", "ANTIGRAVITY_OAUTH_CREDENTIALS_PATH"),
    ("acp-antigravity", "acp-antigravity.json", "ACP_ANTIGRAVITY_CREDENTIALS_PATH"),
];

/// The provider's default slot: an in-process host binding, then the environment override, then the data directory.
fn own_file_in(dir: &Path, var: &dyn Fn(&str) -> Option<String>, provider: &str) -> PathBuf {
    if let Some(path) = binding::explicit_provider_auth_path(provider) {
        return path;
    }
    let Some((_, file, variable)) = OWN_FILES.iter().find(|(id, _, _)| *id == provider) else {
        return dir.join(format!("{provider}.json"));
    };
    match var(variable).filter(|path| !path.is_empty()) {
        Some(explicit) => std::path::absolute(&explicit).unwrap_or_else(|_| PathBuf::from(explicit)),
        None => dir.join(file),
    }
}

/// Where account `id` of `provider` keeps its credential under data folder `dir`: `None` for `default`, whose file is
/// the provider's own.
fn account_path_in(dir: &Path, provider: &str, id: &str) -> Result<Option<PathBuf>, AccountError> {
    require_provider(provider)?;
    require_id(id)?;
    Ok((id != "default").then(|| dir.join("provider-accounts").join(provider).join(format!("{id}.json"))))
}

/// The credential file of slot `slot` under data folder `dir`: the provider's own file for `default`, else the account's.
fn slot_path(dir: &Path, var: &dyn Fn(&str) -> Option<String>, provider: &str, slot: &str) -> Result<PathBuf, AccountError> {
    Ok(account_path_in(dir, provider, slot)?.unwrap_or_else(|| own_file_in(dir, var, provider)))
}

/// `CURSOR_ACCESS_TOKEN` read through `var`: while it is set, the credential in force for the `default` Cursor slot in
/// place of its file, as a send uses it.
fn override_in(var: &dyn Fn(&str) -> Option<String>, provider: &str, slot: &str) -> Option<String> {
    (provider == "cursor-oauth" && slot == "default").then(|| var("CURSOR_ACCESS_TOKEN")).flatten().filter(|token| !token.is_empty())
}

/// The document an override stands in for: the tokens a send reads from it.
fn override_document(token: String) -> Option<serde_json::Map<String, Value>> {
    crate::providers::cursor::auth::document(&crate::providers::cursor::auth::StoredTokens::standing_in(token)).ok()
}

/// The stamp of `doc`, the credential in force for a slot, while it is a sign-in at `now_ms`.
fn signed_in_stamp(provider: &str, doc: &serde_json::Map<String, Value>, now_ms: f64) -> Option<String> {
    validity::credential_valid(provider, doc, now_ms).then(|| crate::service::oauth_usage::credential_stamp(provider, doc)).flatten()
}

/// [`AccountStore::quota_credential`] for a reader of data folder `dir` that reads the files and the environment itself:
/// `var` gives an environment variable, `read` a file's text.
pub fn slot_stamp(
    dir: &Path,
    provider: &str,
    slot: &str,
    var: &dyn Fn(&str) -> Option<String>,
    read: &dyn Fn(&Path) -> Option<String>,
    now_ms: f64,
) -> Option<String> {
    let doc = match override_in(var, provider, slot) {
        Some(token) => override_document(token)?,
        None => match mixdog_statefile::parse_json_text(read(&slot_path(dir, var, provider, slot).ok()?)?.as_bytes()) {
            Ok(Value::Object(doc)) => doc,
            _ => return None,
        },
    };
    signed_in_stamp(provider, &doc, now_ms)
}

#[cfg(test)]
mod answers_tests;
#[cfg(test)]
mod rotation_tests;
#[cfg(test)]
mod sign_in_rules_tests;
#[cfg(test)]
mod tests;

/// Handle on one data directory's account roster.
#[derive(Clone)]
pub struct AccountStore {
    dir: PathBuf,
    io: CredentialIo,
    on_selection_change: Option<SelectionHook>,
    /// The service clock: stored cooldowns and rotation waits read this one.
    clock: Arc<dyn Pace>,
    /// A remote-mode server holds no model credentials: every credential file reads as absent.
    remote_client: bool,
    /// The environment whose `*_OAUTH_CREDENTIALS_PATH` names a provider's own file in place of the data dir's, and whose
    /// `CURSOR_ACCESS_TOKEN` stands in for the default Cursor slot's file.
    env: Option<Arc<dyn crate::registry::keys::Environment>>,
}
impl AccountStore {
    pub fn new(dir: PathBuf, io: CredentialIo) -> Self {
        Self { dir, io, on_selection_change: None, clock: Arc::new(SystemPace), remote_client: false, env: None }
    }

    /// Reads each provider's own credential where its `*_OAUTH_CREDENTIALS_PATH` in `env` names it (resolved against
    /// the process's working directory), as Node's provider modules do, and the default Cursor slot's from its override.
    pub fn with_env(mut self, env: Arc<dyn crate::registry::keys::Environment>) -> Self {
        self.env = Some(env);
        self
    }

    /// The environment's variables that name where a provider's own credential file is.
    fn path_vars(&self) -> impl Fn(&str) -> Option<String> + '_ {
        |variable| self.env.as_ref().and_then(|env| env.var(variable))
    }

    fn own_file(&self, provider: &str) -> PathBuf {
        own_file_in(&self.dir, &self.path_vars(), provider)
    }

    /// The files the loaded config's OAuth probes read (`[providerAccountsPath(), ...oauthCredentialFiles()]`): the
    /// roster and every provider's own credential file, whether or not it exists yet.
    pub fn credential_inputs(&self) -> Vec<PathBuf> {
        std::iter::once(self.roster_path()).chain(OWN_FILES.iter().map(|(provider, _, _)| self.own_file(provider))).collect()
    }

    /// Until when the default slot's credential of `provider` is a sign-in (epoch ms), when that is a finite moment
    /// still ahead: the deadline at which the loaded config's `enabled` turns (`observeOAuthCredentialExpiry`).
    pub async fn credential_expiry(&self, provider: &str) -> Option<f64> {
        let now = self.now_ms() as f64;
        match self.current_credential_file(provider).ok()?.load_document().await {
            Probe::Present(document) => Some(validity::credential_until(provider, &document)).filter(|until| until.is_finite() && *until > now),
            Probe::Absent | Probe::Unreadable => None,
        }
    }

    /// The store of a server that holds no model credentials when `on`.
    pub fn remote_client(mut self, on: bool) -> Self {
        self.remote_client = on;
        self
    }

    /// Replaces the system clock (a rotation built over a [`Pace`] installs its own).
    pub fn with_clock(mut self, clock: Arc<dyn Pace>) -> Self {
        self.clock = clock;
        self
    }

    /// Unix ms on the service clock.
    pub(crate) fn now_ms(&self) -> i64 {
        clock_ms(&*self.clock)
    }

    /// Called after a write moved a provider's selected account: the selection
    /// decides which credential file the config's OAuth probe reads.
    pub fn on_selection_change(mut self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_selection_change = Some(Arc::new(hook));
        self
    }

    /// The plugin data folder (`getPluginData()`), where the roster and model caches live whatever a credential
    /// file's own path override says.
    pub fn data_dir(&self) -> &std::path::Path {
        &self.dir
    }

    pub fn roster_path(&self) -> PathBuf {
        self.dir.join("provider-accounts.json")
    }

    pub async fn adopt_antigravity_login(&self, http: &dyn crate::transport::HttpSend, cancel: &mixdog_rt::CancellationToken) -> Result<bool, AccountError> {
        use crate::providers::antigravity_cli::credentials::{PROVIDER_ID, managed_personal_login};

        if self.remote_client
            || has_explicit_provider_auth_binding(PROVIDER_ID)
            || self.path_vars()("ACP_ANTIGRAVITY_CREDENTIALS_PATH").is_some_and(|path| !path.is_empty())
        {
            return Ok(false);
        }
        let target = self.credential_file(PROVIDER_ID, "default")?;
        if !matches!(target.load_document_checked().await?, Probe::Absent) {
            return Ok(false);
        }
        // A disconnect keeps an empty pool: its presence rules out importing the old login again.
        let unclaimed = || async {
            Ok::<_, AccountError>(file::peek_roster(&self.io, self.roster_path()).await?.is_some_and(|r| r["providers"].get(PROVIDER_ID).is_none()))
        };
        if !unclaimed().await? {
            return Ok(false);
        }
        let discovery = managed_personal_login(&self.dir, &target, http, self.now_ms());
        let Some(result) = cancel.run_until_cancelled(discovery).await else { return Ok(false) };
        let Some(doc) = result? else { return Ok(false) };
        if !unclaimed().await? {
            return Ok(false);
        }
        Ok(target.replace_if(|stored| stored.is_empty(), doc).await?)
    }

    /// Where `id`'s credential lives: `None` for `default`, whose file is the
    /// provider's own (see [`Self::credential_file`]).
    pub fn account_path(&self, provider: &str, id: &str) -> Result<Option<PathBuf>, AccountError> {
        account_path_in(&self.dir, provider, id)
    }

    /// The credential file of account `id`: the provider's own file for
    /// `default`, else the account's file.
    pub fn credential_file(&self, provider: &str, id: &str) -> Result<CredentialFile, AccountError> {
        Ok(CredentialFile::new(slot_path(&self.dir, &self.path_vars(), provider, id)?, self.io).remote_client(self.remote_client))
    }

    /// The account slot `provider` resolves to now (`currentProviderAccountId`); `default` when the roster cannot be read.
    pub async fn current_slot(&self, provider: &str) -> String {
        self.current_provider_account_id(provider).await.unwrap_or_else(|_| "default".to_owned())
    }

    /// The credential file `provider`'s sends read (`boundProviderAuthPath`): at every read and write the file of the
    /// account the provider resolves to at that moment (a surrounding account scope, else the pool's selected account),
    /// and the provider's own file for the `default` slot.
    pub fn current_credential_file(&self, provider: &str) -> Result<CredentialFile, AccountError> {
        let own = self.credential_file(provider, "default")?;
        if !is_account_provider(provider) {
            return Ok(own);
        }
        let (store, name) = (self.clone(), provider.to_owned());
        Ok(own.following(Arc::new(move || {
            let (store, name) = (store.clone(), name.clone());
            Box::pin(async move {
                let slot = store.current_slot(&name).await;
                match store.account_path(&name, &slot) {
                    Ok(Some(path)) => path,
                    _ => store.own_file(&name),
                }
            })
        })))
    }

    /// `provider`'s roster, normalized; empty when it has none.
    pub async fn pool(&self, provider: &str) -> Result<Pool, AccountError> {
        require_provider(provider)?;
        let path = self.roster_path();
        let roster = file::read_roster(&self.io, path).await?;
        Ok(normalize(provider, pool_of(&roster, provider)))
    }

    /// `provider`'s roster as it is on disk, touching nothing: `None` when the file is damaged, which [`Self::pool`] would
    /// recover first; [`AccountError::Unsupported`] when a newer build wrote it, which [`Self::pool`] reads as empty.
    pub async fn peek_pool(&self, provider: &str) -> Result<Option<Pool>, AccountError> {
        require_provider(provider)?;
        let roster = file::peek_roster(&self.io, self.roster_path()).await?;
        Ok(roster.map(|roster| normalize(provider, pool_of(&roster, provider))))
    }

    /// Whether a read of the roster through [`Self::pool`] takes it as it is on disk, recovering nothing: it is absent,
    /// intact, or a newer build's.
    pub async fn roster_reads_in_place(&self) -> bool {
        matches!(file::peek_roster(&self.io, self.roster_path()).await, Ok(Some(_)) | Err(AccountError::Unsupported(_)))
    }

    /// `provider`'s accounts in use order (`readProviderAccountPool(..).accounts`).
    pub async fn accounts(&self, provider: &str) -> Result<Vec<Account>, AccountError> {
        Ok(self.pool(provider).await?.accounts)
    }

    /// Whether account `slot` (`default` or an account id) holds a credential.
    /// An unreadable file counts as present: it is never a logout.
    pub async fn has_credential(&self, provider: &str, slot: &str) -> Result<bool, AccountError> {
        Ok(match self.credential_file(provider, slot)?.load_document().await {
            Probe::Present(document) => !document.is_empty(),
            Probe::Absent => false,
            Probe::Unreadable => true,
        })
    }

    /// The tri-state of an account slot's credential file (`oauthCredentialProbeState`): present when
    /// its document is a sign-in by the provider's own rule ([`validity::credential_valid`]), absent
    /// when it is missing or the rule rejects it, unreadable when it exists and cannot be parsed.
    pub async fn credential_state(&self, provider: &str, slot: &str) -> Result<CredentialState, AccountError> {
        let now = self.now_ms() as f64;
        if let Some(document) = self.credential_override(provider, slot).and_then(override_document)
            && validity::credential_valid(provider, &document, now)
        {
            return Ok(CredentialState::Present);
        }
        Ok(match self.credential_file(provider, slot)?.load_document().await {
            Probe::Present(document) if validity::credential_valid(provider, &document, now) => CredentialState::Present,
            Probe::Present(_) | Probe::Absent => CredentialState::Absent,
            Probe::Unreadable => CredentialState::Unreadable,
        })
    }

    /// The credential in force for `slot` of `provider` in place of its file, while one is set ([`override_in`]).
    pub(crate) fn credential_override(&self, provider: &str, slot: &str) -> Option<String> {
        override_in(&|name| self.env.as_ref()?.key_var(name), provider, slot)
    }

    /// The sign-in a stored plan reading may describe, read without refreshing auth: the stamp of the credential in force
    /// for the slot ([`crate::service::oauth_usage::credential_stamp`]).
    pub(crate) async fn quota_credential(&self, provider: &str, slot: &str) -> Option<String> {
        let doc = match self.credential_override(provider, slot) {
            Some(token) => override_document(token)?,
            None => match self.credential_file(provider, slot).ok()?.load_document().await {
                Probe::Present(doc) => doc,
                Probe::Absent | Probe::Unreadable => return None,
            },
        };
        signed_in_stamp(provider, &doc, self.now_ms() as f64)
    }

    async fn update(&self, provider: &str, mutate: impl FnOnce(&mut Pool) -> Result<(), AccountError> + Send + 'static) -> Result<Pool, AccountError> {
        require_provider(provider)?;
        let path = self.roster_path();
        let name = provider.to_owned();
        let selection: Arc<std::sync::Mutex<(Option<String>, Option<String>)>> = Arc::default();
        let seen = selection.clone();
        let outcome = self
            .io
            .write_job(move |lane| {
                file::update_roster(lane, &path, |roster| {
                    let mut pool = pool_of(roster, &name);
                    let before = pool.selected_id.clone();
                    mutate(&mut pool)?;
                    *seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = (before, pool.selected_id.clone());
                    roster["providers"][&name] = serde_json::to_value(&pool).map_err(io::Error::other)?;
                    Ok(())
                })
            })
            .await??;
        let (before, after) = selection.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if before != after
            && let Some(hook) = &self.on_selection_change
        {
            hook();
        }
        Ok(normalize(provider, pool_of(&outcome, provider)))
    }

    /// Adds account `id` (and, with `include_default`, the provider's own
    /// credential as `Account 1`), selecting the first account if none is.
    /// The `default` row made takes the implicit reading only when the
    /// sign-in in force measured it.
    pub async fn register(&self, provider: &str, id: &str, label: &str, include_default: bool) -> Result<Pool, AccountError> {
        require_id(id)?;
        let (id, label) = (id.to_owned(), slice_utf16(js_trim(label), MAX_LABEL));
        let current = self.quota_credential(provider, "default").await;
        self.update(provider, move |pool| {
            let mut implicit = pool.implicit_usage.take().filter(|usage| measured_by(usage, current.as_deref()));
            if include_default && pool.account("default").is_none() {
                let mut row = Account::new("default");
                row.label = Some("Account 1".into());
                row.usage = implicit.take();
                pool.accounts.insert(0, row);
            }
            if pool.account(&id).is_none() {
                if pool.accounts.len() >= MAX_ACCOUNTS {
                    return Err(AccountError::Rejected("At most 20 accounts can be connected.".into()));
                }
                let mut row = Account::new(id);
                row.label = Some(if label.is_empty() { format!("Account {}", pool.accounts.len() + 1) } else { label });
                if row.id == "default" {
                    row.usage = implicit.take();
                }
                pool.accounts.push(row);
            }
            if pool.selected_id.is_none() {
                pool.selected_id = pool.accounts.first().map(|r| r.id.clone());
            }
            Ok(())
        })
        .await
    }

    /// `updateProviderAccounts`: rename, select, reorder, switching policy and
    /// credit use.
    pub async fn change(&self, provider: &str, change: AccountChange) -> Result<Pool, AccountError> {
        self.update(provider, move |pool| {
            if let Some((id, label)) = &change.rename {
                if js_trim(label).is_empty() || utf16_len(label) > MAX_LABEL {
                    return invalid("Invalid account name.");
                }
                let Some(row) = pool.accounts.iter_mut().find(|r| &r.id == id) else {
                    return not_connected();
                };
                row.label = Some(js_trim(label).to_owned());
            }
            if let Some((id, cap)) = &change.usage_cap {
                let Some(row) = pool.accounts.iter_mut().find(|r| &r.id == id) else {
                    return not_connected();
                };
                row.usage_cap = *cap;
            }
            if let Some(id) = &change.selected_id {
                require_id(id)?;
                if pool.account(id).is_none() {
                    return not_connected();
                }
                pool.selected_id = Some(id.clone());
            }
            if let Some(order) = &change.order {
                let ids: Vec<&String> = pool.accounts.iter().map(|r| &r.id).collect();
                let distinct: std::collections::HashSet<&String> = order.iter().collect();
                if order.len() != ids.len() || distinct.len() != ids.len() || order.iter().any(|id| !ids.contains(&id)) {
                    return invalid("Account order must contain every connected account exactly once.");
                }
                let mut rows = std::mem::take(&mut pool.accounts);
                pool.accounts = order.iter().filter_map(|id| rows.iter().position(|r| &r.id == id).map(|at| rows.swap_remove(at))).collect();
            }
            if let Some(auto) = change.auto {
                // On keeps a non-manual policy; on from manual is switch-at-limit.
                let current = pool.policy();
                pool.set_policy(match (auto, current) {
                    (false, _) => Policy::Manual,
                    (true, Policy::Manual) => Policy::Limit,
                    (true, other) => other,
                });
                pool.auto = Some(auto);
            }
            if let Some(policy) = change.policy {
                pool.set_policy(policy);
            }
            if let Some(credits) = change.use_credits {
                let enabled = !pool.uses_credits() && credits;
                pool.use_credits = Some(credits);
                if enabled {
                    for row in &mut pool.accounts {
                        let usage = row.usage.clone();
                        let kept = row.blocks().into_iter().filter(|block| !lifted_by_credits(&usage, block)).collect();
                        row.set_blocks(kept);
                    }
                }
            }
            Ok(())
        })
        .await
    }

    /// Selects `id` only while the selection is still `expected_selected`,
    /// checked under the write's own lock, so a newer manual switch wins. A
    /// given `expected_policy` must also still hold. Returns the pool when the
    /// selection moved.
    pub async fn select_if(
        &self,
        provider: &str,
        expected_selected: Option<&str>,
        id: &str,
        expected_policy: Option<Policy>,
    ) -> Result<Option<Pool>, AccountError> {
        require_id(id)?;
        let (expected, id) = (expected_selected.map(str::to_owned), id.to_owned());
        let moved = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = moved.clone();
        let pool = self
            .update(provider, move |pool| {
                if pool.selected_id != expected || pool.account(&id).is_none() {
                    return Ok(());
                }
                if expected_policy.is_some_and(|p| pool.policy() != p) {
                    return Ok(());
                }
                pool.selected_id = Some(id);
                flag.store(true, std::sync::atomic::Ordering::Release);
                Ok(())
            })
            .await?;
        Ok(moved.load(std::sync::atomic::Ordering::Acquire).then_some(pool))
    }

    pub async fn remove(&self, provider: &str, id: &str) -> Result<Pool, AccountError> {
        require_id(id)?;
        let id = id.to_owned();
        self.update(provider, move |pool| {
            if let Some(usage) = pool.usage_mut(&id) {
                *usage = None;
            }
            pool.accounts.retain(|r| r.id != id);
            if pool.selected_id.as_deref() == Some(&id) {
                pool.selected_id = pool.accounts.first().map(|r| r.id.clone());
            }
            Ok(())
        })
        .await
    }

    /// Records a usage reading. A fresh observation of available quota
    /// releases a prior refusal, but only on the meters the refusal drew on
    /// and only a MEASURED window.
    pub async fn record_usage(&self, provider: &str, id: &str, windows: Vec<QuotaWindowInput>) -> Result<(), AccountError> {
        self.record_usage_with_credits(provider, id, windows, None).await
    }

    /// Like [`Self::record_usage`], with tri-state `has_credits` (`Some(true)` proven usable,
    /// `Some(false)` proven unavailable/depleted, `None` unknown). When credit use is on, proven
    /// credits lift prior quota refusals even while the plan window stays full.
    pub async fn record_usage_with_credits(
        &self,
        provider: &str,
        id: &str,
        windows: Vec<QuotaWindowInput>,
        has_credits: Option<bool>,
    ) -> Result<(), AccountError> {
        if self.pool(provider).await?.usage_mut(id).is_none() {
            return Ok(());
        }
        let id = id.to_owned();
        let windows: Vec<Window> = windows.into_iter().take(12).map(stored_window).collect();
        let clock = self.clock.clone();
        self.update(provider, move |pool| {
            let usage = Usage { windows, checked_at: clock_ms(&*clock) };
            let credits_open = pool.uses_credits() && has_credits == Some(true);
            let Some(row) = pool.accounts.iter_mut().find(|r| r.id == id) else {
                if let Some(implicit) = pool.usage_mut(&id) {
                    *implicit = Some(usage);
                }
                return Ok(());
            };
            row.usage = Some(usage);
            row.has_credits = has_credits;
            let usage = row.usage.clone();
            let now = clock_ms(&*clock);
            let kept: Vec<Block> = row
                .blocks()
                .into_iter()
                .filter_map(|mut block| {
                    if credits_open && lifted_by_credits(&usage, &block) {
                        return None;
                    }
                    let measured: Vec<&Window> = policy::block_evidence_windows(&usage, &block).into_iter().filter(|w| w.used_pct.is_some()).collect();
                    // Some measured window and every one below 100%.
                    let room = !measured.is_empty() && measured.iter().all(|w| w.used_pct.is_some_and(|p| p < 100.0));
                    // Within the cycle a refusal ran out, the meter lags it and reads just under 100%. Use only grows inside a
                    // cycle, so there only a reading below the peak since the refusal (a refill) lifts it, or with no reading
                    // known before, one with nothing used. A window still reading the refused cycle holds it even when another
                    // gating window resets later. A block stored without a peak is an older build's: room lifts it.
                    if block.blocked_reset == Some(true)
                        && block.blocked_until > now
                        && let Some(peak) = block.peak().map(|peak| peak.used_pct)
                    {
                        let resets = || measured.iter().filter_map(|w| w.reset_at);
                        let later_cycle = !resets().any(|reset| resets_with(&block, reset)) && resets().any(|reset| reset > block.blocked_until);
                        if !later_cycle {
                            // Read without the refused cycle, the windows that still run tell instead.
                            let refused = refused_use(&usage, &block);
                            let running = || measured.iter().filter(|w| w.reset_at.is_none_or(|r| r == 0 || r > now)).filter_map(|w| w.used_pct);
                            let used = refused.or_else(|| running().reduce(f64::max));
                            let refilled = used.is_some_and(|used| peak.map_or(used <= 0.0, |peak| used < peak));
                            if room && refilled {
                                return None;
                            }
                            // Refilled while another gating window is full: from then on room alone lifts it.
                            let used_pct = if refilled { Some(100.0) } else { peak.into_iter().chain(refused).reduce(f64::max) };
                            block.blocked_peak = Some(PeakUse { until: block.blocked_until, used_pct });
                            return Some(block);
                        }
                    }
                    (!room).then_some(block)
                })
                .collect();
            row.set_blocks(kept);
            Ok(())
        })
        .await?;
        Ok(())
    }

    /// A reading of the sign-in `stamp` that succeeded and states no window (every cap withdrawn) retires the meters
    /// that same sign-in measured: only when every stored window carries that stamp. A row measured by another sign-in,
    /// or one whose windows are unstamped, is left alone, and so are the account's refusal blocks (their own evidence).
    /// Returns whether the usage was retired.
    pub async fn retire_usage(&self, provider: &str, id: &str, stamp: &str) -> Result<bool, AccountError> {
        let (id, stamp) = (id.to_owned(), stamp.to_owned());
        let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = retired.clone();
        let clock = self.clock.clone();
        self.update(provider, move |pool| {
            let Some(usage) = pool.usage_mut(&id) else {
                return Ok(());
            };
            let ours = usage.as_ref().is_some_and(|u| !u.windows.is_empty() && measured_by(u, Some(stamp.as_str())));
            if ours {
                *usage = Some(Usage { windows: Vec::new(), checked_at: clock_ms(&*clock) });
                if let Some(row) = pool.accounts.iter_mut().find(|r| r.id == id) {
                    row.has_credits = None;
                }
                flag.store(true, std::sync::atomic::Ordering::Release);
            }
            Ok(())
        })
        .await?;
        Ok(retired.load(std::sync::atomic::Ordering::Acquire))
    }

    /// Blocks `id` until `until` (Unix ms). A new refusal of the same model
    /// replaces that model's block; every other running block keeps its own
    /// deadline, so refusing one bucket never frees another.
    pub async fn block(&self, provider: &str, id: &str, until: i64, model: &str, options: BlockOptions) -> Result<Pool, AccountError> {
        let (id, scope) = (id.to_owned(), js_trim(model).to_owned());
        let clock = self.clock.clone();
        self.update(provider, move |pool| {
            let uses_credits = pool.uses_credits();
            let Some(row) = pool.accounts.iter_mut().find(|r| r.id == id) else {
                return Ok(());
            };
            let now = clock_ms(&*clock);
            let limit = js_trim(&options.limit).to_owned();
            let with_credits = options.quota && options.credit_measured && uses_credits && row.has_credits == Some(true);
            let mut block = Block {
                blocked_until: if options.reset { until } else { until.min(now + MAX_BLOCK_MS) },
                blocked_model: (!scope.is_empty()).then(|| scope.clone()),
                blocked_limit: (!limit.is_empty()).then_some(limit),
                blocked_source: options.server_scheduled.then(|| "retry-after".to_owned()),
                blocked_quota: options.quota.then_some(true),
                blocked_with_credits: with_credits.then_some(true),
                blocked_reset: options.reset.then_some(true),
                blocked_peak: None,
                blocked_scope: options.scope,
            };
            if options.reset {
                block.blocked_peak = Some(PeakUse { until: block.blocked_until, used_pct: refused_use(&row.usage, &block) });
            }
            let mut blocks: Vec<Block> =
                row.blocks().into_iter().filter(|b| b.blocked_until > now && b.blocked_model.as_deref().unwrap_or("") != scope).collect();
            blocks.push(block);
            row.set_blocks(blocks);
            Ok(())
        })
        .await
    }

    /// Connecting or hand-picking an account states that its quota is
    /// expected to be different now: its refusal window and meter are dropped.
    pub async fn clear_quota_state(&self, provider: &str, id: &str) -> Result<Pool, AccountError> {
        let id = id.to_owned();
        self.update(provider, move |pool| {
            if let Some(row) = pool.accounts.iter_mut().find(|r| r.id == id) {
                row.clear_blocks();
                row.has_credits = None;
            }
            if let Some(usage) = pool.usage_mut(&id) {
                *usage = None;
            }
            Ok(())
        })
        .await
    }

    /// The usage of the implicit `default` account of `pool`, a roster with no account stored. A reading measured
    /// under a sign-in other than the one in force is answered as a retired one: no windows.
    pub async fn implicit_usage(&self, provider: &str, pool: &Pool) -> Option<Usage> {
        let mut usage = pool.implicit_usage.clone().filter(|_| pool.accounts.is_empty())?;
        if !measured_by(&usage, self.quota_credential(provider, "default").await.as_deref()) {
            usage.windows.clear();
        }
        Some(usage)
    }

    /// The additional API key ids of custom provider `provider`, in use order.
    pub async fn custom_key_ids(&self, provider: &str) -> Result<Vec<String>, AccountError> {
        if !is_custom_key_provider(provider) {
            return invalid("Unknown custom provider.");
        }
        Ok(self.pool(provider).await?.accounts.into_iter().map(|r| r.id).filter(|id| id != "default").collect())
    }

    /// Sets the additional API keys to `ids`, in use order after the primary
    /// key (`default`). A kept key keeps its cooldown and a still-listed
    /// selection stays. Without an additional key the roster is removed, so a
    /// single-key provider stores nothing here.
    pub async fn set_custom_key_ids(&self, provider: &str, ids: Vec<String>) -> Result<Vec<String>, AccountError> {
        if !is_custom_key_provider(provider) {
            return invalid("Unknown custom provider.");
        }
        let distinct: std::collections::HashSet<&String> = ids.iter().collect();
        if ids.len() >= MAX_ACCOUNTS || distinct.len() != ids.len() {
            return invalid("At most 20 API keys can be used.");
        }
        for id in &ids {
            require_id(id)?;
            if id == "default" {
                return invalid("Invalid provider account id.");
            }
        }
        let (path, name) = (self.roster_path(), provider.to_owned());
        let keep = ids.clone();
        self.io
            .write_job(move |lane| {
                file::update_roster(lane, &path, |roster| {
                    if keep.is_empty() {
                        if let Some(providers) = roster["providers"].as_object_mut() {
                            providers.shift_remove(&name);
                        }
                        return Ok(());
                    }
                    let old = pool_of(roster, &name);
                    let accounts: Vec<Account> =
                        std::iter::once("default".to_owned()).chain(keep).map(|id| old.account(&id).cloned().unwrap_or_else(|| Account::new(id))).collect();
                    let selected = old.selected_id.filter(|s| accounts.iter().any(|r| &r.id == s)).unwrap_or_else(|| "default".into());
                    let pool = Pool { accounts, selected_id: Some(selected), use_credits: Some(true), ..Pool::default() };
                    roster["providers"][&name] = serde_json::to_value(pool).map_err(io::Error::other)?;
                    Ok(())
                })
            })
            .await??;
        self.custom_key_ids(provider).await
    }
}
