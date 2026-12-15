//! The hub: the set of MCP servers of one daemon. Each server connects, fails and answers
//! calls independently — the hub holds no lock on the call path (an `ArcSwap` snapshot), so a
//! slow or hung server never delays another server's connection or calls.
//!
//! The servers are kept per scope: a session's scope holds the servers connected for it, and a
//! caller that names no scope is the default one.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use arc_swap::ArcSwap;
use arc_swap::ArcSwapOption;
use mixdog_core_api::domain::tool::Tool;
use mixdog_js::js_trim;
use mixdog_rt::CancellationToken;
use mixdog_rt::TaskClass;
use serde_json::Value;

use crate::config::McpServerConfig;
use crate::config::TransportConfig;
use crate::connector_accounts::AccountError;
use crate::connector_accounts::ChooseCall;
use crate::connector_accounts::Chosen;
use crate::connector_accounts::ConnectorAccounts;
use crate::connector_accounts::split_mcp_tool_name;
use crate::oauth::AccountMode;
use crate::oauth::McpLoginFlow;
use crate::oauth::McpOAuth;
use crate::oauth::OAuthEnv;
use crate::result::OutputPolicy;
use crate::result::Spiller;
use crate::scopes::ExtensionScopes;
use crate::server::McpIo;
use crate::server::McpServer;
use crate::server::ServerState;
use crate::server::ToolCatalog;
use crate::server::ToolEntry;
use crate::sign_in_notice::NoticingAuthorizer;
use crate::sign_in_notice::SignInNotices;
use crate::tools::McpTool;
use crate::transport::Authorizer;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ServerStatus {
    pub name: String,
    pub state: String,
    pub tool_count: usize,
}

/// `DEFAULT_MCP_SCOPE_ID` (`mcp/client.mjs:72`): the scope of a caller that names none.
pub const DEFAULT_SCOPE: &str = "global";

/// `normalizeMcpScopeId` (`mcp/client.mjs:105-109`): a scope id trimmed; none or empty is the
/// default scope.
pub fn normalize_scope(scope: Option<&str>) -> String {
    match scope.map(js_trim) {
        Some(scope) if !scope.is_empty() => scope.to_owned(),
        _ => DEFAULT_SCOPE.to_owned(),
    }
}

/// The scope was released: nothing connects under it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the MCP scope was released")]
pub struct ScopeReleased;

/// A scope's lifecycle: the generation of its latest full connect and whether it was released.
#[derive(Default)]
struct ScopeLife {
    generation: u64,
    released: bool,
}

/// Closes servers a scope gave up ([`McpHub::retire_scope`]).
pub async fn close_retired(servers: Vec<Arc<McpServer>>) {
    futures::future::join_all(servers.iter().map(|server| server.close_because("its scope was released"))).await;
}

/// The servers of every scope, each scope's in insertion order (Node's `servers` registry,
/// keyed `scope\0name`, `mcpServerRegistryKey`).
type Registry = HashMap<String, Vec<Arc<McpServer>>>;
/// A server's name inside a scope.
type ScopedName = (String, String);

#[derive(Default)]
pub(crate) struct ApplyWork {
    pub(crate) closing: Vec<tokio::task::JoinHandle<()>>,
    pub(crate) starting: Vec<CancellationToken>,
    pub(crate) previous: Vec<Arc<McpServer>>,
}

/// `sharedStdioKey` (mcp/client.mjs:123-132): a stdio server's connection is shared by the scopes that connect the same
/// server with the same configuration, unless the roots it advertises follow its scope; a remote one stays its scope's.
pub(crate) fn shares_process(config: &McpServerConfig) -> bool {
    matches!(config.transport, TransportConfig::Stdio { .. }) && !config.roots_follow_scope
}

/// `_closeServer`'s release (mcp/client.mjs:1367-1374): of the servers `scope` gave up, those no scope of `registry`
/// holds any more, which close; a shared connection among them is no longer handed on. One another scope still holds
/// stays open, and `scope`'s calls waiting for its admission are refused (`closeCallAdmission(scopeId, name)`).
fn unheld(shared: &mut Vec<Arc<McpServer>>, registry: &Registry, scope: &str, given_up: Vec<Arc<McpServer>>) -> Vec<Arc<McpServer>> {
    let (kept, closing): (Vec<Arc<McpServer>>, Vec<Arc<McpServer>>) =
        given_up.into_iter().partition(|server| registry.values().flatten().any(|held| Arc::ptr_eq(held, server)));
    for server in &kept {
        server.release_gate(scope);
    }
    shared.retain(|entry| !closing.iter().any(|server| Arc::ptr_eq(server, entry)));
    closing
}

// Check the server registry's Send + Sync bounds once, not in every future holding the hub.
pub struct McpHub(Box<dyn std::borrow::Borrow<HubState> + Send + Sync>);

impl std::ops::Deref for McpHub {
    type Target = HubState;

    fn deref(&self) -> &HubState {
        std::borrow::Borrow::borrow(&*self.0)
    }
}

#[doc(hidden)]
pub struct HubState {
    /// Each scope's servers in insertion order, as Node's server registry lists them: a server
    /// kept across `apply` holds its place; a new or changed one goes after, in configuration
    /// order. A scope with no server has no entry.
    servers: ArcSwap<Registry>,
    io: McpIo,
    spiller: Spiller,
    policy: OutputPolicy,
    /// Where sign-ins are stored; none: servers needing a sign-in fail with that fact.
    oauth_env: ArcSwapOption<OAuthEnv>,
    /// The sign-in of each server that has one, kept while its server is kept.
    oauth: Mutex<HashMap<ScopedName, Arc<McpOAuth>>>,
    /// Where a server's sign-in problem is shown; none: it is not shown.
    sign_in_notices: Mutex<Option<Arc<dyn SignInNotices>>>,
    /// The Gmail app-password server every server of the hub may be answered by; none: not in this process.
    gmail: Mutex<Option<Arc<crate::gmail_app_password::GmailMcp>>>,
    /// The accounts of each connector server (by scope and server name), set by the connector
    /// server that answers for them; dropped with the server.
    accounts: ArcSwap<HashMap<ScopedName, Arc<ConnectorAccounts>>>,
    account_runtime: std::sync::OnceLock<crate::connector_transport::AccountRuntime>,
    /// Generation and release of the scopes that have had either (a scope with neither has no entry).
    lives: Mutex<HashMap<String, ScopeLife>>,
    /// Held by an apply from its generation check until the registry holds its outcome, and by a release: neither falls
    /// inside the other. Taken before `lives`, which is held only for the check, so a scope starting does not wait for
    /// another scope's apply.
    applying: Mutex<()>,
    /// The id of the process's one runtime scope (`rt.mcpScopeId` of the runtime the daemon's own
    /// callers act as, `boot/begin.mjs:24`): minted once with the hub, never claimed or minted again.
    runtime_scope: String,
    /// The folder each scope works in now (`_scopeRoots`, mcp/client.mjs:79), which its scope-following servers
    /// advertise as their root; a scope with none has no entry.
    scope_roots: Mutex<HashMap<String, String>>,
    /// `_sharedStdio` (mcp/client.mjs:80-87): the one connection of each stdio server configuration ([`shares_process`]),
    /// which every scope connecting that server with that configuration holds; it closes when no scope holds it.
    shared: Mutex<Vec<Arc<McpServer>>>,
    /// Cached `McpTool` wrappers per `(server_ptr, scope)` keyed to the server's current `Arc<ToolCatalog>`,
    /// avoiding repeated deep clones of `ToolEntry::input_schema` across catalog reads and tool lookups.
    tools_cache: Mutex<HashMap<(usize, String), CachedServerTools>>,
}

struct CachedServerTools {
    catalog: Arc<ToolCatalog>,
    tools: Vec<Arc<dyn Tool>>,
}

/// The server a prefixed tool name refers to, and its catalog entry when it lists the tool. A
/// known server without the tool still resolves (no entry) so the call reaches the server.
pub struct ToolTarget {
    pub server: Arc<McpServer>,
    pub entry: Option<Arc<ToolEntry>>,
}

impl McpHub {
    /// `artifact_dir` receives the full text of over-cap results (a directory of the data dir).
    pub fn new(io: McpIo, artifact_dir: PathBuf, policy: OutputPolicy) -> Arc<Self> {
        Arc::new(Self(Box::new(HubState {
            servers: ArcSwap::from_pointee(Registry::new()),
            io,
            spiller: Spiller::new(artifact_dir, io.durability),
            policy,
            oauth_env: ArcSwapOption::empty(),
            oauth: Mutex::new(HashMap::new()),
            sign_in_notices: Mutex::new(None),
            gmail: Mutex::new(None),
            accounts: ArcSwap::from_pointee(HashMap::new()),
            account_runtime: std::sync::OnceLock::new(),
            lives: Mutex::new(HashMap::new()),
            applying: Mutex::new(()),
            runtime_scope: uuid::Uuid::new_v4().to_string(),
            scope_roots: Mutex::new(HashMap::new()),
            shared: Mutex::new(Vec::new()),
            tools_cache: Mutex::new(HashMap::new()),
        })))
    }

    /// The id of the runtime scope. Reads with no session behind them (hooks without a session id,
    /// daemon-internal callers, the pre-session preview) are made in it.
    pub fn runtime_scope(&self) -> &str {
        &self.runtime_scope
    }

    /// The scope the argument-less methods (`server`, `tools`, `apply`, ..) read: `global`, which no
    /// runtime connects to. A runtime's own scope is always named (`*_in`).
    fn default_scope(&self) -> String {
        DEFAULT_SCOPE.to_owned()
    }

    /// Sets the accounts of connector server `server` of the default scope.
    pub fn set_connector_accounts(&self, server: &str, accounts: Arc<ConnectorAccounts>) {
        self.set_connector_accounts_in(&self.default_scope(), server, accounts);
    }

    pub fn set_account_runtime(&self, runtime: crate::connector_transport::AccountRuntime) {
        let _ = self.account_runtime.set(runtime);
    }

    /// Sets the accounts of connector server `server` of `scope`; `resolve_tool_account_in`
    /// chooses among them.
    pub fn set_connector_accounts_in(&self, scope: &str, server: &str, accounts: Arc<ConnectorAccounts>) {
        let key = (normalize_scope(Some(scope)), server.to_owned());
        self.accounts.rcu(|all| {
            let mut next = HashMap::clone(all);
            next.insert(key.clone(), Arc::clone(&accounts));
            next
        });
    }

    /// The servers of `scope` in insertion order (Node's `scopedServerEntries`).
    fn in_scope(&self, scope: &str) -> Vec<Arc<McpServer>> {
        self.servers.load().get(&normalize_scope(Some(scope))).cloned().unwrap_or_default()
    }

    /// Whether `scope` holds a server (connected or not).
    pub fn has_scope(&self, scope: &str) -> bool {
        self.servers.load().contains_key(&normalize_scope(Some(scope)))
    }

    /// The server and catalog entry a prefixed tool name (`mcp__<server>__<tool>`) refers to
    /// in the default scope.
    pub fn tool_target(&self, name: &str) -> Option<ToolTarget> {
        self.tool_target_in(&self.default_scope(), name)
    }

    /// The server and catalog entry a prefixed tool name (`mcp__<server>__<tool>`) refers to
    /// among the servers of `scope`. The name's server part finds it directly; a name shortened
    /// to fit provider limits is found by scanning the servers.
    pub fn tool_target_in(&self, scope: &str, name: &str) -> Option<ToolTarget> {
        let (server_name, _) = split_mcp_tool_name(name)?;
        let direct = self.server_in(scope, &server_name);
        let direct_entry = direct.as_ref().and_then(|s| s.catalog()?.entries.iter().find(|e| e.qualified == name).cloned());
        if let (Some(server), Some(entry)) = (&direct, direct_entry) {
            return Some(ToolTarget { server: Arc::clone(server), entry: Some(entry) });
        }
        if let Some((server, entry)) = self.resolve_in(scope, name) {
            return Some(ToolTarget { server, entry: Some(entry) });
        }
        direct.map(|server| ToolTarget { server, entry: None })
    }

    /// The account (`{ name, label }`: its unique name, which binds a call to it, and what it
    /// is shown as) a call of the prefixed tool `name` with `args` would use on its connector
    /// server, made in `conversation`: the one `args.account` names, else the one used last.
    /// `None` when the tool's server holds no accounts. The refusal (usable accounts listed)
    /// when that account cannot be used.
    pub async fn resolve_tool_account(&self, name: &str, args: &Value, conversation: &str) -> Result<Option<Chosen>, AccountError> {
        self.resolve_tool_account_in(&self.default_scope(), name, args, conversation).await
    }

    /// [`resolve_tool_account`](Self::resolve_tool_account) among the servers of `scope`.
    pub async fn resolve_tool_account_in(&self, scope: &str, name: &str, args: &Value, conversation: &str) -> Result<Option<Chosen>, AccountError> {
        let Some(target) = self.tool_target_in(scope, name) else { return Ok(None) };
        // A resources or prompts request is made under no account (`target.definition?.mcpOperation`).
        if target.entry.as_ref().is_some_and(|entry| entry.feature.is_some()) {
            return Ok(None);
        }
        let held = (normalize_scope(Some(scope)), target.server.name().to_owned());
        let Some(accounts) = target.server.connector_accounts().or_else(|| self.accounts.load().get(&held).cloned()) else { return Ok(None) };
        let leaf = match &target.entry {
            Some(entry) => entry.tool.clone(),
            None => split_mcp_tool_name(name).map(|(_, tool)| tool).unwrap_or_default(),
        };
        let wanted = args.get("account").and_then(Value::as_str);
        accounts.choose(&ChooseCall { tool: &leaf, wanted, conversation: js_trim(conversation) }).await.map(Some)
    }

    /// Sets where sign-ins are stored; applies to servers `apply` creates afterwards.
    pub fn set_oauth_env(&self, env: OAuthEnv) {
        self.oauth_env.store(Some(Arc::new(env)));
    }

    /// The server a Gmail app-password connector's reserved address is answered by; servers built from here on get it.
    pub fn set_gmail_server(&self, gmail: Arc<crate::gmail_app_password::GmailMcp>) {
        *self.gmail.lock().unwrap_or_else(|e| e.into_inner()) = Some(gmail);
    }

    /// Sets where the sign-in problems of the servers are shown; applies to servers `apply` creates afterwards.
    pub fn set_sign_in_notices(&self, notices: Arc<dyn SignInNotices>) {
        *self.sign_in_notices.lock().unwrap_or_else(|e| e.into_inner()) = Some(notices);
    }

    /// The sign-in of server `name` of the default scope, if it has one.
    pub fn oauth(&self, name: &str) -> Option<Arc<McpOAuth>> {
        self.oauth_in(&self.default_scope(), name)
    }

    /// The sign-in of server `name` of `scope`, if it has one.
    pub fn oauth_in(&self, scope: &str, name: &str) -> Option<Arc<McpOAuth>> {
        let held = (normalize_scope(Some(scope)), name.to_owned());
        self.oauth.lock().unwrap_or_else(|e| e.into_inner()).get(&held).cloned()
    }

    /// The explicit sign-in flow of server `name`.
    pub fn login_flow(&self, name: &str, mode: AccountMode) -> Option<McpLoginFlow> {
        Some(self.oauth(name)?.login_flow(name, mode))
    }

    /// Reconnects server `name` (after a sign-in), now and in the caller's task.
    pub async fn reconnect(&self, name: &str) -> Result<(), crate::server::ConnectError> {
        match self.server(name) {
            Some(server) => server.reconnect().await,
            None => Ok(()),
        }
    }

    /// `scope`'s servers that follow their scope advertise `root` from now on, and the connected
    /// ones are told when it changed. No reconnect.
    pub fn set_scope_root(&self, scope: &str, root: &str) {
        let scope = normalize_scope(Some(scope));
        let root = mixdog_js::js_trim(root);
        let roots = {
            // Decided and written under the hold `retire_scope` takes, so a release cannot fall between the two.
            let lives = self.lives.lock().unwrap_or_else(|e| e.into_inner());
            if lives.get(&scope).is_some_and(|life| life.released) {
                return;
            }
            let mut roots = self.scope_roots.lock().unwrap_or_else(|e| e.into_inner());
            if roots.get(&scope).map_or("", String::as_str) == root {
                return;
            }
            if root.is_empty() {
                roots.remove(&scope);
            } else {
                roots.insert(scope.clone(), root.to_owned());
            }
            roots
        };
        // Spread under the hold an apply's new servers take their root under once visible: none is left on the previous root.
        for server in self.in_scope(&scope) {
            server.set_scope_root(root);
        }
        drop(roots);
    }

    /// Makes the running set equal to `configs`: unchanged servers keep their connection, new
    /// or changed ones start connecting in the background, removed or disabled ones close.
    /// Never waits for a connection.
    pub fn apply(self: &Arc<Self>, configs: Vec<McpServerConfig>) {
        self.apply_in(&self.default_scope(), configs);
    }

    /// [`apply`](Self::apply) for the servers of `scope` (`connectMcpServers(config, { scopeId })`):
    /// the other scopes' servers are untouched.
    pub fn apply_in(self: &Arc<Self>, scope: &str, configs: Vec<McpServerConfig>) {
        drop(self.apply_retrying(scope, configs, &|_| true, &[]));
    }

    fn make_server(&self, config: &McpServerConfig, env: Option<&OAuthEnv>, oauths: &mut HashMap<String, Arc<McpOAuth>>) -> Arc<McpServer> {
        let oauth = match (&config.oauth, env) {
            (Some(binding), Some(env)) => match McpOAuth::new(binding.clone(), env) {
                Ok(oauth) => Some(oauth),
                Err(error) => {
                    tracing::warn!(server = config.name, %error, "mcp sign-in unavailable");
                    None
                }
            },
            _ => None,
        };
        let notices = self.sign_in_notices.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let authorizer = oauth.clone().map(|o| match &notices {
            Some(notices) => Arc::new(NoticingAuthorizer::new(o, &config.name, notices.clone())) as Arc<dyn Authorizer>,
            None => o as Arc<dyn Authorizer>,
        });
        if let Some(oauth) = oauth {
            oauths.insert(config.name.clone(), oauth);
        }
        let server = McpServer::new(config.clone(), self.io, self.spiller.clone(), self.policy, authorizer);
        if let Some(gmail) = self.gmail.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            server.set_gmail(gmail);
        }
        if !config.accounts.is_empty()
            && let Some(runtime) = self.account_runtime.get()
        {
            let children = config.accounts.iter().map(|account| self.make_server(&account.server, env, oauths)).collect();
            server.set_accounts(crate::connector_transport::AccountGroup::new(config, children, runtime));
        }
        server
    }

    /// [`apply_in`](Self::apply_in) that connects again only the failed servers `retry` names; the
    /// other failed ones stay as they are (a one-server toggle touches only its own server).
    fn apply_retrying(self: &Arc<Self>, scope: &str, configs: Vec<McpServerConfig>, retry: &dyn Fn(&str) -> bool, previous: &[Arc<McpServer>]) -> ApplyWork {
        let scope = normalize_scope(Some(scope));
        let mut kept: Vec<String> = Vec::new();
        // The servers the scope takes on, in configuration order, and those of them it connects (the others it adopted),
        // each with whether it is a dead shared connection connected again in place.
        let mut added = Vec::new();
        let mut started: Vec<(Arc<McpServer>, bool)> = Vec::new();
        let mut made: Vec<Arc<McpServer>> = Vec::new();
        let env = self.oauth_env.load_full();
        let mut previous_oauth = self.oauth.lock().unwrap_or_else(|e| e.into_inner());
        // Held until the registry holds the outcome: no other scope adopts a connection this one gives up meanwhile, nor
        // gives up one this one adopts.
        let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.in_scope(&scope);
        let mut next_oauth: HashMap<String, Arc<McpOAuth>> = HashMap::new();
        for config in configs.into_iter().filter(|c| c.enabled) {
            match current.iter().find(|s| s.name() == config.name) {
                Some(existing) if *existing.config() == config && !(matches!(&*existing.state(), ServerState::Failed { .. }) && retry(&config.name)) => {
                    kept.push(config.name.clone());
                    if let Some(kept) = previous_oauth.get(&(scope.clone(), config.name.clone())) {
                        next_oauth.insert(config.name.clone(), Arc::clone(kept));
                    }
                    for account in &config.accounts {
                        if let Some(kept) = previous_oauth.get(&(scope.clone(), account.server.name.clone())) {
                            next_oauth.insert(account.server.name.clone(), Arc::clone(kept));
                        }
                    }
                    for child in existing.account_servers() {
                        if matches!(&*child.state(), ServerState::Failed { .. }) && retry(&config.name) {
                            let dead = child.is_dead();
                            started.push((child, dead));
                        }
                    }
                }
                _ => {
                    // `Some(dead)`: it can be adopted, and whether its connection ended by itself (one state read).
                    let adoptable = |s: &Arc<McpServer>| match &*s.state() {
                        ServerState::Closed => None,
                        ServerState::Failed { .. } => s.is_dead().then_some(true),
                        _ => Some(false),
                    };
                    let found = shared.iter().filter(|s| *s.config() == config).find_map(|s| adoptable(s).map(|dead| (Arc::clone(s), dead)));
                    if let Some((live, dead)) = found {
                        if dead {
                            started.push((Arc::clone(&live), true));
                        }
                        added.push(live);
                        continue;
                    }
                    let server = self.make_server(&config, env.as_deref(), &mut next_oauth);
                    if let Some(old) = current.iter().chain(previous).find(|old| old.name() == server.name()) {
                        let mut predecessors = old.predecessors.get().cloned().unwrap_or_default();
                        predecessors.retain(|stopped| !stopped.is_cancelled());
                        // The old instance may still belong to another scope. Only its final holder
                        // can retire it; a replacement cannot take its resources in the meantime.
                        predecessors.push(old.stopped());
                        let _ = server.predecessors.set(predecessors);
                    }
                    made.push(Arc::clone(&server));
                    if shares_process(&config) {
                        // A failed connection of the same configuration is handed on no more (`retireSharedConnection`):
                        // the scopes holding it keep it until they let it go.
                        shared.retain(|s| *s.config() != config);
                        shared.push(Arc::clone(&server));
                    }
                    added.push(Arc::clone(&server));
                    started.extend(server.account_servers().into_iter().map(|child| (child, false)));
                    started.push((server, false));
                }
            }
        }
        previous_oauth.retain(|held, _| held.0 != scope);
        previous_oauth.extend(next_oauth.into_iter().map(|(name, oauth)| ((scope.clone(), name), oauth)));
        drop(previous_oauth);
        let mut next: Vec<Arc<McpServer>> = current.iter().filter(|s| kept.iter().any(|n| n == s.name())).cloned().collect();
        next.extend(added);
        let retired: Vec<Arc<McpServer>> = current.iter().filter(|old| !next.iter().any(|kept| Arc::ptr_eq(kept, old))).cloned().collect();
        self.accounts.rcu(|all| {
            let mut live = HashMap::clone(all);
            live.retain(|held, _| held.0 != scope || next.iter().any(|s| s.name() == held.1));
            live
        });
        self.servers.rcu(|all| {
            let mut registry = Registry::clone(all);
            if next.is_empty() {
                registry.remove(&scope);
            } else {
                registry.insert(scope.clone(), next.clone());
            }
            registry
        });
        // The new servers take the scope's root once they are visible, under the hold a root change writes and spreads under:
        // a change made meanwhile reaches them one way or the other.
        {
            let roots = self.scope_roots.lock().unwrap_or_else(|e| e.into_inner());
            let root = roots.get(&scope).map_or("", String::as_str);
            for server in &made {
                server.set_scope_root(root);
            }
        }
        if !retired.is_empty() {
            let retired_ptrs: HashSet<usize> = retired.iter().map(|server| Arc::as_ptr(server) as usize).collect();
            self.tools_cache.lock().unwrap_or_else(|e| e.into_inner()).retain(|(ptr, cached_scope), _| !(cached_scope == &scope && retired_ptrs.contains(ptr)));
        }
        let closing = unheld(&mut shared, &self.servers.load(), &scope, retired);
        let closing = closing
            .into_iter()
            .map(|server| {
                let replacement = next.iter().any(|kept| kept.name() == server.name());
                let why =
                    if replacement { "replaced by a new server (config changed or failed server retried)" } else { "removed from the scope's configuration" };
                mixdog_rt::spawn("mcp.hub.close", TaskClass::Work, async move { server.close_because(why).await })
            })
            .collect();
        Self::start_connects(started);
        // An adopted (or retained) instance can already have a startup scheduled by another apply.
        // Only that explicit completion is waitable; a dead connection alone promises no retry.
        let starting = Self::pending_starts_of(&next);
        drop(shared);
        ApplyWork { closing, starting, previous: current }
    }

    /// Connects each server in the background, each with whether it is a dead shared connection connected again in place, and
    /// logs the outcome.
    fn start_connects(started: Vec<(Arc<McpServer>, bool)>) {
        for (server, dead) in started {
            let Some(start) = server.schedule_start() else { continue };
            let complete = start.clone().drop_guard();
            mixdog_rt::spawn("mcp.hub.connect", TaskClass::Work, async move {
                let _complete = complete;
                // A dead shared connection takes the shared reconnect, which connects it once whichever scopes asked.
                let connected = if dead {
                    server.reconnect_after_answering(None, Some(start)).await
                } else {
                    server.connect_answering(Some(start)).await.map_err(|error| error.to_string())
                };
                // The lines Node's `connectServer` writes to the log (`[mcp-client] Failed to connect`, `[mcp] connected`).
                match connected {
                    Err(error) => crate::config::mcp_log(&format!("[mcp-client] Failed to connect \"{}\": {error}", server.name())),
                    Ok(()) => {
                        let catalog = server.catalog();
                        let names: Vec<&str> = catalog.iter().flat_map(|c| c.entries.iter().map(|e| e.qualified.as_str())).collect();
                        tracing::info!("[mcp] connected: {} tools — {}", names.len(), names.join(", "));
                    }
                }
            });
        }
    }

    fn pending_starts_of(servers: &[Arc<McpServer>]) -> Vec<CancellationToken> {
        servers
            .iter()
            .flat_map(|server| std::iter::once(server.clone()).chain(server.account_servers()))
            .filter_map(|server| server.scheduled_start().filter(|done| !done.is_cancelled()))
            .collect()
    }

    pub(crate) fn pending_starts(&self, scope: &str) -> Vec<CancellationToken> {
        let _shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        Self::pending_starts_of(&self.in_scope(scope))
    }

    pub fn server(&self, name: &str) -> Option<Arc<McpServer>> {
        self.server_in(&self.default_scope(), name)
    }

    /// Server `name` of `scope` (`scopedServer`).
    pub fn server_in(&self, scope: &str, name: &str) -> Option<Arc<McpServer>> {
        self.in_scope(scope).into_iter().find(|s| s.name() == name)
    }

    /// `serverConnector(name)`: the catalog connector of the server `name` in whichever scope connects it.
    pub fn connector_of(&self, name: &str) -> Option<String> {
        self.servers.load().values().flatten().find(|server| server.name() == name).and_then(|server| server.config().connector.clone())
    }

    /// The server's name and its own name for the tool a qualified name was published for, in any scope: how a name cut with a
    /// hash suffix is told back (what the connector policy judges a call by).
    pub fn resolve_any(&self, qualified: &str) -> Option<(String, String)> {
        self.servers.load().values().flatten().find_map(|server| {
            let entry = server.catalog()?.entries.iter().find(|entry| entry.qualified == qualified)?.clone();
            Some((server.name().to_owned(), entry.tool.clone()))
        })
    }

    /// Whether the server `owner` (its configured name, as recorded with the stored definition when it was published) has
    /// withdrawn `qualified`: a server of that name (a plugin's included) has published a catalog, in no scope that lists it. The
    /// hub keeps no owners of its own: the identity travels with the durable definition, so it survives a restart, and a
    /// definition with no recorded owner is never judged here. A server that is down, not yet connected or has published no
    /// catalog withdraws nothing.
    pub fn withdrawn(&self, qualified: &str, owner: &str) -> bool {
        self.published().withdrawn(qualified, owner)
    }

    /// One reading of what every server (in any scope) has published now: each catalog is read once, so every judgement made
    /// from the result is made against the same state, whatever a server publishes meanwhile.
    pub fn published(&self) -> Published {
        Published(
            self.servers
                .load()
                .values()
                .flatten()
                .filter_map(|server| Some((server.name().to_owned(), server.catalog()?.entries.iter().map(|entry| entry.qualified.clone()).collect())))
                .collect(),
            self.account_names(),
        )
    }

    /// The default scope's servers in insertion order.
    pub fn servers(&self) -> Vec<Arc<McpServer>> {
        self.servers_in(&self.default_scope())
    }

    /// The servers of `scope` in insertion order.
    pub fn servers_in(&self, scope: &str) -> Vec<Arc<McpServer>> {
        self.in_scope(scope)
    }

    /// One row per server of the default scope, in insertion order.
    pub fn status(&self) -> Vec<ServerStatus> {
        self.in_scope(&self.default_scope())
            .iter()
            .map(|server| ServerStatus {
                name: server.name().to_owned(),
                state: server.state().describe(),
                tool_count: server.catalog().map_or(0, |c| c.entries.len()),
            })
            .collect()
    }

    /// The tools of the default scope's servers ([`tools_in`](Self::tools_in)).
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        self.tools_in(&self.default_scope())
    }

    /// The tools of the servers of `scope` (`getMcpTools(scopeId)`): the ready ones and those whose connection ended by
    /// itself ([`McpServer::catalog`]).
    pub fn tools_in(&self, scope: &str) -> Vec<Arc<dyn Tool>> {
        self.ready_tools(scope, |_| true)
    }

    /// [`tools_in`](Self::tools_in) without the servers whose extension scope excludes `cwd`
    /// (`filterMcpToolsForCwd`): the server's own scope and the scope of the plugin that declared it.
    pub fn tools_for_cwd(&self, scope: &str, scopes: &ExtensionScopes, cwd: &Path) -> Vec<Arc<dyn Tool>> {
        self.ready_tools(scope, |server| scopes.mcp_server_allowed_for_cwd(server.name(), server.config().plugin_id.as_deref(), cwd))
    }

    /// [`tools_for_cwd`](Self::tools_for_cwd) and [`published`](Self::published) from one reading: every server's catalog is read
    /// once, and the tools of `scope` and what each server (in any scope) published are both made of that one read. A request
    /// boundary built from this judges its definitions and its withdrawals against the same state.
    pub fn read_for_cwd(&self, scope: &str, scopes: &ExtensionScopes, cwd: &Path) -> (Vec<Arc<dyn Tool>>, Published) {
        let scope = normalize_scope(Some(scope));
        let (mut tools, mut published): (Vec<Arc<dyn Tool>>, PublishedNames) = (Vec::new(), Vec::new());
        for (key, servers) in self.servers.load().iter() {
            for server in servers {
                let Some(catalog) = server.catalog() else { continue };
                published.push((server.name().to_owned(), catalog.entries.iter().map(|entry| entry.qualified.clone()).collect()));
                if *key == scope && scopes.mcp_server_allowed_for_cwd(server.name(), server.config().plugin_id.as_deref(), cwd) {
                    tools.extend(self.cached_server_tools(server, &catalog, &scope));
                }
            }
        }
        (tools, Published(published, self.account_names()))
    }

    fn account_names(&self) -> Accounts {
        let registry = self.servers.load();
        // Every prefix a real (configured or published) server's tools can be named under, by the qualification rule itself:
        // the name as it is, and its shortened part. A stored name such a server can own is that server's.
        let servers = registry
            .values()
            .flatten()
            .flat_map(|server| [format!("mcp__{}__", server.name()), format!("mcp__{}__", crate::naming::server_part(server.name()))])
            .collect();
        let names: HashSet<&str> = registry.values().flatten().map(|server| server.name()).collect();
        let parts: HashSet<String> = names.iter().map(|name| crate::naming::server_part(name)).collect();
        let accounts = registry
            .values()
            .flatten()
            .flat_map(|server| server.account_servers())
            .map(|account| account.name().to_owned())
            .filter(|name| !names.contains(name.as_str()))
            .map(|name| {
                let mut prefixes = vec![format!("mcp__{name}__")];
                let part = crate::naming::server_part(&name);
                if part != name && !parts.contains(&part) {
                    prefixes.push(format!("mcp__{part}__"));
                }
                (name, prefixes)
            })
            .collect();
        Accounts { accounts, servers }
    }

    fn cached_server_tools(&self, server: &Arc<McpServer>, catalog: &Arc<ToolCatalog>, scope: &str) -> Vec<Arc<dyn Tool>> {
        let key = (Arc::as_ptr(server) as usize, scope.to_owned());
        {
            let cache = self.tools_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = cache.get(&key)
                && Arc::ptr_eq(&entry.catalog, catalog)
            {
                return entry.tools.clone();
            }
        }
        let built: Vec<Arc<dyn Tool>> =
            catalog.entries.iter().map(|entry| Arc::new(McpTool::in_scope(Arc::clone(server), Arc::clone(entry), scope)) as Arc<dyn Tool>).collect();
        if self.servers.load().get(scope).is_some_and(|servers| servers.iter().any(|live| Arc::ptr_eq(live, server))) {
            let mut cache = self.tools_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.insert(key, CachedServerTools { catalog: Arc::clone(catalog), tools: built.clone() });
        }
        built
    }

    /// The tools of the servers [`McpServer::catalog`] lists: the ready ones, and those whose connection ended by itself
    /// (`getMcpTools` does not look at liveness), whose call reconnects them.
    fn ready_tools(&self, scope: &str, keep: impl Fn(&McpServer) -> bool) -> Vec<Arc<dyn Tool>> {
        let scope = normalize_scope(Some(scope));
        let mut out: Vec<Arc<dyn Tool>> = Vec::new();
        for server in self.in_scope(&scope).iter().filter(|server| keep(server)) {
            if let Some(catalog) = server.catalog() {
                out.extend(self.cached_server_tools(server, &catalog, &scope));
            }
        }
        out
    }

    /// The tool a qualified name was published for, by a server that lists it ([`McpServer::catalog`]); the policy asks it what
    /// a call does outside the machine (`Tool::outbound_kind`).
    pub fn tool(&self, qualified: &str) -> Option<Arc<dyn Tool>> {
        self.tool_in(&self.default_scope(), qualified)
    }

    /// [`tool`](Self::tool) among the servers of `scope`.
    pub fn tool_in(&self, scope: &str, qualified: &str) -> Option<Arc<dyn Tool>> {
        let scope = normalize_scope(Some(scope));
        for server in self.in_scope(&scope) {
            let Some(catalog) = server.catalog() else { continue };
            if let Some(pos) = catalog.entries.iter().position(|e| e.qualified == qualified) {
                return self.cached_server_tools(&server, &catalog, &scope).get(pos).cloned();
            }
        }
        None
    }

    /// The server and entry a qualified tool name was published for in the default scope.
    pub fn resolve(&self, qualified: &str) -> Option<(Arc<McpServer>, Arc<ToolEntry>)> {
        self.resolve_in(&self.default_scope(), qualified)
    }

    /// The server and entry a qualified tool name was published for in `scope`.
    pub fn resolve_in(&self, scope: &str, qualified: &str) -> Option<(Arc<McpServer>, Arc<ToolEntry>)> {
        self.in_scope(scope).into_iter().find_map(|server| {
            let catalog = server.catalog()?;
            let entry = catalog.entries.iter().find(|e| e.qualified == qualified)?;
            Some((Arc::clone(&server), Arc::clone(entry)))
        })
    }

    /// The scope's current generation: what an operation captures when it is requested
    /// (`currentConnectAbortGeneration`, `mcp/client.mjs:138-140`).
    pub fn generation(&self, scope: &str) -> u64 {
        self.lives.lock().unwrap_or_else(|e| e.into_inner()).get(&normalize_scope(Some(scope))).map_or(0, |life| life.generation)
    }

    /// Supersedes every operation requested before: the generation moves on and is returned
    /// (`bumpConnectAbortGeneration`, `:141-146`, which a full connect does first, `connect.mjs:101`).
    pub fn next_generation(&self, scope: &str) -> Result<u64, ScopeReleased> {
        let mut lives = self.lives.lock().unwrap_or_else(|e| e.into_inner());
        let life = lives.entry(normalize_scope(Some(scope))).or_default();
        if life.released {
            return Err(ScopeReleased);
        }
        life.generation += 1;
        Ok(life.generation)
    }

    /// Whether the scope was released: nothing connects under it again, whatever asks.
    pub fn is_released(&self, scope: &str) -> bool {
        self.lives.lock().unwrap_or_else(|e| e.into_inner()).get(&normalize_scope(Some(scope))).is_some_and(|life| life.released)
    }

    /// [`apply_in`](Self::apply_in) for an operation requested at `generation`: applied only while
    /// the scope is unreleased and no newer generation was requested, checked and applied under the
    /// hold a release and every other apply take, so a release or a newer full connect can neither be
    /// overtaken nor resurrected by a late operation. Of the failed
    /// servers, those `retry` names connect again. Whether it applied.
    pub fn apply_at(self: &Arc<Self>, scope: &str, generation: u64, configs: Vec<McpServerConfig>, retry: &dyn Fn(&str) -> bool) -> bool {
        self.apply_at_tracked(scope, generation, configs, retry).is_some()
    }

    /// As [`apply_at`](Self::apply_at), with startup and final-holder teardown completions.
    /// The scheduled work continues even if the caller stops waiting.
    pub(crate) fn apply_at_tracked(
        self: &Arc<Self>,
        scope: &str,
        generation: u64,
        configs: Vec<McpServerConfig>,
        retry: &dyn Fn(&str) -> bool,
    ) -> Option<ApplyWork> {
        self.apply_after_at(scope, generation, configs, retry, &[])
    }

    /// Applies the second half of a reset, retaining predecessors from before its empty registry publication.
    pub(crate) fn apply_after_at(
        self: &Arc<Self>,
        scope: &str,
        generation: u64,
        configs: Vec<McpServerConfig>,
        retry: &dyn Fn(&str) -> bool,
        previous: &[Arc<McpServer>],
    ) -> Option<ApplyWork> {
        let key = normalize_scope(Some(scope));
        let _applying = self.applying.lock().unwrap_or_else(|e| e.into_inner());
        {
            let lives = self.lives.lock().unwrap_or_else(|e| e.into_inner());
            let (released, current) = lives.get(&key).map_or((false, 0), |life| (life.released, life.generation));
            if released || current != generation {
                return None;
            }
        }
        Some(self.apply_retrying(&key, configs, retry, previous))
    }

    /// The scope's generation, if it can be read without waiting.
    #[cfg(feature = "test-support")]
    pub fn try_generation(&self, scope: &str) -> Option<u64> {
        let lives = self.lives.try_lock().ok()?;
        Some(lives.get(&normalize_scope(Some(scope))).map_or(0, |life| life.generation))
    }

    /// The first half of releasing a scope, synchronous: the
    /// scope is marked released and its generation moves on (so every operation in flight or queued
    /// for it is void from this instant), its servers leave the registry, and its sign-ins and
    /// accounts are forgotten. The servers no other scope holds are returned to be closed ([`close_retired`]); a
    /// connection another scope shares stays open for it.
    ///
    /// The runtime scope is the daemon's and is never tombstoned: its servers are dropped and what is
    /// in flight is voided, so it stays readable (its servers read `disconnected`) and a later reset
    /// or reconnect connects them again. Every other scope is released for good.
    pub fn retire_scope(&self, scope: &str) -> Vec<Arc<McpServer>> {
        let scope = normalize_scope(Some(scope));
        let _applying = self.applying.lock().unwrap_or_else(|e| e.into_inner());
        let mut lives = self.lives.lock().unwrap_or_else(|e| e.into_inner());
        let life = lives.entry(scope.clone()).or_default();
        life.released = life.released || scope != self.runtime_scope();
        life.generation += 1;
        let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let given_up = self.in_scope(&scope);
        self.servers.rcu(|all| {
            let mut registry = Registry::clone(all);
            registry.remove(&scope);
            registry
        });
        let closing = unheld(&mut shared, &self.servers.load(), &scope, given_up);
        drop(shared);
        self.oauth.lock().unwrap_or_else(|e| e.into_inner()).retain(|held, _| held.0 != scope);
        self.accounts.rcu(|all| {
            let mut live = HashMap::clone(all);
            live.retain(|held, _| held.0 != scope);
            live
        });
        self.scope_roots.lock().unwrap_or_else(|e| e.into_inner()).remove(&scope);
        self.tools_cache.lock().unwrap_or_else(|e| e.into_inner()).retain(|(_, cached_scope), _| cached_scope != &scope);
        drop(lives);
        closing
    }

    /// `disconnectAll({ scopeId })`: [`retire_scope`](Self::retire_scope), then every server of the
    /// scope no other scope shares closes; the other scopes are untouched.
    pub async fn release_scope(&self, scope: &str) {
        close_retired(self.retire_scope(scope)).await;
    }

    /// Whether the scope has a workspace folder recorded.
    pub fn has_scope_root(&self, scope: &str) -> bool {
        self.scope_roots.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&normalize_scope(Some(scope)))
    }

    /// Whether a scope other than `scope` holds `server` (a stdio connection the scopes share, `_sharedStdio`).
    pub fn held_elsewhere(&self, scope: &str, server: &Arc<McpServer>) -> bool {
        let scope = normalize_scope(Some(scope));
        self.servers.load().iter().any(|(other, held)| *other != scope && held.iter().any(|s| Arc::ptr_eq(s, server)))
    }

    /// Every scope's servers close.
    pub async fn close_all(&self) {
        let all = {
            let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            shared.clear();
            self.tools_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
            self.servers.swap(Arc::new(Registry::new()))
        };
        // A connection the scopes share sits in each holder's list: it closes once.
        let mut closing: Vec<&Arc<McpServer>> = Vec::new();
        for server in all.values().flatten() {
            if !closing.iter().any(|seen| Arc::ptr_eq(seen, server)) {
                closing.push(server);
            }
        }
        futures::future::join_all(closing.into_iter().map(|server| server.close_because("shutdown (every scope closed)"))).await;
    }
}

/// What the servers had published at one reading of the hub ([`McpHub::published`]): each server's configured name and its
/// catalog's qualified names; a server with no catalog (down, connecting) is not in it.
#[derive(Clone, Debug, Default)]
pub struct Published(PublishedNames, Accounts);

/// Each configured server's name with the names of the tools it published.
type PublishedNames = Vec<(String, Vec<String>)>;

/// The connector accounts no server publishes under, each with its tool-name prefixes, and the prefixes real servers own.
#[derive(Clone, Debug, Default)]
pub struct Accounts {
    accounts: Vec<(String, Vec<String>)>,
    servers: Vec<String>,
}

impl Accounts {
    /// The ownership decision: a stored name a real server can own is that server's and never an account's; only a name no real
    /// server can own and an account can is. A recorded publisher is the owner outright, matched against the accounts whole.
    fn owns(&self, qualified: &str, publisher: Option<&str>) -> bool {
        match publisher {
            Some(owner) => self.accounts.iter().any(|(account, _)| account == owner),
            None => {
                !self.servers.iter().any(|prefix| qualified.starts_with(prefix.as_str()))
                    && self.accounts.iter().any(|(_, prefixes)| prefixes.iter().any(|prefix| qualified.starts_with(prefix.as_str())))
            }
        }
    }
}

impl Published {
    /// Whether the stored definition `qualified` belongs to an account of a connector rather than to a server
    /// (`mcp__gmail-2__search_emails` of the account `gmail-2` of the one `gmail` connector): no server publishes it, so it can
    /// never be listed again. With a recorded `publisher` the account is that name, matched whole; with none the hub's own
    /// account names and the prefixes they are named under are matched, never an owner read off an arbitrary name.
    pub fn is_account_tool(&self, qualified: &str, publisher: Option<&str>) -> bool {
        self.1.owns(qualified, publisher)
    }

    /// [`McpHub::withdrawn`] against this reading.
    pub fn withdrawn(&self, qualified: &str, owner: &str) -> bool {
        withdrawn_by(owner, &self.0, qualified)
    }
}

/// [`McpHub::withdrawn`] by the recorded `owner` of `qualified`: what each server (a plugin's included, in any scope) has
/// published now, as its configured name and its catalog's qualified names; a server with no catalog (down, connecting) is not
/// in `published`. The name is withdrawn when a server of that owner's name has published a catalog (in any scope) and none of
/// those lists it. The owner is never derived from the shape of the name.
fn withdrawn_by(owner: &str, published: &[(String, Vec<String>)], qualified: &str) -> bool {
    let mut of_owner = published.iter().filter(|(server, _)| server == owner).peekable();
    of_owner.peek().is_some() && of_owner.all(|(_, entries)| !entries.iter().any(|entry| entry == qualified))
}

#[cfg(test)]
mod withdrawn_tests {
    use super::withdrawn_by;

    fn published(servers: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        servers.iter().map(|(name, entries)| ((*name).to_owned(), entries.iter().map(|entry| (*entry).to_owned()).collect())).collect()
    }

    #[test]
    fn a_server_dropping_and_returning_withdraws_nothing() {
        let tool = "mcp__fs__read_file";
        let up = published(&[("fs", &[tool, "mcp__fs__write_file"])]);
        assert!(!withdrawn_by("fs", &up, tool));
        assert!(!withdrawn_by("fs", &[], tool), "no published catalog: unknown inventory, not withdrawal");
        assert!(!withdrawn_by("fs", &up, tool), "and back again");
    }

    #[test]
    fn a_name_with_a_double_underscore_is_judged_by_its_recorded_owner() {
        let tool = "mcp__fs__b__read";
        let only_fs = published(&[("fs", &["mcp__fs__other"])]);
        assert!(!withdrawn_by("fs__b", &only_fs, tool), "fs__b has published nothing yet");
        let both = published(&[("fs", &["mcp__fs__other"]), ("fs__b", &["mcp__fs__b__write"])]);
        assert!(withdrawn_by("fs__b", &both, tool), "its own catalog no longer lists it");
        assert!(!withdrawn_by("fs", &both, "mcp__fs__other"));
    }

    /// A server whose configured name is sanitized in the names it publishes (`my server` publishes `mcp__my-server__x`):
    /// its empty catalog is found by the recorded configured name and withdraws what it listed before; a plugin-owned server is
    /// the same shape. A name with no recorded owner is never judged by this function's caller.
    #[test]
    fn a_sanitized_server_publishing_an_empty_catalog_withdraws_what_it_listed() {
        let empty = published(&[("my server", &[])]);
        assert!(withdrawn_by("my server", &empty, "mcp__my-server__x"));
        assert!(!withdrawn_by("other", &empty, "mcp__my-server__x"), "another owner's silence withdraws nothing");
        let plugin = published(&[("plugin-notes", &["mcp__plugin-notes__search"])]);
        assert!(withdrawn_by("plugin-notes", &plugin, "mcp__plugin-notes__delete"));
        assert!(!withdrawn_by("plugin-notes", &plugin, "mcp__plugin-notes__search"));
    }

    /// The owner travels with the stored definition, not with the hub: after a restart the hub has seen nothing, the stored
    /// owner `fs` is asked, `fs` publishes a catalog without the tool, and it is withdrawn. A definition stored with no owner has
    /// none to ask and is never judged (the callers pass the stored owner or do not ask).
    #[test]
    fn a_stored_owner_withdraws_after_a_restart() {
        let after_restart = published(&[("fs", &["mcp__fs__other"])]);
        assert!(withdrawn_by("fs", &after_restart, "mcp__fs__t"));
        assert!(!withdrawn_by("fs", &[], "mcp__fs__t"), "before fs publishes anything");
    }

    fn reading(accounts: &[&str], servers: &[&str]) -> super::Published {
        let prefixes = |name: &str| {
            let mut all = vec![format!("mcp__{name}__")];
            let part = crate::naming::server_part(name);
            if part != name {
                all.push(format!("mcp__{part}__"));
            }
            all
        };
        super::Published(
            Vec::new(),
            super::Accounts {
                accounts: accounts.iter().map(|a| ((*a).to_owned(), prefixes(a))).collect(),
                servers: servers.iter().flat_map(|s| prefixes(s)).collect(),
            },
        )
    }

    /// An account `gmail-2` and a real server `gmail-2__work`: the server's stored tool starts with the account's prefix but is the
    /// server's (plain and shortened server part, with or without a recorded publisher); the account's own tool is still retired.
    #[test]
    fn a_real_servers_tool_is_never_retired_as_an_account_tool() {
        let hub = reading(&["gmail-2"], &["gmail-2__work"]);
        assert!(!hub.is_account_tool("mcp__gmail-2__work__search", None), "plain server part");
        assert!(!hub.is_account_tool("mcp__gmail-2__work__search", Some("gmail-2__work")), "recorded publisher is the server");
        assert!(hub.is_account_tool("mcp__gmail-2__search", None), "the account's own tool");
        assert!(hub.is_account_tool("mcp__gmail-2__work__search", Some("gmail-2")), "a recorded account publisher");
        let long = "gmail-2__".to_owned() + &"w".repeat(50);
        let short = crate::naming::server_part(&long);
        let hub = reading(&["gmail-2"], &[&long]);
        let shortened = format!("mcp__{short}__search_0123abcd");
        assert!(!hub.is_account_tool(&shortened, None), "shortened server part");
        assert!(!hub.is_account_tool(&shortened, Some(&long)), "shortened, recorded publisher");
    }

    /// The same server name in two scopes: one scope still listing the tool keeps it.
    #[test]
    fn a_tool_another_scope_still_lists_is_not_withdrawn() {
        let scopes = published(&[("fs", &["mcp__fs__a"]), ("fs", &["mcp__fs__a", "mcp__fs__b"])]);
        assert!(!withdrawn_by("fs", &scopes, "mcp__fs__b"));
        assert!(withdrawn_by("fs", &scopes, "mcp__fs__c"));
    }
}
