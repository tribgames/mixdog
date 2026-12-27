//! The live-roster files a provider's model listing persists
//! (`<provider>-models.json` in the plugin data directory), read as Node's
//! `provider-catalog-cache.mjs` reads them: from the data directory on every
//! call (`readModelsFromCacheFile`), so a file another process writes is seen
//! by the next lookup. A set of rows handed in (`from_rows`) stands in for the
//! directory, as Node's `withRosters` does.

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::PoisonError;
use std::time::SystemTime;

use serde::Serialize;
use serde_json::Value;

use crate::service::admin_route::clean;
use crate::service::admin_route::nullish;
use crate::service::admin_route::number;
use crate::service::admin_route::truthy;

const MAX_ROSTER_CACHE_ENTRIES: usize = 64;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct CacheKey {
    path: PathBuf,
    account: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct FileStamp {
    modified: SystemTime,
    len: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
    #[cfg(unix)]
    mode: u32,
    #[cfg(windows)]
    created: u64,
    #[cfg(windows)]
    file_attributes: u32,
}

enum StatState {
    Found(FileStamp),
    Missing,
    Unreadable,
}

struct CachedRoster {
    stamp: FileStamp,
    rows: Arc<[Value]>,
    last_used: u64,
}

struct RosterFileCache {
    entries: HashMap<CacheKey, CachedRoster>,
    tick: u64,
    max_entries: usize,
    #[cfg(test)]
    hits: u64,
    #[cfg(test)]
    misses: u64,
}

impl RosterFileCache {
    fn new(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            tick: 0,
            max_entries,
            #[cfg(test)]
            hits: 0,
            #[cfg(test)]
            misses: 0,
        }
    }

    fn get(&mut self, key: &CacheKey, stamp: FileStamp) -> Option<Arc<[Value]>> {
        let entry = self.entries.get_mut(key)?;
        if entry.stamp != stamp {
            return None;
        }
        self.tick += 1;
        entry.last_used = self.tick;
        #[cfg(test)]
        {
            self.hits += 1;
        }
        Some(Arc::clone(&entry.rows))
    }

    fn insert(&mut self, key: CacheKey, stamp: FileStamp, rows: Arc<[Value]>) {
        if self.max_entries == 0 {
            return;
        }
        if !self.entries.contains_key(&key)
            && self.entries.len() >= self.max_entries
            && let Some(victim) = self.entries.iter().min_by_key(|(_, entry)| entry.last_used).map(|(k, _)| k.clone())
        {
            self.entries.remove(&victim);
        }
        self.tick += 1;
        self.entries.insert(key, CachedRoster { stamp, rows, last_used: self.tick });
    }

    fn remove(&mut self, key: &CacheKey) {
        self.entries.remove(key);
    }

    #[cfg(test)]
    fn note_miss(&mut self) {
        self.misses += 1;
    }
}

fn roster_cache() -> &'static Mutex<RosterFileCache> {
    static CACHE: OnceLock<Mutex<RosterFileCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(RosterFileCache::new(MAX_ROSTER_CACHE_ENTRIES)))
}

fn stat_file(path: &Path) -> StatState {
    match mixdog_fsio::metadata(&mixdog_fsio::Unlaned, path) {
        Ok(meta) => match meta.modified() {
            Ok(modified) => StatState::Found(FileStamp {
                modified,
                len: meta.len(),
                #[cfg(unix)]
                ino: std::os::unix::fs::MetadataExt::ino(&meta),
                #[cfg(unix)]
                dev: std::os::unix::fs::MetadataExt::dev(&meta),
                #[cfg(unix)]
                ctime: std::os::unix::fs::MetadataExt::ctime(&meta),
                #[cfg(unix)]
                ctime_nsec: std::os::unix::fs::MetadataExt::ctime_nsec(&meta),
                #[cfg(unix)]
                mode: std::os::unix::fs::MetadataExt::mode(&meta),
                #[cfg(windows)]
                created: std::os::windows::fs::MetadataExt::creation_time(&meta),
                #[cfg(windows)]
                file_attributes: std::os::windows::fs::MetadataExt::file_attributes(&meta),
            }),
            Err(_) => StatState::Unreadable,
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => StatState::Missing,
        Err(_) => StatState::Unreadable,
    }
}
/// `providerRosterFiles(provider)`: the roster files a provider reads.
pub fn roster_files(provider: &str) -> &'static [&'static str] {
    match provider {
        "openai-oauth" => &["openai-oauth-models.json"],
        "anthropic-oauth" | "anthropic" => &["anthropic-oauth-models.json"],
        "gemini" => &["gemini-models.json"],
        "grok-oauth" => &["grok-oauth-models.json"],
        "muse-code-oauth" => &["muse-code-oauth-models.json"],
        "mimo-oauth" => &["mimo-oauth-models.json"],
        "antigravity-oauth" => &["antigravity-oauth-models.json"],
        "acp-antigravity" => &["acp-antigravity-models.json"],
        "command-code-oauth" => &["command-code-oauth-models.json"],
        "opencode-go-oauth" => &["opencode-go-oauth-models.json"],
        _ => &[],
    }
}

/// `rosterProviders()`: the providers whose roster files differ, in the registry's order (`anthropic` shares
/// `anthropic-oauth`'s file and is not listed again).
pub const ROSTER_PROVIDERS: [&str; 10] = [
    "openai-oauth",
    "anthropic-oauth",
    "gemini",
    "grok-oauth",
    "muse-code-oauth",
    "mimo-oauth",
    "antigravity-oauth",
    "acp-antigravity",
    "command-code-oauth",
    "opencode-go-oauth",
];
/// The two windows a route's context share is sized against.
#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedWindows {
    pub context_window: f64,
    pub max_context_window: f64,
}

/// The roster files of a data directory.
#[derive(Default, Debug)]
pub struct Rosters {
    dir: Option<PathBuf>,
    /// The identity each account-specific roster is read under; its file is the one that names it.
    accounts: super::oauth_cache::RosterAccounts,
    /// While set, reads are served from this file name -> rows map instead of the directory.
    preset: Option<HashMap<String, Arc<[Value]>>>,
}

/// Extract model rows from a parsed roster JSON document: `models` when it is an array, else the
/// document itself when it is one, else no rows.
fn extract_rows(raw: Value) -> Vec<Value> {
    match raw {
        Value::Array(rows) => rows,
        Value::Object(mut map) => match map.shift_remove("models") {
            Some(Value::Array(rows)) => rows,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// `rowId`: `String(row?.id || row?.name || row?.slug || '').trim()`.
fn row_id(row: &Value) -> String {
    for key in ["id", "name", "slug"] {
        if truthy(row.get(key)) {
            return clean(row.get(key));
        }
    }
    String::new()
}

/// Whether `row`, read for `model`, is the provider's statement of that model's efforts: its own id is the model, not a
/// date-less alias of it, and the listing that saved it stated them (`effortsStated`).
pub(crate) fn states_efforts_of(row: &Value, model: &str) -> bool {
    row.get("effortsStated") == Some(&Value::Bool(true)) && row_id(row) == mixdog_js::js_trim(model)
}

fn all_digits(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit())
}

/// `modelAliases`: the id, and the id without a trailing `-YYYY-MM-DD` or `-YYYYMMDD`.
fn model_aliases(model: &str) -> Vec<String> {
    let text = mixdog_js::js_trim(model);
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = vec![text.to_owned()];
    let bytes = text.as_bytes();
    let dashed = bytes.len() >= 11 && text.is_char_boundary(text.len() - 11) && {
        let tail = &text[text.len() - 11..];
        tail.starts_with('-') && all_digits(&tail[1..5]) && &tail[5..6] == "-" && all_digits(&tail[6..8]) && &tail[8..9] == "-" && all_digits(&tail[9..11])
    };
    if dashed {
        out.push(text[..text.len() - 11].to_owned());
    }
    let compact = bytes.len() >= 9 && text.is_char_boundary(text.len() - 9) && {
        let tail = &text[text.len() - 9..];
        tail.starts_with('-') && all_digits(&tail[1..])
    };
    if compact {
        out.push(text[..text.len() - 9].to_owned());
    }
    out.dedup();
    out.retain(|alias| !alias.is_empty());
    out
}

impl Rosters {
    /// The roster files in `dir`, each read when a lookup asks for it.
    pub fn in_dir(dir: PathBuf) -> Self {
        Self { dir: Some(dir), accounts: Default::default(), preset: None }
    }

    /// The same directory read against the account table the listings keep (`OauthModelCache::with_accounts`).
    pub fn with_accounts(mut self, accounts: super::oauth_cache::RosterAccounts) -> Self {
        self.accounts = accounts;
        self
    }

    /// Fixed rows in place of the directory (`withRosters`).
    pub fn from_rows(files: impl IntoIterator<Item = (String, Vec<Value>)>) -> Self {
        Self { dir: None, accounts: Default::default(), preset: Some(files.into_iter().map(|(k, v)| (k, Arc::from(v))).collect()) }
    }

    fn read_cached_rows(path: PathBuf, oauth: Option<(super::oauth_cache::Roster, String)>) -> Arc<[Value]> {
        let key = CacheKey { path: path.clone(), account: oauth.as_ref().map(|(_, account)| account.clone()) };
        let before_stamp = match stat_file(&path) {
            StatState::Found(stamp) => {
                if let Some(rows) = roster_cache().lock().unwrap_or_else(PoisonError::into_inner).get(&key, stamp) {
                    return rows;
                }
                Some(stamp)
            }
            StatState::Missing => {
                roster_cache().lock().unwrap_or_else(PoisonError::into_inner).remove(&key);
                return Arc::from([]);
            }
            StatState::Unreadable => None,
        };
        #[cfg(test)]
        roster_cache().lock().unwrap_or_else(PoisonError::into_inner).note_miss();
        let bytes = match mixdog_statefile::read_content(&path) {
            Ok(Some(bytes)) => bytes,
            Ok(None) | Err(_) => {
                roster_cache().lock().unwrap_or_else(PoisonError::into_inner).remove(&key);
                return Arc::from([]);
            }
        };
        let Ok(record) = serde_json::from_slice::<Value>(&bytes) else {
            if let Some((roster, _)) = oauth {
                let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                tracing::warn!("[{}] {file_name} is damaged (not JSON)", roster.provider_name());
            }
            return Arc::from([]);
        };
        let rows: Arc<[Value]> = if let Some((_, account)) = oauth {
            if !super::oauth_cache::record_is_fetched_for(&record, &account) { Arc::from([]) } else { Arc::from(extract_rows(record)) }
        } else {
            Arc::from(extract_rows(record))
        };
        if let Some(stamp) = before_stamp
            && matches!(stat_file(&path), StatState::Found(after) if after == stamp)
        {
            roster_cache().lock().unwrap_or_else(PoisonError::into_inner).insert(key, stamp, Arc::clone(&rows));
        }
        rows
    }

    /// `readModelsFromCacheFile`: the file's rows; an absent, unreadable or damaged file is no rows.
    fn rows(&self, file: &str) -> Arc<[Value]> {
        if let Some(preset) = &self.preset {
            return preset.get(file).cloned().unwrap_or_else(|| Arc::from([]));
        }
        let Some(dir) = &self.dir else { return Arc::from([]) };
        if let Some(roster) = super::oauth_cache::Roster::of_file(file) {
            let Some(key) = self.accounts.get(roster) else { return Arc::from([]) };
            let keyed = roster.keyed_file(&key);
            return Self::read_cached_rows(dir.join(keyed), Some((roster, key)));
        }
        Self::read_cached_rows(dir.join(file), None)
    }
    /// `effort-rejections.json` of the data directory as its entries (what an endpoint refused per route); none
    /// without a directory. Read at each call, like the roster files.
    pub fn effort_rejections(&self) -> HashMap<String, crate::effort::RejectionEntry> {
        let bytes = self.dir.as_ref().and_then(|dir| mixdog_statefile::read_content(&dir.join("effort-rejections.json")).ok().flatten());
        crate::effort::parse_rejections(bytes.as_deref())
    }

    fn find_row<R>(&self, provider: &str, model: &str, f: impl FnOnce(&Value) -> R) -> Option<R> {
        let files = roster_files(provider);
        if files.is_empty() || model.is_empty() {
            return None;
        }
        let aliases = model_aliases(model);
        for file in files {
            let rows = self.rows(file);
            if let Some(row) = rows.iter().find(|row| {
                let id = row_id(row);
                !id.is_empty() && aliases.contains(&id)
            }) {
                return Some(f(row));
            }
        }
        None
    }

    /// `getProviderCachedModelSync`: the first row of the provider's files
    /// whose id is the model or one of its date-less aliases.
    pub fn row(&self, provider: &str, model: &str) -> Option<Value> {
        self.find_row(provider, model, Clone::clone)
    }

    /// [`Self::row`] that takes the row whose id is the model ahead of a
    /// date-less alias's, wherever it sits.
    pub fn exact_row(&self, provider: &str, model: &str) -> Option<Value> {
        let files = roster_files(provider);
        if files.is_empty() || model.is_empty() {
            return None;
        }
        let batches: Vec<Arc<[Value]>> = files.iter().map(|file| self.rows(file)).collect();
        model_aliases(model).iter().find_map(|alias| batches.iter().flat_map(|rows| rows.iter()).find(|row| row_id(row) == *alias).cloned())
    }

    /// `providerCachedModelsSync`: the provider's rows, each id once, the id
    /// normalized (`{...row, id}`).
    pub fn cached_models(&self, provider: &str) -> Vec<Value> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for file in roster_files(provider) {
            for row in self.rows(file).iter() {
                let id = row_id(row);
                if id.is_empty() || !seen.insert(id.clone()) {
                    continue;
                }
                let mut object = row.as_object().cloned().unwrap_or_default();
                object.insert("id".into(), Value::String(id));
                out.push(Value::Object(object));
            }
        }
        out
    }

    /// `cachedRouteWindows`: the row's two windows when it states either.
    pub fn windows(&self, provider: &str, model: &str) -> Option<CachedWindows> {
        self.find_row(provider, model, |row| {
            let window = |value: f64| if value.is_nan() { 0.0 } else { value };
            let context_window = window(number(nullish(nullish(row.get("contextWindow"), row.get("context_window")), row.get("max_input_tokens"))));
            let max_context_window = window(number(nullish(row.get("maxContextWindow"), row.get("max_context_window"))));
            (context_window > 0.0 || max_context_window > 0.0).then_some(CachedWindows { context_window, max_context_window })
        })
        .flatten()
    }
}
