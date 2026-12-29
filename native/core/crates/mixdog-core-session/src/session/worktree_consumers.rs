//! The stored sessions a destructive folder action must consider, read from the same store the
//! session-search backfill reads ([`StoredSearchSessions`]: one listing, one header read; no
//! second scan).
//!
//! Every stored session is read, and read again only once its log changed since (`log_epoch`), so removals one after another
//! read them once and none misses what changed between them; one whose record cannot be read refuses the whole listing
//! ("Cannot inspect session <id>; no workspace was removed.") so an unreadable store never reads
//! as "no consumers"; one deleted while the others were read is none. A closed session (`closed === true`)
//! is not a consumer; a sub-agent its owner closed is listed as such: it keeps what it owns, but its
//! record uses no folder. `active` is whether the `status` of a stored session no live runtime speaks
//! for is in `ACTIVE_STAGES`, compared lower-cased.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use mixdog_core_api::CoreError;
use mixdog_core_base::support::FsFailure;
use mixdog_core_base::support::FsStep;
use mixdog_core_base::support::io_failure;
use mixdog_scm::error::ScmFailure;
use mixdog_store::schema::record::Header;

use super::worktree_host::LiveSession;
use super::worktree_state::plain;
use crate::session::search_backfill::StoredSearchSessions;

const ACTIVE_STAGES: [&str; 6] = ["connecting", "requesting", "streaming", "tool_running", "running", "cancelling"];

/// The stored-consumers listing over the thread store.
pub struct StoredConsumers {
    stored: Arc<StoredSearchSessions>,
    /// What was read of each session at which version of its log; `None` for one that is closed.
    read: Mutex<HashMap<String, (u64, Option<LiveSession>)>>,
}

impl StoredConsumers {
    pub fn new(stored: Arc<StoredSearchSessions>) -> Self {
        Self { stored, read: Mutex::default() }
    }

    pub async fn list(&self) -> Result<Vec<LiveSession>, ScmFailure> {
        let ids = self.stored.listed().await.map_err(|error| listing_failure(error, self.stored.sessions_dir()))?;
        let read = || self.read.lock().unwrap_or_else(PoisonError::into_inner);
        {
            let there: HashSet<&String> = ids.iter().collect();
            read().retain(|id, _| there.contains(id));
        }
        let mut consumers = Vec::new();
        for id in ids {
            let version = mixdog_store::log_epoch::settled(&id);
            let known = read().get(&id).filter(|(at, _)| Some(*at) == version).map(|(_, session)| session.clone());
            if let Some(session) = known {
                consumers.extend(session);
                continue;
            }
            let header = match self.stored.listed_header(&id).await {
                Ok(Some(header)) => header,
                Ok(None) => continue,
                Err(Some(error)) => return Err(listing_failure(error, self.stored.sessions_dir())),
                Err(None) => return Err(plain(format!("Cannot inspect session {id}; no workspace was removed."))),
            };
            let closed = header.get("closed").and_then(serde_json::Value::as_bool) == Some(true);
            let session = (!closed).then(|| consumer(id.clone(), &header));
            if let Some(version) = version.filter(|version| mixdog_store::log_epoch::settled(&id) == Some(*version)) {
                read().insert(id, (version, session.clone()));
            }
            consumers.extend(session);
        }
        Ok(consumers)
    }
}

/// readdir of the store folder failed: Node's own text (<CODE>: <description>, scandir '<dir>').
pub(super) fn listing_failure(error: std::io::Error, dir: &std::path::Path) -> ScmFailure {
    match io_failure("session", &FsFailure { error, step: FsStep::Scandir(dir.to_owned()) }) {
        CoreError::DomainError { message: Some(message), .. } => plain(message.to_string()),
        other => unreachable!("io_failure answers a domain error with a message: {other:?}"),
    }
}

/// Whether the session's record says its owner closed it.
pub fn owner_closed(header: &Header) -> bool {
    crate::session::agent_registry::rows::owner_closed(header)
}

fn consumer(id: String, header: &Header) -> LiveSession {
    let text = |key: &str| header.get(key).and_then(serde_json::Value::as_str);
    LiveSession {
        id,
        cwd: text("cwd").filter(|cwd| !cwd.is_empty()).map(str::to_owned),
        active: text("status").is_some_and(|status| ACTIVE_STAGES.contains(&status.to_lowercase().as_str())),
        closed: false,
        owner_closed: owner_closed(header),
        owner_session_id: text("ownerSessionId").map(str::to_owned),
        parent_session_id: text("parentSessionId").map(str::to_owned),
        owner: text("owner").map(str::to_owned),
    }
}
